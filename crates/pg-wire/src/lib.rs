use std::collections::HashMap;
use std::net::SocketAddr;

use sql_engine::eval::datum_to_string;
use sql_engine::{DatabaseEngine, QueryResult, ResultColumn, SessionState, SqlError};
use storage_core::Datum;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SSL_REQUEST_CODE: i32 = 80877103;
const PROTOCOL_V3: i32 = 196608;

#[derive(Debug, Error)]
pub enum WireError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("protocol error: {0}")]
    Protocol(String),
}

pub async fn serve(listener: TcpListener, engine: DatabaseEngine) -> Result<(), WireError> {
    loop {
        let (stream, addr) = listener.accept().await?;
        let eng = engine.clone();
        tokio::spawn(async move {
            if let Err(err) = handle_connection(stream, addr, eng).await {
                eprintln!("[pg-wire] connection {addr} ended: {err}");
            }
        });
    }
}

pub async fn handle_connection(
    mut stream: TcpStream,
    _addr: SocketAddr,
    engine: DatabaseEngine,
) -> Result<(), WireError> {
    let mut session = SessionState::default();

    // Handle optional SSLRequest followed by StartupMessage
    loop {
        let len = match stream.read_i32().await {
            Ok(l) => l,
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        if len < 8 {
            return Err(WireError::Protocol("startup packet too short".into()));
        }
        let code = stream.read_i32().await?;
        if code == SSL_REQUEST_CODE {
            stream.write_all(b"N").await?;
            continue;
        }
        if code != PROTOCOL_V3 {
            return Err(WireError::Protocol(format!("unsupported protocol version {code}")));
        }
        let mut payload = vec![0u8; (len - 8) as usize];
        stream.read_exact(&mut payload).await?;
        let params = parse_startup_params(&payload);
        if let Some(user) = params.get("user") {
            session.user = user.clone();
        }
        if let Some(db) = params.get("database") {
            session.database = db.clone();
        }
        break;
    }

    send_auth_ok(&mut stream).await?;
    for (k, v) in [
        ("server_version", "16.0 (pg-storage)"),
        ("server_encoding", "UTF8"),
        ("client_encoding", "UTF8"),
        ("DateStyle", "ISO, MDY"),
        ("integer_datetimes", "on"),
        ("standard_conforming_strings", "on"),
    ] {
        send_parameter_status(&mut stream, k, v).await?;
    }
    send_backend_key_data(&mut stream, std::process::id() as i32, 12345).await?;
    send_ready_for_query(&mut stream, &session).await?;

    let mut prepared: HashMap<String, String> = HashMap::new();
    let mut portals: HashMap<String, String> = HashMap::new();

    loop {
        let msg_type = match stream.read_u8().await {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let len = stream.read_i32().await?;
        if len < 4 {
            return Err(WireError::Protocol("invalid message length".into()));
        }
        let mut body = vec![0u8; (len - 4) as usize];
        stream.read_exact(&mut body).await?;

        match msg_type {
            b'X' => return Ok(()),
            b'Q' => {
                let sql = read_cstring(&body, 0).0;
                match engine.execute(&mut session, &sql) {
                    Ok(results) => {
                        for res in results {
                            send_query_result(&mut stream, res).await?;
                        }
                    }
                    Err(err) => {
                        send_error_response(&mut stream, &err).await?;
                    }
                }
                send_ready_for_query(&mut stream, &session).await?;
            }
            b'P' => {
                let (stmt_name, pos) = read_cstring(&body, 0);
                let (sql, _) = read_cstring(&body, pos);
                prepared.insert(stmt_name, sql);
                send_simple_header(&mut stream, b'1').await?;
            }
            b'B' => {
                let (portal_name, pos) = read_cstring(&body, 0);
                let (stmt_name, mut pos) = read_cstring(&body, pos);
                let raw_sql = prepared.get(&stmt_name).cloned().unwrap_or_default();

                // Read parameter format codes
                let n_fmt = read_i16(&body, pos) as usize;
                pos += 2 + n_fmt * 2;
                // Read parameter values
                let n_params = read_i16(&body, pos) as usize;
                pos += 2;
                let mut bound_sql = raw_sql;
                for i in 0..n_params {
                    let plen = read_i32(&body, pos);
                    pos += 4;
                    let replacement = if plen < 0 {
                        "NULL".to_string()
                    } else {
                        let end = pos + plen as usize;
                        let s = String::from_utf8_lossy(&body[pos..end]).replace('\'', "''");
                        pos = end;
                        format!("'{s}'")
                    };
                    bound_sql = bound_sql.replace(&format!("${}", i + 1), &replacement);
                }
                portals.insert(portal_name, bound_sql);
                send_simple_header(&mut stream, b'2').await?;
            }
            b'D' => {
                let kind = body.first().copied().unwrap_or(b'S');
                if kind == b'S' {
                    // ParameterDescription with 0 parameters + NoData
                    let mut pbuf = Vec::new();
                    pbuf.extend_from_slice(&0i16.to_be_bytes());
                    send_frame(&mut stream, b't', &pbuf).await?;
                }
                send_simple_header(&mut stream, b'n').await?;
            }
            b'E' => {
                let (portal_name, _) = read_cstring(&body, 0);
                let sql = portals.get(&portal_name).cloned().unwrap_or_default();
                match engine.execute(&mut session, &sql) {
                    Ok(results) => {
                        for res in results {
                            send_query_result(&mut stream, res).await?;
                        }
                    }
                    Err(err) => {
                        send_error_response(&mut stream, &err).await?;
                    }
                }
            }
            b'C' => {
                send_simple_header(&mut stream, b'3').await?;
            }
            b'H' => {
                stream.flush().await?;
            }
            b'S' => {
                send_ready_for_query(&mut stream, &session).await?;
            }
            other => {
                let err = SqlError::Unsupported(format!("wire message '{}'", other as char));
                send_error_response(&mut stream, &err).await?;
                send_ready_for_query(&mut stream, &session).await?;
            }
        }
    }
}

fn parse_startup_params(payload: &[u8]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut pos = 0;
    while pos < payload.len() {
        let (k, next) = read_cstring(payload, pos);
        if k.is_empty() {
            break;
        }
        let (v, next2) = read_cstring(payload, next);
        map.insert(k, v);
        pos = next2;
    }
    map
}

fn read_cstring(buf: &[u8], start: usize) -> (String, usize) {
    if start >= buf.len() {
        return (String::new(), buf.len());
    }
    let end = buf[start..]
        .iter()
        .position(|&b| b == 0)
        .map(|p| start + p)
        .unwrap_or(buf.len());
    let s = String::from_utf8_lossy(&buf[start..end]).to_string();
    (s, (end + 1).min(buf.len()))
}

fn read_i16(buf: &[u8], start: usize) -> i16 {
    if start + 2 > buf.len() {
        return 0;
    }
    i16::from_be_bytes([buf[start], buf[start + 1]])
}

fn read_i32(buf: &[u8], start: usize) -> i32 {
    if start + 4 > buf.len() {
        return -1;
    }
    i32::from_be_bytes([buf[start], buf[start + 1], buf[start + 2], buf[start + 3]])
}

async fn send_frame(stream: &mut TcpStream, tag: u8, payload: &[u8]) -> Result<(), WireError> {
    let len = (payload.len() + 4) as i32;
    stream.write_u8(tag).await?;
    stream.write_all(&len.to_be_bytes()).await?;
    stream.write_all(payload).await?;
    Ok(())
}

async fn send_simple_header(stream: &mut TcpStream, tag: u8) -> Result<(), WireError> {
    send_frame(stream, tag, &[]).await
}

async fn send_auth_ok(stream: &mut TcpStream) -> Result<(), WireError> {
    send_frame(stream, b'R', &0i32.to_be_bytes()).await
}

async fn send_parameter_status(stream: &mut TcpStream, k: &str, v: &str) -> Result<(), WireError> {
    let mut buf = Vec::with_capacity(k.len() + v.len() + 2);
    buf.extend_from_slice(k.as_bytes());
    buf.push(0);
    buf.extend_from_slice(v.as_bytes());
    buf.push(0);
    send_frame(stream, b'S', &buf).await
}

async fn send_backend_key_data(stream: &mut TcpStream, pid: i32, secret: i32) -> Result<(), WireError> {
    let mut buf = Vec::with_capacity(8);
    buf.extend_from_slice(&pid.to_be_bytes());
    buf.extend_from_slice(&secret.to_be_bytes());
    send_frame(stream, b'K', &buf).await
}

async fn send_ready_for_query(stream: &mut TcpStream, session: &SessionState) -> Result<(), WireError> {
    let status = if session.in_failed_tx {
        b'E'
    } else if session.active_xid.is_some() {
        b'T'
    } else {
        b'I'
    };
    send_frame(stream, b'Z', &[status]).await?;
    stream.flush().await?;
    Ok(())
}

async fn send_query_result(stream: &mut TcpStream, res: QueryResult) -> Result<(), WireError> {
    match res {
        QueryResult::Empty => send_simple_header(stream, b'I').await,
        QueryResult::Command { tag } => send_command_complete(stream, &tag).await,
        QueryResult::Rows {
            columns,
            rows,
            command_tag,
        } => {
            send_row_description(stream, &columns).await?;
            for row in rows {
                send_data_row(stream, &row).await?;
            }
            send_command_complete(stream, &command_tag).await
        }
    }
}

async fn send_row_description(stream: &mut TcpStream, cols: &[ResultColumn]) -> Result<(), WireError> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&(cols.len() as i16).to_be_bytes());
    for col in cols {
        buf.extend_from_slice(col.name.as_bytes());
        buf.push(0);
        buf.extend_from_slice(&0i32.to_be_bytes()); // table OID
        buf.extend_from_slice(&0i16.to_be_bytes()); // attnum
        buf.extend_from_slice(&(col.pg_type.oid() as i32).to_be_bytes());
        buf.extend_from_slice(&(-1i16).to_be_bytes()); // typlen
        buf.extend_from_slice(&(-1i32).to_be_bytes()); // typmod
        buf.extend_from_slice(&0i16.to_be_bytes()); // text format
    }
    send_frame(stream, b'T', &buf).await
}

async fn send_data_row(stream: &mut TcpStream, row: &[Datum]) -> Result<(), WireError> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&(row.len() as i16).to_be_bytes());
    for d in row {
        match d {
            Datum::Null => buf.extend_from_slice(&(-1i32).to_be_bytes()),
            other => {
                let s = datum_to_string(other);
                let bytes = s.as_bytes();
                buf.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
                buf.extend_from_slice(bytes);
            }
        }
    }
    send_frame(stream, b'D', &buf).await
}

async fn send_command_complete(stream: &mut TcpStream, tag: &str) -> Result<(), WireError> {
    let mut buf = tag.as_bytes().to_vec();
    buf.push(0);
    send_frame(stream, b'C', &buf).await
}

async fn send_error_response(stream: &mut TcpStream, err: &SqlError) -> Result<(), WireError> {
    let mut buf = Vec::new();
    buf.push(b'S');
    buf.extend_from_slice(b"ERROR\0");
    buf.push(b'C');
    buf.extend_from_slice(err.sqlstate().as_bytes());
    buf.push(0);
    buf.push(b'M');
    buf.extend_from_slice(err.to_string().as_bytes());
    buf.push(0);
    buf.push(0);
    send_frame(stream, b'E', &buf).await
}

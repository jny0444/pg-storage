use std::time::{SystemTime, UNIX_EPOCH};
use sql_engine::DatabaseEngine;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn temp_dir(name: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("pg_wire_{name}_{nanos}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn wire_protocol_v3_handshake_and_simple_query() {
    let dir = temp_dir("wire_v3");
    let engine = DatabaseEngine::open(&dir).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        let _ = pg_wire::serve(listener, engine).await;
    });

    let mut stream = TcpStream::connect(addr).await.unwrap();

    // 1. Send SSLRequest (len=8, code=80877103)
    stream.write_all(&8i32.to_be_bytes()).await.unwrap();
    stream.write_all(&80877103i32.to_be_bytes()).await.unwrap();
    let mut ssl_resp = [0u8; 1];
    stream.read_exact(&mut ssl_resp).await.unwrap();
    assert_eq!(&ssl_resp, b"N");

    // 2. Send StartupMessage (protocol 3.0 = 196608)
    let mut startup = Vec::new();
    startup.extend_from_slice(&196608i32.to_be_bytes());
    startup.extend_from_slice(b"user\0postgres\0database\0postgres\0\0");
    let len = (startup.len() + 4) as i32;
    stream.write_all(&len.to_be_bytes()).await.unwrap();
    stream.write_all(&startup).await.unwrap();

    // Read until ReadyForQuery ('Z')
    loop {
        let tag = stream.read_u8().await.unwrap();
        let mlen = stream.read_i32().await.unwrap();
        let mut body = vec![0u8; (mlen - 4) as usize];
        stream.read_exact(&mut body).await.unwrap();
        if tag == b'Z' {
            assert_eq!(body, b"I");
            break;
        }
    }

    // 3. Send Simple Query ('Q'): SELECT 42
    let sql = b"SELECT 42 AS answer\0";
    stream.write_u8(b'Q').await.unwrap();
    stream.write_i32((sql.len() + 4) as i32).await.unwrap();
    stream.write_all(sql).await.unwrap();

    let mut saw_row = false;
    loop {
        let tag = stream.read_u8().await.unwrap();
        let mlen = stream.read_i32().await.unwrap();
        let mut body = vec![0u8; (mlen - 4) as usize];
        stream.read_exact(&mut body).await.unwrap();
        if tag == b'D' {
            saw_row = true;
            // 1 column, len=2, "42"
            assert_eq!(&body[6..8], b"42");
        } else if tag == b'Z' {
            break;
        }
    }
    assert!(saw_row);

    // 4. Send Terminate ('X')
    stream.write_u8(b'X').await.unwrap();
    stream.write_i32(4).await.unwrap();

    let _ = std::fs::remove_dir_all(&dir);
}

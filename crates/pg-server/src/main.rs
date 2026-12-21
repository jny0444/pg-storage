use std::path::PathBuf;

use sql_engine::DatabaseEngine;
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut data_dir = PathBuf::from("./pg_data");
    let mut host = "127.0.0.1".to_string();
    let mut port: u16 = 5432;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--data-dir" => {
                if let Some(v) = args.next() {
                    data_dir = PathBuf::from(v);
                }
            }
            "--host" => {
                if let Some(v) = args.next() {
                    host = v;
                }
            }
            "--port" => {
                if let Some(v) = args.next() {
                    port = v.parse()?;
                }
            }
            _ => {}
        }
    }

    let engine = DatabaseEngine::open(&data_dir)?;
    let addr = format!("{host}:{port}");
    let listener = TcpListener::bind(&addr).await?;
    println!("pg-server listening on {addr} (data_dir={})", data_dir.display());

    pg_wire::serve(listener, engine).await?;
    Ok(())
}

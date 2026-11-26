//! CLI wrapper for `chrysaor-server`; the desktop shell calls the library
//! `serve` directly with the same config.

use chrysaor_server::{serve, Config};
use std::path::PathBuf;

#[tokio::main]
async fn main() {
    let mut port: u16 = 8765;
    let mut token = String::new();
    let mut samples_dir = PathBuf::from("samples");
    let mut static_dir: Option<PathBuf> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => {
                if let Some(value) = args.next() {
                    port = value.parse().unwrap_or_else(|_| {
                        eprintln!("invalid --port {value:?}, using 8765");
                        8765
                    });
                }
            }
            "--token" => {
                if let Some(value) = args.next() {
                    token = value;
                }
            }
            "--samples-dir" => {
                if let Some(value) = args.next() {
                    samples_dir = PathBuf::from(value);
                }
            }
            "--static-dir" => {
                if let Some(value) = args.next() {
                    static_dir = Some(PathBuf::from(value));
                }
            }
            other => eprintln!("unknown argument {other:?}"),
        }
    }
    if token.is_empty() {
        eprintln!("--token is required (parity harness and desktop shell provide it)");
        std::process::exit(2);
    }

    let app_dir = chrysaor_core::config::app_data_dir().unwrap_or_else(|error| {
        eprintln!("{error}");
        std::process::exit(2);
    });

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .unwrap_or_else(|error| {
            eprintln!("cannot bind 127.0.0.1:{port}: {error}");
            std::process::exit(1);
        });
    println!("chrysaor-server listening on 127.0.0.1:{port}");
    serve(
        listener,
        Config {
            port,
            token,
            samples_dir,
            app_dir,
            static_dir,
        },
    )
    .await
    .expect("server run");
}

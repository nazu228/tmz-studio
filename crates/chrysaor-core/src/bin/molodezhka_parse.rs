//! CLI for the offline report pipeline: parse one .xls/.xlsx into the
//! autopilot document queue. Used by the parity harness and by operators.

use std::path::Path;

use chrysaor_core::db::Db;
use chrysaor_core::molodezhka;

fn main() {
    let mut args = std::env::args().skip(1);
    let mut db_dir = String::new();
    let mut file = String::new();
    let mut warehouse = "Основной".to_string();
    let mut original = None;
    let mut catalog_json = None;
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--db" => {
                if let Some(value) = args.next() {
                    db_dir = value;
                }
            }
            "--file" => {
                if let Some(value) = args.next() {
                    file = value;
                }
            }
            "--warehouse" => {
                if let Some(value) = args.next() {
                    warehouse = value;
                }
            }
            "--original" => {
                if let Some(value) = args.next() {
                    original = Some(value);
                }
            }
            "--catalog-json" => {
                if let Some(value) = args.next() {
                    catalog_json = Some(value);
                }
            }
            other => {
                eprintln!("unknown flag {other:?}");
                std::process::exit(2);
            }
        }
    }
    if db_dir.is_empty() || file.is_empty() {
        eprintln!(
            "usage: molodezhka_parse --db APP_DIR --file REPORT [--warehouse NAME] [--original NAME] [--catalog-json NAMES.json]"
        );
        std::process::exit(2);
    }

    let db = match Db::open(Path::new(&db_dir), Path::new("nonexistent-samples")) {
        Ok(db) => db,
        Err(error) => {
            eprintln!("db: {error}");
            std::process::exit(2);
        }
    };
    if let Some(path) = catalog_json {
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                eprintln!("read {path}: {error}");
                std::process::exit(2);
            }
        };
        let names: Vec<String> = match serde_json::from_str(&text) {
            Ok(names) => names,
            Err(error) => {
                eprintln!("parse {path}: {error}");
                std::process::exit(2);
            }
        };
        if let Err(error) = db.kb_import_catalog(&names) {
            eprintln!("catalog: {error}");
            std::process::exit(2);
        }
    }
    match molodezhka::parse_file(&db, &file, &warehouse, original.as_deref()) {
        Ok(report) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&report.to_json()).unwrap_or_default()
            );
        }
        Err(error) => {
            eprintln!("parse: {error}");
            std::process::exit(2);
        }
    }
}

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autopilot;

use chrysaor_core::{config, db};
use chrysaor_server::{serve, Config};
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_global_shortcut::{Code, ShortcutState};

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state() != ShortcutState::Pressed {
                        return;
                    }
                    let state = app.state::<autopilot::AutopilotState>();
                    match shortcut.key {
                        Code::Escape => state.hotkey_stop(),
                        Code::Pause => state.hotkey_pause(),
                        _ => {}
                    }
                })
                .build(),
        )
        .manage(autopilot::AutopilotState::new())
        .invoke_handler(tauri::generate_handler![
            autopilot::autopilot_window_title,
            autopilot::autopilot_set_window_title,
            autopilot::autopilot_targets,
            autopilot::autopilot_parse,
            autopilot::autopilot_reports,
            autopilot::autopilot_reopen,
            autopilot::autopilot_set_manual,
            autopilot::autopilot_save_doc,
            autopilot::autopilot_reset_journal,
            autopilot::autopilot_kb_catalog,
            autopilot::autopilot_kb_articles,
            autopilot::autopilot_kb_house_groups,
            autopilot::autopilot_kb_import_house_groups,
            autopilot::autopilot_kb_set_house_group,
            autopilot::autopilot_kb_materials,
            autopilot::autopilot_kb_teach,
            autopilot::autopilot_kb_undo_teach,
            autopilot::autopilot_kb_import_catalog,
            autopilot::autopilot_kb_import_catalog_file,
            autopilot::autopilot_run,
            autopilot::autopilot_cancel,
            autopilot::autopilot_pause,
            autopilot::autopilot_resume,
            autopilot::autopilot_set_step_mode,
            autopilot::autopilot_next_step,
            autopilot::autopilot_control_state,
            autopilot::autopilot_progress,
            autopilot::autopilot_jobs,
            autopilot::autopilot_validate,
            autopilot::autopilot_open_console,
        ])
        .setup(|app| {
            let listener = TcpListener::bind(("127.0.0.1", 0))?;
            listener.set_nonblocking(true)?;
            let port = listener.local_addr()?.port();
            app.manage(autopilot::ConsoleUrl(format!("http://127.0.0.1:{port}/")));
            let ui = ui_dir(app);
            println!("TMZ UI server on http://127.0.0.1:{port}/ ({})", ui.display());

            let app_dir = config::app_data_dir().map_err(setup_error)?;
            let samples_dir = app_dir.join("samples");
            let imported = if std::env::var_os("CHRYSAOR_APP_DIR").is_none() {
                db::import_legacy_database(&app_dir).map_err(setup_error)?
            } else {
                None
            };
            let database = db::Db::open(&app_dir, &samples_dir).map_err(setup_error)?;
            if let Some(import) = imported {
                database
                    .record_legacy_import(&import.source, import.bytes)
                    .map_err(setup_error)?;
                println!(
                    "legacy database imported from {} ({} bytes)",
                    import.source.display(),
                    import.bytes
                );
            }
            if let Ok(organizations) = database.organization_profile() {
                if !organizations.is_empty() {
                    let count = organizations.len();
                    config::install_organizations(organizations);
                    println!("loaded {count} organizations from the local database");
                }
            }
            drop(database);

            let server_config = Config {
                port,
                token: boot_token(),
                samples_dir,
                app_dir,
                static_dir: Some(ui),
            };
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("build tokio runtime");
                runtime.block_on(async move {
                    let listener =
                        tokio::net::TcpListener::from_std(listener).expect("adopt listener");
                    serve(listener, server_config).await.expect("run UI server");
                });
            });

            WebviewWindowBuilder::new(
                app,
                "main",
                WebviewUrl::External(format!("http://127.0.0.1:{port}/").parse()?),
            )
            .title("TMZ Studio — Списание ТМЗ")
            .inner_size(1280.0, 880.0)
            .min_inner_size(1060.0, 720.0)
            .build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running TMZ Studio");
}

fn boot_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    format!("{:x}{:x}", nanos, std::process::id())
}

fn setup_error(message: String) -> Box<dyn std::error::Error> {
    Box::new(std::io::Error::new(std::io::ErrorKind::Other, message))
}

fn ui_dir(app: &tauri::App) -> PathBuf {
    if cfg!(debug_assertions) {
        return PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../apps/ui/dist");
    }
    let resources = app.path().resource_dir().unwrap_or_default();
    ["ui", "dist", "apps/ui/dist"]
        .into_iter()
        .map(|relative| resources.join(relative))
        .find(|candidate| candidate.join("index.html").exists())
        .unwrap_or_else(|| resources.join("ui"))
}

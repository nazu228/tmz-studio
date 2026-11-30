//! Autopilot integration: the live-proven UIA engine behind Tauri commands.
//!
//! The commands are thin adapters — every safety decision (journal-first
//! intents, single-shot inputs, exact window identity, supervised fills,
//! never saving the document) stays inside `chrysaor-uia`. The UI profile
//! (window title, department, warehouse) is per-deployment data the user
//! owns; nothing here widens the engine's guards.

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};

use chrysaor_core::{config, db, molodezhka, policy};
use chrysaor_uia::engine::{self, ControlFlag, EngineError};
use chrysaor_uia::progress::{expected_digest, FileJournal, Progress, ProgressSink};
use chrysaor_uia::uia_driver::UiaScreen;
use chrysaor_uia::window;

/// One engine run at a time: the engine drives one 1C window with real
/// mouse/keyboard input, so a second concurrent run would interleave.
pub struct AutopilotState {
    running: AtomicBool,
    control: ControlFlag,
}

impl AutopilotState {
    pub fn new() -> Self {
        Self {
            running: AtomicBool::new(false),
            control: std::sync::Arc::new(engine::RunControl::default()),
        }
    }
}

/// Loopback base URL of the in-process UI server, installed at startup so a
/// separate always-on-top console window can load the same token-injected UI.
pub struct ConsoleUrl(pub String);

/// Open the compact always-on-top console (the legacy "пульт" behavior) or
/// focus the existing one. The window loads the same server origin; the UI
/// switches to console-only mode via `?console=1`.
#[tauri::command]
pub async fn autopilot_open_console(
    app: AppHandle,
    url: State<'_, ConsoleUrl>,
) -> Result<(), String> {
    if let Some(window) = app.get_webview_window("autopilot-console") {
        let _ = window.set_focus();
        return Ok(());
    }
    let target = format!("{}?console=1", url.0);
    WebviewWindowBuilder::new(
        &app,
        "autopilot-console",
        WebviewUrl::External(
            target
                .parse()
                .map_err(|error| format!("console url: {error}"))?,
        ),
    )
    .title("TMZ Studio — Пульт автопилота")
    .inner_size(480.0, 760.0)
    .min_inner_size(380.0, 520.0)
    .always_on_top(true)
    .build()
    .map_err(|error| format!("console window: {error}"))?;
    Ok(())
}

/// Current 1C window title the engine matches exactly.
#[tauri::command]
pub fn autopilot_window_title() -> String {
    window::city_title()
}

/// Set the 1C base-window title from the desktop profile.
#[tauri::command]
pub fn autopilot_set_window_title(title: String) -> String {
    window::set_city_title(title);
    window::city_title()
}

/// Passive window enumeration (no input).
#[tauri::command]
pub fn autopilot_targets() -> Vec<Value> {
    window::targets()
        .into_iter()
        .map(|target| {
            json!({
                "hwnd": target.hwnd,
                "pid": target.pid,
                "title": target.title,
                "exe": target.exe,
            })
        })
        .collect()
}

/// One queue entry: what the UI shows plus the exact engine payload.
/// The journal name is derived from the document digest, so reopening the
/// same document resumes it (the engine refuses digests that changed).
fn queue_entry(doc: &molodezhka::ReportDocument, department: &str) -> Value {
    let mut report = doc.to_json();
    report["department_1c"] = json!(department);
    let expected = policy::ExpectedDocument::from_report(&report);
    let (ready, journal) = match &expected {
        Ok(expected) => (true, journal_path(&expected_digest(expected))),
        Err(_) => (false, String::new()),
    };
    json!({
        "doc_index": doc.doc_index,
        "house": doc.house_name,
        "doc_date": doc.doc_date,
        "article": doc.expense_article_1c,
        "group": doc.nomenclature_group_1c,
        "warehouse": doc.warehouse,
        "items_count": doc.items_count,
        "needs_review": doc.needs_review,
        "status": doc.status,
        "issues": doc.issues.iter().map(policy::Issue::to_json).collect::<Vec<_>>(),
        "ready": ready,
        "journal": journal,
        "report": report,
    })
}

fn journal_path(digest: &str) -> String {
    let prefix: String = digest.chars().take(12).collect();
    config::app_data_dir()
        .map(|dir| dir.join("autopilot").join(format!("{prefix}.json")))
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Parse a source `.xls`/`.xlsx` report into the fill queue. Pure read:
/// the knowledge base (catalog, houses, articles) comes from the local
/// database, nothing is sent to 1C.
#[tauri::command]
pub async fn autopilot_parse(
    path: String,
    warehouse: String,
    department: String,
) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let app_dir = config::app_data_dir()?;
        let samples_dir = app_dir.join("samples");
        let database = db::Db::open(&app_dir, &samples_dir)?;
        let summary = molodezhka::parse_file(&database, &path, &warehouse, None)?;
        let documents: Vec<Value> = summary
            .documents
            .iter()
            .map(|doc| queue_entry(doc, &department))
            .collect();
        let ready = documents
            .iter()
            .filter(|doc| doc["ready"].as_bool().unwrap_or(false))
            .count();
        let attention = documents.len() - ready;
        Ok(json!({
            "file": summary.file_path,
            "filename": summary.filename,
            "warehouse": summary.warehouse,
            "period": summary.period,
            "total_docs": summary.total_docs,
            "ready": ready,
            "attention": attention,
            "documents": documents,
        }))
    })
    .await
    .map_err(|error| error.to_string())?
}

fn engine_error(error: &EngineError) -> Value {
    json!({
        "success": false,
        "code": error.exit_code(),
        "error": error.to_string(),
    })
}

fn run_engine(
    app: AppHandle,
    hwnd: isize,
    report: Value,
    journal_path: String,
    control: ControlFlag,
) -> Value {
    let expected = match policy::ExpectedDocument::from_report(&report) {
        Ok(expected) => expected,
        Err(message) => {
            return json!({ "success": false, "code": 2, "error": message });
        }
    };
    let digest = expected_digest(&expected);
    let target = window::targets()
        .into_iter()
        .find(|target| target.hwnd == hwnd);
    let Some(target) = target else {
        return json!({
            "success": false,
            "code": 3,
            "error": format!("Окно 1С (hwnd {hwnd}) не найдено. Обновите список окон."),
        });
    };
    let Ok(mut screen) = UiaScreen::bind(target) else {
        return json!({
            "success": false,
            "code": 3,
            "error": "Окно 1С недоступно для UI Automation. Перезапустите базу.",
        });
    };
    screen.set_auto_activate(true);
    let journal = FileJournal::new(&journal_path);
    let progress = match journal.load() {
        Ok(Some(existing)) => existing,
        Ok(None) => Progress::new(digest.clone()),
        Err(message) => {
            return json!({ "success": false, "code": 3, "error": message });
        }
    };
    let sink_app = app;
    let sink: ProgressSink = Box::new(move |state: &Progress| {
        let _ = sink_app.emit(
            "autopilot-progress",
            serde_json::to_value(state).unwrap_or_default(),
        );
        Ok(())
    });
    let options = engine::RunOptions {
        require_costs: true,
        control: Some(control),
        ..Default::default()
    };
    match engine::Engine::with_options(screen, expected, progress, Some(sink), options) {
        Ok(mut engine) => match engine.run() {
            Ok(report) => report.to_json(),
            Err(error) => engine_error(&error),
        },
        Err(error) => engine_error(&error),
    }
}

/// Supervised fill of one document. Returns the final report; live progress
/// arrives on the `autopilot-progress` event (one event per journal save).
#[tauri::command]
pub async fn autopilot_run(
    app: AppHandle,
    state: State<'_, AutopilotState>,
    hwnd: isize,
    report: Value,
    journal: String,
) -> Result<Value, String> {
    if state
        .running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Ok(json!({
            "success": false,
            "code": 3,
            "error": "Автопилот уже выполняется. Дождитесь завершения.",
        }));
    }
    let control = std::sync::Arc::clone(&state.control);
    control.cancel.store(false, Ordering::SeqCst);
    control.paused.store(false, Ordering::SeqCst);
    control.advance.store(false, Ordering::SeqCst);
    let result = tauri::async_runtime::spawn_blocking(move || {
        run_engine(app, hwnd, report, journal, control)
    })
    .await
    .map_err(|error| error.to_string())?;
    state.running.store(false, Ordering::SeqCst);
    Ok(result)
}

/// Stop after the current row. The row in flight is never interrupted.
#[tauri::command]
pub fn autopilot_cancel(state: State<'_, AutopilotState>) {
    state.control.cancel.store(true, Ordering::SeqCst);
    state.control.paused.store(false, Ordering::SeqCst);
}

/// Pause before the next row/stage (the current row completes first).
#[tauri::command]
pub fn autopilot_pause(state: State<'_, AutopilotState>) {
    state.control.paused.store(true, Ordering::SeqCst);
}

/// Resume a paused run.
#[tauri::command]
pub fn autopilot_resume(state: State<'_, AutopilotState>) {
    state.control.paused.store(false, Ordering::SeqCst);
}

/// Step mode: block before every material row until `autopilot_next_step`.
#[tauri::command]
pub fn autopilot_set_step_mode(state: State<'_, AutopilotState>, enabled: bool) {
    state.control.step.store(enabled, Ordering::SeqCst);
    if !enabled {
        state.control.advance.store(false, Ordering::SeqCst);
    }
}

/// Release one step (no-op when step mode is off).
#[tauri::command]
pub fn autopilot_next_step(state: State<'_, AutopilotState>) {
    state.control.advance.store(true, Ordering::SeqCst);
}

/// Live control state for the console (reopen/resync).
#[tauri::command]
pub fn autopilot_control_state(state: State<'_, AutopilotState>) -> Value {
    json!({
        "running": state.running.load(Ordering::SeqCst),
        "paused": state.control.paused.load(Ordering::SeqCst),
        "step": state.control.step.load(Ordering::SeqCst),
    })
}

/// Re-read the journal of one document (panel rehydration).
#[tauri::command]
pub fn autopilot_progress(journal: String) -> Result<Value, String> {
    let loaded = FileJournal::new(&journal).load()?;
    Ok(loaded
        .map(|progress| serde_json::to_value(progress).unwrap_or_default())
        .unwrap_or(Value::Null))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_names_carry_the_digest_prefix() {
        let digest = "0123456789abcdef";
        let path = journal_path(digest);
        assert!(path.contains("autopilot"));
        assert!(path.contains("0123456789ab"));
        assert!(path.ends_with(".json"));
    }
}

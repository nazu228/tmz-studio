//! Autopilot integration: the live-proven UIA engine behind Tauri commands.
//!
//! The commands are thin adapters — every safety decision (journal-first
//! intents, single-shot inputs, exact window identity, supervised fills,
//! never saving the document) stays inside `chrysaor-uia`. The UI profile
//! (window title, department, warehouse) is per-deployment data the user
//! owns; nothing here widens the engine's guards.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_global_shortcut::GlobalShortcutExt;

use chrysaor_core::{catalog, config, db, molodezhka, policy};
use chrysaor_uia::engine::{self, ControlFlag, EngineError};
use chrysaor_uia::progress::{digest, expected_digest, FileJournal, Progress, ProgressSink};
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

    /// Global hotkey handler: Esc stops after the current row.
    pub fn hotkey_stop(&self) {
        if !self.running.load(Ordering::SeqCst) {
            return;
        }
        self.control.cancel.store(true, Ordering::SeqCst);
        self.control.paused.store(false, Ordering::SeqCst);
    }

    /// Global hotkey handler: Pause releases one step in step mode,
    /// otherwise toggles pause.
    pub fn hotkey_pause(&self) {
        if !self.running.load(Ordering::SeqCst) {
            return;
        }
        if self.control.step.load(Ordering::SeqCst) {
            self.control.advance.store(true, Ordering::SeqCst);
        } else {
            let paused = self.control.paused.load(Ordering::SeqCst);
            self.control.paused.store(!paused, Ordering::SeqCst);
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

/// Stable identity of a document inside a report: manual marks survive a
/// re-parse because the key is house + article, not the row order.
fn doc_key_of(report: &Value) -> String {
    let house = report
        .get("house_name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let article = report
        .get("expense_article_1c")
        .and_then(Value::as_str)
        .unwrap_or_default();
    format!("{}|{}", house, article)
}

/// Stable override identity: house + raw report section. Unlike the document
/// key (house + article), it does not change when the operator edits the
/// article or the items in the inline editor, so a saved edit always
/// re-applies to the same parsed document on reopen.
fn override_key(report: &Value) -> String {
    let house = report
        .get("house_name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let section = report
        .get("raw_section")
        .and_then(Value::as_str)
        .unwrap_or_default();
    format!("{}|{}", house, section)
}

/// One queue entry: what the UI shows plus the exact engine payload. The
/// journal name is derived from the report digest, so reopening the same
/// document resumes it (the engine refuses digests that changed). A saved
/// operator override replaces the parsed payload, re-validated here.
fn queue_entry_from_report(
    report: Value,
    doc_index: usize,
    doc_key: String,
    manual: bool,
) -> Value {
    let expected = policy::ExpectedDocument::from_report(&report);
    let ready = expected.is_ok();
    let issues = policy::document_issues(&report);
    // The journal path must exist even for not-ready documents: the engine
    // persists its journal through the run, and an empty path would fail the
    // very first save.
    let journal = journal_path(&digest(&report));
    json!({
        "doc_index": doc_index,
        "doc_key": doc_key,
        "house": report.get("house_name").cloned().unwrap_or_default(),
        "doc_date": report.get("doc_date").cloned().unwrap_or_default(),
        "article": report.get("expense_article_1c").cloned().unwrap_or_default(),
        "group": report.get("nomenclature_group_1c").cloned().unwrap_or_default(),
        "warehouse": report.get("warehouse").cloned().unwrap_or_default(),
        "items_count": report
            .get("items")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or_default(),
        "needs_review": report
            .get("needs_review")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        "status": report.get("status").cloned().unwrap_or_default(),
        "issues": issues.iter().map(policy::Issue::to_json).collect::<Vec<_>>(),
        "ready": ready,
        "manual": manual,
        "journal": journal,
        "report": report,
    })
}

/// The parsed report of one document, with the current profile fields
/// (department, warehouse) injected.
fn parsed_report(doc: &molodezhka::ReportDocument, department: &str) -> Value {
    let mut report = doc.to_json();
    report["department_1c"] = json!(department);
    report
}

/// The effective report of one document: the operator's saved override when
/// present (keyed by house + raw section, so an edited article still
/// matches), with the current profile fields winning over the stored copy so
/// a profile edit propagates. Returns the parsed document key for manual
/// marks, which stays stable across edits.
fn effective_report(
    database: &db::Db,
    report_id: &str,
    doc: &molodezhka::ReportDocument,
    department: &str,
    warehouse: &str,
) -> Result<(Value, String), String> {
    let parsed = parsed_report(doc, department);
    let key = doc_key_of(&parsed);
    if let Some(saved) = database.doc_overrides(report_id)?.get(&override_key(&parsed)) {
        if let Ok(mut edited) = serde_json::from_str::<Value>(saved) {
            edited["department_1c"] = json!(department);
            if !warehouse.trim().is_empty() {
                edited["warehouse"] = json!(warehouse.trim());
            }
            return Ok((edited, key));
        }
    }
    Ok((parsed, key))
}

fn journal_path(digest: &str) -> String {
    let prefix: String = digest.chars().take(12).collect();
    config::app_data_dir()
        .map(|dir| dir.join("autopilot").join(format!("{prefix}.json")))
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn file_sha256(path: &str) -> Result<(String, u64), String> {
    let bytes = std::fs::read(path).map_err(|error| format!("read {path}: {error}"))?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Ok((format!("{:x}", hasher.finalize()), bytes.len() as u64))
}

/// Keep a copy of every loaded report, like `report_workspace.save_path`:
/// reopening works even if the user removes the original file.
fn save_report_copy(app_dir: &Path, sha: &str, source: &str) -> Result<String, String> {
    let dir = app_dir.join("autopilot").join("reports");
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let extension = Path::new(source)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("xls");
    let target = dir.join(format!("{sha}.{extension}"));
    if !target.is_file() {
        std::fs::copy(source, &target).map_err(|error| error.to_string())?;
    }
    Ok(target.to_string_lossy().into_owned())
}

fn report_json(report: &db::SavedReport) -> Value {
    json!({
        "report_id": report.sha256,
        "filename": report.filename,
        "warehouse": report.warehouse,
        "period": report.period,
        "doc_date": report.doc_date,
        "size_bytes": report.size_bytes,
        "source_path": report.source_path,
        "saved_path": report.saved_path,
        "documents_count": report.documents_count,
        "ready_count": report.ready_count,
        "attention_count": report.attention_count,
        "opened_at": report.opened_at,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_queue(
    database: &db::Db,
    path: &str,
    warehouse: &str,
    department: &str,
    report_id_hint: Option<&str>,
    persist: bool,
    app_dir: &Path,
    display_filename: Option<&str>,
) -> Result<Value, String> {
    let warehouse = warehouse.trim();
    let department = department.trim();
    let summary = molodezhka::parse_file(database, path, warehouse, None)?;
    let (sha, size) = file_sha256(path)?;
    let report_id = report_id_hint.map(str::to_owned).unwrap_or_else(|| sha.clone());
    let filename = display_filename
        .map(str::to_owned)
        .unwrap_or_else(|| summary.filename.clone());
    let (saved_path, saved_at) = if persist {
        (
            save_report_copy(app_dir, &sha, path)?,
            chrono::Utc::now().to_rfc3339(),
        )
    } else {
        (path.to_string(), String::new())
    };
    let marks = database.manual_marks(&report_id)?;
    let documents: Vec<Value> = summary
        .documents
        .iter()
        .map(|doc| {
            let (report, key) =
                effective_report(database, &report_id, doc, department, warehouse)?;
            let manual = marks.contains(&key);
            Ok(queue_entry_from_report(report, doc.doc_index, key, manual))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let ready = documents
        .iter()
        .filter(|doc| doc["ready"].as_bool().unwrap_or(false))
        .count();
    let attention = documents.len() - ready;
    if persist {
        let doc_date = summary
            .documents
            .first()
            .map(|doc| doc.doc_date.clone())
            .unwrap_or_default();
        database.upsert_saved_report(&db::SavedReport {
            sha256: report_id.clone(),
            filename: filename.clone(),
            warehouse: summary.warehouse.clone(),
            period: summary.period.clone(),
            doc_date,
            size_bytes: size,
            source_path: path.to_string(),
            saved_path: saved_path.clone(),
            documents_count: documents.len(),
            ready_count: ready,
            attention_count: attention,
            opened_at: saved_at.clone(),
        })?;
    }
    Ok(json!({
        "report_id": report_id,
        "file": summary.file_path,
        "filename": filename,
        "warehouse": summary.warehouse,
        "period": summary.period,
        "total_docs": summary.total_docs,
        "ready": ready,
        "attention": attention,
        "documents": documents,
        "saved_path": saved_path,
        "saved_at": saved_at,
    }))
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
        let database = db::Db::open(&app_dir, &app_dir.join("samples"))?;
        build_queue(
            &database,
            &path,
            &warehouse,
            &department,
            None,
            true,
            &app_dir,
            None,
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Recent saved reports (legacy `GET /autopilot/reports`).
#[tauri::command]
pub async fn autopilot_reports() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let app_dir = config::app_data_dir()?;
        let database = db::Db::open(&app_dir, &app_dir.join("samples"))?;
        let reports = database.saved_reports(20)?;
        Ok(json!(
            reports.iter().map(report_json).collect::<Vec<Value>>()
        ))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Reopen a saved report copy (legacy `POST /autopilot/reopen`). The current
/// profile warehouse may re-key the parse: a typo in the first-load warehouse
/// no longer permanently locks the saved report.
#[tauri::command]
pub async fn autopilot_reopen(
    report_id: String,
    department: String,
    warehouse: Option<String>,
) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let app_dir = config::app_data_dir()?;
        let database = db::Db::open(&app_dir, &app_dir.join("samples"))?;
        let record = database
            .saved_report(&report_id)?
            .ok_or_else(|| format!("Отчёт {report_id} не найден"))?;
        if record.saved_path.is_empty() || !Path::new(&record.saved_path).is_file() {
            return Err(format!(
                "Сохранённая копия отчёта не найдена: {}",
                record.saved_path
            ));
        }
        let warehouse = warehouse
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(&record.warehouse)
            .to_string();
        if warehouse != record.warehouse {
            database.update_saved_report_warehouse(&report_id, &warehouse)?;
        }
        let result = build_queue(
            &database,
            &record.saved_path,
            &warehouse,
            &department,
            Some(&record.sha256),
            false,
            &app_dir,
            Some(&record.filename),
        )?;
        database.touch_saved_report(&report_id)?;
        Ok(result)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Persist or clear a manual completion mark (legacy `manual_marks.py`).
#[tauri::command]
pub async fn autopilot_set_manual(
    report_id: String,
    doc_key: String,
    marked: bool,
) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let app_dir = config::app_data_dir()?;
        let database = db::Db::open(&app_dir, &app_dir.join("samples"))?;
        database.set_manual_mark(&report_id, &doc_key, marked)?;
        Ok(json!({
            "success": true,
            "report_id": report_id,
            "doc_key": doc_key,
            "marked": marked,
        }))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Save the operator's confirmed edits of one queue document (the inline
/// editor's «Сохранить»). The document is confirmed by definition, so the
/// payload must pass the engine's own gate; it is then persisted as a
/// per-document override that survives a reopen of the same report, and the
/// journal is re-keyed to the edited document's digest so a resume never
/// mixes two different payloads.
#[tauri::command]
pub async fn autopilot_save_doc(
    report_id: String,
    report: Value,
) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let expected = policy::ExpectedDocument::from_report(&report)?;
        let digest = expected_digest(&expected);
        let journal = journal_path(&digest);
        // Keyed by house + raw section: stable against article/item edits.
        let key = override_key(&report);
        let serialized =
            serde_json::to_string(&report).map_err(|error| error.to_string())?;
        let app_dir = config::app_data_dir()?;
        let database = db::Db::open(&app_dir, &app_dir.join("samples"))?;
        database.set_doc_override(&report_id, &key, &serialized)?;
        Ok(json!({
            "success": true,
            "ready": true,
            "doc_key": key,
            "digest": digest,
            "journal": journal,
        }))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Reset the crash-recovery journal of one document. The operator closed the
/// draft (or explicitly wants a fresh start) and asks to forget the previous
/// run. Only `<app data>/autopilot/*.json` paths are accepted, so a bad UI
/// value can never delete an arbitrary file.
#[tauri::command]
pub fn autopilot_reset_journal(journal: String) -> Result<Value, String> {
    let app_dir = config::app_data_dir()?;
    let root = std::path::absolute(app_dir.join("autopilot"))
        .map_err(|error| error.to_string())?;
    let path = std::path::absolute(Path::new(&journal)).map_err(|error| error.to_string())?;
    let is_json = path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("json"));
    if !path.starts_with(&root) || !is_json {
        return Err("Журнал вне папки автопилота; сброс отменён.".into());
    }
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("Журнал не удалён: {error}")),
    }
    let _ = std::fs::remove_file(path.with_extension("json.tmp"));
    Ok(json!({ "success": true, "journal": journal }))
}

/// Knowledge base: catalog search (legacy `GET /autopilot/catalog`).
#[tauri::command]
pub async fn autopilot_kb_catalog(query: String, limit: usize) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let app_dir = config::app_data_dir()?;
        let database = db::Db::open(&app_dir, &app_dir.join("samples"))?;
        let count = database.catalog_count()?;
        let rows = database.search_catalog(&query, limit)?;
        Ok(json!({
            "count": count,
            "rows": rows.iter().map(|row| json!({
                "name": &row.name,
                "code": &row.code,
                "unit": &row.unit,
                "account": &row.account,
            })).collect::<Vec<Value>>(),
        }))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Knowledge base: article/purpose mappings (legacy `GET /autopilot/articles`).
#[tauri::command]
pub async fn autopilot_kb_articles() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let app_dir = config::app_data_dir()?;
        let database = db::Db::open(&app_dir, &app_dir.join("samples"))?;
        let articles = database.kb_known_articles()?;
        let purposes = database.kb_known_purposes()?;
        let mut unique: BTreeSet<String> = BTreeSet::new();
        let mappings = articles
            .iter()
            .map(|(raw, article)| {
                unique.insert(article.clone());
                json!({
                    "raw_section": raw,
                    "article_1c": article,
                    "purpose_1c": purposes.get(raw),
                })
            })
            .collect::<Vec<Value>>();
        Ok(json!({
            "articles": unique.into_iter().collect::<Vec<String>>(),
            "mappings": mappings,
        }))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Knowledge base: house-group datalist and saved rules.
#[tauri::command]
pub async fn autopilot_kb_house_groups() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let app_dir = config::app_data_dir()?;
        let database = db::Db::open(&app_dir, &app_dir.join("samples"))?;
        let groups = database.house_group_catalog_names()?;
        let rules = database.house_group_rule_rows()?;
        Ok(json!({
            "groups": groups,
            "rules": rules.iter().map(|rule| json!({
                "warehouse": &rule.warehouse,
                "house_name": &rule.house_name,
                "group_1c": &rule.group_1c,
            })).collect::<Vec<Value>>(),
        }))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Legacy `POST /autopilot/house-groups/import`: add datalist suggestions.
#[tauri::command]
pub async fn autopilot_kb_import_house_groups(items: Vec<String>) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let app_dir = config::app_data_dir()?;
        let database = db::Db::open(&app_dir, &app_dir.join("samples"))?;
        let added = database.add_house_group_names(&items)?;
        let groups = database.house_group_catalog_names()?;
        Ok(json!({ "added": added, "groups": groups }))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Legacy `POST /autopilot/house-group`: persist the house → group rule.
#[tauri::command]
pub async fn autopilot_kb_set_house_group(
    warehouse: String,
    house_name: String,
    group: String,
) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let app_dir = config::app_data_dir()?;
        let database = db::Db::open(&app_dir, &app_dir.join("samples"))?;
        database.set_house_group_rule(&warehouse, &house_name, &group)?;
        Ok(json!({ "success": true }))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Knowledge base: learned material mappings.
#[tauri::command]
pub async fn autopilot_kb_materials() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let app_dir = config::app_data_dir()?;
        let database = db::Db::open(&app_dir, &app_dir.join("samples"))?;
        let rules = database.material_rules()?;
        Ok(json!(rules.iter().map(|rule| json!({
            "raw_name": &rule.raw_name,
            "warehouse": &rule.warehouse,
            "nomenclature_1c": &rule.nomenclature,
            "unit": &rule.unit,
            "account_1c": &rule.account,
            "user_confirmed": rule.user_confirmed,
            "confidence": rule.confidence,
        })).collect::<Vec<Value>>()))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Legacy `POST /autopilot/teach`: remember a material mapping.
#[tauri::command]
pub async fn autopilot_kb_teach(
    raw_name: String,
    nomenclature: String,
    warehouse: String,
    unit: Option<String>,
    account: Option<String>,
) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let app_dir = config::app_data_dir()?;
        let database = db::Db::open(&app_dir, &app_dir.join("samples"))?;
        database.set_material_mapping(
            &raw_name,
            &warehouse,
            &nomenclature,
            unit.as_deref().unwrap_or("шт"),
            account.as_deref().unwrap_or("10.01"),
        )?;
        Ok(json!({
            "success": true,
            "raw_name": raw_name,
            "warehouse": warehouse,
            "matched_1c": nomenclature,
        }))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Legacy `POST /autopilot/undo-teach`.
#[tauri::command]
pub async fn autopilot_kb_undo_teach(raw_name: String, warehouse: String) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let app_dir = config::app_data_dir()?;
        let database = db::Db::open(&app_dir, &app_dir.join("samples"))?;
        let deleted = database.delete_material_mapping(&raw_name, &warehouse)?;
        Ok(json!({ "success": true, "deleted": deleted }))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Legacy `POST /autopilot/import-catalog`: add catalog names line-by-line.
#[tauri::command]
pub async fn autopilot_kb_import_catalog(text: String) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let app_dir = config::app_data_dir()?;
        let database = db::Db::open(&app_dir, &app_dir.join("samples"))?;
        let names: Vec<String> = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect();
        let added = database.kb_import_catalog(&names)?;
        let total = database.catalog_count()?;
        Ok(json!({ "added": added, "total": total }))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Load a materials base from a file: a plain `.txt`/`.csv` list (one name
/// per line) or an Excel/ODS sheet with recognized Код/Наименование/
/// Единица/Счет headers. New names are added; existing names refresh their
/// code/unit/account without touching the rest of the catalog.
#[tauri::command]
pub async fn autopilot_kb_import_catalog_file(path: String) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let app_dir = config::app_data_dir()?;
        let file = std::path::PathBuf::from(&path);
        let items = catalog::read_catalog_file(&file)?;
        let filename = file
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string();
        let database = db::Db::open(&app_dir, &app_dir.join("samples"))?;
        let import = database.kb_import_catalog_items(&items)?;
        let total = database.catalog_count()?;
        Ok(json!({
            "success": true,
            "file": path,
            "filename": filename,
            "submitted": import.submitted,
            "unique": import.unique,
            "added": import.added,
            "updated": import.updated,
            "total": total,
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

struct JobContext {
    report_id: String,
    doc_key: String,
    filename: String,
    house: String,
}

fn run_engine(
    app: AppHandle,
    hwnd: isize,
    report: Value,
    journal_path: String,
    control: ControlFlag,
    job: Option<JobContext>,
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
    let database = config::app_data_dir().ok().and_then(|app_dir| {
        db::Db::open(&app_dir, &app_dir.join("samples")).ok()
    });
    let job_id = match (database.as_ref(), job.as_ref()) {
        (Some(database), Some(context)) => database
            .start_job(
                &context.report_id,
                &context.doc_key,
                &context.filename,
                &context.house,
                &journal_path,
            )
            .ok(),
        _ => None,
    };
    let sink_app = app;
    let sink_journal = journal.clone();
    // The journal is part of the safety contract: every intent is persisted
    // BEFORE the input is sent, so a crash forbids an automatic replay and
    // the next run resumes from the recorded state (the CLI sink does the
    // same; the desktop shell previously only emitted the progress event,
    // which silently killed crash recovery).
    let sink: ProgressSink = Box::new(move |state: &Progress| {
        sink_journal.save(state)?;
        let _ = sink_app.emit(
            "autopilot-progress",
            serde_json::to_value(state).unwrap_or_default(),
        );
        Ok(())
    });
    let options = engine::RunOptions {
        require_costs: true,
        control: Some(control.clone()),
        ..Default::default()
    };
    let result = match engine::Engine::with_options(screen, expected, progress, Some(sink), options)
    {
        Ok(mut engine) => match engine.run() {
            Ok(report) => report.to_json(),
            Err(error) => engine_error(&error),
        },
        Err(error) => engine_error(&error),
    };
    if let (Some(database), Some(id)) = (database.as_ref(), job_id) {
        let status = if result.get("success").and_then(Value::as_bool) == Some(true) {
            "success"
        } else if control.cancel.load(Ordering::SeqCst) {
            "cancelled"
        } else {
            "failed"
        };
        let rows = result.get("rows").and_then(Value::as_u64).unwrap_or(0) as usize;
        let elapsed_ms = result
            .get("elapsed_ms")
            .and_then(Value::as_f64)
            .unwrap_or(0.0) as u64;
        let verify_ok = result
            .get("verify")
            .and_then(|verify| verify.get("ok"))
            .and_then(Value::as_bool);
        let error = result.get("error").and_then(Value::as_str).unwrap_or("");
        let _ = database.finish_job(id, status, rows, elapsed_ms, verify_ok, error);
    }
    // A verified success leaves nothing to resume: keep the journal only for
    // failed/cancelled runs. Otherwise the stale `form_id` would later refuse
    // a fresh document ("Сессия не создаёт второй документ") after the
    // operator closed the completed draft.
    if result.get("success").and_then(Value::as_bool) == Some(true) {
        let _ = std::fs::remove_file(&journal_path);
    }
    result
}

/// Supervised fill of one document. Returns the final report; live progress
/// arrives on the `autopilot-progress` event (one event per journal save).
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn autopilot_run(
    app: AppHandle,
    state: State<'_, AutopilotState>,
    hwnd: isize,
    report: Value,
    journal: String,
    report_id: Option<String>,
    doc_key: Option<String>,
    filename: Option<String>,
    house: Option<String>,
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
    let job = report_id.map(|report_id| JobContext {
        report_id,
        doc_key: doc_key.unwrap_or_default(),
        filename: filename.unwrap_or_default(),
        house: house.unwrap_or_default(),
    });
    // Global operator hotkeys for the duration of the run only: Esc stops
    // after the current row, Pause releases one step / toggles pause. They
    // are unregistered when the run ends so the rest of the desktop gets
    // its keys back.
    let _ = app.global_shortcut().register("Escape");
    let _ = app.global_shortcut().register("Pause");
    let run_app = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        run_engine(run_app, hwnd, report, journal, control, job)
    })
    .await;
    let _ = app.global_shortcut().unregister("Escape");
    let _ = app.global_shortcut().unregister("Pause");
    state.running.store(false, Ordering::SeqCst);
    let result = result.map_err(|error| error.to_string())?;
    Ok(result)
}

/// Recent autopilot runs from the local history (legacy `journal.history()`,
/// without the excluded posting records). Rows stuck `running` from a closed
/// or crashed app session are closed out as cancelled first — a live run is
/// never touched (the sweep only runs while no engine is active).
#[tauri::command]
pub async fn autopilot_jobs(
    state: State<'_, AutopilotState>,
    limit: Option<usize>,
) -> Result<Value, String> {
    let app_dir = config::app_data_dir()?;
    let database = db::Db::open(&app_dir, &app_dir.join("samples"))?;
    if !state.running.load(Ordering::SeqCst) {
        database.cancel_stale_running_jobs()?;
    }
    let jobs = database.autopilot_jobs(limit.unwrap_or(30).clamp(1, 200))?;
    Ok(json!({ "success": true, "jobs": jobs }))
}

/// Re-validate a queue document after the operator edits its fields.
/// Pure policy check: no database, no 1C interaction.
#[tauri::command]
pub fn autopilot_validate(report: Value) -> Value {
    match policy::ExpectedDocument::from_report(&report) {
        Ok(expected) => json!({
            "success": true,
            "ready": true,
            "error": Value::Null,
            "digest": expected_digest(&expected),
        }),
        Err(error) => json!({ "success": true, "ready": false, "error": error }),
    }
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

    fn confirmed_report() -> Value {
        json!({
            "status": "confirmed",
            "expense_article_status": "confirmed",
            "doc_date": "24.11.2026",
            "warehouse": "Основной склад",
            "house_name": "Дом 12",
            "purpose_1c": "Списание материалов",
            "comment_1c": "Дом 12",
            "account_debet": "20.01",
            "nomenclature_group_1c": "Материалы",
            "expense_article_1c": "Материальные расходы",
            "department_1c": "Демо",
            "items": [{
                "status": "confirmed",
                "raw_name": "Леска",
                "matched_1c": "Леска 3,0мм",
                "qty": "2",
                "unit": "шт",
            }],
        })
    }

    /// The queue entry is the UI/engine contract: readiness comes from the
    /// engine's own gate, and the journal path is keyed by the report
    /// digest — the same payload always maps to the same journal, an edited
    /// payload maps to a fresh one (never two payloads in one journal), and
    /// even a not-ready document gets a real path (the engine persists its
    /// journal through the run; an empty path would fail the first save).
    #[test]
    fn queue_entry_keys_the_journal_by_the_report_digest() {
        let report = confirmed_report();
        let entry =
            queue_entry_from_report(report.clone(), 0, doc_key_of(&report), false);
        assert_eq!(entry["ready"], json!(true));
        assert!(entry["issues"].as_array().unwrap().is_empty());
        assert_eq!(entry["doc_key"], json!("Дом 12|Материальные расходы"));
        assert!(entry["journal"].as_str().unwrap().ends_with(".json"));

        let again =
            queue_entry_from_report(report.clone(), 0, doc_key_of(&report), false);
        assert_eq!(entry["journal"], again["journal"]);

        let mut edited = report.clone();
        edited["items"][0]["qty"] = json!("3");
        let rekeyed =
            queue_entry_from_report(edited.clone(), 0, doc_key_of(&edited), false);
        assert_ne!(entry["journal"], rekeyed["journal"]);

        let mut attention = report;
        attention["status"] = json!("attention");
        attention["needs_review"] = json!(true);
        let entry =
            queue_entry_from_report(attention.clone(), 0, doc_key_of(&attention), false);
        assert_eq!(entry["ready"], json!(false));
        assert!(
            !entry["issues"].as_array().unwrap().is_empty(),
            "attention documents must explain themselves"
        );
        assert!(
            entry["journal"].as_str().unwrap().ends_with(".json"),
            "not-ready documents still need a real journal path"
        );
    }

    /// The operator may change the article in the inline editor. The override
    /// must still match on reopen: its key is house + raw section, while the
    /// document key (manual marks) follows the article.
    #[test]
    fn override_key_is_stable_against_article_edits() {
        let report = confirmed_report();
        let mut edited = report.clone();
        edited["expense_article_1c"] = json!("Другая статья затрат");
        edited["status"] = json!("confirmed");

        assert_eq!(override_key(&report), override_key(&edited));
        assert_ne!(doc_key_of(&report), doc_key_of(&edited));
        policy::ExpectedDocument::from_report(&edited)
            .expect("edited article still passes the gate");
    }
}

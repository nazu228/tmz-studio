//! Port of `sync_manager.DatabaseManager` (Phase 3): local SQLite at
//! `<app dir>/database/database.sqlite`, WAL mode, the five-table schema and
//! the default seed (organizations / warehouses / sample nomenclature).
//!
//! The cloud half of sync_manager (S3 push/pull, backups) is intentionally
//! NOT ported — the migration removes cloud sync entirely. Only the
//! local tables and the generation_history journal that `/api/generate`
//! writes remain.

use crate::config;
use crate::molodezhka::{DEFAULT_EXPENSE_ARTICLES, DEFAULT_HOUSES};
use crate::py_str::splitlines;
use rusqlite::{params, Connection, OpenFlags};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub fn db_path(app_dir: &Path) -> PathBuf {
    app_dir.join("database").join("database.sqlite")
}

/// The installed profile is built once per process; leaking keeps the legacy
/// `&'static` `Organization` shape without a lifetime refactor of the Excel
/// engine.
fn leak_str(value: String) -> &'static str {
    Box::leak(value.into_boxed_str())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HouseEntry {
    pub name: String,
    pub group: String,
    pub comment: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MaterialMapping {
    pub nomenclature: String,
    pub unit: String,
    pub account: String,
    pub user_confirmed: bool,
    pub confidence: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogRow {
    pub name: String,
    pub code: String,
    pub unit: String,
    pub account: String,
}

/// Result of a catalog file import: how many rows the file had, how many
/// distinct names, how many were new and how many existing rows were
/// refreshed.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct CatalogImport {
    pub submitted: usize,
    pub unique: usize,
    pub added: usize,
    pub updated: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HouseGroupRule {
    pub warehouse_key: String,
    pub house_key: String,
    pub warehouse: String,
    pub house_name: String,
    pub group_1c: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MaterialRule {
    pub raw_name: String,
    pub warehouse: String,
    pub nomenclature: String,
    pub unit: String,
    pub account: String,
    pub user_confirmed: bool,
    pub confidence: f64,
}

pub struct Db {
    conn: Connection,
}

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS organizations (
    key TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    label TEXT,
    short_name TEXT,
    section TEXT,
    badge_zone TEXT,
    responsible TEXT,
    dir_path TEXT,
    file_prefix TEXT,
    title_sheet1 TEXT,
    title_sheet2 TEXT,
    sheet1_name TEXT,
    sheet2_name TEXT,
    footer_org TEXT,
    col_widths TEXT
);
CREATE TABLE IF NOT EXISTS warehouses (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    org_key TEXT NOT NULL,
    name TEXT NOT NULL,
    display_order INTEGER DEFAULT 0,
    FOREIGN KEY (org_key) REFERENCES organizations(key) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS nomenclature_catalog (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT UNIQUE NOT NULL,
    standard_unit TEXT DEFAULT 'шт',
    default_account TEXT DEFAULT '10.01',
    last_used_date TEXT,
    use_count INTEGER DEFAULT 1
);
CREATE TABLE IF NOT EXISTS generation_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    timestamp TEXT NOT NULL,
    org_key TEXT NOT NULL,
    month TEXT NOT NULL,
    year TEXT NOT NULL,
    filename TEXT NOT NULL,
    filepath TEXT NOT NULL,
    rows_count INTEGER DEFAULT 0,
    size_bytes INTEGER DEFAULT 0,
    total_qty REAL DEFAULT 0.0
);
CREATE TABLE IF NOT EXISTS sync_metadata (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS kb_nomenclature_mapping (
    raw_name TEXT NOT NULL,
    warehouse TEXT NOT NULL DEFAULT 'Основной',
    nomenclature_1c TEXT NOT NULL,
    unit TEXT DEFAULT 'шт',
    account_1c TEXT DEFAULT '10.01',
    user_confirmed INTEGER DEFAULT 1,
    confidence REAL DEFAULT 1.0,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (raw_name, warehouse)
);
CREATE TABLE IF NOT EXISTS kb_expense_articles (
    raw_section TEXT PRIMARY KEY,
    article_1c TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS kb_expense_purposes (
    raw_section TEXT PRIMARY KEY,
    purpose_1c TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS kb_houses (
    raw_code TEXT PRIMARY KEY,
    house_name TEXT NOT NULL,
    nomenclature_group_1c TEXT NOT NULL,
    comment_1c TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS kb_house_group_rules (
    warehouse_key TEXT NOT NULL,
    house_key TEXT NOT NULL,
    warehouse TEXT NOT NULL,
    house_name TEXT NOT NULL,
    group_1c TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (warehouse_key, house_key)
);
CREATE TABLE IF NOT EXISTS kb_house_group_catalog (
    name_key TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS kb_1c_catalog (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT UNIQUE NOT NULL,
    code_1c TEXT,
    unit TEXT DEFAULT 'шт',
    account TEXT DEFAULT '10.01',
    category TEXT,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS kb_catalog_imports (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    imported_at TEXT NOT NULL,
    submitted_count INTEGER NOT NULL,
    unique_count INTEGER NOT NULL,
    added_count INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS autopilot_sessions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    created_at TEXT NOT NULL,
    source_file TEXT NOT NULL,
    month_year TEXT NOT NULL,
    total_houses INTEGER DEFAULT 0,
    total_docs INTEGER DEFAULT 0,
    total_items INTEGER DEFAULT 0,
    status TEXT DEFAULT 'pending'
);
"#;

/// Report workspace (legacy `report_workspace.py`): saved report copies,
/// their parse metadata, and manual completion marks. Added in schema 2.
const AUTOPILOT_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS autopilot_reports (
    sha256 TEXT PRIMARY KEY,
    filename TEXT NOT NULL,
    warehouse TEXT NOT NULL,
    period TEXT,
    doc_date TEXT,
    size_bytes INTEGER NOT NULL DEFAULT 0,
    source_path TEXT,
    saved_path TEXT,
    documents_count INTEGER NOT NULL DEFAULT 0,
    ready_count INTEGER NOT NULL DEFAULT 0,
    attention_count INTEGER NOT NULL DEFAULT 0,
    opened_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS autopilot_manual_marks (
    report_id TEXT NOT NULL,
    doc_key TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (report_id, doc_key)
);
CREATE TABLE IF NOT EXISTS autopilot_jobs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    report_id TEXT,
    doc_key TEXT,
    filename TEXT,
    house TEXT,
    journal TEXT,
    status TEXT NOT NULL,
    rows INTEGER NOT NULL DEFAULT 0,
    elapsed_ms INTEGER NOT NULL DEFAULT 0,
    verify_ok INTEGER,
    error TEXT,
    started_at TEXT NOT NULL,
    finished_at TEXT
);
"#;

/// Schema 4: case-folded catalog search column (`kb_1c_catalog.name_fold`,
/// backfilled in Rust because SQLite `lower()` folds ASCII only) and
/// persisted queue-document overrides so the operator's confirmed edits
/// survive a reopen of the same report. The column itself is added by
/// [`ensure_name_fold`] (idempotent — a rewound `user_version` re-runs the
/// migration on an already-upgraded file).
const V4_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS autopilot_doc_overrides (
    report_id TEXT NOT NULL,
    doc_key TEXT NOT NULL,
    report_json TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (report_id, doc_key)
);
"#;

/// Add `kb_1c_catalog.name_fold` unless it already exists.
fn ensure_name_fold(tx: &rusqlite::Transaction<'_>) -> Result<(), String> {
    let has_column: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('kb_1c_catalog')
             WHERE name = 'name_fold'",
            [],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    if has_column == 0 {
        tx.execute_batch(
            "ALTER TABLE kb_1c_catalog ADD COLUMN name_fold TEXT NOT NULL DEFAULT '';",
        )
        .map_err(|error| error.to_string())?;
    }
    Ok(())
}

pub const CURRENT_SCHEMA_VERSION: i64 = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyImport {
    pub source: PathBuf,
    pub target: PathBuf,
    pub bytes: u64,
}

/// One saved report copy in the local workspace (legacy
/// `report_workspace.reports`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedReport {
    pub sha256: String,
    pub filename: String,
    pub warehouse: String,
    pub period: String,
    pub doc_date: String,
    pub size_bytes: u64,
    pub source_path: String,
    pub saved_path: String,
    pub documents_count: usize,
    pub ready_count: usize,
    pub attention_count: usize,
    pub opened_at: String,
}

fn saved_report_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SavedReport> {
    Ok(SavedReport {
        sha256: row.get(0)?,
        filename: row.get(1)?,
        warehouse: row.get(2)?,
        period: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
        doc_date: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
        size_bytes: row.get::<_, i64>(5)? as u64,
        source_path: row.get::<_, Option<String>>(6)?.unwrap_or_default(),
        saved_path: row.get::<_, Option<String>>(7)?.unwrap_or_default(),
        documents_count: row.get::<_, i64>(8)? as usize,
        ready_count: row.get::<_, i64>(9)? as usize,
        attention_count: row.get::<_, i64>(10)? as usize,
        opened_at: row.get(11)?,
    })
}

/// One autopilot run in the local history (legacy `journal.history()`, without
/// the excluded posting records).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct AutopilotJob {
    pub id: i64,
    pub report_id: String,
    pub doc_key: String,
    pub filename: String,
    pub house: String,
    pub journal: String,
    pub status: String,
    pub rows: usize,
    pub elapsed_ms: u64,
    pub verify_ok: Option<bool>,
    pub error: String,
    pub started_at: String,
    pub finished_at: String,
}

fn autopilot_job_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AutopilotJob> {
    Ok(AutopilotJob {
        id: row.get(0)?,
        report_id: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
        doc_key: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
        filename: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
        house: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
        journal: row.get::<_, Option<String>>(5)?.unwrap_or_default(),
        status: row.get(6)?,
        rows: row.get::<_, i64>(7)? as usize,
        elapsed_ms: row.get::<_, i64>(8)? as u64,
        verify_ok: row.get::<_, Option<i64>>(9)?.map(|value| value != 0),
        error: row.get::<_, Option<String>>(10)?.unwrap_or_default(),
        started_at: row.get(11)?,
        finished_at: row.get::<_, Option<String>>(12)?.unwrap_or_default(),
    })
}

fn newer_schema_error(version: i64) -> String {
    format!(
        "База данных создана более новой версией (schema {version}, поддерживается {CURRENT_SCHEMA_VERSION}); файл не изменён."
    )
}

/// Escape LIKE wildcards so a query's `%` and `_` stay literal characters.
fn escape_like(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn copy_sqlite(source: &Path, target: &Path) -> Result<(), String> {
    if target.exists() {
        return Err(format!(
            "backup target already exists: {}",
            target.display()
        ));
    }
    let conn = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| error.to_string())?;
    conn.busy_timeout(Duration::from_secs(5))
        .map_err(|error| error.to_string())?;
    let target = target.to_string_lossy();
    conn.execute("VACUUM INTO ?1", params![target.as_ref()])
        .map_err(|error| error.to_string())?;
    Ok(())
}

fn validate_sqlite(path: &Path) -> Result<(), String> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| error.to_string())?;
    let check: String = conn
        .query_row("PRAGMA quick_check", [], |row| row.get(0))
        .map_err(|error| error.to_string())?;
    if check != "ok" {
        return Err(format!("SQLite quick_check failed: {check}"));
    }
    for table in [
        "organizations",
        "warehouses",
        "nomenclature_catalog",
        "generation_history",
    ] {
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                params![table],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())?;
        if count == 0 {
            return Err(format!("legacy database has no {table} table"));
        }
    }
    Ok(())
}

fn legacy_candidates() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("Programs"));
    }
    if let Some(program_files) = std::env::var_os("PROGRAMFILES") {
        roots.push(PathBuf::from(program_files));
    }
    if let Some(program_files_x86) = std::env::var_os("PROGRAMFILES(X86)") {
        roots.push(PathBuf::from(program_files_x86));
    }
    let mut candidates = Vec::new();
    for root in roots {
        for name in ["TMZ_Studio", "TMZ Studio"] {
            candidates.push(root.join(name).join("database").join("database.sqlite"));
        }
    }
    candidates
}

fn import_legacy_database_from(
    app_dir: &Path,
    source: &Path,
) -> Result<Option<LegacyImport>, String> {
    let target = db_path(app_dir);
    if target.exists() || !source.is_file() {
        return Ok(None);
    }
    let Some(parent) = target.parent() else {
        return Err("database path has no parent".to_string());
    };
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let backups = app_dir.join("backups");
    std::fs::create_dir_all(&backups).map_err(|error| error.to_string())?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S-%f");
    let backup = backups.join(format!("legacy-import-{stamp}.sqlite"));
    copy_sqlite(source, &backup)?;
    validate_sqlite(&backup)?;

    let temp = parent.join(format!(".legacy-import-{stamp}.sqlite"));
    std::fs::copy(&backup, &temp).map_err(|error| error.to_string())?;
    if target.exists() {
        let _ = std::fs::remove_file(&temp);
        return Ok(None);
    }
    std::fs::rename(&temp, &target).map_err(|error| error.to_string())?;
    let bytes = std::fs::metadata(&target)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    Ok(Some(LegacyImport {
        source: source.to_path_buf(),
        target,
        bytes,
    }))
}

/// One-time import of the previous installed app's database. The source is
/// opened read-only, copied through SQLite's `VACUUM INTO`, validated, and
/// only then renamed into place. An existing target is never overwritten.
pub fn import_legacy_database(app_dir: &Path) -> Result<Option<LegacyImport>, String> {
    if db_path(app_dir).exists() {
        return Ok(None);
    }
    let Some(source) = legacy_candidates()
        .into_iter()
        .find(|candidate| candidate.is_file())
    else {
        return Ok(None);
    };
    import_legacy_database_from(app_dir, &source)
}

impl Db {
    /// Open (creating if needed) and initialize the local database. Existing
    /// databases are migrated in place after a backup; only a genuinely new
    /// file is seeded.
    pub fn open(app_dir: &Path, samples_dir: &Path) -> Result<Self, String> {
        let path = db_path(app_dir);
        let existed = path
            .metadata()
            .map(|metadata| metadata.is_file() && metadata.len() > 0)
            .unwrap_or(false);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let conn = Connection::open(&path).map_err(|error| error.to_string())?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(|error| error.to_string())?;
        // Refuse a database written by a newer schema before switching the
        // journal mode or touching any other persistent setting.
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|error| error.to_string())?;
        if version > CURRENT_SCHEMA_VERSION {
            return Err(newer_schema_error(version));
        }
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(|error| error.to_string())?;
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(|error| error.to_string())?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(|error| error.to_string())?;
        let db = Db { conn };
        if let Err(error) = db.initialize(app_dir, samples_dir, existed) {
            if !existed {
                drop(db);
                let _ = std::fs::remove_file(&path);
            }
            return Err(error);
        }
        Ok(db)
    }

    fn initialize(&self, app_dir: &Path, samples_dir: &Path, existed: bool) -> Result<(), String> {
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|error| error.to_string())?;
        if version > CURRENT_SCHEMA_VERSION {
            return Err(newer_schema_error(version));
        }
        if existed {
            if version < CURRENT_SCHEMA_VERSION {
                let backup = self.backup_before_migration(app_dir, version)?;
                if let Err(error) = self.migrate(version) {
                    return Err(format!("{error}. Резервная копия: {}", backup.display()));
                }
                // Schema 4 added `kb_1c_catalog.name_fold`; rows created
                // before it need a Rust-side fold (SQLite `lower()` folds
                // ASCII only).
                self.backfill_name_fold()?;
                println!(
                    "database migrated from schema {version} to {CURRENT_SCHEMA_VERSION}; backup: {}",
                    backup.display()
                );
            }
            return Ok(());
        }

        self.migrate(0)?;
        self.seed_defaults(samples_dir)?;
        self.seed_knowledge_base()?;
        Ok(())
    }

    fn migrate(&self, from: i64) -> Result<(), String> {
        if from == CURRENT_SCHEMA_VERSION {
            return Ok(());
        }
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|error| error.to_string())?;
        match from {
            0 => {
                tx.execute_batch(SCHEMA_SQL)
                    .map_err(|error| error.to_string())?;
                tx.execute_batch(AUTOPILOT_SCHEMA_SQL)
                    .map_err(|error| error.to_string())?;
                tx.execute_batch(V4_SCHEMA_SQL)
                    .map_err(|error| error.to_string())?;
                ensure_name_fold(&tx)?;
                tx.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION)
                    .map_err(|error| error.to_string())?;
            }
            1 | 2 => {
                tx.execute_batch(AUTOPILOT_SCHEMA_SQL)
                    .map_err(|error| error.to_string())?;
                tx.execute_batch(V4_SCHEMA_SQL)
                    .map_err(|error| error.to_string())?;
                ensure_name_fold(&tx)?;
                tx.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION)
                    .map_err(|error| error.to_string())?;
            }
            3 => {
                tx.execute_batch(V4_SCHEMA_SQL)
                    .map_err(|error| error.to_string())?;
                ensure_name_fold(&tx)?;
                tx.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION)
                    .map_err(|error| error.to_string())?;
            }
            other => return Err(format!("Нет миграции с версии схемы {other}")),
        }
        tx.commit().map_err(|error| error.to_string())?;
        let check: String = self
            .conn
            .query_row("PRAGMA quick_check", [], |row| row.get(0))
            .map_err(|error| error.to_string())?;
        if check != "ok" {
            return Err(format!("Проверка целостности базы не прошла: {check}"));
        }
        Ok(())
    }

    fn backup_before_migration(&self, app_dir: &Path, from: i64) -> Result<PathBuf, String> {
        let dir = app_dir.join("backups");
        std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S-%f");
        let path = dir.join(format!(
            "database-v{from}-to-v{CURRENT_SCHEMA_VERSION}-{stamp}.sqlite"
        ));
        let _: (i64, i64, i64) = self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .map_err(|error| error.to_string())?;
        let target = path.to_string_lossy();
        self.conn
            .execute("VACUUM INTO ?1", params![target.as_ref()])
            .map_err(|error| error.to_string())?;
        Ok(path)
    }

    /// Fold every catalog name that has no fold yet (`name_fold` arrived in
    /// schema 4). Idempotent: a no-op on fresh and already-folded databases.
    fn backfill_name_fold(&self) -> Result<(), String> {
        let mut statement = self
            .conn
            .prepare("SELECT id, name FROM kb_1c_catalog WHERE name_fold = ''")
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| error.to_string())?;
        let mut collected = Vec::new();
        for row in rows {
            collected.push(row.map_err(|error| error.to_string())?);
        }
        for (id, name) in collected {
            self.conn
                .execute(
                    "UPDATE kb_1c_catalog SET name_fold = ?2 WHERE id = ?1",
                    params![id, name.to_lowercase()],
                )
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    pub fn record_legacy_import(&self, source: &Path, bytes: u64) -> Result<(), String> {
        let now = chrono::Local::now()
            .format("%Y-%m-%dT%H:%M:%S%.6f")
            .to_string();
        for (key, value) in [
            ("legacy_imported_at", now),
            ("legacy_source", source.display().to_string()),
            ("legacy_source_bytes", bytes.to_string()),
        ] {
            self.conn
                .execute(
                    "INSERT OR REPLACE INTO sync_metadata (key, value) VALUES (?1, ?2)",
                    params![key, value],
                )
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    /// Domain organizations stored in the local database. The desktop shell
    /// installs these at boot so the UI and the Excel engine use the imported
    /// legacy profile (real names, warehouses, titles, widths) instead of the
    /// built-in demo definitions. Strings are leaked once: the profile lives
    /// for the whole process and `Organization` keeps the legacy `&'static`
    /// shape used by the Excel engine.
    pub fn organization_profile(&self) -> Result<Vec<config::Organization>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT key, name, label, short_name, section, badge_zone, responsible,
                        file_prefix, title_sheet1, title_sheet2, sheet1_name, sheet2_name,
                        footer_org, col_widths
                 FROM organizations ORDER BY rowid",
            )
            .map_err(|error| error.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                let mut fields = Vec::with_capacity(14);
                for index in 0..14 {
                    fields.push(row.get::<_, Option<String>>(index)?);
                }
                Ok(fields)
            })
            .map_err(|error| error.to_string())?;
        let mut collected: Vec<Vec<Option<String>>> = Vec::new();
        for row in rows {
            collected.push(row.map_err(|error| error.to_string())?);
        }
        drop(stmt);

        let mut orgs = Vec::with_capacity(collected.len());
        for fields in collected {
            let field = |index: usize| fields[index].clone().unwrap_or_default();
            let key = field(0);
            if key.is_empty() {
                continue;
            }
            let warehouses: Vec<String> = {
                let mut stmt = self
                    .conn
                    .prepare(
                        "SELECT name FROM warehouses WHERE org_key = ?1
                         ORDER BY display_order, id",
                    )
                    .map_err(|error| error.to_string())?;
                let rows = stmt
                    .query_map([&key], |row| row.get::<_, String>(0))
                    .map_err(|error| error.to_string())?;
                let mut names = Vec::new();
                for name in rows {
                    names.push(name.map_err(|error| error.to_string())?);
                }
                names
            };
            let widths: Vec<f64> = serde_json::from_str(&field(13)).unwrap_or_default();
            orgs.push(config::Organization {
                key: leak_str(key.clone()),
                name: leak_str(field(1)),
                label: leak_str(field(2)),
                short_name: leak_str(field(3)),
                section: leak_str(field(4)),
                badge_zone: leak_str(field(5)),
                responsible: leak_str(field(6)),
                dir_path: config::reports_home()
                    .join(&key)
                    .to_string_lossy()
                    .into_owned(),
                file_prefix: leak_str(field(7)),
                title_sheet1: leak_str(field(8)),
                title_sheet2: leak_str(field(9)),
                sheet1_name: leak_str(field(10)),
                sheet2_name: leak_str(field(11)),
                footer_org: leak_str(field(12)),
                warehouses: Box::leak(
                    warehouses
                        .into_iter()
                        .map(leak_str)
                        .collect::<Vec<_>>()
                        .into_boxed_slice(),
                ),
                col_widths: Box::leak(widths.into_boxed_slice()),
            });
        }
        Ok(orgs)
    }

    /// Save (or refresh) the report workspace record after a successful parse.
    pub fn upsert_saved_report(&self, report: &SavedReport) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO autopilot_reports
                 (sha256, filename, warehouse, period, doc_date, size_bytes,
                  source_path, saved_path, documents_count, ready_count,
                  attention_count, opened_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(sha256) DO UPDATE SET
                   filename = excluded.filename,
                   warehouse = excluded.warehouse,
                   period = excluded.period,
                   doc_date = excluded.doc_date,
                   size_bytes = excluded.size_bytes,
                   source_path = excluded.source_path,
                   saved_path = excluded.saved_path,
                   documents_count = excluded.documents_count,
                   ready_count = excluded.ready_count,
                   attention_count = excluded.attention_count,
                   opened_at = excluded.opened_at",
                params![
                    report.sha256,
                    report.filename,
                    report.warehouse,
                    report.period,
                    report.doc_date,
                    report.size_bytes as i64,
                    report.source_path,
                    report.saved_path,
                    report.documents_count as i64,
                    report.ready_count as i64,
                    report.attention_count as i64,
                    report.opened_at,
                ],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Mark a saved report as opened (the workspace list is newest-first).
    pub fn touch_saved_report(&self, sha256: &str) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE autopilot_reports SET opened_at = ?2 WHERE sha256 = ?1",
                params![sha256, chrono::Utc::now().to_rfc3339()],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Re-key a saved report under a corrected warehouse (the profile
    /// warehouse passed on reopen). House-group and material rules are
    /// warehouse-keyed, so the stored value must follow the actual parse.
    pub fn update_saved_report_warehouse(
        &self,
        sha256: &str,
        warehouse: &str,
    ) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE autopilot_reports SET warehouse = ?2 WHERE sha256 = ?1",
                params![sha256, warehouse.trim()],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub fn saved_report(&self, sha256: &str) -> Result<Option<SavedReport>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT sha256, filename, warehouse, period, doc_date, size_bytes,
                        source_path, saved_path, documents_count, ready_count,
                        attention_count, opened_at
                 FROM autopilot_reports WHERE sha256 = ?1",
            )
            .map_err(|error| error.to_string())?;
        let mut rows = stmt
            .query_map([sha256], saved_report_from_row)
            .map_err(|error| error.to_string())?;
        match rows.next() {
            Some(row) => Ok(Some(row.map_err(|error| error.to_string())?)),
            None => Ok(None),
        }
    }

    pub fn saved_reports(&self, limit: usize) -> Result<Vec<SavedReport>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT sha256, filename, warehouse, period, doc_date, size_bytes,
                        source_path, saved_path, documents_count, ready_count,
                        attention_count, opened_at
                 FROM autopilot_reports
                 ORDER BY opened_at DESC, rowid DESC LIMIT ?1",
            )
            .map_err(|error| error.to_string())?;
        let rows = stmt
            .query_map([limit as i64], saved_report_from_row)
            .map_err(|error| error.to_string())?;
        let mut collected = Vec::new();
        for row in rows {
            collected.push(row.map_err(|error| error.to_string())?);
        }
        Ok(collected)
    }

    /// Persist a manual completion mark (legacy `manual_marks.py`). A report
    /// may be marked manually only while it is not posted; posting is not
    /// ported, so the mark is always local and reversible.
    pub fn set_manual_mark(
        &self,
        report_id: &str,
        doc_key: &str,
        marked: bool,
    ) -> Result<(), String> {
        if marked {
            self.conn
                .execute(
                    "INSERT OR IGNORE INTO autopilot_manual_marks
                     (report_id, doc_key, created_at) VALUES (?1, ?2, ?3)",
                    params![report_id, doc_key, chrono::Utc::now().to_rfc3339()],
                )
                .map_err(|error| error.to_string())?;
        } else {
            self.conn
                .execute(
                    "DELETE FROM autopilot_manual_marks
                     WHERE report_id = ?1 AND doc_key = ?2",
                    params![report_id, doc_key],
                )
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    pub fn manual_marks(&self, report_id: &str) -> Result<BTreeSet<String>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT doc_key FROM autopilot_manual_marks
                 WHERE report_id = ?1 ORDER BY doc_key",
            )
            .map_err(|error| error.to_string())?;
        let rows = stmt
            .query_map([report_id], |row| row.get::<_, String>(0))
            .map_err(|error| error.to_string())?;
        let mut marks = BTreeSet::new();
        for row in rows {
            marks.insert(row.map_err(|error| error.to_string())?);
        }
        Ok(marks)
    }

    /// Record the start of one autopilot run. Returns the row id used by
    /// [`Db::finish_job`].
    pub fn start_job(
        &self,
        report_id: &str,
        doc_key: &str,
        filename: &str,
        house: &str,
        journal: &str,
    ) -> Result<i64, String> {
        let now = chrono::Utc::now().to_rfc3339();
        self.conn
            .execute(
                "INSERT INTO autopilot_jobs
                 (report_id, doc_key, filename, house, journal, status, started_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'running', ?6)",
                params![report_id, doc_key, filename, house, journal, now],
            )
            .map_err(|error| error.to_string())?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn finish_job(
        &self,
        id: i64,
        status: &str,
        rows: usize,
        elapsed_ms: u64,
        verify_ok: Option<bool>,
        error: &str,
    ) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE autopilot_jobs
                 SET status = ?2, rows = ?3, elapsed_ms = ?4, verify_ok = ?5,
                     error = ?6, finished_at = ?7
                 WHERE id = ?1",
                params![
                    id,
                    status,
                    rows as i64,
                    elapsed_ms as i64,
                    verify_ok.map(|value| if value { 1i64 } else { 0i64 }),
                    error,
                    chrono::Utc::now().to_rfc3339(),
                ],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub fn autopilot_jobs(&self, limit: usize) -> Result<Vec<AutopilotJob>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, report_id, doc_key, filename, house, journal, status,
                        rows, elapsed_ms, verify_ok, error, started_at, finished_at
                 FROM autopilot_jobs ORDER BY id DESC LIMIT ?1",
            )
            .map_err(|error| error.to_string())?;
        let rows = stmt
            .query_map([limit as i64], autopilot_job_from_row)
            .map_err(|error| error.to_string())?;
        let mut collected = Vec::new();
        for row in rows {
            collected.push(row.map_err(|error| error.to_string())?);
        }
        Ok(collected)
    }

    /// Close out job rows left `running` by a previous (crashed or closed)
    /// application session. Only begun before the last two minutes are
    /// touched, so a live run of another app instance (or a run started
    /// between the sweep and the read) is never mislabelled.
    pub fn cancel_stale_running_jobs(&self) -> Result<usize, String> {
        let finished_at = chrono::Utc::now().to_rfc3339();
        let cancelled = self
            .conn
            .execute(
                "UPDATE autopilot_jobs
                 SET status = 'cancelled', error = 'Прогон прерван (приложение закрыто)',
                     finished_at = ?1
                 WHERE status = 'running'
                   AND julianday(started_at) < julianday('now', '-2 minutes')",
                params![finished_at],
            )
            .map_err(|error| error.to_string())?;
        Ok(cancelled)
    }

    /// Persist the operator-confirmed report of one queue document. The
    /// override is applied when the same report is reopened, so inline edits
    /// survive instead of silently reverting to the parsed file.
    pub fn set_doc_override(
        &self,
        report_id: &str,
        doc_key: &str,
        report_json: &str,
    ) -> Result<(), String> {
        let now = chrono::Local::now()
            .format("%Y-%m-%dT%H:%M:%S%.6f")
            .to_string();
        self.conn
            .execute(
                "INSERT OR REPLACE INTO autopilot_doc_overrides
                 (report_id, doc_key, report_json, updated_at) VALUES (?1, ?2, ?3, ?4)",
                params![report_id, doc_key, report_json, now],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Saved document overrides for one report: `doc_key -> report JSON`.
    pub fn doc_overrides(
        &self,
        report_id: &str,
    ) -> Result<std::collections::BTreeMap<String, String>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT doc_key, report_json FROM autopilot_doc_overrides
                 WHERE report_id = ?1",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([report_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| error.to_string())?;
        let mut collected = std::collections::BTreeMap::new();
        for row in rows {
            let (key, json) = row.map_err(|error| error.to_string())?;
            collected.insert(key, json);
        }
        Ok(collected)
    }

    /// Seeded once, exactly like `MolodezhkaKnowledgeBase.init_kb_tables`.
    fn seed_knowledge_base(&self) -> Result<(), String> {
        let now = chrono::Local::now()
            .format("%Y-%m-%dT%H:%M:%S%.6f")
            .to_string();
        let articles: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM kb_expense_articles", [], |row| {
                row.get(0)
            })
            .map_err(|error| error.to_string())?;
        if articles == 0 {
            for (raw, article) in DEFAULT_EXPENSE_ARTICLES {
                self.conn
                    .execute(
                        "INSERT OR REPLACE INTO kb_expense_articles
                         (raw_section, article_1c, updated_at) VALUES (?1, ?2, ?3)",
                        params![raw.trim(), article.trim(), now],
                    )
                    .map_err(|error| error.to_string())?;
            }
        }
        let houses: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM kb_houses", [], |row| row.get(0))
            .map_err(|error| error.to_string())?;
        if houses == 0 {
            for (code, name, group, comment) in DEFAULT_HOUSES {
                self.conn
                    .execute(
                        "INSERT OR REPLACE INTO kb_houses
                         (raw_code, house_name, nomenclature_group_1c, comment_1c, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![code, name, group, comment, now],
                    )
                    .map_err(|error| error.to_string())?;
            }
        }
        Ok(())
    }

    /// `_seed_default_data`: organizations + warehouses from the domain
    /// config, nomenclature from samples, sync metadata stamps.
    fn seed_defaults(&self, samples_dir: &Path) -> Result<(), String> {
        for org in config::org_definitions() {
            let col_widths = serde_json::to_string(&org.col_widths.to_vec())
                .unwrap_or_else(|_| "[]".to_string());
            self.conn
                .execute(
                    "INSERT OR REPLACE INTO organizations
                     (key, name, label, short_name, section, badge_zone, responsible,
                      dir_path, file_prefix, title_sheet1, title_sheet2, sheet1_name,
                      sheet2_name, footer_org, col_widths)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
                    params![
                        org.key,
                        org.name,
                        org.label,
                        org.short_name,
                        org.section,
                        org.badge_zone,
                        org.responsible,
                        org.dir_path,
                        org.file_prefix,
                        org.title_sheet1,
                        org.title_sheet2,
                        org.sheet1_name,
                        org.sheet2_name,
                        org.footer_org,
                        col_widths,
                    ],
                )
                .map_err(|error| error.to_string())?;
            for (index, warehouse) in org.warehouses.iter().enumerate() {
                self.conn
                    .execute(
                        "INSERT INTO warehouses (org_key, name, display_order)
                         VALUES (?1, ?2, ?3)",
                        params![org.key, warehouse, (index + 1) as i64],
                    )
                    .map_err(|error| error.to_string())?;
            }
        }
        self.seed_nomenclature(samples_dir)?;
        let now = chrono::Utc::now();
        let iso = now.format("%Y-%m-%dT%H:%M:%S%.6f+00:00").to_string();
        self.conn
            .execute(
                "INSERT OR REPLACE INTO sync_metadata (key, value) VALUES ('version', '1')",
                [],
            )
            .map_err(|error| error.to_string())?;
        self.conn
            .execute(
                "INSERT OR REPLACE INTO sync_metadata (key, value) VALUES ('created_at', ?1)",
                params![iso],
            )
            .map_err(|error| error.to_string())?;
        self.conn
            .execute(
                "INSERT OR REPLACE INTO sync_metadata (key, value) VALUES ('last_modified', ?1)",
                params![iso],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    fn seed_nomenclature(&self, samples_dir: &Path) -> Result<(), String> {
        let path = samples_dir.join("sample_names.txt");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Ok(());
        };
        for name in splitlines(&text) {
            let clean = name.trim();
            if clean.is_empty() {
                continue;
            }
            self.conn
                .execute(
                    "INSERT OR IGNORE INTO nomenclature_catalog
                     (name, standard_unit, default_account) VALUES (?1, 'шт', '10.01')",
                    params![clean],
                )
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    /// Legacy `handle_post_generate` side effect. The original reads
    /// `result.get("size_bytes", 0)` — a key that does not exist in the
    /// generate result (it is `file_size`), so the row always stores 0.
    /// The quirk is ported as-is; fixing it is deferred to the Phase 7
    /// cleanup pass (nothing reads size_bytes today).
    #[allow(clippy::too_many_arguments)]
    pub fn record_generation(
        &self,
        org_key: &str,
        month: &str,
        year: &str,
        filename: &str,
        filepath: &str,
        rows_count: usize,
        total_qty: f64,
    ) -> Result<(), String> {
        // Python: datetime.datetime.now().isoformat() — local time,
        // microseconds, no timezone suffix.
        let timestamp = chrono::Local::now()
            .format("%Y-%m-%dT%H:%M:%S%.6f")
            .to_string();
        self.conn
            .execute(
                "INSERT INTO generation_history
                 (timestamp, org_key, month, year, filename, filepath, rows_count, size_bytes, total_qty)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,0,?8)",
                params![timestamp, org_key, month, year, filename, filepath, rows_count as i64, total_qty],
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn normalize_kb_key(value: &str) -> String {
        value
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    }

    pub fn kb_known_articles(&self) -> Result<BTreeMap<String, String>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT raw_section, article_1c FROM kb_expense_articles
                 ORDER BY updated_at, rowid",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| error.to_string())?;
        let mut result = BTreeMap::new();
        for row in rows {
            let (raw, article) = row.map_err(|error| error.to_string())?;
            result.insert(Self::normalize_kb_key(&raw), article.trim().to_string());
        }
        Ok(result)
    }

    pub fn kb_known_purposes(&self) -> Result<BTreeMap<String, String>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT raw_section, purpose_1c FROM kb_expense_purposes
                 ORDER BY updated_at, rowid",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| error.to_string())?;
        let mut result = BTreeMap::new();
        for row in rows {
            let (raw, purpose) = row.map_err(|error| error.to_string())?;
            result.insert(Self::normalize_kb_key(&raw), purpose.trim().to_string());
        }
        Ok(result)
    }

    pub fn kb_known_houses(&self) -> Result<BTreeMap<String, HouseEntry>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT raw_code, house_name, nomenclature_group_1c, comment_1c
                 FROM kb_houses",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    HouseEntry {
                        name: row.get(1)?,
                        group: row.get(2)?,
                        comment: row.get(3)?,
                    },
                ))
            })
            .map_err(|error| error.to_string())?;
        let mut result = BTreeMap::new();
        for row in rows {
            let (code, entry) = row.map_err(|error| error.to_string())?;
            result.insert(code, entry);
        }
        Ok(result)
    }

    pub fn kb_house_group_rules(&self) -> Result<BTreeMap<(String, String), String>, String> {
        let mut statement = self
            .conn
            .prepare("SELECT warehouse_key, house_key, group_1c FROM kb_house_group_rules")
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    (row.get::<_, String>(0)?, row.get::<_, String>(1)?),
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|error| error.to_string())?;
        let mut result = BTreeMap::new();
        for row in rows {
            let (key, group) = row.map_err(|error| error.to_string())?;
            result.insert(key, group);
        }
        Ok(result)
    }

    pub fn kb_catalog_1c(&self) -> Result<Vec<String>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT name FROM kb_1c_catalog
                 UNION SELECT name FROM nomenclature_catalog
                 ORDER BY name",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())
    }

    pub fn kb_material_mapping(
        &self,
        raw_name: &str,
        warehouse: &str,
    ) -> Result<Option<MaterialMapping>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT nomenclature_1c, unit, account_1c, user_confirmed, confidence
                 FROM kb_nomenclature_mapping WHERE raw_name = ?1 AND warehouse = ?2",
            )
            .map_err(|error| error.to_string())?;
        let mut rows = statement
            .query_map(params![raw_name.trim(), warehouse.trim()], |row| {
                Ok(MaterialMapping {
                    nomenclature: row.get(0)?,
                    unit: row.get(1)?,
                    account: row.get(2)?,
                    user_confirmed: row.get::<_, i64>(3)? != 0,
                    confidence: row.get(4)?,
                })
            })
            .map_err(|error| error.to_string())?;
        match rows.next() {
            Some(row) => row.map(Some).map_err(|error| error.to_string()),
            None => Ok(None),
        }
    }

    /// Import a user's 1C catalog list (the one-time migration path and the
    /// review UI both land here). Returns the number of newly added names.
    pub fn kb_import_catalog(&self, names: &[String]) -> Result<usize, String> {
        let items: Vec<crate::catalog::CatalogItem> = names
            .iter()
            .map(|name| crate::catalog::CatalogItem {
                name: name.clone(),
                code_1c: None,
                unit: None,
                account: None,
            })
            .collect();
        Ok(self.kb_import_catalog_items(&items)?.added)
    }

    /// Import parsed catalog rows: new names are added, existing names get
    /// their code/unit/account refreshed (only the provided columns are
    /// overwritten). Mirrors new names into `nomenclature_catalog` and logs
    /// the import like the legacy base upload did.
    pub fn kb_import_catalog_items(
        &self,
        items: &[crate::catalog::CatalogItem],
    ) -> Result<CatalogImport, String> {
        let submitted = items.len();
        let mut unique: Vec<&crate::catalog::CatalogItem> = Vec::new();
        {
            let mut seen = std::collections::HashSet::new();
            for item in items {
                let name = item.name.trim();
                if name.is_empty() {
                    continue;
                }
                if seen.insert(name.to_string()) {
                    unique.push(item);
                }
            }
        }
        if unique.is_empty() {
            return Err("Файл не содержит ни одного наименования материала".into());
        }
        let now = chrono::Local::now()
            .format("%Y-%m-%dT%H:%M:%S%.6f")
            .to_string();
        let mut added = 0usize;
        let mut updated = 0usize;
        for item in &unique {
            let name = item.name.trim();
            let unit = item.unit.as_deref().unwrap_or("шт");
            let account = item.account.as_deref().unwrap_or("10.01");
            let inserted = self
                .conn
                .execute(
                    "INSERT OR IGNORE INTO kb_1c_catalog
                        (name, name_fold, code_1c, unit, account, updated_at)
                     VALUES (?1, ?6, ?2, ?3, ?4, ?5)",
                    params![name, item.code_1c, unit, account, now, name.to_lowercase()],
                )
                .map_err(|error| error.to_string())?;
            if inserted == 1 {
                added += 1;
                self.conn
                    .execute(
                        "INSERT OR IGNORE INTO nomenclature_catalog
                            (name, standard_unit, default_account)
                         VALUES (?1, ?2, ?3)",
                        params![name, unit, account],
                    )
                    .map_err(|error| error.to_string())?;
                continue;
            }
            let changed = self
                .conn
                .execute(
                    "UPDATE kb_1c_catalog SET
                        code_1c = COALESCE(?1, code_1c),
                        unit = COALESCE(?2, unit),
                        account = COALESCE(?3, account),
                        updated_at = ?4
                     WHERE name = ?5",
                    params![item.code_1c, item.unit, item.account, now, name],
                )
                .map_err(|error| error.to_string())?;
            updated += changed;
        }
        self.conn
            .execute(
                "INSERT INTO kb_catalog_imports
                    (imported_at, submitted_count, unique_count, added_count)
                 VALUES (?1, ?2, ?3, ?4)",
                params![now, submitted as i64, unique.len() as i64, added as i64],
            )
            .map_err(|error| error.to_string())?;
        Ok(CatalogImport {
            submitted,
            unique: unique.len(),
            added,
            updated,
        })
    }

    pub fn catalog_count(&self) -> Result<i64, String> {
        self.conn
            .query_row("SELECT COUNT(*) FROM kb_1c_catalog", [], |row| row.get(0))
            .map_err(|error| error.to_string())
    }

    /// Catalog search for the knowledge-base section. Empty query returns the
    /// full list (bounded by `limit`). Matches are case-insensitive for
    /// Cyrillic too (the fold column; SQLite `lower()` folds ASCII only) and
    /// LIKE wildcards in the query are literal characters.
    pub fn search_catalog(&self, query: &str, limit: usize) -> Result<Vec<CatalogRow>, String> {
        let folded = query.trim().to_lowercase();
        let pattern = format!("%{}%", escape_like(&folded));
        let limit = limit.clamp(1, 200) as i64;
        let mut statement = self
            .conn
            .prepare(
                "SELECT name, COALESCE(code_1c, ''), COALESCE(unit, ''), COALESCE(account, '')
                 FROM kb_1c_catalog
                 WHERE name_fold LIKE ?1 ESCAPE '\\'
                 ORDER BY name
                 LIMIT ?2",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map(params![pattern, limit], |row| {
                Ok(CatalogRow {
                    name: row.get(0)?,
                    code: row.get(1)?,
                    unit: row.get(2)?,
                    account: row.get(3)?,
                })
            })
            .map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())
    }

    pub fn house_group_catalog_names(&self) -> Result<Vec<String>, String> {
        let mut statement = self
            .conn
            .prepare("SELECT name FROM kb_house_group_catalog ORDER BY name")
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())
    }

    /// Legacy `import_house_group_names`: add datalist suggestions, return
    /// how many new names were added.
    pub fn add_house_group_names(&self, names: &[String]) -> Result<usize, String> {
        let now = chrono::Local::now()
            .format("%Y-%m-%dT%H:%M:%S%.6f")
            .to_string();
        let mut added = 0usize;
        for name in names {
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            let key = collapse_key(name);
            let changed = self
                .conn
                .execute(
                    "INSERT OR IGNORE INTO kb_house_group_catalog (name_key, name, updated_at)
                     VALUES (?1, ?2, ?3)",
                    params![key, name, now],
                )
                .map_err(|error| error.to_string())?;
            added += changed;
        }
        Ok(added)
    }

    pub fn house_group_rule_rows(&self) -> Result<Vec<HouseGroupRule>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT warehouse_key, house_key, warehouse, house_name, group_1c
                 FROM kb_house_group_rules
                 ORDER BY house_name",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok(HouseGroupRule {
                    warehouse_key: row.get(0)?,
                    house_key: row.get(1)?,
                    warehouse: row.get(2)?,
                    house_name: row.get(3)?,
                    group_1c: row.get(4)?,
                })
            })
            .map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())
    }

    /// Save a house → nomenclature group rule. The parser looks it up by
    /// `(normalized warehouse, normalized house name)`, so the keys must use
    /// the same normalization as `molodezhka::normalized_key`.
    pub fn set_house_group_rule(
        &self,
        warehouse: &str,
        house_name: &str,
        group_1c: &str,
    ) -> Result<(), String> {
        let warehouse = warehouse.trim();
        let house_name = house_name.trim();
        let group = group_1c.trim();
        if warehouse.is_empty() || house_name.is_empty() {
            return Err("Не указан склад или дом для правила группы.".into());
        }
        if group.is_empty() || group.chars().count() > 500 {
            return Err("Укажите точное название группы одной строкой, до 500 символов.".into());
        }
        if group.chars().any(|ch| ch.is_control()) {
            return Err("Название группы не должно содержать управляющих символов.".into());
        }
        let now = chrono::Local::now()
            .format("%Y-%m-%dT%H:%M:%S%.6f")
            .to_string();
        self.conn
            .execute(
                "INSERT OR REPLACE INTO kb_house_group_rules
                 (warehouse_key, house_key, warehouse, house_name, group_1c, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    collapse_key(warehouse),
                    collapse_key(house_name),
                    warehouse,
                    house_name,
                    group,
                    now
                ],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub fn material_rules(&self) -> Result<Vec<MaterialRule>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT raw_name, warehouse, nomenclature_1c, unit, account_1c,
                        user_confirmed, confidence
                 FROM kb_nomenclature_mapping
                 ORDER BY raw_name, warehouse",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok(MaterialRule {
                    raw_name: row.get(0)?,
                    warehouse: row.get(1)?,
                    nomenclature: row.get(2)?,
                    unit: row.get(3)?,
                    account: row.get(4)?,
                    user_confirmed: row.get::<_, i64>(5)? != 0,
                    confidence: row.get(6)?,
                })
            })
            .map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())
    }

    /// User-confirmed material mapping (`teach`). The parser consults it
    /// before fuzzy matching on the next parse.
    pub fn set_material_mapping(
        &self,
        raw_name: &str,
        warehouse: &str,
        nomenclature: &str,
        unit: &str,
        account: &str,
    ) -> Result<(), String> {
        let raw_name = raw_name.trim();
        let warehouse = warehouse.trim();
        let nomenclature = nomenclature.trim();
        if raw_name.is_empty() || nomenclature.is_empty() {
            return Err("Укажите исходное и точное наименование материала.".into());
        }
        let now = chrono::Local::now()
            .format("%Y-%m-%dT%H:%M:%S%.6f")
            .to_string();
        self.conn
            .execute(
                "INSERT OR REPLACE INTO kb_nomenclature_mapping
                 (raw_name, warehouse, nomenclature_1c, unit, account_1c,
                  user_confirmed, confidence, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 1, 1.0, ?6)",
                params![
                    raw_name,
                    warehouse,
                    nomenclature,
                    unit.trim(),
                    account.trim(),
                    now
                ],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub fn delete_material_mapping(
        &self,
        raw_name: &str,
        warehouse: &str,
    ) -> Result<usize, String> {
        self.conn
            .execute(
                "DELETE FROM kb_nomenclature_mapping WHERE raw_name = ?1 AND warehouse = ?2",
                params![raw_name.trim(), warehouse.trim()],
            )
            .map_err(|error| error.to_string())
    }
}

/// Same normalization as `molodezhka::normalized_key`: the house-group rule
/// key must match the parser's lookup exactly.
fn collapse_key(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("chrysaor-db-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn schema_and_seed_match_legacy() {
        let app_dir = temp_dir("seed");
        std::env::set_var("CHRYSAOR_REPORTS_HOME", app_dir.join("reports"));
        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("db");
        std::env::remove_var("CHRYSAOR_REPORTS_HOME");

        let tables: Vec<String> = db
            .conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
            .expect("prepare")
            .query_map([], |row| row.get::<_, String>(0))
            .expect("query")
            .filter_map(Result::ok)
            .collect();
        for expected in [
            "organizations",
            "warehouses",
            "nomenclature_catalog",
            "generation_history",
            "sync_metadata",
            "kb_nomenclature_mapping",
            "kb_expense_articles",
            "kb_expense_purposes",
            "kb_houses",
            "kb_house_group_rules",
            "kb_1c_catalog",
            "kb_catalog_imports",
            "autopilot_sessions",
        ] {
            assert!(tables.iter().any(|name| name == expected), "{expected}");
        }

        let orgs: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM organizations", [], |row| row.get(0))
            .expect("count");
        assert_eq!(orgs, 2);
        let warehouses: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM warehouses", [], |row| row.get(0))
            .expect("count");
        assert_eq!(warehouses, 7); // 5 gorod + 2 dom
        let version: String = db
            .conn
            .query_row(
                "SELECT value FROM sync_metadata WHERE key='version'",
                [],
                |row| row.get(0),
            )
            .expect("version");
        assert_eq!(version, "1");
        let _ = std::fs::remove_dir_all(&app_dir);
    }

    #[test]
    fn knowledge_base_seeds_and_reads() {
        let app_dir = temp_dir("kb");
        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("db");

        let articles = db.kb_known_articles().expect("articles");
        assert_eq!(articles.len(), 13);
        assert_eq!(
            articles.get("косметический ремонт моп").map(String::as_str),
            Some("Косметический ремонт мест общего пользования")
        );

        let houses = db.kb_known_houses().expect("houses");
        assert_eq!(houses.len(), 18);
        assert_eq!(
            houses.get("D01").map(|house| house.group.as_str()),
            Some("МКД Демо-дом 1, Жильцы")
        );

        assert!(db.kb_catalog_1c().expect("catalog").is_empty());
        let added = db
            .kb_import_catalog(&[
                "Леска 3,0мм".into(),
                "Леска 3,0мм".into(),
                "Перчатки х/б".into(),
            ])
            .expect("import");
        assert_eq!(added, 2);
        let catalog = db.kb_catalog_1c().expect("catalog");
        assert_eq!(catalog, vec!["Леска 3,0мм", "Перчатки х/б"]);
        let _ = std::fs::remove_dir_all(&app_dir);
    }

    #[test]
    fn record_generation_keeps_legacy_quirks() {
        let app_dir = temp_dir("history");
        std::env::set_var("CHRYSAOR_REPORTS_HOME", app_dir.join("reports"));
        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("db");
        std::env::remove_var("CHRYSAOR_REPORTS_HOME");

        db.record_generation(
            "gorod",
            "Ноябрь",
            "2026",
            "ф.xlsx",
            "C:\\out\\ф.xlsx",
            3,
            35.5,
        )
        .expect("record");

        let (timestamp, size_bytes, total_qty): (String, i64, f64) = db
            .conn
            .query_row(
                "SELECT timestamp, size_bytes, total_qty FROM generation_history",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("row");
        assert!(timestamp.contains('T'), "isoformat: {timestamp}");
        assert_eq!(size_bytes, 0); // legacy quirk: `size_bytes` key never exists
        assert_eq!(total_qty, 35.5);
        let _ = std::fs::remove_dir_all(&app_dir);
    }

    #[test]
    fn reopen_preserves_rows_and_does_not_reseed() {
        let app_dir = temp_dir("reopen");
        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("db");
        let warehouses: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM warehouses", [], |row| row.get(0))
            .expect("warehouses");
        db.conn
            .execute(
                "INSERT INTO kb_1c_catalog (name, unit, account, updated_at)
                 VALUES ('Custom item', 'шт', '10.01', '2026-01-01T00:00:00')",
                [],
            )
            .expect("custom catalog");
        db.record_generation(
            "gorod",
            "Август",
            "2026",
            "custom.xlsx",
            "C:\\out\\custom.xlsx",
            1,
            1.0,
        )
        .expect("history");
        drop(db);

        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("reopen");
        let custom: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM kb_1c_catalog WHERE name = 'Custom item'",
                [],
                |row| row.get(0),
            )
            .expect("custom");
        assert_eq!(custom, 1);
        let history: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM generation_history", [], |row| {
                row.get(0)
            })
            .expect("history");
        assert_eq!(history, 1);
        let after: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM warehouses", [], |row| row.get(0))
            .expect("warehouses");
        assert_eq!(after, warehouses);

        db.conn
            .execute("DELETE FROM organizations", [])
            .expect("clear organizations");
        db.conn
            .execute("DELETE FROM kb_expense_articles", [])
            .expect("clear articles");
        db.conn
            .execute("DELETE FROM kb_houses", [])
            .expect("clear houses");
        drop(db);

        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("reopen empty");
        for (table, what) in [
            ("organizations", "organizations"),
            ("kb_expense_articles", "articles"),
            ("kb_houses", "houses"),
        ] {
            let count: i64 = db
                .conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .expect(what);
            assert_eq!(count, 0, "{what} were reseeded");
        }
        let _ = std::fs::remove_dir_all(&app_dir);
    }

    #[test]
    fn legacy_schema_migration_backs_up_and_keeps_rows() {
        let app_dir = temp_dir("migrate");
        let path = db_path(&app_dir);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("db dir");
        {
            let conn = Connection::open(&path).expect("legacy db");
            conn.execute_batch(
                "CREATE TABLE organizations (key TEXT PRIMARY KEY, name TEXT NOT NULL);
                 INSERT INTO organizations (key, name) VALUES ('legacy', 'Legacy Org');",
            )
            .expect("legacy schema");
        }

        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("migrate");
        let version: i64 = db
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("version");
        assert_eq!(version, CURRENT_SCHEMA_VERSION);
        let name: String = db
            .conn
            .query_row(
                "SELECT name FROM organizations WHERE key = 'legacy'",
                [],
                |row| row.get(0),
            )
            .expect("legacy row");
        assert_eq!(name, "Legacy Org");
        let backups: Vec<String> = std::fs::read_dir(app_dir.join("backups"))
            .expect("backups")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            backups
                .iter()
                .any(|name| name.starts_with(&format!("database-v0-to-v{CURRENT_SCHEMA_VERSION}-"))),
            "{backups:?}"
        );
        let kb_houses: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='kb_houses'",
                [],
                |row| row.get(0),
            )
            .expect("kb_houses");
        assert_eq!(kb_houses, 1);
        let _ = std::fs::remove_dir_all(&app_dir);
    }

    #[test]
    fn newer_schema_is_refused_without_touching_the_file() {
        let app_dir = temp_dir("downgrade");
        let path = db_path(&app_dir);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("db dir");
        {
            let conn = Connection::open(&path).expect("db");
            conn.execute_batch(
                "CREATE TABLE keep (value TEXT NOT NULL);
                 INSERT INTO keep (value) VALUES ('keep');
                 PRAGMA user_version = 999;",
            )
            .expect("schema");
        }

        let before = std::fs::read(&path).expect("before");
        let error = match Db::open(&app_dir, Path::new("nonexistent-samples")) {
            Ok(_) => panic!("newer schema must be refused"),
            Err(error) => error,
        };
        assert!(error.contains("более новой"), "{error}");
        let after = std::fs::read(&path).expect("after");
        assert_eq!(before, after);

        let conn = Connection::open(&path).expect("reopen");
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("version");
        assert_eq!(version, 999);
        let value: String = conn
            .query_row("SELECT value FROM keep", [], |row| row.get(0))
            .expect("keep");
        assert_eq!(value, "keep");
        let _ = std::fs::remove_dir_all(&app_dir);
    }

    #[test]
    fn legacy_import_is_read_only_and_idempotent() {
        let source_dir = temp_dir("legacy-source");
        let source = source_dir.join("legacy.sqlite");
        {
            let conn = Connection::open(&source).expect("source");
            conn.execute_batch(
                "CREATE TABLE organizations (key TEXT PRIMARY KEY, name TEXT NOT NULL);
                 CREATE TABLE warehouses (id INTEGER PRIMARY KEY, org_key TEXT, name TEXT);
                 CREATE TABLE nomenclature_catalog (id INTEGER PRIMARY KEY, name TEXT);
                 CREATE TABLE generation_history (id INTEGER PRIMARY KEY, filename TEXT);
                 INSERT INTO organizations (key, name) VALUES ('legacy', 'Legacy Org');
                 INSERT INTO nomenclature_catalog (id, name) VALUES (1, 'Legacy item');",
            )
            .expect("source schema");
        }
        let source_before = std::fs::read(&source).expect("source bytes");
        let app_dir = temp_dir("legacy-target");

        let imported = import_legacy_database_from(&app_dir, &source)
            .expect("import")
            .expect("legacy database found");
        assert!(imported.target.exists());
        assert_eq!(
            source_before,
            std::fs::read(&source).expect("source bytes after")
        );

        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("open imported");
        db.record_legacy_import(&imported.source, imported.bytes)
            .expect("legacy metadata");
        let item: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM nomenclature_catalog WHERE name = 'Legacy item'",
                [],
                |row| row.get(0),
            )
            .expect("legacy item");
        assert_eq!(item, 1);
        let source_meta: String = db
            .conn
            .query_row(
                "SELECT value FROM sync_metadata WHERE key = 'legacy_source'",
                [],
                |row| row.get(0),
            )
            .expect("legacy source metadata");
        assert_eq!(source_meta, source.display().to_string());

        let backups: Vec<String> = std::fs::read_dir(app_dir.join("backups"))
            .expect("backups")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            backups
                .iter()
                .any(|name| name.starts_with("legacy-import-")),
            "{backups:?}"
        );
        assert!(
            backups
                .iter()
                .any(|name| name.starts_with(&format!("database-v0-to-v{CURRENT_SCHEMA_VERSION}-"))),
            "{backups:?}"
        );
        assert!(import_legacy_database_from(&app_dir, &source)
            .expect("second import")
            .is_none());
        let _ = std::fs::remove_dir_all(&app_dir);
        let _ = std::fs::remove_dir_all(&source_dir);
    }

    #[test]
    fn organization_profile_reads_the_local_database() {
        let app_dir = temp_dir("org-profile");
        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("db");
        db.conn
            .execute(
                "UPDATE organizations SET name = ?1, label = ?2, file_prefix = ?3,
                 col_widths = ?4 WHERE key = 'gorod'",
                params!["ООО Тест", "🏢 Тест", "Тест", "[1.0,2.0]"],
            )
            .unwrap();
        db.conn
            .execute("DELETE FROM warehouses WHERE org_key = 'gorod'", [])
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO warehouses (org_key, name, display_order)
                 VALUES ('gorod','Склад А',0),('gorod','Склад Б',1)",
                [],
            )
            .unwrap();
        let orgs = db.organization_profile().expect("profile");
        let gorod = orgs.iter().find(|org| org.key == "gorod").expect("gorod");
        assert_eq!(gorod.name, "ООО Тест");
        assert_eq!(gorod.label, "🏢 Тест");
        assert_eq!(gorod.file_prefix, "Тест");
        assert_eq!(gorod.warehouses.to_vec(), vec!["Склад А", "Склад Б"]);
        assert_eq!(gorod.col_widths.to_vec(), vec![1.0, 2.0]);
        assert!(gorod.dir_path.ends_with("gorod"));
        let _ = std::fs::remove_dir_all(&app_dir);
    }

    #[test]
    fn saved_reports_and_manual_marks_roundtrip() {
        let app_dir = temp_dir("report-workspace");
        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("db");
        let report = SavedReport {
            sha256: "abc123".into(),
            filename: "report.xls".into(),
            warehouse: "Молодежка".into(),
            period: "Ноябрь 2026".into(),
            doc_date: "24.11.2026".into(),
            size_bytes: 4096,
            source_path: "C:/src/report.xls".into(),
            saved_path: "C:/app/report.xls".into(),
            documents_count: 3,
            ready_count: 2,
            attention_count: 1,
            opened_at: "2026-11-30T12:00:00+00:00".into(),
        };
        db.upsert_saved_report(&report).expect("save");
        assert_eq!(
            db.saved_report("abc123").expect("get"),
            Some(report.clone())
        );
        assert_eq!(db.saved_reports(10).expect("list"), vec![report]);
        assert!(db.manual_marks("abc123").expect("marks").is_empty());
        db.set_manual_mark("abc123", "Дом 1|Статья", true)
            .expect("mark");
        assert!(db
            .manual_marks("abc123")
            .expect("marks")
            .contains("Дом 1|Статья"));
        db.set_manual_mark("abc123", "Дом 1|Статья", false)
            .expect("unmark");
        assert!(db.manual_marks("abc123").expect("marks").is_empty());
        let _ = std::fs::remove_dir_all(&app_dir);
    }

    #[test]
    fn autopilot_jobs_roundtrip() {
        let app_dir = temp_dir("job-history");
        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("db");
        let id = db
            .start_job(
                "abc123",
                "Дом 1|Статья",
                "report.xls",
                "Дом 1",
                "C:/app/journal.json",
            )
            .expect("start");
        assert!(id > 0);
        assert_eq!(db.autopilot_jobs(10).expect("list").len(), 1);
        let running = &db.autopilot_jobs(10).expect("list")[0];
        assert_eq!(running.status, "running");
        assert_eq!(running.filename, "report.xls");
        assert!(running.finished_at.is_empty());
        db.finish_job(id, "failed", 7, 1234, Some(false), "Не найдена подсказка")
            .expect("finish");
        let job = &db.autopilot_jobs(10).expect("list")[0];
        assert_eq!(job.status, "failed");
        assert_eq!(job.rows, 7);
        assert_eq!(job.elapsed_ms, 1234);
        assert_eq!(job.verify_ok, Some(false));
        assert_eq!(job.error, "Не найдена подсказка");
        assert!(!job.finished_at.is_empty());
        let _ = std::fs::remove_dir_all(&app_dir);
    }

    #[test]
    fn schema_one_upgrades_to_two_without_data_loss() {
        let app_dir = temp_dir("schema-v2");
        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("db");
        let before: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM organizations", [], |row| row.get(0))
            .expect("orgs before");
        db.conn
            .execute_batch(
                "DROP TABLE autopilot_reports;
                 DROP TABLE autopilot_manual_marks;
                 DROP TABLE autopilot_jobs;
                 PRAGMA user_version = 1;",
            )
            .expect("simulate schema 1");
        drop(db);

        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("reopen");
        let version: i64 = db
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("version");
        assert_eq!(version, CURRENT_SCHEMA_VERSION);
        let after: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM organizations", [], |row| row.get(0))
            .expect("orgs after");
        assert_eq!(before, after);
        let tables: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table'
                 AND name IN ('autopilot_reports', 'autopilot_manual_marks', 'autopilot_jobs')",
                [],
                |row| row.get(0),
            )
            .expect("new tables");
        assert_eq!(tables, 3);
        let backups: Vec<String> = std::fs::read_dir(app_dir.join("backups"))
            .expect("backups")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            backups
                .iter()
                .any(|name| name.starts_with(&format!("database-v1-to-v{CURRENT_SCHEMA_VERSION}-"))),
            "{backups:?}"
        );
        let _ = std::fs::remove_dir_all(&app_dir);
    }

    #[test]
    fn catalog_item_import_updates_existing_rows() {
        let app_dir = temp_dir("catalog-items");
        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("db");

        let first = db
            .kb_import_catalog_items(&[
                crate::catalog::CatalogItem {
                    name: "Моп 40см".into(),
                    code_1c: Some("00012".into()),
                    unit: Some("шт".into()),
                    account: Some("10.01".into()),
                },
                crate::catalog::CatalogItem {
                    name: "Моп 40см".into(),
                    code_1c: None,
                    unit: None,
                    account: None,
                },
                crate::catalog::CatalogItem {
                    name: "Ведро 12л".into(),
                    code_1c: None,
                    unit: None,
                    account: None,
                },
            ])
            .expect("import");
        assert_eq!(
            first,
            CatalogImport {
                submitted: 3,
                unique: 2,
                added: 2,
                updated: 0
            }
        );

        let second = db
            .kb_import_catalog_items(&[
                crate::catalog::CatalogItem {
                    name: "Моп 40см".into(),
                    code_1c: Some("00099".into()),
                    unit: Some("компл".into()),
                    account: None,
                },
                crate::catalog::CatalogItem {
                    name: "Перчатки х/б".into(),
                    code_1c: None,
                    unit: None,
                    account: None,
                },
            ])
            .expect("reimport");
        assert_eq!(
            second,
            CatalogImport {
                submitted: 2,
                unique: 2,
                added: 1,
                updated: 1
            }
        );

        let rows = db.search_catalog("Моп", 10).expect("search");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].code, "00099");
        assert_eq!(rows[0].unit, "компл");
        assert_eq!(rows[0].account, "10.01");
        assert_eq!(
            db.catalog_count().expect("count"),
            (first.unique + second.added) as i64
        );
        let _ = std::fs::remove_dir_all(&app_dir);
    }

    #[test]
    fn knowledge_base_management_roundtrip() {
        let app_dir = temp_dir("kb-manage");
        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("db");

        let added = db
            .kb_import_catalog(&["Тестовый материал".into(), "Тестовый материал".into()])
            .expect("import");
        assert_eq!(added, 1);
        let rows = db.search_catalog("Тестовый", 10).expect("search");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "Тестовый материал");
        assert!(db.catalog_count().expect("count") >= 1);

        assert_eq!(
            db.add_house_group_names(&["Группа А".into(), "Группа А".into(), "Группа Б".into()])
                .expect("names"),
            2
        );
        let names = db.house_group_catalog_names().expect("catalog names");
        assert!(names.contains(&"Группа А".to_string()));

        db.set_house_group_rule(
            "  Молодежка  ",
            "ул. Дубравная,  д.13",
            "МКД Дубравная 13, Жильцы",
        )
        .expect("rule");
        let rules = db.house_group_rule_rows().expect("rules");
        let rule = rules
            .iter()
            .find(|rule| rule.group_1c == "МКД Дубравная 13, Жильцы")
            .expect("rule row");
        assert_eq!(rule.warehouse_key, "молодежка");
        assert_eq!(rule.house_key, "ул. дубравная, д.13");
        assert!(db.set_house_group_rule("Молодежка", "дом", " ").is_err());

        db.set_material_mapping("Леска", "Молодежка", "Леска 2,0мм", "шт", "10.01")
            .expect("teach");
        let mapping = db
            .kb_material_mapping("Леска", "Молодежка")
            .expect("mapping")
            .expect("some");
        assert_eq!(mapping.nomenclature, "Леска 2,0мм");
        assert!(mapping.user_confirmed);
        assert!(db
            .material_rules()
            .expect("material rules")
            .iter()
            .any(|rule| rule.raw_name == "Леска"));
        assert_eq!(
            db.delete_material_mapping("Леска", "Молодежка")
                .expect("undo"),
            1
        );
        assert!(db
            .kb_material_mapping("Леска", "Молодежка")
            .expect("mapping")
            .is_none());

        let _ = std::fs::remove_dir_all(&app_dir);
    }

    /// Regression (v1.4.4 suggestion lock): SQLite `LIKE` folds ASCII case
    /// only, so a lowercase Cyrillic query returned nothing and the operator
    /// could not pick the exact name from the suggestions.
    #[test]
    fn catalog_search_is_case_insensitive_for_cyrillic() {
        let app_dir = temp_dir("catalog-case");
        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("db");
        db.kb_import_catalog(&["Перчатки х/б".into(), "Леска 3,0мм".into()])
            .expect("import");

        let rows = db.search_catalog("перчатки", 10).expect("search");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "Перчатки х/б");

        let rows = db.search_catalog("ЛЕСКА", 10).expect("search");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "Леска 3,0мм");

        let _ = std::fs::remove_dir_all(&app_dir);
    }

    /// LIKE wildcards in a query must stay literal: 1C names often contain
    /// `_`, and a wildcard `_` silently matched wrong suggestions.
    #[test]
    fn catalog_search_escapes_like_wildcards() {
        let app_dir = temp_dir("catalog-escape");
        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("db");
        db.kb_import_catalog(&[
            "Банкетка UD_Берта БМ-4".into(),
            "Банкетка UD-Берта БМ-4".into(),
        ])
        .expect("import");

        let rows = db.search_catalog("UD_Берта", 10).expect("search");
        assert_eq!(rows.len(), 1, "the underscore must not match the dash");
        assert_eq!(rows[0].name, "Банкетка UD_Берта БМ-4");

        let rows = db.search_catalog("100%", 10).expect("search");
        assert!(rows.is_empty(), "percent must not widen the match");

        let _ = std::fs::remove_dir_all(&app_dir);
    }

    #[test]
    fn doc_overrides_roundtrip_and_replace() {
        let app_dir = temp_dir("doc-overrides");
        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("db");

        db.set_doc_override("sha-1", "Дом 12|Статья", r#"{"status":"confirmed"}"#)
            .expect("set");
        db.set_doc_override("sha-1", "Дом 14|Статья", r#"{"status":"confirmed"}"#)
            .expect("set");
        db.set_doc_override("sha-2", "Дом 12|Статья", r#"{"status":"confirmed"}"#)
            .expect("set");

        let overrides = db.doc_overrides("sha-1").expect("list");
        assert_eq!(overrides.len(), 2);
        assert_eq!(overrides["Дом 12|Статья"], r#"{"status":"confirmed"}"#);

        // Re-saving the same document replaces instead of duplicating.
        db.set_doc_override(
            "sha-1",
            "Дом 12|Статья",
            r#"{"status":"confirmed","qty":2}"#,
        )
        .expect("replace");
        let overrides = db.doc_overrides("sha-1").expect("list");
        assert_eq!(overrides.len(), 2);
        assert!(overrides["Дом 12|Статья"].contains("\"qty\":2"));

        // Overrides are scoped per report.
        assert_eq!(db.doc_overrides("sha-2").expect("list").len(), 1);
        assert!(db.doc_overrides("sha-404").expect("list").is_empty());

        let _ = std::fs::remove_dir_all(&app_dir);
    }

    #[test]
    fn stale_running_jobs_are_cancelled() {
        let app_dir = temp_dir("stale-jobs");
        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("db");
        let running = db
            .start_job("sha", "Дом 12|Статья", "report.xls", "Дом 12", "job.json")
            .expect("start");
        let done = db
            .start_job("sha", "Дом 14|Статья", "report.xls", "Дом 14", "job2.json")
            .expect("start");
        db.finish_job(done, "success", 3, 1000, Some(true), "")
            .expect("finish");

        // A fresh `running` row may belong to a live run of another app
        // instance: the sweep must leave it alone.
        assert_eq!(db.cancel_stale_running_jobs().expect("sweep"), 0);
        let fresh = db
            .autopilot_jobs(10)
            .expect("jobs")
            .into_iter()
            .find(|job| job.id == running)
            .unwrap();
        assert_eq!(fresh.status, "running");

        // A crashed or closed app leaves the row `running` forever; once it
        // is older than the grace window the sweep closes it out.
        db.conn
            .execute(
                "UPDATE autopilot_jobs SET started_at = '2020-01-01T00:00:00+00:00' WHERE id = ?1",
                params![running],
            )
            .expect("age the row");
        assert_eq!(db.cancel_stale_running_jobs().expect("sweep"), 1);
        assert_eq!(db.cancel_stale_running_jobs().expect("sweep again"), 0);
        let jobs = db.autopilot_jobs(10).expect("jobs");
        let stale = jobs.iter().find(|job| job.id == running).unwrap();
        assert_eq!(stale.status, "cancelled");
        assert_eq!(stale.error, "Прогон прерван (приложение закрыто)");
        let finished = jobs.iter().find(|job| job.id == done).unwrap();
        assert_eq!(finished.status, "success");

        let _ = std::fs::remove_dir_all(&app_dir);
    }
}

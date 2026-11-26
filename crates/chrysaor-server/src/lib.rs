//! Chrysaor Rust API server (Phase 2 contract: the non-volatile core of the
//! legacy Python API, byte-faithful at the JSON level; see tests/parity).
//!
//! Boot: chrysaor-server --port <N> --token <secret> --samples-dir <path>

mod guard;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use chrysaor_core::{appearance, config, db, demo, excel, history, validate};
use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(Clone)]
struct AppState {
    port: u16,
    token: String,
    samples_dir: PathBuf,
    /// Root for `database/database.sqlite` (legacy `get_app_dir()`); the
    /// parity harness overrides it via CHRYSAOR_APP_DIR.
    app_dir: PathBuf,
    /// Optional built-UI root (`apps/ui/dist`) — the desktop/preview flow
    /// lets the same binary serve the React shell that legacy `app.py`
    /// served from `static/`, with the session token injected into the
    /// entry document the same way `local_api_guard._serve_index` does.
    static_dir: Option<PathBuf>,
}

fn json_response(value: &Value, status: StatusCode) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .body(Body::from(value.to_string()))
        .expect("json response builder is static")
}

fn handler_error(message: &str, status: StatusCode) -> Response {
    json_response(&json!({"success": false, "error": message}), status)
}

#[derive(Clone, Debug)]
pub struct Config {
    pub port: u16,
    pub token: String,
    pub samples_dir: PathBuf,
    /// Root for `database/database.sqlite` (legacy `get_app_dir()`).
    pub app_dir: PathBuf,
    /// Optional built-UI root (`apps/ui/dist`).
    pub static_dir: Option<PathBuf>,
}

pub async fn serve(
    listener: tokio::net::TcpListener,
    config: Config,
) -> std::io::Result<()> {
    let state = AppState {
        port: config.port,
        token: config.token,
        samples_dir: config.samples_dir,
        app_dir: config.app_dir,
        static_dir: config.static_dir,
    };

    let app = Router::new()
        .route("/api/appearance", get(get_appearance).post(post_appearance))
        .route("/api/config", get(get_config))
        .route("/api/demo", get(get_demo))
        .route("/api/history", get(get_history))
        .route("/api/validate", post(post_validate))
        .route("/api/generate", post(post_generate))
        .route("/api/open-file", post(post_open_file))
        .route("/api/open-folder", post(post_open_folder))
        .route("/api/window-action", post(post_window_action))
        .route(
            "/api/{*rest}",
            get(not_found).post(not_found).options(options),
        )
        .route("/", get(get_index))
        .route("/index.html", get(get_index))
        .route("/favicon.ico", get(get_favicon))
        .route("/assets/{*rest}", get(get_asset))
        .route("/fonts/{*rest}", get(get_font))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            guard::guard,
        ))
        .layer(DefaultBodyLimit::max(guard::MAX_BODY))
        .with_state(state);

    axum::serve(listener, app).await
}

// -- GET handlers ---------------------------------------------------------

async fn get_appearance() -> Response {
    match appearance::load(&appearance::path()) {
        Ok(Some(stored)) => json_response(&json!({"success": true, "appearance": stored}), StatusCode::OK),
        Ok(None) => json_response(&json!({"success": true, "appearance": null}), StatusCode::OK),
        Err(message) => handler_error(message, StatusCode::INTERNAL_SERVER_ERROR),
    }
}

async fn get_config() -> Response {
    let response = config::config_response();
    json_response(
        &serde_json::to_value(&response).expect("config serialization is infallible"),
        StatusCode::OK,
    )
}

async fn get_demo(State(state): State<AppState>) -> Response {
    match demo::load(&state.samples_dir) {
        Ok(response) => json_response(
            &serde_json::to_value(&response).expect("demo serialization is infallible"),
            StatusCode::OK,
        ),
        Err(error) => handler_error(&error.0.to_string(), StatusCode::INTERNAL_SERVER_ERROR),
    }
}

async fn get_history() -> Response {
    let organizations = config::organizations();
    let orgs: Vec<(String, String, PathBuf)> = ["gorod", "dom"]
        .iter()
        .filter_map(|key| {
            organizations
                .get(*key)
                .map(|org| (key.to_string(), org["name"].as_str().unwrap_or("").to_string(), PathBuf::from(org["dir_path"].as_str().unwrap_or(""))))
        })
        .collect();
    let response = history::build(&orgs);
    json_response(
        &serde_json::to_value(&response).expect("history serialization is infallible"),
        StatusCode::OK,
    )
}

// -- POST handlers --------------------------------------------------------

async fn post_appearance(body: axum::body::Bytes) -> Response {
    let Ok(value) = serde_json::from_slice::<Value>(&body) else {
        return handler_error(appearance::ERR_INVALID, StatusCode::BAD_REQUEST);
    };
    match appearance::save(&appearance::path(), &value) {
        Ok(clean) => json_response(&json!({"success": true, "appearance": clean}), StatusCode::OK),
        Err(appearance::SaveError::Invalid(message)) => {
            handler_error(message, StatusCode::BAD_REQUEST)
        }
        Err(appearance::SaveError::Io(message)) => {
            handler_error(&message, StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

async fn post_validate(body: axum::body::Bytes) -> Response {
    let Ok(request) = serde_json::from_slice::<validate::ValidateRequest>(&body) else {
        return handler_error("Некорректное тело запроса.", StatusCode::INTERNAL_SERVER_ERROR);
    };
    let response = validate::run_validation(&request);
    json_response(
        &serde_json::to_value(&response).expect("validation serialization is infallible"),
        StatusCode::OK,
    )
}

async fn post_generate(State(state): State<AppState>, body: axum::body::Bytes) -> Response {
    let Ok(request) = serde_json::from_slice::<Value>(&body) else {
        return handler_error("Некорректное тело запроса.", StatusCode::INTERNAL_SERVER_ERROR);
    };
    let org_key = excel::request_string(&request, "org_key", "gorod");
    let month = excel::request_string(&request, "month", "Август");
    let year = excel::request_string(&request, "year", "2026");
    let names = excel::request_strings(&request, "names");
    let qtys = excel::request_qtys(&request, "qtys");

    if names.is_empty() {
        return handler_error("Нет данных номенклатуры!", StatusCode::BAD_REQUEST);
    }

    let result = match excel::generate_excel_file(&org_key, &month, &year, &names, &qtys, None) {
        Ok(result) => result,
        Err(error) => {
            return handler_error(&error.to_string(), StatusCode::INTERNAL_SERVER_ERROR)
        }
    };

    // The generated workbook must not be lost if the history journal is
    // unavailable, so keep success=true but surface the failure explicitly.
    let raw_qtys = request["qtys"].as_array().cloned().unwrap_or_default();
    let total_qty = excel::legacy_total_qty(&raw_qtys);
    let warning = match db::Db::open(&state.app_dir, &state.samples_dir) {
        Ok(database) => match database.record_generation(
            &org_key,
            &month,
            &year,
            &result.filename,
            &result.filepath,
            names.len(),
            total_qty,
        ) {
            Ok(()) => None,
            Err(error) => {
                eprintln!("history write failed: {error}");
                Some(format!("История не сохранена: {error}"))
            }
        },
        Err(error) => {
            eprintln!("history database open failed: {error}");
            Some(format!("История не сохранена: {error}"))
        }
    };

    let mut response = json!({
        "success": true,
        "filename": result.filename,
        "filepath": result.filepath,
        "target_dir": result.target_dir,
        "rows_count": result.rows_count,
        "file_size": result.file_size,
        "org_name": result.org_name,
        "sheet1_name": result.sheet1_name,
        "sheet2_name": result.sheet2_name,
    });
    if let Some(warning) = warning {
        response["warning"] = Value::String(warning);
    }
    json_response(&response, StatusCode::OK)
}

async fn post_open_file(body: axum::body::Bytes) -> Response {
    let Ok(request) = serde_json::from_slice::<Value>(&body) else {
        return handler_error("Некорректное тело запроса.", StatusCode::INTERNAL_SERVER_ERROR);
    };
    let filepath = request["filepath"].as_str().unwrap_or_default();
    let roots = config::report_roots();
    if !allowed_path(filepath, &roots, Some(".xlsx")) {
        return handler_error(
            "Разрешено открывать только отчеты XLSX из папок программы.",
            StatusCode::FORBIDDEN,
        );
    }
    let path = PathBuf::from(filepath);
    if !path.is_file() {
        return handler_error("Файл не найден", StatusCode::NOT_FOUND);
    }
    match start_file(&path) {
        Ok(()) => json_response(&json!({"success": true}), StatusCode::OK),
        Err(message) => handler_error(&message, StatusCode::INTERNAL_SERVER_ERROR),
    }
}

async fn post_open_folder(body: axum::body::Bytes) -> Response {
    let Ok(request) = serde_json::from_slice::<Value>(&body) else {
        return handler_error("Некорректное тело запроса.", StatusCode::INTERNAL_SERVER_ERROR);
    };
    let dirpath = request["dirpath"].as_str().unwrap_or_default();
    let roots = config::report_roots();
    if !allowed_path(dirpath, &roots, None) {
        return handler_error(
            "Папка не относится к результатам программы.",
            StatusCode::FORBIDDEN,
        );
    }
    let path = PathBuf::from(dirpath);
    if let Err(error) = std::fs::create_dir_all(&path) {
        return handler_error(&error.to_string(), StatusCode::INTERNAL_SERVER_ERROR);
    }
    match start_folder(&path) {
        Ok(()) => json_response(&json!({"success": true}), StatusCode::OK),
        Err(message) => handler_error(&message, StatusCode::INTERNAL_SERVER_ERROR),
    }
}

async fn post_window_action(body: axum::body::Bytes) -> Response {
    let Ok(request) = serde_json::from_slice::<Value>(&body) else {
        return handler_error("Некорректное тело запроса.", StatusCode::INTERNAL_SERVER_ERROR);
    };
    let action = request["action"].as_str().unwrap_or_default();
    if !["minimize", "maximize", "close", "back_to_terminal"].contains(&action) {
        return handler_error("Неизвестная команда окна", StatusCode::BAD_REQUEST);
    }
    // Server mode has no window dispatcher — mirrors the legacy headless reply.
    handler_error(
        "Управление окном доступно в настольной программе",
        StatusCode::CONFLICT,
    )
}

// -- static UI serving -----------------------------------------------------

/// `local_api_guard._serve_index` equivalent: the entry document ships with
/// the session token pre-set so the client fetch wrapper (`token.ts`)
/// stamps `X-TMZ-Token` on every `/api/*` call without a second roundtrip.
fn inject_token(html: &str, token: &str) -> String {
    let script = format!(
        "<script>window.__TMZ_TOKEN__ = \"{}\";</script>",
        token.replace('\\', "\\\\").replace('"', "\\\"")
    );
    match html.find("</head>") {
        Some(position) => format!("{}{}{}", &html[..position], script, &html[position..]),
        None => format!("{html}{script}"),
    }
}

fn content_type(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .as_deref()
    {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("ico") => "image/x-icon",
        Some("png") => "image/png",
        Some("svg") => "image/svg+xml",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("map" | "json") => "application/json; charset=utf-8",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

async fn static_file_at(state: &AppState, base: &std::path::Path, relative: &str) -> Response {
    let Some(root) = state.static_dir.as_ref() else {
        return not_found().await;
    };
    // Lexically normalized containment: `..` inside `relative` may resolve
    // anywhere on disk, so the normalized target must stay under `base`
    // (which itself lives under the static root).
    let base = if base.as_os_str().is_empty() {
        root.to_path_buf()
    } else {
        root.join(base)
    };
    let absolute_base =
        std::path::absolute(&base).unwrap_or_else(|_| base.clone());
    let target = base.join(relative);
    let absolute_target =
        std::path::absolute(&target).unwrap_or_else(|_| target.clone());
    if !absolute_target.starts_with(&absolute_base) {
        return not_found().await;
    }
    let Ok(bytes) = std::fs::read(&absolute_target) else {
        return not_found().await;
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type(&absolute_target))
        .body(Body::from(bytes))
        .expect("static response builder is static")
}

async fn get_index(State(state): State<AppState>) -> Response {
    let Some(root) = state.static_dir.clone() else {
        return not_found().await;
    };
    let Ok(html) = std::fs::read_to_string(root.join("index.html")) else {
        return not_found().await;
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .body(Body::from(inject_token(&html, &state.token)))
        .expect("index response builder is static")
}

async fn get_favicon(State(state): State<AppState>) -> Response {
    static_file_at(&state, std::path::Path::new(""), "favicon.ico").await
}

async fn get_asset(State(state): State<AppState>, axum::extract::Path(rest): axum::extract::Path<String>) -> Response {
    static_file_at(&state, std::path::Path::new("assets"), &rest).await
}

async fn get_font(State(state): State<AppState>, axum::extract::Path(rest): axum::extract::Path<String>) -> Response {
    static_file_at(&state, std::path::Path::new("fonts"), &rest).await
}

// -- helpers --------------------------------------------------------------

/// Port of `local_api_guard.allowed_path` (lexical normalization; the parity
/// harness only exercises the rejection branches).
fn allowed_path(path: &str, roots: &[PathBuf], extension: Option<&str>) -> bool {
    if path.is_empty() {
        return false;
    }
    let target = std::path::absolute(path).unwrap_or_else(|_| PathBuf::from(path));
    if let Some(extension) = extension {
        let suffix = target
            .extension()
            .map(|ext| format!(".{}", ext.to_string_lossy().to_lowercase()))
            .unwrap_or_default();
        if suffix != extension {
            return false;
        }
    }
    roots
        .iter()
        .filter(|root| !root.as_os_str().is_empty())
        .any(|root| {
            let root = std::path::absolute(root).unwrap_or_else(|_| root.clone());
            target.starts_with(&root)
        })
}

#[cfg(windows)]
fn start_file(path: &std::path::Path) -> Result<(), String> {
    std::process::Command::new("cmd")
        .args(["/C", "start", "", &path.to_string_lossy()])
        .spawn()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

#[cfg(windows)]
fn start_folder(path: &std::path::Path) -> Result<(), String> {
    std::process::Command::new("explorer")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

#[cfg(not(windows))]
fn start_file(_path: &std::path::Path) -> Result<(), String> {
    Err("Открытие файлов доступно только в настольной сборке Windows.".to_string())
}

#[cfg(not(windows))]
fn start_folder(_path: &std::path::Path) -> Result<(), String> {
    Err("Открытие папок доступно только в настольной сборке Windows.".to_string())
}

async fn not_found() -> Response {
    json_response(&json!({"error": "Endpoint not found"}), StatusCode::NOT_FOUND)
}

async fn options() -> Response {
    Response::builder()
        .status(StatusCode::NO_CONTENT)
        .header(header::ALLOW, "GET, POST, OPTIONS")
        .body(Body::empty())
        .expect("options response is static")
}

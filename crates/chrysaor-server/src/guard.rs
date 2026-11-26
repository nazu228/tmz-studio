//! Loopback guard ported from `local_api_guard.py` (Phase 2 contract).

use axum::body::Body;
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use serde_json::json;

pub const MAX_BODY: usize = 28 * 1024 * 1024;

pub const ERR_HOST: &str = "Недопустимый адрес локального сервера.";
pub const ERR_ORIGIN: &str = "Запрос из другого приложения/сайта отклонен.";
pub const ERR_LENGTH: &str = "Некорректная длина запроса.";
pub const ERR_TOO_BIG: &str = "Слишком большой запрос.";
pub const ERR_TOKEN: &str = "Недействительный сеанс. Обновите страницу приложения.";

pub fn guard_error(message: &str, status: StatusCode) -> Response {
    let body = json!({"success": false, "error": message});
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .body(Body::from(body.to_string()))
        .expect("guard error response is static")
}

pub async fn guard(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    request: axum::http::Request<Body>,
    next: Next,
) -> Response {
    let port = state.port;
    let headers = request.headers();
    let path = request.uri().path();

    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    if host != format!("127.0.0.1:{port}") && host != format!("localhost:{port}") {
        return guard_error(ERR_HOST, StatusCode::FORBIDDEN);
    }

    if let Some(origin) = headers.get(header::ORIGIN) {
        let expected = HeaderValue::from_str(&format!("http://{host}"));
        if expected.is_err() || origin != expected.expect("checked") {
            return guard_error(ERR_ORIGIN, StatusCode::FORBIDDEN);
        }
    }

    if let Some(length) = headers.get(header::CONTENT_LENGTH) {
        match length.to_str().ok().and_then(|text| text.parse::<usize>().ok()) {
            Some(parsed) if parsed <= MAX_BODY => {}
            Some(_) => {
                return guard_error(ERR_TOO_BIG, StatusCode::PAYLOAD_TOO_LARGE);
            }
            None => return guard_error(ERR_LENGTH, StatusCode::BAD_REQUEST),
        }
    }

    if path.starts_with("/api/") && request.method() != Method::OPTIONS {
        let token = headers
            .get("x-tmz-token")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        if token.is_empty() || token != state.token {
            return guard_error(ERR_TOKEN, StatusCode::UNAUTHORIZED);
        }
    }

    next.run(request).await
}

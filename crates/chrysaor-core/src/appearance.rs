//! Port of `appearance_settings.py`: strict six-key schema, atomic save.
//! Error strings are the exact Python messages (they are API contract).

use serde::Serialize;
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const ERR_INVALID: &str = "Неверные настройки внешнего вида";
pub const ERR_COLOR: &str = "Неверный цвет";
pub const ERR_SIZE: &str = "Неверный размер";
pub const ERR_READ: &str = "Не удалось прочитать настройки внешнего вида";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Appearance {
    pub accent: String,
    pub background: String,
    pub surface: String,
    pub text: String,
    #[serde(rename = "textSize")]
    pub text_size: i64,
    #[serde(rename = "uiSize")]
    pub ui_size: i64,
}

impl Appearance {
    /// Stored JSON layout matches `appearance_settings.save` (colors then sizes).
    pub fn to_json(&self) -> String {
        serde_json::to_string(&self).expect("appearance serialization is infallible")
    }
}

pub fn path() -> PathBuf {
    let local = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
        });
    local.join("Chrysaor").join("appearance.json")
}

fn valid_color(value: &Value) -> Option<String> {
    let text = value.as_str()?;
    if text.len() != 7 || !text.starts_with('#') {
        return None;
    }
    let hex = &text[1..];
    if hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Some(text.to_lowercase())
    } else {
        None
    }
}

fn valid_size(value: &Value, low: i64, high: i64) -> Option<i64> {
    match value {
        Value::Number(number) => {
            let size = if let Some(int) = number.as_i64() {
                int as f64
            } else {
                number.as_f64()?
            };
            if (low as f64) <= size && size <= (high as f64) {
                Some(size as i64)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Port of `appearance_settings.validate`.
pub fn validate(value: &Value) -> Result<Appearance, &'static str> {
    let Some(object) = value.as_object() else {
        return Err(ERR_INVALID);
    };
    if object.len() != 6 {
        return Err(ERR_INVALID);
    }
    for key in ["accent", "background", "surface", "text"] {
        if !object.contains_key(key) {
            return Err(ERR_INVALID);
        }
    }
    if !object.contains_key("textSize") || !object.contains_key("uiSize") {
        return Err(ERR_INVALID);
    }

    let accent = valid_color(&object["accent"]).ok_or(ERR_COLOR)?;
    let background = valid_color(&object["background"]).ok_or(ERR_COLOR)?;
    let surface = valid_color(&object["surface"]).ok_or(ERR_COLOR)?;
    let text = valid_color(&object["text"]).ok_or(ERR_COLOR)?;

    let text_size = valid_size(&object["textSize"], 90, 140).ok_or(ERR_SIZE)?;
    let ui_size = valid_size(&object["uiSize"], 85, 125).ok_or(ERR_SIZE)?;

    Ok(Appearance {
        accent,
        background,
        surface,
        text,
        text_size,
        ui_size,
    })
}

/// Port of `appearance_settings.load`: `None` when the file does not exist,
/// error when it exists but is unreadable (the caller maps that to HTTP 400).
pub fn load(path: &Path) -> Result<Option<Appearance>, &'static str> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(ERR_READ),
    };
    let value: Value = serde_json::from_str(&text).map_err(|_| ERR_READ)?;
    validate(&value).map(Some).map_err(|_| ERR_READ)
}

/// Port of `appearance_settings.save` (atomic replace via temp file + fsync).
pub fn save(path: &Path, value: &Value) -> Result<Appearance, SaveError> {
    let clean = validate(value).map_err(SaveError::Invalid)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| SaveError::Io(error.to_string()))?;
    }
    let (mut temp, temp_path) = create_temp(path.parent().unwrap_or(Path::new(".")))?;
    let write_result = temp
        .write_all(clean.to_json().as_bytes())
        .and_then(|_| temp.sync_all());
    drop(temp);
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&temp_path);
        return Err(SaveError::Io(error.to_string()));
    }
    if let Err(error) = std::fs::rename(&temp_path, path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(SaveError::Io(error.to_string()));
    }
    Ok(clean)
}

fn create_temp(dir: &Path) -> Result<(std::fs::File, PathBuf), SaveError> {
    for attempt in 0..100 {
        let name = format!(".appearance-{}-{}.tmp", std::process::id(), attempt);
        let candidate = dir.join(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((file, candidate)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(SaveError::Io(error.to_string())),
        }
    }
    Err(SaveError::Io("temp file names exhausted".to_string()))
}

#[derive(Debug)]
pub enum SaveError {
    Invalid(&'static str),
    Io(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn valid_payload() -> Value {
        json!({
            "accent": "#3B82F6",
            "background": "#0b0f17",
            "surface": "#111827",
            "text": "#F8FAFC",
            "textSize": 100,
            "uiSize": 100
        })
    }

    #[test]
    fn valid_payload_passes_and_lowercases() {
        let clean = validate(&valid_payload()).unwrap();
        assert_eq!(clean.accent, "#3b82f6");
        assert_eq!(clean.text_size, 100);
    }

    #[test]
    fn wrong_key_set_rejected() {
        let mut payload = valid_payload();
        payload["extra"] = json!(1);
        assert_eq!(validate(&payload), Err(ERR_INVALID));

        let mut payload = valid_payload();
        payload.as_object_mut().unwrap().remove("text");
        assert_eq!(validate(&payload), Err(ERR_INVALID));
    }

    #[test]
    fn bad_color_rejected() {
        let mut payload = valid_payload();
        payload["accent"] = json!("red");
        assert_eq!(validate(&payload), Err(ERR_COLOR));
    }

    #[test]
    fn sizes_clamp_and_truncate_like_python() {
        let mut payload = valid_payload();
        payload["textSize"] = json!(90.5);
        payload["uiSize"] = json!(85);
        assert_eq!(validate(&payload).unwrap().text_size, 90);

        let mut payload = valid_payload();
        payload["textSize"] = json!(89);
        assert_eq!(validate(&payload), Err(ERR_SIZE));

        let mut payload = valid_payload();
        payload["textSize"] = json!(true);
        assert_eq!(validate(&payload), Err(ERR_SIZE));
    }

    #[test]
    fn save_then_load_roundtrip() {
        let dir = std::env::temp_dir().join("chrysaor-core-appearance-test");
        let _ = std::fs::remove_dir_all(&dir);
        let target = dir.join("appearance.json");

        let saved = save(&target, &valid_payload()).unwrap();
        assert_eq!(saved.accent, "#3b82f6");

        let loaded = load(&target).unwrap().unwrap();
        assert_eq!(loaded, saved);

        let corrupt = dir.join("appearance.json");
        std::fs::write(&corrupt, "not json").unwrap();
        assert_eq!(load(&corrupt), Err(ERR_READ));
    }
}

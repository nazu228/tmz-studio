//! UIA bridge: a captured form snapshot -> the legacy `actual` document
//! model. The pure verification policy lives in `chrysaor_core::verify` so
//! the offline report pipeline and the screen engine share one rule set.

pub use chrysaor_core::verify::*;

use serde_json::{json, Map, Value};

/// Build the `actual` document model from a captured form snapshot:
/// header pairs (field name, value) and geometry-sorted item rows.
/// Unlabeled cells in reading order are name / qty / unit; the account
/// cell carries its label suffix; empty header values are unread (null).
pub fn actual_from_form(header: &[(String, String)], rows: &[Vec<crate::read::Cell>]) -> Value {
    let normalize = |name: &str| -> String {
        name.to_lowercase()
            .replace('ё', "е")
            .trim_end_matches(':')
            .trim()
            .to_string()
    };
    let mut fields = Map::new();
    for (name, value) in header {
        let key = match normalize(name).as_str() {
            "от" => Some("date"),
            "склад" => Some("warehouse"),
            "цель расхода" => Some("purpose"),
            "комментарий" => Some("comment"),
            "номер" => Some("number"),
            _ => None,
        };
        let key = match key {
            Some(key) => key,
            None => continue,
        };
        let value = if value.trim().is_empty() {
            Value::Null
        } else {
            Value::String(value.clone())
        };
        fields.insert(key.into(), value);
    }

    let mut items: Vec<Value> = Vec::new();
    for row in rows {
        let mut unlabeled: Vec<String> = Vec::new();
        let mut item = Map::new();
        for cell in row {
            let (label, value) = cell_from_name(&cell.name);
            match label {
                Some("index") => continue,
                Some("account") => {
                    item.insert("account".into(), Value::String(value));
                }
                Some(_) => {
                    // Labeled columns other than the account stay out of
                    // the compared set (tax cells, helpers).
                }
                None => {
                    let name = cell.name.trim().to_string();
                    if !name.is_empty() {
                        unlabeled.push(name);
                    }
                }
            }
        }
        // Reading order of the unlabeled cells: name, qty, unit.
        let keys = ["name", "qty", "unit"];
        for (key, value) in keys.iter().zip(unlabeled.iter()) {
            item.insert((*key).into(), Value::String(value.clone()));
        }
        if !item.is_empty() {
            items.push(Value::Object(item));
        }
    }

    json!({ "fields": fields, "items": items })
}

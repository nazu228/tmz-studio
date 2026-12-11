//! Port of the legacy verification core (autopilot_core.verify_document)
//! and the 1C cell-name convention (autopilot_windows.cell_from_name).
//!
//! Doctrine carried over from legacy: "Unknown is never equal to empty".
//! Every cell is compared, not only totals; an unread value yields
//! `unknown`, never a fake match. Quantity/date/reference have their own
//! comparators (Decimal policy, canonical dates, catalog-suffix labels).

use regex::Regex;
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

/// Python `text()`: whitespace-normalized string form (\xa0 -> space).
pub fn text_scalar(value: &Value) -> String {
    let raw = match value {
        Value::Null => String::new(),
        Value::Bool(flag) => if *flag { "True" } else { "False" }.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.replace('\u{a0}', " "),
        other => other.to_string(),
    };
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Python `quantity()`: finite positive decimal, normalized plain string.
/// "1,000 " -> "1", "10.50" -> "10.5", "0.5" -> "0.5".
pub fn quantity(value: &Value) -> Result<String, String> {
    if value.is_null() || value.is_boolean() {
        return Err("Количество отсутствует или не является числом".into());
    }
    let raw = text_scalar(value);
    quantity_text(&raw)
}

/// `quantity()` over an already extracted string (the engine's typed model).
pub fn quantity_text(raw: &str) -> Result<String, String> {
    let cleaned: String = raw.replace('\u{a0}', "").replace(' ', "").replace(',', ".");
    let parsed: f64 = cleaned
        .parse()
        .map_err(|_| "Количество отсутствует или не является числом".to_string())?;
    if !parsed.is_finite() || parsed <= 0.0 {
        return Err("Количество должно быть конечным положительным числом".into());
    }
    Ok(normalize_decimal(parsed))
}

/// `format(Decimal.normalize(), 'f')` for the plain decimals the app sees.
fn normalize_decimal(value: f64) -> String {
    let mut text = format!("{value:.10}");
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    // Trim a leading zero ("0.5" stays, ".5" becomes "0.5").
    if text.starts_with('.') {
        text.insert(0, '0');
    }
    // Python normalize() drops the redundant +0 sign and integer ".0".
    if text == "-0" {
        text = "0".into();
    }
    text
}

/// Python `canonical_date()`: accept the three legacy formats, ISO output;
/// anything else is returned unchanged (a mismatch stays a mismatch).
pub fn canonical_date(value: &Value) -> String {
    let raw = text_scalar(value);
    for format in ["%d.%m.%Y %H:%M:%S", "%d.%m.%Y %H:%M", "%d.%m.%Y"] {
        if let Some(iso) = parse_legacy_date(&raw, format) {
            return iso;
        }
    }
    raw
}

fn parse_legacy_date(raw: &str, format: &str) -> Option<String> {
    let parts: Vec<&str> = raw
        .split(['.', ':', ' '])
        .filter(|p| !p.is_empty())
        .collect();
    let (d, m, y, rest) = match parts.as_slice() {
        [d, m, y] => (d, m, y, None),
        [d, m, y, hh, mm] => (d, m, y, Some((*hh, *mm, "00"))),
        [d, m, y, hh, mm, ss] => (d, m, y, Some((*hh, *mm, *ss))),
        _ => return None,
    };
    let _ = format; // the separators are free-form in legacy strptime here
    let day: u32 = d.parse().ok()?;
    let month: u32 = m.parse().ok()?;
    let year: i64 = y.parse().ok()?;
    if !(1..=31).contains(&day) || !(1..=12).contains(&month) || !(1..=9999).contains(&year) {
        return None;
    }
    let (hh, mm, ss) = match rest {
        Some((hh, mm, ss)) => (
            hh.parse::<u32>().ok()?,
            mm.parse::<u32>().ok()?,
            ss.parse::<u32>().ok()?,
        ),
        None => (0, 0, 0),
    };
    if hh > 23 || mm > 59 || ss > 59 {
        return None;
    }
    Some(format!(
        "{year:04}-{month:02}-{day:02}T{hh:02}:{mm:02}:{ss:02}"
    ))
}

/// Legacy `reference_equal`: full labels only, with the optional numeric
/// catalogue suffix 1C exposes ("Название (12)" / "Название (ABC-12-34)").
pub fn reference_equal(actual: &Value, expected: &Value) -> bool {
    let left = text_scalar(actual);
    let right = text_scalar(expected);
    if left == right {
        return true;
    }
    let pattern = Regex::new(&format!(
        "^{}\\s+\\((?:[A-Za-zА-Яа-яЁё]{{1,8}}-)?\\d+(?:-\\d+)*\\)$",
        regex::escape(&right)
    ))
    .expect("reference pattern");
    !right.is_empty() && pattern.is_match(&left)
}

/// 1C custom cells expose "<value> <column>" in the accessibility name.
/// Returns (key, value) for the known columns; (None, empty) otherwise.
/// Case-insensitive like the legacy casefold, longest labels first.
pub fn cell_from_name(name: &str) -> (Option<&'static str>, String) {
    const ALIASES: &[(&str, &[&str])] = &[
        ("name", &["Номенклатура"]),
        ("qty", &["Количество"]),
        ("unit", &["Ед.", "Ед. изм.", "Единица"]),
        ("account", &["Счет учета", "Счёт учета", "Счет", "Счёт"]),
        ("index", &["N", "№"]),
    ];
    let lower_name = name.to_lowercase();
    for (key, labels) in ALIASES {
        let mut ordered: Vec<&str> = labels.to_vec();
        ordered.sort_by_key(|label| std::cmp::Reverse(label.chars().count()));
        for label in ordered {
            let label_lower = label.to_lowercase();
            if lower_name == label_lower {
                return (Some(key), String::new());
            }
            let suffix = format!(" {label}").to_lowercase();
            if lower_name.ends_with(&suffix) {
                let cut = name.len().saturating_sub(suffix.len());
                if name.is_char_boundary(cut) {
                    return (Some(key), name[..cut].trim().to_string());
                }
            }
        }
    }
    (None, String::new())
}

const FIELD_LABELS: &[(&str, &str)] = &[
    ("date", "Дата"),
    ("warehouse", "Склад"),
    ("purpose", "Цель расхода"),
    ("comment", "Комментарий"),
    ("debit", "Счёт затрат"),
    ("group", "Номенклатурная группа"),
    ("article", "Статья затрат"),
    ("department", "Подразделение"),
];

fn field_label(key: &str) -> &str {
    FIELD_LABELS
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, label)| *label)
        .unwrap_or(key)
}

const REFERENCE_FIELDS: &[&str] = &["warehouse", "group", "article", "department"];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Plain,
    Number,
    Date,
    Reference,
}

/// Legacy `verify_document`. `expected` = {fields, items}; `actual` =
/// {fields, items} (missing keys read as unread -> `unknown`).
/// Returns the report {ok, checks, checked_at, actual} or a policy error.
pub fn verify_document(
    expected: &Value,
    actual: &Value,
    automatic_item_fields: &[&str],
    empty_fields: &[&str],
) -> Result<Value, String> {
    if automatic_item_fields.iter().any(|key| *key != "unit") {
        return Err(
            "Обязательные поля номенклатуры, количества и счёта нельзя исключить из сверки".into(),
        );
    }
    for key in empty_fields {
        if *key != "product" && *key != "number" {
            return Err("Неизвестное обязательное пустое поле".into());
        }
    }

    let mut checks: Vec<Value> = Vec::new();
    let check =
        |checks: &mut Vec<Value>, key: &str, label: &str, want: &Value, got: &Value, kind: Kind| {
            let mut status = if got.is_null() { "unknown" } else { "mismatch" };
            if !got.is_null() {
                let equal = match kind {
                    Kind::Number => match (quantity(want), quantity(got)) {
                        (Ok(left), Ok(right)) => Some(left == right),
                        _ => None, // PolicyError keeps the mismatch status
                    },
                    Kind::Date => Some(canonical_date(want) == canonical_date(got)),
                    Kind::Reference => Some(reference_equal(got, want)),
                    Kind::Plain => Some(text_scalar(want) == text_scalar(got)),
                };
                if let Some(equal) = equal {
                    status = if equal { "ok" } else { "mismatch" };
                }
            }
            checks.push(json!({
                "key": key, "field": label, "expected": want, "actual": got, "status": status,
            }));
        };

    let expected_fields = expected
        .get("fields")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let actual_fields = actual
        .get("fields")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (key, want) in &expected_fields {
        let kind = if key == "date" {
            Kind::Date
        } else if REFERENCE_FIELDS.contains(&key.as_str()) {
            Kind::Reference
        } else {
            Kind::Plain
        };
        let got = actual_fields.get(key).cloned().unwrap_or(Value::Null);
        check(&mut checks, key, field_label(key), want, &got, kind);
    }

    for key in empty_fields {
        let label = if *key == "product" {
            "Продукция (не используется)"
        } else {
            "Номер (документ не записан)"
        };
        let got = actual_fields.get(*key).cloned().unwrap_or(Value::Null);
        check(&mut checks, key, label, &json!(""), &got, Kind::Plain);
    }

    let expected_items = expected
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let actual_items = actual.get("items").and_then(Value::as_array);
    let rows: Option<&Vec<Value>> = actual_items.map(|items| items);

    let got_rows_text = match rows {
        None => Value::Null,
        Some(items) => Value::String(items.len().to_string()),
    };
    check(
        &mut checks,
        "rows.count",
        "Число строк",
        &Value::String(expected_items.len().to_string()),
        &got_rows_text,
        Kind::Plain,
    );

    for (index, want) in expected_items.iter().enumerate() {
        let got = match rows {
            Some(items) if index < items.len() => items[index].clone(),
            _ => json!({}),
        };
        for (key, label) in [
            ("name", "Номенклатура"),
            ("qty", "Количество"),
            ("unit", "Единица"),
            ("account", "Счёт учёта"),
        ] {
            let want_value = want.get(key).cloned().unwrap_or(Value::Null);
            let got_value = got.get(key).cloned().unwrap_or(Value::Null);
            let full_label = format!("Строка {}: {}", index + 1, label);
            let check_key = format!("row.{}.{}", index + 1, key);
            if automatic_item_fields.contains(&key) {
                let status = if got_value.is_null() {
                    "unknown"
                } else if text_scalar(&got_value).is_empty() {
                    "mismatch"
                } else {
                    "ok"
                };
                checks.push(json!({
                    "key": check_key,
                    "field": full_label,
                    "expected": "Автоматически из справочника 1С",
                    "actual": got_value, "status": status, "source": "1c",
                }));
            } else {
                let kind = if key == "qty" {
                    Kind::Number
                } else if key == "name" {
                    Kind::Reference
                } else {
                    Kind::Plain
                };
                check(
                    &mut checks,
                    &check_key,
                    &full_label,
                    &want_value,
                    &got_value,
                    kind,
                );
            }
        }
    }

    let ok = checks
        .iter()
        .all(|entry| entry.get("status").and_then(Value::as_str) == Some("ok"));
    let checked_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|stamp| stamp.as_secs_f64())
        .unwrap_or(0.0);
    Ok(json!({
        "ok": ok,
        "checks": checks,
        "checked_at": checked_at,
        "actual": actual,
    }))
}

/// Build the `actual` document model from a captured form snapshot is a
/// UIA concern and lives in `chrysaor-uia`; this module stays pure.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantity_matches_python_policy() {
        assert_eq!(quantity(&json!("1,000 ")).unwrap(), "1");
        assert_eq!(quantity(&json!("10.50")).unwrap(), "10.5");
        assert_eq!(quantity(&json!(" 0,5 ")).unwrap(), "0.5");
        assert_eq!(quantity(&json!(2)).unwrap(), "2");
        assert!(quantity(&json!("брак")).is_err());
        assert!(quantity(&json!("0")).is_err());
        assert!(quantity(&json!("")).is_err());
        assert!(quantity(&Value::Null).is_err());
    }

    #[test]
    fn canonical_date_matches_python() {
        assert_eq!(canonical_date(&json!("24.11.2026")), "2026-11-24T00:00:00");
        assert_eq!(
            canonical_date(&json!("30.11.2026 12:00:00")),
            "2026-11-30T12:00:00"
        );
        assert_eq!(canonical_date(&json!("no date")), "no date");
    }

    #[test]
    fn reference_equal_allows_catalog_suffix() {
        assert!(reference_equal(&json!("Склад 1 (12)"), &json!("Склад 1")));
        assert!(reference_equal(
            &json!("Материал (ABC-12-34)"),
            &json!("Материал")
        ));
        assert!(reference_equal(&json!("Ровно"), &json!("Ровно")));
        assert!(!reference_equal(&json!("Другой"), &json!("Ровно")));
    }

    #[test]
    fn cell_names_decode_legacy_way() {
        let (label, value) = cell_from_name("10.01 Счет учета");
        assert_eq!(
            (label.as_deref(), value.as_str()),
            (Some("account"), "10.01")
        );
        let (label, _) = cell_from_name("1 N");
        assert_eq!(label.as_deref(), Some("index"));
        let (label, value) = cell_from_name("шт ");
        assert_eq!((label.as_deref(), value.as_str()), (None, ""));
    }

    #[test]
    fn verify_unknown_is_never_equal() {
        let expected = json!({
            "fields": {"date": "30.11.2026 12:00:00"},
            "items": [{"name": "Леска", "qty": "1", "unit": "шт", "account": "10.01"}],
        });
        let actual = json!({
            "fields": {"date": "30.11.2026 12:00:00", "warehouse": null},
            "items": [{"name": "Леска", "qty": "1,000 ", "unit": "шт", "account": "10.01"}],
        });
        let report = verify_document(&expected, &actual, &[], &[]).unwrap();
        assert!(report["ok"].as_bool().unwrap());
        let statuses: Vec<&str> = report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["status"].as_str().unwrap())
            .collect();
        assert_eq!(statuses.len(), 6); // date + rows + 4 item cells
        assert!(statuses.iter().all(|status| *status == "ok"));
    }

    #[test]
    fn verify_mismatch_and_unknown_statuses() {
        let expected = json!({
            "fields": {"date": "30.11.2026 12:00:00", "warehouse": "Основной склад"},
            "items": [],
        });
        let actual = json!({
            "fields": {"date": "01.12.2026 12:00:00"},
            "items": [],
        });
        let report = verify_document(&expected, &actual, &[], &[]).unwrap();
        assert!(!report["ok"].as_bool().unwrap());
        let by_field = |name: &str| {
            report["checks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["field"].as_str() == Some(name))
                .cloned()
                .unwrap()
        };
        assert_eq!(by_field("Дата")["status"], "mismatch");
        assert_eq!(by_field("Склад")["status"], "unknown");
    }

    /// Regression (v1.4.4 dead «Запомнить» button): the checks table gates the
    /// teach button on a machine key `row.N.name`, but the checks only carried
    /// the human label «Строка N: Номенклатура», so the button could never
    /// render. Every check now carries its machine key alongside the label.
    #[test]
    fn checks_carry_machine_keys_for_the_teach_button() {
        let expected = json!({
            "fields": {"date": "30.11.2026 12:00:00"},
            "items": [{"name": "Леска", "qty": "1", "unit": "шт", "account": "10.01"}],
        });
        let actual = json!({
            "fields": {"date": "30.11.2026 12:00:00"},
            "items": [{"name": "Другая леска", "qty": "1", "unit": "шт", "account": "10.01"}],
        });
        let report = verify_document(&expected, &actual, &["unit"], &[]).unwrap();
        let checks = report["checks"].as_array().unwrap();
        let by_key = |key: &str| {
            checks
                .iter()
                .find(|entry| entry["key"].as_str() == Some(key))
                .cloned()
                .unwrap_or_else(|| panic!("check key {key} missing: {checks:?}"))
        };
        assert_eq!(by_key("rows.count")["field"], "Число строк");
        assert_eq!(by_key("row.1.name")["field"], "Строка 1: Номенклатура");
        assert_eq!(by_key("row.1.name")["status"], "mismatch");
        assert_eq!(by_key("row.1.qty")["status"], "ok");
        assert_eq!(by_key("row.1.unit")["status"], "ok");
        assert_eq!(by_key("row.1.account")["field"], "Строка 1: Счёт учёта");
    }
}

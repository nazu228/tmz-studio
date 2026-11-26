//! Byte-faithful port of `excel_engine.clean_tmz_data` / `validation_errors`
//! and the `/api/validate` response builder from `app.py`.

use crate::py_str::{round2, splitlines};
use regex::Regex;
use serde::{Deserialize, Serialize};

/// A cleaned quantity: unparseable text stays text, integral floats become
/// ints, everything else stays a float — exactly like the Python cleaner.
#[derive(Debug, Clone, PartialEq)]
pub enum Qty {
    Text(String),
    Int(i64),
    Float(f64),
}

impl Qty {
    /// Python `str(qty)` equivalent (only the parse-relevant form).
    pub fn display(&self) -> String {
        match self {
            Qty::Text(value) => value.clone(),
            Qty::Int(value) => value.to_string(),
            Qty::Float(value) => {
                let text = value.to_string();
                if text.contains('.') || text.contains('e') || text.contains("inf") {
                    text
                } else {
                    format!("{text}.0")
                }
            }
        }
    }
}

impl Serialize for Qty {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Qty::Text(value) => serializer.serialize_str(value),
            Qty::Int(value) => serializer.serialize_i64(*value),
            Qty::Float(value) => serializer.serialize_f64(*value),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct ValidateRequest {
    #[serde(default)]
    pub raw_names: String,
    #[serde(default)]
    pub raw_qtys: String,
    #[serde(default = "default_true")]
    pub clean_accounts: bool,
    #[serde(default = "default_true")]
    pub clean_units: bool,
    #[serde(default = "default_true")]
    pub clean_totals: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize)]
pub struct PreviewRow {
    pub num: usize,
    pub name: String,
    pub qty: Qty,
}

#[derive(Debug, Serialize)]
pub struct ValidateResponse {
    pub success: bool,
    pub names_count: usize,
    pub qtys_count: usize,
    pub total_qty_sum: f64,
    pub is_synced: bool,
    pub validation_errors: Vec<String>,
    pub diff: usize,
    pub est_pages: usize,
    pub preview_rows: Vec<PreviewRow>,
}

/// Port of `clean_tmz_data`.
pub fn clean_tmz_data(
    raw_names: &[String],
    raw_qtys: &[String],
    clean_accounts: bool,
    clean_units: bool,
    clean_totals: bool,
) -> (Vec<String>, Vec<Qty>) {
    let account_re = Regex::new(r"^\s*10\.\d{2}\b").expect("account regex");
    let unit_re = Regex::new(r"(?i)\b(шт|кг|г|м|пог\.?\s*м|компл|рул|упак|л|мп|кв\.?\s*м)\b\.?").expect("unit regex");

    let mut cleaned_names: Vec<String> = Vec::new();
    let mut cleaned_qtys: Vec<Qty> = Vec::new();

    let max_len = raw_names.len().max(raw_qtys.len());
    for index in 0..max_len {
        let name = raw_names
            .get(index)
            .map(|value| value.trim().to_string())
            .unwrap_or_default();
        let raw_qty = raw_qtys
            .get(index)
            .map(|value| value.trim().to_string())
            .unwrap_or_default();

        if name.is_empty() && raw_qty.is_empty() {
            continue;
        }

        if clean_accounts && account_re.is_match(&name) {
            continue;
        }

        if clean_totals && ["итого", "всего", "сальдо"]
            .iter()
            .any(|needle| name.to_lowercase().contains(needle))
        {
            continue;
        }

        let mut qty_text = raw_qty;
        if clean_units && !qty_text.is_empty() {
            qty_text = unit_re.replace_all(&qty_text, "").trim().to_string();
        }

        let qty = if !qty_text.is_empty() {
            let compact = qty_text
                .replace(' ', "")
                .replace('\u{a0}', "")
                .replace(',', ".");
            match compact.parse::<f64>() {
                Ok(value) if value.is_finite() => {
                    if value.fract() == 0.0 && value.abs() <= 9.0e15 {
                        Qty::Int(value as i64)
                    } else {
                        Qty::Float(value)
                    }
                }
                _ => Qty::Text(qty_text),
            }
        } else {
            Qty::Text(qty_text)
        };

        cleaned_names.push(name);
        cleaned_qtys.push(qty);
    }

    (cleaned_names, cleaned_qtys)
}

/// Port of `validation_errors`.
pub fn validation_errors(names: &[String], qtys: &[Qty]) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();
    if names.len() != qtys.len() {
        errors.push("Количество строк номенклатуры и количества не совпадает.".to_string());
    }
    if names.is_empty() {
        errors.push("Нет данных номенклатуры.".to_string());
    }
    for index in 0..names.len().max(qtys.len()) {
        let name = names
            .get(index)
            .map(|value| value.trim())
            .unwrap_or_default();
        if name.is_empty() {
            errors.push(format!("Строка {}: не указана номенклатура.", index + 1));
        }
        match qtys.get(index) {
            None => errors.push(format!(
                "Строка {}: некорректное или отсутствующее количество.",
                index + 1
            )),
            Some(qty) => {
                let compact = qty
                    .display()
                    .replace('\u{a0}', "")
                    .replace(' ', "")
                    .replace(',', ".");
                let parsed = compact.parse::<f64>().ok().filter(|value| value.is_finite());
                if parsed.is_none() {
                    errors.push(format!(
                        "Строка {}: некорректное или отсутствующее количество.",
                        index + 1
                    ));
                }
            }
        }
    }
    errors
}

/// Port of `handle_post_validate` response construction.
pub fn run_validation(request: &ValidateRequest) -> ValidateResponse {
    let raw_names = splitlines(&request.raw_names);
    let raw_qtys = splitlines(&request.raw_qtys);

    let (names, qtys) = clean_tmz_data(
        &raw_names,
        &raw_qtys,
        request.clean_accounts,
        request.clean_units,
        request.clean_totals,
    );

    let names_count = names
        .iter()
        .filter(|name| !name.trim().is_empty())
        .count();
    let qtys_count = qtys
        .iter()
        .filter(|qty| match qty {
            Qty::Text(text) => !text.trim().is_empty(),
            _ => true,
        })
        .count();

    let errors = validation_errors(&names, &qtys);

    let total_qty_sum: f64 = qtys
        .iter()
        .filter_map(|qty| {
            let compact = qty
                .display()
                .replace('\u{a0}', "")
                .replace(' ', "")
                .replace(',', ".");
            compact
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())
        })
        .sum();

    let est_pages = if names_count > 0 {
        ((names_count + 44) / 45).max(1)
    } else {
        0
    };
    let is_synced = errors.is_empty() && names_count > 0;
    let diff = ((names_count as i64 - qtys_count as i64).unsigned_abs()) as usize;

    let max_rows = names.len().max(qtys.len());
    let preview_rows = (0..max_rows)
        .map(|index| PreviewRow {
            num: index + 1,
            name: names.get(index).cloned().unwrap_or_default(),
            qty: qtys.get(index).cloned().unwrap_or(Qty::Text(String::new())),
        })
        .collect();

    ValidateResponse {
        success: true,
        names_count,
        qtys_count,
        total_qty_sum: round2(total_qty_sum),
        is_synced,
        validation_errors: errors,
        diff,
        est_pages,
        preview_rows,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean(names: &[&str], qtys: &[&str]) -> (Vec<String>, Vec<Qty>) {
        let names: Vec<String> = names.iter().map(|value| value.to_string()).collect();
        let qtys: Vec<String> = qtys.iter().map(|value| value.to_string()).collect();
        clean_tmz_data(&names, &qtys, true, true, true)
    }

    #[test]
    fn filters_accounts_totals_and_units() {
        let (names, qtys) = clean(
            &["10.01 Кран шаровый", "Итого по складу", "Труба 32х3,0"],
            &["5", "12", "8,50 кг"],
        );
        assert_eq!(names, vec!["Труба 32х3,0"]);
        assert_eq!(qtys, vec![Qty::Float(8.5)]);
    }

    #[test]
    fn integral_floats_become_ints() {
        let (_, qtys) = clean(&["А"], &["12.0"]);
        assert_eq!(qtys, vec![Qty::Int(12)]);
    }

    #[test]
    fn unparseable_qty_stays_text() {
        let (names, qtys) = clean(&["Банкетка"], &["брак"]);
        assert_eq!(names, vec!["Банкетка"]);
        assert_eq!(qtys, vec![Qty::Text("брак".to_string())]);
    }

    #[test]
    fn accounts_filter_can_be_disabled() {
        let names: Vec<String> = vec!["10.01 Кран".into()];
        let qtys: Vec<String> = vec!["5".into()];
        let (names, _) = clean_tmz_data(&names, &qtys, false, true, true);
        assert_eq!(names, vec!["10.01 Кран"]);
    }

    #[test]
    fn skips_rows_where_both_sides_empty() {
        let (names, qtys) = clean(&["А", "", "Б"], &["1", "", ""]);
        assert_eq!(names, vec!["А", "Б"]);
        assert_eq!(qtys.len(), 2);
    }

    #[test]
    fn pads_shorter_side_with_empty_strings() {
        let (names, qtys) = clean(&["А", "Б"], &["1"]);
        assert_eq!(names, vec!["А", "Б"]);
        assert_eq!(qtys[1], Qty::Text(String::new()));
    }

    #[test]
    fn unit_variants_are_stripped() {
        for (raw, expected) in [
            ("12 шт", Qty::Int(12)),
            ("6 пог. м", Qty::Int(6)),
            ("3 кв. м", Qty::Int(3)),
            ("2 рул.", Qty::Int(2)),
        ] {
            let (_, qtys) = clean(&["А"], &[raw]);
            assert_eq!(qtys[0], expected, "input {raw:?}");
        }
    }

    #[test]
    fn error_messages_match_python() {
        let errors = validation_errors(
            &["А".to_string(), String::new()],
            &[Qty::Int(5), Qty::Text("брак".to_string())],
        );
        assert_eq!(
            errors,
            vec![
                "Строка 2: не указана номенклатура.",
                "Строка 2: некорректное или отсутствующее количество.",
            ]
        );
    }

    #[test]
    fn empty_request_matches_golden_shape() {
        let request = ValidateRequest {
            raw_names: String::new(),
            raw_qtys: String::new(),
            clean_accounts: true,
            clean_units: true,
            clean_totals: true,
        };
        let response = run_validation(&request);
        assert_eq!(response.names_count, 0);
        assert_eq!(response.qtys_count, 0);
        assert_eq!(response.total_qty_sum, 0.0);
        assert!(!response.is_synced);
        assert_eq!(response.validation_errors, vec!["Нет данных номенклатуры."]);
        assert_eq!(response.diff, 0);
        assert_eq!(response.est_pages, 0);
        assert!(response.preview_rows.is_empty());
        let json = serde_json::to_value(&response).unwrap();
        assert_eq!(json["validation_errors"][0], "Нет данных номенклатуры.");
    }

    #[test]
    fn est_pages_formula() {
        let names: Vec<String> = (0..46).map(|_| "А".to_string()).collect();
        let qtys: Vec<String> = (0..46).map(|_| "1".to_string()).collect();
        let raw = ValidateRequest {
            raw_names: names.join("\n"),
            raw_qtys: qtys.join("\n"),
            clean_accounts: true,
            clean_units: true,
            clean_totals: true,
        };
        let response = run_validation(&raw);
        assert_eq!(response.names_count, 46);
        assert_eq!(response.est_pages, 2);
    }

    #[test]
    fn qty_json_serialization_shape() {
        let json = serde_json::to_value(Qty::Float(8.5)).unwrap();
        assert_eq!(json.to_string(), "8.5");
        let json = serde_json::to_value(Qty::Int(12)).unwrap();
        assert_eq!(json.to_string(), "12");
        let json = serde_json::to_value(Qty::Float(0.0)).unwrap();
        assert_eq!(json.to_string(), "0.0");
    }
}

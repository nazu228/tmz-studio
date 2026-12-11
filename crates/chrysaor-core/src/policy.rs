//! Offline document policy: raw report -> expected document, prerequisites
//! (`autopilot_core.document_issues`), and the label rules the engine uses
//! before any input is sent.
//!
//! This module is pure: no UIA, no Windows calls. A document that cannot
//! pass [`document_issues`] is rejected before 1C is touched.

use serde_json::{json, Value};

use crate::verify::{canonical_date, quantity_text, text_scalar};

pub fn normalized_text(value: &str) -> String {
    text_scalar(&Value::String(value.to_string()))
}

/// Legacy `normalized_label`: whitespace-normalized, casefolded, ё -> е,
/// trailing colon dropped.
pub fn normalized_label(value: &str) -> String {
    normalized_text(value)
        .to_lowercase()
        .replace('ё', "е")
        .trim_end_matches(':')
        .trim()
        .to_string()
}

/// Legacy `creation_form_title`: the creation form title pane, with or
/// without the unsaved marker.
pub fn creation_form_title(value: &str) -> bool {
    let text = normalized_text(value);
    let Some(rest) = text.strip_prefix("Расход материалов (создание)")
    else {
        return false;
    };
    rest.trim().is_empty() || rest.trim() == "*"
}

/// Legacy `reference_choice_matches`: full labels only, with the catalogue
/// suffix 1C exposes; account codes have their own "1001 (10.01)" shape.
pub fn reference_choice_matches(label: &str, value: &str) -> bool {
    let label = normalized_text(label);
    let value = normalized_text(value);
    if label == value {
        return true;
    }
    let account = regex::Regex::new(r"^\d+\.\d+$").expect("account pattern");
    if account.is_match(&value) {
        let pattern = regex::Regex::new(r"^(\d+)\s*\((\d+\.\d+)\)$").expect("account label");
        return pattern
            .captures(&label)
            .map(|captures| captures[1] == value.replace('.', "") && &captures[2] == value.as_str())
            .unwrap_or(false);
    }
    let suffix = regex::Regex::new(r"^\((?:[A-Za-zА-Яа-яЁё]{1,8}-)?\d+(?:-\d+)*\)$")
        .expect("reference suffix");
    if !value.is_empty() && label.starts_with(&format!("{value} ")) {
        let tail = &label[value.len()..];
        return suffix.is_match(tail.trim());
    }
    false
}

/// Legacy `reference_query`: the exact text typed into a reference editor.
/// Account codes are searched without the dot ("10.01" -> "1001").
pub fn reference_query(value: &str, original: Option<&str>) -> Result<String, String> {
    if let Some(original) = original {
        if normalized_text(original) != normalized_text(value) {
            return Err("Поисковое имя отличается от проверенного материала".into());
        }
        return Ok(original.trim().to_string());
    }
    let account = regex::Regex::new(r"^\d+\.\d+$").expect("account pattern");
    if account.is_match(value) {
        Ok(value.replace('.', ""))
    } else {
        Ok(value.to_string())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpectedDocument {
    pub fields: ExpectedFields,
    pub items: Vec<ExpectedItem>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExpectedFields {
    pub date: String,
    pub warehouse: String,
    pub purpose: String,
    pub comment: String,
    pub debit: String,
    pub group: String,
    pub article: String,
    pub department: String,
}

impl ExpectedFields {
    pub fn get(&self, key: &str) -> &str {
        match key {
            "date" => &self.date,
            "warehouse" => &self.warehouse,
            "purpose" => &self.purpose,
            "comment" => &self.comment,
            "debit" => &self.debit,
            "group" => &self.group,
            "article" => &self.article,
            "department" => &self.department,
            _ => "",
        }
    }

    /// The four fields the creation form exposes without the costs dialog.
    pub fn costs_complete(&self) -> bool {
        !self.debit.is_empty()
            && !self.group.is_empty()
            && !self.article.is_empty()
            && !self.department.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpectedItem {
    pub name: String,
    pub qty: String,
    pub unit: String,
    pub account: String,
}

fn field_value(doc: &Value, key: &str) -> String {
    doc.get(key).map(text_scalar).unwrap_or_default()
}

fn first_value(doc: &Value, keys: &[&str]) -> String {
    for key in keys {
        let value = field_value(doc, key);
        if !value.is_empty() {
            return value;
        }
    }
    String::new()
}

const CONFIRMED_STATUSES: &[&str] = &["confirmed", "exact", "exact_1c", "learned"];

impl ExpectedDocument {
    /// Port of `autopilot_core.expected_document` (raw report document).
    ///
    /// Two kinds of payload reach this gate:
    /// - a freshly **parsed** report carries `status`/`needs_review`/
    ///   `expense_article_status` flags from the parser, and the gate
    ///   refuses anything the machine could not confirm (`attention`);
    /// - an **operator-edited** document (the inline editor's «Сохранить»)
    ///   is confirmed by definition: the editor rewrites those flags to
    ///   `confirmed`/`false`/`confirmed` together with the edited fields, so
    ///   the gate then checks substance only (non-empty fields, parseable
    ///   date and quantities, confirmed item rows).
    pub fn from_report(doc: &Value) -> Result<Self, String> {
        let status = doc
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let needs_review = doc
            .get("needs_review")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if status == "attention" || needs_review {
            return Err("Сначала подтвердите все сопоставления в отчёте".into());
        }
        if doc
            .get("expense_article_status")
            .and_then(Value::as_str)
            .unwrap_or_default()
            != "confirmed"
        {
            return Err("Статья затрат не подтверждена".into());
        }

        let date = field_value(doc, "doc_date");
        let warehouse = field_value(doc, "warehouse");
        let purpose = first_value(doc, &["purpose_1c", "raw_section", "expense_article_1c"]);
        let comment = first_value(doc, &["comment_1c", "house_name"]);
        let debit = {
            let value = field_value(doc, "account_debet");
            if value.is_empty() {
                "20.01".into()
            } else {
                value
            }
        };
        let group = field_value(doc, "nomenclature_group_1c");
        let article = field_value(doc, "expense_article_1c");
        let department = field_value(doc, "department_1c");

        let fields = ExpectedFields {
            date,
            warehouse,
            purpose,
            comment,
            debit,
            group,
            article,
            department,
        };
        for (key, label) in [
            ("date", "Дата"),
            ("warehouse", "Склад"),
            ("purpose", "Цель расхода"),
            ("comment", "Комментарий"),
            ("debit", "Счёт затрат"),
            ("group", "Номенклатурная группа"),
            ("article", "Статья затрат"),
            ("department", "Подразделение"),
        ] {
            if fields.get(key).is_empty() {
                return Err(format!("Не заполнено: {label}"));
            }
        }
        if canonical_date(&Value::String(fields.date.clone())) == normalized_text(&fields.date) {
            return Err("Не распознана дата документа".into());
        }

        let items = doc
            .get("items")
            .and_then(Value::as_array)
            .map(|items| items.as_slice())
            .unwrap_or_default();
        if items.is_empty() {
            return Err("Пустой документ не заполняется".into());
        }
        let mut expected_items = Vec::with_capacity(items.len());
        for item in items {
            let status = item
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !CONFIRMED_STATUSES.contains(&status) {
                return Err(format!(
                    "Не подтверждена номенклатура: {}",
                    field_value(item, "raw_name")
                ));
            }
            let name = field_value(item, "matched_1c");
            let unit = field_value(item, "unit");
            if name.is_empty() || unit.is_empty() {
                return Err("У строки нет подтверждённого материала или единицы измерения".into());
            }
            let qty = quantity_text(&field_value(item, "qty"))?;
            let account = {
                let own = field_value(item, "account");
                if !own.is_empty() {
                    own
                } else {
                    let credit = field_value(doc, "account_credit");
                    if credit.is_empty() {
                        "10.01".into()
                    } else {
                        credit
                    }
                }
            };
            expected_items.push(ExpectedItem {
                name,
                qty,
                unit,
                account,
            });
        }
        Ok(ExpectedDocument {
            fields,
            items: expected_items,
        })
    }

    /// The already prepared shape (`{fields, items}`) used by `verify` and
    /// the offline report pipeline. Header fields are mandatory; the costs
    /// fields stay optional until the costs dialog is wired.
    pub fn from_expected(value: &Value) -> Result<Self, String> {
        let fields_doc = value.get("fields").cloned().unwrap_or(Value::Null);
        let fields = ExpectedFields {
            date: field_value(&fields_doc, "date"),
            warehouse: field_value(&fields_doc, "warehouse"),
            purpose: field_value(&fields_doc, "purpose"),
            comment: field_value(&fields_doc, "comment"),
            debit: field_value(&fields_doc, "debit"),
            group: field_value(&fields_doc, "group"),
            article: field_value(&fields_doc, "article"),
            department: field_value(&fields_doc, "department"),
        };
        for (key, label) in [
            ("date", "Дата"),
            ("warehouse", "Склад"),
            ("purpose", "Цель расхода"),
            ("comment", "Комментарий"),
        ] {
            if fields.get(key).is_empty() {
                return Err(format!("Не заполнено: {label}"));
            }
        }
        if canonical_date(&Value::String(fields.date.clone())) == normalized_text(&fields.date) {
            return Err("Не распознана дата документа".into());
        }
        let items = value
            .get("items")
            .and_then(Value::as_array)
            .map(|items| items.as_slice())
            .unwrap_or_default();
        if items.is_empty() {
            return Err("Пустой документ не заполняется".into());
        }
        let mut expected_items = Vec::with_capacity(items.len());
        for item in items {
            let name = field_value(item, "name");
            let unit = field_value(item, "unit");
            if name.is_empty() || unit.is_empty() {
                return Err("У строки нет подтверждённого материала или единицы измерения".into());
            }
            let qty = quantity_text(&field_value(item, "qty"))?;
            let account = {
                let own = field_value(item, "account");
                if own.is_empty() {
                    "10.01".into()
                } else {
                    own
                }
            };
            expected_items.push(ExpectedItem {
                name,
                qty,
                unit,
                account,
            });
        }
        Ok(ExpectedDocument {
            fields,
            items: expected_items,
        })
    }

    pub fn to_json(&self) -> Value {
        let mut fields = serde_json::Map::new();
        for (key, value) in [
            ("date", &self.fields.date),
            ("warehouse", &self.fields.warehouse),
            ("purpose", &self.fields.purpose),
            ("comment", &self.fields.comment),
            ("debit", &self.fields.debit),
            ("group", &self.fields.group),
            ("article", &self.fields.article),
            ("department", &self.fields.department),
        ] {
            if !value.is_empty() {
                fields.insert(key.into(), json!(value));
            }
        }
        let items: Vec<Value> = self
            .items
            .iter()
            .map(|item| {
                json!({
                    "name": item.name,
                    "qty": item.qty,
                    "unit": item.unit,
                    "account": item.account,
                })
            })
            .collect();
        json!({ "fields": fields, "items": items })
    }

    /// Header-only view used while the costs dialog is out of scope.
    pub fn core_json(&self) -> Value {
        let mut fields = serde_json::Map::new();
        for (key, value) in [
            ("date", &self.fields.date),
            ("warehouse", &self.fields.warehouse),
            ("purpose", &self.fields.purpose),
            ("comment", &self.fields.comment),
        ] {
            fields.insert(key.into(), json!(value));
        }
        let items: Vec<Value> = self
            .items
            .iter()
            .map(|item| {
                json!({
                    "name": item.name,
                    "qty": item.qty,
                    "unit": item.unit,
                    "account": item.account,
                })
            })
            .collect();
        json!({ "fields": fields, "items": items })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub code: &'static str,
    pub field: &'static str,
    pub source: Value,
    pub expected: Value,
    pub action: &'static str,
    pub item_index: Option<usize>,
}

impl Issue {
    pub fn to_json(&self) -> Value {
        json!({
            "code": self.code,
            "field": self.field,
            "source": self.source,
            "expected": self.expected,
            "action": self.action,
            "item_index": self.item_index,
        })
    }
}

/// Port of `autopilot_core.document_issues`: every offline prerequisite,
/// using the same rules the engine will enforce before touching 1C.
pub fn document_issues(doc: &Value) -> Vec<Issue> {
    let mut issues: Vec<Issue> = Vec::new();
    let mut add = |code: &'static str,
                   field: &'static str,
                   source: Value,
                   expected: Value,
                   action: &'static str,
                   item_index: Option<usize>| {
        issues.push(Issue {
            code,
            field,
            source,
            expected,
            action,
            item_index,
        });
    };

    let date = field_value(doc, "doc_date");
    let warehouse = field_value(doc, "warehouse");
    let purpose = first_value(doc, &["purpose_1c", "raw_section", "expense_article_1c"]);
    let comment = first_value(doc, &["comment_1c", "house_name"]);
    let mut debit = field_value(doc, "account_debet");
    if debit.is_empty() {
        debit = "20.01".into();
    }
    let group = field_value(doc, "nomenclature_group_1c");
    let article = field_value(doc, "expense_article_1c");
    let department = first_value(doc, &["department_1c"]);
    for (label, value) in [
        ("Дата", date.clone()),
        ("Склад", warehouse.clone()),
        ("Цель расхода", purpose.clone()),
        ("Комментарий", comment.clone()),
        ("Счёт затрат", debit.clone()),
        ("Номенклатурная группа", group.clone()),
        ("Статья затрат", article.clone()),
        ("Подразделение", department.clone()),
    ] {
        if text_scalar(&Value::String(value.clone())).is_empty() {
            add(
                "missing_field",
                label,
                json!(value),
                json!("Непустое значение"),
                "correct_report",
                None,
            );
        }
    }
    if !date.is_empty() && canonical_date(&Value::String(date.clone())) == normalized_text(&date) {
        add(
            "invalid_date",
            "Дата",
            json!(date),
            json!("Дата документа из периода отчёта"),
            "correct_report",
            None,
        );
    }
    if doc
        .get("expense_article_status")
        .and_then(Value::as_str)
        .unwrap_or_default()
        != "confirmed"
    {
        add(
            "article_unconfirmed",
            "Статья затрат",
            doc.get("raw_section").cloned().unwrap_or(Value::Null),
            doc.get("expense_article_1c")
                .cloned()
                .unwrap_or(Value::Null),
            "confirm_article",
            None,
        );
    }
    let items = doc
        .get("items")
        .and_then(Value::as_array)
        .map(|items| items.as_slice())
        .unwrap_or_default();
    if items.is_empty() {
        add(
            "empty_document",
            "Материалы",
            Value::Null,
            json!("Хотя бы одна строка материала"),
            "correct_report",
            None,
        );
    }
    for (index, item) in items.iter().enumerate() {
        let status = item
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !CONFIRMED_STATUSES.contains(&status) {
            add(
                "material_unconfirmed",
                "Номенклатура",
                item.get("raw_name").cloned().unwrap_or(Value::Null),
                item.get("matched_1c").cloned().unwrap_or(Value::Null),
                "match_material",
                Some(index),
            );
        }
        if field_value(item, "matched_1c").is_empty() {
            add(
                "missing_material",
                "Номенклатура",
                item.get("raw_name").cloned().unwrap_or(Value::Null),
                json!("Существующая номенклатура 1С"),
                "match_material",
                Some(index),
            );
        }
        let qty_source = {
            let fallback = field_value(item, "source_qty");
            if fallback.is_empty() {
                field_value(item, "qty")
            } else {
                fallback
            }
        };
        if let Err(error) = quantity_text(&field_value(item, "qty")) {
            add(
                "invalid_quantity",
                "Количество",
                json!(qty_source),
                json!(error),
                "correct_report",
                Some(index),
            );
        }
        if field_value(item, "unit").is_empty() {
            add(
                "missing_unit",
                "Единица",
                item.get("unit").cloned().unwrap_or(Value::Null),
                json!("Единица из отчёта"),
                "correct_report",
                Some(index),
            );
        }
    }
    let status = doc
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let needs_review = doc
        .get("needs_review")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if issues.is_empty() && (status == "attention" || needs_review) {
        issues.push(Issue {
            code: "unconfirmed_data",
            field: "Документ",
            source: json!("Проверка данных не завершена"),
            expected: json!("Повторно прочитать исходный отчёт"),
            action: "reload_report",
            item_index: None,
        });
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report() -> Value {
        json!({
            "status": "confirmed",
            "expense_article_status": "confirmed",
            "doc_date": "24.11.2026",
            "warehouse": "Основной склад",
            "purpose_1c": "Списание материалов",
            "comment_1c": "Дом 12",
            "account_debet": "20.01",
            "nomenclature_group_1c": "Материалы",
            "expense_article_1c": "Материальные расходы",
            "department_1c": "Демо",
            "account_credit": "10.01",
            "items": [
                {"status": "confirmed", "raw_name": "Леска", "matched_1c": "Леска 3,0мм",
                 "qty": "1 200", "unit": "шт"}
            ]
        })
    }

    #[test]
    fn labels_follow_legacy_normalization() {
        assert_eq!(normalized_label(" Склад: "), "склад");
        assert_eq!(normalized_label("Счёт затрат:"), "счет затрат");
        assert!(creation_form_title("Расход материалов (создание) *"));
        assert!(creation_form_title("Расход материалов (создание)"));
        assert!(!creation_form_title(
            "Расход материалов (Требования-накладные)"
        ));
    }

    #[test]
    fn reference_rules_match_legacy() {
        assert!(reference_choice_matches("Леска 3,0мм", "Леска 3,0мм"));
        assert!(reference_choice_matches("Леска 3,0мм (12)", "Леска 3,0мм"));
        assert!(reference_choice_matches("Леска (АБВ-12-34)", "Леска"));
        assert!(!reference_choice_matches("Другая леска", "Леска"));
        assert!(reference_choice_matches("1001 (10.01)", "10.01"));
        assert!(reference_choice_matches(
            "Перчатки х/б (00-00001679)",
            "Перчатки х/б"
        ));
        assert!(!reference_choice_matches(
            "Перчатки х/б с ПВХ (00-00000384)",
            "Перчатки х/б"
        ));
        assert!(!reference_choice_matches(
            "Перчатки х/б 13класс с двойным латексным обливом в индивид. упаковке (БП-00002929)",
            "Перчатки х/б"
        ));
        assert!(reference_choice_matches(
            "Леска для триммера 3,0мм*28м (БП-00005242)",
            "Леска для триммера 3,0мм*28м"
        ));
        assert_eq!(reference_query("10.01", None).unwrap(), "1001");
        assert_eq!(reference_query("Леска ", Some("Леска ")).unwrap(), "Леска");
        assert!(reference_query("Леска", Some("Другая")).is_err());
    }

    #[test]
    fn expected_document_passes_legacy_checks() {
        let expected = ExpectedDocument::from_report(&report()).unwrap();
        assert_eq!(expected.fields.date, "24.11.2026");
        assert_eq!(expected.items[0].qty, "1200");
        assert!(expected.fields.costs_complete());

        let mut broken = report();
        broken["items"] = json!([]);
        assert_eq!(
            ExpectedDocument::from_report(&broken).unwrap_err(),
            "Пустой документ не заполняется"
        );

        let mut unconfirmed = report();
        unconfirmed["expense_article_status"] = json!("draft");
        assert!(ExpectedDocument::from_report(&unconfirmed).is_err());

        let mut bad_qty = report();
        bad_qty["items"][0]["qty"] = json!("брак");
        assert!(ExpectedDocument::from_report(&bad_qty).is_err());
    }

    #[test]
    fn expected_shape_is_validated_and_round_trips() {
        let expected = ExpectedDocument::from_report(&report()).unwrap();
        let again = ExpectedDocument::from_expected(&expected.to_json()).unwrap();
        assert_eq!(expected, again);
        assert_eq!(again.core_json()["fields"]["date"], "24.11.2026");
        assert!(again.core_json()["fields"].get("debit").is_none());

        let no_comment = json!({
            "fields": {"date": "24.11.2026", "warehouse": "Склад", "purpose": "Цель"},
            "items": [{"name": "Леска", "qty": "1", "unit": "шт"}],
        });
        assert_eq!(
            ExpectedDocument::from_expected(&no_comment).unwrap_err(),
            "Не заполнено: Комментарий"
        );
    }

    #[test]
    fn document_issues_explain_offline_prerequisites() {
        let issues = document_issues(&report());
        assert!(issues.is_empty());

        let mut broken = report();
        broken["expense_article_status"] = json!("draft");
        broken["items"][0]["qty"] = json!("брак");
        broken["items"][0]["unit"] = json!("");
        let codes: Vec<&str> = document_issues(&broken)
            .iter()
            .map(|issue| issue.code)
            .collect();
        assert!(codes.contains(&"article_unconfirmed"));
        assert!(codes.contains(&"invalid_quantity"));
        assert!(codes.contains(&"missing_unit"));

        let mut missing = report();
        missing["warehouse"] = json!("");
        let issue = document_issues(&missing)
            .into_iter()
            .find(|issue| issue.code == "missing_field")
            .unwrap();
        assert_eq!(issue.field, "Склад");
    }

    /// Regression (v1.4.4 field lock): a parsed «внимание» document could not
    /// be saved from the inline editor — `from_report` rejected the payload
    /// on the parser's own `status`/`needs_review` flags, which the editor
    /// never rewrote, so the operator's fixes were silently discarded. The
    /// editor now confirms the document by definition; the gate must accept
    /// that payload as long as the substance is sound.
    #[test]
    fn operator_edited_attention_document_becomes_ready() {
        let mut parsed = report();
        parsed["status"] = json!("attention");
        parsed["needs_review"] = json!(true);
        parsed["items"][0]["status"] = json!("fuzzy");

        // The exact payload `saveEdit` used to send (flags untouched):
        // reproduces the v1.4.4 dead end.
        let mut stale_payload = parsed.clone();
        stale_payload["items"] = json!([{
            "status": "confirmed",
            "raw_name": "Леска 3,0мм",
            "matched_1c": "Леска 3,0мм",
            "qty": "2",
            "unit": "шт",
        }]);
        assert!(ExpectedDocument::from_report(&stale_payload).is_err());

        // The fixed editor payload: the document-level confirmation flags are
        // rewritten together with the items.
        let mut confirmed = stale_payload;
        confirmed["status"] = json!("confirmed");
        confirmed["needs_review"] = json!(false);
        confirmed["expense_article_status"] = json!("confirmed");
        let expected = ExpectedDocument::from_report(&confirmed)
            .expect("operator-confirmed document is ready");
        assert_eq!(expected.items[0].name, "Леска 3,0мм");
        assert!(expected.fields.costs_complete());
    }

    /// An empty department must be a visible prerequisite, never a silent
    /// «Демо» substitution that fails mid-run on a live 1C base.
    #[test]
    fn empty_department_is_rejected_not_defaulted() {
        let mut doc = report();
        doc["department_1c"] = json!("");
        assert_eq!(
            ExpectedDocument::from_report(&doc).unwrap_err(),
            "Не заполнено: Подразделение"
        );
        let issue = document_issues(&doc)
            .into_iter()
            .find(|issue| issue.code == "missing_field" && issue.field == "Подразделение")
            .expect("missing department is reported");
        assert_eq!(issue.action, "correct_report");
    }
}

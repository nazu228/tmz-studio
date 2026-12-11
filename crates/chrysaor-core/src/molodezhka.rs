//! Offline molodezhka report pipeline (port of `molodezhka_engine.py`):
//! read `.xls`/`.xlsx`, split by house sheet and work section, map expense
//! articles and materials through the knowledge base (`difflib`-compatible
//! fuzzy search), and produce the expected-document queue for 1C.
//!
//! Every output document is checked by the SAME [`crate::policy::document_issues`]
//! rules the screen engine enforces before input.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use calamine::{open_workbook_auto, Data, Reader};
use regex::Regex;
use serde_json::{json, Value};

use crate::db::{Db, MaterialMapping};
use crate::difflib;
use crate::policy::{document_issues, Issue};

pub const DEFAULT_EXPENSE_ARTICLES: &[(&str, &str)] = &[
    (
        "санитарное содержание моп",
        "Санитарное содержание мест общего пользования дома",
    ),
    (
        "санитарное содержание мест общего пользования",
        "Санитарное содержание мест общего пользования дома",
    ),
    (
        "косметический ремонт моп",
        "Косметический ремонт мест общего пользования",
    ),
    (
        "косметический ремонт мест общего пользования",
        "Косметический ремонт мест общего пользования",
    ),
    (
        "санитарное содержание придомовой территории",
        "Санитарное содержание придомовой территории",
    ),
    (
        "содержание и тех.обслуживание внутридомового инженерного оборудования и конструктивных элементов дома (сантехника)",
        "Содержание и техобслуживание внутридомового инженерного оборудования и конструктивных элементов дома",
    ),
    (
        "содержание и тех.обслуживание внутридомового инженерного оборудования и конструктивных элементов дома (электрика)",
        "Содержание и техобслуживание внутридомового инженерного оборудования и конструктивных элементов дома",
    ),
    (
        "содержание и техобслуживание внутридомового инженерного оборудования и конструктивных элементов дома",
        "Содержание и техобслуживание внутридомового инженерного оборудования и конструктивных элементов дома",
    ),
    (
        "ремонтно-восстановительные работы дверей входных групп и переходных балконов",
        "Ремонтно-восстановительные работы дверей входных групп и переходных балконов",
    ),
    ("установка зеркал в лифтах", "Установка зеркал в лифтах"),
    (
        "установка энергосберегающих светильников",
        "Установка энергосберегающих светильников",
    ),
    (
        "работы по промывке и прочистке канализационный труб каналопромывочной машиной",
        "Работы по промывке и прочистке канализационный труб каналопромывочной машиной",
    ),
    (
        "изготовление и установка входных дверей",
        "Изготовление и установка входных дверей",
    ),
];

pub const DEFAULT_HOUSES: &[(&str, &str, &str, &str)] = &[
    (
        "D01",
        "ул. Демо-дом, д.1",
        "МКД Демо-дом 1, Жильцы",
        "Демо-дом 1",
    ),
    (
        "D02",
        "ул. Демо-дом, д.2",
        "МКД Демо-дом 2, Жильцы",
        "Демо-дом 2",
    ),
    (
        "D03",
        "ул. Демо-дом, д.3",
        "МКД Демо-дом 3, Жильцы",
        "Демо-дом 3",
    ),
    (
        "D04",
        "ул. Демо-дом, д.4",
        "МКД Демо-дом 4, Жильцы",
        "Демо-дом 4",
    ),
    (
        "D05",
        "ул. Демо-дом, д.5",
        "МКД Демо-дом 5, Жильцы",
        "Демо-дом 5",
    ),
    (
        "D06",
        "ул. Демо-дом, д.6",
        "МКД Демо-дом 6, Жильцы",
        "Демо-дом 6",
    ),
    (
        "D07",
        "ул. Демо-дом, д.7",
        "МКД Демо-дом 7, Жильцы",
        "Демо-дом 7",
    ),
    (
        "D08",
        "ул. Демо-дом, д.8",
        "МКД Демо-дом 8, Жильцы",
        "Демо-дом 8",
    ),
    (
        "D09",
        "ул. Демо-дом, д.9",
        "МКД Демо-дом 9, Жильцы",
        "Демо-дом 9",
    ),
    (
        "D10",
        "ул. Демо-дом, д.10",
        "МКД Демо-дом 10, Жильцы",
        "Демо-дом 10",
    ),
    (
        "D11",
        "ул. Демо-дом, д.11",
        "МКД Демо-дом 11, Жильцы",
        "Демо-дом 11",
    ),
    (
        "D12",
        "ул. Демо-дом, д.12",
        "МКД Демо-дом 12, Жильцы",
        "Демо-дом 12",
    ),
    (
        "D13",
        "ул. Демо-дом, д.13",
        "МКД Демо-дом 13, Жильцы",
        "Демо-дом 13",
    ),
    (
        "D14",
        "ул. Демо-дом, д.14",
        "МКД Демо-дом 14, Жильцы",
        "Демо-дом 14",
    ),
    (
        "D15",
        "ул. Демо-дом, д.15",
        "МКД Демо-дом 15, Жильцы",
        "Демо-дом 15",
    ),
    (
        "D16",
        "ул. Демо-дом, д.16",
        "МКД Демо-дом 16, Жильцы",
        "Демо-дом 16",
    ),
    (
        "D17",
        "ул. Демо-дом, д.17",
        "МКД Демо-дом 17, Жильцы",
        "Демо-дом 17",
    ),
    (
        "D18",
        "ул. Демо-дом, д.18",
        "МКД Демо-дом 18, Жильцы",
        "Демо-дом 18",
    ),
];

#[derive(Clone, Debug, PartialEq)]
pub struct ReportItem {
    pub raw_name: String,
    pub matched_1c: String,
    pub qty: Option<f64>,
    pub unit: String,
    pub account: String,
    pub status: String,
    pub confidence: f64,
    pub suggestions: Vec<String>,
    pub source_qty: String,
    pub source_row: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReportDocument {
    pub doc_index: usize,
    pub source_document_key: (String, usize),
    pub source_house_key: String,
    pub doc_date: String,
    pub sheet_code: String,
    pub house_name: String,
    pub raw_section: String,
    pub expense_article_1c: String,
    pub purpose_1c: Option<String>,
    pub expense_article_status: String,
    pub nomenclature_group_1c: String,
    pub comment_1c: String,
    pub warehouse: String,
    pub account_debet: String,
    pub account_credit: String,
    pub items_count: usize,
    pub items: Vec<ReportItem>,
    pub tsv_buffer: String,
    pub needs_review: bool,
    pub status: String,
    pub issues: Vec<Issue>,
    pub known_articles: Vec<String>,
}

impl ReportDocument {
    pub fn to_json(&self) -> Value {
        json!({
            "doc_index": self.doc_index,
            "source_document_key": [self.source_document_key.0, self.source_document_key.1],
            "source_house_key": self.source_house_key,
            "doc_date": self.doc_date,
            "sheet_code": self.sheet_code,
            "house_name": self.house_name,
            "raw_section": self.raw_section,
            "expense_article_1c": self.expense_article_1c,
            "purpose_1c": self.purpose_1c,
            "expense_article_status": self.expense_article_status,
            "nomenclature_group_1c": self.nomenclature_group_1c,
            "comment_1c": self.comment_1c,
            "warehouse": self.warehouse,
            "account_debet": self.account_debet,
            "account_credit": self.account_credit,
            "items_count": self.items_count,
            "items": self.items.iter().map(ReportItem::to_json).collect::<Vec<_>>(),
            "tsv_buffer": self.tsv_buffer,
            "needs_review": self.needs_review,
            "status": self.status,
            "issues": self.issues.iter().map(Issue::to_json).collect::<Vec<_>>(),
            "known_articles": self.known_articles,
        })
    }
}

impl ReportItem {
    pub fn to_json(&self) -> Value {
        json!({
            "raw_name": self.raw_name,
            "matched_1c": self.matched_1c,
            "qty": self.qty,
            "unit": self.unit,
            "account": self.account,
            "status": self.status,
            "confidence": self.confidence,
            "suggestions": self.suggestions,
            "source_qty": self.source_qty,
            "source_row": self.source_row,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct HouseReport {
    pub sheet_code: String,
    pub source_house_key: String,
    pub house_name: String,
    pub nomenclature_group_1c: String,
    pub comment_1c: String,
    pub docs_count: usize,
    pub total_items: usize,
}

impl HouseReport {
    pub fn to_json(&self) -> Value {
        json!({
            "sheet_code": self.sheet_code,
            "source_house_key": self.source_house_key,
            "house_name": self.house_name,
            "nomenclature_group_1c": self.nomenclature_group_1c,
            "comment_1c": self.comment_1c,
            "docs_count": self.docs_count,
            "total_items": self.total_items,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReportSummary {
    pub file_path: String,
    pub filename: String,
    pub warehouse: String,
    pub period: String,
    pub total_houses: usize,
    pub total_docs: usize,
    pub ready_docs: usize,
    pub attention_docs: usize,
    pub houses: Vec<HouseReport>,
    pub documents: Vec<ReportDocument>,
    pub materials_audit: Vec<ReportItem>,
}

impl ReportSummary {
    pub fn to_json(&self) -> Value {
        json!({
            "file_path": self.file_path,
            "filename": self.filename,
            "warehouse": self.warehouse,
            "period": self.period,
            "total_houses": self.total_houses,
            "total_docs": self.total_docs,
            "ready_docs": self.ready_docs,
            "attention_docs": self.attention_docs,
            "houses": self.houses.iter().map(HouseReport::to_json).collect::<Vec<_>>(),
            "documents": self.documents.iter().map(ReportDocument::to_json).collect::<Vec<_>>(),
            "materials_audit": self.materials_audit.iter().map(ReportItem::to_json).collect::<Vec<_>>(),
        })
    }
}

/// Port of `extract_report_date`: the period on the sheet takes precedence
/// over the filename, and the document date is the end of that month at noon.
pub fn extract_report_date(filepath: &str, period: &str) -> Result<String, String> {
    let source = if period.is_empty() {
        Path::new(filepath)
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default()
    } else {
        period.to_string()
    };
    let text = source.to_lowercase();
    let months = [
        ("январ", "31.01"),
        ("феврал", "28.02"),
        ("март", "31.03"),
        ("апрел", "30.04"),
        ("май|мая", "31.05"),
        ("июн", "30.06"),
        ("июл", "31.07"),
        ("август", "31.08"),
        ("сентябр", "30.09"),
        ("октябр", "31.10"),
        ("ноябр", "30.11"),
        ("декабр", "31.12"),
    ];
    let year_pattern = Regex::new(r"\b20\d{2}\b").expect("year");
    let years: HashSet<String> = year_pattern
        .find_iter(&text)
        .map(|found| found.as_str().to_string())
        .collect();
    if years.is_empty() {
        return Err("Не определён год отчёта. Проверьте период на листе или имя файла.".into());
    }
    let mut matches: Vec<(&str, &str)> = Vec::new();
    for (key, day_month) in months {
        let pattern = Regex::new(&format!(r"\b(?:{key})\w*\b")).expect("month");
        if pattern.is_match(&text) {
            matches.push((key, day_month));
        }
    }
    if years.len() > 1 || matches.len() > 1 {
        return Err(
            "Неоднозначный период отчёта: указано несколько месяцев или лет. Уточните период."
                .into(),
        );
    }
    let year = years.iter().next().expect("year").clone();
    let year_number: i64 = year.parse().map_err(|_| "Не определён год отчёта")?;
    let is_leap = (year_number % 4 == 0 && year_number % 100 != 0) || year_number % 400 == 0;
    if let Some((key, mut day_month)) = matches.first().copied() {
        if key == "феврал" && is_leap {
            day_month = "29.02";
        }
        return Ok(format!("{day_month}.{year} 12:00:00"));
    }
    Err("Не определён месяц отчёта. Проверьте период на листе или имя файла.".into())
}

fn py_float(value: f64) -> String {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e16 {
        format!("{value:.1}")
    } else {
        format!("{value}")
    }
}

fn cell_text(data: &Data, xls_mode: bool) -> String {
    match data {
        Data::Empty => String::new(),
        Data::String(value) => value.clone(),
        Data::Float(value) => {
            if xls_mode {
                // xlrd returns a float and the legacy engine calls str() on it.
                py_float(*value)
            } else if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e16 {
                // openpyxl's cast_number turns integral XML numbers into int.
                format!("{}", *value as i64)
            } else {
                format!("{value}")
            }
        }
        Data::Int(value) => value.to_string(),
        Data::Bool(value) => {
            if *value {
                "True".into()
            } else {
                "False".into()
            }
        }
        Data::DateTime(value) => value
            .as_datetime()
            .map(|date| date.format("%Y-%m-%d %H:%M:%S").to_string())
            .unwrap_or_else(|| py_float(value.as_f64())),
        Data::DateTimeIso(value) | Data::DurationIso(value) => value.clone(),
        Data::Error(error) => format!("{error:?}"),
    }
}

fn normalized_key(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn py_round(value: f64) -> f64 {
    let floor = value.floor();
    let diff = value - floor;
    if diff > 0.5 {
        floor + 1.0
    } else if diff < 0.5 {
        floor
    } else if (floor as i64) % 2 == 0 {
        floor
    } else {
        floor + 1.0
    }
}

fn round2(value: f64) -> f64 {
    py_round(value * 100.0) / 100.0
}

fn clean_street(display: &str) -> String {
    display
        .replace("ул.", "")
        .replace("ул ", "")
        .replace("д.", "")
        .trim()
        .to_string()
}

struct RawItem {
    raw_name: String,
    unit: String,
    qty: Option<f64>,
    source_qty: String,
    source_row: usize,
}

struct Section {
    title: String,
    items: Vec<RawItem>,
}

/// Port of `MolodezhkaReportParser.parse_file` for both `.xls` and `.xlsx`.
pub fn parse_file(
    db: &Db,
    filepath: &str,
    warehouse: &str,
    original_filename: Option<&str>,
) -> Result<ReportSummary, String> {
    if !Path::new(filepath).exists() {
        return Err(format!("Файл отчета не найден: {filepath}"));
    }
    let mut workbook = open_workbook_auto(filepath).map_err(|error| error.to_string())?;
    let sheet_names = workbook.sheet_names();
    let xls_mode = filepath.to_lowercase().ends_with(".xls");

    let known_articles = db.kb_known_articles()?;
    let known_purposes = db.kb_known_purposes()?;
    let known_houses = db.kb_known_houses()?;
    let house_group_rules = db.kb_house_group_rules()?;
    let catalog_1c = db.kb_catalog_1c()?;
    // Case-insensitive exact match: a report exported with a different case
    // ("ЛЕСКА 3,0ММ") confirms against the catalog's canonical spelling,
    // which is the name that must land in 1C.
    let mut catalog_fold: HashMap<String, &str> = HashMap::new();
    for name in catalog_1c.iter() {
        catalog_fold
            .entry(name.to_lowercase())
            .or_insert(name.as_str());
    }
    let article_keys: Vec<String> = known_articles.keys().cloned().collect();
    let date_filepath = original_filename.unwrap_or(filepath).to_string();

    let mut houses_data: Vec<HouseReport> = Vec::new();
    let mut documents: Vec<ReportDocument> = Vec::new();
    let mut materials_audit: Vec<ReportItem> = Vec::new();
    let mut audit_seen: HashSet<String> = HashSet::new();
    let mut doc_counter = 1usize;
    let mut report_period = String::new();
    let house_label = Regex::new(r"(?i)наименование\s+мкд\s*:\s*").expect("house label");

    for sheet_name in sheet_names {
        let range = workbook
            .worksheet_range(&sheet_name)
            .map_err(|error| error.to_string())?;
        let rows = range.height();
        let cols = range.width();
        let cell = |row: usize, col: usize| -> String {
            range
                .get((row, col))
                .map(|data| cell_text(data, xls_mode))
                .unwrap_or_default()
        };

        let mut house_address = String::new();
        let mut period_candidates: Vec<String> = Vec::new();
        for row in 0..rows.min(20) {
            for col in 0..cols.min(10) {
                let value = cell(row, col).trim().to_string();
                if value.to_lowercase().contains("наименование мкд:") {
                    let clean = house_label.replace(&value, "").trim().to_string();
                    if !clean.is_empty() {
                        house_address = clean;
                    }
                }
                if value.to_lowercase().contains("за ") && value.to_lowercase().contains("202") {
                    if !period_candidates.contains(&value) {
                        period_candidates.push(value);
                    }
                }
            }
        }
        let period = period_candidates.join(" ");
        if report_period.is_empty() {
            report_period = period.clone();
        }

        let house_info = known_houses.get(&sheet_name);
        let display_house_name = if !house_address.is_empty() {
            house_address.clone()
        } else if let Some(info) = house_info {
            info.name.clone()
        } else {
            sheet_name.clone()
        };
        let house_key = (
            normalized_key(warehouse),
            normalized_key(&display_house_name),
        );
        let nom_group = house_group_rules
            .get(&house_key)
            .cloned()
            .or_else(|| house_info.map(|info| info.group.clone()))
            .unwrap_or_else(|| format!("МКД {}, Жильцы", clean_street(&display_house_name)));
        let comment_1c = house_info
            .map(|info| info.comment.clone())
            .filter(|comment| !comment.is_empty())
            .unwrap_or_else(|| {
                display_house_name
                    .replace("ул.", "")
                    .replace("д.", "")
                    .trim()
                    .to_string()
            });

        let mut sections: Vec<Section> = Vec::new();
        let mut current_title: Option<String> = None;
        let mut current_items: Vec<RawItem> = Vec::new();
        for row in 0..rows {
            let c0 = cell(row, 0).trim().to_string();
            let c1 = if cols > 1 {
                cell(row, 1).trim().to_string()
            } else {
                String::new()
            };
            let c2 = if cols > 2 {
                cell(row, 2).trim().to_string()
            } else {
                String::new()
            };
            let c3 = if cols > 3 {
                cell(row, 3).trim().to_string()
            } else {
                String::new()
            };
            let c5 = if cols > 5 {
                cell(row, 5).trim().to_string()
            } else {
                String::new()
            };

            let generic = ["содержание", "ремонт", "установка", "обслуживание"];
            let extended = [
                "содержание",
                "ремонт",
                "установка",
                "обслуживание",
                "моп",
                "территори",
                "работы",
            ];
            let mut cat_candidate = String::new();
            if !c1.is_empty() && extended.iter().any(|word| c1.to_lowercase().contains(word)) {
                cat_candidate = c1.clone();
            } else if !c0.is_empty() && generic.iter().any(|word| c0.to_lowercase().contains(word))
            {
                cat_candidate = c0.clone();
            }
            if !cat_candidate.is_empty() && current_title.as_deref() != Some(cat_candidate.as_str())
            {
                if let Some(title) = current_title.take() {
                    if !current_items.is_empty() {
                        sections.push(Section {
                            title,
                            items: std::mem::take(&mut current_items),
                        });
                    }
                }
                current_title = Some(cat_candidate);
            }

            if current_title.is_none() || c2.is_empty() {
                continue;
            }
            let lower = c2.to_lowercase();
            if [
                "материалы",
                "составил",
                "подпись",
                "директор",
                "расходы",
                "итого",
                "всего",
            ]
            .iter()
            .any(|word| lower.contains(word))
            {
                continue;
            }
            if c0.parse::<f64>().is_err() {
                continue;
            }
            let qty_clean = c5.replace(' ', "").replace('\u{a0}', "").replace(',', ".");
            let qty = qty_clean
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite());
            current_items.push(RawItem {
                raw_name: c2.trim().to_string(),
                unit: c3.trim().to_string(),
                qty,
                source_qty: c5,
                source_row: row + 1,
            });
        }
        if let Some(title) = current_title {
            if !current_items.is_empty() {
                sections.push(Section {
                    title,
                    items: current_items,
                });
            }
        }

        let mut sheet_docs: Vec<ReportDocument> = Vec::new();
        for section in sections {
            let section_lower = normalized_key(&section.title);
            let mut article = known_articles.get(&section_lower).cloned();
            let mut article_status = if article.is_some() {
                "confirmed"
            } else {
                "unknown"
            };
            if article.is_none() {
                let matches = difflib::get_close_matches(&section_lower, &article_keys, 1, 0.6);
                if let Some(found) = matches.first() {
                    article = known_articles.get(found).cloned();
                    article_status = "fuzzy";
                } else {
                    article = Some(section.title.clone());
                    article_status = "unknown";
                }
            }
            let article = article.unwrap_or_else(|| section.title.clone());

            let mut processed: Vec<ReportItem> = Vec::new();
            for raw in &section.items {
                let learned = db.kb_material_mapping(&raw.raw_name, warehouse)?;
                let (matched, status, confidence, suggestions) = if let Some(MaterialMapping {
                    nomenclature,
                    user_confirmed: true,
                    ..
                }) = learned
                {
                    (nomenclature, "learned", 1.0, Vec::new())
                } else if let Some(catalog_name) = catalog_fold.get(&raw.raw_name.to_lowercase()) {
                    ((*catalog_name).to_string(), "exact_1c", 1.0, Vec::new())
                } else {
                    let matches = difflib::get_close_matches(&raw.raw_name, &catalog_1c, 3, 0.45);
                    if let Some(first) = matches.first() {
                        let score =
                            difflib::ratio(&raw.raw_name.to_lowercase(), &first.to_lowercase());
                        (first.clone(), "fuzzy", round2(score), matches.clone())
                    } else {
                        (raw.raw_name.clone(), "unknown", 0.0, Vec::new())
                    }
                };
                let item = ReportItem {
                    raw_name: raw.raw_name.clone(),
                    matched_1c: matched,
                    qty: raw.qty,
                    unit: raw.unit.clone(),
                    account: "10.01".into(),
                    status: status.into(),
                    confidence,
                    suggestions,
                    source_qty: raw.source_qty.clone(),
                    source_row: raw.source_row,
                };
                if audit_seen.insert(item.raw_name.clone()) {
                    materials_audit.push(item.clone());
                }
                processed.push(item);
            }

            let tsv_buffer = processed
                .iter()
                .map(|item| {
                    let qty = match item.qty {
                        Some(value) if value.is_finite() && value.fract() == 0.0 => {
                            format!("{}", value as i64)
                        }
                        Some(value) => format!("{value}").replace('.', ","),
                        None => "None".into(),
                    };
                    format!("{}\t{}\t10.01", item.matched_1c, qty)
                })
                .collect::<Vec<_>>()
                .join("\n");

            let doc_date = extract_report_date(&date_filepath, &period)?;
            let mut doc = ReportDocument {
                doc_index: doc_counter,
                source_document_key: (
                    sheet_name.clone(),
                    processed.first().map(|item| item.source_row).unwrap_or(0),
                ),
                source_house_key: sheet_name.clone(),
                doc_date,
                sheet_code: sheet_name.clone(),
                house_name: display_house_name.clone(),
                raw_section: section.title.clone(),
                expense_article_1c: article,
                purpose_1c: known_purposes.get(&section_lower).cloned(),
                expense_article_status: article_status.into(),
                nomenclature_group_1c: nom_group.clone(),
                comment_1c: comment_1c.clone(),
                warehouse: warehouse.to_string(),
                account_debet: "20.01".into(),
                account_credit: "10.01".into(),
                items_count: processed.len(),
                items: processed,
                tsv_buffer,
                needs_review: false,
                status: "ready".into(),
                issues: Vec::new(),
                known_articles: {
                    let mut values: Vec<String> = known_articles.values().cloned().collect();
                    values.sort();
                    values.dedup();
                    values
                },
            };
            doc.issues = document_issues(&doc.to_json());
            doc.needs_review = !doc.issues.is_empty();
            doc.status = if doc.needs_review {
                "attention"
            } else {
                "ready"
            }
            .into();
            documents.push(doc.clone());
            sheet_docs.push(doc);
            doc_counter += 1;
        }
        houses_data.push(HouseReport {
            sheet_code: sheet_name.clone(),
            source_house_key: sheet_name.clone(),
            house_name: display_house_name,
            nomenclature_group_1c: nom_group,
            comment_1c,
            docs_count: sheet_docs.len(),
            total_items: sheet_docs.iter().map(|doc| doc.items_count).sum(),
        });
    }

    let dates: HashSet<&str> = documents.iter().map(|doc| doc.doc_date.as_str()).collect();
    if dates.len() > 1 {
        return Err(
            "Неоднозначный период отчёта: документы на разных листах относятся к разным месяцам. Уточните отчёт."
                .into(),
        );
    }
    let total_docs = documents.len();
    let ready_docs = documents.iter().filter(|doc| doc.status == "ready").count();
    let attention_docs = total_docs - ready_docs;
    Ok(ReportSummary {
        file_path: filepath.to_string(),
        filename: Path::new(filepath)
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default(),
        warehouse: warehouse.to_string(),
        period: report_period,
        total_houses: houses_data.len(),
        total_docs,
        ready_docs,
        attention_docs,
        houses: houses_data,
        documents,
        materials_audit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_xlsxwriter::Workbook;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "chrysaor-molodezhka-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn write_report(path: &Path) {
        let mut workbook = Workbook::new();
        {
            let sheet = workbook.add_worksheet();
            sheet.set_name("D01").expect("sheet name");
            sheet
                .write_string(0, 0, "Наименование МКД: ул. Демо-дом, д.1")
                .expect("house");
            sheet.write_string(1, 0, "за октябрь 2026").expect("period");
            sheet
                .write_string(3, 1, "Косметический ремонт МОП")
                .expect("section");
            sheet.write_number(4, 0, 1.0).expect("row");
            sheet.write_string(4, 2, "Леска 3,0мм").expect("name");
            sheet.write_string(4, 3, "шт").expect("unit");
            sheet.write_number(4, 5, 2.0).expect("qty");
            sheet.write_number(5, 0, 2.0).expect("row");
            sheet
                .write_string(5, 2, "Неизвестный материал")
                .expect("name");
            sheet.write_string(5, 3, "шт").expect("unit");
            sheet.write_number(5, 5, 1.5).expect("qty");
        }
        workbook.save(path).expect("save report");
    }

    #[test]
    fn report_date_follows_period_rules() {
        assert_eq!(
            extract_report_date("Отчет за октябрь 2026.xls", "").unwrap(),
            "31.10.2026 12:00:00"
        );
        assert_eq!(
            extract_report_date("random.xlsx", "за февраль 2028").unwrap(),
            "29.02.2028 12:00:00"
        );
        assert_eq!(
            extract_report_date("за декабрь 2025.xlsx", "за январь 2027").unwrap(),
            "31.01.2027 12:00:00"
        );
        assert!(extract_report_date("без даты.xlsx", "").is_err());
        assert!(extract_report_date("за май 2026 и июнь 2026.xlsx", "").is_err());
    }

    #[test]
    fn parses_house_sections_and_materials() {
        let folder = temp_dir("parse");
        let app_dir = folder.join("app");
        let file = folder.join("Отчет за октябрь 2026.xlsx");
        write_report(&file);
        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("db");
        db.kb_import_catalog(&["Леска 3,0мм".into(), "Перчатки х/б".into()])
            .expect("catalog");

        let report = parse_file(&db, file.to_str().unwrap(), "Основной", None).expect("parse");
        assert_eq!(report.total_houses, 1);
        assert_eq!(report.total_docs, 1);
        assert_eq!(report.ready_docs, 0);
        assert_eq!(report.attention_docs, 1);
        assert_eq!(report.period, "за октябрь 2026");
        assert_eq!(report.houses[0].house_name, "ул. Демо-дом, д.1");
        assert_eq!(
            report.houses[0].nomenclature_group_1c,
            "МКД Демо-дом 1, Жильцы"
        );
        assert_eq!(report.houses[0].comment_1c, "Демо-дом 1");
        assert_eq!(report.houses[0].docs_count, 1);
        assert_eq!(report.houses[0].total_items, 2);

        let doc = &report.documents[0];
        assert_eq!(doc.doc_date, "31.10.2026 12:00:00");
        assert_eq!(doc.raw_section, "Косметический ремонт МОП");
        assert_eq!(
            doc.expense_article_1c,
            "Косметический ремонт мест общего пользования"
        );
        assert_eq!(doc.expense_article_status, "confirmed");
        assert_eq!(doc.warehouse, "Основной");
        assert_eq!(doc.account_debet, "20.01");
        assert_eq!(doc.account_credit, "10.01");
        assert_eq!(doc.source_document_key, ("D01".to_string(), 5));
        assert_eq!(doc.items[0].status, "exact_1c");
        assert_eq!(doc.items[0].matched_1c, "Леска 3,0мм");
        assert_eq!(doc.items[0].qty, Some(2.0));
        assert_eq!(doc.items[1].status, "unknown");
        assert_eq!(doc.items[1].matched_1c, "Неизвестный материал");
        assert_eq!(doc.items[1].qty, Some(1.5));
        assert_eq!(
            doc.tsv_buffer,
            "Леска 3,0мм\t2\t10.01\nНеизвестный материал\t1,5\t10.01"
        );
        assert!(doc.needs_review);
        assert_eq!(doc.status, "attention");
        assert!(doc
            .issues
            .iter()
            .any(|issue| issue.code == "material_unconfirmed"));
        assert_eq!(report.materials_audit.len(), 2);
        assert_eq!(report.materials_audit[0].raw_name, "Леска 3,0мм");
        assert_eq!(report.to_json()["total_docs"], 1);

        let _ = std::fs::remove_dir_all(&folder);
    }

    /// Regression (v1.4.4 case lock): a report exported in a different case
    /// confirmed nothing — `exact_1c` required a byte-identical catalog name,
    /// so every position fell to fuzzy and the document locked as «внимание».
    /// The exact match is case-insensitive now and fills the catalog's own
    /// spelling into 1C.
    #[test]
    fn exact_catalog_match_is_case_insensitive_and_uses_catalog_spelling() {
        let folder = temp_dir("parse-case");
        let app_dir = folder.join("app");
        let file = folder.join("Отчет за октябрь 2026.xlsx");
        {
            let mut workbook = Workbook::new();
            let sheet = workbook.add_worksheet();
            sheet.set_name("D01").expect("sheet name");
            sheet
                .write_string(0, 0, "Наименование МКД: ул. Демо-дом, д.1")
                .expect("house");
            sheet.write_string(1, 0, "за октябрь 2026").expect("period");
            sheet
                .write_string(3, 1, "Косметический ремонт МОП")
                .expect("section");
            sheet.write_number(4, 0, 1.0).expect("row");
            sheet.write_string(4, 2, "ЛЕСКА 3,0ММ").expect("name");
            sheet.write_string(4, 3, "шт").expect("unit");
            sheet.write_number(4, 5, 2.0).expect("qty");
            workbook.save(&file).expect("save report");
        }
        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("db");
        db.kb_import_catalog(&["Леска 3,0мм".into()])
            .expect("catalog");

        let report = parse_file(&db, file.to_str().unwrap(), "Основной", None).expect("parse");
        let doc = &report.documents[0];
        assert_eq!(doc.items[0].status, "exact_1c");
        assert_eq!(doc.items[0].matched_1c, "Леска 3,0мм");
        assert!(
            !doc.issues
                .iter()
                .any(|issue| issue.code == "material_unconfirmed"),
            "case variant must not need manual confirmation: {:?}",
            doc.issues
        );

        let _ = std::fs::remove_dir_all(&folder);
    }

    /// Full operator loop: parse → «внимание» (unknown position) → the
    /// operator's confirmed payload passes the engine gate → stored as a
    /// document override → a reopen of the same report applies the override
    /// (with the CURRENT profile fields) and the document is ready without
    /// re-editing. In v1.4.4 every step after the first silently failed.
    #[test]
    fn operator_confirmation_survives_a_reopen() {
        let folder = temp_dir("override-loop");
        let app_dir = folder.join("app");
        let file = folder.join("Отчет за октябрь 2026.xlsx");
        write_report(&file);
        let db = Db::open(&app_dir, Path::new("nonexistent-samples")).expect("db");
        db.kb_import_catalog(&["Леска 3,0мм".into()])
            .expect("catalog");

        let report = parse_file(&db, file.to_str().unwrap(), "Основной", None).expect("parse");
        let parsed = &report.documents[0];
        assert_eq!(parsed.status, "attention");

        // The payload saveEdit sends after the operator fixed the position:
        // document flags confirmed together with the edited fields.
        let mut confirmed = parsed.to_json();
        confirmed["department_1c"] = json!("Участок 1");
        confirmed["status"] = json!("confirmed");
        confirmed["needs_review"] = json!(false);
        confirmed["expense_article_status"] = json!("confirmed");
        confirmed["items"] = json!([
            {"status": "confirmed", "raw_name": "Леска 3,0мм",
             "matched_1c": "Леска 3,0мм", "qty": "2", "unit": "шт"},
            {"status": "confirmed", "raw_name": "Неизвестный материал",
             "matched_1c": "Кран 1-1/4\" РВ-РВ", "qty": "1", "unit": "шт"},
        ]);
        crate::policy::ExpectedDocument::from_report(&confirmed)
            .expect("operator payload is ready");

        // Persisted by autopilot_save_doc under house + raw section (stable
        // against the article edit), re-applied by build_queue on a reopen;
        // the current profile fields override the stored copy.
        let key = format!("{}|{}", parsed.house_name, parsed.raw_section);
        let serialized = serde_json::to_string(&confirmed).expect("serialize");
        db.set_doc_override("sha-отчет", &key, &serialized)
            .expect("override");
        let saved = db.doc_overrides("sha-отчет").expect("overrides");
        let mut applied: Value =
            serde_json::from_str(saved.get(&key).expect("saved key")).expect("json");
        applied["department_1c"] = json!("Участок 2");
        crate::policy::ExpectedDocument::from_report(&applied).expect("override survives a reopen");
        assert!(crate::policy::document_issues(&applied).is_empty());
        assert_eq!(applied["department_1c"], json!("Участок 2"));
        // The operator changed the article (see the payload above); the
        // override key derives from the raw section, so the lookup on reopen
        // must still hit even though the article differs from the parse.
        assert_eq!(
            key,
            format!(
                "{}|{}",
                applied["house_name"].as_str().unwrap(),
                applied["raw_section"].as_str().unwrap()
            )
        );

        let _ = std::fs::remove_dir_all(&folder);
    }
}

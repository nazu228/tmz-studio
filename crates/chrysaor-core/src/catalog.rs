//! Materials catalog import: turn a user-supplied file (1C nomenclature
//! export or a plain list) into catalog rows for the knowledge base.
//!
//! The legacy console only accepted pasted line-by-line names
//! (`POST /autopilot/import-catalog`). Desktop users asked to load the
//! whole new materials base from a file instead: `.xls/.xlsx/.xlsm/.ods`
//! sheets are parsed with calamine (column mapping by header text, with a
//! first-column fallback), `.txt/.csv` keep the legacy line semantics.

use std::collections::HashSet;
use std::path::Path;

use calamine::{open_workbook_auto, Data, Reader};

/// One parsed catalog row. `name` is required; the rest are optional
/// overrides for the seeded defaults (`шт` / `10.01`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogItem {
    pub name: String,
    pub code_1c: Option<String>,
    pub unit: Option<String>,
    pub account: Option<String>,
}

const MAX_ROWS: usize = 50_000;

/// Read a catalog file. Supported: `.txt`, `.csv` (one name per line,
/// legacy paste semantics) and `.xls`, `.xlsx`, `.xlsm`, `.ods`, `.xlsb`
/// (first non-empty sheet; headers `Код/Наименование/Единица/Счет` are
/// detected case-insensitively by substring, otherwise the first
/// non-empty column is treated as names).
pub fn read_catalog_file(path: &Path) -> Result<Vec<CatalogItem>, String> {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "txt" | "csv" => {
            let text = std::fs::read_to_string(path)
                .map_err(|error| format!("не удалось прочитать файл: {error}"))?;
            let items = text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(|name| CatalogItem {
                    name: name.to_string(),
                    code_1c: None,
                    unit: None,
                    account: None,
                })
                .collect();
            Ok(items)
        }
        "xls" | "xlsx" | "xlsm" | "ods" | "xlsb" => {
            let mut workbook = open_workbook_auto(path)
                .map_err(|error| format!("не удалось открыть файл: {error}"))?;
            let sheet_names = workbook.sheet_names();
            let mut last_error = String::new();
            for sheet_name in sheet_names {
                match workbook.worksheet_range(&sheet_name) {
                    Ok(range) => {
                        let items = read_range(range.rows());
                        if !items.is_empty() {
                            return Ok(items);
                        }
                    }
                    Err(error) => last_error = error.to_string(),
                }
            }
            if last_error.is_empty() {
                Ok(Vec::new())
            } else {
                Err(format!("не удалось прочитать лист: {last_error}"))
            }
        }
        _ => Err("поддерживаются файлы .txt, .csv, .xls, .xlsx, .xlsm, .ods".into()),
    }
}

fn cell_text(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(value) => value.trim().to_string(),
        Data::Float(value) => {
            if value.fract() == 0.0 && value.abs() < 1e15 {
                format!("{}", *value as i64)
            } else {
                value.to_string()
            }
        }
        Data::Int(value) => value.to_string(),
        Data::Bool(value) => value.to_string(),
        Data::DateTime(value) => value.to_string(),
        Data::DateTimeIso(value) | Data::DurationIso(value) => value.trim().to_string(),
        Data::Error(error) => format!("{error:?}"),
    }
}

/// Column indexes resolved from the (optional) header row.
struct Columns {
    name: usize,
    code: Option<usize>,
    unit: Option<usize>,
    account: Option<usize>,
    /// Rows before this index belong to the header and are skipped.
    data_from: usize,
}

fn detect_columns(rows: &[&[Data]]) -> Columns {
    let header = rows.first().map(|row| {
        row.iter()
            .map(|cell| cell_text(cell).to_lowercase())
            .collect::<Vec<_>>()
    });
    if let Some(header) = header {
        let find = |predicate: &dyn Fn(&str) -> bool| {
            header
                .iter()
                .position(|cell| predicate(cell))
                .filter(|_| header.iter().any(|cell| !cell.is_empty()))
        };
        let name = find(&|text| {
            text.contains("наимен")
                || text.contains("номенклат")
                || text.contains("материал")
                || text.contains("название")
                || text == "имя"
        });
        let unit = find(&|text| {
            text.contains("единиц") || text.starts_with("ед") || text.contains("ед.")
        });
        let account = find(&|text| text.contains("счет") || text.contains("счёт"));
        let code = find(&|text| text == "код" || text.starts_with("код"));
        if name.is_some() || unit.is_some() || account.is_some() || code.is_some() {
            return Columns {
                name: name.unwrap_or(0),
                code,
                unit,
                account,
                data_from: 1,
            };
        }
    }
    // No recognizable header: every row is data, the first non-empty
    // column is the material name.
    let first_data = rows
        .first()
        .map(|row| row.iter().position(|cell| !cell_text(cell).is_empty()))
        .flatten()
        .unwrap_or(0);
    Columns {
        name: first_data,
        code: None,
        unit: None,
        account: None,
        data_from: 0,
    }
}

fn read_range<'a>(rows: impl Iterator<Item = &'a [Data]>) -> Vec<CatalogItem> {
    let rows: Vec<&[Data]> = rows.collect();
    if rows.is_empty() {
        return Vec::new();
    }
    let columns = detect_columns(&rows);
    let mut items: Vec<CatalogItem> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for row in rows.iter().skip(columns.data_from) {
        if items.len() >= MAX_ROWS {
            break;
        }
        let text = |index: Option<usize>| -> String {
            index
                .and_then(|index| row.get(index))
                .map(cell_text)
                .unwrap_or_default()
        };
        let name = text(Some(columns.name));
        if name.is_empty() {
            continue;
        }
        if !seen.insert(name.clone()) {
            continue;
        }
        items.push(CatalogItem {
            name,
            code_1c: non_empty(text(columns.code)),
            unit: non_empty(text(columns.unit)),
            account: non_empty(text(columns.account)),
        });
    }
    items
}

fn non_empty(value: String) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_text_reads_names_line_by_line() {
        let dir = std::env::temp_dir().join("tmz-catalog-text");
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("catalog.txt");
        std::fs::write(&path, "  Белизна 1л \n\nВедро 12л\n").expect("write");
        let items = read_catalog_file(&path).expect("items");
        assert_eq!(
            items,
            vec![
                CatalogItem {
                    name: "Белизна 1л".into(),
                    code_1c: None,
                    unit: None,
                    account: None
                },
                CatalogItem {
                    name: "Ведро 12л".into(),
                    code_1c: None,
                    unit: None,
                    account: None
                },
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn catalog_xlsx_maps_headers_and_skips_empty_rows() {
        let dir = std::env::temp_dir().join("tmz-catalog-xlsx");
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("catalog.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet.write_string(0, 0, "Код").expect("code");
        sheet.write_string(0, 1, "Наименование").expect("name");
        sheet.write_string(0, 2, "Единица").expect("unit");
        sheet.write_string(0, 3, "Счет").expect("account");
        sheet.write_string(1, 0, "00012").expect("row code");
        sheet.write_string(1, 1, "Моп 40см").expect("row name");
        sheet.write_string(1, 2, "шт").expect("row unit");
        sheet.write_string(1, 3, "10.01").expect("row account");
        sheet.write_string(2, 1, "Перчатки х/б").expect("second name");
        workbook.save(&path).expect("save");

        let items = read_catalog_file(&path).expect("items");
        assert_eq!(
            items,
            vec![
                CatalogItem {
                    name: "Моп 40см".into(),
                    code_1c: Some("00012".into()),
                    unit: Some("шт".into()),
                    account: Some("10.01".into())
                },
                CatalogItem {
                    name: "Перчатки х/б".into(),
                    code_1c: None,
                    unit: None,
                    account: None
                },
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn catalog_sheet_without_headers_uses_first_non_empty_column() {
        let dir = std::env::temp_dir().join("tmz-catalog-noheader");
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("catalog.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet.write_string(0, 0, "Ведро 12л").expect("first");
        sheet.write_string(1, 0, "Веник Сорго").expect("second");
        workbook.save(&path).expect("save");

        let items = read_catalog_file(&path).expect("items");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "Ведро 12л");
        assert_eq!(items[1].name, "Веник Сорго");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

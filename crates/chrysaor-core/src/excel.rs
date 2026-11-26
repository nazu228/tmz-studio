//! Byte-faithful port of `excel_engine.generate_excel_file` (Phase 3).
//!
//! Layout contract locked by the parity oracle (tests/parity):
//! two sheets ("по складам" landscape / "общий бланк" portrait), merged
//! title rows, a 2-line warehouse header, thin borders everywhere, A4
//! fit-to-width printing with repeating header row 4, and the legacy
//! `save_new_workbook` numbering + atomic replace semantics.

use crate::config::{self, Organization};
use crate::py_str::{py_display, py_isdigit};
use crate::validate::{validation_errors, Qty};
use rust_xlsxwriter::{Format, FormatAlign, FormatBorder, Workbook, XlsxError};
use std::fmt;
use std::io::{Read, Write as IoWrite};
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum ExcelError {
    /// `ValueError(f"Unknown organization key: {org_key}")`
    UnknownOrg(String),
    /// First 10 validation messages joined with "\n" (Python `errors[:10]`).
    Validation(String),
    BadYear,
    BadMonth,
    /// Python `float()` failure text (unreachable after validation passes).
    QtyFloat(String),
    Xlsx(String),
    Io(String),
}

impl fmt::Display for ExcelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExcelError::UnknownOrg(key) => write!(f, "Unknown organization key: {key}"),
            ExcelError::Validation(messages) => write!(f, "{messages}"),
            ExcelError::BadYear => write!(f, "Некорректный год отчета."),
            ExcelError::BadMonth => write!(f, "Некорректный месяц отчета."),
            ExcelError::QtyFloat(text) => {
                write!(f, "could not convert string to float: '{text}'")
            }
            ExcelError::Xlsx(error) => write!(f, "{error}"),
            ExcelError::Io(error) => write!(f, "{error}"),
        }
    }
}

#[derive(Debug, serde::Serialize)]
pub struct GenerateResult {
    pub success: bool,
    pub filename: String,
    pub filepath: String,
    pub target_dir: String,
    pub rows_count: usize,
    pub file_size: u64,
    pub org_name: String,
    pub sheet1_name: String,
    pub sheet2_name: String,
}

/// Extract a request field with Python `req.get(key, default)` semantics:
/// a present (even null) value becomes its `str()` form.
pub fn request_string(request: &serde_json::Value, key: &str, default: &str) -> String {
    match request.get(key) {
        Some(value) if !value.is_null() => py_display(value),
        Some(_) => py_display(&serde_json::Value::Null),
        None => default.to_string(),
    }
}

/// Request `names` as Python `str()` forms. A non-array payload collapses to
/// an empty list (Python would iterate a string; such payloads never occur
/// in the parity corpora and fail validation either way).
pub fn request_strings(request: &serde_json::Value, key: &str) -> Vec<String> {
    match request.get(key).and_then(|value| value.as_array()) {
        Some(items) => items.iter().map(py_display).collect(),
        None => Vec::new(),
    }
}

/// Request `qtys` mapped to the domain quantity forms.
pub fn request_qtys(request: &serde_json::Value, key: &str) -> Vec<Qty> {
    match request.get(key).and_then(|value| value.as_array()) {
        Some(items) => items
            .iter()
            .map(|value| match value {
                serde_json::Value::String(text) => Qty::Text(text.clone()),
                serde_json::Value::Number(number) => {
                    if let Some(int) = number.as_i64() {
                        Qty::Int(int)
                    } else if let Some(uint) = number.as_u64() {
                        Qty::Int(uint as i64)
                    } else {
                        Qty::Float(number.as_f64().unwrap_or(f64::NAN))
                    }
                }
                other => Qty::Text(py_display(other)),
            })
            .collect(),
        None => Vec::new(),
    }
}

fn qty_to_f64(qty: &Qty) -> Result<f64, ExcelError> {
    let display = qty.display();
    let compact = display
        .replace('\u{a0}', "")
        .replace(' ', "")
        .replace(',', ".");
    compact
        .parse::<f64>()
        .map_err(|_| ExcelError::QtyFloat(display))
}

fn workbook_formats() -> (Format, Format, Format, Format, Format, Format) {
    let title = Format::new()
        .set_font_name("Arial")
        .set_font_size(14)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let subtitle = Format::new()
        .set_font_name("Arial")
        .set_font_size(10)
        .set_italic()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let header = Format::new()
        .set_font_name("Arial")
        .set_font_size(10.5)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
        .set_background_color("#EAEAEA")
        .set_border(FormatBorder::Thin);
    let number = Format::new()
        .set_font_name("Arial")
        .set_font_size(10.5)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let name = Format::new()
        .set_font_name("Arial")
        .set_font_size(10.5)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let blank_border = Format::new().set_border(FormatBorder::Thin);
    (title, subtitle, header, number, name, blank_border)
}

fn write_data_rows(
    worksheet: &mut rust_xlsxwriter::Worksheet,
    names: &[String],
    qtys: &[f64],
    number: &Format,
    name: &Format,
    blank_border: &Format,
    last_col: u16,
) -> Result<(), XlsxError> {
    let max_rows = names.len().max(qtys.len());
    for index in 0..max_rows {
        let row = (4 + index) as u32;
        worksheet.set_row_height(row, 22.0)?;
        worksheet.write_number_with_format(row, 0, (index + 1) as f64, number)?;
        let text = names.get(index).cloned().unwrap_or_default();
        worksheet.write_string_with_format(row, 1, text, name)?;
        let qty = qtys.get(index).copied().unwrap_or(0.0);
        worksheet.write_number_with_format(row, 2, qty, number)?;
        for col in 3..last_col {
            worksheet.write_blank(row, col, blank_border)?;
        }
    }
    Ok(())
}

fn apply_page_setup(
    worksheet: &mut rust_xlsxwriter::Worksheet,
    landscape: bool,
    margins: (f64, f64, f64, f64, f64, f64),
    footer_left: &str,
) -> Result<(), XlsxError> {
    if landscape {
        worksheet.set_landscape();
    } else {
        worksheet.set_portrait();
    }
    worksheet.set_paper_size(9); // A4, like openpyxl PAPERSIZE_A4
    worksheet.set_print_scale(100);
    worksheet.set_print_fit_to_pages(1, 0);
    worksheet.set_repeat_rows(3, 3)?; // print_title_rows '4:4'
    worksheet.set_margins(
        margins.0, margins.1, margins.2, margins.3, margins.4, margins.5,
    );
    worksheet.set_print_center_horizontally(true);
    worksheet.set_footer(format!("&L{footer_left}&RСтр. &P из &N"));
    Ok(())
}

fn build_workbook(
    org: &Organization,
    month: &str,
    year: &str,
    names: &[String],
    qtys: &[f64],
) -> Result<(Workbook, Vec<SheetMetrics>), XlsxError> {
    let (title, subtitle, header, number, name, blank_border) = workbook_formats();

    let mut workbook = Workbook::new();

    // Data rows live on row 5.. (1-based) with height 22 on both sheets.
    let data_heights: Vec<(u32, f64)> = (5..)
        .take(names.len().max(qtys.len()))
        .map(|row| (row as u32, 22.0))
        .collect();

    // -- Sheet 1: by warehouses (landscape) --------------------------------
    let sheet1 = workbook.add_worksheet();
    sheet1.set_name(org.sheet1_name)?;

    let mut headers: Vec<String> = vec![
        "№".to_string(),
        "Номенклатура".to_string(),
        "Остаток 1С".to_string(),
    ];
    headers.extend(org.warehouses.iter().map(|wh| wh.to_string()));
    let last_col = headers.len() as u16;

    let title1 = org
        .title_sheet1
        .replace("{month}", month)
        .replace("{year}", year);
    sheet1.merge_range(1, 0, 1, last_col - 1, &title1, &title)?;
    sheet1.set_row_height(1, 26.0)?;

    let subtitle_text = format!("Материально ответственные лица: {}", org.responsible);
    sheet1.merge_range(2, 0, 2, last_col - 1, &subtitle_text, &subtitle)?;
    sheet1.set_row_height(2, 18.0)?;

    sheet1.set_row_height(3, 32.0)?;
    for (col, head) in headers.iter().enumerate() {
        let text = if head == "Остаток 1С" {
            "Остаток\n1С".to_string()
        } else if col >= 3 && head.contains(' ') {
            head.replace(' ', "\n")
        } else {
            head.clone()
        };
        sheet1.write_string_with_format(3, col as u16, text, &header)?;
    }

    write_data_rows(sheet1, names, qtys, &number, &name, &blank_border, last_col)?;

    for (col, width) in org.col_widths.iter().enumerate() {
        sheet1.set_column_width(col as u16, *width)?;
    }

    apply_page_setup(
        sheet1,
        true,
        (0.25, 0.25, 0.35, 0.35, 0.15, 0.2),
        &format!(
            "{} (сч. 10.01 за {month} {year} г.)",
            org.footer_org
        ),
    )?;

    let metrics1 = SheetMetrics {
        widths: org
            .col_widths
            .iter()
            .enumerate()
            .map(|(col, width)| (col as u16 + 1, *width))
            .collect(),
        heights: [[(2, 26.0), (3, 18.0), (4, 32.0)].as_slice(), &data_heights]
            .concat(),
    };

    // -- Sheet 2: general form (portrait) -----------------------------------
    let sheet2 = workbook.add_worksheet();
    sheet2.set_name(org.sheet2_name)?;

    let title2 = org
        .title_sheet2
        .replace("{month}", month)
        .replace("{year}", year);
    sheet2.merge_range(1, 0, 1, 3, &title2, &title)?;
    sheet2.set_row_height(1, 26.0)?;

    sheet2.set_row_height(3, 28.0)?;
    let headers2 = [
        "№".to_string(),
        "Номенклатура".to_string(),
        "Остаток 1С".to_string(),
        "Фактический остаток".to_string(),
    ];
    for (col, head) in headers2.iter().enumerate() {
        sheet2.write_string_with_format(3, col as u16, head.clone(), &header)?;
    }

    write_data_rows(sheet2, names, qtys, &number, &name, &blank_border, 4)?;

    sheet2.set_column_width(0, 4.5)?;
    sheet2.set_column_width(1, 52.0)?;
    sheet2.set_column_width(2, 12.0)?;
    sheet2.set_column_width(3, 20.0)?;

    apply_page_setup(
        sheet2,
        false,
        (0.3, 0.3, 0.4, 0.4, 0.15, 0.2),
        &format!(
            "{} (сч. 10.01 за {month} {year} г.)",
            org.footer_org
        ),
    )?;

    let metrics2 = SheetMetrics {
        widths: vec![(1, 4.5), (2, 52.0), (3, 12.0), (4, 20.0)],
        heights: [[(2, 26.0), (4, 28.0)].as_slice(), &data_heights].concat(),
    };

    Ok((workbook, vec![metrics1, metrics2]))
}

/// Port of `save_new_workbook`: exclusive-create placeholder (numbered
/// copies on collision), save into a temp file in the same folder, atomic
/// rename over the placeholder, cleanup on failure.
fn save_new_workbook(
    workbook: Workbook,
    metrics: &[SheetMetrics],
    folder: &Path,
    filename: &str,
) -> Result<(PathBuf, String), ExcelError> {
    let (stem, ext) = match filename.rfind('.') {
        Some(position) => (&filename[..position], &filename[position..]),
        None => (filename, ""),
    };

    let mut count: u32 = 1;
    let (path, name) = loop {
        let candidate_name = if count == 1 {
            filename.to_string()
        } else {
            format!("{stem} ({count}){ext}")
        };
        let candidate = folder.join(&candidate_name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(handle) => drop(handle),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                count += 1;
                continue;
            }
            Err(error) => return Err(ExcelError::Io(error.to_string())),
        }
        break (candidate, candidate_name);
    };

    let mut temp: Option<PathBuf> = None;
    for attempt in 0..100u32 {
        let candidate = folder.join(format!(".tmz-{}-{}.tmp.xlsx", std::process::id(), attempt));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(_) => {
                temp = Some(candidate);
                break;
            }
            Err(_) => continue,
        }
    }
    let temp = temp.ok_or_else(|| ExcelError::Io("не удалось создать временный файл".into()))?;

    let mut workbook = workbook;
    if let Err(error) = workbook.save(&temp) {
        let _ = std::fs::remove_file(&temp);
        if let Ok(meta) = std::fs::metadata(&path) {
            if meta.len() == 0 {
                let _ = std::fs::remove_file(&path);
            }
        }
        return Err(ExcelError::Xlsx(error.to_string()));
    }
    // Restore the exact legacy width/height/page numbers (see SheetMetrics).
    if let Err(error) = patch_sheet_metrics(&temp, metrics) {
        let _ = std::fs::remove_file(&temp);
        if let Ok(meta) = std::fs::metadata(&path) {
            if meta.len() == 0 {
                let _ = std::fs::remove_file(&path);
            }
        }
        return Err(error);
    }
    match std::fs::rename(&temp, &path) {
        Ok(()) => Ok((path, name)),
        Err(error) => {
            let _ = std::fs::remove_file(&temp);
            if let Ok(meta) = std::fs::metadata(&path) {
                if meta.len() == 0 {
                    let _ = std::fs::remove_file(&path);
                }
            }
            Err(ExcelError::Io(error.to_string()))
        }
    }
}

/// Exact per-sheet layout values that must survive into the saved XML.
///
/// rust_xlsxwriter quantizes widths/heights through the Excel pixel grid
/// (`4.5` chars -> 37 px -> stored `5.28515625`) and omits `scale`/`
/// fitToWidth` attributes equal to the spec defaults, while the legacy
/// openpyxl engine writes the raw numbers. Excel renders both encodings
/// differently (32 px vs 37 px), so after `workbook.save()` the sheet XML
/// is patched back to the exact legacy values. This is the parity fix for
/// the frozen Phase 0 golden signature.
#[derive(Debug, Default)]
struct SheetMetrics {
    /// 1-based column index -> exact stored width.
    widths: Vec<(u16, f64)>,
    /// 1-based row index -> exact stored height.
    heights: Vec<(u32, f64)>,
}

impl SheetMetrics {
    fn width_of(&self, column: u16) -> Option<f64> {
        self.widths
            .iter()
            .find(|(col, _)| *col == column)
            .map(|(_, width)| *width)
    }

    fn height_of(&self, row: u32) -> Option<f64> {
        self.heights
            .iter()
            .find(|(line, _)| *line == row)
            .map(|(_, height)| *height)
    }
}

fn xml_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{name}=\"");
    let start = tag.find(&needle)? + needle.len();
    let end = tag[start..].find('"')? + start;
    Some(&tag[start..end])
}

fn replace_xml_attr(tag: &str, name: &str, value: &str) -> String {
    let needle = format!("{name}=\"");
    match tag.find(&needle) {
        Some(position) => {
            let start = position + needle.len();
            match tag[start..].find('"') {
                Some(len) => format!("{}{}{}", &tag[..start], value, &tag[start + len..]),
                None => tag.to_string(),
            }
        }
        None => tag.to_string(),
    }
}

/// `4.5` -> `"4.5"`, `44.0` -> `"44"` — the exact legacy attribute strings.
fn xml_number(value: f64) -> String {
    if value == value.trunc() && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

fn patch_sheet_xml(xml: &str, metrics: &SheetMetrics) -> String {
    // <col min="N" max="M" width="X" .../> -> one element per column with
    // the exact legacy width. xlsxwriter merges equal-width columns into
    // ranged elements; openpyxl (the legacy engine) never merges, so the
    // signature oracle sees per-column dimensions only.
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(position) = rest.find("<col ") {
        let tag_end = match rest[position..].find("/>") {
            Some(len) => position + len + 2,
            None => break,
        };
        let tag = &rest[position..tag_end];
        let group = [
            xml_attr(tag, "min").and_then(|value| value.parse::<u16>().ok()),
            xml_attr(tag, "max").and_then(|value| value.parse::<u16>().ok()),
        ];
        let original_width = xml_attr(tag, "width").unwrap_or("8.43").to_string();
        let custom = if tag.contains("customWidth=\"1\"") {
            " customWidth=\"1\""
        } else {
            ""
        };
        out.push_str(&rest[..position]);
        match group {
            [Some(min), Some(max)] if min <= max && (max - min) < 1024 => {
                for column in min..=max {
                    let width = match metrics.width_of(column) {
                        Some(value) => xml_number(value),
                        None => original_width.clone(),
                    };
                    out.push_str(&format!(
                        "<col min=\"{column}\" max=\"{column}\" width=\"{width}\"{custom}/>"
                    ));
                }
            }
            _ => out.push_str(tag),
        }
        rest = &rest[tag_end..];
    }
    let mut xml = out + rest;

    // <row r="N" ... ht="X" ...> -> exact heights.
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml.as_str();
    while let Some(position) = rest.find("<row ") {
        let tag_end = match rest[position..].find('>') {
            Some(len) => position + len + 1,
            None => break,
        };
        let tag = &rest[position..tag_end];
        let row = xml_attr(tag, "r")
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(0);
        out.push_str(&rest[..position]);
        match (tag.contains("ht=\""), metrics.height_of(row)) {
            (true, Some(height)) => {
                out.push_str(&replace_xml_attr(tag, "ht", &xml_number(height)))
            }
            _ => out.push_str(tag),
        }
        rest = &rest[tag_end..];
    }
    xml = out + rest;

    // pageSetup omits spec defaults; the legacy file states them
    // explicitly and the signature oracle reads them.
    if let Some(position) = xml.find("<pageSetup") {
        if !xml[position..position + 40].contains("scale=\"") {
            xml.insert_str(position + "<pageSetup".len(), " scale=\"100\" fitToWidth=\"1\"");
        }
    }
    xml
}

/// Rewrite the saved workbook's sheet XML with the exact legacy metrics.
fn patch_sheet_metrics(path: &Path, metrics: &[SheetMetrics]) -> Result<(), ExcelError> {
    use zip::write::SimpleFileOptions;
    use zip::{ZipArchive, ZipWriter};

    let io = |error: String| ExcelError::Io(error);

    let file = std::fs::File::open(path).map_err(|error| io(error.to_string()))?;
    let mut archive = ZipArchive::new(file).map_err(|error| io(error.to_string()))?;

    let mut entries: Vec<(String, zip::CompressionMethod, Vec<u8>)> = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| io(error.to_string()))?;
        let name = entry
            .name()
            .map_err(|error| io(error.to_string()))?
            .into_owned();
        let method = entry.compression();
        let mut data = Vec::new();
        entry
            .read_to_end(&mut data)
            .map_err(|error| io(error.to_string()))?;
        entries.push((name, method, data));
    }
    drop(archive);

    for (name, _, data) in entries.iter_mut() {
        let sheet = name
            .strip_prefix("xl/worksheets/sheet")
            .and_then(|rest| rest.strip_suffix(".xml"))
            .and_then(|number| number.parse::<usize>().ok());
        if let Some(number) = sheet {
            if let Some(sheet_metrics) = metrics.get(number - 1) {
                let xml = String::from_utf8_lossy(data).into_owned();
                *data = patch_sheet_xml(&xml, sheet_metrics).into_bytes();
            }
        }
    }

    let temp = path.parent().unwrap_or(Path::new(".")).join(format!(
        ".tmz-{}-patch.tmp.xlsx",
        std::process::id()
    ));
    let out = std::fs::File::create(&temp).map_err(|error| io(error.to_string()))?;
    let mut writer = ZipWriter::new(out);
    for (name, method, data) in &entries {
        let options = SimpleFileOptions::default().compression_method(*method);
        writer
            .start_file(name.as_str(), options)
            .map_err(|error| io(error.to_string()))?;
        writer
            .write_all(data)
            .map_err(|error| io(error.to_string()))?;
    }
    writer.finish().map_err(|error| io(error.to_string()))?;
    std::fs::rename(&temp, path).map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        io(error.to_string())
    })?;
    Ok(())
}

/// Port of `generate_excel_file` (openpyxl engine replaced by
/// rust_xlsxwriter; every layout attribute is mirrored).
pub fn generate_excel_file(
    org_key: &str,
    month: &str,
    year: &str,
    names: &[String],
    qtys: &[Qty],
    custom_output_dir: Option<&Path>,
) -> Result<GenerateResult, ExcelError> {
    let org = config::organization(org_key)
        .ok_or_else(|| ExcelError::UnknownOrg(org_key.to_string()))?;

    let errors = validation_errors(names, qtys);
    if !errors.is_empty() {
        return Err(ExcelError::Validation(
            errors.iter().take(10).cloned().collect::<Vec<_>>().join("\n"),
        ));
    }

    if !py_isdigit(year) || !(1900..=2200).contains(&year.parse::<i64>().unwrap_or(0)) {
        return Err(ExcelError::BadYear);
    }
    if !config::MONTHS.contains(&month) {
        return Err(ExcelError::BadMonth);
    }

    let names: Vec<String> = names.iter().map(|value| value.trim().to_string()).collect();
    let qty_values: Vec<f64> = qtys
        .iter()
        .map(qty_to_f64)
        .collect::<Result<Vec<_>, _>>()?;

    let target_dir: PathBuf = match custom_output_dir {
        Some(dir) => dir.to_path_buf(),
        None => PathBuf::from(&org.dir_path),
    };
    std::fs::create_dir_all(&target_dir).map_err(|error| ExcelError::Io(error.to_string()))?;

    let (workbook, metrics) =
        build_workbook(&org, month, year, &names, &qty_values)
            .map_err(|error| ExcelError::Xlsx(error.to_string()))?;

    let filename = format!("{} {} {}.xlsx", org.file_prefix, month, year);
    let (path, filename) = save_new_workbook(workbook, &metrics, &target_dir, &filename)?;
    let file_size = std::fs::metadata(&path)
        .map(|meta| meta.len())
        .map_err(|error| ExcelError::Io(error.to_string()))?;

    Ok(GenerateResult {
        success: true,
        filename,
        filepath: path.to_string_lossy().into_owned(),
        target_dir: target_dir.to_string_lossy().into_owned(),
        rows_count: names.len().max(qty_values.len()),
        file_size,
        org_name: org.name.to_string(),
        sheet1_name: org.sheet1_name.to_string(),
        sheet2_name: org.sheet2_name.to_string(),
    })
}

/// Legacy `total_qty` for the generation_history row (app.py): sum of raw
/// request quantities that look like clean decimal strings. Note the exact
/// quirk — no \xa0/space stripping here, and only the FIRST dot is removed
/// before the digit check.
pub fn legacy_total_qty(raw_qtys: &[serde_json::Value]) -> f64 {
    let mut sum = 0.0;
    for qty in raw_qtys {
        if !crate::py_str::py_truthy(qty) {
            continue;
        }
        let candidate = py_display(qty).replace(',', ".");
        let mut digits = String::with_capacity(candidate.len());
        let mut removed_dot = false;
        for ch in candidate.chars() {
            if ch == '.' && !removed_dot {
                removed_dot = true;
            } else {
                digits.push(ch);
            }
        }
        if !digits.is_empty() && digits.chars().all(|ch| ch.is_ascii_digit()) {
            if let Ok(value) = candidate.parse::<f64>() {
                sum += value;
            }
        }
    }
    sum
}

// Keep the writer trait import used by the placeholder handle drop path.

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn request(names: &[&str], qtys: &[&str]) -> (Vec<String>, Vec<Qty>) {
        (
            names.iter().map(|value| value.to_string()).collect(),
            qtys.iter().map(|value| Qty::Text(value.to_string())).collect(),
        )
    }

    #[test]
    fn unknown_org_message_matches_python() {
        let (names, qtys) = request(&["А"], &["1"]);
        let error = generate_excel_file("bad", "Август", "2026", &names, &qtys, None)
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Unknown organization key: bad"
        );
    }

    #[test]
    fn bad_year_and_month_messages_match_python() {
        let (names, qtys) = request(&["А"], &["1"]);
        let error = generate_excel_file("gorod", "Август", "20x6", &names, &qtys, None)
            .unwrap_err();
        assert_eq!(error.to_string(), "Некорректный год отчета.");
        let error = generate_excel_file("gorod", "Августовский", "2026", &names, &qtys, None)
            .unwrap_err();
        assert_eq!(error.to_string(), "Некорректный месяц отчета.");
        let error = generate_excel_file("gorod", "Август", "1899", &names, &qtys, None)
            .unwrap_err();
        assert_eq!(error.to_string(), "Некорректный год отчета.");
    }

    #[test]
    fn validation_error_joins_first_ten() {
        let mut names: Vec<String> = Vec::new();
        let mut qtys: Vec<Qty> = Vec::new();
        for _ in 0..15 {
            names.push(String::new());
            qtys.push(Qty::Text("брак".to_string()));
        }
        let error = generate_excel_file("gorod", "Август", "2026", &names, &qtys, None)
            .unwrap_err();
        let text = error.to_string();
        assert_eq!(text.lines().count(), 10);
        assert!(text.starts_with("Строка 1: не указана номенклатура."));
    }

    #[test]
    fn save_new_workbook_numbers_collisions() {
        let dir = std::env::temp_dir().join(format!("chrysaor-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let filename = "Ведомость тест.xlsx";
        let existing = dir.join(filename);
        let mut handle =
            std::fs::File::create(&existing).expect("placeholder create");
        handle.write_all(b"x").expect("placeholder write");
        drop(handle);

        let (names, _qtys) = request(&["А"], &["1"]);
        let org = config::organization("gorod").expect("org");
        let (workbook, metrics) =
            build_workbook(&org, "Август", "2026", &names, &[1.0]).expect("workbook");
        let (path, name) =
            save_new_workbook(workbook, &metrics, &dir, filename).expect("save");
        assert_eq!(name, "Ведомость тест (2).xlsx");
        assert!(path.is_file());
        assert!(existing.is_file());

        let org = config::organization("gorod").expect("org");
        let (workbook, metrics) =
            build_workbook(&org, "Август", "2026", &names, &[1.0]).expect("workbook");
        let (path, name) =
            save_new_workbook(workbook, &metrics, &dir, filename).expect("save");
        assert_eq!(name, "Ведомость тест (3).xlsx");
        assert!(path.is_file());

        let _ = std::fs::remove_file(&existing);
        let _ = dir.join("Ведомость тест (2).xlsx").metadata().map(|_| ());
        let _ = std::fs::remove_file(dir.join("Ведомость тест (2).xlsx"));
        let _ = std::fs::remove_file(dir.join("Ведомость тест (3).xlsx"));
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn legacy_total_qty_matches_python_expression() {
        use serde_json::json;
        let raw = vec![
            json!("10"),
            json!("8,50"),
            json!("брак"),
            json!(""),
            json!("1 200"),
            json!(7),
            json!(0),
            json!("0"),
        ];
        // "10"→10, "8,50"→8.5, "брак" skip, "" falsy skip, "1 200" has a
        // space → not digits after the dot check? Python: "1 200" has no
        // comma; isdigit("1 200") is False → skip. 7 → "7" → 7.0. 0 falsy.
        // "0" truthy string → 0.0.
        assert_eq!(legacy_total_qty(&raw), 25.5);
    }

    #[test]
    fn generate_writes_real_file() {
        let dir = std::env::temp_dir().join(format!("chrysaor-gen-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let (names, qtys) = request(
            &["Болт анкерный 10х120", "Гвоздь строительный 3х90"],
            &["10", "20,5"],
        );
        let result = generate_excel_file(
            "gorod",
            "Ноябрь",
            "2026",
            &names,
            &qtys,
            Some(&dir),
        )
        .expect("generate");
        assert_eq!(
            result.filename,
            "Списание Демо Участок 1 Ноябрь 2026.xlsx"
        );
        assert_eq!(result.rows_count, 2);
        assert!(result.file_size > 4000);
        let path = PathBuf::from(&result.filepath);
        assert!(path.is_file());
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn patch_restores_exact_legacy_metrics() {
        let dir = std::env::temp_dir().join(format!("chrysaor-patch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let (names, qtys) = request(&["Болт"], &["10"]);
        let result = generate_excel_file("gorod", "Ноябрь", "2026", &names, &qtys, Some(&dir))
            .expect("generate");

        let read_sheet = |name: &str| -> String {
            let file = std::fs::File::open(&result.filepath).expect("open");
            let mut archive = zip::ZipArchive::new(file).expect("zip");
            String::from_utf8(archive.by_name(name).expect("entry").bytes().map(|b| b.unwrap()).collect()).expect("utf8")
        };
        let sheet1 = read_sheet("xl/worksheets/sheet1.xml");
        assert!(sheet1.contains("<col min=\"1\" max=\"1\" width=\"4.5\" customWidth=\"1\"/>"), "col 1 width");
        assert!(sheet1.contains("width=\"44\""), "col 2 width");
        assert!(sheet1.contains("width=\"10.5\""), "warehouse width");
        assert!(sheet1.contains("ht=\"26\""), "row 2 height");
        assert!(sheet1.contains("ht=\"18\""), "row 3 height");
        assert!(sheet1.contains("ht=\"32\""), "row 4 height");
        assert!(sheet1.contains("ht=\"22\""), "data row height");
        assert!(sheet1.contains("scale=\"100\" fitToWidth=\"1\""), "page setup");

        let sheet2 = read_sheet("xl/worksheets/sheet2.xml");
        assert!(sheet2.contains("width=\"4.5\""), "sheet2 col A");
        assert!(sheet2.contains("width=\"52\""), "sheet2 col B");
        assert!(sheet2.contains("width=\"12\""), "sheet2 col C");
        assert!(sheet2.contains("width=\"20\""), "sheet2 col D");
        assert!(sheet2.contains("ht=\"28\""), "sheet2 header height");
        assert!(sheet2.contains("scale=\"100\" fitToWidth=\"1\""), "sheet2 page setup");

        let _ = std::fs::remove_file(&result.filepath);
        let _ = std::fs::remove_dir(&dir);
    }
}

//! Batched read layer over the 1C UI Automation tree (Phase 5 engine core).
//!
//! The speed recipe proven by the phase-5 lab (2026-11-24):
//! the 1C provider answers a native `FindAll(Descendants, <conditions>)`
//! call in ~12 ms regardless of how many fields the condition selects, so
//! the engine reads a whole form with a handful of calls instead of one
//! tree walk per field (230-990 ms) — reliability doctrine unchanged:
//! reads may retry, writes never.
//!
//! [`FormSnapshot`] captures the creation form in three calls:
//! 1. one OR-batched `FindAll` over the known header field names;
//! 2. one `FindAll` for every `Custom` control (the item-table cells);
//! 3. ValuePattern reads over the discovered header controls only.

use serde_json::{json, Value};
use uiautomation::core::UICondition;
use uiautomation::patterns::UIValuePattern;
use uiautomation::types::{ControlType, TreeScope, UIProperty};
use uiautomation::{UIAutomation, UIElement};

/// Header fields of the «Расход материалов (создание)» form, in the order
/// the legacy engine fills and verifies them.
pub const HEADER_FIELDS: &[&str] = &[
    "Номер:",
    "от:",
    "Вид операции:",
    "Цель расхода:",
    "Склад:",
    "Счет затрат:",
    "Комментарий:",
    "Ответственный:",
];

pub struct FormSnapshot {
    pub header: Vec<(String, String)>,
    /// Rows of item-table cells, geometry-sorted: each row is a Vec of
    /// cells sharing a horizontal band, left-to-right.
    pub rows: Vec<Vec<Cell>>,
    pub elapsed_ms: f64,
    pub header_call_ms: f64,
    pub cells_call_ms: f64,
    pub values_ms: f64,
}

/// One geometry-located Custom cell of the item table.
#[derive(Clone, Debug)]
pub struct Cell {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub name: String,
    /// Source element RuntimeId — the legacy `_editable` focus probe
    /// compares it against the focused element before sending F2.
    pub runtime_id: Vec<i32>,
}

impl Cell {
    pub fn center(&self) -> (i32, i32) {
        (
            self.left + (self.right - self.left) / 2,
            self.top + (self.bottom - self.top) / 2,
        )
    }

    #[allow(dead_code)]
    pub fn contains_point(&self, x: i32, y: i32) -> bool {
        self.left <= x && x < self.right && self.top <= y && y < self.bottom
    }
}

/// Native Name== condition for one field.
fn name_condition(automation: &UIAutomation, name: &str) -> Result<UICondition, String> {
    automation
        .create_property_condition(UIProperty::Name, name.into(), None)
        .map_err(|error| error.to_string())
}

/// One OR-batched FindAll that returns the elements for every field name.
pub fn find_named(
    automation: &UIAutomation,
    root: &UIElement,
    names: &[&str],
) -> Result<Vec<UIElement>, String> {
    let mut combined: Option<UICondition> = None;
    for name in names {
        let single = name_condition(automation, name)?;
        combined = Some(match combined {
            Some(existing) => automation
                .create_or_condition(existing, single)
                .map_err(|error| error.to_string())?,
            None => single,
        });
    }
    let combined = combined.ok_or("no names")?;
    root.find_all(TreeScope::Descendants, &combined)
        .map_err(|error| error.to_string())
}

pub fn control_type_condition(
    automation: &UIAutomation,
    kind: ControlType,
) -> Result<UICondition, String> {
    automation
        .create_property_condition(UIProperty::ControlType, (kind as i32).into(), None)
        .map_err(|error| error.to_string())
}

/// Capture the form state: header fields with values + table cell rows.
pub fn capture_form(root: &UIElement) -> Result<FormSnapshot, String> {
    let automation = UIAutomation::new().map_err(|error| error.to_string())?;
    let total = std::time::Instant::now();

    // 1. All header controls in one call.
    let stamp = std::time::Instant::now();
    let header_elements = find_named(&automation, root, HEADER_FIELDS)?;
    let header_call_ms = stamp.elapsed().as_secs_f64() * 1000.0;

    // 2. Every Custom cell of the item table in one call.
    let stamp = std::time::Instant::now();
    let custom = control_type_condition(&automation, ControlType::Custom)?;
    let cells = root
        .find_all(TreeScope::Descendants, &custom)
        .map_err(|error| error.to_string())?;
    let cells_call_ms = stamp.elapsed().as_secs_f64() * 1000.0;

    // 3. Values for the discovered header controls (Edit/ComboBox only —
    // Text labels share the field name and carry no ValuePattern).
    let stamp = std::time::Instant::now();
    let mut header: Vec<(String, String)> = Vec::new();
    for element in &header_elements {
        let name = element.get_name().unwrap_or_default();
        let is_edit = matches!(
            element.get_control_type(),
            Ok(ControlType::Edit) | Ok(ControlType::ComboBox)
        );
        if !is_edit {
            continue;
        }
        if let Ok(pattern) = element.get_pattern::<UIValuePattern>() {
            let value = pattern
                .get_value()
                .map(|value| value.to_string())
                .unwrap_or_default();
            header.push((name, value));
        }
    }
    let values_ms = stamp.elapsed().as_secs_f64() * 1000.0;

    // 4. Geometry-sort the Custom cells into rows: group by vertical band
    // (top within a tolerance), sort left-to-right.
    let rows = find_cell_rows(&cells)?;

    Ok(FormSnapshot {
        header,
        rows,
        elapsed_ms: total.elapsed().as_secs_f64() * 1000.0,
        header_call_ms,
        cells_call_ms,
        values_ms,
    })
}

/// Group (rect, name) cells into visual rows: bands overlap vertically,
/// each band with < 3 cells is dropped (toolbar decorations).
pub fn find_cell_rows(cells: &[UIElement]) -> Result<Vec<Vec<Cell>>, String> {    let mut bands: Vec<(i32, i32, Vec<Cell>)> = Vec::new(); // (top, bottom, cells)
    for cell in cells {
        let name = cell.get_name().unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let Ok(rect) = cell.get_bounding_rectangle() else { continue };
        let (top, bottom, left, right) =
            (rect.get_top(), rect.get_bottom(), rect.get_left(), rect.get_right());
        let runtime_id = cell.get_runtime_id().unwrap_or_default();
        let cell = Cell { left, top, right, bottom, name, runtime_id };
        match bands
            .iter_mut()
            .find(|(band_top, band_bottom, _)| top < *band_bottom && bottom > *band_top)
        {
            Some((_, _, group)) => group.push(cell),
            None => bands.push((top, bottom, vec![cell])),
        }
    }
    bands.sort_by_key(|(top, _, _)| *top);
    let mut rows: Vec<Vec<Cell>> = Vec::new();
    for (_, _, mut group) in bands {
        if group.len() < 3 {
            // Not a table row: stray Custom decorations (toolbar icons etc).
            continue;
        }
        group.sort_by_key(|cell| cell.left);
        rows.push(group);
    }
    Ok(rows)
}

/// Item-table rows only (no header pass): one Custom find + geometry
/// grouping. This is the editor-probe read layer.
pub fn item_rows(root: &UIElement) -> Result<Vec<Vec<Cell>>, String> {
    let automation = UIAutomation::new().map_err(|error| error.to_string())?;
    let custom = control_type_condition(&automation, ControlType::Custom)?;
    let cells = root
        .find_all(TreeScope::Descendants, &custom)
        .map_err(|error| error.to_string())?;
    find_cell_rows(&cells)
}

impl FormSnapshot {
    pub fn to_json(&self) -> Value {
        json!({
            "elapsed_ms": (self.elapsed_ms * 100.0).round() / 100.0,
            "calls": {
                "header_find_ms": (self.header_call_ms * 100.0).round() / 100.0,
                "cells_find_ms": (self.cells_call_ms * 100.0).round() / 100.0,
                "header_values_ms": (self.values_ms * 100.0).round() / 100.0,
            },
            "header": self
                .header
                .iter()
                .map(|(name, value)| json!({"field": name, "value": value}))
                .collect::<Vec<_>>(),
            "rows": self
                .rows
                .iter()
                .map(|row| {
                    json!(row
                        .iter()
                        .map(|cell| cell.name.as_str())
                        .collect::<Vec<_>>())
                })
                .collect::<Vec<_>>(),
        })
    }
}

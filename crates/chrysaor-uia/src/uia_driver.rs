//! Real UI Automation implementation of the engine [`Screen`].
//!
//! Read paths use native property conditions (never DFS walks); inputs go
//! through the proven Phase 5 primitives and are single-shot. Live probes
//! showed that item cells expose their column label in the accessible name
//! ("1,000 Количество", "шт Единица", "10.01 Счет учета"), and that column
//! order differs between forms — cells are therefore addressed by label,
//! never by position.

use std::collections::BTreeSet;
use std::thread;
use std::time::{Duration, Instant};

use regex::Regex;
use uiautomation::core::{UICondition, UICacheRequest, UITreeWalker};
use uiautomation::patterns::{
    UIExpandCollapsePattern, UIGridPattern, UIInvokePattern, UIScrollPattern, UITablePattern,
    UIValuePattern,
};
use uiautomation::types::{ControlType, Handle, Point, TreeScope, UIProperty};
use uiautomation::{UIAutomation, UIElement};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId,
};

use crate::engine::{EngineError, NavStep, Screen};
use crate::input;
use crate::model::{
    Candidate, CellKey, EditTarget, EditorKind, EditorState, FormState, HeaderField, HeaderValues,
    RowState,
};
use crate::policy::{creation_form_title, normalized_label, normalized_text, reference_choice_matches};
use crate::verify::cell_from_name;
use crate::window::{self, Target};

struct ActiveEditor {
    target: EditTarget,
    element: UIElement,
    rect: [i32; 4],
}

fn costs_dialog_title(title: &str) -> bool {
    let normalized = normalized_label(title).trim_end_matches('*').trim().to_string();
    matches!(
        normalized.as_str(),
        "счет затрат" | "счёт затрат" | "счета затрат" | "счета и субконто"
    )
}

pub struct UiaScreen {
    automation: UIAutomation,
    root: UIElement,
    target: Target,
    walker: UITreeWalker,
    /// Property cache (Name/BoundingRectangle/IsOffscreen/IsEnabled) shared by
    /// every find_types call. FindAllBuildCache fetches the properties during
    /// the tree walk, so hot row scans do one COM call per element instead of
    /// three (find + rect + name). This dominated the multi-row fill time.
    cache: UICacheRequest,
    active: Option<ActiveEditor>,
    /// Same-process windows that are legitimate for the current step
    /// (costs dialog, modal reference picker). Set only after the engine
    /// opened them and verified their structure; input is still addressed
    /// to concrete elements with hit tests.
    allowed_windows: BTreeSet<isize>,
    /// Query already entered into a modal reference picker.
    selection_query: Option<(isize, String)>,
    /// The query typed into the active editor. After F4 the combo value may
    /// read empty while the picker still needs the search text.
    typed_query: Option<String>,
    /// Cached form scope (creation-title pane + parent). The form doesn't
    /// move during a fill; re-finding it on every observe cost 50-100 COM
    /// calls per poll and dominated the multi-row fill time.
    form_scope_cache: std::cell::RefCell<Option<(Vec<i32>, UIElement)>>,
    /// Supervised runs: re-activate the 1C window when the console steals
    /// focus. Activation is not a data input, so retrying it is safe.
    auto_activate: bool,
}

impl UiaScreen {
    pub fn bind(target: Target) -> Result<Self, EngineError> {
        let automation =
            UIAutomation::new().map_err(|error| EngineError::Transient(error.to_string()))?;
        let root = automation
            .element_from_handle(Handle::from(HWND(target.hwnd as _)))
            .map_err(|error| {
                EngineError::NeedsHelp(format!("Окно 1С недоступно: {error}"))
            })?;
        let walker = automation
            .get_control_view_walker()
            .map_err(|error| Self::transient("tree walker", error))?;
        let cache = automation
            .create_cache_request()
            .map_err(|error| Self::transient("cache request", error))?;
        for property in [
            UIProperty::Name,
            UIProperty::BoundingRectangle,
            UIProperty::IsOffscreen,
            UIProperty::IsEnabled,
        ] {
            cache
                .add_property(property)
                .map_err(|error| Self::transient("cache property", error))?;
        }
        Ok(Self {
            automation,
            root,
            target,
            walker,
            cache,
            active: None,
            allowed_windows: BTreeSet::new(),
            selection_query: None,
            typed_query: None,
            form_scope_cache: std::cell::RefCell::new(None),
            auto_activate: false,
        })
    }

    /// Supervised runs (`--activate`): if a console/popup steals the
    /// foreground, bring 1C back instead of aborting. Activation is not a
    /// data input and is safe to retry.
    pub fn set_auto_activate(&mut self, enabled: bool) {
        self.auto_activate = enabled;
    }

    fn transient(context: &str, error: impl std::fmt::Display) -> EngineError {
        EngineError::Transient(format!("{context}: {error}"))
    }

    fn type_condition(&self, types: &[ControlType]) -> Result<UICondition, EngineError> {
        let mut combined: Option<UICondition> = None;
        for kind in types {
            let single = self
                .automation
                .create_property_condition(
                    UIProperty::ControlType,
                    (*kind as i32).into(),
                    None,
                )
                .map_err(|error| Self::transient("condition(type)", error))?;
            combined = Some(match combined {
                Some(existing) => self
                    .automation
                    .create_or_condition(existing, single)
                    .map_err(|error| Self::transient("condition(or)", error))?,
                None => single,
            });
        }
        combined.ok_or_else(|| EngineError::Transient("empty type condition".into()))
    }

    fn name_condition(&self, names: &[&str]) -> Result<UICondition, EngineError> {
        let mut combined: Option<UICondition> = None;
        for name in names {
            let single = self
                .automation
                .create_property_condition(UIProperty::Name, (*name).into(), None)
                .map_err(|error| Self::transient("condition(name)", error))?;
            combined = Some(match combined {
                Some(existing) => self
                    .automation
                    .create_or_condition(existing, single)
                    .map_err(|error| Self::transient("condition(or)", error))?,
                None => single,
            });
        }
        combined.ok_or_else(|| EngineError::Transient("empty name condition".into()))
    }

    fn find_types(
        &self,
        scope: &UIElement,
        types: &[ControlType],
    ) -> Result<Vec<UIElement>, EngineError> {
        let condition = self.type_condition(types)?;
        scope
            .find_all_build_cache(TreeScope::Descendants, &condition, &self.cache)
            .map_err(|error| Self::transient("find_all(types)", error))
    }

    fn find_named_types(
        &self,
        scope: &UIElement,
        types: &[ControlType],
        names: &[&str],
    ) -> Result<Vec<UIElement>, EngineError> {
        let types = self.type_condition(types)?;
        let names = self.name_condition(names)?;
        let condition = self
            .automation
            .create_and_condition(types, names)
            .map_err(|error| Self::transient("condition(and)", error))?;
        scope
            .find_all_build_cache(TreeScope::Descendants, &condition, &self.cache)
            .map_err(|error| Self::transient("find_all(named)", error))
    }

    fn rect(element: &UIElement) -> Result<[i32; 4], EngineError> {
        let rect = element
            .get_bounding_rectangle()
            .map_err(|error| Self::transient("rect", error))?;
        Ok([rect.get_left(), rect.get_top(), rect.get_right(), rect.get_bottom()])
    }

    fn usable(element: &UIElement) -> bool {
        let Ok(rect) = element.get_bounding_rectangle() else {
            return false;
        };
        element.is_enabled().unwrap_or(false)
            && !element.is_offscreen().unwrap_or(true)
            && rect.get_right() > rect.get_left()
            && rect.get_bottom() > rect.get_top()
    }

    /// Same as [`usable`] for elements returned by `find_types`, whose
    /// properties are already cached; avoids a second COM round-trip.
    fn usable_cached(element: &UIElement) -> bool {
        let Ok(rect) = element.get_cached_bounding_rectangle() else {
            return false;
        };
        element.is_cached_enabled().unwrap_or(false)
            && !element.is_cached_offscreen().unwrap_or(true)
            && rect.get_right() > rect.get_left()
            && rect.get_bottom() > rect.get_top()
    }

    fn unique(
        &self,
        elements: Vec<UIElement>,
        label: &str,
    ) -> Result<UIElement, EngineError> {
        if elements.len() == 1 {
            Ok(elements.into_iter().next().expect("one element"))
        } else {
            Err(EngineError::NeedsHelp(format!(
                "Неоднозначный или отсутствующий элемент: {label} ({})",
                elements.len()
            )))
        }
    }

    fn value_of(element: &UIElement) -> Option<String> {
        element
            .get_pattern::<UIValuePattern>()
            .ok()
            .and_then(|pattern| pattern.get_value().ok())
    }

    fn runtime_id(element: &UIElement) -> Vec<i32> {
        element.get_runtime_id().unwrap_or_default()
    }

    fn focused_id(&self) -> Option<Vec<i32>> {
        self.automation
            .get_focused_element()
            .ok()
            .map(|element| Self::runtime_id(&element))
    }

    fn is_same_or_descendant(&self, focused: &UIElement, element: &UIElement) -> bool {
        let wanted = Self::runtime_id(element);
        if wanted.is_empty() {
            return false;
        }
        if Self::runtime_id(focused) == wanted {
            return true;
        }
        let mut current = focused.clone();
        for _ in 0..10 {
            let Ok(parent) = self.walker.get_parent(&current) else {
                break;
            };
            if Self::runtime_id(&parent) == wanted {
                return true;
            }
            current = parent;
        }
        false
    }

    fn foreground_allowed(&self) -> Result<bool, EngineError> {
        unsafe {
            let foreground = GetForegroundWindow();
            if foreground.0 as isize == self.target.hwnd
                || self.allowed_windows.contains(&(foreground.0 as isize))
            {
                return Ok(true);
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(foreground, Some(&mut pid));
            if pid != self.target.pid {
                return Ok(false);
            }
            let title = window::window_title(foreground);
            let normalized = normalized_label(&title);
            Ok(title.trim().is_empty()
                || normalized.starts_with("расход материалов")
                || costs_dialog_title(&title))
        }
    }

    fn guard_inner(&self) -> Result<(), EngineError> {
        self.target.revalidate().map_err(EngineError::NeedsHelp)?;
        for attempt in 0..3 {
            if self.foreground_allowed()? {
                return Ok(());
            }
            if !self.auto_activate || attempt == 2 {
                break;
            }
            // The console that launched the run grabbed the foreground.
            // Activation is not a data input; retry it twice.
            let _ = self.activate_current();
            thread::sleep(Duration::from_millis(150));
        }
        Err(EngineError::NeedsHelp(format!(
            "Окно «{}» потеряло фокус. Верните его на передний план.",
            window::city_title()
        )))
    }

    fn creation_title(&self) -> Result<Option<UIElement>, EngineError> {
        let panes = self.find_types(&self.root, &[ControlType::Pane])?;
        let titles: Vec<UIElement> = panes
            .into_iter()
            .filter(|pane| {
                pane.get_name()
                    .map(|name| creation_form_title(&name))
                    .unwrap_or(false)
            })
            .collect();
        if titles.len() > 1 {
            return Err(EngineError::NeedsHelp(
                "Найдено несколько форм создания расхода материалов".into(),
            ));
        }
        Ok(titles.into_iter().next())
    }

    fn form_scope(&self) -> Result<Option<(Vec<i32>, UIElement)>, EngineError> {
        if let Some(cached) = self.form_scope_cache.borrow().as_ref() {
            // Liveness check is one cheap COM call; the full re-scan that
            // this cache replaces is 50-100 calls per observe poll.
            if cached.1.get_bounding_rectangle().is_ok() {
                return Ok(Some(cached.clone()));
            }
            self.form_scope_cache.borrow_mut().take();
        }
        let Some(title) = self.creation_title()? else {
            return Ok(None);
        };
        let id = Self::runtime_id(&title);
        let scope = self
            .walker
            .get_parent(&title)
            .unwrap_or_else(|_| self.root.clone());
        let result = (id, scope);
        *self.form_scope_cache.borrow_mut() = Some(result.clone());
        Ok(Some(result))
    }

    fn header_names(field: HeaderField) -> &'static [&'static str] {
        match field {
            HeaderField::Date => &["от:", "от"],
            HeaderField::Warehouse => &["Склад:", "Склад"],
            HeaderField::Purpose => &["Цель расхода:", "Цель расхода"],
            HeaderField::Comment => &["Комментарий:", "Комментарий"],
            HeaderField::Debit => &["Счет затрат:", "Счёт затрат:"],
            HeaderField::Group => &["Номенклатурные группы:", "Номенклатурная группа:"],
            HeaderField::Article => &["Статьи затрат:", "Статья затрат:"],
            HeaderField::Department => &["Подразделение затрат:", "Подразделение:"],
            HeaderField::Product => &["Продукция:"],
        }
    }

    fn read_header(&self, scope: &UIElement) -> Result<HeaderValues, EngineError> {
        let names = [
            "Номер:", "Номер", "от:", "от", "Склад:", "Склад", "Цель расхода:",
            "Цель расхода", "Комментарий:", "Комментарий",
        ];
        let editors = self.find_named_types(scope, &[ControlType::Edit, ControlType::ComboBox], &names)?;        let mut header = HeaderValues::default();
        let mut seen = [false; 5];
        for editor in editors.iter().filter(|element| Self::usable(element)) {
            let Ok(name) = editor.get_name() else { continue };
            let normalized = normalized_label(&name);
            let slot = match normalized.as_str() {
                "номер" => Some(0),
                "от" => Some(1),
                "склад" => Some(2),
                "цель расхода" => Some(3),
                "комментарий" => Some(4),
                _ => None,
            };
            let Some(slot) = slot else { continue };
            if seen[slot] {
                return Err(EngineError::NeedsHelp(format!(
                    "Неоднозначное поле формы: {name}"
                )));
            }
            seen[slot] = true;
            let value = Self::value_of(editor);
            match slot {
                0 => header.number = value,
                1 => header.date = value,
                2 => header.warehouse = value,
                3 => header.purpose = value,
                4 => header.comment = value,
                _ => {}
            }
        }
        Ok(header)
    }

    fn tab_row_count(&self, scope: &UIElement) -> Result<Option<usize>, EngineError> {
        let tabs = self.find_types(scope, &[ControlType::TabItem])?;
        let pattern = Regex::new(r"^Материалы(?:\s*\((\d+)\))?$").expect("materials tab");
        let mut counts: Vec<usize> = Vec::new();
        for tab in tabs {
            let Ok(name) = tab.get_name() else { continue };
            let text = normalized_text(&name);
            if let Some(captures) = pattern.captures(&text) {
                counts.push(
                    captures
                        .get(1)
                        .and_then(|capture| capture.as_str().parse().ok())
                        .unwrap_or(0),
                );
            }
        }
        Ok(counts.into_iter().max())
    }

    fn decode_cell(name: &str) -> (Option<CellKey>, String) {
        match cell_from_name(name) {
            (Some("index"), _) => (None, String::new()),
            (Some("account"), value) => (Some(CellKey::Account), normalized_text(&value)),
            (Some("name"), value) => (Some(CellKey::Name), normalized_text(&value)),
            (Some("qty"), value) => (Some(CellKey::Qty), normalized_text(&value)),
            (Some("unit"), value) => (Some(CellKey::Unit), normalized_text(&value)),
            _ => (None, normalized_text(name)),
        }
    }

    /// Rows with both state and element handles. Grouping is geometric, but
    /// the column comes from the accessible label — column order is not
    /// stable across 1C forms.
    /// User-confirmed grouped layout (legacy `_visible_row`, 22.10.2026):
    /// 12 Custom cells per row, columns by fixed offsets 0/1/3/4/5,
    /// anchored by the row index and the account label. GridPattern is
    /// absent in the live 1C build, so this is the primary row reader.
    fn grouped_rows(
        &self,
        scope: &UIElement,
    ) -> Result<Option<Vec<Option<Vec<(CellKey, String, UIElement)>>>>, EngineError> {
        let Some(table) = self.table_control(scope)? else {
            return Ok(None);
        };
        let elements = self.find_types(&table, &[ControlType::Custom])?;
        // (top, left, rect, element, name): the rect is cached once here and
        // reused for the editor hit-tests below instead of re-reading it per
        // cell.
        let mut cells: Vec<(i32, i32, [i32; 4], UIElement, String)> = Vec::new();
        for element in elements {
            let Ok(rect) = element.get_cached_bounding_rectangle() else {
                continue;
            };
            let box_rect = [
                rect.get_left(),
                rect.get_top(),
                rect.get_right(),
                rect.get_bottom(),
            ];
            if !(16..=48).contains(&(box_rect[3] - box_rect[1]))
                || box_rect[2] - box_rect[0] < 20
            {
                continue;
            }
            let name = element.get_cached_name().unwrap_or_default();
            cells.push((box_rect[1], box_rect[0], box_rect, element, name));
        }
        cells.sort_by_key(|(top, left, _, _, _)| (*top, *left));
        let mut segments: Vec<Vec<([i32; 4], UIElement, String)>> = Vec::new();
        for (_, _, rect, element, name) in cells {
            let (key, value) = cell_from_name(&name);
            if key == Some("index") && value.parse::<usize>().is_ok() {
                segments.push(Vec::new());
            }
            if let Some(segment) = segments.last_mut() {
                segment.push((rect, element, name));
            }
        }
        let mut rows: Vec<Option<Vec<(CellKey, String, UIElement)>>> = Vec::new();
        let open_editors = self.find_types(
            &self.root,
            &[ControlType::Edit, ControlType::ComboBox],
        )?;
        for segment in segments.iter() {
            if segment.len() < 7 {
                return Err(EngineError::NeedsHelp(format!(
                    "Не подтверждена структура строки материалов: {} ячеек, обязательные колонки не видны",
                    segment.len()
                )));
            }
            let (index_key, index_value) = cell_from_name(&segment[0].2);
            let actual_index: usize = match index_key {
                Some("index") => index_value
                    .parse()
                    .map_err(|_| {
                        EngineError::NeedsHelp(
                            "Не подтвержден индекс видимой строки материалов".into(),
                        )
                    })?,
                _ => {
                    return Err(EngineError::NeedsHelp(
                        "Не подтверждены индекс и структура видимой строки материалов".into(),
                    ))
                }
            };
            if actual_index == 0 {
                return Err(EngineError::NeedsHelp(
                    "Не подтвержден индекс видимой строки материалов".into(),
                ));
            }
            let (account_key, _) = cell_from_name(&segment[5].2);
            if account_key != Some("account") {
                return Err(EngineError::NeedsHelp(
                    "Не подтверждена колонка счёта учёта строки материалов".into(),
                ));
            }
            let mut row = Vec::new();
            for (key, column) in [
                (CellKey::Name, 1usize),
                (CellKey::Qty, 3),
                (CellKey::Unit, 4),
                (CellKey::Account, 5),
            ] {
                let (label, decoded) = cell_from_name(&segment[column].2);
                if let Some(label) = label {
                    if label != key.key() {
                        return Err(EngineError::NeedsHelp(format!(
                            "Ячейка противоречит подтверждённой колонке: {}",
                            key.key()
                        )));
                    }
                }
                // 1C keeps the column suffix only while the cell is empty or
                // still in edit. A committed value is the raw accessible name
                // ("Леска ...", "шт", "10.01"), so the raw name is the value.
                let fallback = if label.is_some() {
                    decoded
                } else {
                    normalized_text(&segment[column].2)
                };
                let cell_rect = segment[column].0;
                let live = open_editors.iter().find_map(|editor| {
                    let rect = editor.get_cached_bounding_rectangle().ok()?;
                    if rect.get_left() >= cell_rect[0]
                        && rect.get_right() <= cell_rect[2]
                        && rect.get_top() >= cell_rect[1]
                        && rect.get_bottom() <= cell_rect[3]
                    {
                        Self::value_of(editor)
                    } else {
                        None
                    }
                });
                let value = live
                    .filter(|value| !value.trim().is_empty())
                    .unwrap_or(fallback);
                row.push((key, value, segment[column].1.clone()));
            }
            // Virtualization can hide the index cell of a row clipped by the
            // viewport edge. Keep missing indices as None and let
            // read_full_form scroll to them; a gap is not a parse failure.
            if rows.len() < actual_index {
                rows.resize(actual_index, None);
            }
            if rows[actual_index - 1].is_none() {
                rows[actual_index - 1] = Some(row);
            }
        }
        Ok(Some(rows))
    }

    fn table_rows(&self, scope: &UIElement) -> Result<Vec<Vec<(CellKey, String, UIElement)>>, EngineError> {
        let customs = self.find_types(scope, &[ControlType::Custom])?;
        let mut bands: Vec<Vec<(i32, i32, i32, i32, String, UIElement)>> = Vec::new();
        for cell in customs {
            let Ok(rect) = cell.get_cached_bounding_rectangle() else { continue };
            let height = rect.get_bottom() - rect.get_top();
            let width = rect.get_right() - rect.get_left();
            if height < 16 || height > 48 || width < 20 {
                continue;
            }
            let name = cell.get_cached_name().unwrap_or_default();
            let (left, top, right, bottom) =
                (rect.get_left(), rect.get_top(), rect.get_right(), rect.get_bottom());
            match bands.iter_mut().find(|band| {
                band.first()
                    .map(|(_, band_top, _, band_bottom, _, _)| top < *band_bottom && bottom > *band_top)
                    .unwrap_or(false)
            }) {
                Some(band) => band.push((left, top, right, bottom, name, cell)),
                None => bands.push(vec![(left, top, right, bottom, name, cell)]),
            }
        }
        bands.sort_by_key(|band| band.first().map(|cell| cell.1).unwrap_or(0));
        let mut rows = Vec::new();
        for mut band in bands {
            if band.len() < 3 {
                continue;
            }
            band.sort_by_key(|cell| cell.0);
            let mut decoded: Vec<(Option<CellKey>, String, UIElement)> = band
                .into_iter()
                .map(|(_, _, _, _, name, element)| {
                    let (key, value) = Self::decode_cell(&name);
                    (key, value, element)
                })
                .collect();
            let mut used = [false; 4];
            for (key, _, _) in &decoded {
                match key {
                    Some(CellKey::Name) => used[0] = true,
                    Some(CellKey::Qty) => used[1] = true,
                    Some(CellKey::Unit) => used[2] = true,
                    Some(CellKey::Account) => used[3] = true,
                    None => {}
                }
            }
            let mut next = [CellKey::Name, CellKey::Qty, CellKey::Unit]
                .into_iter()
                .zip(used.iter().take(3))
                .filter(|(_, used)| !**used)
                .map(|(key, _)| key);
            for (key, value, _) in decoded.iter_mut() {
                if key.is_none() && !value.is_empty() {
                    *key = next.next();
                }
            }
            let row: Vec<(CellKey, String, UIElement)> = decoded
                .into_iter()
                .filter_map(|(key, value, element)| key.map(|key| (key, value, element)))
                .collect();
            if !row.is_empty() {
                rows.push(row);
            }
        }
        Ok(rows)
    }

    fn rows_state(&self, scope: &UIElement) -> Result<Vec<RowState>, EngineError> {
        let rows = match self.grouped_rows(scope)? {
            Some(rows) => rows,
            None => {
                return Ok(self
                    .table_rows(scope)?
                    .into_iter()
                    .map(|row| {
                        let mut state = RowState::default();
                        for (key, value, _) in row {
                            state.set(key, Some(value));
                        }
                        state
                    })
                    .collect())
            }
        };
        let mut states = Vec::new();
        for row in rows {
            let mut state = RowState::default();
            // Virtualized rows may be scrolled off-screen (None): they read
            // as empty — the row count still comes from the tab title.
            if let Some(cells) = row {
                for (key, value, _) in cells {
                    state.set(key, Some(value));
                }
            }
            states.push(state);
        }
        Ok(states)
    }

    fn cell_element(
        &self,
        row: usize,
        key: CellKey,
    ) -> Result<(UIElement, [i32; 4]), EngineError> {
        let (_, scope) = self.form_scope()?.ok_or_else(|| {
            EngineError::NeedsHelp("Форма создания не найдена".into())
        })?;
        let rows = match self.grouped_rows(&scope)? {
            Some(rows) => rows,
            None => self
                .table_rows(&scope)?
                .into_iter()
                .map(|row| Some(row))
                .collect::<Vec<_>>(),
        };
        let cells = rows
            .get(row)
            .and_then(|row| row.as_ref())
            .ok_or_else(|| {
                EngineError::NeedsHelp(format!(
                    "Строка {} не видна в таблице (виртуализация); прокрутите к ней в 1С",
                    row + 1
                ))
            })?;
        let (_, _, element) = cells
            .iter()
            .find(|(cell_key, _, _)| *cell_key == key)
            .ok_or_else(|| {
                EngineError::NeedsHelp(format!(
                    "Не найдена конкретная ячейка строки {}: {}",
                    row + 1,
                    key.label()
                ))
            })?;
        let rect = Self::rect(element)?;
        Ok((element.clone(), rect))
    }

    fn editor_inside(
        &self,
        rect: [i32; 4],
    ) -> Result<Vec<UIElement>, EngineError> {
        let editors = self.find_types(
            &self.root,
            &[ControlType::Edit, ControlType::ComboBox],
        )?;
        Ok(editors
            .into_iter()
            .filter(|editor| {
                let Ok(candidate) = editor.get_cached_bounding_rectangle() else {
                    return false;
                };
                candidate.get_left() >= rect[0]
                    && candidate.get_right() <= rect[2]
                    && candidate.get_top() >= rect[1]
                    && candidate.get_bottom() <= rect[3]
                    && Self::usable_cached(editor)
            })
            .collect())
    }

    fn editor_state(
        &self,
        element: &UIElement,
    ) -> Result<EditorState, EngineError> {
        let kind = match element.get_control_type() {
            Ok(ControlType::Edit) => EditorKind::Edit,
            Ok(ControlType::ComboBox) => EditorKind::ComboBox,
            _ => EditorKind::Other,
        };
        let focused = self
            .automation
            .get_focused_element()
            .map(|focused| {
                focused.has_keyboard_focus().unwrap_or(false)
                    && self.is_same_or_descendant(&focused, element)
            })
            .unwrap_or(false);
        Ok(EditorState {
            kind,
            value: Self::value_of(element),
            rect: Self::rect(element)?,
            focused,
        })
    }

    fn header_editor(&self, field: HeaderField) -> Result<UIElement, EngineError> {
        let (_, scope) = self.form_scope()?.ok_or_else(|| {
            EngineError::NeedsHelp("Форма создания не найдена".into())
        })?;
        let label = field.label();
        let elements = self.find_named_types(
            &scope,
            &[ControlType::Edit, ControlType::ComboBox],
            Self::header_names(field),
        )?;
        let usable: Vec<UIElement> = elements
            .into_iter()
            .filter(|element| Self::usable(element))
            .collect();
        self.unique(usable, label)
    }

    fn comment_editor(&self) -> Result<UIElement, EngineError> {
        self.header_editor(HeaderField::Comment)
    }

    fn cost_editor(&self, field: HeaderField) -> Result<UIElement, EngineError> {
        let (dialog, _) = self
            .costs_dialog()?
            .ok_or_else(|| EngineError::NeedsHelp("Диалог счетов затрат не открыт".into()))?;
        let scope = match dialog.get_control_type() {
            Ok(ControlType::Window) => dialog,
            _ => self
                .walker
                .get_parent(&dialog)
                .unwrap_or_else(|_| dialog.clone()),
        };
        // 1C reuses editors after the account changes: the editor under
        // "Номенклатурные группы:" may still be named "Статьи затрат:".
        // Address it by the caption's next sibling, as the legacy does.
        let captions = self.find_named_types(
            &scope,
            &[ControlType::Text],
            Self::header_names(field),
        )?;
        let mut found: Vec<UIElement> = Vec::new();
        for caption in captions.iter().filter(|element| Self::usable(element)) {
            if let Some(editor) = self.editor_after_caption(caption)? {
                found.push(editor);
            }
        }
        let mut seen = std::collections::HashSet::new();
        found.retain(|editor| seen.insert(Self::runtime_id(editor)));
        if found.len() == 1 {
            return Ok(found.remove(0));
        }
        if found.len() > 1 {
            return Err(EngineError::NeedsHelp(format!(
                "Неоднозначный редактор аналитики: {}",
                field.label()
            )));
        }
        if let Some(editor) = self.cost_editor_by_geometry(&scope, field)? {
            return Ok(editor);
        }
        let elements = self.find_named_types(
            &scope,
            &[ControlType::Edit, ControlType::ComboBox],
            Self::header_names(field),
        )?;
        let usable: Vec<UIElement> = elements
            .into_iter()
            .filter(|element| Self::usable(element))
            .collect();
        self.unique(usable, field.label())
    }

    /// Geometry fallback: the caption and its editor may not be tree
    /// siblings. Match the editor whose vertical band contains the caption
    /// center and which starts to the right of the caption.
    fn cost_editor_by_geometry(
        &self,
        scope: &UIElement,
        field: HeaderField,
    ) -> Result<Option<UIElement>, EngineError> {
        let captions: Vec<UIElement> = self
            .find_named_types(scope, &[ControlType::Text], Self::header_names(field))?
            .into_iter()
            .filter(|element| Self::usable(element))
            .collect();
        if captions.is_empty() {
            return Ok(None);
        }
        let editors: Vec<UIElement> = self
            .find_types(scope, &[ControlType::Edit, ControlType::ComboBox])?
            .into_iter()
            .filter(|element| Self::usable(element))
            .collect();
        for caption in &captions {
            let caption_rect = match Self::rect(caption) {
                Ok(rect) => rect,
                Err(_) => continue,
            };
            let center = (caption_rect[1] + caption_rect[3]) / 2;
            let mut band: Vec<(i32, UIElement)> = Vec::new();
            for editor in &editors {
                let Ok(rect) = Self::rect(editor) else {
                    continue;
                };
                if center < rect[1] || center > rect[3] {
                    continue;
                }
                if rect[0] < caption_rect[2] - 20 {
                    continue;
                }
                band.push((rect[0], editor.clone()));
            }
            match band.len() {
                0 => continue,
                1 => return Ok(Some(band.remove(0).1)),
                _ => {
                    band.sort_by_key(|(left, _)| *left);
                    let nearest = band[0].0;
                    let closest: Vec<&(i32, UIElement)> =
                        band.iter().filter(|(left, _)| *left == nearest).collect();
                    if closest.len() == 1 {
                        return Ok(Some(closest[0].1.clone()));
                    }
                    return Err(EngineError::NeedsHelp(format!(
                        "Неоднозначный редактор аналитики по геометрии: {}",
                        field.label()
                    )));
                }
            }
        }
        Ok(None)
    }

    fn editor_after_caption(
        &self,
        caption: &UIElement,
    ) -> Result<Option<UIElement>, EngineError> {        let Ok(parent) = self.walker.get_parent(caption) else {
            return Ok(None);
        };
        let Some(children) = self.walker.get_children(&parent) else {
            return Ok(None);
        };
        let id = Self::runtime_id(caption);
        let Some(index) = children
            .iter()
            .position(|child| Self::runtime_id(child) == id)
        else {
            return Ok(None);
        };
        let Some(next) = children.get(index + 1) else {
            return Ok(None);
        };
        match next.get_control_type() {
            Ok(ControlType::Edit) | Ok(ControlType::ComboBox) => Ok(Some(next.clone())),
            Ok(ControlType::Pane) => {
                let elements =
                    self.find_types(next, &[ControlType::Edit, ControlType::ComboBox])?;
                let usable: Vec<UIElement> = elements
                    .into_iter()
                    .filter(|element| Self::usable(element))
                    .collect();
                match usable.len() {
                    0 => Ok(None),
                    1 => Ok(usable.into_iter().next()),
                    _ => Err(EngineError::NeedsHelp(
                        "Несколько редакторов после подписи аналитики; ввод отменён".into(),
                    )),
                }
            }
            _ => Ok(None),
        }
    }

    /// Any top-level process window with a List AND a Выбрать button (not
    /// the main window, not the costs dialog). This catches the F4 picker
    /// for cell name fields when the inline suggestion has no space.
    fn any_selection_window(&self) -> Result<Option<UIElement>, EngineError> {
        for (hwnd, title) in window::process_windows(self.target.pid) {
            if hwnd == self.target.hwnd || costs_dialog_title(&title) {
                continue;
            }
            let Ok(element) = self
                .automation
                .element_from_handle(Handle::from(HWND(hwnd as _)))
            else {
                continue;
            };
            let lists = self.find_types(&element, &[ControlType::List])?;
            if lists.is_empty() {
                continue;
            }
            // A real picker has a Выбрать button; helper windows don't.
            let buttons = self.find_named_types(
                &element,
                &[ControlType::Button],
                &["Выбрать"],
            )?;
            if buttons.is_empty() {
                continue;
            }
            return Ok(Some(element));
        }
        Ok(None)
    }

    /// The selection window for the current target: the Costs field picker
    /// (matched by field label) or any structural picker for cell names.
    fn target_selection_window(
        &self,
        target: EditTarget,
    ) -> Result<Option<UIElement>, EngineError> {
        match target {
            EditTarget::Costs(field) => self.cost_selection_window(field),
            EditTarget::Cell { key: CellKey::Name, .. } => self.any_selection_window(),
            _ => Ok(None),
        }
    }

    /// The "Показать все" link at the edge of a truncated suggestion list.
    /// Clicking it opens the full selection form — the reliable path when
    /// the editor is near the window edge and 1C renders no inline rows.
    fn show_all_element(&self, editor: &UIElement) -> Result<Option<UIElement>, EngineError> {
        let editor_rect = Self::rect(editor)?;
        let texts = self.find_types(&self.root, &[ControlType::Text])?;
        for text in texts {
            let name = normalized_text(&text.get_name().unwrap_or_default());
            if name != "показать все" {
                continue;
            }
            if !Self::usable(&text) {
                continue;
            }
            let Ok(rect) = text.get_bounding_rectangle() else {
                continue;
            };
            let distance = if rect.get_bottom() <= editor_rect[1] {
                editor_rect[1] - rect.get_bottom()
            } else if rect.get_top() >= editor_rect[3] {
                rect.get_top() - editor_rect[3]
            } else {
                0
            };
            if distance <= 100 {
                return Ok(Some(text));
            }
        }
        Ok(None)
    }

    /// The full reference picker 1C opens for some cost fields (F4). It is a
    /// separate top-level window titled like the field and contains a List.
    fn cost_selection_window(
        &self,
        field: HeaderField,
    ) -> Result<Option<UIElement>, EngineError> {
        let names: Vec<String> = Self::header_names(field)
            .iter()
            .map(|name| normalized_label(name))
            .collect();
        let mut structural: Option<UIElement> = None;
        for (hwnd, title) in window::process_windows(self.target.pid) {
            if hwnd == self.target.hwnd || costs_dialog_title(&title) {
                continue;
            }
            let normalized = normalized_label(&title)
                .trim_end_matches('*')
                .trim()
                .to_string();
            let Ok(element) = self
                .automation
                .element_from_handle(Handle::from(HWND(hwnd as _)))
            else {
                continue;
            };
            let Ok(items) = self.selection_items(&element) else {
                continue;
            };
            eprintln!(
                "[picker-scan] hwnd={hwnd} title={title:?} items={}",
                items.len()
            );
            if items.is_empty() {
                continue;
            }
            if names.iter().any(|name| name == &normalized) {
                return Ok(Some(element));
            }
            if structural.is_some() {
                return Ok(None);
            }
            structural = Some(element);
        }
        Ok(structural)
    }

    fn selection_items(
        &self,
        window: &UIElement,
    ) -> Result<Vec<(UIElement, [i32; 4])>, EngineError> {
        let mut items = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for list in self.find_types(window, &[ControlType::List])? {
            for element in self.find_types(
                &list,
                &[ControlType::ListItem, ControlType::DataItem, ControlType::Custom],
            )? {
                if !Self::usable(&element) {
                    continue;
                }
                let Ok(rect) = element.get_bounding_rectangle() else {
                    continue;
                };
                if rect.get_width() <= 20 || rect.get_height() <= 0 {
                    continue;
                }
                let runtime_id = Self::runtime_id(&element);
                if !seen.insert(runtime_id) {
                    continue;
                }
                items.push((
                    element,
                    [
                        rect.get_left(),
                        rect.get_top(),
                        rect.get_right(),
                        rect.get_bottom(),
                    ],
                ));
            }
        }
        Ok(items)
    }

    fn selection_search_edit(
        &self,
        window: &UIElement,
    ) -> Result<Option<UIElement>, EngineError> {
        let mut edits: Vec<UIElement> = self
            .find_types(window, &[ControlType::Edit])?
            .into_iter()
            .filter(|element| Self::usable(element))
            .collect();
        edits.sort_by_key(|element| {
            let name_empty = element
                .get_name()
                .map(|name| name.trim().is_empty())
                .unwrap_or(true);
            let top = element
                .get_bounding_rectangle()
                .map(|rect| rect.get_top())
                .unwrap_or(i32::MAX);
            (!name_empty, top)
        });
        Ok(edits.into_iter().next())
    }

    fn filter_selection(
        &mut self,
        window: &UIElement,
        query: &str,
    ) -> Result<(), EngineError> {
        let query = normalized_text(query);
        if query.is_empty() {
            return Ok(());
        }
        let hwnd = window
            .get_native_window_handle()
            .ok()
            .map(isize::from)
            .unwrap_or(0);
        if self.selection_query.as_ref() == Some(&(hwnd, query.clone())) {
            return Ok(());
        }
        let Some(edit) = self.selection_search_edit(window)? else {
            return Ok(());
        };
        let current = Self::value_of(&edit).unwrap_or_default();
        if normalized_text(&current) != query {
            let mut applied = false;
            if edit
                .get_pattern::<UIValuePattern>()
                .ok()
                .and_then(|pattern| pattern.set_value(&query).ok())
                .is_some()
            {
                thread::sleep(Duration::from_millis(200));
                applied = normalized_text(&Self::value_of(&edit).unwrap_or_default()) == query;
            }
            if !applied {
                self.click_element(&edit, "поиск выбора")?;
                self.focus_element(&edit, "поиск выбора")?;
                input::replace_text(&query).map_err(EngineError::NeedsHelp)?;
                thread::sleep(Duration::from_millis(400));
            }
        }
        self.selection_query = Some((hwnd, query));
        Ok(())
    }

    fn cost_editors(&self, scope: &UIElement) -> Result<Vec<UIElement>, EngineError> {
        let names = [
            "Счет затрат:",
            "Счёт затрат:",
            "Номенклатурные группы:",
            "Номенклатурная группа:",
            "Статьи затрат:",
            "Статья затрат:",
            "Подразделение затрат:",
            "Подразделение:",
            "Продукция:",
        ];
        Ok(self
            .find_named_types(scope, &[ControlType::Edit, ControlType::ComboBox], &names)?
            .into_iter()
            .filter(|element| Self::usable(element))
            .collect())
    }

    fn click_element(
        &self,
        element: &UIElement,
        label: &str,
    ) -> Result<(), EngineError> {
        self.guard_inner()?;
        let rect = Self::rect(element)?;
        let width = rect[2] - rect[0];
        let height = rect[3] - rect[1];
        if width <= 0 || height <= 0 {
            return Err(EngineError::NeedsHelp(
                "Нет подтверждённой геометрии элемента".into(),
            ));
        }
        let mut points = vec![(
            rect[0] + width / 2,
            rect[1] + height / 2,
        )];
        for (fx, fy) in [(1, 5), (9, 5), (5, 2), (5, 8), (1, 2), (9, 2), (1, 8), (9, 8)] {
            let point = (
                rect[0] + (width - 1).min(width * fx / 10),
                rect[1] + (height - 1).min(height * fy / 10),
            );
            if !points.contains(&point) {
                points.push(point);
            }
        }
        for (x, y) in points {
            if !self.point_hits(element, x, y) {
                continue;
            }
            self.guard_inner()?;
            let fresh = Self::rect(element)?;
            if fresh != rect {
                return Err(EngineError::NeedsHelp(
                    "Элемент переместился перед нажатием".into(),
                ));
            }
            input::click_point(x, y).map_err(|error| {
                EngineError::NeedsHelp(format!("Нажатие «{label}» не подтверждено: {error}"))
            })?;
            return Ok(());
        }
        Err(EngineError::NeedsHelp(format!(
            "Точка элемента «{label}» закрыта другим окном или не совпала с UIA. Нажатие отменено."
        )))
    }

    fn point_hits(&self, element: &UIElement, x: i32, y: i32) -> bool {
        let wanted = Self::runtime_id(element);
        let Ok(mut hit) = self.automation.element_from_point(Point::new(x, y)) else {
            return false;
        };
        for _ in 0..10 {
            if !wanted.is_empty() && Self::runtime_id(&hit) == wanted {
                return true;
            }
            match self.walker.get_parent(&hit) {
                Ok(parent) => hit = parent,
                Err(_) => break,
            }
        }
        false
    }

    fn focus_element(&self, element: &UIElement, label: &str) -> Result<(), EngineError> {
        self.guard_inner()?;
        let wanted = Self::runtime_id(element);
        element
            .set_focus()
            .map_err(|error| EngineError::NeedsHelp(format!(
                "1С отклонила фокус на «{label}»: {error}"
            )))?;
        let deadline = Instant::now() + Duration::from_millis(1000);
        loop {
            if self.focused_id().as_deref() == Some(wanted.as_slice()) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        Err(EngineError::NeedsHelp(format!(
            "Не подтверждён фокус на «{label}»"
        )))
    }

    fn current_editor(&self) -> Option<&ActiveEditor> {
        self.active.as_ref()
    }

    fn activate(
        &mut self,
        target: EditTarget,
        element: UIElement,
        kind: EditorKind,
    ) -> Result<EditorKind, EngineError> {
        let rect = Self::rect(&element)?;
        self.typed_query = None;
        self.active = Some(ActiveEditor {
            target,
            element,
            rect,
        });
        Ok(kind)
    }
}

impl Screen for UiaScreen {
    fn guard(&mut self) -> Result<(), EngineError> {
        self.guard_inner()
    }

    fn observe_form(&mut self) -> Result<Option<FormState>, EngineError> {
        let Some((id, scope)) = self.form_scope()? else {
            return Ok(None);
        };
        let header = self.read_header(&scope)?;
        let rows = self.rows_state(&scope)?;
        Ok(Some(FormState { id, header, rows }))
    }

    fn read_full_form(&mut self) -> Result<Option<FormState>, EngineError> {
        let Some((id, scope)) = self.form_scope()? else {
            return Ok(None);
        };
        let header = self.read_header(&scope)?;
        let some_rows = |screen: &Self| {
            screen
                .rows_state(&scope)
                .map(|rows| FormState { id: id.clone(), header: header.clone(), rows })
        };
        let Some(total) = self.tab_row_count(&scope)? else {
            return some_rows(self).map(Some);
        };
        if total == 0 {
            // The tab title may omit "(N)" on an older build; never assume
            // an empty table from the title alone.
            return some_rows(self).map(Some);
        }
        let Some(table) = self.table_control(&scope)? else {
            return some_rows(self).map(Some);
        };
        let mut merged: Vec<Option<RowState>> = vec![None; total];
        let mut attempts = 0;
        let mut wheel_mode = false;
        let mut last_window: Option<(usize, usize)> = None;
        loop {
            let Some(rows) = self.grouped_rows(&scope)? else {
                return some_rows(self).map(Some);
            };
            let visible: Vec<usize> = rows
                .iter()
                .enumerate()
                .filter_map(|(index, row)| row.as_ref().map(|_| index))
                .collect();
            if visible.is_empty() {
                return Err(EngineError::Transient(
                    "видимые строки материалов временно не читаются".into(),
                ));
            }
            for (index, row) in rows.iter().enumerate() {
                if index >= total || merged[index].is_some() {
                    continue;
                }
                let Some(cells) = row else { continue };
                let mut state = RowState::default();
                for (key, value, _) in cells {
                    state.set(*key, Some(value.clone()));
                }
                merged[index] = Some(state);
            }
            if merged.iter().all(Option::is_some) {
                break;
            }
            let Some(missing) = merged.iter().position(Option::is_none) else {
                break;
            };
            attempts += 1;
            if attempts > total + 6 {
                let unread: Vec<String> = merged
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| row.is_none())
                    .map(|(index, _)| (index + 1).to_string())
                    .collect();
                return Err(EngineError::NeedsHelp(format!(
                    "Таблица материалов не прокрутилась полностью: не прочитаны строки {}",
                    unread.join(", ")
                )));
            }
            let (first, last) = match (visible.first(), visible.last()) {
                (Some(first), Some(last)) => (*first, *last),
                _ => (0, 0),
            };
            let window = Some((first, last));
            if last_window == window {
                wheel_mode = true;
            }
            last_window = window;
            let visible_count = visible.len();
            let scrolled = if wheel_mode {
                false
            } else {
                let max_scroll = total.saturating_sub(visible_count);
                let percent = if max_scroll == 0 {
                    0.0
                } else {
                    ((missing as f64) / (max_scroll as f64) * 100.0).clamp(0.0, 100.0)
                };
                self.set_table_scroll_percent(&table, percent)?
            };
            if std::env::var("TMZ_SCROLL_DEBUG").is_ok() {
                eprintln!(
                    "[scroll] attempt={attempts} missing={missing} visible={first}..{last} count={visible_count} wheel={wheel_mode} scrolled={scrolled}"
                );
            }
            if !scrolled {
                // The new 1C build ignores the wheel and hides the table's
                // ScrollPattern. Focus the first visible row and jump with
                // the keyboard (Ctrl+Home / Ctrl+End); the wheel stays only
                // as the legacy-build fallback.
                let keyboard = self.keyboard_scroll(&table, &rows, first, missing)?;
                if std::env::var("TMZ_SCROLL_DEBUG").is_ok() {
                    eprintln!("[scroll] keyboard={keyboard}");
                }
                if !keyboard {
                    wheel_mode = true;
                    // missing < first means the unread row is ABOVE the window:
                    // wheel up (positive notches scroll up in input::wheel_at).
                    let notches = if missing < first { 1 } else { -1 };
                    self.table_wheel(&table, notches)?;
                }
            }
            thread::sleep(Duration::from_millis(60));
        }
        let rows = merged
            .into_iter()
            .map(Option::unwrap_or_default)
            .collect::<Vec<_>>();
        Ok(Some(FormState { id, header, rows }))
    }

    fn observe_header(&mut self) -> Result<Option<HeaderValues>, EngineError> {
        let Some((_, scope)) = self.form_scope()? else {
            return Ok(None);
        };
        Ok(Some(self.read_header(&scope)?))
    }

    fn observe_row_count(&mut self) -> Result<Option<usize>, EngineError> {
        let Some((_, scope)) = self.form_scope()? else {
            return Ok(None);
        };
        // The tab title "Материалы (N)" is one COM call and immune to
        // virtualization. The full grouped scan is only a fallback —
        // with 20+ rows it costs 200-300ms per poll and the ensure_row
        // loop polls every 25ms, so the scan dominated the fill time.
        if let Some(counter) = self.tab_row_count(&scope)? {
            return Ok(Some(counter));
        }
        let rows = self.rows_state(&scope)?;
        Ok(Some(rows.len()))
    }

    fn observe_cell(&mut self, row: usize, key: CellKey) -> Result<Option<String>, EngineError> {
        let Some((_, scope)) = self.form_scope()? else {
            return Ok(None);
        };
        let rows = self.rows_state(&scope)?;
        Ok(rows
            .get(row)
            .map(|row| row.get(key))
            .unwrap_or(None))
    }

    fn observe_editor(
        &mut self,
        target: EditTarget,
    ) -> Result<Option<EditorState>, EngineError> {
        if let Some(active) = self.current_editor() {
            if active.target == target && Self::rect(&active.element).is_ok() {
                return Ok(Some(self.editor_state(&active.element)?));
            }
        }
        let element = match target {
            EditTarget::Header(field) => match self.header_editor(field) {
                Ok(element) => Some(element),
                Err(EngineError::NeedsHelp(_)) => None,
                Err(other) => return Err(other),
            },
            EditTarget::Cell { row, key } => {
                let (_cell, rect) = self.cell_element(row, key)?;
                let editors = self.editor_inside(rect)?;
                if editors.len() > 1 {
                    return Err(EngineError::NeedsHelp(
                        "Ячейка раскрыла несколько редакторов".into(),
                    ));
                }
                editors.into_iter().next()
            }
            EditTarget::Costs(field) => match self.cost_editor(field) {
                Ok(element) => Some(element),
                Err(EngineError::NeedsHelp(_)) => None,
                Err(other) => return Err(other),
            },
        };
        match element {
            Some(element) => Ok(Some(self.editor_state(&element)?)),
            None => Ok(None),
        }
    }

    fn observe_candidates(&mut self) -> Result<Vec<Candidate>, EngineError> {
        let (target, editor_value, editor_rect) = {
            let Some(active) = self.current_editor() else {
                return Ok(Vec::new());
            };
            (
                active.target,
                Self::value_of(&active.element).unwrap_or_default(),
                active.rect,
            )
        };
        if let Some(window) = self.target_selection_window(target)? {
            if let Ok(handle) = window.get_native_window_handle() {
                self.allowed_windows.insert(isize::from(handle));
            }
            let query = self
                .typed_query
                .clone()
                .filter(|query| !query.is_empty())
                .unwrap_or_else(|| normalized_text(&editor_value));
            self.filter_selection(&window, &query)?;
            let mut candidates = Vec::new();
            for (element, rect) in self.selection_items(&window)? {
                let name = normalized_text(&element.get_name().unwrap_or_default());
                if name.is_empty() {
                    continue;
                }
                candidates.push(Candidate {
                    name,
                    rect,
                    runtime_id: Self::runtime_id(&element),
                });
            }
            if candidates.is_empty() {
                eprintln!(
                    "[picker] no candidates for {:?}; window has rows but none named",
                    target.step()
                );
            }
            return Ok(candidates);
        }
        let popups = self.popup_windows(editor_rect)?;
        let mut customs: Vec<(UIElement, [i32; 4])> = Vec::new();
        if !popups.is_empty() {
            for popup in &popups {
                // Suggestion rows can be Custom (header ComboBox) or
                // ListItem/DataItem (cell editors near the window edge).
                for element in self.find_types(
                    popup,
                    &[
                        ControlType::Custom,
                        ControlType::ListItem,
                        ControlType::DataItem,
                    ],
                )? {
                    let Ok(rect) = element.get_bounding_rectangle() else {
                        continue;
                    };
                    customs.push((
                        element,
                        [
                            rect.get_left(),
                            rect.get_top(),
                            rect.get_right(),
                            rect.get_bottom(),
                        ],
                    ));
                }
            }
        }
        if customs.is_empty() {
            // Older 1C builds expose the list directly under the form or the
            // cost dialog. Keep the proven Phase 5 predicate as a narrow
            // fallback and search the whole process surface.
            for root in self.popup_roots()? {
                for element in self.find_types(
                    &root,
                    &[
                        ControlType::Custom,
                        ControlType::ListItem,
                        ControlType::DataItem,
                    ],
                )? {
                    let Ok(rect) = element.get_bounding_rectangle() else {
                        continue;
                    };
                    let top = rect.get_top();
                    let bottom = rect.get_bottom();
                    // Below the editor (classic) or above it (bottom rows).
                    let near = (top >= editor_rect[3] && top <= editor_rect[3] + 400)
                        || (bottom <= editor_rect[1] && bottom >= editor_rect[1] - 400);
                    if !near
                        || rect.get_width() <= 200
                        || !(20..=48).contains(&rect.get_height())
                    {
                        continue;
                    }
                    customs.push((
                        element,
                        [
                            rect.get_left(),
                            top,
                            rect.get_right(),
                            bottom,
                        ],
                    ));
                }
            }
        }
        let mut candidates: Vec<Candidate> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (element, rect) in customs {
            if !Self::usable(&element) {
                continue;
            }
            let name = element.get_name().unwrap_or_default();
            if name.trim().is_empty() || !(20..=48).contains(&(rect[3] - rect[1])) {
                continue;
            }
            let runtime_id = Self::runtime_id(&element);
            if !seen.insert(runtime_id.clone()) {
                continue;
            }
            candidates.push(Candidate {
                name: normalized_text(&name),
                rect,
                runtime_id,
            });
        }
        Ok(candidates)
    }

    fn existing_document_open(&mut self) -> Result<bool, EngineError> {
        let panes = self.find_types(&self.root, &[ControlType::Pane])?;
        Ok(panes.into_iter().any(|pane| {
            let Ok(name) = pane.get_name() else {
                return false;
            };
            let normalized = normalized_label(&name);
            normalized.starts_with("расход материалов ")
                && normalized != "расход материалов (требования-накладные)"
                && !creation_form_title(&name)
        }))
    }

    fn journal_ready(&mut self) -> Result<bool, EngineError> {
        let panes = self.find_types(&self.root, &[ControlType::Pane])?;
        Ok(panes.into_iter().any(|pane| {
            pane.get_name()
                .map(|name| {
                    normalized_label(&name) == "расход материалов (требования-накладные)"
                })
                .unwrap_or(false)
        }))
    }

    fn materials_command_ready(&mut self) -> Result<bool, EngineError> {
        let controls = self.find_types(
            &self.root,
            &[
                ControlType::Button,
                ControlType::Hyperlink,
                ControlType::MenuItem,
                ControlType::TabItem,
            ],
        )?;
        Ok(controls.into_iter().any(|control| {
            let Ok(name) = control.get_name() else {
                return false;
            };
            let normalized = normalized_label(&name);
            normalized.starts_with("расход материалов")
                && !normalized.starts_with("расход материалов (создание)")
                && Self::usable(&control)
        }))
    }

    fn navigate(&mut self, step: NavStep) -> Result<(), EngineError> {
        let controls = self.find_types(
            &self.root,
            &[
                ControlType::Button,
                ControlType::Hyperlink,
                ControlType::MenuItem,
                ControlType::TabItem,
            ],
        )?;
        let matches: Vec<UIElement> = controls
            .into_iter()
            .filter(|control| {
                let Ok(name) = control.get_name() else {
                    return false;
                };
                let normalized = normalized_label(&name);
                match step {
                    NavStep::Warehouse => normalized == "склад",
                    NavStep::Materials => {
                        normalized.starts_with("расход материалов")
                            && !normalized.starts_with("расход материалов (создание)")
                    }
                }
            })
            .filter(|control| Self::usable(control))
            .collect();
        let label = match step {
            NavStep::Warehouse => "переход «Склад»",
            NavStep::Materials => "переход «Расход материалов»",
        };
        let control = self.unique(matches, label)?;
        self.click_element(&control, label)
    }

    fn click_create(&mut self) -> Result<(), EngineError> {
        let panes = self.find_types(&self.root, &[ControlType::Pane])?;
        let journal = panes
            .into_iter()
            .find(|pane| {
                pane.get_name()
                    .map(|name| {
                        normalized_label(&name) == "расход материалов (требования-накладные)"
                    })
                    .unwrap_or(false)
            })
            .ok_or_else(|| {
                EngineError::NeedsHelp(
                    "Журнал «Расход материалов (Требования-накладные)» не найден".into(),
                )
            })?;
        let scope = self
            .walker
            .get_parent(&journal)
            .unwrap_or_else(|_| journal.clone());
        let buttons = self.find_named_types(&scope, &[ControlType::Button], &["Создать"])?;
        let buttons: Vec<UIElement> = buttons
            .into_iter()
            .filter(|button| Self::usable(button))
            .collect();
        let button = self.unique(buttons, "кнопка «Создать»")?;
        self.click_element(&button, "Создать")
    }

    fn write_header(&mut self, field: HeaderField, value: &str) -> Result<(), EngineError> {
        let editor = self.header_editor(field)?;
        self.click_element(&editor, field.label())?;
        self.focus_element(&editor, field.label())?;
        if field == HeaderField::Date {
            input::replace_masked_date(value)
                .map_err(|error| EngineError::NeedsHelp(error.into()))?;
        } else {
            input::replace_text(value).map_err(|error| EngineError::NeedsHelp(error.into()))?;
        }
        Ok(())
    }

    fn add_row(&mut self) -> Result<(), EngineError> {
        let (_, scope) = self.form_scope()?.ok_or_else(|| {
            EngineError::NeedsHelp("Форма создания не найдена".into())
        })?;
        let buttons = self.find_named_types(&scope, &[ControlType::Button], &["Добавить"])?;
        let buttons: Vec<UIElement> = buttons
            .into_iter()
            .filter(|button| Self::usable(button))
            .collect();
        let button = self.unique(buttons, "кнопка «Добавить»")?;
        self.click_element(&button, "Добавить")
    }

    fn open_editor(&mut self, target: EditTarget) -> Result<EditorKind, EngineError> {
        match target {
            EditTarget::Header(field) => {
                let editor = self.header_editor(field)?;
                let kind = match editor.get_control_type() {
                    Ok(ControlType::ComboBox) => EditorKind::ComboBox,
                    Ok(ControlType::Edit) => EditorKind::Edit,
                    _ => EditorKind::Other,
                };
                self.click_element(&editor, field.label())?;
                if let Err(error) = self.focus_element(&editor, field.label()) {
                    let _ = input::escape();
                    return Err(error);
                }
                self.activate(target, editor, kind)
            }
            EditTarget::Costs(field) => {
                let editor = self.cost_editor(field)?;
                let kind = match editor.get_control_type() {
                    Ok(ControlType::ComboBox) => EditorKind::ComboBox,
                    Ok(ControlType::Edit) => EditorKind::Edit,
                    _ => EditorKind::Other,
                };
                self.click_element(&editor, field.label())?;
                if let Err(error) = self.focus_element(&editor, field.label()) {
                    let _ = input::escape();
                    return Err(error);
                }
                self.activate(target, editor, kind)
            }
            EditTarget::Cell { row, key } => {
                let (cell, rect) = self.cell_element(row, key)?;
                if let Some(editor) = self.editor_inside(rect)?.into_iter().next() {
                    let kind = match editor.get_control_type() {
                        Ok(ControlType::ComboBox) => EditorKind::ComboBox,
                        Ok(ControlType::Edit) => EditorKind::Edit,
                        _ => EditorKind::Other,
                    };
                    return self.activate(target, editor, kind);
                }
                self.click_element(&cell, key.label())?;
                let mut editor = None;
                let deadline = Instant::now() + Duration::from_millis(1000);
                loop {
                    let editors = self.editor_inside(rect)?;
                    if editors.len() > 1 {
                        let _ = input::escape();
                        return Err(EngineError::NeedsHelp(
                            "Ячейка раскрыла несколько редакторов".into(),
                        ));
                    }
                    if let Some(found) = editors.into_iter().next() {
                        editor = Some(found);
                        break;
                    }
                    if Instant::now() >= deadline {
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                if editor.is_none() {
                    let cell_id = Self::runtime_id(&cell);
                    let focused = self.automation.get_focused_element().ok();
                    let focus_on_cell = focused
                        .as_ref()
                        .map(|focused| {
                            focused.has_keyboard_focus().unwrap_or(false)
                                && Self::runtime_id(focused) == cell_id
                        })
                        .unwrap_or(false);
                    if !focus_on_cell {
                        let _ = input::escape();
                        return Err(EngineError::NeedsHelp(
                            "После выбора ячейки редактор и точный фокус не подтверждены".into(),
                        ));
                    }
                    input::edit_cell().map_err(|error| {
                        EngineError::NeedsHelp(format!("F2 не подтверждена: {error}"))
                    })?;
                    let deadline = Instant::now() + Duration::from_millis(3000);
                    loop {
                        let editors = self.editor_inside(rect)?;
                        if editors.len() > 1 {
                            let _ = input::escape();
                            return Err(EngineError::NeedsHelp(
                                "Ячейка раскрыла несколько редакторов".into(),
                            ));
                        }
                        if let Some(found) = editors.into_iter().next() {
                            editor = Some(found);
                            break;
                        }
                        if Instant::now() >= deadline {
                            break;
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                }
                let editor = match editor {
                    Some(editor) => editor,
                    None => {
                        let _ = input::escape();
                        return Err(EngineError::NeedsHelp(
                            "Редактор ячейки не появился; ввод отменён".into(),
                        ));
                    }
                };
                let kind = match editor.get_control_type() {
                    Ok(ControlType::ComboBox) => EditorKind::ComboBox,
                    Ok(ControlType::Edit) => EditorKind::Edit,
                    _ => EditorKind::Other,
                };
                self.activate(target, editor, kind)
            }
        }
    }

    fn replace_editor_text(&mut self, value: &str) -> Result<(), EngineError> {
        let Some(active) = self.current_editor() else {
            return Err(EngineError::NeedsHelp(
                "Нет открытого редактора для ввода".into(),
            ));
        };
        let focused = self.automation.get_focused_element().ok();
        let confirmed = focused
            .as_ref()
            .map(|focused| {
                focused.has_keyboard_focus().unwrap_or(false)
                    && self.is_same_or_descendant(focused, &active.element)
            })
            .unwrap_or(false);
        if !confirmed {
            return Err(EngineError::NeedsHelp(
                "Фокус ввода не подтверждён на нужном поле 1С; ввод остановлен.".into(),
            ));
        }
        input::replace_text(value).map_err(|error| EngineError::NeedsHelp(error.into()))?;
        self.typed_query = Some(normalized_text(value));
        Ok(())
    }

    fn click_candidate(&mut self, candidate: &Candidate) -> Result<(), EngineError> {
        let candidates = self.observe_candidates()?;
        let chosen = candidates
            .iter()
            .find(|item| item.runtime_id == candidate.runtime_id)
            .or_else(|| {
                candidates
                    .iter()
                    .find(|item| item.name == candidate.name)
            })
            .ok_or_else(|| {
                EngineError::NeedsHelp(
                    "Подсказка исчезла до нажатия; нажатие отменено".into(),
                )
            })?;
        let same_name = chosen.name == candidate.name
            || reference_choice_matches(&chosen.name, &candidate.name)
            || reference_choice_matches(&candidate.name, &chosen.name);
        if !same_name {
            return Err(EngineError::NeedsHelp(format!(
                "Имя подсказки изменилось перед нажатием: «{}» вместо «{}». Нажатие отменено.",
                chosen.name, candidate.name
            )));
        }
        if let Some(target) = self.active.as_ref().map(|active| active.target) {
            if let Some(window) = self.target_selection_window(target)? {
                let element = self
                    .selection_items(&window)?
                    .into_iter()
                    .find(|(element, _)| Self::runtime_id(element) == chosen.runtime_id)
                    .map(|(element, _)| element)
                    .ok_or_else(|| {
                        EngineError::NeedsHelp(
                            "Строка окна выбора исчезла до нажатия; нажатие отменено".into(),
                        )
                    })?;
                self.guard_inner()?;
                self.click_element(&element, &chosen.name)?;
                thread::sleep(Duration::from_millis(300));
                if self.target_selection_window(target)?.is_some() {
                    let buttons = self.find_named_types(
                        &window,
                        &[ControlType::Button],
                        &["Выбрать"],
                    )?;
                    let usable: Vec<UIElement> = buttons
                        .into_iter()
                        .filter(|button| Self::usable(button))
                        .collect();
                    let button = self.unique(usable, "кнопка «Выбрать»")?;
                    self.click_element(&button, "Выбрать")?;
                }
                let deadline = Instant::now() + Duration::from_millis(3000);
                while Instant::now() < deadline {
                    if self.target_selection_window(target)?.is_none() {
                        if let Ok(handle) = window.get_native_window_handle() {
                            self.allowed_windows.remove(&isize::from(handle));
                        }
                        self.selection_query = None;
                        return Ok(());
                    }
                    thread::sleep(Duration::from_millis(100));
                }
                return Err(EngineError::NeedsHelp(
                    "Окно выбора не закрылось после выбора; повторное нажатие запрещено".into(),
                ));
            }
        }
        let label = chosen.name.clone();
        let point = (
            chosen.rect[0] + (chosen.rect[2] - chosen.rect[0]) / 2,
            chosen.rect[1] + (chosen.rect[3] - chosen.rect[1]) / 2,
        );
        let customs = self.find_types(&self.root, &[ControlType::Custom])?;
        let element = customs
            .into_iter()
            .find(|element| Self::runtime_id(element) == chosen.runtime_id)
            .ok_or_else(|| {
                EngineError::NeedsHelp("Подсказка исчезла до нажатия".into())
            })?;
        let mut points = vec![point];
        let element_rect = Self::rect(&element).unwrap_or(chosen.rect);
        let width = (element_rect[2] - element_rect[0]).max(1);
        let height = (element_rect[3] - element_rect[1]).max(1);
        for (fx, fy) in [
            (1, 5),
            (9, 5),
            (5, 2),
            (5, 8),
            (1, 2),
            (9, 2),
            (1, 8),
            (9, 8),
        ] {
            let other = (
                element_rect[0] + (width * fx / 10).min(width - 1),
                element_rect[1] + (height * fy / 10).min(height - 1),
            );
            if !points.contains(&other) {
                points.push(other);
            }
        }
        for (x, y) in points {
            if self.point_hits(&element, x, y) {
                self.guard_inner()?;
                return input::click_point(x, y).map_err(|error| {
                    EngineError::NeedsHelp(format!(
                        "Нажатие подсказки «{label}» не подтверждено: {error}"
                    ))
                });
            }
        }
        Err(EngineError::NeedsHelp(
            "Точка подсказки закрыта другим окном; нажатие отменено".into(),
        ))
    }

    fn commit_editor(&mut self) -> Result<(), EngineError> {
        if self.active.is_none() {
            return Ok(());
        }
        let alive = self
            .active
            .as_ref()
            .map(|active| Self::rect(&active.element).is_ok())
            .unwrap_or(false);
        if !alive {
            self.active = None;
            return Ok(());
        }
        if let Some(active) = self.active.as_ref() {
            if matches!(active.target, EditTarget::Costs(_)) {
                let focused = active
                    .element
                    .has_keyboard_focus()
                    .unwrap_or(false);
                if focused {
                    input::commit_tab().map_err(|error| {
                        EngineError::NeedsHelp(format!("Tab не подтверждена: {error}"))
                    })?;
                    let deadline = Instant::now() + Duration::from_millis(3000);
                    while Instant::now() < deadline {
                        if !active.element.has_keyboard_focus().unwrap_or(false) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                }
                self.active = None;
                return Ok(());
            }
            if matches!(active.target, EditTarget::Cell { .. }) {
                input::commit_tab().map_err(|error| {
                    EngineError::NeedsHelp(format!("Tab не подтверждена: {error}"))
                })?;
                let deadline = Instant::now() + Duration::from_millis(3000);
                loop {
                    let focused = self.automation.get_focused_element().ok();
                    let still = focused
                        .as_ref()
                        .map(|focused| {
                            focused.has_keyboard_focus().unwrap_or(false)
                                && self.is_same_or_descendant(focused, &active.element)
                        })
                        .unwrap_or(false);
                    if !still || Instant::now() >= deadline {
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                self.active = None;
                return Ok(());
            }
        }
        let comment = self.comment_editor()?;
        self.click_element(&comment, "Комментарий")?;
        self.focus_element(&comment, "Комментарий")?;
        self.active = None;
        Ok(())
    }

    fn commit_via_comment(&mut self) -> Result<(), EngineError> {
        if self.active.is_none() {
            return Ok(());
        }
        self.focus_comment_field()
    }

    fn discard_editor(&mut self) -> Result<(), EngineError> {
        let target = self.active.as_ref().map(|active| active.target);
        if self.active.is_none() {
            return Ok(());
        }
        let _ = input::escape();
        thread::sleep(Duration::from_millis(250));
        if self.save_prompt_window()?.is_some() {
            self.active = None;
            return Err(EngineError::NeedsHelp(
                "1С спросила «Данные были изменены. Сохранить изменения?». Нажмите «Нет» (не сохранять); движение не отвечает на этот модал.".into(),
            ));
        }
        let alive = self
            .active
            .as_ref()
            .map(|active| Self::rect(&active.element).is_ok())
            .unwrap_or(false);
        if !alive {
            self.active = None;
            return Ok(());
        }
        if matches!(target, Some(EditTarget::Costs(_))) {
            // A second Esc on a modified costs dialog opens the
            // "Данные были изменены" prompt. «Отмена» discards the dialog
            // edits and closes it cleanly; nothing is applied.
            let (dialog, _) = self.costs_dialog()?.ok_or_else(|| {
                EngineError::NeedsHelp("Редактор аналитики жив, но диалог не найден".into())
            })?;
            let buttons =
                self.find_named_types(&dialog, &[ControlType::Button], &["Отмена", "Cancel"])?;
            let usable: Vec<UIElement> = buttons
                .into_iter()
                .filter(|button| Self::usable(button))
                .collect();
            let cancel = self.unique(usable, "кнопка «Отмена»")?;
            self.click_element(&cancel, "Отмена")?;
            let deadline = Instant::now() + Duration::from_millis(3000);
            while Instant::now() < deadline {
                if self.costs_dialog()?.is_none() {
                    self.allowed_windows.clear();
                    self.selection_query = None;
                    self.active = None;
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(100));
            }
            return Err(EngineError::NeedsHelp(
                "Диалог счетов не закрылся после «Отмена»; повторное нажатие запрещено".into(),
            ));
        }
        let _ = input::escape();
        thread::sleep(Duration::from_millis(250));
        self.active = None;
        Ok(())
    }

    fn expand_editor(&mut self) -> Result<(), EngineError> {
        let Some(active) = self.current_editor() else {
            return Ok(());
        };
        let target = active.target;
        let expanded = active
            .element
            .get_pattern::<UIExpandCollapsePattern>()
            .ok()
            .and_then(|pattern| pattern.expand().ok())
            .is_some();
        if !expanded {
            // A truncated suggestion list exposes "Показать все" — clicking
            // it opens the full selection form (live-proven for bottom rows).
            if let Some(show_all) = self.show_all_element(&active.element)? {
                self.guard_inner()?;
                self.click_element(&show_all, "Показать все")?;
            } else {
                self.focus_element(&active.element, "поле ссылки")?;
                input::tap_key(0x73).map_err(|error| {
                    EngineError::NeedsHelp(format!("F4 не подтверждена: {error}"))
                })?;
            }
            thread::sleep(Duration::from_millis(300));
        }
        {
            let deadline = Instant::now() + Duration::from_millis(2000);
            while Instant::now() < deadline {
                if let Some(window) = self.target_selection_window(target)? {
                    if let Ok(handle) = window.get_native_window_handle() {
                        self.allowed_windows.insert(isize::from(handle));
                    }
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
        Ok(())
    }

    fn costs_open(&mut self) -> Result<bool, EngineError> {
        Ok(self.costs_dialog()?.is_some())
    }

    fn open_costs(&mut self) -> Result<(), EngineError> {
        if let Some((dialog, _)) = self.costs_dialog()? {
            if let Ok(handle) = dialog.get_native_window_handle() {
                self.allowed_windows.insert(isize::from(handle));
            }
            return Ok(());
        }
        let link = self.costs_link()?;
        self.guard_inner()?;
        // A "sleeping" form (no recent input) may reject SetFocus on the
        // hyperlink. Click it first to activate the form; the click alone
        // usually does not open the dialog, but it wakes 1C up so the
        // subsequent focus + Enter works.
        let _ = self.click_element(&link, "Счет затрат");
        if let Some((dialog, _)) = self.costs_dialog()? {
            if let Ok(handle) = dialog.get_native_window_handle() {
                self.allowed_windows.insert(isize::from(handle));
            }
            return Ok(());
        }
        // Proven action: SetFocus + Enter opens the dialog.
        self.focus_element(&link, "Счет затрат")?;
        input::tap_key(0x0D).map_err(|error| {
            EngineError::NeedsHelp(format!("Enter по ссылке счетов не подтверждён: {error}"))
        })?;
        let deadline = Instant::now() + Duration::from_millis(4000);
        while Instant::now() < deadline {
            if let Some((dialog, _)) = self.costs_dialog()? {
                if let Ok(handle) = dialog.get_native_window_handle() {
                    self.allowed_windows.insert(isize::from(handle));
                }
                return Ok(());
            }
            thread::sleep(Duration::from_millis(100));
        }
        let windows: Vec<String> = window::process_windows(self.target.pid)
            .into_iter()
            .map(|(_, title)| title)
            .collect();
        Err(EngineError::NeedsHelp(format!(
            "Диалог счетов не появился; окна процесса: {}",
            windows.join("; ")
        )))
    }

    fn observe_cost(&mut self, field: HeaderField) -> Result<Option<String>, EngineError> {
        match self.cost_editor(field) {
            Ok(element) => Ok(Self::value_of(&element)),
            Err(EngineError::NeedsHelp(_)) => Ok(None),
            Err(other) => Err(other),
        }
    }

    fn wait_cost_schema(&mut self) -> Result<(), EngineError> {
        let deadline = Instant::now() + Duration::from_millis(8000);
        let mut last: Option<Vec<Vec<i32>>> = None;
        let mut stable_since: Option<Instant> = None;
        loop {
            let Some((dialog, _)) = self.costs_dialog()? else {
                return Err(EngineError::NeedsHelp(
                    "Диалог счетов закрылся во время перестройки аналитики".into(),
                ));
            };
            let scope = match dialog.get_control_type() {
                Ok(ControlType::Window) => dialog,
                _ => self
                    .walker
                    .get_parent(&dialog)
                    .unwrap_or_else(|_| dialog.clone()),
            };
            let current: Vec<Vec<i32>> = self
                .cost_editors(&scope)?
                .iter()
                .map(Self::runtime_id)
                .collect();
            if last.as_ref() == Some(&current) {
                if stable_since.is_some_and(|since| since.elapsed() >= Duration::from_millis(300)) {
                    return Ok(());
                }
            } else {
                last = Some(current);
                stable_since = Some(Instant::now());
            }
            if Instant::now() >= deadline {
                return Err(EngineError::NeedsHelp(
                    "Счёт отображается, но состав его аналитики не подтверждён".into(),
                ));
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn close_costs(&mut self) -> Result<(), EngineError> {
        let (dialog, _) = self.costs_dialog()?.ok_or_else(|| {
            EngineError::NeedsHelp("Диалог счетов уже закрыт; результат OK неизвестен".into())
        })?;
        let buttons = self.find_named_types(&dialog, &[ControlType::Button], &["ОК", "OK"])?;
        let usable: Vec<UIElement> = buttons
            .into_iter()
            .filter(|button| Self::usable(button))
            .collect();
        let ok = self.unique(usable, "кнопка ОК аналитики")?;
        self.click_element(&ok, "ОК")?;
        let deadline = Instant::now() + Duration::from_millis(8000);
        loop {
            if self.costs_dialog()?.is_none() {
                let foreground = unsafe { GetForegroundWindow() };
                if foreground.0 as isize == self.target.hwnd {
                    self.allowed_windows.clear();
                    self.selection_query = None;
                    return Ok(());
                }
                if Instant::now() >= deadline {
                    return Err(EngineError::NeedsHelp(
                        "Диалог закрыт, но главное окно не вернуло фокус; проверьте результат ОК"
                            .into(),
                    ));
                }
            } else if Instant::now() >= deadline {
                return Err(EngineError::NeedsHelp(
                    "Диалог счетов не закрылся после ОК; результат неизвестен".into(),
                ));
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn observe_product(&mut self) -> Result<Option<String>, EngineError> {
        let Some((dialog, _)) = self.costs_dialog()? else {
            return Ok(None);
        };
        let scope = match dialog.get_control_type() {
            Ok(ControlType::Window) => dialog,
            _ => self
                .walker
                .get_parent(&dialog)
                .unwrap_or_else(|_| dialog.clone()),
        };
        let elements = self.find_named_types(
            &scope,
            &[ControlType::Edit, ControlType::ComboBox],
            &["Продукция:", "Продукция"],
        )?;
        let usable: Vec<UIElement> = elements
            .into_iter()
            .filter(|element| Self::usable(element))
            .collect();
        if usable.is_empty() {
            return Ok(None);
        }
        let element = self.unique(usable, "поле «Продукция»")?;
        let value = Self::value_of(&element).ok_or_else(|| {
            EngineError::NeedsHelp("Не прочитано поле «Продукция»; ввод отменён".into())
        })?;
        Ok(Some(value))
    }
}

impl UiaScreen {
    /// Diagnostic read of the current form for the CLI (`engine` command).
    pub fn debug_form(&self) -> Result<Option<FormState>, EngineError> {
        let Some((id, scope)) = self.form_scope()? else {
            return Ok(None);
        };
        Ok(Some(FormState {
            id,
            header: self.read_header(&scope)?,
            rows: self.rows_state(&scope)?,
        }))
    }

    pub fn debug_full_form(&mut self) -> Result<Option<FormState>, EngineError> {
        self.read_full_form()
    }

    /// The suggestion list is a separate small Window adjacent to the
    /// editor (live header find: [1587,167..1911,257]). The main form window
    /// is excluded by size. Rows may open below or above the field.
    fn popup_roots(&self) -> Result<Vec<UIElement>, EngineError> {
        let mut roots = vec![self.root.clone()];
        // Process-window enumeration (EnumWindows, ~20-50ms) catches popup
        // windows that are separate top-level HWNDs. Live-proven for Costs
        // pickers AND for cell name suggestions at the bottom of a long
        // table: the suggestion list opens as its own window when the
        // editor is near the lower edge (row 23+ trap).
        if self.active.is_some() {
            if let Some((dialog, _)) = self.costs_dialog()? {
                roots.push(dialog);
            }
            for (hwnd, _) in window::process_windows(self.target.pid) {
                if hwnd == self.target.hwnd {
                    continue;
                }
                if let Ok(element) = self
                    .automation
                    .element_from_handle(Handle::from(HWND(hwnd as _)))
                {
                    roots.push(element);
                }
            }
        }
        Ok(roots)
    }

    fn popup_windows(&self, editor: [i32; 4]) -> Result<Vec<UIElement>, EngineError> {
        let mut windows = Vec::new();
        for root in self.popup_roots()? {
            // A separate-HWND suggestion popup IS the root, not a descendant.
            // find_types would miss it — check the root itself.
            if root
                .get_control_type()
                .is_ok_and(|control| control == ControlType::Window)
            {
                windows.push(root.clone());
            }
            windows.extend(self.find_types(&root, &[ControlType::Window])?);
        }
        let mut seen = std::collections::HashSet::new();
        let mut result = Vec::new();
        for window in windows {
            if !seen.insert(Self::runtime_id(&window)) {
                continue;
            }
            let Ok(rect) = window.get_bounding_rectangle() else {
                continue;
            };
            let (left, top, right, bottom) = (
                rect.get_left(),
                rect.get_top(),
                rect.get_right(),
                rect.get_bottom(),
            );
            let width = right - left;
            let height = bottom - top;
            if !(80..=1200).contains(&width) || !(20..=700).contains(&height) {
                continue;
            }
            let below = top >= editor[3] - 8 && top <= editor[3] + 80;
            let above = bottom <= editor[1] + 8 && bottom >= editor[1] - 80;
            let overlaps = left <= editor[2] + 160 && right >= editor[0] - 160;
            if (below || above) && overlaps {
                result.push(window);
            }
        }
        Ok(result)
    }

    /// Passive diagnostic: every Custom cell in the form scope with its
    /// decoded key and rectangle, plus the current row grouping.
    pub fn debug_table(&self) -> Result<serde_json::Value, EngineError> {
        let Some((form_id, scope)) = self.form_scope()? else {
            return Ok(serde_json::json!({ "form": null }));
        };
        let customs = self.find_types(
            &scope,
            &[
                ControlType::Custom,
                ControlType::Edit,
                ControlType::ComboBox,
                ControlType::Text,
                ControlType::DataItem,
            ],
        )?;
        let mut cells: Vec<serde_json::Value> = Vec::new();
        for element in customs {
            let Ok(rect) = element.get_bounding_rectangle() else {
                continue;
            };
            let height = rect.get_height();
            let width = rect.get_width();
            if !(10..=60).contains(&height) || width < 10 {
                continue;
            }
            let name = normalized_text(&element.get_name().unwrap_or_default());
            let (key, value) = Self::decode_cell(&name);
            cells.push(serde_json::json!({
                "type": format!("{:?}", element.get_control_type().unwrap_or(ControlType::Pane)),
                "name": name,
                "key": key.map(|key| key.key()),
                "value": value,
                "rect": [rect.get_left(), rect.get_top(), rect.get_right(), rect.get_bottom()],
                "height": height,
                "width": width,
            }));
            if cells.len() >= 400 {
                break;
            }
        }
        cells.sort_by_key(|cell| {
            let rect = &cell["rect"];
            (
                rect[1].as_i64().unwrap_or(0),
                rect[0].as_i64().unwrap_or(0),
            )
        });
        let rows: Vec<serde_json::Value> = self
            .table_rows(&scope)?
            .into_iter()
            .map(|row| {
                serde_json::json!(
                    row.into_iter()
                        .map(|(key, value, _)| serde_json::json!({
                            "key": key.key(),
                            "value": value,
                        }))
                        .collect::<Vec<_>>()
                )
            })
            .collect();
        Ok(serde_json::json!({
            "form": form_id,
            "cells": cells,
            "rows": rows,
        }))
    }

    /// Passive diagnostic: the materials table's grid/table patterns.
    fn scroll_state(element: &UIElement) -> serde_json::Value {
        match element.get_pattern::<UIScrollPattern>() {
            Ok(pattern) => serde_json::json!({
                "available": true,
                "vertical_percent": pattern.get_vertical_scroll_percent().ok(),
                "vertical_view": pattern.get_vertical_view_size().ok(),
                "vertical_scrollable": pattern.is_vertically_scrollable().ok(),
            }),
            Err(_) => serde_json::json!({ "available": false }),
        }
    }

    pub fn debug_grid(&self) -> Result<serde_json::Value, EngineError> {
        let Some((form_id, scope)) = self.form_scope()? else {
            return Ok(serde_json::json!({ "form": null }));
        };
        let Some(table) = self.table_control(&scope)? else {
            return Ok(serde_json::json!({ "form": form_id, "table": null }));
        };
        let tables: Vec<serde_json::Value> = self
            .find_types(&scope, &[ControlType::Table, ControlType::DataGrid])?
            .into_iter()
            .map(|table| {
                let grid = table.get_pattern::<UIGridPattern>().ok();
                let headers = table
                    .get_pattern::<UITablePattern>()
                    .ok()
                    .map(|pattern| match pattern.get_column_headers() {
                        Ok(headers) => headers
                            .into_iter()
                            .map(|header| header.get_name().unwrap_or_default())
                            .collect::<Vec<_>>(),
                        Err(error) => vec![format!("error: {error}")],
                    });
                serde_json::json!({
                    "type": format!("{:?}", table.get_control_type().unwrap_or(ControlType::Pane)),
                    "name": table.get_name().unwrap_or_default(),
                    "rect": table.get_bounding_rectangle().ok().map(|rect| [
                        rect.get_left(), rect.get_top(), rect.get_right(), rect.get_bottom()
                    ]),
                    "has_grid": grid.is_some(),
                    "rows": grid.as_ref().and_then(|grid| grid.get_row_count().ok()),
                    "columns": grid.as_ref().and_then(|grid| grid.get_column_count().ok()),
                    "headers": headers,
                })
            })
            .collect();
        let mut row_ancestors: Vec<serde_json::Value> = Vec::new();
        if let Some(anchor) = self
            .find_types(&scope, &[ControlType::Custom])?
            .into_iter()
            .find(|cell| {
                cell.get_name()
                    .map(|name| Regex::new(r"^\d+\s+N$").unwrap().is_match(name.trim()))
                    .unwrap_or(false)
            })
        {
            let root_id = Self::runtime_id(&self.root);
            let mut current = anchor;
            for _ in 0..8 {
                row_ancestors.push(serde_json::json!({
                    "type": format!("{:?}", current.get_control_type().unwrap_or(ControlType::Pane)),
                    "name": current.get_name().unwrap_or_default(),
                    "rect": current.get_bounding_rectangle().ok().map(|rect| [
                        rect.get_left(), rect.get_top(), rect.get_right(), rect.get_bottom()
                    ]),
                    "scroll": Self::scroll_state(&current),
                }));
                if Self::runtime_id(&current) == root_id {
                    break;
                }
                match self.walker.get_parent(&current) {
                    Ok(parent) => current = parent,
                    Err(_) => break,
                }
            }
        }
        let table_rect = Self::rect(&table).ok();
        let headers: Vec<serde_json::Value> = match table.get_pattern::<UITablePattern>() {
            Ok(pattern) => pattern
                .get_column_headers()
                .unwrap_or_default()
                .into_iter()
                .enumerate()
                .map(|(index, header)| {
                    serde_json::json!({
                        "index": index,
                        "name": header.get_name().unwrap_or_default(),
                        "rect": header.get_bounding_rectangle().ok().map(|rect| [
                            rect.get_left(), rect.get_top(), rect.get_right(), rect.get_bottom()
                        ]),
                    })
                })
                .collect(),
            Err(error) => vec![serde_json::json!({ "error": error.to_string() })],
        };
        let grid = table.get_pattern::<UIGridPattern>().ok();
        let rows = grid
            .as_ref()
            .and_then(|grid| grid.get_row_count().ok())
            .unwrap_or(0);
        let columns = grid
            .as_ref()
            .and_then(|grid| grid.get_column_count().ok())
            .unwrap_or(0);
        let mut items: Vec<serde_json::Value> = Vec::new();
        if let Some(grid) = grid.as_ref() {
            for row in 0..rows.min(3) {
                for column in 0..columns.min(20) {
                    let Ok(item) = grid.get_item(row, column) else {
                        continue;
                    };
                    items.push(serde_json::json!({
                        "row": row,
                        "column": column,
                        "name": item.get_name().unwrap_or_default(),
                        "rect": item.get_bounding_rectangle().ok().map(|rect| [
                            rect.get_left(), rect.get_top(), rect.get_right(), rect.get_bottom()
                        ]),
                        "type": format!("{:?}", item.get_control_type().unwrap_or(ControlType::Pane)),
                    }));
                }
            }
        }
        Ok(serde_json::json!({
            "form": form_id,
            "table_rect": table_rect,
            "scroll": Self::scroll_state(&table),
            "has_grid": grid.is_some(),
            "rows": rows,
            "columns": columns,
            "headers": headers,
            "items": items,
            "tables": tables,
            "row_ancestors": row_ancestors,
        }))
    }

    /// Try the UIA ScrollPattern on the table itself. Returns `false` when
    /// the live 1C build does not expose it (the wheel is the fallback).
    fn set_table_scroll_percent(
        &self,
        table: &UIElement,
        percent: f64,
    ) -> Result<bool, EngineError> {
        let Ok(pattern) = table.get_pattern::<UIScrollPattern>() else {
            return Ok(false);
        };
        if !pattern.is_vertically_scrollable().unwrap_or(false) {
            return Ok(false);
        }
        Ok(pattern.set_scroll_percent(-1.0, percent).is_ok())
    }

    /// Wheel scroll at the table center. A wheel turn changes no document
    /// data, so it is safe to repeat; the cursor must still land on the
    /// table. Guard runs here because this is an OS input.
    fn table_wheel(&mut self, table: &UIElement, notches: i32) -> Result<(), EngineError> {
        let rect = table.get_bounding_rectangle().map_err(|error| {
            EngineError::NeedsHelp(format!("Не прочитана таблица материалов: {error}"))
        })?;
        let x = (rect.get_left() + rect.get_right()) / 2;
        let y = (rect.get_top() + rect.get_bottom()) / 2;
        self.guard_inner()?;
        input::wheel_at(x, y, notches).map_err(|error| {
            EngineError::NeedsHelp(format!("Прокрутка таблицы не подтверждена: {error}"))
        })
    }

    /// Click + focus the header comment field. Moving the focus out of the
    /// table commits the open cell (1C auto-commits on focus loss) and
    /// closes every table editor.
    fn focus_comment_field(&mut self) -> Result<(), EngineError> {
        let comment = self.comment_editor()?;
        self.click_element(&comment, "Комментарий")?;
        self.focus_element(&comment, "Комментарий")?;
        self.active = None;
        Ok(())
    }

    /// New 1C builds hide the table's ScrollPattern and pin the current row
    /// into view, which makes the wheel snap back. Focus the table (or, if
    /// it refuses focus, the name cell of the first visible row) and jump
    /// with the keyboard (Ctrl+Home / Ctrl+End): the current row moves off
    /// the pin and the table scrolls. Navigation only — no document data
    /// changes — but it is still an input, so the guard runs.
    fn keyboard_scroll(
        &mut self,
        table: &UIElement,
        rows: &[Option<Vec<(CellKey, String, UIElement)>>],
        first: usize,
        missing: usize,
    ) -> Result<bool, EngineError> {
        self.guard_inner()?;
        if std::env::var("TMZ_SCROLL_DEBUG").is_ok() {
            match self.automation.get_focused_element() {
                Ok(focused) => eprintln!(
                    "[scroll] focus=[{:?}] name={:?} table_focus={:?}",
                    focused.get_control_type().map(|kind| format!("{kind:?}")),
                    focused.get_name(),
                    table.has_keyboard_focus()
                ),
                Err(error) => eprintln!("[scroll] focus error: {error}"),
            }
        }
        let mut focused = table.set_focus().is_ok();
        if !focused {
            if let Some(cells) = rows.get(first).and_then(|row| row.as_ref()) {
                let anchor = cells
                    .iter()
                    .find(|(key, _, _)| *key == CellKey::Name)
                    .or_else(|| cells.first());
                if let Some((_, _, element)) = anchor {
                    focused = element.set_focus().is_ok();
                }
            }
        }
        if !focused {
            return Ok(false);
        }
        thread::sleep(Duration::from_millis(30));
        input::table_jump(missing < first)
            .map_err(|error| {
                EngineError::NeedsHelp(format!("Навигация по таблице не подтверждена: {error}"))
            })
            .map(|_| true)
    }

    fn table_control(&self, scope: &UIElement) -> Result<Option<UIElement>, EngineError> {
        let tables = self.find_types(scope, &[ControlType::Table, ControlType::DataGrid])?;
        let mut best: Option<(i64, UIElement)> = None;
        for table in tables {
            let Ok(rect) = table.get_cached_bounding_rectangle() else {
                continue;
            };
            let area = rect.get_width() as i64 * rect.get_height() as i64;
            if area <= 0 {
                continue;
            }
            if best
                .as_ref()
                .map(|(best_area, _)| area > *best_area)
                .unwrap_or(true)
            {
                best = Some((area, table));
            }
        }
        Ok(best.map(|(_, table)| table))
    }

    fn costs_link(&self) -> Result<UIElement, EngineError> {
        let (_, scope) = self
            .form_scope()?
            .ok_or_else(|| EngineError::NeedsHelp("Нет формы создания для диалога счетов".into()))?;
        let links = self.find_types(&scope, &[ControlType::Hyperlink])?;
        let matching: Vec<UIElement> = links
            .into_iter()
            .filter(|link| {
                let name = normalized_label(&link.get_name().unwrap_or_default());
                name.starts_with("счет затрат")
                    || name.starts_with("счёт затрат")
                    || name.starts_with("счета затрат")
            })
            .collect();
        self.unique(matching, "ссылка счетов затрат")
    }

    /// The 1C "unsaved changes" prompt is a top-level window of the same
    /// process; the engine must never answer it (Да would save).
    fn save_prompt_window(&self) -> Result<Option<UIElement>, EngineError> {
        for (hwnd, _) in window::process_windows(self.target.pid) {
            if hwnd == self.target.hwnd {
                continue;
            }
            let Ok(element) = self
                .automation
                .element_from_handle(Handle::from(HWND(hwnd as _)))
            else {
                continue;
            };
            let texts = self.find_types(&element, &[ControlType::Text])?;
            if texts
                .iter()
                .any(|text| {
                    text.get_name()
                        .map(|name| name.contains("Данные были изменены"))
                        .unwrap_or(false)
                })
            {
                return Ok(Some(element));
            }
        }
        Ok(None)
    }

    /// Supervised probe: open the costs dialog with exactly one action and
    /// leave it open on success. Never clicks OK.
    pub fn debug_open_costs(&mut self, action: &str) -> Result<serde_json::Value, EngineError> {
        if let Some((dialog, title)) = self.costs_dialog()? {
            return Ok(serde_json::json!({
                "opened": true,
                "already": true,
                "title": title,
                "hwnd": dialog.get_native_window_handle().ok().map(isize::from),
            }));
        }
        let link = self.costs_link()?;
        self.guard_inner()?;
        match action {
            "enter" => {
                self.focus_element(&link, "Счет затрат")?;
                input::tap_key(0x0D).map_err(|error| {
                    EngineError::NeedsHelp(format!("Enter не подтверждён: {error}"))
                })?;
            }
            "invoke" => {
                link.get_pattern::<UIInvokePattern>()
                    .map_err(|error| {
                        EngineError::NeedsHelp(format!("Invoke недоступен: {error}"))
                    })?
                    .invoke()
                    .map_err(|error| {
                        EngineError::NeedsHelp(format!("Invoke не подтверждён: {error}"))
                    })?;
            }
            _ => self.click_element(&link, "Счет затрат")?,
        }
        let deadline = Instant::now() + Duration::from_millis(4000);
        while Instant::now() < deadline {
            if let Some((dialog, title)) = self.costs_dialog()? {
                if let Ok(handle) = dialog.get_native_window_handle() {
                    self.allowed_windows.insert(isize::from(handle));
                }
                return Ok(serde_json::json!({
                    "opened": true,
                    "action": action,
                    "title": title,
                    "hwnd": dialog.get_native_window_handle().ok().map(isize::from),
                }));
            }
            thread::sleep(Duration::from_millis(100));
        }
        let windows: Vec<String> = window::process_windows(self.target.pid)
            .into_iter()
            .map(|(_, title)| title)
            .collect();
        Ok(serde_json::json!({
            "opened": false,
            "action": action,
            "windows": windows,
        }))
    }

    /// Supervised diagnostic: open the costs dialog, fill the debit inline
    /// (schema rebuild), focus the field, press F4 and dump every control
    /// of the picker window(s). Closes the picker with one Esc and the
    /// dialog with «Отмена» (no changes applied).
    pub fn debug_picker(&mut self, field: HeaderField) -> Result<serde_json::Value, EngineError> {
        if self.costs_dialog()?.is_none() {
            let link = self.costs_link()?;
            self.guard_inner()?;
            self.focus_element(&link, "Счет затрат")?;
            input::tap_key(0x0D).map_err(|error| {
                EngineError::NeedsHelp(format!("Enter не подтверждён: {error}"))
            })?;
            let deadline = Instant::now() + Duration::from_millis(4000);
            let mut opened = false;
            while Instant::now() < deadline {
                if self.costs_dialog()?.is_some() {
                    opened = true;
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
            if !opened {
                return Err(EngineError::NeedsHelp("Диалог счетов не открылся".into()));
            }
        }
        if let Some((dialog, _)) = self.costs_dialog()? {
            if let Ok(handle) = dialog.get_native_window_handle() {
                self.allowed_windows.insert(isize::from(handle));
            }
        }
        let mut debit_note = serde_json::Value::Null;
        if field != HeaderField::Debit {
            let current = self.observe_cost(HeaderField::Debit)?;
            if current.as_deref() != Some("20.01") {
                self.open_editor(EditTarget::Costs(HeaderField::Debit))?;
                self.replace_editor_text("2001")?;
                thread::sleep(Duration::from_millis(700));
                let candidates = self.observe_candidates()?;
                let matched = candidates
                    .iter()
                    .find(|candidate| reference_choice_matches(&candidate.name, "20.01"))
                    .cloned();
                match matched {
                    Some(candidate) => {
                        self.click_candidate(&candidate)?;
                        debit_note = serde_json::json!({ "clicked": candidate.name });
                    }
                    None => {
                        debit_note = serde_json::json!({
                            "clicked": null,
                            "candidates": candidates.iter().map(|c| c.name.clone()).take(12).collect::<Vec<_>>(),
                        });
                    }
                }
                thread::sleep(Duration::from_millis(500));
                let _ = self.wait_cost_schema()?;
            }
        }
        let editor = self.cost_editor(field)?;
        self.click_element(&editor, field.label())?;
        self.focus_element(&editor, field.label())?;
        input::tap_key(0x73)
            .map_err(|error| EngineError::NeedsHelp(format!("F4 не подтверждена: {error}")))?;
        thread::sleep(Duration::from_millis(1500));
        let mut windows = Vec::new();
        for (hwnd, title) in window::process_windows(self.target.pid) {
            if hwnd == self.target.hwnd || costs_dialog_title(&title) {
                continue;
            }
            let Ok(element) = self
                .automation
                .element_from_handle(Handle::from(HWND(hwnd as _)))
            else {
                continue;
            };
            let items = self.selection_items(&element).unwrap_or_default();
            let mut controls = Vec::new();
            for control in self
                .find_types(
                    &element,
                    &[
                        ControlType::Edit,
                        ControlType::ComboBox,
                        ControlType::Button,
                    ],
                )
                .unwrap_or_default()
                .into_iter()
                .filter(|control| Self::usable(control))
                .take(24)
            {
                controls.push(serde_json::json!({
                    "type": format!("{:?}", control.get_control_type().unwrap_or(ControlType::Custom)),
                    "name": control.get_name().unwrap_or_default(),
                    "value": Self::value_of(&control),
                    "rect": Self::rect(&control).ok(),
                }));
            }
            let names: Vec<String> = items
                .iter()
                .take(20)
                .map(|(element, _)| element.get_name().unwrap_or_default())
                .collect();
            windows.push(serde_json::json!({
                "hwnd": hwnd,
                "title": title,
                "items": items.len(),
                "first": names,
                "controls": controls,
                "search_edit": self.selection_search_edit(&element).ok().flatten().and_then(|edit| {
                    Some(serde_json::json!({
                        "name": edit.get_name().unwrap_or_default(),
                        "value": Self::value_of(&edit),
                        "rect": Self::rect(&edit).ok(),
                    }))
                }),
            }));
        }
        let found = self.cost_selection_window(field)?;
        let found_json = found.as_ref().map(|window| {
            serde_json::json!({
                "hwnd": window.get_native_window_handle().ok().map(isize::from),
            })
        });
        let mut picker_closed = false;
        let mut dialog_closed = false;
        let mut close_error = None;
        if found.is_some() {
            let _ = input::escape();
            thread::sleep(Duration::from_millis(300));
            picker_closed = self.cost_selection_window(field)?.is_none();
        }
        if let Some((dialog, _)) = self.costs_dialog()? {
            let buttons =
                self.find_named_types(&dialog, &[ControlType::Button], &["Отмена", "Cancel"])?;
            let usable: Vec<UIElement> = buttons
                .into_iter()
                .filter(|button| Self::usable(button))
                .collect();
            match self.unique(usable, "кнопка «Отмена»") {
                Ok(cancel) => {
                    self.click_element(&cancel, "Отмена")?;
                    let deadline = Instant::now() + Duration::from_millis(3000);
                    while Instant::now() < deadline {
                        if self.costs_dialog()?.is_none() {
                            dialog_closed = true;
                            self.allowed_windows.clear();
                            break;
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                }
                Err(error) => close_error = Some(error.to_string()),
            }
        } else {
            dialog_closed = true;
        }
        Ok(serde_json::json!({
            "field": field.key(),
            "debit": debit_note,
            "windows": windows,
            "found": found_json,
            "picker_closed": picker_closed,
            "dialog_closed": dialog_closed,
            "close_error": close_error,
        }))
    }

    fn costs_controls(&self, scope: &UIElement) -> Result<Vec<serde_json::Value>, EngineError> {
        let controls = self.find_types(
            scope,
            &[
                ControlType::Edit,
                ControlType::ComboBox,
                ControlType::Text,
                ControlType::Button,
                ControlType::CheckBox,
                ControlType::Hyperlink,
            ],
        )?;
        Ok(controls
            .into_iter()
            .filter(|element| Self::usable(element))
            .take(100)
            .map(|control| {
                serde_json::json!({
                    "type": format!("{:?}", control.get_control_type().unwrap_or(ControlType::Custom)),
                    "name": control.get_name().unwrap_or_default(),
                    "value": Self::value_of(&control),
                    "focused": control.has_keyboard_focus().unwrap_or(false),
                    "rect": Self::rect(&control).ok(),
                })
            })
            .collect())
    }

    /// Passive read of an already open costs dialog. Never opens or closes it.
    pub fn debug_costs_current(&mut self) -> Result<serde_json::Value, EngineError> {
        let Some((dialog, title)) = self.costs_dialog()? else {
            return Ok(serde_json::json!({ "open": false }));
        };
        let scope = match dialog.get_control_type() {
            Ok(ControlType::Window) => dialog.clone(),
            _ => self.walker.get_parent(&dialog).unwrap_or(dialog.clone()),
        };
        let controls = self.costs_controls(&scope)?;
        Ok(serde_json::json!({
            "open": true,
            "title": title,
            "rect": Self::rect(&dialog).ok(),
            "hwnd": dialog.get_native_window_handle().ok().map(isize::from),
            "controls": controls,
        }))
    }

    /// Supervised diagnostic: open the costs dialog from the "Счет затрат"
    /// hyperlink, dump its controls, close it with Esc (never OK, no writes).
    pub fn debug_costs(&mut self) -> Result<serde_json::Value, EngineError> {
        let (_, scope) = self
            .form_scope()?
            .ok_or_else(|| EngineError::NeedsHelp("Нет формы создания для диалога счетов".into()))?;
        let links = self.find_types(&scope, &[ControlType::Hyperlink])?;
        let matching: Vec<UIElement> = links
            .into_iter()
            .filter(|link| {
                let name = normalized_label(&link.get_name().unwrap_or_default());
                name.starts_with("счет затрат")
                    || name.starts_with("счёт затрат")
                    || name.starts_with("счета затрат")
            })
            .collect();
        let link = self.unique(matching, "ссылка счетов затрат")?;
        let link_name = link.get_name().unwrap_or_default();
        let link_rect = Self::rect(&link)?;
        self.guard_inner()?;
        let mut opened_by = "invoke";
        let invoked = link
            .get_pattern::<UIInvokePattern>()
            .ok()
            .and_then(|pattern| pattern.invoke().ok())
            .is_some();
        if !invoked {
            self.click_element(&link, "Счет затрат")?;
            opened_by = "click";
        }
        let deadline = Instant::now() + Duration::from_millis(4000);
        let mut found = None;
        while Instant::now() < deadline {
            if let Some(dialog) = self.costs_dialog()? {
                found = Some(dialog);
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        let Some((dialog, dialog_title)) = found else {
            let windows: Vec<String> = window::process_windows(self.target.pid)
                .into_iter()
                .map(|(_, title)| title)
                .collect();
            return Err(EngineError::NeedsHelp(format!(
                "Диалог счетов не появился после {opened_by}; окна процесса: {}",
                windows.join("; ")
            )));
        };
        let dialog_rect = Self::rect(&dialog)?;
        let dialog_hwnd = dialog
            .get_native_window_handle()
            .ok()
            .map(|handle| isize::from(handle));
        let dialog_scope = match dialog.get_control_type().ok() {
            Some(ControlType::Window) => dialog.clone(),
            _ => self.walker.get_parent(&dialog).unwrap_or(dialog.clone()),
        };
        let ok_buttons =
            self.find_named_types(&dialog_scope, &[ControlType::Button], &["ОК", "OK"])?;
        let entries = self.costs_controls(&dialog_scope)?;
        let foreground = unsafe { GetForegroundWindow() };
        let foreground_title = window::window_title(foreground);
        let close_allowed = dialog_hwnd
            .map(|hwnd| foreground.0 as isize == hwnd)
            .unwrap_or_else(|| costs_dialog_title(&foreground_title));
        let mut closed = false;
        let mut close_error = None;
        if close_allowed {
            match input::escape() {
                Ok(()) => {
                    let deadline = Instant::now() + Duration::from_millis(2000);
                    while Instant::now() < deadline {
                        if self.costs_dialog()?.is_none() {
                            closed = true;
                            break;
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                    if !closed {
                        close_error = Some(
                            "Esc отправлен, диалог ещё виден; повторное нажатие запрещено".into(),
                        );
                    }
                }
                Err(error) => close_error = Some(error),
            }
        } else {
            close_error = Some(format!("диалог не в фокусе: {foreground_title}"));
        }
        Ok(serde_json::json!({
            "link": { "name": link_name, "rect": link_rect, "opened_by": opened_by },
            "dialog": {
                "title": dialog_title,
                "rect": dialog_rect,
                "hwnd": dialog_hwnd,
                "ok_buttons": ok_buttons.len(),
            },
            "controls": entries,
            "closed": closed,
            "close_error": close_error,
            "foreground": foreground_title,
        }))
    }

    /// Bring the window that owns the current step to the foreground: the
    /// costs dialog when it is open, otherwise the main 1C window.
    pub fn activate_current(&self) -> Result<(), String> {
        if let Ok(Some((dialog, _))) = self.costs_dialog() {
            if let Ok(handle) = dialog.get_native_window_handle() {
                return window::activate(isize::from(handle));
            }
        }
        window::activate(self.target.hwnd)
    }

    fn costs_dialog(&self) -> Result<Option<(UIElement, String)>, EngineError> {
        let elements = self.find_types(&self.root, &[ControlType::Window, ControlType::Pane])?;
        let mut candidates = Vec::new();
        for element in elements {
            let name = element.get_name().unwrap_or_default();
            if costs_dialog_title(&name) {
                candidates.push((element, name));
            }
        }
        for (element, name) in &candidates {
            let scope = match element.get_control_type().ok() {
                Some(ControlType::Window) => element.clone(),
                _ => self.walker.get_parent(element).unwrap_or_else(|_| element.clone()),
            };
            let has_ok = self
                .find_named_types(&scope, &[ControlType::Button], &["ОК", "OK"])
                .map(|buttons| !buttons.is_empty())
                .unwrap_or(false);
            if has_ok {
                return Ok(Some((element.clone(), name.clone())));
            }
        }
        if let Some((element, name)) = candidates.into_iter().next() {
            return Ok(Some((element, name)));
        }
        for (hwnd, title) in window::process_windows(self.target.pid) {
            if costs_dialog_title(&title) {
                if let Ok(element) = self
                    .automation
                    .element_from_handle(Handle::from(HWND(hwnd as _)))
                {
                    return Ok(Some((element, title)));
                }
            }
        }
        Ok(None)
    }

    /// Read-only diagnostics for the CLI: is the journal/list visible?
    pub fn debug_navigation(&mut self) -> Result<serde_json::Value, EngineError> {
        let form = self.form_scope()?.is_some();
        let journal = self.journal_ready()?;
        let materials_command = self.materials_command_ready()?;
        let existing_document = self.existing_document_open()?;
        Ok(serde_json::json!({
            "form": form,
            "journal": journal,
            "materials_command": materials_command,
            "existing_document": existing_document,
        }))
    }

    /// Supervised diagnostic: reproduce the engine's cell reference flow and
    /// dump the suggestion surface. With `select`, click the exact match,
    /// commit, and read the row back.
    pub fn debug_cell_suggest(
        &mut self,
        row: usize,
        key: CellKey,
        query: &str,
        select: bool,
        enter: bool,
        down: bool,
    ) -> Result<serde_json::Value, EngineError> {
        let Some((_, scope)) = self.form_scope()? else {
            return Ok(serde_json::json!({ "form": null }));
        };
        let (cell, cell_rect) = self.cell_element(row, key)?;
        let before = self.rows_state(&scope)?;
        let kind = self.open_editor(EditTarget::Cell { row, key })?;
        let typed = self.replace_editor_text(query);
        thread::sleep(Duration::from_millis(1200));
        let editor_rect = self.current_editor().map(|state| state.rect);
        let candidates = self.observe_candidates().unwrap_or_default();
        let matched_preview: Vec<Candidate> = candidates
            .iter()
            .filter(|candidate| reference_choice_matches(&candidate.name, query))
            .cloned()
            .collect();
        let mut hits: Vec<serde_json::Value> = Vec::new();
        if let Some(candidate) = matched_preview.first() {
            let (left, top, right, bottom) = (
                candidate.rect[0],
                candidate.rect[1],
                candidate.rect[2],
                candidate.rect[3],
            );
            for (label, fx, fy) in [("center", 5, 5), ("left", 2, 5), ("right", 8, 5)] {
                let x = left + (right - left) * fx / 10;
                let y = top + (bottom - top) * fy / 10;
                let Ok(hit) = self.automation.element_from_point(Point::new(x, y)) else {
                    continue;
                };
                let mut chain = Vec::new();
                let mut current = hit;
                for _ in 0..8 {
                    let rect = current.get_bounding_rectangle().ok();
                    chain.push(serde_json::json!({
                        "type": format!("{:?}", current.get_control_type().unwrap_or(ControlType::Pane)),
                        "name": current.get_name().unwrap_or_default(),
                        "runtime_id": Self::runtime_id(&current),
                        "rect": rect.map(|rect| [rect.get_left(), rect.get_top(), rect.get_right(), rect.get_bottom()]),
                    }));
                    if Self::runtime_id(&current) == candidate.runtime_id {
                        break;
                    }
                    match self.walker.get_parent(&current) {
                        Ok(parent) => current = parent,
                        Err(_) => break,
                    }
                }
                hits.push(serde_json::json!({
                    "point": [x, y],
                    "label": label,
                    "chain": chain,
                }));
            }
        }
        let mut elements: Vec<serde_json::Value> = Vec::new();
        let mut popups = editor_rect
            .map(|rect| self.popup_windows(rect))
            .transpose()?
            .unwrap_or_default();
        if popups.is_empty() {
            if let Some(rect) = editor_rect {
                let found = self.find_types(
                    &self.root,
                    &[
                        ControlType::Custom,
                        ControlType::ListItem,
                        ControlType::Text,
                        ControlType::DataItem,
                    ],
                )?;
                for element in found {
                    let Ok(rect2) = element.get_bounding_rectangle() else {
                        continue;
                    };
                    if rect2.get_top() < rect[1] - 50
                        || rect2.get_top() > rect[3] + 700
                        || (rect2.get_left() - rect[0]).abs() > 900
                    {
                        continue;
                    }
                    elements.push(serde_json::json!({
                        "type": format!("{:?}", element.get_control_type().unwrap_or(ControlType::Pane)),
                        "name": element.get_name().unwrap_or_default(),
                        "rect": [rect2.get_left(), rect2.get_top(), rect2.get_right(), rect2.get_bottom()],
                        "height": rect2.get_height(),
                        "width": rect2.get_width(),
                    }));
                }
            }
        } else {
            for popup in popups.drain(..) {
                for element in self.find_types(
                    &popup,
                    &[
                        ControlType::Custom,
                        ControlType::ListItem,
                        ControlType::Text,
                        ControlType::DataItem,
                    ],
                )? {
                    let Ok(rect) = element.get_bounding_rectangle() else {
                        continue;
                    };
                    elements.push(serde_json::json!({
                        "type": format!("{:?}", element.get_control_type().unwrap_or(ControlType::Pane)),
                        "name": element.get_name().unwrap_or_default(),
                        "rect": [rect.get_left(), rect.get_top(), rect.get_right(), rect.get_bottom()],
                        "height": rect.get_height(),
                        "width": rect.get_width(),
                    }));
                }
            }
        }
        let matched: Vec<Candidate> = candidates
            .iter()
            .filter(|candidate| reference_choice_matches(&candidate.name, query))
            .cloned()
            .collect();
        let mut selected = serde_json::Value::Null;
        let mut after = serde_json::Value::Null;
        if enter && matched.len() == 1 {
            if down {
                input::tap_key(0x28).map_err(|error| {
                    EngineError::NeedsHelp(format!("Down не подтверждена: {error}"))
                })?;
                thread::sleep(Duration::from_millis(250));
            }
            input::tap_key(0x0D).map_err(|error| {
                EngineError::NeedsHelp(format!("Enter не подтверждена: {error}"))
            })?;
            thread::sleep(Duration::from_millis(300));
            let after_enter = self
                .current_editor()
                .and_then(|active| self.editor_state(&active.element).ok())
                .and_then(|state| state.value);
            input::commit_tab().map_err(|error| {
                EngineError::NeedsHelp(format!("Tab не подтверждена: {error}"))
            })?;
            thread::sleep(Duration::from_millis(900));
            selected = serde_json::json!({
                "enter": true,
                "tab": true,
                "name": matched[0].name,
                "editor_value_after_enter": after_enter,
            });
            self.active = None;
            after = self
                .rows_state(&scope)?
                .get(row)
                .map(|state| serde_json::json!({
                    "name": state.get(CellKey::Name),
                    "qty": state.get(CellKey::Qty),
                    "unit": state.get(CellKey::Unit),
                    "account": state.get(CellKey::Account),
                }))
                .unwrap_or(serde_json::Value::Null);
        } else if select && matched.len() == 1 {
            let chosen = matched[0].clone();
            self.click_candidate(&chosen)?;
            thread::sleep(Duration::from_millis(600));
            let editor_after = match self.current_editor() {
                Some(active) => Some(self.editor_state(&active.element)?.value),
                None => None,
            };
            let candidates_after = self.observe_candidates().unwrap_or_default();
            let _ = self.commit_editor();
            thread::sleep(Duration::from_millis(400));
            selected = serde_json::json!({
                "name": chosen.name,
                "rect": chosen.rect,
                "editor_value_after_click": editor_after,
                "candidates_after_click": candidates_after.len(),
            });
            after = self
                .rows_state(&scope)?
                .get(row)
                .map(|state| serde_json::json!({
                    "name": state.get(CellKey::Name),
                    "qty": state.get(CellKey::Qty),
                    "unit": state.get(CellKey::Unit),
                    "account": state.get(CellKey::Account),
                }))
                .unwrap_or(serde_json::Value::Null);
        } else {
            let _ = self.discard_editor();
            thread::sleep(Duration::from_millis(150));
        }
        Ok(serde_json::json!({
            "cell": {
                "row": row,
                "key": key.key(),
                "rect": cell_rect,
                "name": cell.get_name().unwrap_or_default(),
            },
            "kind": format!("{kind:?}"),
            "typed": typed.is_ok(),
            "typed_error": typed.err().map(|error| error.to_string()),
            "editor_rect": editor_rect,
            "candidates": candidates.iter().map(|candidate| serde_json::json!({
                "name": candidate.name,
                "rect": candidate.rect,
            })).collect::<Vec<_>>(),
            "hits": hits,
            "matched": matched.iter().map(|candidate| candidate.name.clone()).collect::<Vec<_>>(),
            "elements": elements,
            "selected": selected,
            "before": before.iter().map(|state| serde_json::json!({
                "name": state.get(CellKey::Name),
                "qty": state.get(CellKey::Qty),
                "unit": state.get(CellKey::Unit),
                "account": state.get(CellKey::Account),
            })).collect::<Vec<_>>(),
            "after": after,
        }))
    }

    /// Supervised diagnostic: reproduce the engine's header reference flow
    /// (click field, type query), dump the resulting choice surface with
    /// control types and rectangles, then discard with Esc.
    pub fn debug_header_suggest(
        &mut self,
        field: HeaderField,
        query: &str,
    ) -> Result<serde_json::Value, EngineError> {
        let kind = self.open_editor(EditTarget::Header(field))?;
        let typed = self.replace_editor_text(query);
        thread::sleep(Duration::from_millis(700));
        let editor_rect = self.current_editor().map(|state| state.rect);
        let active = self.current_editor().is_some();
        let raw_custom = self.find_types(&self.root, &[ControlType::Custom])?;
        let raw_custom_detail: Vec<serde_json::Value> = raw_custom
            .iter()
            .filter_map(|element| {
                let rect = element.get_bounding_rectangle().ok()?;
                Some(serde_json::json!({
                    "name": element.get_name().unwrap_or_default(),
                    "rect": [rect.get_left(), rect.get_top(), rect.get_right(), rect.get_bottom()],
                    "height": rect.get_height(),
                    "width": rect.get_width(),
                }))
            })
            .collect();
        let mixed = self.find_types(
            &self.root,
            &[ControlType::Custom, ControlType::ComboBox],
        )?;
        let mixed_custom: Vec<serde_json::Value> = mixed
            .iter()
            .filter(|element| element.get_control_type().ok() == Some(ControlType::Custom))
            .filter_map(|element| {
                let rect = element.get_bounding_rectangle().ok()?;
                Some(serde_json::json!({
                    "name": element.get_name().unwrap_or_default(),
                    "rect": [rect.get_left(), rect.get_top(), rect.get_right(), rect.get_bottom()],
                    "height": rect.get_height(),
                    "width": rect.get_width(),
                }))
            })
            .collect();
        let mut ancestors: Vec<serde_json::Value> = Vec::new();
        if let Some(suggestion) = raw_custom.iter().find(|element| {
            element
                .get_name()
                .map(|name| normalized_text(&name).starts_with(&normalized_text(query)))
                .unwrap_or(false)
        }) {
            let root_id = Self::runtime_id(&self.root);
            let mut current = suggestion.clone();
            for _ in 0..8 {
                let rect = current.get_bounding_rectangle().ok();
                ancestors.push(serde_json::json!({
                    "type": format!("{:?}", current.get_control_type().unwrap_or(ControlType::Pane)),
                    "name": current.get_name().unwrap_or_default(),
                    "rect": rect.map(|rect| [rect.get_left(), rect.get_top(), rect.get_right(), rect.get_bottom()]),
                }));
                if Self::runtime_id(&current) == root_id {
                    break;
                }
                match self.walker.get_parent(&current) {
                    Ok(parent) => current = parent,
                    Err(_) => break,
                }
            }
        }
        let mut strict_runs: Vec<usize> = Vec::new();
        let mut strict: Vec<serde_json::Value> = Vec::new();
        for _ in 0..3 {
            match self.observe_candidates() {
                Ok(candidates) => {
                    strict_runs.push(candidates.len());
                    if !candidates.is_empty() {
                        strict = candidates
                            .into_iter()
                            .map(|candidate| {
                                serde_json::json!({
                                    "name": candidate.name,
                                    "rect": candidate.rect,
                                })
                            })
                            .collect();
                        break;
                    }
                }
                Err(error) => {
                    strict_runs.push(usize::MAX);
                    strict = vec![serde_json::json!({ "error": error.to_string() })];
                    break;
                }
            }
            thread::sleep(Duration::from_millis(120));
        }
        let listing = (|| -> Result<Vec<serde_json::Value>, EngineError> {
            let elements = self.find_types(
                &self.root,
                &[
                    ControlType::Custom,
                    ControlType::ListItem,
                    ControlType::MenuItem,
                    ControlType::Text,
                    ControlType::DataItem,
                    ControlType::Edit,
                    ControlType::ComboBox,
                ],
            )?;
            let mut entries = Vec::new();
            for element in elements {
                if !Self::usable(&element) {
                    continue;
                }
                let Ok(rect) = element.get_bounding_rectangle() else {
                    continue;
                };
                let name = normalized_text(&element.get_name().unwrap_or_default());
                if name.is_empty() {
                    continue;
                }
                if let Some(editor_rect) = editor_rect {
                    if rect.get_bottom() < editor_rect[1] - 800
                        || rect.get_top() > editor_rect[3] + 800
                        || (rect.get_left() - editor_rect[0]).abs() > 1200
                    {
                        continue;
                    }
                }
                let ctype = format!(
                    "{:?}",
                    element.get_control_type().unwrap_or(ControlType::Pane)
                );
                entries.push(serde_json::json!({
                    "type": ctype,
                    "name": name,
                    "rect": [rect.get_left(), rect.get_top(), rect.get_right(), rect.get_bottom()],
                    "height": rect.get_bottom() - rect.get_top(),
                    "width": rect.get_right() - rect.get_left(),
                }));
                if entries.len() >= 150 {
                    break;
                }
            }
            Ok(entries)
        })();
        let _ = self.discard_editor();
        thread::sleep(Duration::from_millis(150));
        let typed_error = typed.err().map(|error| error.to_string());
        let entries = listing?;
        Ok(serde_json::json!({
            "field": field.key(),
            "query": query,
            "kind": format!("{kind:?}"),
            "typed": typed_error.is_none(),
            "typed_error": typed_error,
            "editor_rect": editor_rect,
            "active": active,
            "raw_custom_count": raw_custom_detail.len(),
            "raw_custom": raw_custom_detail,
            "mixed_custom_count": mixed_custom.len(),
            "mixed_custom": mixed_custom,
            "ancestors": ancestors,
            "strict_runs": strict_runs,
            "strict_candidates": strict,
            "elements": entries,
        }))
    }

    /// Supervised diagnostic: expand a header ComboBox via UIA (no click),
    /// list the visible choices, then collapse. Never selects anything.
    pub fn debug_dropdown(&mut self, field: HeaderField) -> Result<serde_json::Value, EngineError> {
        let editor = self.header_editor(field)?;
        let editor_rect = Self::rect(&editor)?;
        let value = Self::value_of(&editor);
        let pattern = editor
            .get_pattern::<UIExpandCollapsePattern>()
            .map_err(|error| {
                EngineError::NeedsHelp(format!(
                    "Поле «{}» не поддерживает раскрытие списка: {error}",
                    field.label()
                ))
            })?;
        let mut opened_by = "pattern";
        if pattern.expand().is_err() {
            self.focus_element(&editor, field.label())?;
            input::tap_key(0x73).map_err(|error| {
                EngineError::NeedsHelp(format!("F4 не подтверждена: {error}"))
            })?;
            opened_by = "f4";
        }
        thread::sleep(Duration::from_millis(500));
        let listing = (|| -> Result<Vec<(i32, i32, String)>, EngineError> {
            let elements = self.find_types(
                &self.root,
                &[
                    ControlType::Custom,
                    ControlType::ListItem,
                    ControlType::MenuItem,
                    ControlType::Text,
                    ControlType::DataItem,
                ],
            )?;
            let mut choices: Vec<(i32, i32, String)> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for element in elements {
                if !Self::usable(&element) {
                    continue;
                }
                let Ok(rect) = element.get_bounding_rectangle() else {
                    continue;
                };
                let top = rect.get_top();
                let bottom = rect.get_bottom();
                if bottom < editor_rect[1] - 400 || top > editor_rect[3] + 800 {
                    continue;
                }
                if (rect.get_left() - editor_rect[0]).abs() > 900 {
                    continue;
                }
                let name = normalized_text(&element.get_name().unwrap_or_default());
                if name.is_empty() || !seen.insert((name.clone(), top)) {
                    continue;
                }
                choices.push((top, rect.get_left(), name));
                if choices.len() >= 80 {
                    break;
                }
            }
            Ok(choices)
        })();
        if opened_by == "f4" {
            let _ = input::escape();
        } else {
            let _ = pattern.collapse();
        }
        thread::sleep(Duration::from_millis(150));
        let mut choices = listing?;
        choices.sort_by_key(|(top, left, _)| (*top, *left));
        let choices: Vec<serde_json::Value> = choices
            .into_iter()
            .map(|(_, _, name)| serde_json::json!(name))
            .collect();
        Ok(serde_json::json!({
            "field": field.key(),
            "opened_by": opened_by,
            "value": value,
            "editor_rect": editor_rect,
            "choices": choices,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_decode_by_label_not_position() {
        // Names captured live on 25.11.2026; the unit column was left of the
        // quantity column, so position-based decoding would be wrong.
        assert_eq!(
            UiaScreen::decode_cell("1,000 Количество"),
            (Some(CellKey::Qty), "1,000".into())
        );
        assert_eq!(
            UiaScreen::decode_cell("шт Единица"),
            (Some(CellKey::Unit), "шт".into())
        );
        assert_eq!(
            UiaScreen::decode_cell("10.01 Счет учета"),
            (Some(CellKey::Account), "10.01".into())
        );
        // The materials table exposes the product cell without a label; the
        // row decoder falls back to the first unlabeled value for the name.
        assert_eq!(
            UiaScreen::decode_cell("Леска для триммера 3,0мм*28м "),
            (None, "Леска для триммера 3,0мм*28м".into())
        );
        // A foreign document type uses "Наименование товара", which is not
        // the materials convention; it is treated as an unlabeled value.
        assert_eq!(
            UiaScreen::decode_cell("Леска 3,0мм Наименование товара"),
            (None, "Леска 3,0мм Наименование товара".into())
        );
        assert_eq!(UiaScreen::decode_cell("1 N"), (None, "".into()));
        assert_eq!(
            UiaScreen::decode_cell("Неизвестная колонка"),
            (None, "Неизвестная колонка".into())
        );
    }
}

//! Typed vocabulary shared by the engine, the screen trait and the real
//! driver. `Option<String>` means "unread" — an empty string is a value.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeaderField {
    Date,
    Warehouse,
    Purpose,
    Comment,
    Debit,
    Group,
    Article,
    Department,
    Product,
}

impl HeaderField {
    pub const CORE: [HeaderField; 4] = [
        HeaderField::Date,
        HeaderField::Warehouse,
        HeaderField::Purpose,
        HeaderField::Comment,
    ];

    pub fn key(self) -> &'static str {
        match self {
            HeaderField::Date => "date",
            HeaderField::Warehouse => "warehouse",
            HeaderField::Purpose => "purpose",
            HeaderField::Comment => "comment",
            HeaderField::Debit => "debit",
            HeaderField::Group => "group",
            HeaderField::Article => "article",
            HeaderField::Department => "department",
            HeaderField::Product => "product",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            HeaderField::Date => "Дата",
            HeaderField::Warehouse => "Склад",
            HeaderField::Purpose => "Цель расхода",
            HeaderField::Comment => "Комментарий",
            HeaderField::Debit => "Счёт затрат",
            HeaderField::Group => "Номенклатурная группа",
            HeaderField::Article => "Статья затрат",
            HeaderField::Department => "Подразделение",
            HeaderField::Product => "Продукция",
        }
    }

    pub fn step(self) -> String {
        format!("header.{}", self.key())
    }

    /// Reference fields are committed by choosing a suggestion, never by
    /// trusting the displayed name.
    pub fn is_reference(self) -> bool {
        matches!(
            self,
            HeaderField::Warehouse
                | HeaderField::Purpose
                | HeaderField::Debit
                | HeaderField::Group
                | HeaderField::Article
                | HeaderField::Department
        )
    }

    pub fn is_plain_text(self) -> bool {
        matches!(self, HeaderField::Comment)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CellKey {
    Name,
    Qty,
    Unit,
    Account,
}

impl CellKey {
    pub fn key(self) -> &'static str {
        match self {
            CellKey::Name => "name",
            CellKey::Qty => "qty",
            CellKey::Unit => "unit",
            CellKey::Account => "account",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            CellKey::Name => "Номенклатура",
            CellKey::Qty => "Количество",
            CellKey::Unit => "Единица",
            CellKey::Account => "Счёт учёта",
        }
    }

    pub fn step(self, row: usize) -> String {
        format!("row.{row}.{}", self.key())
    }
}

/// Header values of the creation form. `None` = unread (never an empty
/// string), so a failed read can never masquerade as a real empty field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeaderValues {
    pub number: Option<String>,
    pub date: Option<String>,
    pub warehouse: Option<String>,
    pub purpose: Option<String>,
    pub comment: Option<String>,
}

impl HeaderValues {
    pub fn get(&self, field: HeaderField) -> Option<Option<String>> {
        let value = match field {
            HeaderField::Date => &self.date,
            HeaderField::Warehouse => &self.warehouse,
            HeaderField::Purpose => &self.purpose,
            HeaderField::Comment => &self.comment,
            _ => return None,
        };
        Some(value.clone())
    }

    pub fn set(&mut self, field: HeaderField, value: Option<String>) {
        match field {
            HeaderField::Date => self.date = value,
            HeaderField::Warehouse => self.warehouse = value,
            HeaderField::Purpose => self.purpose = value,
            HeaderField::Comment => self.comment = value,
            _ => {}
        }
    }
}

/// One item-table row. Values are accessibility texts; `None` = unread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowState {
    pub name: Option<String>,
    pub qty: Option<String>,
    pub unit: Option<String>,
    pub account: Option<String>,
}

impl RowState {
    pub fn get(&self, key: CellKey) -> Option<String> {
        match key {
            CellKey::Name => self.name.clone(),
            CellKey::Qty => self.qty.clone(),
            CellKey::Unit => self.unit.clone(),
            CellKey::Account => self.account.clone(),
        }
    }

    pub fn set(&mut self, key: CellKey, value: Option<String>) {
        match key {
            CellKey::Name => self.name = value,
            CellKey::Qty => self.qty = value,
            CellKey::Unit => self.unit = value,
            CellKey::Account => self.account = value,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormState {
    /// RuntimeId of the form title pane: the session's ownership token.
    pub id: Vec<i32>,
    pub header: HeaderValues,
    pub rows: Vec<RowState>,
}

/// One clickable suggestion row below an editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub name: String,
    pub rect: [i32; 4],
    pub runtime_id: Vec<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorKind {
    Edit,
    ComboBox,
    Other,
}

/// The editor a step addresses: a header field, a costs-dialog field, or one
/// item-table cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditTarget {
    Header(HeaderField),
    Costs(HeaderField),
    Cell { row: usize, key: CellKey },
}

impl EditTarget {
    pub fn step(self) -> String {
        match self {
            EditTarget::Header(field) => field.step(),
            EditTarget::Costs(field) => format!("cost.{}", field.key()),
            EditTarget::Cell { row, key } => key.step(row),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorState {
    pub kind: EditorKind,
    pub value: Option<String>,
    pub rect: [i32; 4],
    /// The editor itself owns the keyboard focus (legacy `_require_input_focus`).
    pub focused: bool,
}

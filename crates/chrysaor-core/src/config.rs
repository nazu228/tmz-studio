//! Port of `/api/config` (app.py handle_get_config + excel_engine.ORGANIZATIONS).
//!
//! `dir_path` keeps the legacy layout contract but is redirected through
//! CHRYSAOR_REPORTS_HOME (the parity harness and the desktop build both set
//! it); the default keeps local data outside the install directory (docs/UPDATE_SAFETY.md).

use serde::Serialize;
use serde_json::{Map, Value};
use std::path::PathBuf;
use std::sync::RwLock;

pub const APP_VERSION: &str = "1.5.4";
pub const RELEASE_DATE: &str = "11 декабря 2026";

pub const MONTHS: [&str; 12] = [
    "Январь",
    "Февраль",
    "Март",
    "Апрель",
    "Май",
    "Июнь",
    "Июль",
    "Август",
    "Сентябрь",
    "Октябрь",
    "Ноябрь",
    "Декабрь",
];

#[derive(Debug, Clone, Serialize)]
pub struct Organization {
    pub key: &'static str,
    pub name: &'static str,
    pub label: &'static str,
    pub short_name: &'static str,
    pub section: &'static str,
    pub badge_zone: &'static str,
    pub responsible: &'static str,
    pub dir_path: String,
    pub file_prefix: &'static str,
    pub title_sheet1: &'static str,
    pub title_sheet2: &'static str,
    pub sheet1_name: &'static str,
    pub sheet2_name: &'static str,
    pub footer_org: &'static str,
    pub warehouses: &'static [&'static str],
    pub col_widths: &'static [f64],
}

/// Permanent application data root. It lives outside the install directory
/// so an NSIS update/uninstall cannot delete the local database.
///
/// `CHRYSAOR_APP_DIR` is a test/parity override; the desktop shell must not
/// set it in production.
pub fn app_data_dir() -> Result<PathBuf, String> {
    if let Some(dir) = std::env::var_os("CHRYSAOR_APP_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let local = std::env::var_os("LOCALAPPDATA")
        .ok_or_else(|| "LOCALAPPDATA is not set; cannot resolve the application data directory".to_string())?;
    Ok(PathBuf::from(local).join("Chrysaor"))
}

pub(crate) fn reports_home() -> PathBuf {
    match std::env::var_os("CHRYSAOR_REPORTS_HOME") {
        Some(home) => PathBuf::from(home),
        None => app_data_dir()
            .map(|dir| dir.join("reports"))
            .unwrap_or_else(|_| PathBuf::from("reports")),
    }
}

/// The desktop app installs the organizations stored in the local database
/// (the imported legacy profile or a user-edited one) exactly once at boot.
/// `None` keeps the built-in demo definitions for a fresh install and for the
/// parity harness.
static PROFILE: RwLock<Option<Vec<Organization>>> = RwLock::new(None);

pub fn install_organizations(orgs: Vec<Organization>) {
    if let Ok(mut profile) = PROFILE.write() {
        *profile = Some(orgs);
    }
}

pub fn org_definitions() -> Vec<Organization> {
    if let Ok(profile) = PROFILE.read() {
        if let Some(orgs) = profile.as_ref() {
            return orgs.clone();
        }
    }
    builtin_org_definitions()
}

fn builtin_org_definitions() -> Vec<Organization> {
    let home = reports_home();
    vec![
        Organization {
            key: "gorod",
            name: "ООО «Демо-Город»",
            label: "🏢 ООО «Демо-Город» (Участок 1)",
            short_name: "Демо-Город",
            section: "Участок 1",
            badge_zone: "УЧАСТОК «ДЕМО 1»",
            responsible: "Demo",
            dir_path: home.join("gorod").to_string_lossy().into_owned(),
            file_prefix: "Списание Демо Участок 1",
            title_sheet1: "Ведомость остатков ТМЗ (Демо 1) за {month} {year} г.",
            title_sheet2: "Ведомость ТМЗ (общая) за {month} {year} г.",
            sheet1_name: "Демо 1 (по складам)",
            sheet2_name: "Демо 1 (общий бланк)",
            footer_org: "ООО \"Демо-Город\" — основной склад",
            warehouses: &["Склад 1", "Склад 2", "Склад 3", "Склад 4", "Склад 5"],
            col_widths: &[4.5, 44.0, 10.5, 10.5, 10.5, 10.5, 10.5, 10.5],
        },
        Organization {
            key: "dom",
            name: "ООО «Демо-Дом»",
            label: "🏡 ООО «Демо-Дом» (Участок 2)",
            short_name: "Демо-Дом",
            section: "Участок 2",
            badge_zone: "УЧАСТОК «ДЕМО 2»",
            responsible: "Demo",
            dir_path: home.join("dom").to_string_lossy().into_owned(),
            file_prefix: "Списание Демо Участок 2",
            title_sheet1: "Ведомость остатков ТМЗ (Демо 2) за {month} {year} г.",
            title_sheet2: "Ведомость ТМЗ (общая) за {month} {year} г.",
            sheet1_name: "Демо 2 (по складам)",
            sheet2_name: "Демо 2 (общий бланк)",
            footer_org: "ООО \"Демо-Дом\" — основной склад",
            warehouses: &["Склад 6", "Склад 7"],
            col_widths: &[5.0, 50.0, 12.0, 13.0, 13.0],
        },
    ]
}

pub fn organizations() -> Map<String, Value> {
    let mut map = Map::new();
    for org in org_definitions() {
        let value =
            serde_json::to_value(&org).expect("organization serialization is infallible");
        map.insert(org.key.to_string(), value);
    }
    map
}

/// Typed lookup for the Excel engine (Phase 3).
pub fn organization(key: &str) -> Option<Organization> {
    org_definitions().into_iter().find(|org| org.key == key)
}

/// Report roots for the open-file/open-folder guards.
pub fn report_roots() -> Vec<PathBuf> {
    organizations()
        .values()
        .filter_map(|value| value["dir_path"].as_str().map(PathBuf::from))
        .collect()
}

#[derive(Debug, Serialize)]
pub struct ConfigResponse {
    pub version: &'static str,
    pub release_date: &'static str,
    pub organizations: Map<String, Value>,
    pub months: Vec<&'static str>,
    pub years: Vec<&'static str>,
    pub default_org: &'static str,
    pub default_month: &'static str,
    pub default_year: &'static str,
}

pub fn config_response() -> ConfigResponse {
    ConfigResponse {
        version: APP_VERSION,
        release_date: RELEASE_DATE,
        organizations: organizations(),
        months: MONTHS.to_vec(),
        years: vec!["2025", "2026", "2027", "2028"],
        default_org: "gorod",
        default_month: "Август",
        default_year: "2026",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn organizations_carry_all_legacy_fields() {
        std::env::set_var("CHRYSAOR_REPORTS_HOME", "Z:\\parity\\reports");
        let orgs = organizations();
        std::env::remove_var("CHRYSAOR_REPORTS_HOME");

        let gorod = &orgs["gorod"];
        assert_eq!(gorod["name"], "ООО «Демо-Город»");
        assert_eq!(gorod["dir_path"], "Z:\\parity\\reports\\gorod");
        assert_eq!(gorod["warehouses"].as_array().unwrap().len(), 5);
        assert_eq!(gorod["col_widths"].as_array().unwrap().len(), 8);
        assert!(gorod["col_widths"][0].as_f64().unwrap() - 4.5 < f64::EPSILON);

        let dom = &orgs["dom"];
        assert_eq!(dom["dir_path"], "Z:\\parity\\reports\\dom");
        assert_eq!(dom["warehouses"].as_array().unwrap().len(), 2);

        // Python dict order: gorod first, dom second.
        let keys: Vec<&String> = orgs.keys().collect();
        assert_eq!(keys, vec!["gorod", "dom"]);
    }

    #[test]
    fn months_and_years_match_python() {
        assert_eq!(MONTHS[7], "Август");
        let config = config_response();
        assert_eq!(config.years, vec!["2025", "2026", "2027", "2028"]);
        assert_eq!(config.default_month, "Август");
    }
}

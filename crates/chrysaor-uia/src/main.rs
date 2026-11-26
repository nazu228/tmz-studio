//! Phase 4/5 diagnostic CLI: window discovery, passive tree reads, the
//! supervised write probes and the autopilot engine entry points.
//!
//! The reusable implementation lives in the `chrysaor_uia` library (see
//! `lib.rs`); this binary only parses arguments and renders JSON reports.

use chrysaor_uia::model::FormState;
use chrysaor_uia::{engine, input, policy, progress, read, uia_driver, verify, window};

use serde_json::{json, Value};
use uiautomation::core::UICondition;
use uiautomation::types::{ControlType, Handle, TreeScope};
use uiautomation::UIAutomation;
use windows::Win32::Foundation::HWND;

fn load_json(path: &str) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|error| format!("read {path}: {error}"))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    serde_json::from_str(text).map_err(|error| format!("parse {path}: {error}"))
}

fn print_json(value: &Value) {
    println!("{}", serde_json::to_string_pretty(value).unwrap_or_default());
}

fn render_form(form: &FormState) -> Value {
    json!({
        "id": form.id,
        "header": {
            "number": form.header.number,
            "date": form.header.date,
            "warehouse": form.header.warehouse,
            "purpose": form.header.purpose,
            "comment": form.header.comment,
        },
        "rows": form.rows.iter().map(|row| json!({
            "name": row.name, "qty": row.qty, "unit": row.unit, "account": row.account,
        })).collect::<Vec<_>>(),
    })
}

/// Offline gate: explain every missing prerequisite before 1C is touched.
fn cmd_plan(report_path: &str) -> i32 {
    let report = match load_json(report_path) {
        Ok(report) => report,
        Err(error) => {
            print_json(&json!({ "success": false, "error": error }));
            return 2;
        }
    };
    let issues = policy::document_issues(&report);
    let expected = policy::ExpectedDocument::from_report(&report);
    let mut output = json!({
        "success": expected.is_ok() && issues.is_empty(),
        "issues": issues.iter().map(policy::Issue::to_json).collect::<Vec<_>>(),
    });
    match expected {
        Ok(document) => {
            output["expected"] = document.to_json();
            // The digest lets a recovery flow patch a journal whose expected
            // document was corrected before anything was written in 1C.
            output["expected_digest"] = json!(progress::expected_digest(&document));
        }
        Err(error) => output["error"] = json!(error),
    }
    print_json(&output);
    if output["success"].as_bool().unwrap_or(false) { 0 } else { 2 }
}

fn find_target(hwnd: isize) -> Result<window::Target, String> {
    window::targets()
        .into_iter()
        .find(|target| target.hwnd == hwnd)
        .ok_or_else(|| format!("Окно {hwnd} не найдено среди окон «{}»", window::city_title()))
}

fn header_field(key: &str) -> Option<chrysaor_uia::model::HeaderField> {
    use chrysaor_uia::model::HeaderField;
    match key {
        "date" => Some(HeaderField::Date),
        "warehouse" => Some(HeaderField::Warehouse),
        "purpose" => Some(HeaderField::Purpose),
        "comment" => Some(HeaderField::Comment),
        "debit" => Some(HeaderField::Debit),
        "department" => Some(HeaderField::Department),
        "group" => Some(HeaderField::Group),
        "article" => Some(HeaderField::Article),
        _ => None,
    }
}

fn cell_key(key: &str) -> Option<chrysaor_uia::model::CellKey> {
    use chrysaor_uia::model::CellKey;
    match key {
        "name" => Some(CellKey::Name),
        "qty" => Some(CellKey::Qty),
        "unit" => Some(CellKey::Unit),
        "account" => Some(CellKey::Account),
        _ => None,
    }
}

/// Passive diagnostic: no clicks, no input.
fn cmd_inspect(hwnd: isize, full: bool, activate: bool) -> i32 {
    let target = match find_target(hwnd) {
        Ok(target) => target,
        Err(error) => {
            print_json(&json!({ "success": false, "error": error }));
            return 2;
        }
    };
    let mut screen = match uia_driver::UiaScreen::bind(target) {
        Ok(screen) => screen,
        Err(error) => {
            print_json(&json!({ "success": false, "error": error.to_string() }));
            return 2;
        }
    };
    if activate {
        screen.set_auto_activate(true);
        if let Err(error) = screen.activate_current() {
            print_json(&json!({ "success": false, "code": 3, "error": error }));
            return 3;
        }
    }
    let navigation = match screen.debug_navigation() {
        Ok(navigation) => navigation,
        Err(error) => {
            print_json(&json!({ "success": false, "error": error.to_string() }));
            return 3;
        }
    };
    let form = match if full {
        screen.debug_full_form()
    } else {
        screen.debug_form()
    } {
        Ok(form) => form,
        Err(error) => {
            print_json(&json!({ "success": false, "navigation": navigation, "error": error.to_string() }));
            return 3;
        }
    };
    let form_json = form.map(|form| render_form(&form));
    print_json(&json!({
        "success": true,
        "navigation": navigation,
        "form": form_json,
    }));
    0
}

struct RunArgs {
    hwnd: isize,
    report: String,
    journal: String,
    supervised: bool,
    require_costs: bool,
    stop_after_create: bool,
    activate: bool,
}

fn cmd_run(args: RunArgs) -> i32 {
    if !args.supervised {
        print_json(&json!({
            "success": false,
            "error": "Запись в 1С разрешена только с --supervised при пользователе за экраном.",
        }));
        return 2;
    }
    let report = match load_json(&args.report) {
        Ok(report) => report,
        Err(error) => {
            print_json(&json!({ "success": false, "error": error }));
            return 2;
        }
    };
    let issues = policy::document_issues(&report);
    if !issues.is_empty() {
        print_json(&json!({
            "success": false,
            "error": "Отчёт не прошёл офлайн-проверку",
            "issues": issues.iter().map(policy::Issue::to_json).collect::<Vec<_>>(),
        }));
        return 2;
    }
    let expected = match policy::ExpectedDocument::from_report(&report) {
        Ok(expected) => expected,
        Err(error) => {
            print_json(&json!({ "success": false, "error": error }));
            return 2;
        }
    };
    let target = match find_target(args.hwnd) {
        Ok(target) => target,
        Err(error) => {
            print_json(&json!({ "success": false, "error": error }));
            return 2;
        }
    };
    let mut screen = match uia_driver::UiaScreen::bind(target) {
        Ok(screen) => screen,
        Err(error) => {
            print_json(&json!({ "success": false, "error": error.to_string() }));
            return 2;
        }
    };
    if args.activate {
        screen.set_auto_activate(true);
        if let Err(error) = screen.activate_current() {
            print_json(&json!({ "success": false, "code": 3, "error": error }));
            return 3;
        }
    }    let journal = progress::FileJournal::new(&args.journal);
    let existing = match journal.load() {
        Ok(existing) => existing.unwrap_or_default(),
        Err(error) => {
            print_json(&json!({ "success": false, "error": error }));
            return 2;
        }
    };
    let sink_journal = journal.clone();
    let sink: progress::ProgressSink =
        Box::new(move |state| sink_journal.save(state));
    let mut engine = match engine::Engine::with_options(
        screen,
        expected,
        existing,
        Some(sink),
        engine::RunOptions {
            require_costs: args.require_costs,
            ..Default::default()
        },
    ) {
        Ok(engine) => engine,
        Err(error) => {
            print_json(&json!({
                "success": false,
                "code": error.exit_code(),
                "error": error.to_string(),
            }));
            return error.exit_code();
        }
    };
    if args.stop_after_create {
        return match engine.prepare() {
            Ok(form) => {
                print_json(&json!({
                    "success": true,
                    "stage": "created",
                    "form": render_form(&form),
                    "journal": args.journal,
                    "next": "Форма создана и не заполнена. Закройте её без сохранения или продолжите run с тем же журналом.",
                }));
                0
            }
            Err(error) => {
                print_json(&json!({
                    "success": false,
                    "stage": "create",
                    "code": error.exit_code(),
                    "error": error.to_string(),
                    "journal": args.journal,
                }));
                error.exit_code()
            }
        };
    }
    match engine.run() {
        Ok(report) => {
            print_json(&report.to_json());
            0
        }
        Err(error) => {
            print_json(&json!({
                "success": false,
                "code": error.exit_code(),
                "error": error.to_string(),
                "journal": args.journal,
            }));
            error.exit_code()
        }
    }
}

fn cmd_targets() -> i32 {
    let list: Vec<_> = window::targets()
        .into_iter()
        .map(|target| {
            json!({
                "hwnd": target.hwnd,
                "pid": target.pid,
                "title": target.title,
            })
        })
        .collect();
    println!("{}", serde_json::to_string_pretty(&list).unwrap_or_default());
    0
}

fn cmd_tree(hwnd: isize, depth: usize) -> i32 {
    let automation = match UIAutomation::new() {
        Ok(automation) => automation,
        Err(error) => {
            eprintln!("UIA init failed: {error}");
            return 2;
        }
    };
    let condition = match automation.create_true_condition() {
        Ok(condition) => condition,
        Err(error) => {
            eprintln!("condition failed: {error}");
            return 2;
        }
    };
    let root = match automation.element_from_handle(Handle::from(HWND(hwnd as _))) {
        Ok(element) => element,
        Err(error) => {
            eprintln!("element_from_handle({hwnd}) failed: {error}");
            return 2;
        }
    };
    dump_element(&automation, &root, &condition, 0, depth);
    0
}

fn bind_root(hwnd: isize) -> Result<(UIAutomation, UICondition, uiautomation::UIElement), String> {
    let automation = UIAutomation::new().map_err(|error| error.to_string())?;
    let condition = automation
        .create_true_condition()
        .map_err(|error| error.to_string())?;
    let root = automation
        .element_from_handle(Handle::from(HWND(hwnd as _)))
        .map_err(|error| error.to_string())?;
    Ok((automation, condition, root))
}

fn rect_json(element: &uiautomation::UIElement) -> serde_json::Value {
    element
        .get_bounding_rectangle()
        .map(|rect| {
            json!({
                "x": rect.get_left(),
                "y": rect.get_top(),
                "w": rect.get_right() - rect.get_left(),
                "h": rect.get_bottom() - rect.get_top(),
            })
        })
        .unwrap_or(serde_json::Value::Null)
}

fn element_json(element: &uiautomation::UIElement, level: usize) -> serde_json::Value {
    json!({
        "depth": level,
        "type": element
            .get_control_type()
            .map(|kind| format!("{kind:?}"))
            .unwrap_or_default(),
        "name": element.get_name().unwrap_or_default(),
        "id": element.get_automation_id().unwrap_or_default(),
        "class": element.get_classname().unwrap_or_default(),
        "rect": rect_json(element),
        "value": element
            .get_pattern::<uiautomation::patterns::UIValuePattern>()
            .ok()
            .and_then(|pattern| pattern.get_value().ok()),
        "enabled": element.is_enabled().unwrap_or(false),
        "offscreen": element.is_offscreen().unwrap_or(false),
    })
}

/// Read-only name search (the legacy `_find` shape: match by substring,
/// report type/id/class/geometry). Collects every match within max_depth.
fn walk_find(
    element: &uiautomation::UIElement,
    condition: &UICondition,
    needle: &str,
    level: usize,
    max_depth: usize,
    out: &mut Vec<serde_json::Value>,
) {
    let name = element.get_name().unwrap_or_default();
    if name.contains(needle) {
        out.push(element_json(element, level));
    }
    if level >= max_depth {
        return;
    }
    if let Ok(children) = element.find_all(TreeScope::Children, condition) {
        for child in &children {
            walk_find(child, condition, needle, level + 1, max_depth, out);
        }
    }
}

/// Depth-first first match by name substring; returns the element.
fn find_first(
    element: &uiautomation::UIElement,
    condition: &UICondition,
    needle: &str,
    level: usize,
    max_depth: usize,
) -> Option<(uiautomation::UIElement, usize)> {
    let name = element.get_name().unwrap_or_default();
    if name.contains(needle) {
        return Some((element.clone(), level));
    }
    if level >= max_depth {
        return None;
    }
    if let Ok(children) = element.find_all(TreeScope::Children, condition) {
        for child in &children {
            if let Some(found) = find_first(child, condition, needle, level + 1, max_depth) {
                return Some(found);
            }
        }
    }
    None
}

fn cmd_find(hwnd: isize, needle: &str, depth: usize) -> i32 {
    let (_automation, condition, root) = match bind_root(hwnd) {
        Ok(bound) => bound,
        Err(error) => {
            eprintln!("bind {hwnd} failed: {error}");
            return 2;
        }
    };
    let mut found = Vec::new();
    walk_find(&root, &condition, needle, 0, depth, &mut found);
    println!("{}", serde_json::to_string_pretty(&found).unwrap_or_default());
    0
}

/// Collect every name match as a clone (the `set` command needs elements).
fn collect_matches(
    element: &uiautomation::UIElement,
    condition: &UICondition,
    needle: &str,
    level: usize,
    max_depth: usize,
    out: &mut Vec<(uiautomation::UIElement, usize)>,
) {
    let name = element.get_name().unwrap_or_default();
    if name.contains(needle) {
        out.push((element.clone(), level));
    }
    if level >= max_depth {
        return;
    }
    if let Ok(children) = element.find_all(TreeScope::Children, condition) {
        for child in &children {
            collect_matches(child, condition, needle, level + 1, max_depth, out);
        }
    }
}

/// Supervised write probe (Phase 4/5): set one field through the UIA
/// ValuePattern. Legacy discipline: an input is NEVER retried — a failed
/// SetValue aborts the command. Skips read-only and pattern-less matches
/// (labels share the field name) and reports the value before/after.
fn cmd_set(hwnd: isize, needle: &str, value: &str, depth: usize) -> i32 {
    let (_automation, condition, root) = match bind_root(hwnd) {
        Ok(bound) => bound,
        Err(error) => {
            eprintln!("bind {hwnd} failed: {error}");
            return 2;
        }
    };
    let mut matches = Vec::new();
    collect_matches(&root, &condition, needle, 0, depth, &mut matches);
    eprintln!("name matches: {}", matches.len());
    for (element, level) in &matches {
        let pattern: uiautomation::patterns::UIValuePattern =
            match element.get_pattern() {
                Ok(pattern) => pattern,
                Err(_) => continue,
            };
        if matches!(pattern.is_readonly(), Ok(true)) {
            eprintln!("skip read-only match at depth {level}");
            continue;
        }
        let before = pattern.get_value().unwrap_or_default();
        if let Err(error) = pattern.set_value(value) {
            eprintln!("set_value failed (no retry, legacy discipline): {error}");
            return 3;
        }
        let after = pattern.get_value().unwrap_or_default();
        println!(
            "{}",
            json!({
                "depth": level,
                "type": element
                    .get_control_type()
                    .map(|kind| format!("{kind:?}"))
                    .unwrap_or_default(),
                "before": before,
                "after": after,
            })
        );
        return 0;
    }
    eprintln!("no writable ValuePattern match for {needle:?}");
    4
}

fn cmd_subtree(hwnd: isize, needle: &str, search_depth: usize, depth: usize) -> i32 {
    let (automation, condition, root) = match bind_root(hwnd) {
        Ok(bound) => bound,
        Err(error) => {
            eprintln!("bind {hwnd} failed: {error}");
            return 2;
        }
    };
    let (base, base_level) = match find_first(&root, &condition, needle, 0, search_depth) {
        Some(found) => found,
        None => {
            println!("[]");
            return 1;
        }
    };
    eprintln!(
        "subtree root: depth {} \"{}\" -> relative dump {}",
        base_level,
        base.get_name().unwrap_or_default(),
        depth
    );
    let mut dump = String::new();
    dump_element_into(&automation, &base, &condition, 0, depth, &mut dump);
    println!("{dump}");
    0
}

/// dump_element variant that writes into a String (subtree command).
fn dump_element_into(
    automation: &UIAutomation,
    element: &uiautomation::UIElement,
    condition: &UICondition,
    level: usize,
    max_depth: usize,
    out: &mut String,
) {
    let name = element.get_name().unwrap_or_default();
    let automation_id = element.get_automation_id().unwrap_or_default();
    let class = element.get_classname().unwrap_or_default();
    let control = element
        .get_control_type()
        .map(|kind| format!("{kind:?}"))
        .unwrap_or_else(|_| "?".to_string());
    out.push_str(&format!(
        "{}[{}] name=\"{}\" id=\"{}\" class=\"{}\"\n",
        "  ".repeat(level),
        control,
        name,
        automation_id,
        class,
    ));
    if level >= max_depth {
        return;
    }
    if let Ok(children) = element.find_all(TreeScope::Children, condition) {
        for child in &children {
            dump_element_into(automation, child, condition, level + 1, max_depth, out);
        }
    }
}

/// Read-only tree dump: control type, name, automation id, class name.
fn dump_element(
    automation: &UIAutomation,
    element: &uiautomation::UIElement,
    condition: &UICondition,
    level: usize,
    max_depth: usize,
) {
    let name = element.get_name().unwrap_or_default();
    let automation_id = element.get_automation_id().unwrap_or_default();
    let class = element.get_classname().unwrap_or_default();
    let control = element
        .get_control_type()
        .map(|kind| format!("{kind:?}"))
        .unwrap_or_else(|_| "?".to_string());
    println!(
        "{}[{}] name=\"{}\" id=\"{}\" class=\"{}\"",
        "  ".repeat(level),
        control,
        name,
        automation_id,
        class,
    );
    if level >= max_depth {
        return;
    }
    match element.find_all(TreeScope::Children, condition) {
        Ok(children) => {
            for child in &children {
                dump_element(automation, child, condition, level + 1, max_depth);
            }
        }
        Err(error) => {
            eprintln!(
                "[find_all failed] depth={level} type={control:?} name={name:?}: {error}"
            );
        }
    }
}

/// Benchmark the UIA hot paths against a live 1C window (Phase 5 speed lab).
///
/// Every op is the read the legacy autopilot performs; `snapshot` is the
/// Rust design candidate — ONE full walk collecting name/type/rect plus
/// ValuePattern reads for Edit/ComboBox controls, serving all field
/// lookups from memory instead of one tree walk per `_find`.
fn cmd_bench(hwnd: isize, rounds: usize, write: bool) -> i32 {
    let header_labels = [
        "Номер:",
        "от:",
        "Вид операции:",
        "Цель расхода:",
        "Склад:",
        "Счет затрат:",
        "Комментарий:",
        "Ответственный:",
    ];

    let (automation, condition, root) = match bind_root(hwnd) {
        Ok(bound) => bound,
        Err(error) => {
            eprintln!("bind {hwnd} failed: {error}");
            return 2;
        }
    };

    struct Stats {
        name: &'static str,
        samples: Vec<f64>,
        errors: usize,
        extra: serde_json::Value,
    }
    let mut stats: Vec<Stats> = Vec::new();
    let mut record = |name: &'static str, sample: f64, ok: bool, extra: serde_json::Value| {
        if let Some(entry) = stats.iter_mut().find(|entry| entry.name == name) {
            if ok {
                entry.samples.push(sample);
            } else {
                entry.errors += 1;
            }
        } else {
            stats.push(Stats {
                name,
                samples: if ok { vec![sample] } else { vec![] },
                errors: usize::from(!ok),
                extra,
            });
        }
    };

    // -- node walk with the same attribute reads as the real dump ----------
    fn walk_count(
        element: &uiautomation::UIElement,
        condition: &UICondition,
        level: usize,
        max_depth: usize,
    ) -> usize {
        let _ = element.get_name().unwrap_or_default();
        let _ = element.get_control_type();
        let _ = element.get_bounding_rectangle();
        if level >= max_depth {
            return 1;
        }
        let mut count = 1;
        if let Ok(children) = element.find_all(TreeScope::Children, condition) {
            for child in &children {
                count += walk_count(child, condition, level + 1, max_depth);
            }
        }
        count
    }

    for round in 0..rounds {
        let bind = std::time::Instant::now();
        let ok = bind_root(hwnd).is_ok();
        record(
            "bind",
            bind.elapsed().as_secs_f64() * 1000.0,
            ok,
            json!(null),
        );

        for depth in [8usize, 16usize] {
            let start = std::time::Instant::now();
            let nodes = walk_count(&root, &condition, 0, depth);
            record(
                if depth == 8 { "tree8" } else { "tree16" },
                start.elapsed().as_secs_f64() * 1000.0,
                true,
                json!({ "nodes": nodes }),
            );
        }

        let start = std::time::Instant::now();
        let found = find_first(&root, &condition, "Комментарий:", 0, 16).is_some();
        record("find_one_16", start.elapsed().as_secs_f64() * 1000.0, found, json!(null));

        // Native single-COM-call search: FindAll(Descendants, Name == ...).
        // This is the max-speed candidate for the engine port.
        let start = std::time::Instant::now();
        let native_ok = (|| -> Result<usize, String> {
            let name_condition = automation
                .create_property_condition(
                    uiautomation::types::UIProperty::Name,
                    "Комментарий:".into(),
                    None,
                )
                .map_err(|error| error.to_string())?;
            let found = root
                .find_all(TreeScope::Descendants, &name_condition)
                .map_err(|error| error.to_string())?;
            Ok(found.len())
        })();
        record(
            "find_native_desc",
            start.elapsed().as_secs_f64() * 1000.0,
            native_ok.is_ok(),
            json!({ "matches": native_ok.unwrap_or(0) }),
        );

        // All 8 header fields in ONE call: OR over Name-equals conditions.
        let start = std::time::Instant::now();
        let or_result: Result<usize, String> = (|| {
            let mut combined: Option<UICondition> = None;
            for label in header_labels {
                let single = automation
                    .create_property_condition(
                        uiautomation::types::UIProperty::Name,
                        label.into(),
                        None,
                    )
                    .map_err(|error| error.to_string())?;
                combined = Some(match combined {
                    Some(existing) => {
                        automation.create_or_condition(existing, single)
                            .map_err(|error| error.to_string())?
                    }
                    None => single,
                });
            }
            let combined = combined.ok_or("no labels")?;
            let found = root
                .find_all(TreeScope::Descendants, &combined)
                .map_err(|error| error.to_string())?;
            Ok(found.len())
        })();
        record(
            "header_native_or_1",
            start.elapsed().as_secs_f64() * 1000.0,
            or_result.is_ok(),
            json!({ "matches": or_result.unwrap_or(0) }),
        );

        let start = std::time::Instant::now();
        let mut all_found = true;
        for label in header_labels {
            if find_first(&root, &condition, label, 0, 16).is_none() {
                all_found = false;
            }
        }
        record(
            "find_header_8x16",
            start.elapsed().as_secs_f64() * 1000.0,
            all_found,
            json!(null),
        );

        let start = std::time::Instant::now();
        let mut values = 0usize;
        for label in header_labels {
            if let Some((element, _)) = find_first(&root, &condition, label, 0, 16) {
                if let Ok(pattern) = element.get_pattern::<uiautomation::patterns::UIValuePattern>() {
                    if pattern.get_value().is_ok() {
                        values += 1;
                    }
                }
            }
        }
        record(
            "header_values_8x16",
            start.elapsed().as_secs_f64() * 1000.0,
            values > 0,
            json!({ "values": values }),
        );

        // Single-pass snapshot: one walk, everything cached in memory.
        fn walk_snapshot(
            element: &uiautomation::UIElement,
            condition: &UICondition,
            level: usize,
            max_depth: usize,
            named: &mut usize,
            values: &mut usize,
        ) {
            let kind = element.get_control_type();
            let name = element.get_name().unwrap_or_default();
            let _ = element.get_bounding_rectangle();
            if !name.is_empty() {
                *named += 1;
            }
            if matches!(
                kind,
                Ok(uiautomation::types::ControlType::Edit)
                    | Ok(uiautomation::types::ControlType::ComboBox)
            ) && !name.is_empty()
            {
                if let Ok(pattern) =
                    element.get_pattern::<uiautomation::patterns::UIValuePattern>()
                {
                    let _ = pattern.get_value();
                    *values += 1;
                }
            }
            if level >= max_depth {
                return;
            }
            if let Ok(children) = element.find_all(TreeScope::Children, condition) {
                for child in &children {
                    walk_snapshot(child, condition, level + 1, max_depth, named, values);
                }
            }
        }
        let start = std::time::Instant::now();
        let mut named = 0usize;
        let mut value_count = 0usize;
        walk_snapshot(&root, &condition, 0, 16, &mut named, &mut value_count);
        record(
            "snapshot_depth16",
            start.elapsed().as_secs_f64() * 1000.0,
            true,
            json!({ "named": named, "values": value_count }),
        );

        if write {
            // No-op write: read the current value and write it back unchanged.
            // Native find (labels share the name and shadow the Edit in DFS).
            let start = std::time::Instant::now();
            let mut done = false;
            let native = automation.create_property_condition(
                uiautomation::types::UIProperty::Name,
                "Комментарий:".into(),
                None,
            );
            if let Ok(name_condition) = native {
                if let Ok(matches) = root.find_all(TreeScope::Descendants, &name_condition) {
                    for element in &matches {
                        if let Ok(pattern) =
                            element.get_pattern::<uiautomation::patterns::UIValuePattern>()
                        {
                            if pattern.is_readonly().unwrap_or(true) {
                                continue;
                            }
                            if let Ok(current) = pattern.get_value() {
                                done = pattern.set_value(&current).is_ok();
                                if done {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            record(
                "write_noop_comment",
                start.elapsed().as_secs_f64() * 1000.0,
                done,
                json!(null),
            );
        }
        let _ = round;
        let _ = &automation;
    }

    let report: Vec<serde_json::Value> = stats
        .iter()
        .map(|entry| {
            let mean = if entry.samples.is_empty() {
                0.0
            } else {
                entry.samples.iter().sum::<f64>() / entry.samples.len() as f64
            };
            let min = entry.samples.iter().cloned().fold(f64::INFINITY, f64::min);
            let max = entry
                .samples
                .iter()
                .cloned()
                .fold(f64::NEG_INFINITY, f64::max);
            json!({
                "op": entry.name,
                "rounds": entry.samples.len(),
                "errors": entry.errors,
                "mean_ms": (mean * 100.0).round() / 100.0,
                "min_ms": (min * 100.0).round() / 100.0,
                "max_ms": (max * 100.0).round() / 100.0,
                "extra": entry.extra,
            })
        })
        .collect();
    println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
    0
}

/// Batched form capture: header fields + table rows in ~3 COM calls.
fn cmd_form(hwnd: isize) -> i32 {
    let (_automation, _condition, root) = match bind_root(hwnd) {
        Ok(bound) => bound,
        Err(error) => {
            eprintln!("bind {hwnd} failed: {error}");
            return 2;
        }
    };
    match read::capture_form(&root) {
        Ok(snapshot) => {
            println!("{}", serde_json::to_string_pretty(&snapshot.to_json()).unwrap_or_default());
            0
        }
        Err(error) => {
            eprintln!("capture failed: {error}");
            3
        }
    }
}

/// Verify the live form against an expected document model
/// (legacy autopilot_core.verify_document, pure observation).
fn cmd_verify(hwnd: isize, expect_path: &str, automatic: Vec<String>, empty: Vec<String>) -> i32 {
    let (_automation, _condition, root) = match bind_root(hwnd) {
        Ok(bound) => bound,
        Err(error) => {
            eprintln!("bind {hwnd} failed: {error}");
            return 2;
        }
    };
    let expect_text = match std::fs::read_to_string(expect_path) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("read {expect_path} failed: {error}");
            return 2;
        }
    };
    let expect: serde_json::Value = match serde_json::from_str(&expect_text) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("parse {expect_path} failed: {error}");
            return 2;
        }
    };
    let snapshot = match read::capture_form(&root) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            eprintln!("capture failed: {error}");
            return 3;
        }
    };
    let actual = verify::actual_from_form(&snapshot.header, &snapshot.rows);
    let automatic_refs: Vec<&str> = automatic.iter().map(String::as_str).collect();
    let empty_refs: Vec<&str> = empty.iter().map(String::as_str).collect();
    let report = match verify::verify_document(&expect, &actual, &automatic_refs, &empty_refs) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("verify policy error: {error}");
            return 2;
        }
    };
    let ok = report.get("ok").and_then(serde_json::Value::as_bool).unwrap_or(false);
    let mut report = report;
    if let Some(object) = report.as_object_mut() {
        object.insert("read_ms".into(), json!(snapshot.elapsed_ms));
    }
    println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
    if ok {
        0
    } else {
        5
    }
}

/// Supervised cell-editor probe (Phase 5): click an item-table cell exactly
/// like the legacy `_cell_editor` flow, observe the in-place editor, then
/// ESCape without committing anything and verify the cell is unchanged.
/// The click is never retried; a failed click exits with code 3.
fn cmd_cell(hwnd: isize, row: usize, col: usize) -> i32 {
    let started = std::time::Instant::now();
    let (automation, condition, root) = match bind_root(hwnd) {
        Ok(bound) => bound,
        Err(error) => {
            eprintln!("bind {hwnd} failed: {error}");
            return 2;
        }
    };

    // Pre-click state: target cell geometry + name.
    let before_rows = match read::item_rows(&root) {
        Ok(rows) => rows,
        Err(error) => {
            eprintln!("read rows failed: {error}");
            return 2;
        }
    };
    let target = match before_rows.get(row.wrapping_sub(1)).and_then(|r| r.get(col.wrapping_sub(1))) {
        Some(cell) => cell.clone(),
        None => {
            eprintln!("cell {row}x{col} not found (rows={})", before_rows.len());
            return 2;
        }
    };
    let (cx, cy) = target.center();

    let report_cell = |cell: &read::Cell| {
        json!({
            "row": row, "col": col,
            "rect": [cell.left, cell.top, cell.right, cell.bottom],
            "name": cell.name,
        })
    };

    // Legacy `_editable` / `_cell_editor` primitives over the bound window:
    // an editor is an Edit|ComboBox descendant whose bounding rectangle is
    // fully INSIDE the clicked cell, enabled and not offscreen.
    let editor_condition = match (|| {
        let edits = read::control_type_condition(&automation, ControlType::Edit)?;
        let combos = read::control_type_condition(&automation, ControlType::ComboBox)?;
        automation
            .create_or_condition(edits, combos)
            .map_err(|error| error.to_string())
    })() {
        Ok(condition) => condition,
        Err(error) => {
            eprintln!("condition build failed: {error}");
            return 2;
        }
    };

    let inside_cell = |element: &uiautomation::UIElement| -> bool {
        let Ok(rect) = element.get_bounding_rectangle() else {
            return false;
        };
        if rect.get_left() < target.left
            || rect.get_right() > target.right
            || rect.get_top() < target.top
            || rect.get_bottom() > target.bottom
        {
            return false;
        }
        element.is_enabled().unwrap_or(false) && !element.is_offscreen().unwrap_or(true)
    };

    let cell_editor =
        || -> Option<uiautomation::UIElement> {
            root.find_all(TreeScope::Descendants, &editor_condition)
                .ok()?
                .iter()
                .find(|element| inside_cell(element))
                .cloned()
        };

    // Legacy checks for an already-open editor before touching anything.
    let pre_existing = cell_editor().is_some();

    // The click itself — supervised, never retried (input discipline).
    let stamp = std::time::Instant::now();
    if let Err(message) = input::click_point(cx, cy) {
        let report = json!({
            "success": false, "stage": "click", "error": message,
            "cell": report_cell(&target), "center": [cx, cy],
            "total_ms": started.elapsed().as_secs_f64() * 1000.0,
        });
        println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
        return 3;
    }
    let click_ms = stamp.elapsed().as_secs_f64() * 1000.0;

    // Legacy `_editable` sequence after the single click: wait 1s for the
    // in-place editor; if it never appears but the keyboard focus is
    // exactly the clicked cell (RuntimeId match), send F2 (`edit_cell`)
    // and wait 3s more. The click and the F2 are never replayed.
    let stamp = std::time::Instant::now();
    let mut editor = if pre_existing { cell_editor() } else { None };
    if !pre_existing && editor.is_none() {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1000);
        while std::time::Instant::now() < deadline {
            editor = cell_editor();
            if editor.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    let mut f2_sent = false;
    let mut focus_report = serde_json::Value::Null;
    if editor.is_none() {
        if let Ok(focused) = automation.get_focused_element() {
            let focus_on_cell = focused.has_keyboard_focus().unwrap_or(false)
                && focused.get_runtime_id().unwrap_or_default() == target.runtime_id;
            // Diagnostic: what exactly holds the keyboard focus after the
            // click — legacy NeedsHelp fires when this is not the cell.
            focus_report = json!({
                "type": focused.get_control_type().map(|kind| format!("{kind:?}")).unwrap_or_else(|_| "Unknown".into()),
                "name": focused.get_name().unwrap_or_default(),
                "runtime_id": focused.get_runtime_id().unwrap_or_default(),
                "has_keyboard_focus": focused.has_keyboard_focus().unwrap_or(false),
                "matches_cell": focus_on_cell,
                "cell_runtime_id": target.runtime_id,
            });
            if focus_on_cell {
                f2_sent = true;
                let _ = input::tap_key(0x71); // VK_F2, legacy edit_cell()
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(3000);
                while std::time::Instant::now() < deadline {
                    editor = cell_editor();
                    if editor.is_some() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        }
    }
    let appearance_ms = stamp.elapsed().as_secs_f64() * 1000.0;

    // Diagnostic: when no editor appeared, dump every Edit/ComboBox
    // descendant anywhere in the window with its rectangle.
    let candidates = if editor.is_none() {
        root.find_all(TreeScope::Descendants, &editor_condition)
            .map(|elements| {
                elements
                    .iter()
                    .take(8)
                    .map(|element| {
                        let rect = element.get_bounding_rectangle().map(|r| {
                            json!([r.get_left(), r.get_top(), r.get_right(), r.get_bottom()])
                        });
                        json!({
                            "type": element.get_control_type().map(|kind| format!("{kind:?}")).unwrap_or_else(|_| "Unknown".into()),
                            "name": element.get_name().unwrap_or_default(),
                            "rect": rect.unwrap_or(serde_json::Value::Null),
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let editor_json = match &editor {
        None => json!({ "found": false, "candidates_anywhere": candidates }),
        Some(element) => {
            let rect = element.get_bounding_rectangle().map(|r| {
                json!([r.get_left(), r.get_top(), r.get_right(), r.get_bottom()])
            });
            let value = element
                .get_pattern::<uiautomation::patterns::UIValuePattern>()
                .ok()
                .and_then(|pattern| pattern.get_value().ok());
            let children = element
                .find_all(TreeScope::Children, &condition)
                .ok()
                .map(|elements| {
                    elements
                        .iter()
                        .take(10)
                        .map(|child| {
                            json!({
                                "type": child.get_control_type().map(|kind| format!("{kind:?}")).unwrap_or_else(|_| "Unknown".into()),
                                "name": child.get_name().unwrap_or_default(),
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            json!({
                "found": true,
                "type": element.get_control_type().map(|kind| format!("{kind:?}")).unwrap_or_else(|_| "Unknown".into()),
                "name": element.get_name().unwrap_or_default(),
                "rect": rect.unwrap_or(serde_json::Value::Null),
                "value": value,
                "children": children,
            })
        }
    };

    // Cancel the editor without committing, then verify the cell did not
    // change (legacy escape semantics: the in-place edit is discarded).
    let escape_error = input::escape().err();
    std::thread::sleep(std::time::Duration::from_millis(150));

    let after_rows = read::item_rows(&root).unwrap_or_default();
    let after_name = after_rows
        .get(row.wrapping_sub(1))
        .and_then(|r| r.get(col.wrapping_sub(1)))
        .map(|cell| cell.name.clone())
        .unwrap_or_default();
    let unchanged = after_name == target.name;

    let report = json!({
        "success": true,
        "cell": report_cell(&target),
        "center": [cx, cy],
        "pre_existing_editor": pre_existing,
        "click_ms": click_ms,
        "appearance_ms": appearance_ms,
        "f2_sent": f2_sent,
        "focus": focus_report,
        "editor_found": editor.is_some(),
        "editor": editor_json,
        "escape_error": escape_error,
        "after_name": after_name,
        "unchanged": unchanged,
        "total_ms": started.elapsed().as_secs_f64() * 1000.0,
    });
    println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
    if unchanged {
        0
    } else {
        4
    }
}

/// Full-window element snapshot for the suggestion-surface diff.
fn snapshot_elements(
    root: &uiautomation::UIElement,
    automation: &uiautomation::UIAutomation,
) -> std::collections::HashSet<(String, String, [i32; 4])> {
    use std::collections::HashSet;
    let mut set = HashSet::new();
    if let Ok(condition) = automation.create_true_condition() {
        if let Ok(elements) = root.find_all(TreeScope::Descendants, &condition) {
            for element in &elements {
                let kind = element
                    .get_control_type()
                    .map(|value| format!("{value:?}"))
                    .unwrap_or_default();
                let name = element.get_name().unwrap_or_default();
                let rect = element
                    .get_bounding_rectangle()
                    .map(|r| [r.get_left(), r.get_top(), r.get_right(), r.get_bottom()])
                    .unwrap_or_default();
                set.insert((kind, name, rect));
            }
        }
    }
    set
}

/// Supervised suggestion probe: open the in-place editor over a table cell
/// (click -> focus -> F2), type the CURRENT cell value back into it (no-op
/// semantics: the query equals the existing text), snapshot the window
/// before/after to discover the suggestion surface 1C exposes, then ESC
/// everything away and verify the cell did not change. The click, the F2 and
/// the text are never replayed (input doctrine).
fn cmd_suggest(hwnd: isize, row: usize, col: usize, select: bool) -> i32 {
    let started = std::time::Instant::now();
    let automation = match uiautomation::UIAutomation::new() {
        Ok(automation) => automation,
        Err(error) => {
            eprintln!("uia init failed: {error}");
            return 2;
        }
    };
    let root = match automation.element_from_handle(uiautomation::types::Handle::from(
        windows::Win32::Foundation::HWND(hwnd as _),
    )) {
        Ok(root) => root,
        Err(error) => {
            eprintln!("element_from_handle failed: {error}");
            return 2;
        }
    };

    let before_rows = match read::item_rows(&root) {
        Ok(rows) => rows,
        Err(error) => {
            eprintln!("read rows failed: {error}");
            return 2;
        }
    };
    let target = match before_rows.get(row.wrapping_sub(1)).and_then(|r| r.get(col.wrapping_sub(1))) {
        Some(cell) => cell.clone(),
        None => {
            eprintln!("cell {row}x{col} not found (rows={})", before_rows.len());
            return 2;
        }
    };
    let (cx, cy) = target.center();
    let typed = target.name.clone();

    let report_cell = |cell: &read::Cell| {
        json!({
            "row": row, "col": col,
            "rect": [cell.left, cell.top, cell.right, cell.bottom],
            "name": cell.name,
        })
    };

    // Same editor machinery as the cell probe.
    let editor_condition = match (|| {
        let edits = read::control_type_condition(&automation, ControlType::Edit)?;
        let combos = read::control_type_condition(&automation, ControlType::ComboBox)?;
        automation
            .create_or_condition(edits, combos)
            .map_err(|error| error.to_string())
    })() {
        Ok(condition) => condition,
        Err(error) => {
            eprintln!("condition build failed: {error}");
            return 2;
        }
    };
    let inside_cell = |element: &uiautomation::UIElement| -> bool {
        let Ok(rect) = element.get_bounding_rectangle() else {
            return false;
        };
        if rect.get_left() < target.left
            || rect.get_right() > target.right
            || rect.get_top() < target.top
            || rect.get_bottom() > target.bottom
        {
            return false;
        }
        element.is_enabled().unwrap_or(false) && !element.is_offscreen().unwrap_or(true)
    };
    let cell_editor =
        || -> Option<uiautomation::UIElement> {
            root.find_all(TreeScope::Descendants, &editor_condition)
                .ok()?
                .iter()
                .find(|element| inside_cell(element))
                .cloned()
        };

    // Snapshot BEFORE the editor exists, so the diff exposes both the
    // editor and the suggestion list.
    let pre = snapshot_elements(&root, &automation);

    // One click (never retried), then the legacy wait -> focus -> F2 chain.
    let stamp = std::time::Instant::now();
    if let Err(message) = input::click_point(cx, cy) {
        let report = json!({
            "success": false, "stage": "click", "error": message,
            "cell": report_cell(&target), "center": [cx, cy],
            "total_ms": started.elapsed().as_secs_f64() * 1000.0,
        });
        println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
        return 3;
    }
    let click_ms = stamp.elapsed().as_secs_f64() * 1000.0;

    let stamp = std::time::Instant::now();
    let mut editor = cell_editor();
    if editor.is_none() {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1000);
        while std::time::Instant::now() < deadline {
            editor = cell_editor();
            if editor.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    let mut f2_sent = false;
    if editor.is_none() {
        if let Ok(focused) = automation.get_focused_element() {
            let focus_on_cell = focused.has_keyboard_focus().unwrap_or(false)
                && focused.get_runtime_id().unwrap_or_default() == target.runtime_id;
            if focus_on_cell {
                f2_sent = true;
                let _ = input::edit_cell();
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(3000);
                while std::time::Instant::now() < deadline {
                    editor = cell_editor();
                    if editor.is_some() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        }
    }
    let appearance_ms = stamp.elapsed().as_secs_f64() * 1000.0;

    let Some(editor) = editor else {
        // No editor: cancel the selection and report.
        let _ = input::escape();
        std::thread::sleep(std::time::Duration::from_millis(150));
        let report = json!({
            "success": false, "stage": "editor",
            "cell": report_cell(&target), "click_ms": click_ms,
            "appearance_ms": appearance_ms, "f2_sent": f2_sent,
            "total_ms": started.elapsed().as_secs_f64() * 1000.0,
        });
        println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
        return 4;
    };

    let editor_rect = editor
        .get_bounding_rectangle()
        .map(|r| [r.get_left(), r.get_top(), r.get_right(), r.get_bottom()])
        .unwrap_or([0, 0, 0, 0]);
    let editor_runtime_id = editor.get_runtime_id().unwrap_or_default();
    let value_before = editor
        .get_pattern::<uiautomation::patterns::UIValuePattern>()
        .ok()
        .and_then(|pattern| pattern.get_value().ok());

    // Legacy `_set` for an opened editor: click the editor, confirm the
    // keyboard focus is on IT, then replace the text (one batch, never
    // replayed).
    let (ex, ey) = (
        editor_rect[0] + (editor_rect[2] - editor_rect[0]) / 2,
        editor_rect[1] + (editor_rect[3] - editor_rect[1]) / 2,
    );
    let stamp = std::time::Instant::now();
    let mut editor_focus_ok = false;
    if input::click_point(ex, ey).is_ok() {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(400);
        while std::time::Instant::now() < deadline {
            if let Ok(focused) = automation.get_focused_element() {
                if focused.get_runtime_id().unwrap_or_default() == editor_runtime_id {
                    editor_focus_ok = true;
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    let editor_click_ms = stamp.elapsed().as_secs_f64() * 1000.0;

    let stamp = std::time::Instant::now();
    let type_result = input::replace_text(&typed);
    let type_ms = stamp.elapsed().as_secs_f64() * 1000.0;

    // Give 1C time to run the query and open the suggestion surface.
    std::thread::sleep(std::time::Duration::from_millis(500));
    let value_after = editor
        .get_pattern::<uiautomation::patterns::UIValuePattern>()
        .ok()
        .and_then(|pattern| pattern.get_value().ok());

    // Diff snapshot: everything that exists now but did not before.
    let mut new_elements: Vec<serde_json::Value> = Vec::new();
    let mut new_elements_count = 0usize;
    if let Ok(condition) = automation.create_true_condition() {
        if let Ok(elements) = root.find_all(TreeScope::Descendants, &condition) {
            let mut fresh: Vec<uiautomation::UIElement> = elements
                .iter()
                .filter(|element| {
                    let kind = element
                        .get_control_type()
                        .map(|value| format!("{value:?}"))
                        .unwrap_or_default();
                    let name = element.get_name().unwrap_or_default();
                    let rect = element
                        .get_bounding_rectangle()
                        .map(|r| [r.get_left(), r.get_top(), r.get_right(), r.get_bottom()])
                        .unwrap_or_default();
                    !pre.contains(&(kind, name, rect))
                })
                .cloned()
                .collect();
            fresh.sort_by_key(|element| {
                let rect = element.get_bounding_rectangle().unwrap_or_default();
                (rect.get_top(), rect.get_left())
            });
            for element in fresh.iter().take(30) {
                let kind = element
                    .get_control_type()
                    .map(|value| format!("{value:?}"))
                    .unwrap_or_else(|_| "Unknown".into());
                let rect = element
                    .get_bounding_rectangle()
                    .map(|r| json!([r.get_left(), r.get_top(), r.get_right(), r.get_bottom()]))
                    .unwrap_or(serde_json::Value::Null);
                let children: Vec<String> = element
                    .find_all(TreeScope::Children, &condition)
                    .map(|kids| {
                        kids.iter()
                            .take(8)
                            .map(|kid| kid.get_name().unwrap_or_default())
                            .collect()
                    })
                    .unwrap_or_default();
                new_elements.push(json!({
                    "type": kind,
                    "name": element.get_name().unwrap_or_default(),
                    "rect": rect,
                    "children": children,
                }));
            }
            new_elements_count = fresh.len();
        }
    }

    // Optional final step of the fill primitive: CLICK the first
    // suggestion below the editor. For the no-op probe the first row is the
    // exact match, so committing it keeps the document semantically
    // unchanged; the click is one-shot like every input.
    let mut selected = false;
    let mut selected_name = String::new();
    let mut select_click_ms = 0.0f64;
    let mut editor_closed_after_select = false;
    if select {
        let suggestion: Option<(uiautomation::UIElement, String)> = (|| {
            let condition = automation.create_true_condition().ok()?;
            let elements = root.find_all(TreeScope::Descendants, &condition).ok()?;
            elements
                .iter()
                .filter(|element| {
                    if !matches!(element.get_control_type(), Ok(ControlType::Custom)) {
                        return false;
                    }
                    let name = element.get_name().unwrap_or_default();
                    if name.is_empty() {
                        return false;
                    }
                    let Ok(rect) = element.get_bounding_rectangle() else {
                        return false;
                    };
                    // Suggestion rows sit BELOW the editor, in the
                    // dropdown band, wide rows (~29 px tall).
                    rect.get_top() >= editor_rect[3]
                        && rect.get_bottom() - rect.get_top() == 29
                        && rect.get_width() > 300
                })
                .map(|element| (element.clone(), element.get_name().unwrap_or_default()))
                .next()
        })();
        if let Some((element, name)) = suggestion {
            selected_name = name.clone();
            let rect = element
                .get_bounding_rectangle()
                .map(|r| [r.get_left(), r.get_top(), r.get_right(), r.get_bottom()])
                .unwrap_or([0, 0, 0, 0]);
            let (sx, sy) = (rect[0] + (rect[2] - rect[0]) / 2, rect[1] + (rect[3] - rect[1]) / 2);
            let stamp = std::time::Instant::now();
            if input::click_point(sx, sy).is_ok() {
                selected = true;
                std::thread::sleep(std::time::Duration::from_millis(400));
                editor_closed_after_select = cell_editor().is_none();
            }
            select_click_ms = stamp.elapsed().as_secs_f64() * 1000.0;
        }
    }

    // ESC the suggestion list and the editor away (max two presses), then
    // verify the cell did not change.
    let mut esc_count = 0;
    if !(select && editor_closed_after_select) {
        for _ in 0..2 {
            if input::escape().is_err() {
                break;
            }
            esc_count += 1;
            std::thread::sleep(std::time::Duration::from_millis(250));
            if cell_editor().is_none() {
                break;
            }
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(200));

    let after_rows = read::item_rows(&root).unwrap_or_default();
    let after_name = after_rows
        .get(row.wrapping_sub(1))
        .and_then(|r| r.get(col.wrapping_sub(1)))
        .map(|cell| cell.name.clone())
        .unwrap_or_default();
    let unchanged = after_name == target.name;

    let report = json!({
        "success": type_result.is_ok() && unchanged,
        "cell": report_cell(&target),
        "typed": typed,
        "click_ms": click_ms,
        "appearance_ms": appearance_ms,
        "f2_sent": f2_sent,
        "editor": {
            "rect": editor_rect,
            "runtime_id": editor_runtime_id,
            "value_before": value_before,
        },
        "editor_click_ms": editor_click_ms,
        "editor_focus_ok": editor_focus_ok,
        "type_result": type_result.err(),
        "type_ms": type_ms,
        "value_after": value_after,
        "select_requested": select,
        "selected": selected,
        "selected_name": selected_name,
        "select_click_ms": select_click_ms,
        "editor_closed_after_select": editor_closed_after_select,
        "new_elements_count": new_elements_count,
        "new_elements": new_elements,
        "esc_count": esc_count,
        "after_name": after_name,
        "unchanged": unchanged,
        "total_ms": started.elapsed().as_secs_f64() * 1000.0,
    });
    println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
    if unchanged {
        0
    } else {
        4
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_default();
    match command.as_str() {
        "targets" => std::process::exit(cmd_targets()),
        "plan" => {
            let mut report = String::new();
            let mut rest = args;
            while let Some(flag) = rest.next() {
                match flag.as_str() {
                    "--report" => {
                        if let Some(text) = rest.next() {
                            report = text;
                        }
                    }
                    other => eprintln!("unknown flag {other:?}"),
                }
            }
            if report.is_empty() {
                eprintln!("usage: chrysaor-uia plan --report doc.json");
                std::process::exit(2);
            }
            std::process::exit(cmd_plan(&report));
        }
        "inspect" => {
            let mut hwnd: isize = 0;
            let mut full = false;
            let mut activate = false;
            let mut rest = args;
            while let Some(flag) = rest.next() {
                if flag == "--hwnd" {
                    if let Some(text) = rest.next() {
                        hwnd = text.parse().unwrap_or(0);
                    }
                } else if flag == "--full" {
                    full = true;
                } else if flag == "--activate" {
                    activate = true;
                } else {
                    eprintln!("unknown flag {flag:?}");
                }
            }
            if hwnd == 0 {
                eprintln!("usage: chrysaor-uia inspect --hwnd N [--full] [--activate]");
                std::process::exit(2);
            }
            std::process::exit(cmd_inspect(hwnd, full, activate));
        }
        "grid" => {
            let mut hwnd: isize = 0;
            let mut rest = args;
            while let Some(flag) = rest.next() {
                if flag == "--hwnd" {
                    if let Some(text) = rest.next() {
                        hwnd = text.parse().unwrap_or(0);
                    }
                } else {
                    eprintln!("unknown flag {flag:?}");
                }
            }
            if hwnd == 0 {
                eprintln!("usage: chrysaor-uia grid --hwnd N");
                std::process::exit(2);
            }
            let target = match find_target(hwnd) {
                Ok(target) => target,
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error }));
                    std::process::exit(2);
                }
            };
            let screen = match uia_driver::UiaScreen::bind(target) {
                Ok(screen) => screen,
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error.to_string() }));
                    std::process::exit(2);
                }
            };
            match screen.debug_grid() {
                Ok(value) => {
                    print_json(&json!({ "success": true, "grid": value }));
                    std::process::exit(0);
                }
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error.to_string() }));
                    std::process::exit(error.exit_code());
                }
            }
        }
        "table" => {            let mut hwnd: isize = 0;
            let mut rest = args;
            while let Some(flag) = rest.next() {
                if flag == "--hwnd" {
                    if let Some(text) = rest.next() {
                        hwnd = text.parse().unwrap_or(0);
                    }
                } else {
                    eprintln!("unknown flag {flag:?}");
                }
            }
            if hwnd == 0 {
                eprintln!("usage: chrysaor-uia table --hwnd N");
                std::process::exit(2);
            }
            let target = match find_target(hwnd) {
                Ok(target) => target,
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error }));
                    std::process::exit(2);
                }
            };
            let screen = match uia_driver::UiaScreen::bind(target) {
                Ok(screen) => screen,
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error.to_string() }));
                    std::process::exit(2);
                }
            };
            match screen.debug_table() {
                Ok(value) => {
                    print_json(&json!({ "success": true, "table": value }));
                    std::process::exit(0);
                }
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error.to_string() }));
                    std::process::exit(error.exit_code());
                }
            }
        }
        "header-suggest" => {
            let mut hwnd: isize = 0;
            let mut field = String::new();
            let mut query = String::new();
            let mut activate = false;
            let mut rest = args;
            while let Some(flag) = rest.next() {
                match flag.as_str() {
                    "--hwnd" => {
                        if let Some(text) = rest.next() {
                            hwnd = text.parse().unwrap_or(0);
                        }
                    }
                    "--field" => {
                        if let Some(text) = rest.next() {
                            field = text;
                        }
                    }
                    "--query" => {
                        if let Some(text) = rest.next() {
                            query = text;
                        }
                    }
                    "--activate" => activate = true,
                    other => eprintln!("unknown flag {other:?}"),
                }
            }
            let Some(field) = header_field(&field) else {
                eprintln!(
                    "usage: chrysaor-uia header-suggest --hwnd N --field warehouse|purpose --query TEXT [--activate]"
                );
                std::process::exit(2);
            };
            if hwnd == 0 {
                eprintln!(
                    "usage: chrysaor-uia header-suggest --hwnd N --field warehouse|purpose --query TEXT [--activate]"
                );
                std::process::exit(2);
            }
            if activate {
                if let Err(error) = window::activate(hwnd) {
                    print_json(&json!({ "success": false, "error": error }));
                    std::process::exit(3);
                }
            }
            let target = match find_target(hwnd) {
                Ok(target) => target,
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error }));
                    std::process::exit(2);
                }
            };
            let mut screen = match uia_driver::UiaScreen::bind(target) {
                Ok(screen) => screen,
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error.to_string() }));
                    std::process::exit(2);
                }
            };
            match screen.debug_header_suggest(field, &query) {
                Ok(value) => {
                    print_json(&json!({ "success": true, "probe": value }));
                    std::process::exit(0);
                }
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error.to_string() }));
                    std::process::exit(error.exit_code());
                }
            }
        }
        "costs" => {
            let mut hwnd: isize = 0;
            let mut activate = false;
            let mut rest = args;
            while let Some(flag) = rest.next() {
                match flag.as_str() {
                    "--hwnd" => {
                        if let Some(text) = rest.next() {
                            hwnd = text.parse().unwrap_or(0);
                        }
                    }
                    "--activate" => activate = true,
                    other => eprintln!("unknown flag {other:?}"),
                }
            }
            if hwnd == 0 {
                eprintln!("usage: chrysaor-uia costs --hwnd N [--activate]");
                std::process::exit(2);
            }
            if activate {
                if let Err(error) = window::activate(hwnd) {
                    print_json(&json!({ "success": false, "error": error }));
                    std::process::exit(3);
                }
            }
            let target = match find_target(hwnd) {
                Ok(target) => target,
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error }));
                    std::process::exit(2);
                }
            };
            let mut screen = match uia_driver::UiaScreen::bind(target) {
                Ok(screen) => screen,
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error.to_string() }));
                    std::process::exit(2);
                }
            };
            match screen.debug_costs() {
                Ok(value) => {
                    print_json(&json!({ "success": true, "costs": value }));
                    std::process::exit(0);
                }
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error.to_string() }));
                    std::process::exit(error.exit_code());
                }
            }
        }
        "picker" => {
            let mut hwnd: isize = 0;
            let mut field = String::new();
            let mut rest = args;
            while let Some(flag) = rest.next() {
                match flag.as_str() {
                    "--hwnd" => {
                        if let Some(text) = rest.next() {
                            hwnd = text.parse().unwrap_or(0);
                        }
                    }
                    "--field" => {
                        if let Some(text) = rest.next() {
                            field = text;
                        }
                    }
                    other => eprintln!("unknown flag {other:?}"),
                }
            }
            let Some(field) = header_field(&field) else {
                eprintln!("usage: chrysaor-uia picker --hwnd N --field group|article|debit|department");
                std::process::exit(2);
            };
            if hwnd == 0 {
                eprintln!("usage: chrysaor-uia picker --hwnd N --field group|article|debit|department");
                std::process::exit(2);
            }
            let target = match find_target(hwnd) {
                Ok(target) => target,
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error }));
                    std::process::exit(2);
                }
            };
            let mut screen = match uia_driver::UiaScreen::bind(target) {
                Ok(screen) => screen,
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error.to_string() }));
                    std::process::exit(2);
                }
            };
            match screen.debug_picker(field) {
                Ok(value) => {
                    print_json(&json!({ "success": true, "picker": value }));
                    std::process::exit(0);
                }
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error.to_string() }));
                    std::process::exit(error.exit_code());
                }
            }
        }
        "costs-open" => {
            let mut hwnd: isize = 0;
            let mut action = "click".to_string();
            let mut rest = args;
            while let Some(flag) = rest.next() {
                match flag.as_str() {
                    "--hwnd" => {
                        if let Some(text) = rest.next() {
                            hwnd = text.parse().unwrap_or(0);
                        }
                    }
                    "--action" => {
                        if let Some(text) = rest.next() {
                            action = text;
                        }
                    }
                    other => eprintln!("unknown flag {other:?}"),
                }
            }
            if hwnd == 0 {
                eprintln!("usage: chrysaor-uia costs-open --hwnd N [--action click|enter|invoke]");
                std::process::exit(2);
            }
            let target = match find_target(hwnd) {
                Ok(target) => target,
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error }));
                    std::process::exit(2);
                }
            };
            let mut screen = match uia_driver::UiaScreen::bind(target) {
                Ok(screen) => screen,
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error.to_string() }));
                    std::process::exit(2);
                }
            };
            match screen.debug_open_costs(&action) {
                Ok(value) => {
                    let opened = value
                        .get("opened")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false);
                    print_json(&json!({ "success": opened, "open": value }));
                    std::process::exit(if opened { 0 } else { 3 });
                }
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error.to_string() }));
                    std::process::exit(error.exit_code());
                }
            }
        }
        "costs-read" => {
            let mut hwnd: isize = 0;
            let mut rest = args;
            while let Some(flag) = rest.next() {
                match flag.as_str() {
                    "--hwnd" => {
                        if let Some(text) = rest.next() {
                            hwnd = text.parse().unwrap_or(0);
                        }
                    }
                    other => eprintln!("unknown flag {other:?}"),
                }
            }
            if hwnd == 0 {
                eprintln!("usage: chrysaor-uia costs-read --hwnd N");
                std::process::exit(2);
            }
            let target = match find_target(hwnd) {
                Ok(target) => target,
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error }));
                    std::process::exit(2);
                }
            };
            let mut screen = match uia_driver::UiaScreen::bind(target) {
                Ok(screen) => screen,
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error.to_string() }));
                    std::process::exit(2);
                }
            };
            match screen.debug_costs_current() {
                Ok(value) => {
                    print_json(&json!({ "success": true, "costs": value }));
                    std::process::exit(0);
                }
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error.to_string() }));
                    std::process::exit(error.exit_code());
                }
            }
        }
        "dropdown" => {
            let mut hwnd: isize = 0;
            let mut field = String::new();
            let mut rest = args;
            while let Some(flag) = rest.next() {
                match flag.as_str() {
                    "--hwnd" => {
                        if let Some(text) = rest.next() {
                            hwnd = text.parse().unwrap_or(0);
                        }
                    }
                    "--field" => {
                        if let Some(text) = rest.next() {
                            field = text;
                        }
                    }
                    other => eprintln!("unknown flag {other:?}"),
                }
            }
            let Some(field) = header_field(&field) else {
                eprintln!("usage: chrysaor-uia dropdown --hwnd N --field warehouse|purpose");
                std::process::exit(2);
            };
            if hwnd == 0 {
                eprintln!("usage: chrysaor-uia dropdown --hwnd N --field warehouse|purpose");
                std::process::exit(2);
            }
            let target = match find_target(hwnd) {
                Ok(target) => target,
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error }));
                    std::process::exit(2);
                }
            };
            let mut screen = match uia_driver::UiaScreen::bind(target) {
                Ok(screen) => screen,
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error.to_string() }));
                    std::process::exit(2);
                }
            };
            match screen.debug_dropdown(field) {
                Ok(value) => {
                    print_json(&json!({ "success": true, "dropdown": value }));
                    std::process::exit(0);
                }
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error.to_string() }));
                    std::process::exit(error.exit_code());
                }
            }
        }
        "run" => {
            let mut hwnd: isize = 0;
            let mut report = String::new();
            let mut journal = String::new();
            let mut supervised = false;
            let mut require_costs = false;
            let mut stop_after_create = false;
            let mut activate = false;
            let mut rest = args;
            while let Some(flag) = rest.next() {
                match flag.as_str() {
                    "--hwnd" => {
                        if let Some(text) = rest.next() {
                            hwnd = text.parse().unwrap_or(0);
                        }
                    }
                    "--report" => {
                        if let Some(text) = rest.next() {
                            report = text;
                        }
                    }
                    "--journal" => {
                        if let Some(text) = rest.next() {
                            journal = text;
                        }
                    }
                    "--supervised" => supervised = true,
                    "--require-costs" => require_costs = true,
                    "--stop-after-create" => stop_after_create = true,
                    "--activate" => activate = true,
                    other => eprintln!("unknown flag {other:?}"),
                }
            }
            if hwnd == 0 || report.is_empty() || journal.is_empty() {
                eprintln!(
                    "usage: chrysaor-uia run --hwnd N --report doc.json --journal job.json --supervised [--require-costs] [--stop-after-create] [--activate]"
                );
                std::process::exit(2);
            }
            std::process::exit(cmd_run(RunArgs {
                hwnd,
                report,
                journal,
                supervised,
                require_costs,
                stop_after_create,
                activate,
            }));
        }
        "form" => {
            let mut hwnd: isize = 0;
            let mut rest = args;
            while let Some(flag) = rest.next() {
                if flag == "--hwnd" {
                    if let Some(text) = rest.next() {
                        hwnd = text.parse().unwrap_or(0);
                    }
                } else {
                    eprintln!("unknown flag {flag:?}");
                }
            }
            if hwnd == 0 {
                eprintln!("usage: uia-spike form --hwnd N");
                std::process::exit(2);
            }
            std::process::exit(cmd_form(hwnd));
        }
        "verify" => {
            let mut hwnd: isize = 0;
            let mut expect = String::new();
            let mut automatic = Vec::new();
            let mut empty = Vec::new();
            let mut rest = args;
            while let Some(flag) = rest.next() {
                match flag.as_str() {
                    "--hwnd" => {
                        if let Some(text) = rest.next() {
                            hwnd = text.parse().unwrap_or(0);
                        }
                    }
                    "--expect" => {
                        if let Some(text) = rest.next() {
                            expect = text.clone();
                        }
                    }
                    "--automatic" => {
                        if let Some(text) = rest.next() {
                            automatic = text.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
                        }
                    }
                    "--empty" => {
                        if let Some(text) = rest.next() {
                            empty = text.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
                        }
                    }
                    other => eprintln!("unknown flag {other:?}"),
                }
            }
            if hwnd == 0 || expect.is_empty() {
                eprintln!("usage: uia-spike verify --hwnd N --expect doc.json [--automatic unit] [--empty product,number]");
                std::process::exit(2);
            }
            std::process::exit(cmd_verify(hwnd, &expect, automatic, empty));
        }
        "cell" => {
            let mut hwnd: isize = 0;
            let mut row: usize = 1;
            let mut col: usize = 2;
            let mut rest = args;
            while let Some(flag) = rest.next() {
                match flag.as_str() {
                    "--hwnd" => {
                        if let Some(text) = rest.next() {
                            hwnd = text.parse().unwrap_or(0);
                        }
                    }
                    "--row" => {
                        if let Some(text) = rest.next() {
                            row = text.parse().unwrap_or(1);
                        }
                    }
                    "--col" => {
                        if let Some(text) = rest.next() {
                            col = text.parse().unwrap_or(2);
                        }
                    }
                    other => eprintln!("unknown flag {other:?}"),
                }
            }
            if hwnd == 0 {
                eprintln!("usage: uia-spike cell --hwnd N [--row R] [--col C]");
                std::process::exit(2);
            }
            std::process::exit(cmd_cell(hwnd, row, col));
        }
        "cell-suggest" => {
            let mut hwnd: isize = 0;
            let mut row: usize = 0;
            let mut key = String::new();
            let mut query = String::new();
            let mut select = false;
            let mut enter = false;
            let mut down = false;
            let mut activate = false;
            let mut rest = args;
            while let Some(flag) = rest.next() {
                match flag.as_str() {
                    "--hwnd" => {
                        if let Some(text) = rest.next() {
                            hwnd = text.parse().unwrap_or(0);
                        }
                    }
                    "--row" => {
                        if let Some(text) = rest.next() {
                            row = text.parse().unwrap_or(0);
                        }
                    }
                    "--key" => {
                        if let Some(text) = rest.next() {
                            key = text;
                        }
                    }
                    "--query" => {
                        if let Some(text) = rest.next() {
                            query = text;
                        }
                    }
                    "--select" => select = true,
                    "--enter" => enter = true,
                    "--down" => down = true,
                    "--activate" => activate = true,
                    other => eprintln!("unknown flag {other:?}"),
                }
            }
            let Some(key) = cell_key(&key) else {
                eprintln!(
                    "usage: chrysaor-uia cell-suggest --hwnd N --row 0 --key name --query TEXT [--select|--enter] [--activate]"
                );
                std::process::exit(2);
            };
            if hwnd == 0 {
                eprintln!(
                    "usage: chrysaor-uia cell-suggest --hwnd N --row 0 --key name --query TEXT [--select|--enter] [--activate]"
                );
                std::process::exit(2);
            }
            if activate {
                if let Err(error) = window::activate(hwnd) {
                    print_json(&json!({ "success": false, "error": error }));
                    std::process::exit(3);
                }
            }
            let target = match find_target(hwnd) {
                Ok(target) => target,
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error }));
                    std::process::exit(2);
                }
            };
            let mut screen = match uia_driver::UiaScreen::bind(target) {
                Ok(screen) => screen,
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error.to_string() }));
                    std::process::exit(2);
                }
            };
            match screen.debug_cell_suggest(row, key, &query, select, enter, down) {
                Ok(value) => {
                    print_json(&json!({ "success": true, "probe": value }));
                    std::process::exit(0);
                }
                Err(error) => {
                    print_json(&json!({ "success": false, "error": error.to_string() }));
                    std::process::exit(error.exit_code());
                }
            }
        }
        "suggest" => {
            let mut hwnd: isize = 0;
            let mut row: usize = 1;
            let mut col: usize = 2;
            let mut select = false;
            let mut rest = args;
            while let Some(flag) = rest.next() {
                match flag.as_str() {
                    "--hwnd" => {
                        if let Some(text) = rest.next() {
                            hwnd = text.parse().unwrap_or(0);
                        }
                    }
                    "--row" => {
                        if let Some(text) = rest.next() {
                            row = text.parse().unwrap_or(1);
                        }
                    }
                    "--col" => {
                        if let Some(text) = rest.next() {
                            col = text.parse().unwrap_or(2);
                        }
                    }
                    "--select" => select = true,
                    other => eprintln!("unknown flag {other:?}"),
                }
            }
            if hwnd == 0 {
                eprintln!("usage: uia-spike suggest --hwnd N [--row R] [--col C] [--select]");
                std::process::exit(2);
            }
            std::process::exit(cmd_suggest(hwnd, row, col, select));
        }
        "move" => {
            let mut x: i32 = 0;
            let mut y: i32 = 0;
            let mut rest = args;
            while let Some(flag) = rest.next() {
                match flag.as_str() {
                    "--x" => {
                        if let Some(text) = rest.next() {
                            x = text.parse().unwrap_or(0);
                        }
                    }
                    "--y" => {
                        if let Some(text) = rest.next() {
                            y = text.parse().unwrap_or(0);
                        }
                    }
                    other => eprintln!("unknown flag {other:?}"),
                }
            }
            let report = match input::move_probe(x, y) {
                Ok((samples, settled)) => json!({
                    "success": true, "target": [x, y], "settled": settled,
                    "samples": samples.iter().take(6).map(|(sx, sy)| json!([sx, sy])).collect::<Vec<_>>(),
                    "sample_count": samples.len(),
                }),
                Err(error) => json!({ "success": false, "error": error }),
            };
            println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
            std::process::exit(if report["success"] == json!(true) { 0 } else { 3 });
        }
        "bench" => {
            let mut hwnd: isize = 0;
            let mut rounds: usize = 3;
            let mut write = false;
            let mut rest = args;
            while let Some(flag) = rest.next() {
                match flag.as_str() {
                    "--hwnd" => {
                        if let Some(text) = rest.next() {
                            hwnd = text.parse().unwrap_or(0);
                        }
                    }
                    "--rounds" => {
                        if let Some(text) = rest.next() {
                            rounds = text.parse().unwrap_or(3);
                        }
                    }
                    "--write" => write = true,
                    other => eprintln!("unknown flag {other:?}"),
                }
            }
            if hwnd == 0 {
                eprintln!("usage: uia-spike bench --hwnd N [--rounds K] [--write]");
                std::process::exit(2);
            }
            std::process::exit(cmd_bench(hwnd, rounds, write));
        }
        "tree" | "find" | "subtree" | "set" => {
            let mut hwnd: isize = 0;
            let mut depth: usize = 5;
            let mut search_depth: usize = 10;
            let mut name = String::new();
            let mut value = String::new();
            let mut rest = args;
            while let Some(flag) = rest.next() {
                match flag.as_str() {
                    "--hwnd" => {
                        if let Some(text) = rest.next() {
                            hwnd = text.parse().unwrap_or(0);
                        }
                    }
                    "--depth" => {
                        if let Some(text) = rest.next() {
                            depth = text.parse().unwrap_or(5);
                        }
                    }
                    "--search-depth" => {
                        if let Some(text) = rest.next() {
                            search_depth = text.parse().unwrap_or(10);
                        }
                    }
                    "--name" => {
                        if let Some(text) = rest.next() {
                            name = text;
                        }
                    }
                    "--value" => {
                        if let Some(text) = rest.next() {
                            value = text;
                        }
                    }
                    other => eprintln!("unknown flag {other:?}"),
                }
            }
            if hwnd == 0 {
                eprintln!(
                    "usage: chrysaor-uia <targets | plan --report doc.json \
                     | inspect --hwnd N \
                     | run --hwnd N --report doc.json --journal job.json --supervised \
                     | tree --hwnd N --depth D \
                     | find --hwnd N --name TEXT --depth D \
                     | subtree --hwnd N --name TEXT --depth D \
                     | set --hwnd N --name TEXT --value TEXT --depth D>"
                );
                std::process::exit(2);
            }
            let code = match command.as_str() {
                "tree" => cmd_tree(hwnd, depth),
                "find" => cmd_find(hwnd, &name, depth),
                "set" => cmd_set(hwnd, &name, &value, depth),
                _ => cmd_subtree(hwnd, &name, search_depth, depth),
            };
            std::process::exit(code);
        }
        other => {
            eprintln!("usage: uia-spike <targets|tree|find|subtree|set> (got {other:?})");
            std::process::exit(2);
        }
    }
}

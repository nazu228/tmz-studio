//! Input simulation with the legacy safety doctrine (Phase 5 lab).
//!
//! Port of the ctypes layer of `autopilot_windows.py`: absolute mouse moves
//! over the virtual desktop, physical-cursor verification before every
//! click, and unicode key events. The doctrine is unchanged: an input that
//! Windows did not confirm is NEVER retried — the caller must surface it
//! (legacy raises NeedsHelp; the engine stops and asks the user).

use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSE_EVENT_FLAGS, MOUSEINPUT,
    VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetPhysicalCursorPos, GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

const INPUT_SIZE: i32 = std::mem::size_of::<INPUT>() as i32;

/// Python `round()`: banker's rounding on halves.
pub fn py_round(value: f64) -> f64 {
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

fn mouse_input(dx: i32, dy: i32, data: u32, extra: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: windows::Win32::UI::Input::KeyboardAndMouse::INPUT_TYPE(0),
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: MOUSEEVENTF_MOVE
                    | MOUSEEVENTF_ABSOLUTE
                    | MOUSEEVENTF_VIRTUALDESK
                    | extra,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Absolute click at screen point (x, y), legacy `click_point` semantics:
/// 1. the point must be inside the virtual desktop;
/// 2. one absolute MOVE; the physical cursor is then *observed* (up to 16
///    samples, 20 ms apart) until it reaches the point — a movement that
///    never confirms is an error, never retried;
/// 3. one more cursor check right before the press (the cursor may have
///    been stolen);
/// 4. LEFTDOWN + LEFTUP; a partial press is neutralized with a LEFTUP
///    release and reported.
pub fn click_point(x: i32, y: i32) -> Result<(), String> {
    unsafe {
        let (dx, dy) = move_cursor(x, y)?;
        let down = mouse_input(dx, dy, 0, MOUSEEVENTF_LEFTDOWN);
        let up = mouse_input(dx, dy, 0, MOUSEEVENTF_LEFTUP);
        if SendInput(&[down, up], INPUT_SIZE) != 2 {
            let release = mouse_input(0, 0, 0, MOUSEEVENTF_LEFTUP);
            let _ = SendInput(&[release], INPUT_SIZE);
            return Err("Windows не подтвердила адресное нажатие. Повтор запрещён.".into());
        }
        Ok(())
    }
}

/// Absolute move + physical-cursor confirmation shared by click and wheel.
/// Returns the normalized virtual-desktop coordinates used by SendInput.
fn move_cursor(x: i32, y: i32) -> Result<(i32, i32), String> {
    unsafe {
        let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if width < 2 || height < 2 || !(left..left + width).contains(&x) || !(top..top + height).contains(&y) {
            return Err("Геометрия элемента вне рабочего стола".into());
        }
        let dx = py_round((x - left) as f64 * 65535.0 / (width - 1) as f64) as i32;
        let dy = py_round((y - top) as f64 * 65535.0 / (height - 1) as f64) as i32;

        let movement = mouse_input(dx, dy, 0, MOUSE_EVENT_FLAGS(0));
        if SendInput(&[movement], INPUT_SIZE) != 1 {
            return Err("Windows не подтвердила перемещение курсора".into());
        }

        let mut point = POINT::default();
        let mut settled = false;
        for attempt in 0..16 {
            if !GetPhysicalCursorPos(&mut point).is_ok() {
                return Err("Не прочитана физическая позиция курсора; нажатие отменено".into());
            }
            if (point.x - x).abs() <= 1 && (point.y - y).abs() <= 1 {
                settled = true;
                break;
            }
            if attempt < 15 {
                thread::sleep(Duration::from_millis(20));
            }
        }
        if !settled {
            return Err(format!(
                "Геометрия ввода не совпала с UIA: expected=({x},{y}) cursor=({},{}), desktop=({left},{top},{width},{height})",
                point.x, point.y
            ));
        }
        // The cursor may have been moved between the observation and the
        // input; observe once more and abort if so.
        if !GetPhysicalCursorPos(&mut point).is_ok()
            || (point.x - x).abs() > 1
            || (point.y - y).abs() > 1
        {
            return Err("Курсор переместился перед нажатием; нажатие отменено".into());
        }
        Ok((dx, dy))
    }
}

/// Turn the mouse wheel over (x, y): positive `notches` scroll up, negative
/// scroll down. A wheel turn changes no document data, so — unlike clicks —
/// it is safe to repeat; the engine uses it to bring virtualized table rows
/// back into the UIA tree before the final read-back.
pub fn wheel_at(x: i32, y: i32, notches: i32) -> Result<(), String> {
    if notches == 0 {
        return Ok(());
    }
    unsafe {
        let (dx, dy) = move_cursor(x, y)?;
        let wheel = mouse_input(dx, dy, (notches * 120) as u32, MOUSEEVENTF_WHEEL);
        if SendInput(&[wheel], INPUT_SIZE) != 1 {
            return Err("Windows не подтвердила поворот колеса".into());
        }
        Ok(())
    }
}

/// Move a focused 1C table to its first (`first: true`) or last row via
/// Ctrl+Home / Ctrl+End. Navigation only — it never changes document data,
/// so the same class as the wheel: safe to repeat, still guarded by the
/// caller. Used when a build hides the ScrollPattern and ignores the wheel.
pub fn table_jump(first: bool) -> Result<(), String> {
    let (modifier, key) = if first { (0x11u16, 0x24u16) } else { (0x11u16, 0x23u16) };
    keys(&[
        (modifier, 0, KEYBD_EVENT_FLAGS(0)),
        (key, 0, KEYBD_EVENT_FLAGS(0)),
        (key, 0, KEYEVENTF_KEYUP),
        (modifier, 0, KEYEVENTF_KEYUP),
    ])
}

/// Diagnostic move-only probe: absolute MOVE to (x, y), then observe the
/// physical cursor; never presses anything. Returns the observed samples.
pub fn move_probe(x: i32, y: i32) -> Result<(Vec<(i32, i32)>, bool), String> {
    unsafe {
        let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if width < 2 || height < 2 {
            return Err("Геометрия элемента вне рабочего стола".into());
        }
        let dx = py_round((x - left) as f64 * 65535.0 / (width - 1) as f64) as i32;
        let dy = py_round((y - top) as f64 * 65535.0 / (height - 1) as f64) as i32;

        let movement = mouse_input(dx, dy, 0, MOUSE_EVENT_FLAGS(0));
        if SendInput(&[movement], INPUT_SIZE) != 1 {
            return Err("Windows не подтвердила перемещение курсора".into());
        }

        let mut point = POINT::default();
        let mut samples = Vec::new();
        let mut settled = false;
        for attempt in 0..16 {
            if !GetPhysicalCursorPos(&mut point).is_ok() {
                return Err("Не прочитана физическая позиция курсора".into());
            }
            samples.push((point.x, point.y));
            if (point.x - x).abs() <= 1 && (point.y - y).abs() <= 1 {
                settled = true;
                break;
            }
            if attempt < 15 {
                thread::sleep(Duration::from_millis(20));
            }
        }
        Ok((samples, settled))
    }
}

/// One key event: virtual-key code, KEYEVENTF_KEYUP for the release.
/// One key event: virtual-key code, scan code and flags as given.
fn key_event(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: windows::Win32::UI::Input::KeyboardAndMouse::INPUT_TYPE(1),
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn key_input(vk: u16, up: bool) -> INPUT {
    key_event(vk, 0, if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) })
}

/// Legacy `keys()`: one SendInput batch of (vk, scan, flags) triples; on
/// partial input release Ctrl and Tab (the only modifiers the engine can
/// leave pressed) and never replay.
pub fn keys(events: &[(u16, u16, KEYBD_EVENT_FLAGS)]) -> Result<(), String> {
    unsafe {
        let inputs: Vec<INPUT> = events
            .iter()
            .map(|(vk, scan, flags)| key_event(*vk, *scan, *flags))
            .collect();
        if SendInput(&inputs, INPUT_SIZE) != inputs.len() as u32 {
            let cleanup = [
                key_event(0x11, 0, KEYEVENTF_KEYUP),
                key_event(9, 0, KEYEVENTF_KEYUP),
            ];
            let _ = SendInput(&cleanup, INPUT_SIZE);
            return Err("Windows не подтвердила фиксацию значения".into());
        }
        Ok(())
    }
}

/// Legacy `edit_cell()`: F2 down/up.
pub fn edit_cell() -> Result<(), String> {
    keys(&[
        (0x71, 0, KEYBD_EVENT_FLAGS(0)),
        (0x71, 0, KEYEVENTF_KEYUP),
    ])
}

/// Legacy `replace_text()`: Ctrl+A, then the value typed as
/// KEYEVENTF_UNICODE utf-16 code units. Guard: more than 1000 chars or
/// any control character is refused.
pub fn replace_text(value: &str) -> Result<(), String> {
    if value.chars().count() > 1000 || value.chars().any(|c| (c as u32) < 32) {
        return Err("Значение слишком длинное или содержит управляющие символы".into());
    }
    let mut events: Vec<(u16, u16, KEYBD_EVENT_FLAGS)> = vec![
        (0x11, 0, KEYBD_EVENT_FLAGS(0)),
        (0x41, 0, KEYBD_EVENT_FLAGS(0)),
        (0x41, 0, KEYEVENTF_KEYUP),
        (0x11, 0, KEYEVENTF_KEYUP),
    ];
    for unit in value.encode_utf16() {
        events.push((0, unit, KEYEVENTF_UNICODE));
        events.push((0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
    }
    keys(&events)
}

/// Legacy `replace_masked_date()`: type the date through the 1C masked
/// editor as `DDMMYYYYHHMMSS` virtual-key digits (Ctrl+A first). Accepts the
/// legacy dotted form and the canonical ISO form.
pub fn replace_masked_date(value: &str) -> Result<(), String> {
    let raw = value
        .replace('\u{a0}', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let (date_part, time_part) = match raw.split_once([' ', 'T']) {
        Some((date, time)) => (date.to_string(), time.to_string()),
        None => (raw.clone(), String::new()),
    };
    let numbers = |text: &str, separator: char| -> Vec<u32> {
        text.split(separator)
            .filter(|part| !part.is_empty())
            .filter_map(|part| part.parse::<u32>().ok())
            .collect()
    };
    let (day, month, year) = if date_part.contains('.') {
        let parts = numbers(&date_part, '.');
        match parts.as_slice() {
            [day, month, year] => (*day, *month, *year),
            _ => return Err("Не распознана дата для ввода".into()),
        }
    } else if date_part.contains('-') {
        let parts = numbers(&date_part, '-');
        match parts.as_slice() {
            [year, month, day] => (*day, *month, *year),
            _ => return Err("Не распознана дата для ввода".into()),
        }
    } else {
        return Err("Не распознана дата для ввода".into());
    };
    let time = numbers(&time_part, ':');
    let (hour, minute, second) = match time.as_slice() {
        [] => (0, 0, 0),
        [hour, minute] => (*hour, *minute, 0),
        [hour, minute, second] => (*hour, *minute, *second),
        _ => return Err("Не распознано время для ввода".into()),
    };
    if !(1..=31).contains(&day) || !(1..=12).contains(&month) || year < 1900 || hour > 23 || minute > 59 || second > 59 {
        return Err("Не распознана дата для ввода".into());
    }
    let digits = format!("{day:02}{month:02}{year:04}{hour:02}{minute:02}{second:02}");
    let mut events: Vec<(u16, u16, KEYBD_EVENT_FLAGS)> = vec![
        (0x11, 0, KEYBD_EVENT_FLAGS(0)),
        (0x41, 0, KEYBD_EVENT_FLAGS(0)),
        (0x41, 0, KEYEVENTF_KEYUP),
        (0x11, 0, KEYEVENTF_KEYUP),
    ];
    for digit in digits.chars() {
        let vk = digit as u16;
        events.push((vk, 0, KEYBD_EVENT_FLAGS(0)));
        events.push((vk, 0, KEYEVENTF_KEYUP));
    }
    keys(&events)
}

/// Press and release one key (legacy `self.keys([(vk, 0, 0), (vk, 0, 2)])`).
pub fn commit_tab() -> Result<(), String> {
    // Legacy commit_tab: Tab leaves the in-cell editor and moves focus to
    // the next column (quantity). Never used to pick a suggestion.
    tap_key(0x09)
}

pub fn tap_key(vk: u16) -> Result<(), String> {
    unsafe {
        let events = [key_input(vk, false), key_input(vk, true)];
        if SendInput(&events, INPUT_SIZE) != 2 {
            // Release the key on partial input; never replay.
            let _ = SendInput(&[key_input(vk, true)], INPUT_SIZE);
            return Err("Windows не подтвердила фиксацию значения".into());
        }
        Ok(())
    }
}

/// Cancel an in-place editor without committing anything.
pub fn escape() -> Result<(), String> {
    tap_key(0x1B)
}

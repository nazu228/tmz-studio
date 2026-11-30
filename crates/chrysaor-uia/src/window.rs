//! 1C window discovery (port of `WinAPI.targets` / `city_title_allowed`).
//!
//! The engine binds one exact base window — the title is never widened via
//! learned rules — and every guard re-checks pid/exe/creation time so a
//! restart of 1C cannot be silently adopted.

use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HWND, LPARAM};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindow,
    SW_RESTORE,
};

/// Default 1C window title used by the local workflow. Deployments override
/// it via the desktop profile (`set_city_title`) or `TMZ_1C_TITLE`; the exact
/// match is still mandatory, never widened via learned rules.
pub const CITY_TITLE: &str = "Demo 1C";

/// Desktop profile override, set by the app shell (survives the whole
/// process lifetime). Checked before the environment variable.
static TITLE_OVERRIDE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Set the exact 1C base-window title for this process. The first call wins;
/// the profile is loaded once at startup, before any engine run.
pub fn set_city_title(title: String) {
    let _ = TITLE_OVERRIDE.set(title);
}

pub fn city_title() -> String {
    if let Some(title) = TITLE_OVERRIDE.get() {
        return title.clone();
    }
    std::env::var("TMZ_1C_TITLE").unwrap_or_else(|_| CITY_TITLE.to_string())
}

pub fn city_title_allowed(title: &str) -> bool {
    title == city_title()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub exe: String,
    pub created: u64,
}

impl Target {
    /// Legacy `validate_target`: any identity change blocks input.
    pub fn revalidate(&self) -> Result<(), String> {
        let fresh = identity(HWND(self.hwnd as _))
            .ok_or("Изменилось выбранное окно или база. Ввод заблокирован.")?;
        if fresh.pid != self.pid
            || fresh.exe != self.exe
            || fresh.created != self.created
            || fresh.title != self.title
        {
            return Err("Изменилось выбранное окно или база. Ввод заблокирован.".into());
        }
        Ok(())
    }
}

pub fn window_title(hwnd: HWND) -> String {
    unsafe {
        let length = GetWindowTextLengthW(hwnd);
        if length <= 0 {
            return String::new();
        }
        let mut buffer = vec![0u16; length as usize + 1];
        let written = GetWindowTextW(hwnd, buffer.as_mut_slice());
        if written <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buffer[..written as usize])
    }
}

/// Port of `WinAPI.identity`: hwnd -> target identity. `None` when the
/// window does not pass the 1C checks (process, title).
pub fn identity(hwnd: HWND) -> Option<Target> {
    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;

        let result = (|| {
            let mut path = [0u16; 32768];
            let mut length = path.len() as u32;
            if QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                PWSTR(path.as_mut_ptr()),
                &mut length,
            )
            .is_err()
            {
                return None;
            }
            let exe = String::from_utf16_lossy(&path[..length as usize]);
            let basename = Path::new(&exe)
                .file_name()
                .map(|name| name.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if basename != "1cv8.exe" && basename != "1cv8c.exe" {
                return None;
            }

            let (mut creation, mut exit_time, mut kernel, mut user_time) = (
                FILETIME::default(),
                FILETIME::default(),
                FILETIME::default(),
                FILETIME::default(),
            );
            if GetProcessTimes(
                handle,
                &mut creation,
                &mut exit_time,
                &mut kernel,
                &mut user_time,
            )
            .is_err()
            {
                return None;
            }
            let created = (creation.dwHighDateTime as u64) << 32 | creation.dwLowDateTime as u64;

            let title = window_title(hwnd);
            if !city_title_allowed(&title) {
                return None;
            }
            Some(Target {
                hwnd: hwnd.0 as isize,
                pid,
                title,
                exe,
                created,
            })
        })();
        let _ = CloseHandle(handle);
        result
    }
}

/// Port of `focus_for_command`: one activation in response to an explicit
/// Start/Retry command. Never called from the fill loop; the engine still
/// verifies the foreground before every input.
pub fn activate(hwnd: isize) -> Result<(), String> {
    let target = HWND(hwnd as _);
    unsafe {
        if IsIconic(target).as_bool() {
            let _ = ShowWindow(target, SW_RESTORE);
        }
        let foreground = GetForegroundWindow();
        if foreground == target {
            return Ok(());
        }
        let mut foreground_pid = 0u32;
        let foreground_thread = GetWindowThreadProcessId(foreground, Some(&mut foreground_pid));
        let mut target_pid = 0u32;
        let target_thread = GetWindowThreadProcessId(target, Some(&mut target_pid));
        let attached = foreground_thread != 0
            && target_thread != 0
            && foreground_thread != target_thread
            && AttachThreadInput(foreground_thread, target_thread, true).as_bool();
        let mut activated = false;
        for _ in 0..6 {
            let _ = BringWindowToTop(target);
            let _ = SetForegroundWindow(target);
            let deadline = Instant::now() + Duration::from_millis(500);
            while Instant::now() < deadline {
                if GetForegroundWindow() == target {
                    activated = true;
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
            if activated {
                break;
            }
        }
        if attached {
            let _ = AttachThreadInput(foreground_thread, target_thread, false);
        }
        if activated {
            return Ok(());
        }
    }
    Err("Не удалось вывести окно 1С на передний план".into())
}

/// Visible top-level windows of one process (used to discover 1C modal dialogs
/// that are not descendants of the selected base window).
pub fn process_windows(pid: u32) -> Vec<(isize, String)> {
    let context = Box::new(PidWindowsContext {
        pid,
        found: Vec::new(),
    });
    let lparam = LPARAM(Box::into_raw(context) as isize);
    unsafe {
        let _ = EnumWindows(Some(enum_pid_callback), lparam);
    }
    let context = unsafe { Box::from_raw(lparam.0 as *mut PidWindowsContext) };
    context.found
}

unsafe extern "system" fn enum_pid_callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let context = &mut *(lparam.0 as *mut PidWindowsContext);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == context.pid && IsWindowVisible(hwnd).as_bool() {
        let title = window_title(hwnd);
        if !title.is_empty() {
            context.found.push((hwnd.0 as isize, title));
        }
    }
    BOOL::from(true)
}

struct PidWindowsContext {
    pid: u32,
    found: Vec<(isize, String)>,
}

/// Port of `WinAPI.targets`: every visible window with the allowed title
/// that belongs to a 1C process.
pub fn targets() -> Vec<Target> {
    let found: Box<Vec<HWND>> = Box::default();
    let lparam = LPARAM(Box::into_raw(found) as isize);
    unsafe {
        let _ = EnumWindows(Some(enum_callback), lparam);
    }
    let handles = unsafe { Box::from_raw(lparam.0 as *mut Vec<HWND>) };
    handles.into_iter().filter_map(identity).collect()
}

unsafe extern "system" fn enum_callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let windows = &mut *(lparam.0 as *mut Vec<HWND>);
    if IsWindowVisible(hwnd).as_bool() && city_title_allowed(&window_title(hwnd)) {
        windows.push(hwnd);
    }
    BOOL::from(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_profile_overrides_env_title() {
        // The profile is process-global and first-write-wins; the desktop
        // shell sets it once at startup, so exactly one test owns it.
        set_city_title("Профиль 1С".into());
        assert_eq!(city_title(), "Профиль 1С");
        assert!(city_title_allowed("Профиль 1С"));
        assert!(!city_title_allowed("Demo 1C"));
    }
}

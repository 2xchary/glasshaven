//! Hiding the Windows taskbar, keeping it hidden, and putting it back.
//!
//! Safety first: a hidden taskbar stays hidden if this process is killed, and
//! the auto-hide setting is saved by Windows. So the original auto-hide state is
//! written to a file before anything changes, and `homebase --restore` (or a
//! normal exit) puts everything back from that file.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::UI::Shell::{SHAppBarMessage, ABM_GETSTATE, ABM_SETSTATE, ABS_AUTOHIDE, APPBARDATA};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetClassNameW, IsWindowVisible, ShowWindowAsync, SW_HIDE, SW_SHOWNA,
};

/// While true, the watchdog leaves the real taskbar alone (used by the ^ "peek" button).
pub static PEEKING: AtomicBool = AtomicBool::new(false);

pub fn tray_windows() -> Vec<HWND> {
    let mut found = Vec::new();
    unsafe {
        if let Ok(h) = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) {
            if !h.0.is_null() {
                found.push(h);
            }
        }
        let mut after = HWND::default();
        while let Ok(h) = FindWindowExW(HWND::default(), after, w!("Shell_SecondaryTrayWnd"), PCWSTR::null()) {
            if h.0.is_null() {
                break;
            }
            found.push(h);
            after = h;
        }
    }
    found
}

pub fn is_tray_window(hwnd: HWND) -> bool {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    let name = String::from_utf16_lossy(&buf[..n]);
    name == "Shell_TrayWnd" || name == "Shell_SecondaryTrayWnd"
}

pub fn hide_all() {
    for h in tray_windows() {
        unsafe {
            let _ = ShowWindowAsync(h, SW_HIDE);
        }
    }
}

pub fn show_all() {
    for h in tray_windows() {
        unsafe {
            let _ = ShowWindowAsync(h, SW_SHOWNA);
        }
    }
}

pub fn any_visible() -> bool {
    tray_windows().into_iter().any(|h| unsafe { IsWindowVisible(h).as_bool() })
}

fn appbar_data() -> APPBARDATA {
    APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: tray_windows().first().copied().unwrap_or_default(),
        ..Default::default()
    }
}

pub fn autohide_on() -> bool {
    let mut abd = appbar_data();
    let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut abd) };
    state as u32 & ABS_AUTOHIDE != 0
}

pub fn set_autohide(on: bool) {
    let mut abd = appbar_data();
    let current = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut abd) } as u32;
    let wanted = if on { current | ABS_AUTOHIDE } else { current & !ABS_AUTOHIDE };
    abd.lParam = LPARAM(wanted as isize);
    unsafe {
        SHAppBarMessage(ABM_SETSTATE, &mut abd);
    }
}

static ENFORCING: AtomicBool = AtomicBool::new(false);

/// The watchdog's "auto-hide on, Windows taskbar hidden" check, on a thread of its
/// own. SHAppBarMessage waits on Explorer with no time limit: run on the main thread,
/// a busy or hung Explorer froze Glasshaven until Windows closed it, and the old
/// taskbar was left showing. Only one check runs at a time.
pub fn enforce_in_background() {
    if ENFORCING.swap(true, Ordering::SeqCst) {
        return; // the last one is still waiting on Explorer
    }
    std::thread::spawn(|| {
        if !PEEKING.load(Ordering::SeqCst) {
            if !autohide_on() {
                eprintln!("taskbar watchdog: auto-hide was off, turning it back on");
                set_autohide(true);
            }
            if !PEEKING.load(Ordering::SeqCst) && any_visible() {
                eprintln!("taskbar watchdog: the Windows taskbar was showing, hiding it");
                hide_all();
            }
        }
        ENFORCING.store(false, Ordering::SeqCst);
    });
}

pub fn primary_work_area() -> (RECT, RECT) {
    unsafe {
        let mon = MonitorFromPoint(Default::default(), MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        (mi.rcMonitor, mi.rcWork)
    }
}

fn state_file() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("Homebase").join("taskbar_state.txt")
}

/// Records the user's own auto-hide setting, unless a file from an earlier run
/// that never cleaned up is still there (then that file already holds the real
/// original, and the current state is ours).
pub fn save_original_state() {
    let path = state_file();
    if path.exists() {
        return;
    }
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    let _ = std::fs::write(&path, format!("autohide={}\n", autohide_on() as u8));
}

/// Shows every taskbar again and puts auto-hide back the way the user had it.
pub fn restore() {
    PEEKING.store(true, Ordering::SeqCst);
    let path = state_file();
    if let Ok(text) = std::fs::read_to_string(&path) {
        let was_on = text.contains("autohide=1");
        set_autohide(was_on);
        let _ = std::fs::remove_file(&path);
    }
    show_all();
    crate::home::set_desktop_icons(true);
}

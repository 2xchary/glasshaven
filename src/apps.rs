//! Which windows count as "open apps", grouped by program and monitor.

use windows::Win32::Foundation::{BOOL, CloseHandle, HWND, LPARAM, TRUE};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{MonitorFromWindow, HMONITOR, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowTextLengthW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindowAsync, GWL_EXSTYLE, GW_OWNER,
    SW_MINIMIZE, SW_RESTORE, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow, PROPERTYKEY};
use windows::Win32::UI::Shell::{IShellItem, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY};

pub struct AppGroup {
    /// The program's path, or for an installed web app (a PWA like Messages)
    /// "shell:AppsFolder\<its app id>", so it gets its own icon and slot
    /// instead of joining the browser's.
    pub exe: String,
    pub title: String,
    pub monitor: HMONITOR,
    /// Most recently used first.
    pub windows: Vec<HWND>,
}

impl AppGroup {
    pub fn key(&self) -> (String, isize) {
        (self.exe.clone(), self.monitor.0 as isize)
    }
    pub fn is_active(&self) -> bool {
        let fg = unsafe { GetForegroundWindow() };
        self.windows.contains(&fg)
    }
}

/// Lists open app windows. `order` keeps icons from jumping around: groups seen
/// before stay where they were, new ones go on the end.
pub fn enumerate(order: &mut Vec<(String, isize)>) -> Vec<AppGroup> {
    let mut found: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut found as *mut _ as isize));
    }
    let own_pid = std::process::id();
    let mut groups: Vec<AppGroup> = Vec::new();
    for hwnd in found {
        let (exe, pid) = exe_of(hwnd);
        if pid == own_pid {
            continue;
        }
        let exe = web_app_of(hwnd, &exe).unwrap_or(exe);
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        match groups.iter_mut().find(|g| g.exe == exe && g.monitor == monitor) {
            Some(g) => g.windows.push(hwnd),
            None => groups.push(AppGroup { exe, title: title_of(hwnd), monitor, windows: vec![hwnd] }),
        }
    }
    for g in &groups {
        if !order.contains(&g.key()) {
            order.push(g.key());
        }
    }
    order.retain(|k| groups.iter().any(|g| &g.key() == k));
    groups.sort_by_key(|g| order.iter().position(|k| *k == g.key()));
    groups
}

unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let list = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
    if is_app_window(hwnd) {
        list.push(hwnd);
    }
    TRUE
}

fn is_app_window(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || GetWindowTextLengthW(hwnd) == 0 {
            return false;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let owner = GetWindow(hwnd, GW_OWNER).unwrap_or_default();
        if ex & WS_EX_APPWINDOW.0 == 0 && (ex & WS_EX_TOOLWINDOW.0 != 0 || !owner.0.is_null()) {
            return false;
        }
        let mut cloaked: u32 = 0;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut _ as *mut _,
            std::mem::size_of::<u32>() as u32,
        );
        if cloaked != 0 {
            return false;
        }
        let mut buf = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut buf) as usize;
        let class = String::from_utf16_lossy(&buf[..n]);
        !matches!(class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
    }
}

/// The see-through full-screen layer a screenshot tool puts up while you pick a
/// window or area (Win+Shift+S, Print Screen). It fills the screen like a game but
/// lasts only a moment, so Glasshaven should not react to it.
pub fn is_screenshot_overlay(hwnd: HWND) -> bool {
    let (exe, _) = exe_of(hwnd);
    let name = exe.rsplit(['\\', '/']).next().unwrap_or("").to_ascii_lowercase();
    matches!(
        name.as_str(),
        "snippingtool.exe" | "screenclippinghost.exe" | "screensketch.exe" | "sharex.exe" | "greenshot.exe" | "lightshot.exe" | "flameshot.exe"
    )
}

/// A browser window that is really an installed web app: "shell:AppsFolder\<id>".
/// Browsers tag such windows with the app's own Windows app id, so the window
/// can be told apart from ordinary browser windows (whose id is just "MSEdge",
/// "Chrome" or "Chrome.UserData.Profile 1"). Chrome's ids hold "_crx_"; Edge
/// registers each web app like a Store app, with an id ending in "!App".
fn web_app_of(hwnd: HWND, exe: &str) -> Option<String> {
    let name = exe.rsplit(['\\', '/']).next().unwrap_or("").to_ascii_lowercase();
    let browser = matches!(
        name.as_str(),
        "msedge.exe" | "chrome.exe" | "brave.exe" | "vivaldi.exe" | "opera.exe" | "chromium.exe" | "thorium.exe"
    );
    if !browser {
        return None;
    }
    let id = app_id_of(hwnd)?;
    (id.contains("_crx_") || id.contains('!')).then(|| format!("shell:AppsFolder\\{id}"))
}

/// The window's own app id (System.AppUserModel.ID), if it set one.
fn app_id_of(hwnd: HWND) -> Option<String> {
    const APP_ID: PROPERTYKEY = PROPERTYKEY {
        fmtid: windows::core::GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
        pid: 5,
    };
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd).ok()?;
        let id = store.GetValue(&APP_ID).ok()?.to_string();
        (!id.is_empty()).then_some(id)
    }
}

/// The name Windows shows for an app given as "shell:AppsFolder\<id>"
/// (for a web app: "Messages", "Chess"). Needs COM on the calling thread.
pub fn shell_app_name(app: &str) -> Option<String> {
    if !app.starts_with("shell:AppsFolder\\") {
        return None;
    }
    let wide: Vec<u16> = app.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let p = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.filter(|s| !s.is_empty())
    }
}

fn exe_of(hwnd: HWND) -> (String, u32) {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return (String::new(), pid);
        };
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(handle);
        let exe = if ok { String::from_utf16_lossy(&buf[..len as usize]) } else { String::new() };
        (exe, pid)
    }
}

/// Click on a dock icon: bring the app up, or minimize it if it is already in
/// front, or cycle through its windows if it has several.
pub fn activate(group: &AppGroup) {
    unsafe {
        let fg = GetForegroundWindow();
        if group.windows.contains(&fg) {
            if group.windows.len() == 1 {
                let _ = ShowWindowAsync(fg, SW_MINIMIZE);
            } else {
                focus(*group.windows.last().unwrap());
            }
        } else {
            focus(group.windows[0]);
        }
    }
}

pub fn focus(hwnd: HWND) {
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

pub fn title_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(hwnd, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n])
}

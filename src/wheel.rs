//! The app wheel (Ctrl+Tab by default; Alt+Tab or off in its settings).
//!
//! Hold Ctrl and tap Tab: a round, see-through glass wheel opens in the middle
//! of the screen with the open apps around it (most recent first, starting at
//! the top and going clockwise). Tab / Shift+Tab or the arrows step through the
//! slices, or move the mouse toward one. Letting go of Ctrl switches to it; Esc
//! cancels; S opens the settings. The selected app's window shows live in the
//! middle.
//!
//! The last slice is "All windows": letting go on it opens a list of every open
//! window, where each one can be switched to or closed (or all closed at once).
//! The list has a Settings page: which shortcut opens the wheel, quick switch,
//! mouse aiming, how many apps, and every shortcut written out. Settings are
//! saved in %APPDATA%\Homebase\wheel.json.
//!
//! A quick Ctrl+Tab (let go within ~120 ms) switches straight to the previous
//! app without showing the wheel, like Windows does with Alt+Tab.
//!
//! How it looks round: the wheel is a layered window, drawn with per-pixel
//! alpha, so everything outside the circle is truly empty. (Windows' own blur
//! ignores window shapes, which gave a box.) For the frosted look, the screen
//! behind the wheel is copied once when it opens, shrunk 18 times and
//! stretched back, which blurs it. The live picture of the selected window sits
//! in a small window of its own on top, because Windows doesn't draw live
//! pictures into layered windows.
//!
//! Memory: the drawing surface, the frosted copy and the live picture exist
//! only while the wheel or list is up, and are freed when it closes.
//!
//! The wheel has its own thread, so it opens instantly even while the dock or
//! cards are busy. The keyboard hook (in keyhook.rs) only posts messages here;
//! it never waits on the wheel.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering};

use serde::{Deserialize, Serialize};
use windows::core::{w, PCWSTR};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{BOOL, COLORREF, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DCRenderTarget, D2D1_BITMAP_BRUSH_PROPERTIES, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES,
    D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
};
use windows::Win32::Graphics::Dwm::{
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmSetWindowAttribute, DwmUnregisterThumbnail,
    DwmUpdateThumbnailProperties, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUNDSMALL, DWM_THUMBNAIL_PROPERTIES,
    DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EndPaint, GetDC, GetMonitorInfoW,
    InvalidateRect, MonitorFromPoint, ReleaseDC, SelectObject, SetStretchBltMode, StretchBlt, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HALFTONE, HBITMAP, HDC, HGDIOBJ,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, SRCCOPY,
};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VIRTUAL_KEY, VK_CONTROL, VK_DELETE, VK_DOWN,
    VK_ESCAPE, VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_RMENU, VK_RWIN,
    VK_S, VK_SHIFT, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetCursorPos, GetForegroundWindow, GetMessageW,
    GetWindowLongPtrW, IsIconic, IsWindow, KillTimer, LoadCursorW, PostMessageW, RegisterClassExW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, ShowWindowAsync, SwitchToThisWindow,
    TranslateMessage, UpdateLayeredWindow, GWL_EXSTYLE, HMENU, HWND_TOPMOST, IDC_ARROW, MSG, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SW_HIDE, SW_RESTORE, ULW_ALPHA, WM_ACTIVATE, WM_APP, WM_CLOSE, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::gfx::{rgba, Gfx};
use crate::home::{self, rect, Painter};

const WM_WHEEL_OPEN: u32 = WM_APP + 80;
const WM_WHEEL_NEXT: u32 = WM_APP + 81;
const WM_WHEEL_PREV: u32 = WM_APP + 82;
const WM_WHEEL_CANCEL: u32 = WM_APP + 83;
const WM_WHEEL_COMMIT: u32 = WM_APP + 84;
const WM_WHEEL_SETTINGS: u32 = WM_APP + 85;

const TIMER_TICK: usize = 80;
const TIMER_SHOW: usize = 81;
const TIMER_REFRESH: usize = 82;
const TIMER_DISARM: usize = 83;

/// The wheel's window, in DIPs. A little bigger than the circle, for its shadow.
const SIZE: f32 = 500.0;
const R_OUT: f32 = 236.0;
const R_IN: f32 = 116.0;
/// How long the shortcut must be held before the wheel shows (a quick tap just switches).
const SHOW_DELAY_MS: u32 = 120;
/// Mouse movement shorter than this (DIPs) keeps the current slice, so a
/// shaky hand doesn't flip it.
const DEADZONE: f32 = 40.0;
/// The frosted background is the screen shrunk this many times, then stretched back.
const FROST: i32 = 18;
/// The live picture's box in the middle, in DIPs.
const THUMB_W: f32 = 150.0;
const THUMB_H: f32 = 92.0;

/// The list of windows, in DIPs.
const PANEL_W: f32 = 480.0;
const HEAD: f32 = 60.0;
const ROW: f32 = 50.0;
const FOOT: f32 = 34.0;
const SETTINGS_H: f32 = 600.0;
const ARM_MS: u64 = 3000;

/// Purple accent, the same family as the dock's violet glass.
fn accent(a: f32) -> D2D1_COLOR_F {
    rgba(150, 128, 255, a)
}
fn white(a: f32) -> D2D1_COLOR_F {
    rgba(255, 255, 255, a)
}

// ---- Settings ----

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
struct Config {
    /// "ctrl+tab", "alt+tab" or "off".
    shortcut: String,
    /// A quick tap switches to the last app without showing the wheel.
    quick_switch: bool,
    /// Moving the mouse picks a slice.
    mouse_aim: bool,
    /// Apps on the wheel (one more slice is always "All windows").
    apps: usize,
}

impl Default for Config {
    fn default() -> Self {
        Config { shortcut: "ctrl+tab".into(), quick_switch: true, mouse_aim: true, apps: 7 }
    }
}

const SHORTCUT_OFF: u8 = 0;
const SHORTCUT_CTRL: u8 = 1;
const SHORTCUT_ALT: u8 = 2;

impl Config {
    fn path() -> std::path::PathBuf {
        let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
        std::path::PathBuf::from(base).join("Homebase").join("wheel.json")
    }
    fn load() -> Config {
        let mut c: Config = std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        c.apps = c.apps.clamp(3, 11);
        c
    }
    fn save(&self) {
        let p = Self::path();
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(t) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(p, t);
        }
    }
    fn shortcut_code(&self) -> u8 {
        match self.shortcut.to_ascii_lowercase().as_str() {
            "alt+tab" => SHORTCUT_ALT,
            "off" | "none" | "" => SHORTCUT_OFF,
            _ => SHORTCUT_CTRL,
        }
    }
    /// The key held down, as shown to people.
    fn key_name(&self) -> &'static str {
        if self.shortcut_code() == SHORTCUT_ALT { "Alt" } else { "Ctrl" }
    }
}

// ---- Keyboard hook side ----

/// True from the shortcut until its key is let go (or Esc). Read by the hook.
static OPEN: AtomicBool = AtomicBool::new(false);
/// Which shortcut opens the wheel (SHORTCUT_*). Read by the hook.
static SHORTCUT: AtomicU8 = AtomicU8::new(SHORTCUT_CTRL);
static WHEEL_HWND: AtomicIsize = AtomicIsize::new(0);

fn post(msg: u32, wparam: usize) {
    let h = HWND(WHEEL_HWND.load(Ordering::SeqCst) as _);
    if !h.0.is_null() {
        unsafe {
            let _ = PostMessageW(h, msg, WPARAM(wparam), LPARAM(0));
        }
    }
}

fn held(k: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(k.0 as i32) < 0 }
}

/// Called by the keyboard hook for every key the user presses (not Homebase's
/// own). Returns true to swallow the key. Must stay quick: it only posts.
pub fn hook(vk: VIRTUAL_KEY, down: bool, alt_held: bool) -> bool {
    if WHEEL_HWND.load(Ordering::Relaxed) == 0 {
        return false;
    }
    let mode = SHORTCUT.load(Ordering::SeqCst);
    let open = OPEN.load(Ordering::SeqCst);
    if !open && mode == SHORTCUT_OFF {
        return false;
    }
    let alt = mode == SHORTCUT_ALT;
    if vk == VK_TAB {
        if !open {
            // Only the plain shortcut (with or without Shift). Ctrl+Alt+Tab and
            // Win combinations stay with Windows.
            let modifier = if alt { alt_held && !held(VK_CONTROL) } else { held(VK_CONTROL) && !alt_held };
            if !down || !modifier || held(VK_LWIN) || held(VK_RWIN) {
                return false;
            }
            OPEN.store(true, Ordering::SeqCst);
            if alt {
                // The app in front saw Alt go down. Give it another key in
                // between so letting go of Alt doesn't open its menu bar.
                crate::keyhook::send(&[(crate::keyhook::MASK_KEY, false), (crate::keyhook::MASK_KEY, true)]);
            }
            post(WM_WHEEL_OPEN, held(VK_SHIFT) as usize);
            return true;
        }
        if down {
            post(if held(VK_SHIFT) { WM_WHEEL_PREV } else { WM_WHEEL_NEXT }, 0);
        }
        return true;
    }
    if !open {
        return false;
    }
    let is_modifier = if alt {
        vk == VK_LMENU || vk == VK_RMENU || vk == VK_MENU
    } else {
        vk == VK_LCONTROL || vk == VK_RCONTROL || vk == VK_CONTROL
    };
    if is_modifier {
        if !down {
            OPEN.store(false, Ordering::SeqCst);
            post(WM_WHEEL_COMMIT, 0);
        }
        return false;
    }
    match vk {
        VK_ESCAPE => {
            if down {
                OPEN.store(false, Ordering::SeqCst);
                post(WM_WHEEL_CANCEL, 0);
            }
            true
        }
        VK_S => {
            if down {
                OPEN.store(false, Ordering::SeqCst);
                post(WM_WHEEL_SETTINGS, 0);
            }
            true
        }
        VK_RIGHT | VK_DOWN => {
            if down {
                post(WM_WHEEL_NEXT, 0);
            }
            true
        }
        VK_LEFT | VK_UP => {
            if down {
                post(WM_WHEEL_PREV, 0);
            }
            true
        }
        _ => false,
    }
}

// ---- The wheel's thread ----

/// Starts the wheel's own thread and windows.
pub fn start() {
    std::thread::spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(module) = GetModuleHandleW(None) else { return };
        let hinst = module.into();
        let class = w!("GlasshavenWheel");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let gfx = match Gfx::new() {
            Ok(g) => g,
            Err(e) => {
                eprintln!("could not start the app wheel: {e}");
                return;
            }
        };
        // The list of windows: a glass panel like the launcher.
        let panel = match home::create_card_window(
            hinst,
            class,
            HWND::default(),
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            0,
            0,
            1,
            1,
        ) {
            Ok(h) => h,
            Err(e) => {
                eprintln!("could not create the app wheel: {e}");
                return;
            }
        };
        let _ = ShowWindow(panel, SW_HIDE);
        crate::glass::apply(panel, (16, 12, 36, 90));
        // The round wheel: per-pixel alpha, nothing outside the circle.
        let ring = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class,
            w!("Glasshaven Wheel"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )
        .unwrap_or_default();
        // The live picture of the selected window, owned by the wheel so it stays on top of it.
        let thumb_host = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class,
            w!("Glasshaven Wheel Preview"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            ring,
            HMENU::default(),
            hinst,
            None,
        )
        .unwrap_or_default();
        let corner = DWMWCP_ROUNDSMALL;
        let _ = DwmSetWindowAttribute(thumb_host, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as _, 4);

        let config = Config::load();
        SHORTCUT.store(config.shortcut_code(), Ordering::SeqCst);
        WHEEL.with(|w| *w.borrow_mut() = Some(Wheel::new(panel, ring, thumb_host, gfx, config)));
        WHEEL_HWND.store(panel.0 as isize, Ordering::SeqCst);
        let mut m = MSG::default();
        while GetMessageW(&mut m, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        WHEEL_HWND.store(0, Ordering::SeqCst);
        WHEEL.with(|w| *w.borrow_mut() = None);
        home::release_targets();
    });
}

thread_local! {
    static WHEEL: RefCell<Option<Wheel>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Hidden,
    /// The shortcut was pressed, wheel not drawn yet (a quick tap never shows it).
    Pending,
    Wheel,
    Panel,
}

#[derive(Clone, Copy, PartialEq)]
enum View {
    List,
    Settings,
}

struct Group {
    exe: String,
    name: String,
    /// Most recent first.
    windows: Vec<HWND>,
}

struct Row {
    hwnd: HWND,
    exe: String,
    title: String,
    app: String,
    closing: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    Row(usize),
    Close(usize),
    CloseAll,
    Settings,
    Back,
    Shortcut(u8),
    QuickSwitch,
    MouseAim,
    Apps(usize),
}

/// The wheel's pixels: a bitmap in memory that Direct2D draws into and
/// Windows shows with per-pixel see-through. Freed when dropped.
struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    rt: ID2D1DCRenderTarget,
    size: (i32, i32),
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bmp.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

/// The blurred copy of the screen behind the wheel (small: 1/18 each way).
struct Frost {
    pixels: Vec<u8>,
    size: (u32, u32),
}

struct Wheel {
    panel: HWND,
    ring: HWND,
    thumb_host: HWND,
    gfx: Gfx,
    config: Config,
    mode: Mode,
    dpi: u32,
    /// Ring window position and size in pixels.
    place: (i32, i32, i32, i32),
    panel_place: (i32, i32, i32, i32),
    groups: Vec<Group>,
    selected: usize,
    /// Where the mouse was when the wheel opened (or a key last moved it), in screen pixels.
    start_pt: POINT,
    surface: Option<Surface>,
    frost: Option<Frost>,
    thumb: isize,
    thumb_of: HWND,
    names: HashMap<String, String>,
    // The list of windows.
    view: View,
    rows: Vec<Row>,
    row_sel: usize,
    scroll: usize,
    hits: Vec<(D2D_RECT_F, Hit)>,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    armed: Option<u64>,
    tracking: bool,
}

impl Wheel {
    fn new(panel: HWND, ring: HWND, thumb_host: HWND, gfx: Gfx, config: Config) -> Wheel {
        Wheel {
            panel,
            ring,
            thumb_host,
            gfx,
            config,
            mode: Mode::Hidden,
            dpi: 96,
            place: (0, 0, 1, 1),
            panel_place: (0, 0, 1, 1),
            groups: Vec::new(),
            selected: 0,
            start_pt: POINT::default(),
            surface: None,
            frost: None,
            thumb: 0,
            thumb_of: HWND::default(),
            names: HashMap::new(),
            view: View::List,
            rows: Vec::new(),
            row_sel: 0,
            scroll: 0,
            hits: Vec::new(),
            hover: None,
            pressed: None,
            armed: None,
            tracking: false,
        }
    }

    fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    /// Slices on the wheel: the apps, then "All windows".
    fn slices(&self) -> usize {
        self.groups.len().min(self.config.apps) + 1
    }

    fn all_slice(&self) -> usize {
        self.slices() - 1
    }

    fn redraw_panel(&self) {
        unsafe {
            let _ = InvalidateRect(self.panel, None, false);
        }
    }

    // ---- The wheel ----

    fn open(&mut self, backwards: bool) {
        if self.mode == Mode::Panel {
            self.hide();
        }
        self.groups = self.list_groups();
        let apps = self.slices() - 1;
        self.selected = match (apps, backwards) {
            (0 | 1, _) => 0,
            (_, false) => 1,
            (a, true) => a - 1,
        };
        unsafe {
            let _ = GetCursorPos(&mut self.start_pt);
            SetTimer(self.panel, TIMER_TICK, 16, None);
        }
        self.mode = Mode::Pending;
        if self.config.quick_switch {
            unsafe {
                SetTimer(self.panel, TIMER_SHOW, SHOW_DELAY_MS, None);
            }
        } else {
            self.show_wheel();
        }
    }

    fn show_wheel(&mut self) {
        if self.mode != Mode::Pending {
            return;
        }
        unsafe {
            let _ = KillTimer(self.panel, TIMER_SHOW);
        }
        let (mon, dpi) = cursor_monitor();
        self.dpi = dpi;
        let px = (SIZE * self.scale()).round() as i32;
        let work = mon.rcWork;
        let x = work.left + (work.right - work.left - px) / 2;
        let y = work.top + (work.bottom - work.top - px) / 2;
        self.place = (x, y, px, px);
        self.mode = Mode::Wheel;
        // Copy what is behind the wheel before it covers it.
        self.frost = capture_frost(x, y, px, px);
        self.render_ring();
        unsafe {
            let _ = SetWindowPos(self.ring, HWND_TOPMOST, x, y, px, px, SWP_SHOWWINDOW | SWP_NOACTIVATE);
        }
        self.update_thumb();
    }

    fn changed(&mut self) {
        if self.mode == Mode::Pending {
            self.show_wheel();
        } else if self.mode == Mode::Wheel {
            self.render_ring();
            self.update_thumb();
        }
    }

    fn step(&mut self, by: isize) {
        let n = self.slices() as isize;
        self.selected = (self.selected as isize + by).rem_euclid(n) as usize;
        // Keys take over from the mouse until it moves again.
        unsafe {
            let _ = GetCursorPos(&mut self.start_pt);
        }
        self.changed();
    }

    fn modifier_held(&self) -> bool {
        if self.config.shortcut_code() == SHORTCUT_ALT { held(VK_MENU) } else { held(VK_CONTROL) }
    }

    /// Runs every frame while the wheel is up: mouse aiming, plus a safety net
    /// in case the hook never saw the key go up.
    fn tick(&mut self) {
        if !matches!(self.mode, Mode::Pending | Mode::Wheel) {
            unsafe {
                let _ = KillTimer(self.panel, TIMER_TICK);
            }
            return;
        }
        if !self.modifier_held() {
            OPEN.store(false, Ordering::SeqCst);
            self.commit();
            return;
        }
        if !self.config.mouse_aim {
            return;
        }
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        let s = self.scale();
        let n = self.slices();
        // Over the ring itself: the slice under the mouse.
        let (rx, ry) = self.from_center(pt);
        let on_ring = self.mode == Mode::Wheel && {
            let d = (rx * rx + ry * ry).sqrt() / s;
            (R_IN..=R_OUT).contains(&d)
        };
        let (dx, dy) = if on_ring {
            (rx, ry)
        } else {
            ((pt.x - self.start_pt.x) as f32, (pt.y - self.start_pt.y) as f32)
        };
        if !on_ring && (dx * dx + dy * dy).sqrt() < DEADZONE * s {
            return;
        }
        let slice = slice_at(dx, dy, n);
        if slice != self.selected {
            self.selected = slice;
            self.changed();
        }
    }

    /// A screen point relative to the wheel's centre, in pixels.
    fn from_center(&self, pt: POINT) -> (f32, f32) {
        let (x, y, w, _) = self.place;
        (pt.x as f32 - (x as f32 + w as f32 / 2.0), pt.y as f32 - (y as f32 + w as f32 / 2.0))
    }

    /// A click on the wheel: the slice under the mouse, right away.
    fn click_wheel(&mut self) {
        OPEN.store(false, Ordering::SeqCst);
        if self.mode == Mode::Wheel {
            let mut pt = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut pt);
            }
            let (dx, dy) = self.from_center(pt);
            if (dx * dx + dy * dy).sqrt() / self.scale() >= R_IN {
                self.selected = slice_at(dx, dy, self.slices());
            }
        }
        self.commit();
    }

    fn commit(&mut self) {
        if !matches!(self.mode, Mode::Pending | Mode::Wheel) {
            return;
        }
        let pick = self.selected;
        let all = pick == self.all_slice();
        let target = self.groups.get(pick).and_then(|g| g.windows.first().copied());
        self.hide();
        if all {
            self.open_panel(View::List);
        } else if let Some(h) = target {
            focus(h);
        }
    }

    /// Closes everything and lets go of every drawing buffer.
    fn hide(&mut self) {
        self.mode = Mode::Hidden;
        self.drop_thumb();
        self.surface = None;
        self.frost = None;
        self.groups.clear();
        self.rows.clear();
        self.hits.clear();
        self.armed = None;
        self.hover = None;
        self.pressed = None;
        unsafe {
            let _ = KillTimer(self.panel, TIMER_SHOW);
            let _ = KillTimer(self.panel, TIMER_TICK);
            let _ = KillTimer(self.panel, TIMER_REFRESH);
            let _ = ShowWindow(self.thumb_host, SW_HIDE);
            let _ = ShowWindow(self.ring, SW_HIDE);
            let _ = ShowWindow(self.panel, SW_HIDE);
            set_activatable(self.panel, false);
        }
        home::release_targets();
    }

    /// Draws the wheel into its bitmap and hands it to Windows.
    fn render_ring(&mut self) {
        let (x, y, w, h) = self.place;
        if self.surface.as_ref().map(|s| s.size) != Some((w, h)) {
            self.surface = make_surface(&self.gfx, w, h, self.dpi);
        }
        let n = self.slices();
        let selected = self.selected;
        let thumb_shown = self.thumb != 0;
        let key = self.config.key_name();
        let Wheel { surface, frost, gfx, groups, dpi, ring, .. } = self;
        let Some(sf) = surface.as_ref() else { return };
        let rt = &sf.rt;
        let c = SIZE / 2.0;
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&rgba(0, 0, 0, 0.0)));
            // Frosted glass: the blurred screen behind, inside the circle only.
            if let Some(f) = frost.as_ref() {
                let props = D2D1_BITMAP_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                };
                if let Ok(bmp) = rt.CreateBitmap(
                    D2D_SIZE_U { width: f.size.0, height: f.size.1 },
                    Some(f.pixels.as_ptr() as *const c_void),
                    f.size.0 * 4,
                    &props,
                ) {
                    let bp = D2D1_BITMAP_BRUSH_PROPERTIES {
                        extendModeX: D2D1_EXTEND_MODE_CLAMP,
                        extendModeY: D2D1_EXTEND_MODE_CLAMP,
                        interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    };
                    if let Ok(brush) = rt.CreateBitmapBrush(&bmp, Some(&bp), None) {
                        let m = Matrix3x2 {
                            M11: SIZE / f.size.0 as f32,
                            M12: 0.0,
                            M21: 0.0,
                            M22: SIZE / f.size.1 as f32,
                            M31: 0.0,
                            M32: 0.0,
                        };
                        brush.SetTransform(&m);
                        let e = D2D1_ELLIPSE { point: D2D_POINT_2F { x: c, y: c }, radiusX: R_OUT, radiusY: R_OUT };
                        rt.FillEllipse(&e, &brush);
                    }
                }
            }
        }
        home::paint_on(rt, *dpi, gfx, |p| draw_wheel(p, groups, n, selected, thumb_shown, key));
        unsafe {
            if rt.EndDraw(None, None).is_err() {
                return;
            }
            let sdc = GetDC(HWND::default());
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                *ring,
                sdc,
                Some(&POINT { x, y }),
                Some(&SIZE { cx: w, cy: h }),
                sf.dc,
                Some(&POINT { x: 0, y: 0 }),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            ReleaseDC(HWND::default(), sdc);
        }
    }

    /// The live picture of the selected app's window, in the middle.
    fn update_thumb(&mut self) {
        let target = self.groups.get(self.selected).and_then(|g| g.windows.first().copied());
        let Some(target) = target.filter(|&t| self.mode == Mode::Wheel && !unsafe { IsIconic(t) }.as_bool()) else {
            // Nothing live to show (a minimized window has no picture; its icon is drawn instead).
            self.drop_thumb();
            return;
        };
        unsafe {
            if self.thumb_of != target {
                let had = self.thumb != 0;
                if had {
                    let _ = DwmUnregisterThumbnail(self.thumb);
                    self.thumb = 0;
                }
                match DwmRegisterThumbnail(self.thumb_host, target) {
                    Ok(t) => {
                        self.thumb = t;
                        self.thumb_of = target;
                        if !had {
                            // The icon placeholder goes; the live picture covers the middle.
                            self.render_ring();
                        }
                    }
                    Err(_) => {
                        self.thumb_of = HWND::default();
                        let _ = ShowWindow(self.thumb_host, SW_HIDE);
                        self.render_ring();
                        return;
                    }
                }
            }
            let Ok(src) = DwmQueryThumbnailSourceSize(self.thumb) else { return };
            let s = self.scale();
            let (bw, bh) = (THUMB_W * s, THUMB_H * s);
            let (sw, sh) = (src.cx.max(1) as f32, src.cy.max(1) as f32);
            let k = (bw / sw).min(bh / sh);
            let (tw, th) = ((sw * k).round() as i32, (sh * k).round() as i32);
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: RECT { left: 0, top: 0, right: tw, bottom: th },
                opacity: 255,
                fVisible: BOOL(1),
                fSourceClientAreaOnly: BOOL(0),
                ..Default::default()
            };
            let _ = DwmUpdateThumbnailProperties(self.thumb, &props);
            let (x, y, w, _) = self.place;
            let cx = x + w / 2;
            let cy = y + w / 2 + (6.0 * s) as i32;
            let _ = SetWindowPos(
                self.thumb_host,
                HWND_TOPMOST,
                cx - tw / 2,
                cy - th / 2,
                tw,
                th,
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            );
        }
    }

    fn drop_thumb(&mut self) {
        let had = self.thumb != 0;
        if had {
            unsafe {
                let _ = DwmUnregisterThumbnail(self.thumb);
                let _ = ShowWindow(self.thumb_host, SW_HIDE);
            }
        }
        self.thumb = 0;
        self.thumb_of = HWND::default();
        // The middle shows the icon instead now.
        if had && self.mode == Mode::Wheel {
            self.render_ring();
        }
    }

    fn list_groups(&mut self) -> Vec<Group> {
        let mut out: Vec<Group> = Vec::new();
        for g in crate::apps::enumerate(&mut Vec::new()) {
            let store_app = g.exe.is_empty() || g.exe.to_ascii_lowercase().ends_with("applicationframehost.exe");
            if store_app {
                // Store apps all run under one host program: one slice each.
                for h in g.windows {
                    let title = crate::apps::title_of(h);
                    out.push(Group { exe: g.exe.clone(), name: title, windows: vec![h] });
                }
                continue;
            }
            match out.iter_mut().find(|o| o.exe == g.exe) {
                Some(o) => o.windows.extend(g.windows),
                None => {
                    let name = self.app_name(&g.exe);
                    out.push(Group { exe: g.exe, name, windows: g.windows });
                }
            }
        }
        out
    }

    fn app_name(&mut self, exe: &str) -> String {
        if let Some(n) = self.names.get(exe) {
            return n.clone();
        }
        let n = crate::apps::shell_app_name(exe).or_else(|| file_description(exe)).unwrap_or_else(|| {
            let stem =
                std::path::Path::new(exe).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let mut c = stem.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        });
        self.names.insert(exe.to_string(), n.clone());
        n
    }

    // ---- The list of windows, and the settings ----

    fn open_panel(&mut self, view: View) {
        if self.mode != Mode::Hidden {
            self.hide();
        }
        self.view = view;
        self.load_rows();
        self.row_sel = 0;
        self.scroll = 0;
        let (mon, dpi) = cursor_monitor();
        self.dpi = dpi;
        let s = self.scale();
        let work = mon.rcWork;
        let h = self.panel_height(&mon);
        let (wp, hp) = ((PANEL_W * s).round() as i32, (h * s).round() as i32);
        let x = work.left + (work.right - work.left - wp) / 2;
        let y = work.top + (work.bottom - work.top - hp) / 2;
        self.panel_place = (x, y, wp, hp);
        self.mode = Mode::Panel;
        unsafe {
            set_activatable(self.panel, true);
            let _ = SetWindowPos(self.panel, HWND_TOPMOST, x, y, wp, hp, SWP_SHOWWINDOW);
            // Take the keyboard (Esc, arrows, Delete). Windows sometimes refuses
            // this to a background app; a tap of Alt marked as Homebase's own lifts it.
            let _ = SetForegroundWindow(self.panel);
            if GetForegroundWindow() != self.panel {
                crate::keyhook::send(&[(VK_MENU, false), (VK_MENU, true)]);
                let _ = SetForegroundWindow(self.panel);
            }
        }
        self.redraw_panel();
    }

    /// Height in DIPs for what the panel shows, at most most of the screen.
    fn panel_height(&self, mon: &MONITORINFO) -> f32 {
        let max_h = (mon.rcWork.bottom - mon.rcWork.top) as f32 / self.scale() * 0.85;
        let want = match self.view {
            View::Settings => SETTINGS_H,
            View::List => {
                let rows = self.rows.len().max(1) as f32;
                (HEAD + rows * ROW + FOOT + 6.0).min(max_h * 0.88)
            }
        };
        want.min(max_h).max(HEAD + ROW + FOOT + 6.0)
    }

    /// Resizes the panel to fit what it shows, keeping it centred.
    fn fit_panel(&mut self) {
        let (mon, _) = cursor_monitor();
        let h = (self.panel_height(&mon) * self.scale()).round() as i32;
        let (x, y, w, old_h) = self.panel_place;
        if h != old_h {
            let y = y + (old_h - h) / 2;
            self.panel_place = (x, y, w, h);
            unsafe {
                let _ = SetWindowPos(self.panel, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
            }
        }
        self.redraw_panel();
    }

    fn visible_rows(&self) -> usize {
        let h = self.panel_place.3 as f32 / self.scale();
        (((h - HEAD - FOOT - 6.0) / ROW).floor() as usize).max(1)
    }

    fn load_rows(&mut self) {
        let groups = self.list_groups();
        self.rows = groups
            .into_iter()
            .flat_map(|g| {
                let (app, exe) = (g.name, g.exe);
                g.windows.into_iter().map(move |h| Row {
                    hwnd: h,
                    exe: exe.clone(),
                    title: crate::apps::title_of(h),
                    app: app.clone(),
                    closing: false,
                })
            })
            .collect();
        self.row_sel = self.row_sel.min(self.rows.len().saturating_sub(1));
        let vis = self.visible_rows();
        self.scroll = self.scroll.min(self.rows.len().saturating_sub(vis));
    }

    fn close_row(&mut self, i: usize) {
        if let Some(r) = self.rows.get_mut(i) {
            unsafe {
                let _ = PostMessageW(r.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            r.closing = true;
            self.schedule_refresh();
        }
    }

    fn close_all(&mut self) {
        for r in &mut self.rows {
            unsafe {
                let _ = PostMessageW(r.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            r.closing = true;
        }
        self.armed = None;
        self.schedule_refresh();
    }

    fn schedule_refresh(&self) {
        unsafe {
            SetTimer(self.panel, TIMER_REFRESH, 500, None);
        }
        self.redraw_panel();
    }

    fn refresh_rows(&mut self) {
        unsafe {
            let _ = KillTimer(self.panel, TIMER_REFRESH);
        }
        if self.mode != Mode::Panel {
            return;
        }
        // Keep the "closing" look on windows still busy closing (an app may be
        // asking to save); look again a little later for those.
        let closing: Vec<HWND> =
            self.rows.iter().filter(|r| r.closing && unsafe { IsWindow(r.hwnd) }.as_bool()).map(|r| r.hwnd).collect();
        self.load_rows();
        for r in &mut self.rows {
            r.closing = closing.contains(&r.hwnd);
        }
        if !closing.is_empty() {
            unsafe {
                SetTimer(self.panel, TIMER_REFRESH, 1500, None);
            }
        }
        if self.view == View::List {
            self.fit_panel();
        }
    }

    fn set_config(&mut self, change: impl FnOnce(&mut Config)) {
        change(&mut self.config);
        self.config.save();
        SHORTCUT.store(self.config.shortcut_code(), Ordering::SeqCst);
        self.redraw_panel();
    }

    fn paint_panel(&mut self) {
        let vis = self.visible_rows();
        let view = self.view;
        let Wheel { panel, dpi, gfx, rows, row_sel, scroll, hover, pressed, armed, config, .. } = self;
        let st = PanelState {
            rows,
            row_sel: *row_sel,
            scroll: *scroll,
            hover: *hover,
            pressed: *pressed,
            armed: armed.is_some(),
            vis,
            config,
        };
        let mut hits: Vec<(D2D_RECT_F, Hit)> = Vec::new();
        home::paint_with(*panel, *dpi, gfx, home::Feedback::default(), |p, size| {
            p.fill(rect(0.0, 0.0, size.0, size.1), 8.0, rgba(10, 8, 22, 0.45));
            match view {
                View::List => draw_list(p, size, &st, &mut hits),
                View::Settings => draw_settings(p, size, &st, &mut hits),
            }
        });
        self.hits = hits;
    }

    fn hit_at(&self, lparam: LPARAM) -> Option<Hit> {
        let s = self.scale();
        let x = (lparam.0 & 0xffff) as i16 as f32 / s;
        let y = ((lparam.0 >> 16) & 0xffff) as i16 as f32 / s;
        // Close buttons sit on top of their rows: last one in the list wins.
        self.hits
            .iter()
            .rev()
            .find(|(r, _)| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom)
            .map(|(_, h)| *h)
    }

    fn click(&mut self, hit: Hit) {
        match hit {
            Hit::Row(i) => {
                if let Some(h) = self.rows.get(i).map(|r| r.hwnd) {
                    self.hide();
                    focus(h);
                }
            }
            Hit::Close(i) => {
                self.row_sel = i;
                self.close_row(i);
            }
            Hit::CloseAll => {
                let now = unsafe { GetTickCount64() };
                if matches!(self.armed, Some(t) if now - t < ARM_MS) {
                    self.close_all();
                } else {
                    self.armed = Some(now);
                    unsafe {
                        SetTimer(self.panel, TIMER_DISARM, ARM_MS as u32, None);
                    }
                    self.redraw_panel();
                }
            }
            Hit::Settings => {
                self.view = View::Settings;
                self.hover = None;
                self.fit_panel();
            }
            Hit::Back => {
                self.view = View::List;
                self.hover = None;
                self.load_rows();
                self.fit_panel();
            }
            Hit::Shortcut(code) => self.set_config(|c| {
                c.shortcut = match code {
                    SHORTCUT_ALT => "alt+tab",
                    SHORTCUT_OFF => "off",
                    _ => "ctrl+tab",
                }
                .into()
            }),
            Hit::QuickSwitch => self.set_config(|c| c.quick_switch = !c.quick_switch),
            Hit::MouseAim => self.set_config(|c| c.mouse_aim = !c.mouse_aim),
            Hit::Apps(n) => self.set_config(|c| c.apps = n),
        }
    }

    fn panel_key(&mut self, vk: VIRTUAL_KEY) -> bool {
        if vk == VK_ESCAPE {
            if self.view == View::Settings {
                self.click(Hit::Back);
            } else {
                self.hide();
            }
            return true;
        }
        if self.view == View::Settings {
            return false;
        }
        let n = self.rows.len();
        let vis = self.visible_rows();
        match vk {
            VK_DOWN | VK_TAB if n > 0 => self.row_sel = (self.row_sel + 1) % n,
            VK_UP if n > 0 => self.row_sel = (self.row_sel + n - 1) % n,
            VK_RETURN => {
                self.click(Hit::Row(self.row_sel));
                return true;
            }
            VK_DELETE => {
                let i = self.row_sel;
                self.close_row(i);
            }
            VK_S => {
                self.click(Hit::Settings);
                return true;
            }
            _ => return false,
        }
        if self.row_sel < self.scroll {
            self.scroll = self.row_sel;
        } else if self.row_sel >= self.scroll + vis {
            self.scroll = self.row_sel + 1 - vis;
        }
        self.redraw_panel();
        true
    }
}

// ---- Drawing ----

/// The wheel itself (everything but the frosted background). DIPs.
fn draw_wheel(p: &mut Painter, groups: &[Group], n: usize, selected: usize, thumb_shown: bool, key: &str) {
    let c = SIZE / 2.0;
    let span = 1.0 / n as f32;
    let tau = std::f32::consts::TAU;
    let top = -std::f32::consts::FRAC_PI_2;
    // A soft shadow just outside the rim.
    for i in 1..=8 {
        let r = R_OUT + i as f32;
        p.outline(rect(c - r, c - r, r * 2.0, r * 2.0), r, rgba(0, 0, 0, 0.055 - i as f32 * 0.006), 1.2);
    }
    // Tinted glass over the frosted screen: a violet wash, darker in the middle.
    p.dot(c, c, R_OUT, rgba(22, 16, 44, 0.52));
    // The selected slice.
    let (a0, a1) = (selected as f32 * span - span / 2.0, selected as f32 * span + span / 2.0);
    if n == 1 {
        p.wedge(c, c, R_IN, R_OUT, 0.0, 0.5, accent(0.16));
        p.wedge(c, c, R_IN, R_OUT, 0.5, 1.0, accent(0.16));
    } else {
        p.wedge(c, c, R_IN, R_OUT, a0, a1, accent(0.22));
    }
    p.arc_span(c, c, R_OUT - 3.0, a0 + 0.004, a1 - 0.004, accent(0.95), 4.0);
    // Lines between slices.
    if n > 1 {
        for i in 0..n {
            let a = (i as f32 * span - span / 2.0) * tau + top;
            let (cs, sn) = (a.cos(), a.sin());
            p.line(
                c + (R_IN + 14.0) * cs,
                c + (R_IN + 14.0) * sn,
                c + (R_OUT - 14.0) * cs,
                c + (R_OUT - 14.0) * sn,
                white(0.08),
                1.0,
            );
        }
    }
    p.dot(c, c, R_IN, rgba(10, 8, 22, 0.45));
    p.outline(rect(c - R_IN, c - R_IN, R_IN * 2.0, R_IN * 2.0), R_IN, white(0.14), 1.0);
    // The rim: a faint edge, brighter along the top like light on glass.
    p.outline(rect(c - R_OUT, c - R_OUT, R_OUT * 2.0, R_OUT * 2.0), R_OUT, white(0.16), 1.0);
    p.arc_span(c, c, R_OUT - 1.0, 0.86, 1.14, white(0.22), 1.2);

    // Icons around the ring.
    let mid = (R_IN + R_OUT) / 2.0;
    for i in 0..n {
        let a = i as f32 * span * tau + top;
        let (ix, iy) = (c + mid * a.cos(), c + mid * a.sin() - 6.0);
        let size = if i == selected { 48.0 } else { 40.0 };
        let r = rect(ix - size / 2.0, iy - size / 2.0, size, size);
        if i == n - 1 {
            draw_all_icon(p, ix, iy, size, i == selected);
        } else if let Some(g) = groups.get(i) {
            let px = (size * p.dpi_scale()).round() as i32;
            match p.gfx.icon(&g.exe, g.windows.first().copied(), px) {
                Some(bmp) => p.image(&bmp, r, if i == selected { 1.0 } else { 0.85 }),
                None => {
                    p.fill(r, 10.0, white(0.14));
                    let first = g.name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
                    p.text(&first, r, 20.0, 600, 0, white(0.9));
                }
            }
            if g.windows.len() > 1 {
                let (bx, by) = (r.right - 4.0, r.top + 4.0);
                p.dot(bx, by, 10.0, accent(1.0));
                p.text(&g.windows.len().to_string(), rect(bx - 10.0, by - 10.0, 20.0, 20.0), 11.0, 700, 0, white(1.0));
            }
        }
        let num = rect(ix - 20.0, iy + 28.0, 40.0, 16.0);
        p.text(&(i + 1).to_string(), num, 10.0, 400, 0, white(if i == selected { 0.8 } else { 0.4 }));
    }

    // The middle: name, live picture (its own window on top), window title.
    let inner = R_IN * 2.0 - 36.0;
    if selected == n - 1 {
        let total: usize = groups.iter().map(|g| g.windows.len()).sum();
        p.text("All windows", rect(c - inner / 2.0, c - 34.0, inner, 26.0), 18.0, 600, 0, white(0.95));
        p.text(&format!("{total} open · close any or all"), rect(c - inner / 2.0, c - 4.0, inner, 18.0), 11.5, 400, 0, white(0.6));
        p.text(&format!("let go of {key} to open"), rect(c - inner / 2.0, c + 14.0, inner, 18.0), 11.5, 400, 0, white(0.6));
        p.text("S · settings", rect(c - inner / 2.0, c + 52.0, inner, 16.0), 10.5, 400, 0, white(0.4));
    } else if let Some(g) = groups.get(selected) {
        p.text(&g.name, rect(c - inner / 2.0, c - 78.0, inner, 24.0), 15.0, 600, 0, white(0.95));
        let boxr = rect(c - THUMB_W / 2.0, c + 6.0 - THUMB_H / 2.0, THUMB_W, THUMB_H);
        if !thumb_shown {
            p.fill(boxr, 8.0, white(0.05));
            let px = (56.0 * p.dpi_scale()).round() as i32;
            if let Some(bmp) = p.gfx.icon(&g.exe, g.windows.first().copied(), px) {
                p.image(&bmp, rect(c - 28.0, c + 6.0 - 28.0, 56.0, 56.0), 1.0);
            }
        }
        let title = g.windows.first().map(|&h| crate::apps::title_of(h)).unwrap_or_default();
        p.text(&title, rect(c - inner / 2.0 + 8.0, c + 58.0, inner - 16.0, 18.0), 11.0, 400, 0, white(0.65));
    } else {
        p.text("No open apps", rect(c - inner / 2.0, c - 12.0, inner, 24.0), 14.0, 600, 0, white(0.8));
    }
}

/// The "All windows" slice icon: a little stack of windows with a close dot.
fn draw_all_icon(p: &mut Painter, cx: f32, cy: f32, size: f32, selected: bool) {
    let a = if selected { 1.0 } else { 0.75 };
    let s = size * 0.62;
    let back = rect(cx - s / 2.0 + 6.0, cy - s / 2.0 - 4.0, s - 6.0, s * 0.72);
    let front = rect(cx - s / 2.0, cy - s / 2.0 + 4.0, s - 6.0, s * 0.72);
    p.fill(back, 4.0, white(0.25 * a));
    p.fill(front, 4.0, rgba(40, 34, 72, 0.95));
    p.outline(front, 4.0, white(0.85 * a), 1.6);
    p.line(front.left, front.top + 6.0, front.right, front.top + 6.0, white(0.85 * a), 1.4);
    let (x, y) = (front.right - 5.0, front.bottom - 5.0);
    p.dot(x, y, 5.5, rgba(220, 70, 90, a));
    p.line(x - 2.2, y - 2.2, x + 2.2, y + 2.2, white(a), 1.3);
    p.line(x - 2.2, y + 2.2, x + 2.2, y - 2.2, white(a), 1.3);
}

struct PanelState<'a> {
    rows: &'a [Row],
    row_sel: usize,
    scroll: usize,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    armed: bool,
    vis: usize,
    config: &'a Config,
}

impl PanelState<'_> {
    /// Highlight strength for a button: pressed > hovered > nothing.
    fn shade(&self, hit: Hit) -> f32 {
        if self.pressed == Some(hit) {
            0.16
        } else if self.hover == Some(hit) {
            0.10
        } else {
            0.0
        }
    }
}

/// A rounded button with hover feedback, recorded as a click area.
fn button(
    p: &mut Painter,
    st: &PanelState,
    hits: &mut Vec<(D2D_RECT_F, Hit)>,
    r: D2D_RECT_F,
    label: &str,
    hit: Hit,
    on: bool,
) {
    p.fill(r, 8.0, if on { accent(0.85) } else { white(0.10) });
    let sh = st.shade(hit);
    if sh > 0.0 {
        p.fill(r, 8.0, white(sh));
    }
    p.text(label, r, 12.0, 600, 0, white(0.95));
    hits.push((r, hit));
}

fn draw_list(p: &mut Painter, (w, h): (f32, f32), st: &PanelState, hits: &mut Vec<(D2D_RECT_F, Hit)>) {
    let rows = st.rows;
    let live = rows.iter().filter(|r| !r.closing).count();
    p.text("Open windows", rect(20.0, 14.0, 200.0, 24.0), 16.0, 600, -1, white(0.95));
    p.text(&format!("{live} open"), rect(20.0, 36.0, 200.0, 16.0), 11.0, 400, -1, white(0.55));
    let mut right = w - 20.0;
    if !rows.is_empty() {
        let label = if st.armed { "Click again to close all" } else { "Close all" };
        let bw = if st.armed { 170.0 } else { 88.0 };
        let b = rect(right - bw, 16.0, bw, 30.0);
        if st.armed {
            p.fill(b, 8.0, rgba(220, 70, 90, 0.85));
        }
        button(p, st, hits, b, label, Hit::CloseAll, false);
        right -= bw + 8.0;
    }
    button(p, st, hits, rect(right - 84.0, 16.0, 84.0, 30.0), "Settings", Hit::Settings, false);
    p.line(16.0, HEAD - 2.0, w - 16.0, HEAD - 2.0, white(0.10), 1.0);

    if rows.is_empty() {
        p.text("Nothing open", rect(0.0, HEAD, w, ROW), 13.0, 400, 0, white(0.6));
    }
    for (slot, i) in (st.scroll..rows.len()).take(st.vis).enumerate() {
        let r = &rows[i];
        let y = HEAD + 2.0 + slot as f32 * ROW;
        let row = rect(8.0, y, w - 16.0, ROW - 4.0);
        let mut bg = st.shade(Hit::Row(i));
        if i == st.row_sel {
            bg = bg.max(0.08);
        }
        if bg > 0.0 {
            p.fill(row, 8.0, white(bg));
        }
        if i == st.row_sel {
            p.fill(rect(8.0, y + 12.0, 3.0, ROW - 28.0), 1.5, accent(1.0));
        }
        hits.push((row, Hit::Row(i)));
        let a = if r.closing { 0.35 } else { 1.0 };
        let px = (28.0 * p.dpi_scale()).round() as i32;
        if let Some(bmp) = p.gfx.icon(&r.exe, Some(r.hwnd), px) {
            p.image(&bmp, rect(20.0, y + (ROW - 4.0 - 28.0) / 2.0, 28.0, 28.0), a);
        }
        let tw = w - 60.0 - 56.0;
        p.text(&r.title, rect(60.0, y + 5.0, tw, 20.0), 13.0, 600, -1, white(0.95 * a));
        let sub = if r.closing { "Closing…".to_string() } else { r.app.clone() };
        p.text(&sub, rect(60.0, y + 24.0, tw, 16.0), 11.0, 400, -1, white(0.55 * a));
        // The close button.
        let x = rect(w - 50.0, y + (ROW - 4.0 - 30.0) / 2.0, 30.0, 30.0);
        let xs = st.shade(Hit::Close(i));
        if xs > 0.0 {
            p.fill(x, 15.0, rgba(220, 70, 90, 0.55 + xs * 2.0));
        }
        let (cx, cy) = (x.left + 15.0, x.top + 15.0);
        p.line(cx - 5.0, cy - 5.0, cx + 5.0, cy + 5.0, white(0.85 * a), 1.6);
        p.line(cx - 5.0, cy + 5.0, cx + 5.0, cy - 5.0, white(0.85 * a), 1.6);
        hits.push((x, Hit::Close(i)));
    }
    let hidden = rows.len().saturating_sub(st.vis);
    let hint = if hidden > 0 {
        format!("Scroll for {hidden} more · Enter switches · Del closes · S settings · Esc")
    } else {
        "Click to switch · Del closes the selected one · S settings · Esc".to_string()
    };
    p.text(&hint, rect(16.0, h - FOOT, w - 32.0, FOOT - 6.0), 11.0, 400, 0, white(0.45));
}

fn draw_settings(p: &mut Painter, (w, _h): (f32, f32), st: &PanelState, hits: &mut Vec<(D2D_RECT_F, Hit)>) {
    let c = st.config;
    p.text("Wheel settings", rect(20.0, 14.0, 260.0, 24.0), 16.0, 600, -1, white(0.95));
    p.text("Saved right away", rect(20.0, 36.0, 260.0, 16.0), 11.0, 400, -1, white(0.55));
    button(p, st, hits, rect(w - 20.0 - 72.0, 16.0, 72.0, 30.0), "Back", Hit::Back, false);
    p.line(16.0, HEAD - 2.0, w - 16.0, HEAD - 2.0, white(0.10), 1.0);

    let label = |p: &mut Painter, y: f32, title: &str, sub: &str| {
        p.text(title, rect(20.0, y, 220.0, 20.0), 13.0, 600, -1, white(0.92));
        p.text(sub, rect(20.0, y + 19.0, 220.0, 16.0), 11.0, 400, -1, white(0.5));
    };
    // Which shortcut.
    let mut y = HEAD + 14.0;
    label(p, y, "Open the wheel with", "Off: only the normal keys");
    let code = c.shortcut_code();
    let opts = [(SHORTCUT_CTRL, "Ctrl+Tab"), (SHORTCUT_ALT, "Alt+Tab"), (SHORTCUT_OFF, "Off")];
    let mut x = w - 20.0;
    for &(k, name) in opts.iter().rev() {
        let bw = if k == SHORTCUT_OFF { 46.0 } else { 74.0 };
        x -= bw;
        button(p, st, hits, rect(x, y + 2.0, bw, 30.0), name, Hit::Shortcut(k), code == k);
        x -= 6.0;
    }
    // On/off switches.
    let toggle = |p: &mut Painter, hits: &mut Vec<(D2D_RECT_F, Hit)>, y: f32, on: bool, hit: Hit| {
        let r = rect(w - 20.0 - 46.0, y + 6.0, 46.0, 24.0);
        p.fill(r, 12.0, if on { accent(0.9) } else { white(0.16) });
        let sh = st.shade(hit);
        if sh > 0.0 {
            p.fill(r, 12.0, white(sh));
        }
        let kx = if on { r.right - 12.0 } else { r.left + 12.0 };
        p.dot(kx, r.top + 12.0, 9.0, white(0.95));
        hits.push((r, hit));
    };
    y += 54.0;
    label(p, y, "Quick switch", "A fast tap jumps to the last app");
    toggle(p, hits, y, c.quick_switch, Hit::QuickSwitch);
    y += 54.0;
    label(p, y, "Aim with the mouse", "Move toward a slice to pick it");
    toggle(p, hits, y, c.mouse_aim, Hit::MouseAim);
    y += 54.0;
    label(p, y, "Apps on the wheel", "Plus the All windows slice");
    let mut x = w - 20.0;
    for &n in [9usize, 7, 5].iter() {
        x -= 40.0;
        button(p, st, hits, rect(x, y + 2.0, 40.0, 30.0), &n.to_string(), Hit::Apps(n), c.apps == n);
        x -= 6.0;
    }

    // Every shortcut, written out for the chosen key.
    y += 50.0;
    p.line(16.0, y, w - 16.0, y, white(0.10), 1.0);
    y += 12.0;
    p.text("Shortcuts", rect(20.0, y, 200.0, 20.0), 13.0, 600, -1, white(0.92));
    y += 26.0;
    let k = c.key_name();
    let lines: Vec<(String, &str)> = if code == SHORTCUT_OFF {
        vec![("Off".into(), "Turn the wheel back on above, or in wheel.json")]
    } else {
        vec![
            (format!("{k}+Tab"), "Open the wheel / next app"),
            (format!("{k}+Shift+Tab"), "Previous app"),
            ("Arrow keys".into(), "Move while the wheel is open"),
            ("Mouse".into(), "Point at a slice; click to switch"),
            (format!("Let go of {k}"), "Switch to the selected app"),
            ("Esc".into(), "Close without switching"),
            ("S".into(), "Open these settings"),
            ("In the list".into(), "↑ ↓ move · Enter switch · Del close"),
        ]
    };
    for (keys, what) in lines {
        let kr = rect(20.0, y, 118.0, 22.0);
        p.fill(kr, 6.0, white(0.08));
        p.text(&keys, kr, 11.5, 600, 0, white(0.9));
        p.text(what, rect(148.0, y, w - 168.0, 22.0), 12.0, 400, -1, white(0.7));
        y += 28.0;
    }
    p.text("Saved in %APPDATA%\\Homebase\\wheel.json", rect(20.0, y + 6.0, w - 40.0, 16.0), 10.5, 400, -1, white(0.35));
}

// ---- Helpers ----

/// Which of `n` slices a direction points at. Slice 0 is at the top, then
/// clockwise. Screen Y grows downward.
fn slice_at(dx: f32, dy: f32, n: usize) -> usize {
    let turns = dx.atan2(-dy) / std::f32::consts::TAU;
    let turns = turns.rem_euclid(1.0);
    ((turns * n as f32 + 0.5).floor() as usize) % n
}

fn cursor_monitor() -> (MONITORINFO, u32) {
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (mi, dx)
    }
}

fn dib(dc: HDC, w: i32, h: i32) -> Option<(HBITMAP, *mut c_void)> {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let bmp = unsafe { CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, HANDLE::default(), 0) }.ok()?;
    if bits.is_null() {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(bmp.0));
        }
        return None;
    }
    Some((bmp, bits))
}

/// A bitmap in memory that Direct2D draws the wheel into (w × h pixels).
fn make_surface(gfx: &Gfx, w: i32, h: i32, dpi: u32) -> Option<Surface> {
    unsafe {
        let sdc = GetDC(HWND::default());
        let dc = CreateCompatibleDC(sdc);
        ReleaseDC(HWND::default(), sdc);
        let Some((bmp, _)) = dib(dc, w, h) else {
            let _ = DeleteDC(dc);
            return None;
        };
        let old = SelectObject(dc, HGDIOBJ(bmp.0));
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: dpi as f32,
            dpiY: dpi as f32,
            ..Default::default()
        };
        let made = gfx.d2d.CreateDCRenderTarget(&props).and_then(|rt| {
            rt.BindDC(dc, &RECT { left: 0, top: 0, right: w, bottom: h })?;
            Ok(rt)
        });
        match made {
            Ok(rt) => Some(Surface { dc, bmp, old, rt, size: (w, h) }),
            Err(_) => {
                SelectObject(dc, old);
                let _ = DeleteObject(HGDIOBJ(bmp.0));
                let _ = DeleteDC(dc);
                None
            }
        }
    }
}

/// Copies the screen under (x, y, w, h), shrunk by FROST with averaging, so
/// stretching it back up later looks like frosted glass.
fn capture_frost(x: i32, y: i32, w: i32, h: i32) -> Option<Frost> {
    let (sw, sh) = ((w / FROST).max(1), (h / FROST).max(1));
    unsafe {
        let sdc = GetDC(HWND::default());
        let dc = CreateCompatibleDC(sdc);
        let result = (|| {
            let (bmp, bits) = dib(dc, sw, sh)?;
            let old = SelectObject(dc, HGDIOBJ(bmp.0));
            SetStretchBltMode(dc, HALFTONE);
            let ok = StretchBlt(dc, 0, 0, sw, sh, sdc, x, y, w, h, SRCCOPY).as_bool();
            let mut pixels = std::slice::from_raw_parts(bits as *const u8, (sw * sh * 4) as usize).to_vec();
            SelectObject(dc, old);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            if !ok {
                return None;
            }
            for px in pixels.chunks_exact_mut(4) {
                px[3] = 255;
            }
            Some(Frost { pixels, size: (sw as u32, sh as u32) })
        })();
        let _ = DeleteDC(dc);
        ReleaseDC(HWND::default(), sdc);
        result
    }
}

/// While the wheel is up the panel must never take focus (keys reach it
/// through the hook). The list does take focus, for Esc, arrows and Delete.
unsafe fn set_activatable(hwnd: HWND, yes: bool) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let na = WS_EX_NOACTIVATE.0 as isize;
        let want = if yes { ex & !na } else { ex | na };
        if want != ex {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, want);
        }
    }
}

/// Brings a window to the front, restoring it if minimized.
fn focus(hwnd: HWND) {
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return;
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
        if GetForegroundWindow() == hwnd {
            return;
        }
        // Windows refused (it only lets the app the user last typed into pick
        // the front window). Holding Alt lifts that; the extra key in between
        // stops the app from opening its menu bar when Alt goes up.
        use crate::keyhook::{send, MASK_KEY};
        send(&[(VK_MENU, false)]);
        let _ = SetForegroundWindow(hwnd);
        send(&[(MASK_KEY, false), (MASK_KEY, true), (VK_MENU, true)]);
        if GetForegroundWindow() != hwnd {
            SwitchToThisWindow(hwnd, true);
        }
    }
}

/// The program's own name ("Visual Studio Code" rather than "Code").
fn file_description(exe: &str) -> Option<String> {
    if exe.is_empty() {
        return None;
    }
    let wide: Vec<u16> = exe.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(wide.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(wide.as_ptr()), 0, size, buf.as_mut_ptr() as _).ok()?;
        let mut ptr: *mut c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let mut langs: Vec<(u16, u16)> = Vec::new();
        if VerQueryValueW(buf.as_ptr() as _, w!("\\VarFileInfo\\Translation"), &mut ptr, &mut len).as_bool() && len >= 4
        {
            let pairs = std::slice::from_raw_parts(ptr as *const u16, (len / 2) as usize);
            for c in pairs.chunks(2) {
                if c.len() == 2 {
                    langs.push((c[0], c[1]));
                }
            }
        }
        langs.push((0x0409, 0x04B0));
        langs.push((0x0409, 0x04E4));
        for (lang, cp) in langs {
            let key = format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\FileDescription");
            let key_w: Vec<u16> = key.encode_utf16().chain(Some(0)).collect();
            if VerQueryValueW(buf.as_ptr() as _, PCWSTR(key_w.as_ptr()), &mut ptr, &mut len).as_bool() && len > 1 {
                let s = std::slice::from_raw_parts(ptr as *const u16, len as usize);
                let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
                let name = String::from_utf16_lossy(&s[..end]).trim().to_string();
                if !name.is_empty() {
                    return Some(name);
                }
            }
        }
        None
    }
}

// ---- Window messages ----

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // Windows calls back in here while the wheel is already busy (showing or
    // moving a window sends messages right away); those go to the default.
    let handled = WHEEL.with(|cell| {
        let Ok(mut slot) = cell.try_borrow_mut() else { return None };
        let w = slot.as_mut()?;
        handle(w, hwnd, msg, wparam, lparam)
    });
    match handled {
        Some(r) => r,
        None => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn handle(w: &mut Wheel, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    // The round wheel and its preview only take clicks.
    if hwnd != w.panel {
        return match msg {
            WM_LBUTTONDOWN => {
                w.click_wheel();
                Some(LRESULT(0))
            }
            _ => None,
        };
    }
    match msg {
        WM_WHEEL_OPEN => {
            w.config = Config::load();
            SHORTCUT.store(w.config.shortcut_code(), Ordering::SeqCst);
            w.open(wparam.0 != 0);
        }
        WM_WHEEL_NEXT => w.step(1),
        WM_WHEEL_PREV => w.step(-1),
        WM_WHEEL_CANCEL => {
            if matches!(w.mode, Mode::Pending | Mode::Wheel) {
                w.hide();
            }
        }
        WM_WHEEL_COMMIT => w.commit(),
        WM_WHEEL_SETTINGS => w.open_panel(View::Settings),
        WM_TIMER => match wparam.0 {
            TIMER_SHOW => w.show_wheel(),
            TIMER_TICK => w.tick(),
            TIMER_REFRESH => w.refresh_rows(),
            TIMER_DISARM => {
                unsafe {
                    let _ = KillTimer(w.panel, TIMER_DISARM);
                }
                w.armed = None;
                w.redraw_panel();
            }
            _ => return None,
        },
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                BeginPaint(w.panel, &mut ps);
            }
            if w.mode == Mode::Panel {
                w.paint_panel();
            }
            unsafe {
                let _ = EndPaint(w.panel, &ps);
            }
        }
        WM_ERASEBKGND => return Some(LRESULT(1)),
        WM_ACTIVATE => {
            // Clicked somewhere else: the list goes away, like Start does.
            if wparam.0 & 0xffff == 0 && w.mode == Mode::Panel {
                w.hide();
            }
            return None;
        }
        WM_KEYDOWN if w.mode == Mode::Panel => {
            if !w.panel_key(VIRTUAL_KEY(wparam.0 as u16)) {
                return None;
            }
        }
        WM_MOUSEMOVE if w.mode == Mode::Panel => {
            if !w.tracking {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: w.panel,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut tme);
                }
                w.tracking = true;
            }
            let h = w.hit_at(lparam);
            if h != w.hover {
                w.hover = h;
                if let Some(Hit::Row(i) | Hit::Close(i)) = h {
                    w.row_sel = i;
                }
                w.redraw_panel();
            }
        }
        WM_MOUSELEAVE => {
            w.tracking = false;
            if w.hover.take().is_some() || w.pressed.take().is_some() {
                w.redraw_panel();
            }
        }
        WM_LBUTTONDOWN if w.mode == Mode::Panel => {
            w.pressed = w.hit_at(lparam);
            w.redraw_panel();
        }
        WM_LBUTTONUP if w.mode == Mode::Panel => {
            let h = w.hit_at(lparam);
            let pressed = w.pressed.take();
            match h {
                Some(hit) if Some(hit) == pressed => w.click(hit),
                _ => w.redraw_panel(),
            }
        }
        WM_MOUSEWHEEL if w.mode == Mode::Panel && w.view == View::List => {
            let delta = ((wparam.0 >> 16) & 0xffff) as i16;
            let max = w.rows.len().saturating_sub(w.visible_rows());
            w.scroll = if delta > 0 { w.scroll.saturating_sub(2) } else { (w.scroll + 2).min(max) };
            w.redraw_panel();
        }
        _ => return None,
    }
    Some(LRESULT(0))
}

#[cfg(test)]
mod tests {
    use super::{slice_at, Config, SHORTCUT_ALT, SHORTCUT_CTRL, SHORTCUT_OFF};

    #[test]
    fn slices_start_at_top_and_go_clockwise() {
        assert_eq!(slice_at(0.0, -10.0, 8), 0); // up
        assert_eq!(slice_at(10.0, -10.0, 8), 1); // up-right
        assert_eq!(slice_at(10.0, 0.0, 8), 2); // right
        assert_eq!(slice_at(0.0, 10.0, 8), 4); // down
        assert_eq!(slice_at(-10.0, 0.0, 8), 6); // left
        assert_eq!(slice_at(-1.0, -10.0, 8), 0); // just left of up still top
        assert_eq!(slice_at(10.0, 0.0, 4), 1);
        assert_eq!(slice_at(3.0, 3.0, 1), 0);
    }

    #[test]
    fn settings_read_with_defaults() {
        let c: Config = serde_json::from_str(r#"{"shortcut":"alt+tab"}"#).unwrap();
        assert_eq!(c.shortcut_code(), SHORTCUT_ALT);
        assert!(c.quick_switch && c.mouse_aim);
        assert_eq!(c.apps, 7);
        let c: Config = serde_json::from_str(r#"{"shortcut":"off"}"#).unwrap();
        assert_eq!(c.shortcut_code(), SHORTCUT_OFF);
        assert_eq!(Config::default().shortcut_code(), SHORTCUT_CTRL);
    }
}

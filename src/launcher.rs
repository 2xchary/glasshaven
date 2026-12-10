//! The launcher Win opens: search, pinned apps, recent files, quick folders
//! and big power buttons, on a glass panel just above the dock.
//!
//! Typing searches right away (no need to click the box). Arrow keys move,
//! Enter opens, Esc or clicking elsewhere closes. Right-click an app to pin
//! or unpin it.

use windows::core::{Result, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, POINT};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_DOWN, VK_MENU, VK_UP};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, SetForegroundWindow, SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_SHOWWINDOW,
    SW_HIDE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

use crate::cards::{white, Action};
use crate::gfx::{rgba, Gfx};
use crate::home::{self, rect, Painter};
use crate::startapps::{self, Entry};
use crate::store::Store;

const W: f32 = 680.0;
const H: f32 = 600.0;
const PAD: f32 = 24.0;
const MAX_RESULTS: usize = 8;
/// How far below its place the launcher starts when opening, in DIPs.
const SLIDE: f32 = 16.0;
/// How long a Restart / Shut down button waits for its second click.
pub const ARM_MS: u64 = 4000;

/// Pinned at first, if installed, until the pins are changed by hand.
const STARTER_PINS: [&str; 16] = [
    "File Explorer",
    "Microsoft Edge",
    "Google Chrome",
    "Discord",
    "Steam",
    "Visual Studio Code",
    "Spotify",
    "WhatsApp",
    "Settings",
    "Microsoft Store",
    "Calculator",
    "Notepad",
    "Terminal",
    "Word",
    "Excel",
    "Paint",
];

pub enum Key {
    Nothing,
    Redraw,
    Close,
    Open(String),
}

pub struct Launcher {
    pub hwnd: HWND,
    dpi: u32,
    hits: Vec<(D2D_RECT_F, Action)>,
    pub apps: Vec<Entry>,
    folders: Vec<Entry>,
    recent: Vec<Entry>,
    pub query: String,
    selected: usize,
    /// A Restart / Shut down button waiting for its second click: (button, when).
    pub armed: Option<(u8, u64)>,
    pub visible: bool,
    pub fb: home::Feedback,
    /// Opening slide, 0 to 1, and where the window ends up.
    pub open_t: f32,
    target: (i32, i32),
}

impl Launcher {
    pub fn create(hinst: HINSTANCE, class: PCWSTR) -> Result<Launcher> {
        let hwnd = home::create_card_window(hinst, class, HWND::default(), WS_EX_TOOLWINDOW | WS_EX_TOPMOST, 0, 0, 1, 1)?;
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        // The same glass as the dock and cards: light blur, violet wash painted in
        // paint_with (draw adds a little more, as it sits over busy app windows).
        crate::glass::apply_blur(hwnd);
        Ok(Launcher {
            hwnd,
            dpi: 96,
            hits: Vec::new(),
            apps: Vec::new(),
            folders: Vec::new(),
            recent: Vec::new(),
            query: String::new(),
            selected: 0,
            armed: None,
            visible: false,
            fb: home::Feedback::default(),
            open_t: 1.0,
            target: (0, 0),
        })
    }

    /// Opens on the monitor the mouse is on, centred just above the dock.
    pub fn show(&mut self) {
        self.query.clear();
        self.selected = 0;
        self.armed = None;
        self.folders = startapps::quick_folders();
        self.recent = startapps::recent_files(4);
        unsafe {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(mon, &mut mi);
            let (mut dx, mut dy) = (96, 96);
            let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            self.dpi = dx;
            let s = dx as f32 / 96.0;
            let (w, h) = ((W * s).round() as i32, (H * s).round() as i32);
            let work = mi.rcWork;
            let x = work.left + (work.right - work.left - w) / 2;
            let y = (work.bottom - h - (10.0 * s) as i32).max(work.top);
            // Starts a little low and slides up into place (see step()).
            self.target = (x, y);
            self.open_t = 0.0;
            self.fb = home::Feedback::default();
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, x, y + (SLIDE * s) as i32, w, h, SWP_SHOWWINDOW);
            // Take the keyboard so typing goes straight into search. Windows
            // sometimes refuses this to a background app; a tap of Alt (marked
            // as Homebase's own) lifts that block.
            let _ = SetForegroundWindow(self.hwnd);
            if GetForegroundWindow() != self.hwnd {
                crate::keyhook::send(&[(VK_MENU, false), (VK_MENU, true)]);
                let _ = SetForegroundWindow(self.hwnd);
            }
            let _ = SetFocus(self.hwnd);
        }
        self.visible = true;
    }

    pub fn hide(&mut self) {
        if self.visible {
            self.visible = false;
            self.armed = None;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    pub fn pinned(&self, store: &Store) -> Vec<Entry> {
        match &store.pinned {
            Some(list) => list.iter().filter_map(|t| self.apps.iter().find(|a| a.target == *t).cloned()).collect(),
            None => STARTER_PINS
                .iter()
                .filter_map(|n| self.apps.iter().find(|a| a.name.eq_ignore_ascii_case(n)).cloned())
                .take(12)
                .collect(),
        }
    }

    /// Right-click on an app: pin it, or unpin it if it already is.
    pub fn toggle_pin(&self, store: &mut Store, target: &str) {
        if !target.starts_with("shell:AppsFolder\\") {
            return;
        }
        let mut list: Vec<String> = self.pinned(store).into_iter().map(|e| e.target).collect();
        if let Some(i) = list.iter().position(|t| t == target) {
            list.remove(i);
        } else if list.len() < 12 {
            list.push(target.to_string());
        }
        store.pinned = Some(list);
        store.save();
    }

    fn results(&self) -> Vec<Entry> {
        let mut found: Vec<(u32, &Entry)> = self
            .apps
            .iter()
            .chain(self.folders.iter())
            .chain(self.recent.iter())
            .filter_map(|e| startapps::score(&e.name, &self.query).map(|s| (s, e)))
            .collect();
        found.sort_by_key(|(s, e)| (*s, e.name.len()));
        found.into_iter().take(MAX_RESULTS).map(|(_, e)| e.clone()).collect()
    }

    pub fn key_char(&mut self, ch: u32) -> Key {
        match ch {
            0x1B => Key::Close,
            0x0D => match self.results().get(self.selected) {
                Some(e) if !self.query.is_empty() => Key::Open(e.target.clone()),
                _ => Key::Nothing,
            },
            0x08 => {
                self.query.pop();
                self.selected = 0;
                Key::Redraw
            }
            c if c >= 0x20 => {
                if let Some(c) = char::from_u32(c) {
                    if self.query.chars().count() < 60 {
                        self.query.push(c);
                        self.selected = 0;
                    }
                }
                Key::Redraw
            }
            _ => Key::Nothing,
        }
    }

    pub fn key_down(&mut self, vk: u16) -> Key {
        if self.query.is_empty() {
            return Key::Nothing;
        }
        let n = self.results().len();
        if vk == VK_DOWN.0 && self.selected + 1 < n {
            self.selected += 1;
            Key::Redraw
        } else if vk == VK_UP.0 && self.selected > 0 {
            self.selected -= 1;
            Key::Redraw
        } else {
            Key::Nothing
        }
    }

    /// One animation frame. Returns true while anything is still moving.
    pub fn step(&mut self) -> bool {
        let mut busy = self.fb.step();
        if self.visible && self.open_t < 1.0 {
            self.open_t = (self.open_t + 0.2).min(1.0);
            let ease = 1.0 - (1.0 - self.open_t).powi(3);
            let s = self.dpi as f32 / 96.0;
            let y = self.target.1 + ((1.0 - ease) * SLIDE * s) as i32;
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    self.target.0,
                    y,
                    0,
                    0,
                    windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                );
            }
            busy = true;
        }
        busy
    }

    pub fn track_mouse(&mut self, x_px: i32, y_px: i32) -> bool {
        let s = self.dpi as f32 / 96.0;
        self.fb.track(&self.hits, x_px as f32 / s, y_px as f32 / s)
    }

    pub fn hit_test(&self, x_px: i32, y_px: i32) -> Option<Action> {
        let s = self.dpi as f32 / 96.0;
        let (x, y) = (x_px as f32 / s, y_px as f32 / s);
        self.hits
            .iter()
            .rev()
            .find(|(r, _)| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom)
            .map(|(_, a)| a.clone())
    }

    pub fn paint(&mut self, gfx: &mut Gfx, store: &Store) {
        let pinned = self.pinned(store);
        let results = if self.query.is_empty() { Vec::new() } else { self.results() };
        let me = &*self;
        let hits = home::paint_with(self.hwnd, self.dpi, gfx, self.fb, |p, (w, h)| draw(p, w, h, me, &pinned, &results));
        self.hits = hits;
    }
}

fn label(p: &mut Painter, s: &str, y: f32) {
    p.text(s, rect(PAD, y, 300.0, 16.0), 11.0, 600, -1, white(0.7));
}

fn icon(p: &mut Painter, target: &str, r: D2D_RECT_F) {
    if !p.icon(target, r) {
        p.fill(r, 8.0, white(0.16));
    }
}

/// A crescent: a disc with a smaller disc taken out of its upper right,
/// drawn as thin horizontal strokes.
fn moon(p: &mut Painter, cx: f32, cy: f32, c: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F) {
    let (r, cut_r, cut_x, cut_y) = (12.0f32, 10.0f32, cx + 7.0, cy - 5.0);
    let mut y = cy - r;
    while y <= cy + r {
        let half = (r * r - (y - cy) * (y - cy)).max(0.0).sqrt();
        let (x0, x1) = (cx - half, cx + half);
        let dy = y - cut_y;
        let segs: Vec<(f32, f32)> = if dy.abs() < cut_r {
            let ch = (cut_r * cut_r - dy * dy).sqrt();
            vec![(x0, x1.min(cut_x - ch)), ((cut_x + ch).max(x0), x1)]
        } else {
            vec![(x0, x1)]
        };
        for (a, b) in segs {
            if b > a {
                p.line(a, y, b, y, c, 0.6);
            }
        }
        y += 0.5;
    }
}

fn draw(p: &mut Painter, w: f32, h: f32, l: &Launcher, pinned: &[Entry], results: &[Entry]) {
    let inner = w - 2.0 * PAD;

    // A deeper tint over the cards' glass: the launcher opens over any window,
    // white pages included, and its white text and icons must read on all of them.
    if !crate::glass::SOLID.load(std::sync::atomic::Ordering::Relaxed) {
        p.fill(rect(0.0, 0.0, w, h), 8.0, rgba(18, 12, 36, 0.48));
    }

    // Search box (typing goes here without clicking it).
    let sb = rect(PAD, PAD, inner, 46.0);
    p.fill(sb, 12.0, white(0.10));
    p.outline(sb, 12.0, white(0.16), 1.0);
    // Magnifier as a line glyph (a ring, not a filled disc, so the glass shows through).
    p.arc_span(PAD + 24.0, PAD + 21.0, 6.0, 0.0, 1.0, white(0.8), 2.0);
    p.line(PAD + 28.5, PAD + 25.5, PAD + 34.0, PAD + 31.0, white(0.8), 2.2);
    let text_r = rect(PAD + 46.0, PAD, inner - 60.0, 46.0);
    if l.query.is_empty() {
        p.text("Type to search apps, folders and files", text_r, 15.0, 400, -1, white(0.5));
    } else {
        p.text(&format!("{}|", l.query), text_r, 15.0, 500, -1, white(1.0));
    }

    if l.query.is_empty() {
        // Pinned apps: 6 across, 2 rows.
        label(p, "PINNED", 90.0);
        p.text("Right-click an app to pin or unpin", rect(w - PAD - 300.0, 90.0, 300.0, 16.0), 11.0, 400, 1, white(0.5));
        let tile_w = inner / 6.0;
        for (i, e) in pinned.iter().take(12).enumerate() {
            let x = PAD + (i % 6) as f32 * tile_w;
            let y = 112.0 + (i / 6) as f32 * 86.0;
            let tile = rect(x + 3.0, y, tile_w - 6.0, 82.0);
            icon(p, &e.target, rect(x + (tile_w - 40.0) / 2.0, y + 8.0, 40.0, 40.0));
            p.text(&e.name, rect(x + 4.0, y + 54.0, tile_w - 8.0, 18.0), 12.0, 400, 0, white(0.95));
            p.hit(tile, Action::Open(e.target.clone()));
        }
        if pinned.is_empty() {
            let msg = if l.apps.is_empty() { "Loading apps…" } else { "Search for an app, then right-click it to pin it" };
            p.text(msg, rect(PAD, 140.0, inner, 20.0), 13.0, 400, -1, white(0.6));
        }

        // Recent files: 2 columns, 2 rows.
        label(p, "RECENT", 298.0);
        let col_w = (inner - 12.0) / 2.0;
        for (i, e) in l.recent.iter().take(4).enumerate() {
            let x = PAD + (i % 2) as f32 * (col_w + 12.0);
            let y = 320.0 + (i / 2) as f32 * 34.0;
            icon(p, &e.target, rect(x + 4.0, y + 6.0, 20.0, 20.0));
            p.text(&e.name, rect(x + 32.0, y, col_w - 36.0, 32.0), 12.5, 400, -1, white(0.92));
            p.hit(rect(x, y, col_w, 32.0), Action::Open(e.target.clone()));
        }
        if l.recent.is_empty() {
            p.text("Nothing opened recently", rect(PAD, 326.0, inner, 20.0), 12.0, 400, -1, white(0.55));
        }

        // Quick folders.
        label(p, "FOLDERS", 402.0);
        let n = l.folders.len().max(1) as f32;
        let chip_w = (inner - (n - 1.0) * 8.0) / n;
        for (i, e) in l.folders.iter().enumerate() {
            let x = PAD + i as f32 * (chip_w + 8.0);
            let r = rect(x, 424.0, chip_w, 40.0);
            p.fill(r, 10.0, white(0.09));
            icon(p, &e.target, rect(x + 10.0, 434.0, 20.0, 20.0));
            p.text(&e.name, rect(x + 36.0, 424.0, chip_w - 40.0, 40.0), 12.0, 500, -1, white(0.95));
            p.hit(r, Action::Open(e.target.clone()));
        }
    } else {
        // Search results.
        for (i, e) in results.iter().enumerate() {
            let y = 88.0 + i as f32 * 46.0;
            let r = rect(PAD, y, inner, 42.0);
            if i == l.selected {
                p.fill(r, 10.0, white(0.16));
            }
            icon(p, &e.target, rect(PAD + 10.0, y + 7.0, 28.0, 28.0));
            p.text(&e.name, rect(PAD + 50.0, y, inner - 150.0, 42.0), 14.0, 500, -1, white(1.0));
            p.text(e.kind, rect(w - PAD - 100.0, y, 88.0, 42.0), 11.5, 400, 1, white(0.55));
            p.hit(r, Action::Open(e.target.clone()));
        }
        if results.is_empty() {
            p.text("No matches", rect(PAD, 100.0, inner, 20.0), 13.0, 400, -1, white(0.6));
        }
    }

    // Power: four big buttons. Restart and Shut down ask for a second click.
    let top = h - PAD - 92.0;
    let bw = (inner - 3.0 * 12.0) / 4.0;
    let names = ["Sleep", "Restart", "Shut down", "Lock"];
    for (i, name) in names.iter().enumerate() {
        let i = i as u8;
        let x = PAD + i as f32 * (bw + 12.0);
        let r = rect(x, top, bw, 92.0);
        let armed = l.armed.map(|(b, _)| b) == Some(i);
        let bg = match (i, armed) {
            (2, true) => rgba(255, 92, 92, 0.55),
            // Glass like the rest, with only a hint of red until it is armed.
            (2, false) => rgba(255, 120, 140, 0.15),
            (_, true) => rgba(255, 184, 107, 0.45),
            _ => white(0.11),
        };
        p.fill(r, 16.0, bg);
        p.outline(r, 16.0, white(if armed { 0.5 } else { 0.14 }), 1.0);
        let (cx, cy) = (x + bw / 2.0, top + 34.0);
        let c = white(1.0);
        match i {
            0 => moon(p, cx, cy, c),
            1 => {
                p.arc_span(cx, cy, 11.0, 0.12, 0.92, c, 3.0);
                // Arrow head at the top.
                p.line(cx + 4.0, cy - 11.0, cx - 1.0, cy - 16.0, c, 3.0);
                p.line(cx + 4.0, cy - 11.0, cx - 1.0, cy - 6.0, c, 3.0);
            }
            2 => {
                p.arc_span(cx, cy, 11.0, 0.13, 0.87, c, 3.0);
                p.line(cx, cy - 15.0, cx, cy - 2.0, c, 3.0);
            }
            _ => {
                p.arc_span(cx, cy - 4.0, 6.5, 0.75, 1.25, c, 2.6);
                p.line(cx - 6.5, cy - 4.0, cx - 6.5, cy - 1.0, c, 2.6);
                p.line(cx + 6.5, cy - 4.0, cx + 6.5, cy - 1.0, c, 2.6);
                p.fill(rect(cx - 10.0, cy - 1.0, 20.0, 15.0), 3.0, c);
            }
        }
        let text = if armed { format!("Click again to {}", name.to_lowercase()) } else { name.to_string() };
        p.text(&text, rect(x + 6.0, top + 56.0, bw - 12.0, 24.0), if armed { 12.5 } else { 15.0 }, 600, 0, white(1.0));
        p.hit(r, Action::Power(i));
    }
}

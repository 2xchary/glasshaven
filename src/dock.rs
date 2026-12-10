//! The dock (taskbar) on one monitor: three floating glass pods (launcher,
//! open apps, tray and clock), its reserved strip, and how it draws.

use std::collections::HashMap;

use windows::core::{w, Result};
use windows::Win32::Foundation::{HINSTANCE, HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1HwndRenderTarget, ID2D1SolidColorBrush, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_ELLIPSE,
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{IDWriteTextFormat, DWRITE_MEASURING_MODE_NATURAL};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{InvalidateRect, HMONITOR};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::Shell::{SHAppBarMessage, ABE_BOTTOM, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, APPBARDATA};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, SetWindowPos, ShowWindow, HMENU, HWND_TOPMOST, SWP_HIDEWINDOW, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::apps::AppGroup;
use crate::gfx::{rgba, Gfx};
use crate::status::Status;

pub const WM_APPBAR: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;

// Sizes in DIPs (1 DIP = 1 px at 100% scaling).
const BAR_H: f32 = 48.0;
const GAP_BOTTOM: f32 = 12.0;
const GAP_TOP: f32 = 8.0;
/// Same as the home cards' outer margin, so the pods line up with the card columns.
const SIDE: f32 = 28.0;
const PAD: f32 = 5.0;
const SLOT: f32 = 38.0;
const SLOT_GAP: f32 = 4.0;
const ICON: f32 = 24.0;
const STATUS_W: f32 = 296.0;
const BATTERY_W: f32 = 60.0;
/// The "Search" pill beside the launcher button, as in the draft.
const SEARCH_W: f32 = 176.0;

/// Height from the bottom of the screen to the top of the dock, in DIPs.
/// The home cards stop above this, whatever the work area says.
pub const FLOAT_H: f32 = BAR_H + GAP_BOTTOM;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit {
    Launcher,
    App(usize),
    Peek,
    /// The battery area: opens Windows' quick settings (Wi-Fi, sound, Bluetooth...).
    QuickSettings,
    /// The "Search" pill: opens the launcher, ready to type.
    Search,
    /// Brings back the real Windows taskbar until it is put away again.
    Classic,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum PodKind {
    Launcher,
    Apps,
    Status,
}

/// One floating glass island of the dock, in its own window.
struct Pod {
    hwnd: HWND,
    kind: PodKind,
    rt: Option<ID2D1HwndRenderTarget>,
    hits: Vec<(D2D_RECT_F, Hit)>,
}

/// The dock on one monitor: three pods (launcher, open apps, tray and clock).
pub struct Dock {
    pub monitor: HMONITOR,
    pub dpi: u32,
    pub fullscreen_hidden: bool,
    pub hover: Option<Hit>,
    /// How far the hover highlight has faded in (0 to 1).
    pub hover_t: f32,
    /// The button under a held-down mouse button.
    pub pressed: Option<Hit>,
    last_reserved: RECT,
    area: RECT,
    pods: Vec<Pod>,
    /// Icons, made on the apps pod's render target (they only work there).
    bitmaps: HashMap<String, ID2D1Bitmap>,
    app_count: usize,
    has_battery: bool,
}

impl Dock {
    pub fn create(class: windows::core::PCWSTR, hinst: HINSTANCE, monitor: HMONITOR, mon: RECT, dpi: u32) -> Result<Self> {
        let mut pods = Vec::new();
        for kind in [PodKind::Launcher, PodKind::Apps, PodKind::Status] {
            match make_pod_window(class, hinst) {
                Ok(hwnd) => pods.push(Pod { hwnd, kind, rt: None, hits: Vec::new() }),
                Err(e) => {
                    for p in &pods {
                        unsafe {
                            let _ = DestroyWindow(p.hwnd);
                        }
                    }
                    return Err(e);
                }
            }
        }
        let mut dock = Dock {
            monitor,
            dpi,
            fullscreen_hidden: false,
            hover: None,
            hover_t: 0.0,
            pressed: None,
            last_reserved: RECT::default(),
            area: mon,
            pods,
            bitmaps: HashMap::new(),
            app_count: 0,
            has_battery: true,
        };
        dock.reserve_space(mon);
        Ok(dock)
    }

    /// Whether `hwnd` is one of this dock's pods.
    pub fn owns(&self, hwnd: HWND) -> bool {
        self.pods.iter().any(|p| p.hwnd == hwnd)
    }

    pub fn invalidate(&self) {
        for p in &self.pods {
            unsafe {
                let _ = InvalidateRect(p.hwnd, None, false);
            }
        }
    }

    /// Shows or hides every pod (the apps pod only shows when there are apps).
    pub fn set_visible(&self, on: bool) {
        for p in &self.pods {
            let show = on && (p.kind != PodKind::Apps || self.app_count > 0);
            unsafe {
                let _ = ShowWindow(p.hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
        }
    }

    fn should_show(&self) -> bool {
        !self.fullscreen_hidden && !crate::taskbar::PEEKING.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Only the launcher pod is registered as the appbar (and gets WM_APPBAR).
    fn appbar(&self) -> APPBARDATA {
        APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: self.pods[0].hwnd,
            uCallbackMessage: WM_APPBAR,
            uEdge: ABE_BOTTOM,
            ..Default::default()
        }
    }

    /// Tells Windows to keep maximized windows above the dock on this monitor.
    fn reserve_space(&mut self, mon: RECT) {
        unsafe {
            let mut abd = self.appbar();
            SHAppBarMessage(ABM_NEW, &mut abd);
        }
        self.set_position(mon);
    }

    pub fn set_position(&mut self, mon: RECT) {
        let s = self.dpi as f32 / 96.0;
        let px = |v: f32| (v * s).round() as i32;
        let reserve = px(GAP_TOP + BAR_H + GAP_BOTTOM);
        unsafe {
            let mut abd = self.appbar();
            abd.rc = RECT { left: mon.left, top: mon.bottom - reserve, right: mon.right, bottom: mon.bottom };
            SHAppBarMessage(ABM_QUERYPOS, &mut abd);
            abd.rc.top = abd.rc.bottom - reserve;
            if abd.rc == self.last_reserved {
                return; // nothing changed: avoids two docks waking each other forever
            }
            self.last_reserved = abd.rc;
            SHAppBarMessage(ABM_SETPOS, &mut abd);
            self.area = abd.rc;
        }
        self.place_pods();
    }

    /// Updates what the pods' sizes depend on; moves them if anything changed.
    pub fn update_layout(&mut self, groups: &[AppGroup], status: &Status) {
        let count = groups.iter().filter(|g| g.monitor == self.monitor).count();
        let has_battery = status.battery.is_some();
        if count != self.app_count || has_battery != self.has_battery {
            self.app_count = count;
            self.has_battery = has_battery;
            self.place_pods();
        }
    }

    fn place_pods(&mut self) {
        let s = self.dpi as f32 / 96.0;
        let px = |v: f32| (v * s).round() as i32;
        let r = self.area;
        let top = r.bottom - px(GAP_BOTTOM + BAR_H);
        let h = px(BAR_H);
        let show = self.should_show();

        let launcher_w = px(SLOT + 6.0 + SEARCH_W + 2.0 * PAD);
        let launcher_x = r.left + px(SIDE);
        let status_w = px(if self.has_battery { STATUS_W } else { STATUS_W - BATTERY_W });
        let status_x = r.right - px(SIDE) - status_w;

        // Apps pod: just wide enough for its icons, centered on the screen.
        let n = self.app_count as f32;
        let wanted = px(n * SLOT + (n - 1.0).max(0.0) * SLOT_GAP + 2.0 * PAD);
        let room_left = launcher_x + launcher_w + px(12.0);
        // Leave room for the island, which sits left of the clock pod, at its widest
        // (an alert), so a new alert never lands on top of the apps.
        let room_right = status_x - px(crate::island::GAP + crate::island::ALERT.0 + 12.0);
        let apps_w = wanted.min(room_right - room_left).max(1);
        let apps_x = (r.left + (r.right - r.left - apps_w) / 2).clamp(room_left, (room_right - apps_w).max(room_left));

        for i in 0..self.pods.len() {
            let kind = self.pods[i].kind;
            let (x, w) = match kind {
                PodKind::Launcher => (launcher_x, launcher_w),
                PodKind::Apps => (apps_x, apps_w),
                PodKind::Status => (status_x, status_w),
            };
            let visible = show && (kind != PodKind::Apps || self.app_count > 0);
            let flags = SWP_NOACTIVATE | if visible { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW };
            unsafe {
                let _ = SetWindowPos(self.pods[i].hwnd, HWND_TOPMOST, x, top, w, h, flags);
            }
            if let Some(rt) = &self.pods[i].rt {
                let (cw, ch) = client_px(self.pods[i].hwnd);
                unsafe {
                    let _ = rt.Resize(&D2D_SIZE_U { width: cw, height: ch });
                }
            }
        }
        self.invalidate();
    }

    /// Where the icon of dock app `index` (into the app groups) is on screen, in pixels.
    pub fn app_slot_rect(&self, index: usize) -> Option<RECT> {
        let pod = self.pods.iter().find(|p| p.kind == PodKind::Apps)?;
        let (r, _) = pod.hits.iter().find(|(_, h)| *h == Hit::App(index))?;
        let s = self.dpi as f32 / 96.0;
        let mut w = RECT::default();
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetWindowRect(pod.hwnd, &mut w).ok()?;
        }
        Some(RECT {
            left: w.left + (r.left * s).round() as i32,
            top: w.top + (r.top * s).round() as i32,
            right: w.left + (r.right * s).round() as i32,
            bottom: w.top + (r.bottom * s).round() as i32,
        })
    }

    /// Where the tray-and-clock pod is on screen, if it is showing (the island sits beside it).
    pub fn status_pod_rect(&self) -> Option<RECT> {
        let pod = self.pods.iter().find(|p| p.kind == PodKind::Status)?;
        unsafe {
            if !windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(pod.hwnd).as_bool() {
                return None;
            }
            let mut r = RECT::default();
            windows::Win32::UI::WindowsAndMessaging::GetWindowRect(pod.hwnd, &mut r).ok()?;
            Some(r)
        }
    }

    pub fn destroy(&mut self) {
        unsafe {
            let mut abd = self.appbar();
            SHAppBarMessage(ABM_REMOVE, &mut abd);
            for p in self.pods.drain(..) {
                let _ = DestroyWindow(p.hwnd);
            }
        }
    }

    pub fn hit_test(&self, hwnd: HWND, x_px: i32, y_px: i32) -> Option<Hit> {
        let s = self.dpi as f32 / 96.0;
        let (x, y) = (x_px as f32 / s, y_px as f32 / s);
        let pod = self.pods.iter().find(|p| p.hwnd == hwnd)?;
        pod.hits
            .iter()
            .find(|(r, _)| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom)
            .map(|(_, h)| *h)
    }

    /// The mouse left `hwnd`: drop the hover only if it belonged to that pod
    /// (moving straight onto another pod may already have set a new one).
    pub fn clear_hover(&mut self, hwnd: HWND) {
        if let (Some(h), Some(pod)) = (self.hover, self.pods.iter().find(|p| p.hwnd == hwnd)) {
            if pod.hits.iter().any(|(_, x)| *x == h) {
                self.hover = None;
            }
        }
    }

    pub fn paint(&mut self, hwnd: HWND, gfx: &mut Gfx, groups: &[AppGroup], status: &Status, peeking: bool) {
        let Some(i) = self.pods.iter().position(|p| p.hwnd == hwnd) else { return };
        if self.pods[i].rt.is_none() {
            match make_target(gfx, hwnd, self.dpi) {
                Ok(rt) => {
                    self.pods[i].rt = Some(rt);
                    if self.pods[i].kind == PodKind::Apps {
                        self.bitmaps.clear();
                    }
                }
                Err(_) => return,
            }
        }
        let rt = self.pods[i].rt.clone().unwrap();
        let result = unsafe { self.draw(i, &rt, gfx, groups, status, peeking) };
        if result.is_err() {
            // Device lost or similar: rebuild this pod on the next paint.
            self.pods[i].rt = None;
            if self.pods[i].kind == PodKind::Apps {
                self.bitmaps.clear();
            }
        }
    }

    unsafe fn draw(
        &mut self,
        i: usize,
        rt: &ID2D1HwndRenderTarget,
        gfx: &mut Gfx,
        groups: &[AppGroup],
        status: &Status,
        peeking: bool,
    ) -> Result<()> {
        unsafe {
            let s = self.dpi as f32 / 96.0;
            let (wpx, _) = client_px(self.pods[i].hwnd);
            let w = wpx as f32 / s;
            let h = BAR_H;
            let top = (h - SLOT) / 2.0;
            let mut hits = Vec::new();

            rt.BeginDraw();
            rt.Clear(Some(&rgba(0, 0, 0, 0.0)));
            let brush = rt.CreateSolidColorBrush(&rgba(255, 255, 255, 1.0), None)?;
            // The blur alone, plus a very thin violet wash (lighter than the
            // cards'), so the pods float as nearly clear glass.
            brush.SetColor(&crate::glass::dock_wash());
            rt.FillRoundedRectangle(&rounded(rect(0.0, 0.0, w, h), 8.0), &brush);
            // A thin light edge, so the see-through glass still reads as a shape.
            brush.SetColor(&rgba(255, 255, 255, 0.16));
            rt.DrawRoundedRectangle(&rounded(rect(0.5, 0.5, w - 0.5, h - 0.5), 8.0), &brush, 1.0, None);

            match self.pods[i].kind {
                PodKind::Launcher => {
                    // Four rounded squares.
                    let launcher = rect(PAD, top, PAD + SLOT, top + SLOT);
                    self.slot_bg(rt, &brush, launcher, Hit::Launcher, 0.10)?;
                    brush.SetColor(&rgba(255, 255, 255, 0.95));
                    let (cx, cy) = (launcher.left + SLOT / 2.0, launcher.top + SLOT / 2.0);
                    for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                        let x = cx + dx * 4.5 - 3.5;
                        let y = cy + dy * 4.5 - 3.5;
                        rt.FillRoundedRectangle(&rounded(rect(x, y, x + 7.0, y + 7.0), 1.8), &brush);
                    }
                    hits.push((launcher, Hit::Launcher));

                    // Search pill.
                    let search = rect(launcher.right + 6.0, top, launcher.right + 6.0 + SEARCH_W, top + SLOT);
                    self.slot_bg(rt, &brush, search, Hit::Search, 0.08)?;
                    brush.SetColor(&rgba(255, 255, 255, 0.85));
                    let (mx, my) = (search.left + 17.0, search.top + SLOT / 2.0 - 1.0);
                    rt.DrawEllipse(&D2D1_ELLIPSE { point: pt(mx, my), radiusX: 5.5, radiusY: 5.5 }, &brush, 1.6, None);
                    rt.DrawLine(pt(mx + 4.0, my + 4.0), pt(mx + 8.0, my + 8.0), &brush, 1.8, None);
                    if let Some(f) = gfx.format(13.0, 400, -1) {
                        text(rt, "Search", &f, rect(search.left + 32.0, search.top, search.right - 8.0, search.bottom), &brush);
                    }
                    hits.push((search, Hit::Search));
                }
                PodKind::Apps => {
                    let mine: Vec<(usize, &AppGroup)> =
                        groups.iter().enumerate().filter(|(_, g)| g.monitor == self.monitor).collect();
                    let mut x = PAD;
                    for (index, group) in mine {
                        let slot = rect(x, top, x + SLOT, top + SLOT);
                        let active = group.is_active();
                        // Monotone icons sit on a glass tile, like the dock's own buttons.
                        let base = match (active, crate::gfx::monotone()) {
                            (true, _) => 0.16,
                            (false, true) => 0.08,
                            (false, false) => 0.0,
                        };
                        self.slot_bg(rt, &brush, slot, Hit::App(index), base)?;
                        let ix = slot.left + (SLOT - ICON) / 2.0;
                        let iy = slot.top + (SLOT - ICON) / 2.0 - 2.0;
                        if let Some(bmp) = self.bitmap_for(rt, gfx, group) {
                            rt.DrawBitmap(&bmp, Some(&rect(ix, iy, ix + ICON, iy + ICON)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                        } else {
                            // No readable icon: a tile with the first letter of the window title.
                            let tile = rect(ix, iy, ix + ICON, iy + ICON);
                            brush.SetColor(&rgba(255, 255, 255, 0.22));
                            rt.FillRoundedRectangle(&rounded(tile, 6.0), &brush);
                            brush.SetColor(&rgba(255, 255, 255, 1.0));
                            let letter: String = group.title.chars().find(|c| c.is_alphanumeric()).into_iter().collect();
                            text(rt, &letter.to_uppercase(), &gfx.text_center, tile, &brush);
                        }
                        // Running indicator: a wide pill for the app in front, a dot otherwise,
                        // with a second dot beside it when the app has several windows.
                        let n = group.windows.len();
                        let (pw, alpha) = if active { (14.0, 1.0) } else { (5.0, 0.6) };
                        let extra = if n > 1 { 2.0 + 4.0 } else { 0.0 };
                        brush.SetColor(&rgba(255, 255, 255, alpha));
                        let px0 = slot.left + (SLOT - pw - extra) / 2.0;
                        rt.FillRoundedRectangle(&rounded(rect(px0, slot.bottom - 4.5, px0 + pw, slot.bottom - 1.5), 1.5), &brush);
                        if n > 1 {
                            let dx = px0 + pw + 2.0;
                            brush.SetColor(&rgba(255, 255, 255, 0.6));
                            rt.FillRoundedRectangle(&rounded(rect(dx, slot.bottom - 4.5, dx + 4.0, slot.bottom - 1.5), 1.5), &brush);
                            // And a count badge on the icon's top-right corner.
                            let (bx, by, br) = (ix + ICON - 1.0, iy + 1.0, 6.5);
                            brush.SetColor(&rgba(255, 255, 255, 0.96));
                            rt.FillEllipse(&D2D1_ELLIPSE { point: pt(bx, by), radiusX: br, radiusY: br }, &brush);
                            if let Some(f) = gfx.format(9.0, 700, 0) {
                                brush.SetColor(&rgba(34, 24, 58, 1.0));
                                let label = if n > 9 { "9+".to_string() } else { n.to_string() };
                                text(rt, &label, &f, rect(bx - br - 2.0, by - br - 0.5, bx + br + 2.0, by + br - 0.5), &brush);
                            }
                        }
                        hits.push((slot, Hit::App(index)));
                        x += SLOT + SLOT_GAP;
                    }
                }
                PodKind::Status => {
                    // Clock, battery, then the ^ button for the real tray.
                    let clock = rect(w - 10.0 - 84.0, 0.0, w - 10.0, h);
                    brush.SetColor(&rgba(255, 255, 255, 1.0));
                    text(rt, &status.time, &gfx.text_right_bold, rect(clock.left, 6.0, clock.right, 25.0), &brush);
                    brush.SetColor(&rgba(255, 255, 255, 0.85));
                    text(rt, &status.date, &gfx.text_right_small, rect(clock.left, 24.0, clock.right, 42.0), &brush);

                    // Wi-Fi, volume and battery: one button for Windows' quick settings.
                    let right_edge = clock.left - 8.0;
                    let group_w = 46.0 + if status.battery.is_some() { 62.0 } else { 0.0 };
                    let button = rect(right_edge - group_w - 6.0, (h - 34.0) / 2.0, right_edge + 2.0, (h + 34.0) / 2.0);
                    self.slot_bg(rt, &brush, button, Hit::QuickSettings, 0.0)?;
                    hits.push((button, Hit::QuickSettings));
                    let gx = button.left + 6.0;
                    // Wi-Fi: a dot and two arcs (dim when offline).
                    let online = status.online.unwrap_or(true);
                    brush.SetColor(&rgba(255, 255, 255, if online { 0.95 } else { 0.4 }));
                    let (wx, wy) = (gx + 9.0, h / 2.0 + 5.0);
                    rt.FillEllipse(&D2D1_ELLIPSE { point: pt(wx, wy), radiusX: 1.7, radiusY: 1.7 }, &brush);
                    arc(rt, &brush, wx, wy, 6.0, -0.125, 0.125, 1.7);
                    arc(rt, &brush, wx, wy, 10.5, -0.125, 0.125, 1.7);
                    // Volume: a speaker, waves for the level, a cross when muted.
                    let (vx, vy) = (gx + 25.0, h / 2.0);
                    brush.SetColor(&rgba(255, 255, 255, 0.95));
                    rt.FillRectangle(&rect(vx, vy - 2.5, vx + 3.5, vy + 2.5), &brush);
                    for i in 0..5 {
                        let f = i as f32;
                        rt.DrawLine(pt(vx + 3.5 + f, vy - 2.5 - f), pt(vx + 3.5 + f, vy + 2.5 + f), &brush, 1.2, None);
                    }
                    match status.volume {
                        Some((_, true)) => {
                            rt.DrawLine(pt(vx + 11.0, vy - 3.0), pt(vx + 17.0, vy + 3.0), &brush, 1.6, None);
                            rt.DrawLine(pt(vx + 17.0, vy - 3.0), pt(vx + 11.0, vy + 3.0), &brush, 1.6, None);
                        }
                        Some((level, false)) => {
                            if level > 0 {
                                arc(rt, &brush, vx + 8.0, vy, 4.5, 0.15, 0.35, 1.5);
                            }
                            if level > 50 {
                                arc(rt, &brush, vx + 8.0, vy, 8.0, 0.16, 0.34, 1.5);
                            }
                        }
                        None => {}
                    }
                    let mut right_edge = button.left - 4.0;
                    if let Some(pct) = status.battery {
                        let area = rect(gx + 46.0, 0.0, gx + 46.0 + 62.0, h);
                        let bx = area.left + 4.0;
                        let by = h / 2.0 - 5.5;
                        brush.SetColor(&rgba(255, 255, 255, 0.9));
                        rt.DrawRoundedRectangle(&rounded(rect(bx, by, bx + 20.0, by + 11.0), 2.5), &brush, 1.4, None);
                        rt.FillRectangle(&rect(bx + 20.8, by + 3.5, bx + 22.6, by + 7.5), &brush);
                        let fill = 16.0 * (pct as f32 / 100.0);
                        brush.SetColor(&if status.charging { rgba(139, 224, 164, 1.0) } else { rgba(255, 255, 255, 0.95) });
                        rt.FillRectangle(&rect(bx + 2.0, by + 2.0, bx + 2.0 + fill, by + 9.0), &brush);
                        brush.SetColor(&rgba(255, 255, 255, 1.0));
                        text(rt, &format!("{pct}%"), &gfx.text_center, rect(bx + 24.0, 0.0, area.right, h), &brush);
                        if status.restart_needed {
                            // Amber dot on the battery's corner: updates are waiting for a restart.
                            brush.SetColor(&rgba(255, 184, 77, 1.0));
                            rt.FillEllipse(&D2D1_ELLIPSE { point: pt(bx + 22.0, by - 1.0), radiusX: 3.5, radiusY: 3.5 }, &brush);
                        }
                    }

                    let peek = rect(right_edge - 34.0, (h - 34.0) / 2.0, right_edge, (h + 34.0) / 2.0);
                    self.slot_bg(rt, &brush, peek, Hit::Peek, if peeking { 0.22 } else { 0.08 })?;
                    brush.SetColor(&rgba(255, 255, 255, 0.95));
                    let (cx, cy) = (peek.left + 17.0, peek.top + 17.0);
                    rt.DrawLine(pt(cx - 5.0, cy + 2.5), pt(cx, cy - 2.5), &brush, 1.8, None);
                    rt.DrawLine(pt(cx, cy - 2.5), pt(cx + 5.0, cy + 2.5), &brush, 1.8, None);
                    hits.push((peek, Hit::Peek));

                    // The real taskbar, for when it is needed: a little screen with a bar.
                    let classic = rect(peek.left - 4.0 - 34.0, peek.top, peek.left - 4.0, peek.bottom);
                    self.slot_bg(rt, &brush, classic, Hit::Classic, 0.08)?;
                    brush.SetColor(&rgba(255, 255, 255, 0.9));
                    let (cx, cy) = (classic.left + 17.0, classic.top + 17.0);
                    rt.DrawRoundedRectangle(&rounded(rect(cx - 8.0, cy - 6.5, cx + 8.0, cy + 6.5), 2.0), &brush, 1.4, None);
                    rt.FillRectangle(&rect(cx - 8.0, cy + 3.0, cx + 8.0, cy + 6.5), &brush);
                    hits.push((classic, Hit::Classic));
                }
            }

            self.pods[i].hits = hits;
            rt.EndDraw(None, None)
        }
    }

    unsafe fn slot_bg(
        &self,
        rt: &ID2D1HwndRenderTarget,
        brush: &ID2D1SolidColorBrush,
        r: D2D_RECT_F,
        hit: Hit,
        base: f32,
    ) -> Result<()> {
        let mut alpha = if self.hover == Some(hit) { base + 0.14 * self.hover_t } else { base };
        if self.pressed == Some(hit) {
            alpha += 0.10;
        }
        if alpha > 0.0 {
            unsafe {
                brush.SetColor(&rgba(255, 255, 255, alpha));
                rt.FillRoundedRectangle(&rounded(r, 8.0), brush);
            }
        }
        Ok(())
    }

    fn bitmap_for(&mut self, rt: &ID2D1HwndRenderTarget, gfx: &mut Gfx, group: &AppGroup) -> Option<ID2D1Bitmap> {
        if let Some(b) = self.bitmaps.get(&group.exe) {
            return Some(b.clone());
        }
        let px = (ICON * self.dpi as f32 / 96.0).round() as i32;
        let wic = gfx.icon(&group.exe, Some(group.windows[0]), px)?;
        let bmp = unsafe { rt.CreateBitmapFromWicBitmap(&wic, None).ok()? };
        self.bitmaps.insert(group.exe.clone(), bmp.clone());
        Some(bmp)
    }

    pub fn forget_bitmaps_except(&mut self, keep: &[String]) {
        self.bitmaps.retain(|k, _| keep.contains(k));
    }
}

fn make_pod_window(class: windows::core::PCWSTR, hinst: HINSTANCE) -> Result<HWND> {
    unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class,
            w!("Homebase Dock"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )?;
        // Glass: blurred acrylic behind a fully transparent client area, with a
        // very light tint, and rounded corners. (Windows' own backdrop only shows
        // on the active window, and the dock never takes focus.)
        let dark: u32 = 1;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as _, 4);
        crate::glass::apply_blur(hwnd);
        let _ = DwmExtendFrameIntoClientArea(
            hwnd,
            &MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 },
        );
        Ok(hwnd)
    }
}

fn make_target(gfx: &Gfx, hwnd: HWND, dpi: u32) -> Result<ID2D1HwndRenderTarget> {
    let (w, h) = client_px(hwnd);
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: dpi as f32,
        dpiY: dpi as f32,
        ..Default::default()
    };
    let hprops = D2D1_HWND_RENDER_TARGET_PROPERTIES {
        hwnd,
        pixelSize: D2D_SIZE_U { width: w, height: h },
        presentOptions: D2D1_PRESENT_OPTIONS_NONE,
    };
    unsafe { gfx.d2d.CreateHwndRenderTarget(&props, &hprops) }
}

fn client_px(hwnd: HWND) -> (u32, u32) {
    let mut r = RECT::default();
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut r);
    }
    ((r.right - r.left).max(1) as u32, (r.bottom - r.top).max(1) as u32)
}

/// Part of a circle, drawn as short lines. Angles in turns: 0 = up, clockwise.
unsafe fn arc(rt: &ID2D1HwndRenderTarget, brush: &ID2D1SolidColorBrush, cx: f32, cy: f32, r: f32, a0: f32, a1: f32, width: f32) {
    let steps = 12;
    let at = |t: f32| {
        let a = (t - 0.25) * std::f32::consts::TAU;
        pt(cx + r * a.cos(), cy + r * a.sin())
    };
    for i in 0..steps {
        let t0 = a0 + (a1 - a0) * i as f32 / steps as f32;
        let t1 = a0 + (a1 - a0) * (i + 1) as f32 / steps as f32;
        unsafe { rt.DrawLine(at(t0), at(t1), brush, width, None) };
    }
}

fn rect(l: f32, t: f32, r: f32, b: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: l, top: t, right: r, bottom: b }
}
fn rounded(r: D2D_RECT_F, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius }
}
fn pt(x: f32, y: f32) -> D2D_POINT_2F {
    D2D_POINT_2F { x, y }
}
unsafe fn text(
    rt: &ID2D1HwndRenderTarget,
    s: &str,
    format: &IDWriteTextFormat,
    r: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
) {
    let wide: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        rt.DrawText(&wide, format, &r, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
    }
}

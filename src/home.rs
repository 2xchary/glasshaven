//! The home screen: glass cards that live on the desktop itself.
//!
//! Each card is its own small window, owned by the desktop window (Progman),
//! so it stays at desktop level: under every app, kept when you press Win+D,
//! and out of Alt+Tab. Each card gets the same blurred glass as the dock.
//!
//! Desktop icons are hidden while the cards are up (the Desktop card shows
//! them instead) and shown again on every way out, including `--restore`.

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1RenderTarget, ID2D1SolidColorBrush, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_ELLIPSE, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL;
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::Graphics::Imaging::IWICBitmap;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, FindWindowExW, FindWindowW, GetClientRect, ShowWindow, ShowWindowAsync, HMENU,
    SW_HIDE, SW_SHOWNA, SW_SHOWNOACTIVATE, WINDOW_EX_STYLE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::cards::{self, Action, CardKind, HomeData};
use crate::gfx::{rgba, Gfx};

pub struct Card {
    pub hwnd: HWND,
    pub kind: CardKind,
    pub dpi: u32,
    pub hits: Vec<(D2D_RECT_F, Action)>,
    pub fb: Feedback,
}

/// Hover and press feedback for one window: the clickable area under the
/// mouse gets a soft highlight that fades in, and darkens while pressed.
#[derive(Clone, Copy, Default)]
pub struct Feedback {
    pub rect: Option<D2D_RECT_F>,
    /// Fade-in, 0 to 1.
    pub t: f32,
    pub pressed: bool,
}

impl Feedback {
    /// The mouse moved to (x, y) in DIPs. Returns true if the highlight moved.
    pub fn track<A>(&mut self, hits: &[(D2D_RECT_F, A)], x: f32, y: f32) -> bool {
        let now = hits
            .iter()
            .rev()
            .find(|(r, _)| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom)
            .map(|(r, _)| *r);
        let same = match (now, self.rect) {
            (Some(a), Some(b)) => a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom,
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.rect = now;
            self.t = 0.0;
            self.pressed = false;
        }
        !same
    }

    pub fn leave(&mut self) -> bool {
        let had = self.rect.is_some();
        *self = Feedback::default();
        had
    }

    /// One animation frame. Returns true while still fading.
    pub fn step(&mut self) -> bool {
        if self.rect.is_some() && self.t < 1.0 {
            self.t = (self.t + 0.25).min(1.0);
            return true;
        }
        false
    }
}

pub struct Home {
    pub cards: Vec<Card>,
}

// Layout, in DIPs.
const MARGIN: f32 = 28.0;
const GAP: f32 = 16.0;

/// Where each card sits on a 4-column, 3-row grid: (column, row, column span, row span).
fn slot(kind: CardKind) -> (u32, u32, u32, u32) {
    match kind {
        CardKind::Calendar => (0, 0, 1, 2),
        CardKind::Desktop => (1, 0, 2, 1),
        CardKind::Clock => (3, 0, 1, 1),
        CardKind::Today => (1, 1, 1, 1),
        CardKind::Habits => (2, 1, 1, 1),
        CardKind::System => (3, 1, 1, 1),
        CardKind::Games => (0, 2, 2, 1),
        CardKind::NowPlaying => (2, 2, 1, 1),
        CardKind::GitHub => (3, 2, 1, 1),
    }
}

impl Home {
    pub fn build(hinst: HINSTANCE, class: PCWSTR) -> Home {
        let mut home = Home { cards: Vec::new() };
        let Some(desktop) = desktop_window() else { return home };
        let (mon, work, dpi) = primary_work_area();
        let s = dpi as f32 / 96.0;
        let w = (work.right - work.left) as f32 / s;
        // Stop above the floating dock, measured from the screen's bottom edge:
        // right after the dock starts, Windows may not have shrunk the work area yet.
        let bottom = mon.bottom - (crate::dock::FLOAT_H * s).round() as i32;
        let h = (bottom - work.top) as f32 / s;
        let col_w = (w - 2.0 * MARGIN - 3.0 * GAP) / 4.0;
        let row_h = (h - MARGIN - GAP - 2.0 * GAP) / 3.0; // ends one GAP above the dock

        for kind in CardKind::ALL {
            let (c, r, cs, rs) = slot(kind);
            let x = MARGIN + c as f32 * (col_w + GAP);
            let y = MARGIN + r as f32 * (row_h + GAP);
            let cw = cs as f32 * col_w + (cs - 1) as f32 * GAP;
            let ch = rs as f32 * row_h + (rs - 1) as f32 * GAP;
            let px = |v: f32| (v * s).round() as i32;
            let ex = if kind.takes_keyboard() { WS_EX_TOOLWINDOW } else { WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE };
            match create_card_window(hinst, class, desktop, ex, work.left + px(x), work.top + px(y), px(cw), px(ch)) {
                Ok(hwnd) => home.cards.push(Card { hwnd, kind, dpi, hits: Vec::new(), fb: Feedback::default() }),
                Err(e) => eprintln!("could not create the {kind:?} card: {e}"),
            }
        }
        // New windows start on top: send the cards under any apps already open.
        for c in &home.cards {
            use windows::Win32::UI::WindowsAndMessaging as wm;
            unsafe {
                let _ = wm::SetWindowPos(c.hwnd, wm::HWND_BOTTOM, 0, 0, 0, 0, wm::SWP_NOMOVE | wm::SWP_NOSIZE | wm::SWP_NOACTIVATE);
            }
        }
        set_desktop_icons(false);
        home
    }

    pub fn destroy(&mut self) {
        for c in self.cards.drain(..) {
            unsafe {
                let _ = DestroyWindow(c.hwnd);
            }
        }
        set_desktop_icons(true);
    }

    pub fn index(&self, hwnd: HWND) -> Option<usize> {
        self.cards.iter().position(|c| c.hwnd == hwnd)
    }

    pub fn card_of(&self, kind: CardKind) -> Option<&Card> {
        self.cards.iter().find(|c| c.kind == kind)
    }

    pub fn hide_all(&self) {
        for c in &self.cards {
            unsafe {
                let _ = ShowWindow(c.hwnd, SW_HIDE);
            }
        }
    }

    pub fn show_all(&self) {
        for c in &self.cards {
            unsafe {
                let _ = ShowWindow(c.hwnd, SW_SHOWNOACTIVATE);
            }
        }
    }
}

pub fn create_card_window(
    hinst: HINSTANCE,
    class: PCWSTR,
    owner: HWND,
    ex: WINDOW_EX_STYLE,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> Result<HWND> {
    unsafe {
        let hwnd = CreateWindowExW(ex, class, w!("Homebase Card"), WS_POPUP, x, y, w, h, owner, HMENU::default(), hinst, None)?;
        let dark: u32 = 1;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as _, 4);
        // The same glass as the dock: light blur, then a violet wash painted in paint_with.
        crate::glass::apply_blur(hwnd);
        let _ = DwmExtendFrameIntoClientArea(
            hwnd,
            &MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 },
        );
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        Ok(hwnd)
    }
}

fn primary_work_area() -> (RECT, RECT, u32) {
    unsafe {
        let mon = MonitorFromPoint(Default::default(), MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (mi.rcMonitor, mi.rcWork, dx)
    }
}

/// The desktop window that owns the cards (Progman on this PC).
pub fn desktop_window() -> Option<HWND> {
    unsafe { FindWindowW(w!("Progman"), PCWSTR::null()).ok().filter(|h| !h.0.is_null()) }
}

/// The list of desktop icons (a list view inside the desktop window). On some
/// setups it lives in a WorkerW window instead of Progman, so both are checked.
fn desktop_icons() -> Option<HWND> {
    unsafe {
        let find_in = |parent: HWND| -> Option<HWND> {
            let view = FindWindowExW(parent, HWND::default(), w!("SHELLDLL_DefView"), PCWSTR::null()).ok()?;
            if view.0.is_null() {
                return None;
            }
            FindWindowExW(view, HWND::default(), w!("SysListView32"), PCWSTR::null()).ok().filter(|h| !h.0.is_null())
        };
        if let Some(p) = desktop_window() {
            if let Some(list) = find_in(p) {
                return Some(list);
            }
        }
        let mut after = HWND::default();
        while let Ok(worker) = FindWindowExW(HWND::default(), after, w!("WorkerW"), PCWSTR::null()) {
            if worker.0.is_null() {
                break;
            }
            if let Some(list) = find_in(worker) {
                return Some(list);
            }
            after = worker;
        }
        None
    }
}

/// Hides or shows desktop icons. Only for this session: nothing is saved, so a
/// restart of Explorer or of the PC always brings them back.
pub fn set_desktop_icons(visible: bool) {
    if let Some(list) = desktop_icons() {
        unsafe {
            let _ = ShowWindowAsync(list, if visible { SW_SHOWNA } else { SW_HIDE });
        }
    }
}

/// Draws one card. The drawing surface is made for this paint and thrown away
/// after, so idle cards hold no pixel buffers in memory (Windows keeps the
/// finished picture on screen by itself).
pub fn paint_card(card: &mut Card, gfx: &mut Gfx, data: &mut HomeData) {
    let kind = card.kind;
    card.hits = paint_with(card.hwnd, card.dpi, gfx, card.fb, |p, size| cards::draw(kind, p, size, data));
}

/// Paints any glass window with a Painter and returns its click areas.
pub fn paint_with(
    hwnd: windows::Win32::Foundation::HWND,
    dpi: u32,
    gfx: &mut Gfx,
    fb: Feedback,
    draw: impl FnOnce(&mut Painter, (f32, f32)),
) -> Vec<(D2D_RECT_F, Action)> {
    struct C {
        hwnd: windows::Win32::Foundation::HWND,
        dpi: u32,
    }
    let card = C { hwnd, dpi };
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(card.hwnd, &mut r);
    }
    let (wpx, hpx) = ((r.right - r.left).max(1) as u32, (r.bottom - r.top).max(1) as u32);
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: card.dpi as f32,
        dpiY: card.dpi as f32,
        ..Default::default()
    };
    let hprops = D2D1_HWND_RENDER_TARGET_PROPERTIES {
        hwnd: card.hwnd,
        pixelSize: D2D_SIZE_U { width: wpx, height: hpx },
        presentOptions: D2D1_PRESENT_OPTIONS_NONE,
    };
    // Reuse the window's render target while it is animating (making one per
    // frame was the lag); prune_targets() lets go of idle ones.
    let key = card.hwnd.0 as isize;
    let now = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
    let cached = TARGETS.with(|t| t.borrow_mut().remove(&key));
    let hwnd_rt = match cached {
        Some((rt, size, _)) if size == (wpx, hpx) => rt,
        Some((rt, _, _)) if unsafe { rt.Resize(&D2D_SIZE_U { width: wpx, height: hpx }) }.is_ok() => rt,
        _ => {
            let Ok(rt) = (unsafe { gfx.d2d.CreateHwndRenderTarget(&props, &hprops) }) else { return Vec::new() };
            rt
        }
    };
    let rt: &ID2D1RenderTarget = &hwnd_rt;
    let Ok(brush) = (unsafe { rt.CreateSolidColorBrush(&rgba(255, 255, 255, 1.0), None) }) else { return Vec::new() };
    let s = card.dpi as f32 / 96.0;
    let size = (wpx as f32 / s, hpx as f32 / s);
    unsafe {
        rt.BeginDraw();
        rt.Clear(Some(&rgba(0, 0, 0, 0.0)));
    }
    let mut p = Painter { rt, gfx, brush, hits: Vec::new(), scale: s, fb };
    // The dock's look: a thin violet wash over the blur and a faint white edge.
    p.fill(rect(0.0, 0.0, size.0, size.1), 8.0, crate::glass::wash());
    p.outline(rect(0.5, 0.5, size.0 - 1.0, size.1 - 1.0), 8.0, rgba(255, 255, 255, 0.16), 1.0);
    draw(&mut p, size);
    let hits = std::mem::take(&mut p.hits);
    let ok = unsafe { rt.EndDraw(None, None) }.is_ok();
    if ok {
        TARGETS.with(|t| t.borrow_mut().insert(key, (hwnd_rt, (wpx, hpx), now)));
    }
    hits
}

thread_local! {
    /// Render targets of windows painted lately: (target, pixel size, last used).
    static TARGETS: std::cell::RefCell<std::collections::HashMap<isize, (windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget, (u32, u32), u64)>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Frees render targets not used for a couple of seconds (and those of closed
/// windows), so idle windows hold no pixel buffers.
pub fn prune_targets() {
    let now = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
    TARGETS.with(|t| {
        t.borrow_mut().retain(|&h, (_, _, used)| {
            now.saturating_sub(*used) < 2500
                && unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(HWND(h as _)) }.as_bool()
        })
    });
}

/// Everything goes before COM shuts down.
pub fn release_targets() {
    TARGETS.with(|t| t.borrow_mut().clear());
}

/// Draws with a Painter on a render target the caller made (no glass wash).
/// Used by windows that are not rectangles, like the round Ctrl+Tab wheel.
pub fn paint_on(rt: &ID2D1RenderTarget, dpi: u32, gfx: &mut Gfx, draw: impl FnOnce(&mut Painter)) {
    let Ok(brush) = (unsafe { rt.CreateSolidColorBrush(&rgba(255, 255, 255, 1.0), None) }) else { return };
    let mut p = Painter { rt, gfx, brush, hits: Vec::new(), scale: dpi as f32 / 96.0, fb: Feedback::default() };
    draw(&mut p);
}

/// Little equalizer bars that dance while music plays (`x, y` = bottom left).
pub fn eq_bars(p: &mut Painter, x: f32, y: f32, h: f32, c: D2D1_COLOR_F) {
    let t = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } as f32 / 1000.0;
    for (i, (speed, phase)) in [(7.1f32, 0.0f32), (5.3, 1.7), (8.7, 0.6), (6.2, 2.4)].iter().enumerate() {
        let k = 0.3 + 0.7 * ((t * speed + phase).sin() * 0.5 + 0.5);
        let bh = (h * k).max(2.0);
        p.fill(rect(x + i as f32 * 5.0, y - bh, 3.0, bh), 1.2, c);
    }
}

pub fn hit_test(card: &Card, x_px: i32, y_px: i32) -> Option<Action> {
    let s = card.dpi as f32 / 96.0;
    let (x, y) = (x_px as f32 / s, y_px as f32 / s);
    card.hits
        .iter()
        .rev()
        .find(|(r, _)| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom)
        .map(|(_, a)| a.clone())
}

/// Small drawing helper used by every card. All sizes are in DIPs.
pub struct Painter<'a> {
    rt: &'a ID2D1RenderTarget,
    pub gfx: &'a mut Gfx,
    brush: ID2D1SolidColorBrush,
    pub hits: Vec<(D2D_RECT_F, Action)>,
    scale: f32,
    fb: Feedback,
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}

impl Painter<'_> {
    fn color(&self, c: D2D1_COLOR_F) {
        unsafe { self.brush.SetColor(&c) }
    }

    /// One line of text, cut with "…" if it is too long. align: -1 left, 0 center, 1 right.
    pub fn text(&mut self, s: &str, r: D2D_RECT_F, size: f32, weight: i32, align: i32, c: D2D1_COLOR_F) {
        let Some(f) = self.gfx.format(size, weight, align) else { return };
        let wide: Vec<u16> = s.encode_utf16().collect();
        self.color(c);
        unsafe {
            self.rt.DrawText(&wide, &f, &r, &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
        }
    }

    pub fn fill(&self, r: D2D_RECT_F, radius: f32, c: D2D1_COLOR_F) {
        self.color(c);
        unsafe {
            if radius > 0.0 {
                self.rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius }, &self.brush);
            } else {
                self.rt.FillRectangle(&r, &self.brush);
            }
        }
    }

    pub fn outline(&self, r: D2D_RECT_F, radius: f32, c: D2D1_COLOR_F, width: f32) {
        self.color(c);
        unsafe {
            self.rt.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius },
                &self.brush,
                width,
                None,
            );
        }
    }

    pub fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, c: D2D1_COLOR_F, width: f32) {
        self.color(c);
        unsafe {
            self.rt.DrawLine(D2D_POINT_2F { x: x1, y: y1 }, D2D_POINT_2F { x: x2, y: y2 }, &self.brush, width, None);
        }
    }

    pub fn dot(&self, cx: f32, cy: f32, radius: f32, c: D2D1_COLOR_F) {
        self.color(c);
        unsafe {
            self.rt.FillEllipse(
                &D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: radius, radiusY: radius },
                &self.brush,
            );
        }
    }

    /// A ring segment, for gauges: starts at the top and runs clockwise.
    pub fn arc(&self, cx: f32, cy: f32, radius: f32, fraction: f32, c: D2D1_COLOR_F, width: f32) {
        let steps = (fraction.clamp(0.0, 1.0) * 90.0).ceil() as i32;
        for i in 0..steps {
            let a0 = -std::f32::consts::FRAC_PI_2 + (i as f32 / 90.0) * std::f32::consts::TAU;
            let a1 = -std::f32::consts::FRAC_PI_2 + (((i + 1) as f32 / 90.0).min(fraction)) * std::f32::consts::TAU;
            self.line(cx + radius * a0.cos(), cy + radius * a0.sin(), cx + radius * a1.cos(), cy + radius * a1.sin(), c, width);
        }
        if steps > 0 {
            // Round the two ends.
            let end = -std::f32::consts::FRAC_PI_2 + fraction.clamp(0.0, 1.0) * std::f32::consts::TAU;
            self.dot(cx, cy - radius, width / 2.0, c);
            self.dot(cx + radius * end.cos(), cy + radius * end.sin(), width / 2.0, c);
        }
    }

    /// An app or file icon, fetched at the exact pixel size it is drawn at.
    pub fn icon(&mut self, path: &str, r: D2D_RECT_F) -> bool {
        let px = ((r.right - r.left) * self.scale).round() as i32;
        match self.gfx.icon(path, None, px) {
            Some(bmp) => {
                self.image(&bmp, r, 1.0);
                true
            }
            None => false,
        }
    }

    pub fn image(&self, bmp: &IWICBitmap, r: D2D_RECT_F, opacity: f32) {
        unsafe {
            if let Ok(b) = self.rt.CreateBitmapFromWicBitmap(bmp, None) {
                self.rt.DrawBitmap(&b, Some(&r), opacity, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
            }
        }
    }

    pub fn hit(&mut self, r: D2D_RECT_F, action: Action) {
        if let Some(h) = self.fb.rect {
            if h.left == r.left && h.top == r.top && h.right == r.right && h.bottom == r.bottom {
                let ease = 1.0 - (1.0 - self.fb.t).powi(2);
                let a = 0.13 * ease + if self.fb.pressed { 0.09 } else { 0.0 };
                let pad = 2.0;
                let rr = D2D_RECT_F { left: r.left - pad, top: r.top - pad, right: r.right + pad, bottom: r.bottom + pad };
                self.fill(rr, 8.0, rgba(255, 255, 255, a));
            }
        }
        self.hits.push((r, action));
    }
}

impl Painter<'_> {
    /// Part of a ring, no rounded ends. Angles are in turns, 0 = top, clockwise.
    pub fn arc_span(&self, cx: f32, cy: f32, radius: f32, start: f32, end: f32, c: D2D1_COLOR_F, width: f32) {
        let steps = (((end - start).abs()) * 90.0).ceil().max(1.0) as i32;
        let at = |t: f32| {
            let a = -std::f32::consts::FRAC_PI_2 + t * std::f32::consts::TAU;
            (cx + radius * a.cos(), cy + radius * a.sin())
        };
        for i in 0..steps {
            let (x0, y0) = at(start + (end - start) * i as f32 / steps as f32);
            let (x1, y1) = at(start + (end - start) * (i + 1) as f32 / steps as f32);
            self.line(x0, y0, x1, y1, c, width);
        }
    }

    /// A filled slice of a ring (r0 inside, r1 outside). Angles are in turns,
    /// 0 = top, clockwise; the slice must be less than a whole turn.
    #[allow(clippy::too_many_arguments)]
    pub fn wedge(&self, cx: f32, cy: f32, r0: f32, r1: f32, start: f32, end: f32, c: D2D1_COLOR_F) {
        use windows::Win32::Graphics::Direct2D::Common::{D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED, D2D_SIZE_F};
        use windows::Win32::Graphics::Direct2D::{
            D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_SWEEP_DIRECTION_CLOCKWISE,
            D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
        };
        let at = |r: f32, t: f32| {
            let a = -std::f32::consts::FRAC_PI_2 + t * std::f32::consts::TAU;
            D2D_POINT_2F { x: cx + r * a.cos(), y: cy + r * a.sin() }
        };
        let size = if end - start > 0.5 { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL };
        unsafe {
            let Ok(path) = self.gfx.d2d.CreatePathGeometry() else { return };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(at(r1, start), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: at(r1, end),
                size: D2D_SIZE_F { width: r1, height: r1 },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: size,
            });
            sink.AddLine(at(r0, end));
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: at(r0, start),
                size: D2D_SIZE_F { width: r0, height: r0 },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                arcSize: size,
            });
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            if sink.Close().is_err() {
                return;
            }
            self.color(c);
            self.rt.FillGeometry(&path, &self.brush, None);
        }
    }

    /// Device pixels per DIP on this card's monitor (2.0 at 200% scaling).
    pub fn dpi_scale(&self) -> f32 {
        self.scale
    }
}

/// Album art and music player drawing.
impl Painter<'_> {
    /// A picture filling a rounded rectangle, cropped (not squashed) to fit.
    pub fn image_cover(&self, bmp: &IWICBitmap, r: D2D_RECT_F, radius: f32, opacity: f32) {
        use windows::Foundation::Numerics::Matrix3x2;
        use windows::Win32::Graphics::Direct2D::{D2D1_BITMAP_BRUSH_PROPERTIES, D2D1_BRUSH_PROPERTIES, D2D1_EXTEND_MODE_CLAMP};
        unsafe {
            let Ok(b) = self.rt.CreateBitmapFromWicBitmap(bmp, None) else { return };
            let size = b.GetSize();
            if size.width <= 0.0 || size.height <= 0.0 {
                return;
            }
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let k = (w / size.width).max(h / size.height);
            let props = D2D1_BITMAP_BRUSH_PROPERTIES {
                extendModeX: D2D1_EXTEND_MODE_CLAMP,
                extendModeY: D2D1_EXTEND_MODE_CLAMP,
                interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
            };
            let place = D2D1_BRUSH_PROPERTIES {
                opacity,
                transform: Matrix3x2 {
                    M11: k,
                    M12: 0.0,
                    M21: 0.0,
                    M22: k,
                    M31: r.left + (w - size.width * k) / 2.0,
                    M32: r.top + (h - size.height * k) / 2.0,
                },
            };
            let Ok(brush) = self.rt.CreateBitmapBrush(&b, Some(&props), Some(&place)) else { return };
            self.rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius }, &brush);
        }
    }

    /// A rounded rectangle shaded from one color (top left) to another (bottom right).
    pub fn gradient(&self, r: D2D_RECT_F, radius: f32, from: D2D1_COLOR_F, to: D2D1_COLOR_F) {
        use windows::Win32::Graphics::Direct2D::{
            D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
        };
        unsafe {
            use windows::Win32::Graphics::Direct2D::Common::D2D1_GRADIENT_STOP;
        let stops = [D2D1_GRADIENT_STOP { position: 0.0, color: from }, D2D1_GRADIENT_STOP { position: 1.0, color: to }];
            let Ok(coll) = self.rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else { return };
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: D2D_POINT_2F { x: r.left, y: r.top },
                endPoint: D2D_POINT_2F { x: r.right, y: r.bottom },
            };
            let Ok(brush) = self.rt.CreateLinearGradientBrush(&props, None, &coll) else { return };
            self.rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius }, &brush);
        }
    }

    /// A filled shape through the given points (play triangles and such).
    pub fn polygon(&self, pts: &[(f32, f32)], c: D2D1_COLOR_F) {
        use windows::Win32::Graphics::Direct2D::Common::{D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED};
        let Some(&(x0, y0)) = pts.first() else { return };
        unsafe {
            let Ok(path) = self.gfx.d2d.CreatePathGeometry() else { return };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(D2D_POINT_2F { x: x0, y: y0 }, D2D1_FIGURE_BEGIN_FILLED);
            for &(x, y) in &pts[1..] {
                sink.AddLine(D2D_POINT_2F { x, y });
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            if sink.Close().is_err() {
                return;
            }
            self.color(c);
            self.rt.FillGeometry(&path, &self.brush, None);
        }
    }
}

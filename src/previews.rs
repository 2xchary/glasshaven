//! Window previews: resting the mouse on a dock app shows a glass strip above
//! it with a live picture of each of its windows. Click a
//! picture to bring that window up, or its × to close it.

use windows::core::{Result, PCWSTR};
use windows::Win32::Foundation::{BOOL, HINSTANCE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Dwm::{
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::UI::WindowsAndMessaging::{
    IsIconic, IsWindowVisible, PostMessageW, SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SW_HIDE, WM_CLOSE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

use crate::apps::{self, AppGroup};
use crate::gfx::{rgba, Gfx};
use crate::home::{self, rect};

// Sizes in DIPs.
const PAD: f32 = 8.0;
const GAP: f32 = 6.0;
const CARD_W: f32 = 228.0;
const MIN_CARD_W: f32 = 132.0;
const TITLE_H: f32 = 28.0;
/// Picture area height as a share of the card's width (about 16:10).
const PIC_RATIO: f32 = 0.6;
const INSET: f32 = 6.0;
/// Space between the popup and the top of the dock.
const LIFT: f32 = 8.0;

struct Item {
    hwnd: HWND,
    title: String,
    /// DWM thumbnail handle; 0 when there is no live picture (minimized, or refused).
    thumb: isize,
    card: D2D_RECT_F,
    pic: D2D_RECT_F,
    close: D2D_RECT_F,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Spot {
    Card(usize),
    Close(usize),
}

pub struct Previews {
    pub hwnd: HWND,
    dpi: u32,
    /// The dock group being shown, as `AppGroup::key()`.
    pub key: Option<(String, isize)>,
    exe: String,
    items: Vec<Item>,
    pub hover: Option<Spot>,
    pub pressed: Option<Spot>,
}

impl Previews {
    pub fn create(hinst: HINSTANCE, class: PCWSTR) -> Result<Previews> {
        let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        // Same glass and corners as the dock pods.
        let hwnd = home::create_card_window(hinst, class, HWND::default(), ex, 0, 0, 1, 1)?;
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        Ok(Previews { hwnd, dpi: 96, key: None, exe: String::new(), items: Vec::new(), hover: None, pressed: None })
    }

    pub fn is_shown(&self) -> bool {
        self.key.is_some()
    }

    /// The windows currently shown, in order.
    pub fn windows(&self) -> Vec<HWND> {
        self.items.iter().map(|i| i.hwnd).collect()
    }

    /// Shows the previews of `group`, above `slot` (the icon's place on screen, in
    /// pixels), kept inside `mon`.
    pub fn show(&mut self, group: &AppGroup, slot: RECT, mon: RECT, dpi: u32) {
        self.drop_thumbs();
        self.dpi = dpi;
        self.key = Some(group.key());
        self.exe = group.exe.clone();
        self.hover = None;
        self.pressed = None;

        let s = dpi as f32 / 96.0;
        let n = group.windows.len().max(1) as f32;
        // Shrink the cards if a row of them would not fit on the screen.
        let room = (mon.right - mon.left) as f32 / s - 32.0;
        let card_w = ((room - 2.0 * PAD - (n - 1.0) * GAP) / n).clamp(MIN_CARD_W, CARD_W);
        let pic_h = (card_w - 2.0 * INSET) * PIC_RATIO;
        let card_h = TITLE_H + pic_h + INSET;
        let w = 2.0 * PAD + n * card_w + (n - 1.0) * GAP;
        let h = 2.0 * PAD + card_h;

        self.items = group
            .windows
            .iter()
            .enumerate()
            .map(|(i, &hwnd)| {
                let x = PAD + i as f32 * (card_w + GAP);
                let card = rect(x, PAD, card_w, card_h);
                let pic = rect(x + INSET, PAD + TITLE_H, card_w - 2.0 * INSET, pic_h);
                let close = rect(x + card_w - 4.0 - 22.0, PAD + 3.0, 22.0, 22.0);
                Item { hwnd, title: apps::title_of(hwnd), thumb: 0, card, pic, close }
            })
            .collect();

        let px = |v: f32| (v * s).round() as i32;
        let (wpx, hpx) = (px(w), px(h));
        let cx = (slot.left + slot.right) / 2;
        let margin = px(8.0);
        let x = (cx - wpx / 2).clamp(mon.left + margin, (mon.right - margin - wpx).max(mon.left + margin));
        let y = slot.top - px(LIFT + 5.0) - hpx; // 5: the slot sits that far inside its pod
        unsafe {
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, x, y, wpx, hpx, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        self.make_thumbs();
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    pub fn hide(&mut self) {
        if self.key.is_none() {
            return;
        }
        self.drop_thumbs();
        self.items.clear();
        self.key = None;
        self.hover = None;
        self.pressed = None;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn make_thumbs(&mut self) {
        let s = self.dpi as f32 / 96.0;
        for item in &mut self.items {
            unsafe {
                // A minimized window has no picture: its icon is drawn instead.
                if IsIconic(item.hwnd).as_bool() || !IsWindowVisible(item.hwnd).as_bool() {
                    continue;
                }
                let Ok(t) = DwmRegisterThumbnail(self.hwnd, item.hwnd) else { continue };
                let Ok(src) = DwmQueryThumbnailSourceSize(t) else {
                    let _ = DwmUnregisterThumbnail(t);
                    continue;
                };
                let (bw, bh) = ((item.pic.right - item.pic.left) * s, (item.pic.bottom - item.pic.top) * s);
                let (sw, sh) = (src.cx.max(1) as f32, src.cy.max(1) as f32);
                let k = (bw / sw).min(bh / sh);
                let (tw, th) = (sw * k, sh * k);
                let left = item.pic.left * s + (bw - tw) / 2.0;
                let top = item.pic.top * s + (bh - th) / 2.0;
                let props = DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
                    rcDestination: RECT {
                        left: left.round() as i32,
                        top: top.round() as i32,
                        right: (left + tw).round() as i32,
                        bottom: (top + th).round() as i32,
                    },
                    opacity: 255,
                    fVisible: BOOL(1),
                    fSourceClientAreaOnly: BOOL(0),
                    ..Default::default()
                };
                let _ = DwmUpdateThumbnailProperties(t, &props);
                item.thumb = t;
            }
        }
    }

    fn drop_thumbs(&mut self) {
        for item in &mut self.items {
            if item.thumb != 0 {
                unsafe {
                    let _ = DwmUnregisterThumbnail(item.thumb);
                }
                item.thumb = 0;
            }
        }
    }

    pub fn hit_test(&self, x_px: i32, y_px: i32) -> Option<Spot> {
        let s = self.dpi as f32 / 96.0;
        let (x, y) = (x_px as f32 / s, y_px as f32 / s);
        let inside = |r: &D2D_RECT_F| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom;
        self.items.iter().enumerate().find_map(|(i, it)| {
            if inside(&it.close) {
                Some(Spot::Close(i))
            } else if inside(&it.card) {
                Some(Spot::Card(i))
            } else {
                None
            }
        })
    }

    /// A click let go on `spot`: bring that window up, or close it.
    /// Returns true if the popup should go away.
    pub fn activate(&mut self, spot: Spot) -> bool {
        match spot {
            Spot::Card(i) => {
                if let Some(it) = self.items.get(i) {
                    apps::focus(it.hwnd);
                }
                true
            }
            Spot::Close(i) => {
                if let Some(it) = self.items.get(i) {
                    unsafe {
                        let _ = PostMessageW(it.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                }
                false // the app list refresh drops it (or hides us if it was the last)
            }
        }
    }

    pub fn paint(&mut self, gfx: &mut Gfx) {
        let (hover, pressed) = (self.hover, self.pressed);
        let items = &self.items;
        let exe = self.exe.clone();
        home::paint_with(self.hwnd, self.dpi, gfx, home::Feedback::default(), |p, _| {
            for (i, it) in items.iter().enumerate() {
                let on_card = matches!(hover, Some(Spot::Card(j)) | Some(Spot::Close(j)) if j == i);
                let down = pressed == Some(Spot::Card(i));
                let bg = if down { 0.22 } else if on_card { 0.14 } else { 0.05 };
                p.fill(it.card, 8.0, rgba(255, 255, 255, bg));

                // Title row: the app's icon and the window's title.
                let icon = rect(it.card.left + 8.0, it.card.top + 6.0, 16.0, 16.0);
                p.icon(&exe, icon);
                let title_r = D2D_RECT_F {
                    left: icon.right + 7.0,
                    top: it.card.top,
                    right: it.close.left - 4.0,
                    bottom: it.card.top + TITLE_H,
                };
                p.text(&it.title, title_r, 12.0, 500, -1, rgba(255, 255, 255, 0.95));

                // Close button: only while the mouse is on this card, like Windows.
                if on_card {
                    let c = it.close;
                    match (hover, pressed) {
                        (_, Some(Spot::Close(j))) if j == i => p.fill(c, 5.0, rgba(232, 72, 85, 1.0)),
                        (Some(Spot::Close(j)), _) if j == i => p.fill(c, 5.0, rgba(232, 72, 85, 0.85)),
                        _ => {}
                    }
                    let (cx, cy) = ((c.left + c.right) / 2.0, (c.top + c.bottom) / 2.0);
                    let col = rgba(255, 255, 255, 0.95);
                    p.line(cx - 4.0, cy - 4.0, cx + 4.0, cy + 4.0, col, 1.4);
                    p.line(cx + 4.0, cy - 4.0, cx - 4.0, cy + 4.0, col, 1.4);
                }

                // The picture area. The live picture (a DWM thumbnail) is drawn on
                // top by Windows; without one, show the app's icon.
                if it.thumb == 0 {
                    p.fill(it.pic, 6.0, rgba(255, 255, 255, 0.06));
                    let big = 40.0;
                    let r = rect(
                        (it.pic.left + it.pic.right - big) / 2.0,
                        (it.pic.top + it.pic.bottom - big) / 2.0 - 6.0,
                        big,
                        big,
                    );
                    p.icon(&exe, r);
                    let note = if unsafe { IsIconic(it.hwnd) }.as_bool() { "Minimized" } else { "" };
                    p.text(note, rect(it.pic.left, r.bottom + 4.0, it.pic.right - it.pic.left, 18.0), 11.0, 400, 0, rgba(255, 255, 255, 0.7));
                }
            }
        });
    }
}

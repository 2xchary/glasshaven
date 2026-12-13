//! The dynamic island: a glass pill in the dock row, just left of the clock,
//! in the dock's style (top centre instead while the old taskbar is up).
//! It only shows while an app covers the home screen (the cards already show
//! everything on the desktop), and for a few seconds when there is news.
//! Resting the mouse on it opens it into a sheet: music, volume, the PC's
//! levels and what Claude is doing.

use windows::core::{Result, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, SetWindowRgn};
use windows::Win32::UI::WindowsAndMessaging::{
    SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

use crate::cards::{white, Action};
use crate::claude_status::Claude;
use crate::gfx::{rgba, Gfx};
use crate::home::{self, rect, Feedback, Painter};
use crate::media::NowPlaying;
use crate::sysmon::SysStats;

// Sizes in DIPs.
const PILL: (f32, f32) = (190.0, 36.0);
pub const ALERT: (f32, f32) = (340.0, 36.0);
const SHEET: (f32, f32) = (360.0, 252.0);
/// How far the volume bar's target reaches past each end of the bar.
const VOLUME_INSET: f32 = 6.0;
const TOP: f32 = 8.0;
/// Space between the island and the clock pod.
pub const GAP: f32 = 12.0;

/// Everything the island shows, gathered by the app before each paint.
pub struct View<'a> {
    pub time: &'a str,
    pub media: Option<&'a NowPlaying>,
    pub volume: Option<(u8, bool)>,
    pub sys: SysStats,
    pub battery: Option<(u8, bool)>,
    pub claude: &'a Claude,
    /// What the hidden cards would show: weather, to-dos, water, habits.
    pub cards: CardsGlance,
}

#[derive(Default)]
pub struct CardsGlance {
    /// e.g. "38° Clear".
    pub weather: Option<String>,
    pub tasks_open: usize,
    pub water: (u32, u32),
    pub habits: (usize, usize),
}

impl CardsGlance {
    fn line(&self) -> String {
        let mut parts = Vec::new();
        if let Some(w) = &self.weather {
            parts.push(w.clone());
        }
        parts.push(match self.tasks_open {
            0 => "No to-dos".to_string(),
            1 => "1 to-do".to_string(),
            n => format!("{n} to-dos"),
        });
        parts.join("  ·  ")
    }
}

pub struct Island {
    pub hwnd: HWND,
    dpi: u32,
    work: RECT,
    hits: Vec<(D2D_RECT_F, Action)>,
    pub fb: Feedback,
    /// An app covers the home screen.
    pub covered: bool,
    /// The mouse is on it (it opens into the sheet).
    pub open: bool,
    /// 0 = pill, 1 = sheet; moves toward `open` a step per frame.
    t: f32,
    /// A short message and when it goes away (GetTickCount64).
    pub alert: Option<(String, u64)>,
    shown: bool,
    size_px: (i32, i32),
    /// The dock's clock pod on the main screen, in pixels; None while the old taskbar is up.
    pub anchor: Option<RECT>,
    /// The dock stepped aside for a full-screen app: the island does too.
    pub suppressed: bool,
    /// The volume bar is held down: moving the mouse sets the volume.
    pub dragging_volume: bool,
}

impl Island {
    pub fn create(hinst: HINSTANCE, class: PCWSTR, work: RECT, dpi: u32) -> Result<Island> {
        let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        let hwnd = home::create_card_window(hinst, class, HWND::default(), ex, 0, 0, 1, 1)?;
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        // Same glass and corners as the dock pods (set up by create_card_window).
        Ok(Island {
            hwnd,
            dpi,
            work,
            hits: Vec::new(),
            fb: Feedback::default(),
            covered: false,
            open: false,
            t: 0.0,
            alert: None,
            shown: false,
            size_px: (0, 0),
            anchor: None,
            suppressed: false,
            dragging_volume: false,
        })
    }

    pub fn set_area(&mut self, work: RECT, dpi: u32) {
        self.work = work;
        self.dpi = dpi;
        self.size_px = (0, 0);
        self.place();
    }

    fn now() -> u64 {
        unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }
    }

    fn alert_text(&self) -> Option<&str> {
        self.alert.as_ref().filter(|(_, until)| Self::now() < *until).map(|(s, _)| s.as_str())
    }

    pub fn show_alert(&mut self, text: String) {
        self.alert = Some((text, Self::now() + 5000));
        self.place();
    }

    fn wanted(&self) -> bool {
        !self.suppressed && (self.covered || self.alert_text().is_some())
    }

    /// One animation frame. Returns true while still moving.
    pub fn step(&mut self) -> bool {
        let mut busy = self.fb.step();
        let goal = if self.open && self.shown { 1.0 } else { 0.0 };
        if (self.t - goal).abs() > 0.001 {
            // Straight to the new size: resizing glass every frame was laggy.
            self.t = goal;
            self.place();
            busy = true;
        }
        busy
    }

    /// Size and place the window for the current state; shows or hides it.
    pub fn place(&mut self) {
        if self.alert.is_some() && self.alert_text().is_none() {
            self.alert = None; // its 5 seconds are up
            self.size_px = (0, 0);
        }
        let want = self.wanted();
        if !want {
            if self.shown {
                self.shown = false;
                self.open = false;
                self.t = 0.0;
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
            }
            return;
        }
        let s = self.dpi as f32 / 96.0;
        let mut small = if self.alert_text().is_some() { ALERT } else { PILL };
        if let Some(a) = self.anchor {
            small.1 = (a.bottom - a.top) as f32 / s; // as tall as the dock pods
        }
        let e = ease(self.t);
        let w = small.0 + (SHEET.0 - small.0) * e;
        let h = small.1 + (SHEET.1 - small.1) * e;
        let (wpx, hpx) = ((w * s).round() as i32, (h * s).round() as i32);
        let (x, y) = match self.anchor {
            // In the dock row, left of the clock; it opens upward.
            Some(a) => (a.left - (GAP * s).round() as i32 - wpx, a.bottom - hpx),
            None => (self.work.left + (self.work.right - self.work.left - wpx) / 2, self.work.top + (TOP * s) as i32),
        };
        unsafe {
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, x, y, wpx, hpx, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            if (wpx, hpx) != self.size_px {
                // The dock pods' corner (8 DIP).
                let r = (16.0 * s) as i32;
                let rgn = CreateRoundRectRgn(0, 0, wpx + 1, hpx + 1, r, r);
                let _ = SetWindowRgn(self.hwnd, rgn, true);
                self.size_px = (wpx, hpx);
            }
        }
        self.shown = true;
    }

    /// On screen right now.
    pub fn is_shown(&self) -> bool {
        self.shown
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

    /// The volume (0-100) for the mouse at this spot on the bar. `anywhere`
    /// ignores the bar's height and clamps past its ends (while dragging).
    pub fn volume_at(&self, x_px: i32, y_px: i32, anywhere: bool) -> Option<u8> {
        let s = self.dpi as f32 / 96.0;
        let (x, y) = (x_px as f32 / s, y_px as f32 / s);
        let (r, _) = self.hits.iter().find(|(_, a)| matches!(a, Action::SetVolume(_)))?;
        if !anywhere && !(x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) {
            return None;
        }
        let f = ((x - r.left - VOLUME_INSET) / (r.right - r.left - 2.0 * VOLUME_INSET)).clamp(0.0, 1.0);
        Some((f * 100.0).round() as u8)
    }

    pub fn paint(&mut self, gfx: &mut Gfx, v: &View) {
        let t = self.t;
        let alert = self.alert_text().map(str::to_owned);
        self.hits = home::paint_with(self.hwnd, self.dpi, gfx, self.fb, |p, (w, h)| {
            if t < 0.5 {
                pill(p, w, h, v, alert.as_deref());
            } else {
                sheet(p, w, v);
            }
        });
    }
}

fn ease(t: f32) -> f32 {
    // Smooth start and stop.
    t * t * (3.0 - 2.0 * t)
}

const ORANGE: (u8, u8, u8) = (217, 119, 87); // Claude's colour
const AMBER: (u8, u8, u8) = (255, 184, 77);
const GREEN: (u8, u8, u8) = (139, 224, 164);
const BLUE: (u8, u8, u8) = (124, 196, 255);
const VIOLET: (u8, u8, u8) = (185, 164, 255);

fn col((r, g, b): (u8, u8, u8), a: f32) -> windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
    rgba(r, g, b, a)
}

/// A dot for Claude: orange while working, amber ring when it needs you.
fn claude_dot(p: &mut Painter, cx: f32, cy: f32, c: &Claude) {
    if c.needs_you > 0 {
        p.dot(cx, cy, 5.5, col(AMBER, 1.0));
        p.dot(cx, cy, 2.5, rgba(30, 22, 50, 1.0));
    } else if c.working > 0 {
        p.dot(cx, cy, 5.0, col(ORANGE, 1.0));
    } else {
        p.dot(cx, cy, 3.0, white(0.35));
    }
}

fn pill(p: &mut Painter, w: f32, h: f32, v: &View, alert: Option<&str>) {
    let cy = h / 2.0;
    if let Some(text) = alert {
        p.dot(18.0, cy, 4.0, col(AMBER, 1.0));
        p.text(text, rect(30.0, 0.0, w - 44.0, h), 12.5, 600, 0, white(1.0));
        return;
    }
    claude_dot(p, 18.0, cy, v.claude);
    // Middle: the song while music plays, otherwise the time.
    // The dock already shows the time and battery: show what it can't.
    let c = v.claude;
    let middle = match v.media {
        Some(m) if m.playing => {
            home::eq_bars(p, 30.0, cy + 6.0, 12.0, col(VIOLET, 1.0));
            p.text(&m.title, rect(54.0, 0.0, w - 66.0, h), 12.0, 600, -1, white(1.0));
            return;
        }
        _ if c.needs_you > 0 => "Claude needs you".to_string(),
        _ if c.working > 0 => format!("Claude · {} working", c.working),
        _ => v.cards.line(),
    };
    p.text(&middle, rect(30.0, 0.0, w - 42.0, h), 12.0, 600, -1, white(1.0));
}

fn sheet(p: &mut Painter, w: f32, v: &View) {
    let pad = 18.0;
    let inner = w - 2.0 * pad;

    // Top line: time, Claude, battery.
    let c = v.claude;
    let claude = if c.open == 0 {
        "Claude: no sessions".to_string()
    } else {
        let mut parts = Vec::new();
        if c.working > 0 {
            parts.push(format!("{} working", c.working));
        }
        if c.needs_you > 0 {
            parts.push(format!("{} needs you", c.needs_you));
        }
        if parts.is_empty() {
            parts.push("all done".into());
        }
        format!("Claude · {}", parts.join(" · "))
    };
    claude_dot(p, pad + 6.0, 23.0, c);
    p.text(&claude, rect(pad + 18.0, 12.0, inner - 18.0, 22.0), 12.5, 600, -1, white(0.95));

    // Music.
    let my = 46.0;
    p.fill(rect(pad, my, inner, 74.0), 14.0, white(0.07));
    match v.media {
        Some(m) => {
            let tx = if m.playing {
                home::eq_bars(p, pad + 14.0, my + 26.0, 14.0, col(VIOLET, 1.0));
                pad + 38.0
            } else {
                pad + 14.0
            };
            p.text(&m.title, rect(tx, my + 10.0, inner - 150.0 - (tx - pad - 14.0), 20.0), 14.0, 600, -1, white(1.0));
            let sub = if m.artist.is_empty() { m.app.clone() } else { format!("{} · {}", m.artist, m.app) };
            p.text(&sub, rect(pad + 14.0, my + 32.0, inner - 150.0, 18.0), 12.0, 400, -1, white(0.72));
            // Previous, play/pause, next.
            let bx = w - pad - 128.0;
            for (i, action) in [Action::Media(2), Action::Media(0), Action::Media(1)].into_iter().enumerate() {
                let r = rect(bx + i as f32 * 42.0, my + 17.0, 38.0, 38.0);
                let (cx, cy) = (r.left + 19.0, r.top + 19.0);
                let c = white(0.95);
                match i {
                    0 => {
                        tri(p, cx + 4.0, cy, -1.0, c);
                        p.fill(rect(cx - 7.0, cy - 6.0, 2.2, 12.0), 1.0, c);
                    }
                    1 => {
                        p.dot(cx, cy, 15.0, white(0.14));
                        if m.playing {
                            p.fill(rect(cx - 5.0, cy - 6.5, 3.5, 13.0), 1.2, c);
                            p.fill(rect(cx + 1.5, cy - 6.5, 3.5, 13.0), 1.2, c);
                        } else {
                            tri(p, cx - 3.0, cy, 1.0, c);
                        }
                    }
                    _ => {
                        tri(p, cx - 4.0, cy, 1.0, c);
                        p.fill(rect(cx + 5.0, cy - 6.0, 2.2, 12.0), 1.0, c);
                    }
                }
                p.hit(r, action);
            }
        }
        None => {
            p.text("Nothing playing", rect(pad + 14.0, my, inner - 28.0, 74.0), 13.0, 500, -1, white(0.6));
        }
    }

    // Volume: speaker (mute) and a bar to press or drag.
    let vy = 132.0;
    let (level, muted) = v.volume.unwrap_or((0, false));
    let spk = rect(pad, vy, 30.0, 26.0);
    let (sx, sy) = (spk.left + 9.0, spk.top + 13.0);
    p.fill(rect(sx - 4.0, sy - 3.0, 4.0, 6.0), 1.0, white(0.95));
    for i in 0..6 {
        let f = i as f32;
        p.line(sx + f, sy - 3.0 - f, sx + f, sy + 3.0 + f, white(0.95), 1.2);
    }
    if muted {
        p.line(sx + 9.0, sy - 4.0, sx + 16.0, sy + 4.0, white(0.95), 1.6);
        p.line(sx + 16.0, sy - 4.0, sx + 9.0, sy + 4.0, white(0.95), 1.6);
    } else if level > 0 {
        p.arc_span(sx + 6.0, sy, 6.0, 0.15, 0.35, white(0.95), 1.5);
    }
    p.hit(spk, Action::ToggleMute);
    let bar_x = pad + 38.0;
    let bar_w = inner - 38.0 - 44.0;
    p.fill(rect(bar_x, vy + 9.0, bar_w, 8.0), 4.0, white(0.14));
    let shown = if muted { 0.0 } else { level as f32 / 100.0 };
    if shown > 0.0 {
        p.fill(rect(bar_x, vy + 9.0, (bar_w * shown).max(8.0), 8.0), 4.0, col(VIOLET, 0.95));
    }
    // One target for the whole bar, a little wider than it so the ends are easy
    // to hit; pressing and dragging are handled by the window (volume_at).
    p.hit(rect(bar_x - VOLUME_INSET, vy, bar_w + 2.0 * VOLUME_INSET, 26.0), Action::SetVolume(level));
    p.text(&if muted { "Muted".to_string() } else { format!("{level}%") }, rect(w - pad - 40.0, vy, 40.0, 26.0), 12.0, 500, 1, white(0.85));

    // Levels.
    let ly = 176.0;
    let mut levels = vec![("CPU", v.sys.cpu, BLUE), ("RAM", v.sys.ram, VIOLET)];
    if let Some(g) = v.sys.gpu {
        levels.insert(1, ("GPU", g, GREEN));
    }
    let n = levels.len() as f32;
    let cw = (inner - (n - 1.0) * 12.0) / n;
    for (i, (name, pct, color)) in levels.into_iter().enumerate() {
        let x = pad + i as f32 * (cw + 12.0);
        p.text(name, rect(x, ly, cw, 16.0), 11.0, 500, -1, white(0.7));
        p.text(&format!("{pct}%"), rect(x, ly, cw, 16.0), 11.0, 600, 1, white(0.95));
        p.fill(rect(x, ly + 22.0, cw, 6.0), 3.0, white(0.12));
        let hot = pct >= 90 && name != "Battery";
        p.fill(rect(x, ly + 22.0, (cw * pct as f32 / 100.0).max(6.0), 6.0), 3.0, col(if hot { AMBER } else { color }, 0.95));
    }

    // From the cards underneath: weather, to-dos, water and habits.
    let cy = 214.0;
    p.line(pad, cy - 6.0, w - pad, cy - 6.0, white(0.12), 1.0);
    let g = &v.cards;
    let left = g.line();
    p.text(&left, rect(pad, cy, inner * 0.6, 22.0), 12.0, 500, -1, white(0.92));
    let right = format!("Water {}/{}  ·  Habits {}/{}", g.water.0, g.water.1, g.habits.0, g.habits.1);
    p.text(&right, rect(pad + inner * 0.4, cy, inner * 0.6, 22.0), 12.0, 500, 1, white(0.8));

}

/// A small play triangle at (x, cy), pointing right (dir 1) or left (-1).
fn tri(p: &mut Painter, x: f32, cy: f32, dir: f32, c: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F) {
    for i in 0..12 {
        let f = i as f32 * 0.75;
        let half = 6.5 * (1.0 - f / 9.0);
        p.line(x + dir * f, cy - half, x + dir * f, cy + half, c, 1.0);
    }
}

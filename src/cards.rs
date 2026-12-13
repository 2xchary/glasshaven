//! What each home-screen card shows, and what clicking on it does.

use std::collections::HashMap;

use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Imaging::IWICBitmap;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime};

use crate::calendar::{self as cal, CalState, CalendarLink, Event, Source};
use crate::desktop_items::{DesktopItem, ItemKind};
use crate::gfx::rgba;
use crate::home::{rect, Painter};
use crate::steam::Game;
use crate::store::Store;
use crate::sysmon::SysStats;
use crate::weather::{self, WeatherState};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum CardKind {
    Calendar,
    Desktop,
    Clock,
    Today,
    Habits,
    System,
    Games,
    NowPlaying,
    GitHub,
}

impl CardKind {
    pub const ALL: [CardKind; 9] = [
        CardKind::Calendar,
        CardKind::Desktop,
        CardKind::Clock,
        CardKind::Today,
        CardKind::Habits,
        CardKind::System,
        CardKind::Games,
        CardKind::NowPlaying,
        CardKind::GitHub,
    ];

    /// Cards you type into need to be able to take keyboard focus.
    pub fn takes_keyboard(self) -> bool {
        matches!(self, CardKind::Today)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Open(String),
    OpenDesktopFolder,
    OpenSettings,
    PlayGame(String),
    Spin,
    ToggleTask(usize),
    ClearDone,
    StartTyping,
    ToggleHabit(usize),
    SetWater(u32),
    /// Launcher power buttons: 0 sleep, 1 restart, 2 shut down, 3 lock.
    Power(u8),
    /// Music: 0 play/pause, 1 next, 2 previous.
    Media(u8),
    SetVolume(u8),
    ToggleMute,
    /// Calendar card: switch between Up next, the calendar list and the connect steps.
    CalendarView(CalView),
    /// Calendar card: read a feed link from the clipboard and connect it.
    PasteCalendar(Source),
    RemoveCalendar(usize),
    /// GitHub card: start signing in with a code.
    GitHubConnect,
    /// GitHub card: copy the code again and reopen github.com/login/device.
    GitHubOpenCode,
    GitHubCancel,
    GitHubDisconnect,
}

/// What the bottom of the Calendar card shows.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum CalView {
    Upcoming,
    /// One day picked on the month grid (a day number from calendar::days_from_civil).
    Day(i64),
    Manage,
    Steps(Source),
}

pub struct HomeData {
    pub now: SYSTEMTIME,
    pub weather: WeatherState,
    pub sys: SysStats,
    pub battery: Option<(u8, bool)>,
    pub desktop: Vec<DesktopItem>,
    pub store: Store,
    pub games: Vec<Game>,
    pub picked_game: Option<usize>,
    pub games_shown: usize,
    pub typing: bool,
    pub input: String,
    pub media: Option<crate::media::NowPlaying>,
    covers: HashMap<String, Option<IWICBitmap>>,
    pub cal: CalState,
    pub cal_links: Vec<CalendarLink>,
    pub cal_view: CalView,
    /// A short message on the Calendar card ("That isn't a calendar link", ...).
    pub cal_note: String,
    pub github: crate::github::GitHub,
    /// The playing song's cover (by file) and its main color, loaded once per cover.
    music_art: Option<(String, Option<IWICBitmap>, (u8, u8, u8))>,
}

impl HomeData {
    pub fn new() -> Self {
        HomeData {
            now: unsafe { GetLocalTime() },
            weather: WeatherState::Loading,
            sys: SysStats::default(),
            battery: None,
            desktop: Vec::new(),
            store: Store::load(),
            games: Vec::new(),
            picked_game: None,
            games_shown: 0,
            typing: false,
            input: String::new(),
            media: None,
            covers: HashMap::new(),
            cal: CalState::default(),
            cal_links: Vec::new(),
            cal_view: CalView::Upcoming,
            cal_note: String::new(),
            github: crate::github::GitHub::Checking,
            music_art: None,
        }
    }
}

pub fn white(a: f32) -> D2D1_COLOR_F {
    rgba(255, 255, 255, a)
}
const BLUE: (u8, u8, u8) = (124, 196, 255);
const ORANGE: (u8, u8, u8) = (255, 184, 107);
const GREEN: (u8, u8, u8) = (139, 224, 164);
const VIOLET: (u8, u8, u8) = (185, 164, 255);
fn c((r, g, b): (u8, u8, u8), a: f32) -> D2D1_COLOR_F {
    rgba(r, g, b, a)
}

const PAD_X: f32 = 18.0;
const PAD_Y: f32 = 16.0;

pub const DAYS_LONG: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
pub const MONTHS_LONG: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
    "December",
];

/// A date `offset` days from today, as "YYYY-MM-DD".
pub fn date_key(today: SYSTEMTIME, offset: i64) -> String {
    unsafe {
        let mut ft = FILETIME::default();
        let mut midnight = today;
        midnight.wHour = 12; // noon: safe from daylight-saving edges
        midnight.wMinute = 0;
        midnight.wSecond = 0;
        midnight.wMilliseconds = 0;
        if SystemTimeToFileTime(&midnight, &mut ft).is_err() {
            return String::new();
        }
        let ticks = ((ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64) as i64 + offset * 864_000_000_000;
        let ft2 = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
        let mut st = SYSTEMTIME::default();
        if FileTimeToSystemTime(&ft2, &mut st).is_err() {
            return String::new();
        }
        format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay)
    }
}

/// Small uppercase title, optional note under it. Returns where content starts.
fn header(p: &mut Painter, w: f32, title: &str, note: &str) -> f32 {
    p.text(&title.to_uppercase(), rect(PAD_X, PAD_Y, w - 2.0 * PAD_X, 16.0), 11.5, 600, -1, white(0.95));
    if note.is_empty() {
        return PAD_Y + 26.0;
    }
    p.text(note, rect(PAD_X, PAD_Y + 16.0, w - 2.0 * PAD_X, 16.0), 11.0, 400, -1, white(0.72));
    PAD_Y + 42.0
}

/// A small pill button with text; returns its rectangle.
fn button(p: &mut Painter, x: f32, y: f32, w: f32, label: &str, action: Action) {
    let r = rect(x, y, w, 28.0);
    p.fill(r, 9.0, white(0.12));
    p.outline(r, 9.0, white(0.2), 1.0);
    p.text(label, r, 12.0, 500, 0, white(1.0));
    p.hit(r, action);
}

pub fn draw(kind: CardKind, p: &mut Painter, (w, h): (f32, f32), d: &mut HomeData) {
    match kind {
        CardKind::Clock => clock(p, w, h, d),
        CardKind::Calendar => calendar(p, w, h, d),
        CardKind::Desktop => desktop(p, w, h, d),
        CardKind::Today => today(p, w, h, d),
        CardKind::Habits => habits(p, w, h, d),
        CardKind::System => system(p, w, h, d),
        CardKind::Games => games(p, w, h, d),
        CardKind::NowPlaying => now_playing(p, w, h, d),
        CardKind::GitHub => github(p, w, h, d),
    }
}

/// Loads a cover picture to fit in `max` pixels (keeping its shape) and finds
/// its main color, from the picture shrunk down to a single pixel.
fn load_cover(gfx: &crate::gfx::Gfx, path: &str, max: u32) -> Option<(IWICBitmap, (u8, u8, u8))> {
    use windows::Win32::Graphics::Imaging::*;
    let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let decoder = gfx
            .wic
            .CreateDecoderFromFilename(
                windows::core::PCWSTR(wide.as_ptr()),
                None,
                windows::Win32::Foundation::GENERIC_READ,
                WICDecodeMetadataCacheOnLoad,
            )
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut fw, mut fh) = (0u32, 0u32);
        frame.GetSize(&mut fw, &mut fh).ok()?;
        if fw == 0 || fh == 0 {
            return None;
        }
        let k = (max as f32 / fw.max(fh) as f32).min(1.0);
        let scaled = |w: u32, h: u32| -> Option<IWICBitmap> {
            let scaler = gfx.wic.CreateBitmapScaler().ok()?;
            scaler.Initialize(&frame, w.max(1), h.max(1), WICBitmapInterpolationModeFant).ok()?;
            let conv = gfx.wic.CreateFormatConverter().ok()?;
            conv.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeMedianCut)
                .ok()?;
            gfx.wic.CreateBitmapFromSource(&conv, WICBitmapCacheOnLoad).ok()
        };
        let bmp = scaled((fw as f32 * k) as u32, (fh as f32 * k) as u32)?;
        let mut px = [0u8; 4];
        let color = scaled(1, 1)
            .and_then(|one| one.CopyPixels(std::ptr::null(), 4, &mut px).ok())
            .map(|_| vivid((px[2], px[1], px[0])))
            .unwrap_or(VIOLET);
        Some((bmp, color))
    }
}

/// Turns a cover's average color into a bright accent; grey covers get violet.
fn vivid((r, g, b): (u8, u8, u8)) -> (u8, u8, u8) {
    let (r, g, b) = (r as f32, g as f32, b as f32);
    if r.max(g).max(b) - r.min(g).min(b) < 18.0 {
        return VIOLET;
    }
    let avg = (r + g + b) / 3.0;
    let sat = |c: f32| avg + (c - avg) * 1.7;
    let (r, g, b) = (sat(r), sat(g), sat(b));
    let k = 240.0 / r.max(g).max(b).max(1.0);
    let f = |c: f32| (c * k).clamp(40.0, 255.0) as u8;
    (f(r), f(g), f(b))
}

fn mmss(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

/// A square of color with a music note, for songs without a cover.
fn note_tile(p: &mut Painter, r: D2D_RECT_F, accent: (u8, u8, u8)) {
    p.gradient(r, 10.0, c(accent, 0.95), c(BLUE, 0.85));
    let size = (r.bottom - r.top) * 0.42;
    p.text("♪", r, size, 600, 0, white(0.95));
}

fn now_playing(p: &mut Painter, w: f32, h: f32, d: &mut HomeData) {
    let inner = w - 2.0 * PAD_X;
    let card = rect(0.0, 0.0, w, h);
    let Some(m) = d.media.clone() else {
        p.gradient(card, 8.0, c(VIOLET, 0.30), c(BLUE, 0.12));
        header(p, w, "Now playing", "");
        let s = (h - PAD_Y - 44.0 - PAD_Y).min(96.0).max(40.0);
        let tile = rect(PAD_X, PAD_Y + 30.0, s, s);
        note_tile(p, tile, VIOLET);
        let tx = PAD_X + s + 16.0;
        let ty = PAD_Y + 30.0 + s / 2.0;
        p.text("Nothing playing", rect(tx, ty - 22.0, w - tx - PAD_X, 22.0), 16.0, 600, -1, white(1.0));
        p.text("Play music in any app and it shows here", rect(tx, ty + 2.0, w - tx - PAD_X, 18.0), 12.0, 400, -1, white(0.75));
        return;
    };

    // The cover and its color, loaded once per song.
    let path = m.cover.clone().unwrap_or_default();
    if d.music_art.as_ref().map(|a| a.0.as_str()) != Some(path.as_str()) {
        let loaded = if path.is_empty() { None } else { load_cover(p.gfx, &path, 360) };
        d.music_art = Some(match loaded {
            Some((b, col)) => (path.clone(), Some(b), col),
            None => (path.clone(), None, VIOLET),
        });
    }
    let (art, accent) = d.music_art.as_ref().map(|a| (a.1.clone(), a.2)).unwrap_or((None, VIOLET));

    // Background: the cover itself, washed in its own color so the text stays readable.
    if let Some(b) = &art {
        p.image_cover(b, card, 8.0, 0.2);
    }
    // Kept light so the card stays frosted glass like the others.
    p.gradient(card, 8.0, c(accent, 0.16), rgba(14, 8, 30, 0.12));

    // Header.
    let title = if m.app.is_empty() { "NOW PLAYING".to_string() } else { format!("NOW PLAYING · {}", m.app.to_uppercase()) };
    p.text(&title, rect(PAD_X, PAD_Y, inner - 30.0, 16.0), 11.0, 600, -1, white(0.85));
    if m.playing {
        crate::home::eq_bars(p, w - PAD_X - 18.0, PAD_Y + 14.0, 14.0, c(accent, 1.0));
    }

    // Bottom up: buttons, then the timeline, then cover and words above.
    let has_time = m.duration_ms > 0;
    let cy = h - PAD_Y - 21.0;
    let bar_y = cy - 21.0 - 24.0;
    let top = PAD_Y + 28.0;
    let words_bottom = if has_time { bar_y - 14.0 } else { cy - 21.0 - 12.0 };
    let s = (words_bottom - top).min(inner * 0.42).min(132.0).max(36.0);
    let cover_r = rect(PAD_X, top, s, s);
    p.fill(rect(PAD_X + 2.0, top + 4.0, s, s), 10.0, rgba(0, 0, 0, 0.28)); // shadow
    match &art {
        Some(b) => {
            p.image_cover(b, cover_r, 10.0, 1.0);
            p.outline(cover_r, 10.0, white(0.18), 1.0);
        }
        None => note_tile(p, cover_r, accent),
    }
    let tx = PAD_X + s + 16.0;
    let tw = w - tx - PAD_X;
    let mid = top + s / 2.0;
    let has_album = !m.album.is_empty() && m.album != m.title;
    let ty = mid - if has_album { 34.0 } else { 24.0 };
    p.text(&m.title, rect(tx, ty, tw, 26.0), 19.0, 700, -1, white(1.0));
    p.text(&m.artist, rect(tx, ty + 27.0, tw, 20.0), 13.5, 500, -1, white(0.9));
    if has_album {
        p.text(&m.album, rect(tx, ty + 47.0, tw, 18.0), 12.0, 400, -1, white(0.65));
    }

    // Timeline.
    if has_time {
        let pos = m.position_now();
        let frac = (pos as f32 / m.duration_ms as f32).clamp(0.0, 1.0);
        let bar = rect(PAD_X, bar_y, inner, 5.0);
        p.fill(bar, 2.5, white(0.22));
        p.gradient(rect(PAD_X, bar_y, (inner * frac).max(5.0), 5.0), 2.5, c(accent, 1.0), white(0.95));
        p.dot(PAD_X + inner * frac, bar_y + 2.5, 6.0, white(1.0));
        p.text(&mmss(pos), rect(PAD_X, bar_y + 9.0, 80.0, 16.0), 11.0, 500, -1, white(0.8));
        p.text(&mmss(m.duration_ms), rect(w - PAD_X - 80.0, bar_y + 9.0, 80.0, 16.0), 11.0, 500, 1, white(0.8));
    }

    // Controls: previous, a big play/pause, next.
    let cx = w / 2.0;
    let ink = rgba(24, 14, 44, 1.0);
    p.hit(rect(cx - 24.0, cy - 24.0, 48.0, 48.0), Action::Media(0));
    p.dot(cx, cy + 2.0, 22.0, rgba(0, 0, 0, 0.25));
    p.dot(cx, cy, 22.0, white(1.0));
    if m.playing {
        p.fill(rect(cx - 7.0, cy - 8.0, 5.0, 16.0), 1.5, ink);
        p.fill(rect(cx + 2.0, cy - 8.0, 5.0, 16.0), 1.5, ink);
    } else {
        p.polygon(&[(cx - 5.0, cy - 9.0), (cx - 5.0, cy + 9.0), (cx + 10.0, cy)], ink);
    }
    for (dir, action) in [(-1.0f32, Action::Media(2)), (1.0, Action::Media(1))] {
        let x = cx + dir * 74.0;
        p.hit(rect(x - 22.0, cy - 20.0, 44.0, 40.0), action);
        // A triangle pointing outwards with a bar at its tip.
        p.polygon(&[(x - dir * 7.0, cy - 8.0), (x - dir * 7.0, cy + 8.0), (x + dir * 6.0, cy)], white(0.95));
        p.fill(rect(x + dir * 6.0 - if dir > 0.0 { 0.0 } else { 2.5 }, cy - 8.0, 2.5, 16.0), 1.0, white(0.95));
    }
}

fn clock(p: &mut Painter, w: f32, h: f32, d: &mut HomeData) {
    let t = d.now;
    let hour12 = match t.wHour % 12 {
        0 => 12,
        x => x,
    };
    let time = format!("{hour12}:{:02}", t.wMinute);
    p.text(&time, rect(PAD_X, PAD_Y - 4.0, w - 2.0 * PAD_X, 56.0), 46.0, 600, -1, white(1.0));
    let digits_w = time.chars().map(|c| if c == ':' { 12.0 } else { 26.0 }).sum::<f32>();
    p.text(if t.wHour < 12 { "AM" } else { "PM" }, rect(PAD_X + digits_w + 6.0, PAD_Y + 16.0, 60.0, 30.0), 20.0, 500, -1, white(0.95));
    let date = format!("{}, {} {}", DAYS_LONG[t.wDayOfWeek as usize % 7], MONTHS_LONG[(t.wMonth as usize + 11) % 12], t.wDay);
    p.text(&date, rect(PAD_X, PAD_Y + 52.0, w - 2.0 * PAD_X, 18.0), 13.0, 400, -1, white(0.85));

    let line_y = PAD_Y + 82.0;
    p.line(PAD_X, line_y, w - PAD_X, line_y, white(0.14), 1.0);
    let y = line_y + 12.0;
    let rest = rect(PAD_X, y, w - 2.0 * PAD_X, h - y - PAD_Y);
    match &d.weather {
        WeatherState::NoCity => {
            p.text("Weather: add your city", rect(PAD_X, y, w - 2.0 * PAD_X, 20.0), 13.0, 600, -1, white(1.0));
            p.text("Click to open settings", rect(PAD_X, y + 20.0, w - 2.0 * PAD_X, 18.0), 12.0, 400, -1, white(0.75));
            p.hit(rest, Action::OpenSettings);
        }
        WeatherState::Loading => p.text("Getting the weather…", rect(PAD_X, y, w - 2.0 * PAD_X, 20.0), 12.0, 400, -1, white(0.75)),
        WeatherState::Failed => {
            p.text("Weather unavailable", rect(PAD_X, y, w - 2.0 * PAD_X, 20.0), 13.0, 600, -1, white(0.9));
            p.text("No internet, or the city wasn't found", rect(PAD_X, y + 20.0, w - 2.0 * PAD_X, 18.0), 11.5, 400, -1, white(0.7));
            p.hit(rest, Action::OpenSettings);
        }
        WeatherState::Ready(wx, second) => {
            weather_icon(p, PAD_X + 18.0, y + 22.0, wx.code, wx.is_day);
            p.text(&format!("{:.0}°", wx.temp), rect(PAD_X + 46.0, y, 90.0, 42.0), 32.0, 600, -1, white(1.0));
            let desc = weather::describe(wx.code);
            p.text(desc, rect(PAD_X + 130.0, y + 2.0, w - PAD_X - 130.0 - PAD_X, 18.0), 12.5, 600, -1, white(0.95));
            p.text(&format!("H {:.0}°  L {:.0}°", wx.high, wx.low), rect(PAD_X + 130.0, y + 20.0, w - 2.0 * PAD_X - 130.0, 18.0), 12.0, 400, -1, white(0.8));
            p.text(&wx.place, rect(PAD_X, y + 46.0, w - 2.0 * PAD_X, 16.0), 11.5, 400, -1, white(0.72));
            if let Some(o) = second {
                let y2 = y + 68.0;
                p.text(&o.place, rect(PAD_X, y2, w * 0.45, 18.0), 12.5, 600, -1, white(0.92));
                let line = format!("{:.0}°  {}  ·  H {:.0}° L {:.0}°", o.temp, weather::describe(o.code), o.high, o.low);
                p.text(&line, rect(w * 0.42, y2, w * 0.58 - PAD_X, 18.0), 12.0, 400, 1, white(0.8));
            }
        }
    }
}

/// Moon at night, sun for clear days, a cloud otherwise.
fn weather_icon(p: &mut Painter, cx: f32, cy: f32, code: i64, is_day: bool) {
    if code <= 1 {
        if is_day {
            p.dot(cx, cy, 9.0, c(ORANGE, 1.0));
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                p.line(cx + 12.5 * a.cos(), cy + 12.5 * a.sin(), cx + 16.0 * a.cos(), cy + 16.0 * a.sin(), c(ORANGE, 1.0), 2.0);
            }
        } else {
            p.dot(cx, cy, 12.0, white(0.95));
            p.dot(cx + 6.0, cy - 5.0, 10.5, rgba(40, 34, 70, 1.0));
        }
    } else {
        p.dot(cx - 6.0, cy + 2.0, 7.5, white(0.9));
        p.dot(cx + 2.0, cy - 3.0, 9.5, white(0.9));
        p.dot(cx + 9.0, cy + 3.0, 6.5, white(0.9));
        p.fill(rect(cx - 13.0, cy + 2.0, 28.0, 7.5), 3.5, white(0.9));
    }
}

fn days_in_month(year: u16, month: u16) -> u16 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        _ => 28,
    }
}

fn calendar(p: &mut Painter, w: f32, h: f32, d: &mut HomeData) {
    let t = d.now;
    let y0 = header(p, w, "Calendar", "");
    // Connecting and managing calendars get the whole card, so the steps always fit.
    if !matches!(d.cal_view, CalView::Upcoming | CalView::Day(_)) {
        calendar_lower(p, w, h, y0, d);
        return;
    }
    p.text(&format!("{} {}", MONTHS_LONG[(t.wMonth as usize + 11) % 12], t.wYear), rect(PAD_X, y0 - 4.0, w - 2.0 * PAD_X, 24.0), 18.0, 600, -1, white(1.0));
    let grid_y = y0 + 28.0;
    let cell = (w - 2.0 * PAD_X) / 7.0;
    for (i, l) in ["S", "M", "T", "W", "T", "F", "S"].iter().enumerate() {
        p.text(l, rect(PAD_X + i as f32 * cell, grid_y, cell, 18.0), 11.5, 500, 0, white(0.72));
    }
    let first_dow = ((t.wDayOfWeek as i32 - (t.wDay as i32 - 1)) % 7 + 7) % 7;
    let n = days_in_month(t.wYear, t.wMonth) as i32;
    let prev_n = days_in_month(if t.wMonth == 1 { t.wYear - 1 } else { t.wYear }, if t.wMonth == 1 { 12 } else { t.wMonth - 1 }) as i32;
    let rows = ((first_dow + n) as f32 / 7.0).ceil() as i32;
    let row_h = 28.0;
    // Days with something on them get a small dot.
    let month_start = cal::days_from_civil(t.wYear as i64, t.wMonth as i64, 1);
    let mut marked: HashMap<i64, Source> = HashMap::new();
    for e in &d.cal.events {
        marked.entry(e.start.div_euclid(1440)).or_insert(e.source);
    }
    let picked = if let CalView::Day(z) = d.cal_view { Some(z) } else { None };
    for i in 0..rows * 7 {
        let day = i - first_dow + 1;
        let (label, alpha) = if day < 1 {
            (prev_n + day, 0.35)
        } else if day > n {
            (day - n, 0.35)
        } else {
            (day, 0.95)
        };
        let cx = PAD_X + (i % 7) as f32 * cell;
        let cy = grid_y + 22.0 + (i / 7) as f32 * row_h;
        if day == t.wDay as i32 {
            p.dot(cx + cell / 2.0, cy + 12.0, 12.0, white(1.0));
            p.text(&label.to_string(), rect(cx, cy, cell, 24.0), 12.5, 700, 0, rgba(29, 20, 64, 1.0));
        } else {
            p.text(&label.to_string(), rect(cx, cy, cell, 24.0), 12.5, 400, 0, white(alpha));
        }
        // Days before this month aren't fetched, so only this month and the
        // few days of next month shown here can be picked.
        if day >= 1 {
            let z = month_start + day as i64 - 1;
            if day != t.wDay as i32 {
                if let Some(s) = marked.get(&z) {
                    p.dot(cx + cell / 2.0, cy + 23.0, 2.0, source_color(*s, if day > n { 0.5 } else { 0.95 }));
                }
            }
            if picked == Some(z) {
                p.outline(rect(cx + cell / 2.0 - 13.0, cy - 1.0, 26.0, 26.0), 13.0, white(0.85), 1.5);
            }
            let next = if picked == Some(z) { CalView::Upcoming } else { CalView::Day(z) };
            p.hit(rect(cx + 2.0, cy - 2.0, cell - 4.0, row_h - 2.0), Action::CalendarView(next));
        }
    }
    let y = grid_y + 22.0 + rows as f32 * row_h + 10.0;
    if y + 70.0 < h {
        p.line(PAD_X, y, w - PAD_X, y, white(0.14), 1.0);
        calendar_lower(p, w, h, y + 12.0, d);
    }
}

fn source_color(s: Source, a: f32) -> D2D1_COLOR_F {
    match s {
        Source::Google => c(BLUE, a),
        Source::Canvas => c(ORANGE, a),
        Source::Other => c(VIOLET, a),
    }
}

/// Small text link at the right of a section title.
fn corner_link(p: &mut Painter, w: f32, y: f32, label: &str, action: Action) {
    let r = rect(w - PAD_X - 90.0, y, 90.0, 16.0);
    p.text(label, r, 11.5, 600, 1, white(0.9));
    p.hit(r, action);
}

/// "Tomorrow · 3:00 PM", "Due Friday · 11:59 PM", "Wed, Dec 17".
fn when_label(e: &Event, now: &SYSTEMTIME) -> String {
    let today = cal::days_from_civil(now.wYear as i64, now.wMonth as i64, now.wDay as i64);
    let day = e.start.div_euclid(1440);
    let (_, m, dd) = cal::civil_from_days(day);
    let wd = cal::weekday(day) as usize;
    let mut s = match day - today {
        0 => "Today".to_string(),
        1 => "Tomorrow".to_string(),
        2..=6 => DAYS_LONG[wd].to_string(),
        _ => format!("{}, {} {}", &DAYS_LONG[wd][..3], &MONTHS_LONG[(m as usize + 11) % 12][..3], dd),
    };
    if e.source == Source::Canvas {
        s = format!("Due {}", if day - today <= 1 { s.to_lowercase() } else { s });
    }
    if !e.all_day {
        let mins = e.start.rem_euclid(1440);
        let (h, mi) = (mins / 60, mins % 60);
        let h12 = if h % 12 == 0 { 12 } else { h % 12 };
        s = format!("{s} · {h12}:{mi:02} {}", if h < 12 { "AM" } else { "PM" });
    }
    s
}

/// "All day", "3:00 PM", "Due 11:59 PM": an event's time on a day already named.
fn time_label(e: &Event) -> String {
    let s = if e.all_day {
        "All day".to_string()
    } else {
        let mins = e.start.rem_euclid(1440);
        let (h, mi) = (mins / 60, mins % 60);
        let h12 = if h % 12 == 0 { 12 } else { h % 12 };
        format!("{h12}:{mi:02} {}", if h < 12 { "AM" } else { "PM" })
    };
    match (e.source, e.all_day) {
        (Source::Canvas, true) => "Due".to_string(),
        (Source::Canvas, false) => format!("Due {s}"),
        _ => s,
    }
}

/// The part of the Calendar card under the month: Up next, the calendar list,
/// or the steps for connecting one.
fn calendar_lower(p: &mut Painter, w: f32, h: f32, y: f32, d: &mut HomeData) {
    let inner = w - 2.0 * PAD_X;
    let note = |p: &mut Painter, d: &HomeData, y: f32| {
        if !d.cal_note.is_empty() {
            p.text(&d.cal_note, rect(PAD_X, y, inner, 18.0), 11.5, 500, -1, c(ORANGE, 1.0));
        }
    };
    let add_buttons = |p: &mut Painter, y: f32| {
        let bw = (inner - 8.0) / 2.0;
        button(p, PAD_X, y, bw, "+ Google Calendar", Action::CalendarView(CalView::Steps(Source::Google)));
        button(p, PAD_X + bw + 8.0, y, bw, "+ Canvas", Action::CalendarView(CalView::Steps(Source::Canvas)));
    };
    match d.cal_view {
        CalView::Upcoming if d.cal_links.is_empty() => {
            p.text("UP NEXT", rect(PAD_X, y, inner, 16.0), 11.5, 600, -1, white(0.9));
            p.text("Connect a calendar to see classes,", rect(PAD_X, y + 24.0, inner, 18.0), 12.0, 400, -1, white(0.8));
            p.text("events and homework here.", rect(PAD_X, y + 42.0, inner, 18.0), 12.0, 400, -1, white(0.8));
            add_buttons(p, y + 70.0);
            note(p, d, y + 106.0);
        }
        CalView::Upcoming => {
            p.text("UP NEXT", rect(PAD_X, y, inner, 16.0), 11.5, 600, -1, white(0.9));
            corner_link(p, w, y, "Calendars", Action::CalendarView(CalView::Manage));
            let now_min = cal::minutes_of(&d.now);
            let today = now_min.div_euclid(1440);
            let mut ry = y + 24.0;
            let bottom = h - PAD_Y - if d.cal.failed.is_empty() { 0.0 } else { 20.0 };
            let upcoming = d.cal.events.iter().filter(|e| if e.all_day { e.start.div_euclid(1440) >= today } else { e.start >= now_min });
            let mut shown = 0;
            for e in upcoming {
                if ry + 38.0 > bottom {
                    break;
                }
                p.dot(PAD_X + 4.0, ry + 10.0, 4.0, source_color(e.source, 1.0));
                p.text(&e.title, rect(PAD_X + 16.0, ry, inner - 16.0, 20.0), 13.0, 500, -1, white(1.0));
                p.text(&when_label(e, &d.now), rect(PAD_X + 16.0, ry + 18.0, inner - 16.0, 16.0), 11.5, 400, -1, white(0.72));
                if let Some(link) = &e.link {
                    p.hit(rect(PAD_X - 6.0, ry - 2.0, inner + 12.0, 38.0), Action::Open(link.clone()));
                }
                ry += 40.0;
                shown += 1;
            }
            if shown == 0 {
                let msg = if d.cal.loaded { "Nothing coming up in the next few weeks" } else { "Getting your calendars…" };
                p.text(msg, rect(PAD_X, ry, inner, 18.0), 12.0, 400, -1, white(0.75));
            }
            if !d.cal.failed.is_empty() {
                let r = rect(PAD_X, h - PAD_Y - 16.0, inner, 16.0);
                p.text("A calendar couldn't update · see Calendars", r, 11.5, 500, -1, c(ORANGE, 1.0));
                p.hit(r, Action::CalendarView(CalView::Manage));
            }
        }
        CalView::Day(z) => {
            let (_, m, dd) = cal::civil_from_days(z);
            let wd = cal::weekday(z) as usize;
            let today = cal::minutes_of(&d.now).div_euclid(1440);
            let title = match z - today {
                0 => "TODAY".to_string(),
                1 => "TOMORROW".to_string(),
                _ => format!("{}, {} {}", &DAYS_LONG[wd][..3], &MONTHS_LONG[(m as usize + 11) % 12][..3], dd).to_uppercase(),
            };
            p.text(&title, rect(PAD_X, y, inner, 16.0), 11.5, 600, -1, white(0.9));
            corner_link(p, w, y, "Up next", Action::CalendarView(CalView::Upcoming));
            let mut ry = y + 24.0;
            let bottom = h - PAD_Y;
            let on_day: Vec<&Event> = d.cal.events.iter().filter(|e| e.start.div_euclid(1440) == z).collect();
            for (k, e) in on_day.iter().enumerate() {
                if ry + 38.0 > bottom {
                    let more = on_day.len() - k;
                    p.text(&format!("+{more} more"), rect(PAD_X + 16.0, ry, inner - 16.0, 18.0), 11.5, 500, -1, white(0.72));
                    break;
                }
                p.dot(PAD_X + 4.0, ry + 10.0, 4.0, source_color(e.source, 1.0));
                p.text(&e.title, rect(PAD_X + 16.0, ry, inner - 16.0, 20.0), 13.0, 500, -1, white(1.0));
                p.text(&time_label(e), rect(PAD_X + 16.0, ry + 18.0, inner - 16.0, 16.0), 11.5, 400, -1, white(0.72));
                if let Some(link) = &e.link {
                    p.hit(rect(PAD_X - 6.0, ry - 2.0, inner + 12.0, 38.0), Action::Open(link.clone()));
                }
                ry += 40.0;
            }
            if on_day.is_empty() {
                let msg = if !d.cal.loaded {
                    "Getting your calendars…"
                } else if d.cal_links.is_empty() {
                    "No calendars connected"
                } else {
                    "Nothing on this day"
                };
                p.text(msg, rect(PAD_X, ry, inner, 18.0), 12.0, 400, -1, white(0.75));
            }
        }
        CalView::Manage => {
            p.text("CALENDARS", rect(PAD_X, y, inner, 16.0), 11.5, 600, -1, white(0.9));
            corner_link(p, w, y, "Done", Action::CalendarView(CalView::Upcoming));
            let mut ry = y + 24.0;
            for (i, link) in d.cal_links.iter().enumerate() {
                if ry + 26.0 > h - PAD_Y - 64.0 {
                    break;
                }
                let same = d.cal_links[..i].iter().filter(|l| l.source == link.source).count();
                let mut name = link.source.name().to_string();
                if same > 0 {
                    name = format!("{name} {}", same + 1);
                }
                if d.cal.failed.contains(&i) {
                    name.push_str(" · couldn't update");
                }
                p.dot(PAD_X + 4.0, ry + 10.0, 4.0, source_color(link.source, 1.0));
                p.text(&name, rect(PAD_X + 16.0, ry, inner - 90.0, 20.0), 12.5, 400, -1, white(1.0));
                let r = rect(w - PAD_X - 70.0, ry, 70.0, 20.0);
                p.text("Remove", r, 11.5, 500, 1, white(0.8));
                p.hit(r, Action::RemoveCalendar(i));
                ry += 26.0;
            }
            if d.cal_links.is_empty() {
                p.text("None connected yet.", rect(PAD_X, ry, inner, 20.0), 12.0, 400, -1, white(0.75));
                ry += 26.0;
            }
            p.text("Add a calendar", rect(PAD_X, ry + 4.0, inner, 16.0), 11.0, 400, -1, white(0.72));
            add_buttons(p, ry + 24.0);
            note(p, d, ry + 60.0);
        }
        CalView::Steps(src) => {
            p.text(&format!("CONNECT {}", src.name().to_uppercase()), rect(PAD_X, y, inner - 90.0, 16.0), 11.5, 600, -1, white(0.9));
            corner_link(p, w, y, "Back", Action::CalendarView(if d.cal_links.is_empty() { CalView::Upcoming } else { CalView::Manage }));
            let steps: &[&str] = match src {
                Source::Google => &[
                    "1. Click Open settings below.",
                    "2. On the left, pick your calendar.",
                    "3. In Integrate calendar, copy the",
                    "    Secret address in iCal format.",
                    "4. Come back and click Paste link.",
                ],
                _ => &[
                    "1. In Canvas, open Calendar.",
                    "2. At the bottom right, click",
                    "    Calendar Feed and copy the link.",
                    "3. Come back and click Paste link.",
                ],
            };
            let mut ry = y + 24.0;
            for s in steps {
                p.text(s, rect(PAD_X, ry, inner, 18.0), 12.0, 400, -1, white(0.85));
                ry += 19.0;
            }
            ry += 8.0;
            if src == Source::Google {
                let bw = (inner - 8.0) / 2.0;
                button(p, PAD_X, ry, bw, "Open settings", Action::Open(GOOGLE_SETTINGS.into()));
                button(p, PAD_X + bw + 8.0, ry, bw, "Paste link", Action::PasteCalendar(src));
            } else {
                button(p, PAD_X, ry, inner, "Paste link", Action::PasteCalendar(src));
            }
            note(p, d, ry + 36.0);
        }
    }
}

pub const GOOGLE_SETTINGS: &str = "https://calendar.google.com/calendar/r/settings";

fn desktop(p: &mut Painter, w: f32, h: f32, d: &mut HomeData) {
    let y0 = header(p, w, "Desktop", "");
    p.text("Everything on your desktop, sorted for you", rect(w * 0.35, PAD_Y, w * 0.65 - PAD_X, 16.0), 11.0, 400, 1, white(0.72));
    let inner_w = w - 2.0 * PAD_X;
    // A column with nothing in it gives its room to the apps.
    let has_folders = d.desktop.iter().any(|i| i.kind == ItemKind::Folder);
    let has_files = d.desktop.iter().any(|i| i.kind == ItemKind::File);
    let folders_w = if has_folders { inner_w * 0.24 } else { 0.0 };
    let files_w = if has_files { inner_w * 0.27 } else { 0.0 };
    let gaps = 20.0 * (has_folders as u8 + has_files as u8) as f32;
    let apps_w = inner_w - folders_w - files_w - gaps;
    let col_x = [
        PAD_X,
        PAD_X + apps_w + 20.0,
        PAD_X + apps_w + folders_w + if has_folders { 40.0 } else { 20.0 },
    ];
    for (label, x, shown) in [("Apps", col_x[0], true), ("Folders", col_x[1], has_folders), ("Files", col_x[2], has_files)] {
        if !shown {
            continue;
        }
        p.text(label, rect(x, y0 - 4.0, 120.0, 16.0), 11.0, 400, -1, white(0.75));
        if x > PAD_X {
            p.line(x - 10.0, y0, x - 10.0, h - PAD_Y - 20.0, white(0.14), 1.0);
        }
    }
    let top = y0 + 16.0;
    let avail_h = h - top - PAD_Y - 18.0;
    let tile_h = 58.0;
    let rows = (avail_h / tile_h).floor().max(1.0) as usize;
    let mut hidden = 0usize;

    // Apps and folders: icon tiles.
    for (kind, x, cw) in [(ItemKind::App, col_x[0], apps_w), (ItemKind::Folder, col_x[1], folders_w)] {
        if cw <= 0.0 {
            continue;
        }
        let per_row = ((cw / 66.0).floor() as usize).max(1);
        let tile_w = cw / per_row as f32;
        let items: Vec<DesktopItem> = d.desktop.iter().filter(|i| i.kind == kind).cloned().collect();
        let fits = per_row * rows;
        hidden += items.len().saturating_sub(fits);
        for (n, item) in items.iter().take(fits).enumerate() {
            let tx = x + (n % per_row) as f32 * tile_w;
            let ty = top + (n / per_row) as f32 * tile_h;
            let icon = rect(tx + (tile_w - 34.0) / 2.0, ty + 2.0, 34.0, 34.0);
            if !p.icon(&item.path, icon) {
                p.fill(icon, 8.0, white(0.18));
            }
            p.text(&item.name, rect(tx + 2.0, ty + 38.0, tile_w - 4.0, 16.0), 11.0, 400, 0, white(0.95));
            p.hit(rect(tx, ty, tile_w, tile_h), Action::Open(item.path.clone()));
        }
    }
    // Files: a list.
    let files: Vec<DesktopItem> = d.desktop.iter().filter(|i| i.kind == ItemKind::File).cloned().collect();
    let line_h = 24.0;
    let fits = ((avail_h / line_h).floor() as usize).max(1);
    hidden += files.len().saturating_sub(fits);
    for (n, item) in files.iter().take(fits).enumerate() {
        let ty = top + n as f32 * line_h;
        let icon = rect(col_x[2], ty + 3.0, 18.0, 18.0);
        if !p.icon(&item.path, icon) {
            p.outline(icon, 3.0, white(0.6), 1.2);
        }
        p.text(&item.name, rect(col_x[2] + 26.0, ty, files_w - 26.0, line_h), 12.0, 400, -1, white(0.95));
        p.hit(rect(col_x[2], ty, files_w, line_h), Action::Open(item.path.clone()));
    }
    if d.desktop.is_empty() {
        p.text("Your desktop is empty", rect(PAD_X, top + 20.0, inner_w, 20.0), 12.0, 400, -1, white(0.7));
    }
    let more = if hidden > 0 { format!("{hidden} more · Open desktop folder") } else { "Open desktop folder".into() };
    let r = rect(w - PAD_X - 220.0, h - PAD_Y - 16.0, 220.0, 16.0);
    p.text(&more, r, 11.0, 500, 1, white(0.8));
    p.hit(r, Action::OpenDesktopFolder);
}

fn today(p: &mut Painter, w: f32, h: f32, d: &mut HomeData) {
    let y0 = header(p, w, "Today", "One-time tasks · done once, gone");
    let plus = rect(w - PAD_X - 30.0, PAD_Y, 30.0, 30.0);
    p.fill(plus, 9.0, white(0.1));
    p.outline(plus, 9.0, white(0.2), 1.0);
    p.line(plus.left + 15.0, plus.top + 9.0, plus.left + 15.0, plus.top + 21.0, white(1.0), 1.8);
    p.line(plus.left + 9.0, plus.top + 15.0, plus.left + 21.0, plus.top + 15.0, white(1.0), 1.8);
    p.hit(plus, Action::StartTyping);

    let row_h = 24.0;
    let mut y = y0;
    let footer_y = h - PAD_Y - 16.0;
    if d.typing {
        let r = rect(PAD_X, y, w - 2.0 * PAD_X, 26.0);
        p.fill(r, 7.0, white(0.12));
        p.outline(r, 7.0, c(ORANGE, 0.8), 1.2);
        let shown = if d.input.is_empty() { "Type a task, then press Enter".to_string() } else { format!("{}|", d.input) };
        p.text(&shown, rect(PAD_X + 9.0, y, w - 2.0 * PAD_X - 18.0, 26.0), 12.5, 400, -1, white(if d.input.is_empty() { 0.6 } else { 1.0 }));
        y += 32.0;
    }
    let open = d.store.tasks.iter().filter(|t| !t.done).count();
    if d.store.tasks.is_empty() && !d.typing {
        p.text("Nothing yet. Click + to add a task.", rect(PAD_X, y, w - 2.0 * PAD_X, 20.0), 12.0, 400, -1, white(0.7));
    }
    for (i, task) in d.store.tasks.iter().enumerate() {
        if y + row_h > footer_y - 4.0 {
            break;
        }
        let bx = rect(PAD_X, y + 4.0, 16.0, 16.0);
        if task.done {
            p.fill(bx, 4.0, c(ORANGE, 0.9));
            p.line(bx.left + 3.5, bx.top + 8.5, bx.left + 7.0, bx.top + 12.0, rgba(29, 20, 64, 1.0), 2.0);
            p.line(bx.left + 7.0, bx.top + 12.0, bx.left + 13.0, bx.top + 4.5, rgba(29, 20, 64, 1.0), 2.0);
        } else {
            p.outline(bx, 4.0, white(0.75), 1.4);
        }
        let tr = rect(PAD_X + 26.0, y, w - 2.0 * PAD_X - 26.0, row_h);
        p.text(&task.text, tr, 13.0, 400, -1, white(if task.done { 0.5 } else { 1.0 }));
        if task.done {
            p.line(tr.left, y + row_h / 2.0, tr.left + (task.text.chars().count() as f32 * 6.6).min(tr.right - tr.left), y + row_h / 2.0, white(0.5), 1.0);
        }
        p.hit(rect(PAD_X, y, w - 2.0 * PAD_X, row_h), Action::ToggleTask(i));
        y += row_h;
    }
    p.text(&format!("{open} open"), rect(PAD_X, footer_y, 100.0, 16.0), 11.0, 400, -1, white(0.8));
    if d.store.tasks.iter().any(|t| t.done) {
        let r = rect(w - PAD_X - 90.0, footer_y, 90.0, 16.0);
        p.text("Clear done", r, 11.0, 500, 1, white(0.85));
        p.hit(r, Action::ClearDone);
    }
}

fn streak(done: &[String], now: SYSTEMTIME) -> u32 {
    let mut n = 0;
    // A streak still counts today if today isn't checked yet.
    let start = if done.contains(&date_key(now, 0)) { 0 } else { -1 };
    let mut off = start;
    while done.contains(&date_key(now, off)) {
        n += 1;
        off -= 1;
    }
    n
}

fn habits(p: &mut Painter, w: f32, h: f32, d: &mut HomeData) {
    let y0 = header(p, w, "Habits", "Repeats every day · click to check off today");
    let now = d.now;
    let row_h = 22.0;
    let week: Vec<String> = (0..7).rev().map(|o| date_key(now, -o)).collect();
    let water_y = h - PAD_Y - 48.0;
    let mut y = y0;
    for (i, habit) in d.store.habits.iter().enumerate() {
        if y + row_h > water_y - 8.0 {
            break;
        }
        p.text(&habit.name, rect(PAD_X, y, 70.0, row_h), 13.0, 400, -1, white(1.0));
        for (j, day) in week.iter().enumerate() {
            let done = habit.done.contains(day);
            let sq = rect(PAD_X + 76.0 + j as f32 * 18.0, y + 4.0, 14.0, 14.0);
            p.fill(sq, 4.0, if done { c(GREEN, 1.0) } else { white(0.15) });
            if j == 6 {
                p.outline(sq, 4.0, white(0.6), 1.0); // today
            }
        }
        let s = streak(&habit.done, now);
        p.text(&format!("{s} day{}", if s == 1 { "" } else { "s" }), rect(w - PAD_X - 60.0, y, 60.0, row_h), 11.0, 400, 1, white(0.85));
        p.hit(rect(PAD_X, y, w - 2.0 * PAD_X, row_h), Action::ToggleHabit(i));
        y += row_h;
    }
    p.line(PAD_X, water_y - 6.0, w - PAD_X, water_y - 6.0, white(0.14), 1.0);
    let today = date_key(now, 0);
    let water = d.store.water_today(&today).clone();
    p.text("Water", rect(PAD_X, water_y, 80.0, 18.0), 13.0, 400, -1, white(1.0));
    p.text(&format!("{} of {} glasses", water.glasses, water.goal), rect(w - PAD_X - 140.0, water_y, 140.0, 18.0), 11.0, 400, 1, white(0.85));
    let goal = water.goal.max(1);
    let gap = 5.0;
    let bw = (w - 2.0 * PAD_X - gap * (goal - 1) as f32) / goal as f32;
    for i in 0..goal {
        let r = rect(PAD_X + i as f32 * (bw + gap), water_y + 24.0, bw, 20.0);
        p.fill(r, 5.0, if i < water.glasses { c(BLUE, 1.0) } else { white(0.15) });
        p.hit(r, Action::SetWater(i + 1));
    }
}

fn system(p: &mut Painter, w: f32, h: f32, d: &mut HomeData) {
    let y0 = header(p, w, "System", "");
    let mut gauges = vec![("CPU", d.sys.cpu, BLUE), ("RAM", d.sys.ram, VIOLET)];
    if let Some(g) = d.sys.gpu {
        gauges.push(("GPU", g, ORANGE));
    }
    gauges.push(("Disk", d.sys.disk, GREEN));
    let s = d.sys;
    let inner = w - 2.0 * PAD_X;

    // From the bottom up: battery bar, then a row of tiles, then the rings fill the rest.
    let battery_h = if d.battery.is_some() { 30.0 + 14.0 } else { 0.0 };
    let cell = inner / gauges.len() as f32;
    // The ring's stroke sticks out past its radius, so leave room for half of it above and below.
    let edge = 4.0;
    // When the card is short, give things up so nothing ever overlaps: first the
    // small line under each ring, then the row of tiles.
    const TILES_H: f32 = 46.0;
    const MIN_R: f32 = 22.0;
    let fit = |tiles: bool, details: bool| {
        let tiles_y = h - PAD_Y - battery_h - if tiles { TILES_H } else { 0.0 };
        let ring_area = tiles_y - if tiles { 12.0 } else { 0.0 } - y0;
        let below = edge + 6.0 + 16.0 + if details { 2.0 + 14.0 } else { 0.0 };
        let radius = (cell / 2.0 - 12.0).min((ring_area - edge - below) / 2.0).min(40.0);
        (tiles, details, tiles_y, ring_area, below, radius)
    };
    let (show_tiles, show_details, tiles_y, ring_area, below, radius) = [(true, true), (true, false), (false, true), (false, false)]
        .into_iter()
        .map(|(t, dl)| fit(t, dl))
        .find(|l| l.5 >= MIN_R)
        .unwrap_or_else(|| fit(false, false));
    let radius = radius.max(12.0);
    let tiles_h = TILES_H;
    let block = edge + radius * 2.0 + below;
    let cy = y0 + ((ring_area - block) / 2.0).max(0.0) + edge + radius;
    let gb = |tenths: u16| format!("{}.{}", tenths / 10, tenths % 10);
    for (i, (label, pct, color)) in gauges.iter().enumerate() {
        let cx = PAD_X + cell * (i as f32 + 0.5);
        let stroke = (radius * 0.17).clamp(4.0, 8.0);
        p.arc(cx, cy, radius, 1.0, white(0.15), stroke);
        p.arc(cx, cy, radius, *pct as f32 / 100.0, c(*color, 1.0), stroke);
        let big = (radius * 0.42).clamp(9.0, 18.0);
        p.text(&format!("{pct}%"), rect(cx - radius, cy - big * 0.8, radius * 2.0, big * 1.6), big, 600, 0, white(1.0));
        p.text(label, rect(cx - cell / 2.0, cy + radius + edge + 6.0, cell, 16.0), 12.0, 600, 0, white(0.92));
        if !show_details {
            continue;
        }
        let detail = match *label {
            "CPU" if s.cores > 0 => format!("{} cores", s.cores),
            "RAM" if s.ram_total > 0 => format!("{} / {} GB", gb(s.ram_used), gb(s.ram_total)),
            "GPU" => "3D engine".to_string(),
            "Disk" if s.disk_total > 0 => format!("{} GB free", s.disk_free),
            _ => String::new(),
        };
        p.text(&detail, rect(cx - cell / 2.0, cy + radius + edge + 24.0, cell, 14.0), 10.5, 400, 0, white(0.65));
    }

    // Tiles: how long the laptop has been on, when it started, what's running.
    let up = s.uptime_min;
    let uptime = match (up / 1440, up / 60 % 24, up % 60) {
        (0, 0, m) => format!("{m}m"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, h, m) => format!("{d}d {h}h {m}m"),
    };
    let started = match s.boot {
        Some((dow, day, hour, min)) => {
            let h12 = match hour % 12 {
                0 => 12,
                x => x,
            };
            let ampm = if hour < 12 { "AM" } else { "PM" };
            if day == d.now.wDay && up < 1440 {
                format!("{h12}:{min:02} {ampm}")
            } else {
                format!("{} {h12}:{min:02} {ampm}", &DAYS_LONG[dow as usize % 7][..3])
            }
        }
        None => "-".to_string(),
    };
    let tiles = [("Uptime", uptime), ("Started", started), ("Processes", s.processes.to_string())];
    let gap = 8.0;
    let tw = (inner - gap * 2.0) / 3.0;
    for (i, (name, value)) in tiles.iter().enumerate().filter(|_| show_tiles) {
        let r = rect(PAD_X + i as f32 * (tw + gap), tiles_y, tw, tiles_h);
        p.fill(r, 10.0, white(0.08));
        p.text(name, rect(r.left + 10.0, tiles_y + 6.0, tw - 20.0, 14.0), 10.5, 400, -1, white(0.65));
        p.text(value, rect(r.left + 10.0, tiles_y + 21.0, tw - 20.0, 20.0), 13.5, 600, -1, white(1.0));
    }

    if let Some((pct, charging)) = d.battery {
        let by = h - PAD_Y - 30.0;
        p.text(&format!("Battery {pct}%"), rect(PAD_X, by - 2.0, 160.0, 18.0), 12.0, 600, -1, white(1.0));
        let state = if charging {
            if pct >= 100 { "Fully charged".to_string() } else { "Charging".to_string() }
        } else {
            match s.battery_left_min {
                Some(m) if m >= 60 => format!("{}h {}m left", m / 60, m % 60),
                Some(m) => format!("{m}m left"),
                None => "On battery".to_string(),
            }
        };
        p.text(&state, rect(w - PAD_X - 160.0, by - 2.0, 160.0, 18.0), 11.0, 400, 1, white(0.8));
        let color = if charging || pct > 20 { GREEN } else if pct > 10 { ORANGE } else { (255, 120, 120) };
        let bar = rect(PAD_X, by + 22.0, inner, 8.0);
        p.fill(bar, 4.0, white(0.15));
        p.fill(rect(bar.left, bar.top, (inner * pct as f32 / 100.0).max(8.0), 8.0), 4.0, c(color, 1.0));
    }
}

fn github(p: &mut Painter, w: f32, h: f32, d: &mut HomeData) {
    use crate::github::{Checks, GitHub, Review};
    const RED: (u8, u8, u8) = (255, 120, 120);
    let inner = w - 2.0 * PAD_X;
    let bottom = h - PAD_Y;
    let line = |p: &mut Painter, text: &str, y: f32, size: f32, weight: i32, color: D2D1_COLOR_F| {
        p.text(text, rect(PAD_X, y, inner, size + 6.0), size, weight, -1, color);
    };
    match &d.github {
        GitHub::Checking => {
            let y = header(p, w, "GitHub", "");
            line(p, "Looking for your GitHub sign-in…", y, 12.0, 400, white(0.75));
        }
        GitHub::Starting => {
            let y = header(p, w, "GitHub", "");
            line(p, "Getting a sign-in code…", y, 12.0, 400, white(0.75));
        }
        GitHub::SignedOut { note } => {
            let mut y = header(p, w, "GitHub", "Not connected");
            if !note.is_empty() {
                line(p, note, y, 12.0, 500, c(ORANGE, 1.0));
                y += 22.0;
            }
            if crate::github::CLIENT_ID.is_empty() {
                // Sign-in with a code isn't set up: the GitHub CLI is the way in.
                line(p, "Sign in to the GitHub CLI to connect:", y, 12.0, 400, white(0.8));
                line(p, "gh auth login", y + 20.0, 12.5, 600, white(1.0));
            } else {
                line(p, "Your pull requests, checks and reviews.", y, 12.0, 400, white(0.8));
                button(p, PAD_X, (y + 26.0).min(bottom - 28.0), 110.0, "Connect", Action::GitHubConnect);
            }
        }
        GitHub::Code { user_code, .. } => {
            let y = header(p, w, "GitHub", "Enter this code on GitHub");
            line(p, user_code, y, 26.0, 700, white(1.0));
            line(p, "Copied. The page is open in your browser.", y + 36.0, 11.0, 400, white(0.72));
            let by = (y + 60.0).min(bottom - 28.0);
            button(p, PAD_X, by, 100.0, "Open page", Action::GitHubOpenCode);
            button(p, PAD_X + 108.0, by, 80.0, "Cancel", Action::GitHubCancel);
        }
        GitHub::Connected { via_cli, prs, note } => {
            let who = prs.as_ref().map(|x| x.login.as_str()).filter(|l| !l.is_empty());
            let sub = match (who, via_cli) {
                (Some(l), true) => format!("@{l} · via GitHub CLI"),
                (Some(l), false) => format!("@{l}"),
                (None, true) => "via GitHub CLI".to_string(),
                (None, false) => String::new(),
            };
            let mut y = header(p, w, "GitHub", &sub);
            if !via_cli {
                corner_link(p, w, PAD_Y, "Disconnect", Action::GitHubDisconnect);
            } else if !crate::github::CLIENT_ID.is_empty() {
                // Borrowing the GitHub CLI's sign-in: Glasshaven can have its own instead.
                corner_link(p, w, PAD_Y, "Sign in", Action::GitHubConnect);
            }
            if !note.is_empty() {
                line(p, note, y, 11.0, 500, c(ORANGE, 1.0));
                y += 20.0;
            }
            let Some(prs) = prs else {
                line(p, "Getting your pull requests…", y, 12.0, 400, white(0.75));
                return;
            };
            // Waiting on you first, then your own.
            let rows: Vec<(&crate::github::Pr, bool)> =
                prs.to_review.iter().map(|r| (r, true)).chain(prs.mine.iter().map(|r| (r, false))).collect();
            if rows.is_empty() {
                line(p, "No open pull requests", y, 13.0, 500, white(1.0));
                line(p, "Nothing is waiting on your review.", y + 20.0, 11.5, 400, white(0.72));
                return;
            }
            let total = (prs.review_total + prs.mine_total).max(rows.len() as u64) as usize;
            let row_h = 38.0;
            let room = bottom - y;
            let shown = if total as f32 * row_h <= room { total } else { ((room - 18.0) / row_h).floor().max(0.0) as usize };
            let shown = shown.min(rows.len());
            for (pr, review) in rows.iter().take(shown) {
                let dot = if *review {
                    c(BLUE, 1.0)
                } else {
                    match pr.checks {
                        Checks::Passing => c(GREEN, 1.0),
                        Checks::Failing => c(RED, 1.0),
                        Checks::Running => c(ORANGE, 1.0),
                        Checks::None => white(0.4),
                    }
                };
                p.dot(PAD_X + 4.0, y + 9.0, 4.0, dot);
                p.text(&pr.title, rect(PAD_X + 16.0, y, inner - 16.0, 18.0), 12.5, 500, -1, white(1.0));
                let mut parts = vec![format!("{} #{}", pr.repo, pr.number)];
                if *review {
                    parts.push(if pr.author.is_empty() { "Review asked".into() } else { format!("Review for {}", pr.author) });
                } else {
                    if pr.draft {
                        parts.push("Draft".into());
                    }
                    match pr.checks {
                        Checks::Passing => parts.push("Checks pass".into()),
                        Checks::Failing => parts.push("Checks fail".into()),
                        Checks::Running => parts.push("Checks running".into()),
                        Checks::None => {}
                    }
                    match pr.review {
                        Review::Approved => parts.push("Approved".into()),
                        Review::ChangesRequested => parts.push("Changes asked".into()),
                        Review::Waiting => parts.push("Needs review".into()),
                        Review::None => {}
                    }
                }
                p.text(&parts.join(" · "), rect(PAD_X + 16.0, y + 17.0, inner - 16.0, 16.0), 11.0, 400, -1, white(0.72));
                p.hit(rect(PAD_X - 6.0, y - 2.0, inner + 12.0, row_h - 2.0), Action::Open(pr.url.clone()));
                y += row_h;
            }
            if total > shown {
                let r = rect(PAD_X + 16.0, y, inner - 16.0, 16.0);
                p.text(&format!("+{} more on GitHub", total - shown), r, 11.5, 500, -1, white(0.75));
                p.hit(r, Action::Open("https://github.com/pulls".into()));
            }
        }
    }
}

fn games(p: &mut Painter, w: f32, h: f32, d: &mut HomeData) {
    let y0 = header(p, w, "Games", "Your Steam library, found automatically · click to play");
    button(p, w - PAD_X - 64.0, PAD_Y, 64.0, "Spin", Action::Spin);
    if d.games.is_empty() {
        p.text("No installed Steam games found", rect(PAD_X, y0 + 10.0, w - 2.0 * PAD_X, 20.0), 12.0, 400, -1, white(0.75));
        return;
    }
    let name_h = 18.0;
    let cover_h = h - y0 - PAD_Y - name_h - 4.0;
    let cover_w = cover_h * 2.0 / 3.0;
    let gap = 12.0;
    let fits = (((w - 2.0 * PAD_X + gap) / (cover_w + gap)).floor() as usize).max(1);
    let s = p.dpi_scale();
    for (i, game) in d.games.iter().take(fits).enumerate() {
        let x = PAD_X + i as f32 * (cover_w + gap);
        let r = rect(x, y0, cover_w, cover_h);
        let key = game.appid.clone();
        let bmp = d
            .covers
            .entry(key)
            .or_insert_with(|| {
                game.cover
                    .as_ref()
                    .and_then(|path| p.gfx.load_image(path, (cover_w * s) as u32, (cover_h * s) as u32))
            })
            .clone();
        match bmp {
            Some(b) => p.image(&b, r, 1.0),
            None => {
                p.fill(r, 10.0, white(0.12));
                p.text(&game.name, rect(x + 6.0, y0, cover_w - 12.0, cover_h), 11.0, 600, 0, white(0.9));
            }
        }
        if d.picked_game == Some(i) {
            p.outline(r, 6.0, c(ORANGE, 1.0), 3.0);
        }
        p.text(&game.name, rect(x, y0 + cover_h + 4.0, cover_w, name_h), 11.0, 400, -1, white(0.95));
        p.hit(rect(x, y0, cover_w, cover_h + name_h + 4.0), Action::PlayGame(game.appid.clone()));
        d.games_shown = i + 1;
    }
}

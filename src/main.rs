//! Homebase: a replacement taskbar (dock) for every monitor.
//!
//! Recovery if anything goes wrong and the Windows taskbar stays hidden:
//!   * run `homebase --restore`, or
//!   * press Ctrl+Alt+Shift+Q while Homebase is running, or
//!   * restart "Windows Explorer" from Task Manager (Ctrl+Shift+Esc).

// No console window: Homebase starts at sign-in and runs in the background.
// (Output still shows when it is redirected, e.g. `homebase > log.txt`.)
#![windows_subsystem = "windows"]

mod apps;
mod audio;
mod calendar;
mod cards;
mod claude_status;
mod desktop_items;
mod dock;
mod gfx;
mod github;
mod glass;
mod home;
mod island;
mod http;
mod keyhook;
mod launcher;
mod media;
mod previews;
mod status;
mod steam;
mod store;
mod startapps;
mod sysmon;
mod taskbar;
mod weather;
mod wheel;

use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Mutex;

use windows::core::{w, Result};
use windows::Win32::Foundation::{BOOL, ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, RECT, TRUE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, EnumDisplayMonitors, GetMonitorInfoW, InvalidateRect, HDC, HMONITOR, MONITORINFO, PAINTSTRUCT,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Console::SetConsoleCtrlHandler;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, ReleaseCapture, SendInput, SetCapture, TrackMouseEvent, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYBD_EVENT_FLAGS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, TME_LEAVE, TRACKMOUSEEVENT, VIRTUAL_KEY, VK_B,
    VK_A, VK_ESCAPE, VK_LWIN, VK_RETURN,
};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Shell::{ABN_FULLSCREENAPP, ABN_POSCHANGED};
use windows::Win32::UI::WindowsAndMessaging::*;

use dock::{Dock, Hit};
use gfx::Gfx;
use status::Status;

const WM_APP_REFRESH: u32 = WM_APP + 10;
const WM_APP_FOREGROUND: u32 = WM_APP + 11;
const TIMER_CLOCK: usize = 1;
const TIMER_REBUILD: usize = 2;
const TIMER_END_PEEK: usize = 3;
const TIMER_ENFORCE_HIDDEN: usize = 4;
const TIMER_SYSTEM: usize = 5;
const TIMER_WEATHER: usize = 6;
const TIMER_CONFIG: usize = 7;
const TIMER_STEAM: usize = 8;
const TIMER_DESKTOP: usize = 9;
const TIMER_OPEN_OVERFLOW: usize = 10;
const WM_APP_WEATHER: u32 = WM_APP + 12;
const WM_APP_DESKTOP: u32 = WM_APP + 13;
const WM_APP_LAUNCHER: u32 = WM_APP + 14;
const WM_APP_APPS: u32 = WM_APP + 15;
const TIMER_ANIM: usize = 21;
const TIMER_ISLAND_CLOSE: usize = 22;
const TIMER_COVER: usize = 23;
const TIMER_ALERT: usize = 24;
/// The island opens only once the mouse has rested on it a moment.
const TIMER_ISLAND_OPEN: usize = 25;
const WM_APP_MEDIA: u32 = WM_APP + 20;
/// Energy Saver turned on or off: repaint every glass window.
const WM_APP_POWER: u32 = WM_APP + 21;
const TIMER_DISARM: usize = 20; // launcher; kept apart from the dock timers
/// Game mode: looks every half second whether the full-screen app is still in front.
const TIMER_GAME: usize = 40;
/// Display changes came in a burst: fires once they have stopped for a while.
const TIMER_DISPLAY_CALM: usize = 41;
/// Win tapped over a game: open the launcher once the game has had a moment to step aside.
const TIMER_GAME_LAUNCHER: usize = 42;
/// How long nothing full-screen must be in front before game mode ends. Longer than
/// a game's screen-mode switch, so the dock never pops up in the middle of one.
const GAME_SETTLE_MS: u128 = 2500;
/// This many display changes within DISPLAY_WINDOW_MS is a burst (a game flipping modes).
const DISPLAY_BURST: usize = 3;
const DISPLAY_WINDOW_MS: u128 = 10_000;
/// A burst is over once no display change came for this long.
const DISPLAY_CALM_MS: u32 = 4000;
/// A finished weather fetch, handed from its thread to the window.
static WEATHER: Mutex<Option<weather::WeatherState>> = Mutex::new(None);
/// A finished calendar fetch, with the round it belongs to (older rounds are dropped).
static CALENDAR: Mutex<Option<(u32, calendar::CalState)>> = Mutex::new(None);
static CALENDAR_ROUND: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
const WM_APP_CALENDAR: u32 = WM_APP + 60;
/// Calendar feeds are fetched again every 15 minutes.
const TIMER_CALENDAR: usize = 60;
/// One quick retry after a calendar could not be read (no internet yet after waking up).
const TIMER_CALENDAR_RETRY: usize = 61;
/// News from the GitHub threads (a sign-in code, a token, pull requests).
static GITHUB: Mutex<Vec<github::Event>> = Mutex::new(Vec::new());
/// Bumped to stop a sign-in that is waiting for its code (cancelled or restarted).
static GITHUB_SIGN_IN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// The token from signing in with a code (None = use the GitHub CLI's, if any).
/// Only ever kept in memory and in the encrypted file; never logged.
static GITHUB_TOKEN: Mutex<Option<String>> = Mutex::new(None);
const WM_APP_GITHUB: u32 = WM_APP + 70;
/// Pull requests are fetched again every 5 minutes.
const TIMER_GITHUB: usize = 70;
/// Watches the mouse while a dock app's window previews may open or are open.
const TIMER_PREVIEW: usize = 95;
/// How long the mouse rests on an icon before its previews open.
const PREVIEW_DELAY_MS: u128 = 400;
/// How long the previews stay after the mouse leaves the icon and the popup.
const PREVIEW_LINGER_MS: u128 = 300;
const HOTKEY_QUIT: i32 = 1;

static CONTROLLER: AtomicIsize = AtomicIsize::new(0);
/// Counts animation frames for the music bars.
static MUSIC_FRAME: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

struct App {
    hinst: HINSTANCE,
    gfx: Gfx,
    docks: Vec<Dock>,
    groups: Vec<apps::AppGroup>,
    order: Vec<(String, isize)>,
    status: Status,
    peeking: bool,
    peek_return_to: HWND,
    /// Win+B tries left before the ^ button gives up on opening the tray popup.
    overflow_tries: u8,
    /// Whether quick settings is in front, and when it last went away.
    quick_settings_open: bool,
    quick_settings_closed_at: Option<std::time::Instant>,
    shellhook_msg: u32,
    taskbar_created_msg: u32,
    hooks: Vec<HWINEVENTHOOK>,
    home: Option<home::Home>,
    data: cards::HomeData,
    sysmon: sysmon::SysMon,
    city: String,
    launcher: Option<launcher::Launcher>,
    /// Set while the real taskbar is temporarily back.
    classic: Option<Classic>,
    island: Option<island::Island>,
    media_tx: Option<std::sync::mpsc::Sender<media::Command>>,
    claude: claude_status::Claude,
    watch: Watch,
    /// Game mode: set while a full-screen game or video is in front; holds the last
    /// moment one was seen. Homebase then hides and stands completely still.
    game: Option<std::time::Instant>,
    /// A rebuild was asked for while standing still; it runs once, afterwards.
    rebuild_pending: bool,
    /// When the recent display changes came (to spot a burst).
    display_changes: Vec<std::time::Instant>,
    /// Display changes came in a burst: stand still until they stop.
    display_storm: bool,
    /// Live pictures of a dock app's windows, above its icon (made on first use).
    previews: Option<previews::Previews>,
    /// The dock app the mouse rests on and since when; no time = clicked, so
    /// its previews wait until the mouse leaves it.
    preview_hover: Option<((String, isize), Option<std::time::Instant>)>,
    /// When the mouse was last on the hovered icon or the previews.
    preview_inside: std::time::Instant,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn main() {
    let arg = std::env::args().nth(1).unwrap_or_default();
    match arg.as_str() {
        "--restore" => {
            taskbar::restore();
            println!("Windows taskbar restored.");
            return;
        }
        "--quit" => {
            // Ask a running dock to close itself (and put the taskbar back).
            unsafe {
                if let Ok(h) = FindWindowW(w!("HomebaseWindow"), w!("Homebase")) {
                    let _ = PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0));
                    println!("Asked Glasshaven to quit.");
                } else {
                    println!("Glasshaven is not running.");
                }
            }
            return;
        }
        "--probe" => return probe(),
        _ => {}
    }
    if let Err(e) = run() {
        taskbar::restore();
        eprintln!("Glasshaven stopped: {e}");
    }
}

fn run() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;

        let _mutex = CreateMutexW(None, true, w!("Local\\HomebaseDockSingleInstance"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            println!("Glasshaven is already running.");
            return Ok(());
        }

        // Whatever happens from here on, put the real taskbar back.
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            taskbar::restore();
            default_hook(info);
        }));
        let _ = SetConsoleCtrlHandler(Some(on_console_close), true);

        taskbar::save_original_state();
        taskbar::set_autohide(true); // frees the strip the old taskbar reserved
        taskbar::hide_all();

        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("HomebaseWindow");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        // An invisible top-level window that receives system-wide notices
        // (Explorer restarting, monitors changing, the kill-switch hotkey).
        let controller = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            w!("Homebase"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )?;
        CONTROLLER.store(controller.0 as isize, Ordering::SeqCst);

        let _ = RegisterShellHookWindow(controller);
        let _ = RegisterHotKey(controller, HOTKEY_QUIT, MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, 'Q' as u32);
        let hooks = vec![
            SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, Some(on_win_event), 0, 0, WINEVENT_OUTOFCONTEXT),
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(on_win_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            ),
            // Maximizing, resizing or moving a window can cover or uncover the home screen.
            SetWinEventHook(
                windows::Win32::UI::WindowsAndMessaging::EVENT_OBJECT_LOCATIONCHANGE,
                windows::Win32::UI::WindowsAndMessaging::EVENT_OBJECT_LOCATIONCHANGE,
                None,
                Some(on_win_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            ),
            // Minimizing or restoring a window can uncover or cover the home screen.
            SetWinEventHook(
                EVENT_SYSTEM_MINIMIZESTART,
                EVENT_SYSTEM_MINIMIZEEND,
                None,
                Some(on_win_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            ),
        ];

        let app = App {
            hinst,
            gfx: Gfx::new()?,
            docks: Vec::new(),
            groups: Vec::new(),
            order: Vec::new(),
            status: Status::now(),
            peeking: false,
            peek_return_to: HWND::default(),
            overflow_tries: 0,
            quick_settings_open: false,
            quick_settings_closed_at: None,
            shellhook_msg: RegisterWindowMessageW(w!("SHELLHOOK")),
            taskbar_created_msg: RegisterWindowMessageW(w!("TaskbarCreated")),
            hooks,
            home: None,
            data: cards::HomeData::new(),
            sysmon: sysmon::SysMon::new(),
            city: String::new(),
            launcher: None,
            classic: None,
            island: None,
            media_tx: None,
            claude: Default::default(),
            watch: Watch::default(),
            game: None,
            rebuild_pending: false,
            display_changes: Vec::new(),
            display_storm: false,
            previews: None,
            preview_hover: None,
            preview_inside: std::time::Instant::now(),
        };
        APP.with(|a| *a.borrow_mut() = Some(app));
        with_app(|app| {
            app.build_docks();
            app.build_home();
            app.refresh_apps();
            app.load_card_data();
            match launcher::Launcher::create(hinst, class) {
                Ok(l) => app.launcher = Some(l),
                Err(e) => eprintln!("could not create the launcher: {e}"),
            }
            let (_, work) = taskbar::primary_work_area();
            let dpi = {
                let m = windows::Win32::Graphics::Gdi::MonitorFromPoint(Default::default(), windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTOPRIMARY);
                let (mut dx, mut dy) = (96, 96);
                let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
                dx
            };
            match island::Island::create(hinst, class, work, dpi) {
                Ok(i) => app.island = Some(i),
                Err(e) => eprintln!("could not create the island: {e}"),
            }
            app.media_tx = Some(media::start(|| unsafe {
                let controller = HWND(CONTROLLER.load(Ordering::SeqCst) as _);
                let _ = PostMessageW(controller, WM_APP_MEDIA, WPARAM(0), LPARAM(0));
            }));
            app.update_island();
        });
        keyhook::start(controller, WM_APP_LAUNCHER);
        wheel::start();
        glass::watch_power(controller, WM_APP_POWER);
        load_apps();
        SetTimer(controller, TIMER_CLOCK, Status::ms_to_next_minute(), None);
        SetTimer(controller, TIMER_SYSTEM, 3000, None);
        SetTimer(controller, TIMER_WEATHER, 30 * 60 * 1000, None);
        SetTimer(controller, TIMER_CONFIG, 10_000, None);
        SetTimer(controller, TIMER_STEAM, 30 * 60 * 1000, None);
        SetTimer(controller, TIMER_CALENDAR, 15 * 60 * 1000, None);
        SetTimer(controller, TIMER_GITHUB, 5 * 60 * 1000, None);
        watch_desktop();

        println!("Glasshaven dock running. Quit: Ctrl+Alt+Shift+Q (or Ctrl+C here). Recover: homebase --restore");

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Release every drawing object now, while Direct2D and WIC are still
        // loaded. Left to process exit, they were freed after their DLLs went
        // away, which crashed the process on the way out.
        if let Some(mut app) = APP.with(|a| a.borrow_mut().take()) {
            app.shutdown();
            drop(app);
        }
        taskbar::restore();
        audio::release();
        home::release_targets();
        status::release();
        windows::Win32::System::Com::CoUninitialize();
        println!("Glasshaven stopped; Windows taskbar restored.");
        std::process::exit(0);
    }
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| match a.try_borrow_mut() {
        Ok(mut guard) => guard.as_mut().map(f),
        Err(_) => None,
    })
}

impl App {
    fn controller(&self) -> HWND {
        HWND(CONTROLLER.load(Ordering::SeqCst) as _)
    }

    fn build_docks(&mut self) {
        self.hide_previews();
        for d in &mut self.docks {
            d.destroy();
        }
        self.docks.clear();
        let mut monitors: Vec<(HMONITOR, RECT)> = Vec::new();
        unsafe {
            let _ = EnumDisplayMonitors(HDC::default(), None, Some(collect_monitor), LPARAM(&mut monitors as *mut _ as isize));
        }
        let class = w!("HomebaseWindow");
        for (mon, rect) in monitors {
            let mut dpi_x = 96;
            let mut dpi_y = 96;
            unsafe {
                let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
            }
            match Dock::create(class, self.hinst, mon, rect, dpi_x) {
                Ok(d) => self.docks.push(d),
                Err(e) => eprintln!("could not create a dock: {e}"),
            }
        }
        self.invalidate();
    }

    fn refresh_apps(&mut self) {
        self.groups = apps::enumerate(&mut self.order);
        let exes: Vec<String> = self.groups.iter().map(|g| g.exe.clone()).collect();

        for d in &mut self.docks {
            d.forget_bitmaps_except(&exes);
            d.update_layout(&self.groups, &self.status);
        }
        self.invalidate();
        self.sync_previews();
    }

    /// The app list changed: keep the open previews in step (only when its
    /// windows really changed, since showing our own window fires the hooks too).
    fn sync_previews(&mut self) {
        let Some(key) = self.previews.as_ref().and_then(|p| p.key.clone()) else { return };
        let shown = self.previews.as_ref().map(|p| p.windows()).unwrap_or_default();
        match self.groups.iter().position(|g| g.key() == key) {
            Some(i) if !self.groups[i].windows.is_empty() => {
                let mut now = self.groups[i].windows.clone();
                let mut was = shown;
                now.sort_by_key(|h| h.0 as isize);
                was.sort_by_key(|h| h.0 as isize);
                if now != was {
                    self.show_previews(i);
                }
            }
            _ => self.hide_previews(),
        }
    }

    fn hide_previews(&mut self) {
        if let Some(p) = self.previews.as_mut() {
            p.hide();
        }
    }

    /// Opens (or switches) the previews to dock app `i`.
    fn show_previews(&mut self, i: usize) {
        let Some(group) = self.groups.get(i) else { return };
        let Some(d) = self.docks.iter().find(|d| d.monitor == group.monitor) else { return };
        let Some(slot) = d.app_slot_rect(i) else { return };
        let (mon, dpi) = (monitor_rect(d.monitor), d.dpi);
        if self.previews.is_none() {
            match previews::Previews::create(self.hinst, w!("HomebaseWindow")) {
                Ok(p) => self.previews = Some(p),
                Err(_) => return,
            }
        }
        if let Some(p) = self.previews.as_mut() {
            p.show(group, slot, mon, dpi);
        }
    }

    /// The mouse moved onto a dock app: start watching it for previews.
    fn watch_previews(&self) {
        unsafe {
            SetTimer(self.controller(), TIMER_PREVIEW, 50, None);
        }
    }

    /// TIMER_PREVIEW: opens the previews once the mouse rests on a dock app,
    /// switches them as it slides along the dock, and closes
    /// them a moment after it leaves both the icon and the previews.
    fn preview_tick(&mut self) {
        let now = std::time::Instant::now();
        let stop = |app: &mut App| unsafe {
            let _ = KillTimer(app.controller(), TIMER_PREVIEW);
        };
        if self.standing_still() || self.classic.is_some() || self.launcher.as_ref().is_some_and(|l| l.visible) {
            self.hide_previews();
            self.preview_hover = None;
            stop(self);
            return;
        }
        let mut pt = windows::Win32::Foundation::POINT::default();
        let under = unsafe {
            let _ = GetCursorPos(&mut pt);
            WindowFromPoint(pt)
        };
        let shown = self.previews.as_ref().is_some_and(|p| p.is_shown());
        if shown && self.previews.as_ref().is_some_and(|p| p.hwnd == under) {
            self.preview_inside = now;
            return;
        }
        // Which dock app is under the mouse, if any.
        let over = self.docks.iter().find(|d| d.owns(under) && unsafe { IsWindowVisible(under) }.as_bool()).and_then(|d| {
            (0..self.groups.len()).find(|&i| {
                d.app_slot_rect(i).is_some_and(|r| pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom)
            })
        });
        match over {
            Some(i) => {
                let key = self.groups[i].key();
                let since = match &self.preview_hover {
                    Some((k, since)) if *k == key => *since,
                    _ => Some(now),
                };
                self.preview_hover = Some((key.clone(), since));
                if since.is_none() {
                    // Just clicked: no previews for this icon until the mouse leaves it.
                    if shown && now.duration_since(self.preview_inside).as_millis() >= PREVIEW_LINGER_MS {
                        self.hide_previews();
                    }
                    return;
                }
                self.preview_inside = now;
                let showing_this = self.previews.as_ref().and_then(|p| p.key.clone()) == Some(key);
                if shown && !showing_this {
                    self.show_previews(i); // sliding along the dock: switch at once
                } else if !shown && since.is_some_and(|t| now.duration_since(t).as_millis() >= PREVIEW_DELAY_MS) {
                    self.show_previews(i);
                }
            }
            None => {
                self.preview_hover = None;
                if !shown {
                    stop(self);
                } else if now.duration_since(self.preview_inside).as_millis() >= PREVIEW_LINGER_MS {
                    self.hide_previews();
                    stop(self);
                }
            }
        }
    }

    fn invalidate(&self) {
        for d in &self.docks {
            d.invalidate();
        }
    }

    fn dock_index(&self, hwnd: HWND) -> Option<usize> {
        self.docks.iter().position(|d| d.owns(hwnd))
    }

    /// (Re)creates the home-screen cards on the main monitor, below the dock.
    fn build_home(&mut self) {
        if let Some(mut old) = self.home.take() {
            old.destroy();
        }
        self.home = Some(home::Home::build(self.hinst, w!("HomebaseWindow")));
    }

    fn invalidate_card(&self, kind: cards::CardKind) {
        if let Some(c) = self.home.as_ref().and_then(|h| h.card_of(kind)) {
            unsafe {
                let _ = InvalidateRect(c.hwnd, None, false);
            }
        }
    }

    /// First fill of every card's data; slow parts (weather) run on a thread.
    /// Colour or monotone app icons, as config.json says. On a change, every
    /// cached icon is dropped (not kept beside the new ones) and redrawn.
    fn apply_icon_style(&mut self, config: &store::Config) {
        if gfx::set_icon_style(config.monotone_icons(), config.icon_tint()) {
            self.gfx.forget_all_icons();
            for d in &mut self.docks {
                d.forget_bitmaps_except(&[]);
            }
            self.invalidate();
            self.invalidate_card(cards::CardKind::Desktop);
        }
    }

    /// Re-measures the wallpaper if it changed; on a light one the glass gets a
    /// thicker wash. Repaints every glass window through the Energy Saver path.
    fn refresh_backdrop(&mut self) {
        if self.gfx.refresh_backdrop() {
            unsafe {
                let _ = PostMessageW(HWND(CONTROLLER.load(Ordering::SeqCst) as _), WM_APP_POWER, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn load_card_data(&mut self) {
        self.data.desktop = desktop_items::list();
        self.data.games = steam::games();
        self.sample_system();
        let config = store::Config::load();
        self.apply_icon_style(&config);
        self.refresh_backdrop();
        self.city = config.city.clone();
        self.data.cal_links = config.calendars.clone();
        start_calendar(config.calendars.clone());
        start_weather(config);
        if let Ok(mut g) = GITHUB_TOKEN.lock() {
            *g = github::load_token();
        }
        start_github_fetch();
    }

    fn sample_system(&mut self) {
        let sys = self.sysmon.sample();
        let st = Status::now();
        let battery = st.battery.map(|b| (b, st.charging));
        let changed = sys != self.data.sys || battery != self.data.battery;
        if changed {
            self.data.sys = sys;
            self.data.battery = battery;
            self.invalidate_card(cards::CardKind::System);
        }
        self.check_alerts(&st);
        // Safety net for the old taskbar: Windows sometimes brings it back (or turns
        // auto-hide off) without an event the hook sees, e.g. after sleep or a
        // settings change. Every 3 seconds, put it back the way Homebase needs it.
        if !self.peeking
            && self.classic.is_none()
            && !self.display_storm
            && !self.quick_settings_open
            && !taskbar::PEEKING.load(Ordering::SeqCst)
        {
            taskbar::enforce_in_background();
        }
        // The dock's Wi-Fi, volume and battery follow along every 3 seconds.
        if st != self.status {
            self.status = st;
            for d in &mut self.docks {
                d.update_layout(&self.groups, &self.status);
            }
            self.invalidate();
        }
        if changed || self.island.as_ref().is_some_and(|i| i.open) {
            if let Some(i) = &self.island {
                unsafe {
                    let _ = InvalidateRect(i.hwnd, None, false);
                }
            }
        }
        self.update_island();
        home::prune_targets();
    }

    /// The windows of the dock app under this point, if there is one.
    fn app_windows_at(&mut self, hwnd: HWND, lparam: LPARAM) -> Option<Vec<HWND>> {
        let index = self.dock_index(hwnd)?;
        let (x, y) = xy(lparam);
        match self.docks[index].hit_test(hwnd, x, y) {
            Some(Hit::App(i)) => {
                self.docks[index].pressed = None;
                self.hide_previews();
                if let Some((_, since)) = self.preview_hover.as_mut() {
                    *since = None; // not again until the mouse leaves this icon
                }
                self.groups.get(i).map(|g| g.windows.clone())
            }
            _ => None,
        }
    }

    /// Whether an app covers the home screen. None = one of Homebase's own
    /// windows is in front (the launcher, a card): keep things as they are.
    /// Hides a dock while the window in front really fills its whole monitor (a game,
    /// a video), and brings it back after. The island steps aside with it.
    ///
    /// Game mode: while a full-screen game is in front, every dock and the island
    /// hide, nothing is rebuilt or moved, and Win goes to Windows. Games at their own
    /// resolution switch the screen mode on the way in and out; rebuilding (new
    /// always-on-top windows) in the middle of that knocked them out of full screen,
    /// which switched the mode again, over and over. It ends only once nothing
    /// full-screen has been in front for GAME_SETTLE_MS.
    fn check_fullscreen(&mut self) {
        let controller = self.controller();
        let fg = unsafe { GetForegroundWindow() };
        if game_in_front(fg) {
            if self.game.is_none() {
                eprintln!("game mode on: a full-screen app is in front, Glasshaven stands still");
                keyhook::GAME.store(true, Ordering::SeqCst);
                self.hide_previews();
                self.preview_hover = None;
                unsafe {
                    let _ = KillTimer(controller, TIMER_PREVIEW);
                }
                if let Some(l) = self.launcher.as_mut() {
                    if l.visible {
                        l.hide();
                    }
                }
                unsafe {
                    SetTimer(controller, TIMER_GAME, 500, None);
                }
            }
            self.game = Some(std::time::Instant::now());
        } else if self.game.is_some_and(|t| t.elapsed().as_millis() >= GAME_SETTLE_MS) {
            self.end_game_mode();
        }
        self.sync_dock_visibility();
    }

    fn end_game_mode(&mut self) {
        eprintln!("game mode off");
        self.game = None;
        keyhook::GAME.store(false, Ordering::SeqCst);
        unsafe {
            let _ = KillTimer(self.controller(), TIMER_GAME);
        }
        self.run_pending_rebuild();
    }

    /// Win tapped over a game, a moment later (TIMER_GAME_LAUNCHER): the launcher
    /// takes the front, which sends the game aside, and the dock comes back with it.
    fn launcher_from_game(&mut self) {
        if !self.launcher.as_ref().is_some_and(|l| l.visible) {
            self.toggle_launcher();
        }
        if self.game.is_some() {
            self.end_game_mode();
        }
        self.sync_dock_visibility();
    }

    /// Docks (and the island) hide while standing still and come back after.
    fn sync_dock_visibility(&mut self) {
        let hide = self.standing_still();
        let mut changed = false;
        for dock in &mut self.docks {
            if hide != dock.fullscreen_hidden {
                dock.fullscreen_hidden = hide;
                dock.set_visible(!hide);
                changed = true;
            }
        }
        if changed {
            self.update_island();
        }
    }

    /// A game is in front, or the screen mode is changing over and over.
    fn standing_still(&self) -> bool {
        self.game.is_some() || self.display_storm
    }

    /// Rebuilds the docks and cards in `ms`, or once standing still is over.
    fn request_rebuild(&mut self, ms: u32) {
        if self.standing_still() {
            self.rebuild_pending = true;
        } else {
            unsafe {
                SetTimer(self.controller(), TIMER_REBUILD, ms, None);
            }
        }
    }

    fn run_pending_rebuild(&mut self) {
        if self.rebuild_pending && !self.standing_still() {
            self.rebuild_pending = false;
            eprintln!("running the rebuild held back while standing still");
            unsafe {
                SetTimer(self.controller(), TIMER_REBUILD, 300, None);
            }
        }
    }

    /// The screen mode changed. Several in a row (a game switching resolution, or
    /// anything else going wrong) make Homebase hide and wait for them to stop.
    fn display_changed(&mut self) {
        let now = std::time::Instant::now();
        self.display_changes.retain(|t| now.duration_since(*t).as_millis() < DISPLAY_WINDOW_MS);
        self.display_changes.push(now);
        if self.display_changes.len() >= DISPLAY_BURST {
            if !self.display_storm {
                eprintln!("display changed {} times in a row: standing still until it stops", self.display_changes.len());
                self.display_storm = true;
                if let Some(l) = self.launcher.as_mut() {
                    if l.visible {
                        l.hide();
                    }
                }
                self.check_fullscreen(); // hides the docks and island
            }
            unsafe {
                SetTimer(self.controller(), TIMER_DISPLAY_CALM, DISPLAY_CALM_MS, None);
            }
        }
        self.request_rebuild(600);
    }

    fn desktop_covered(&self) -> Option<bool> {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.0.is_null() {
                return Some(false);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(fg, Some(&mut pid));
            if pid == windows::Win32::System::Threading::GetCurrentProcessId() {
                // A card in front (clicked or typing in it): the home screen is in view.
                if self.home.as_ref().is_some_and(|h| h.cards.iter().any(|c| c.hwnd == fg)) {
                    return Some(false);
                }
                return None;
            }
            // A screenshot overlay is up for a moment: keep the island where it is.
            if apps::is_screenshot_overlay(fg) {
                return None;
            }
            let mut buf = [0u16; 64];
            let n = GetClassNameW(fg, &mut buf) as usize;
            let class = String::from_utf16_lossy(&buf[..n]);
            if ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"].contains(&class.as_str()) {
                return Some(false);
            }
            if IsIconic(fg).as_bool() || !IsWindowVisible(fg).as_bool() {
                return Some(false);
            }
            // Full-screen games and videos: stay out of the way.
            let mut r = RECT::default();
            let _ = GetWindowRect(fg, &mut r);
            let mon = windows::Win32::Graphics::Gdi::MonitorFromWindow(fg, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST);
            let m = monitor_rect(mon);
            if r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom {
                return Some(false);
            }
            // Only when the window hides most of the home screen (the cards).
            let (_, work) = taskbar::primary_work_area();
            let ix = (r.right.min(work.right) - r.left.max(work.left)).max(0) as i64;
            let iy = (r.bottom.min(work.bottom) - r.top.max(work.top)).max(0) as i64;
            let area = ((work.right - work.left) as i64 * (work.bottom - work.top) as i64).max(1);
            Some(windows::Win32::UI::WindowsAndMessaging::IsZoomed(fg).as_bool() || ix * iy * 10 >= area * 6)
        }
    }

    fn update_island(&mut self) {
        // Sit beside the clock on the main screen's dock (top centre without a dock).
        let primary = unsafe {
            windows::Win32::Graphics::Gdi::MonitorFromPoint(Default::default(), windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTOPRIMARY)
        };
        let dock = self.docks.iter().find(|d| d.monitor == primary);
        // While the dock steps aside for a full-screen app, keep its last spot and hide.
        let suppressed = self.standing_still() || dock.is_some_and(|d| d.fullscreen_hidden);
        let anchor = dock.and_then(|d| d.status_pod_rect());
        if let Some(i) = self.island.as_mut() {
            let anchor = if suppressed { i.anchor } else { anchor };
            if i.anchor != anchor || i.suppressed != suppressed {
                i.anchor = anchor;
                i.suppressed = suppressed;
                i.place();
            }
        }
        let covered = self.desktop_covered();
        if let (Some(i), Some(c)) = (self.island.as_mut(), covered) {
            if i.covered != c {
                i.covered = c;
                i.place();
                unsafe {
                    let _ = InvalidateRect(i.hwnd, None, false);
                }
            }
        }
    }

    fn alert(&mut self, text: String) {
        if let Some(i) = self.island.as_mut() {
            i.show_alert(text);
            unsafe {
                let _ = InvalidateRect(i.hwnd, None, false);
                SetTimer(self.controller(), TIMER_ALERT, 5100, None);
            }
        }
    }

    /// Short news for the island: charger, low battery, a hungry app, Claude.
    fn check_alerts(&mut self, st: &Status) {
        let now = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
        if let (Some(was), Some(pct)) = (self.watch.charging, st.battery) {
            if was != st.charging {
                self.alert(if st.charging { format!("Charging · {pct}%") } else { format!("On battery · {pct}%") });
            }
        }
        if let (Some(before), Some(pct), false) = (self.watch.battery, st.battery, st.charging) {
            for level in [20u8, 10, 5] {
                if before > level && pct <= level {
                    self.alert(format!("Battery low · {pct}%"));
                }
            }
        }
        self.watch.charging = Some(st.charging);
        self.watch.battery = st.battery;

        // Busy for 30 seconds (ten 3-second samples), at most every 10 minutes.
        let sys = self.data.sys;
        self.watch.ram_high = if sys.ram >= 90 { self.watch.ram_high + 1 } else { 0 };
        self.watch.cpu_high = if sys.cpu >= 90 { self.watch.cpu_high + 1 } else { 0 };
        if self.watch.ram_high == 10 && now.saturating_sub(self.watch.ram_alert_at) > 600_000 {
            self.watch.ram_alert_at = now;
            let who = claude_status::biggest_app().map(|n| format!(" · {n} uses the most")).unwrap_or_default();
            self.alert(format!("Memory at {}%{who}", sys.ram));
        }
        if self.watch.cpu_high == 10 && now.saturating_sub(self.watch.cpu_alert_at) > 600_000 {
            self.watch.cpu_alert_at = now;
            self.alert(format!("Processor at {}% for 30 seconds", sys.cpu));
        }

        // Claude: per session, only on a change.
        let sessions = claude_status::sessions();
        if self.watch.claude_seen {
            for (pid, state) in &sessions {
                let before = self.watch.claude.get(pid).copied();
                match (before, state) {
                    (Some(claude_status::State::Working), claude_status::State::Idle) => self.alert("Claude finished".into()),
                    (b, claude_status::State::NeedsYou) if b != Some(claude_status::State::NeedsYou) => {
                        self.alert("Claude needs you".into())
                    }
                    _ => {}
                }
            }
        }
        self.watch.claude_seen = true;
        let summary = claude_status::summary(&sessions);
        self.watch.claude = sessions;
        if summary != self.claude {
            self.claude = summary;
            if let Some(i) = &self.island {
                unsafe {
                    let _ = InvalidateRect(i.hwnd, None, false);
                }
            }
        }
    }

    fn island_action(&mut self, action: cards::Action) {
        match action {
            cards::Action::Media(k) => {
                if let Some(tx) = &self.media_tx {
                    let _ = tx.send(match k {
                        0 => media::Command::PlayPause,
                        1 => media::Command::Next,
                        _ => media::Command::Previous,
                    });
                }
            }
            cards::Action::SetVolume(p) => audio::set_level(p),
            cards::Action::ToggleMute => {
                let muted = self.status.volume.map(|v| v.1).unwrap_or(false);
                audio::set_muted(!muted);
            }
            _ => return,
        }
        // Show the new volume right away, not at the next 3-second sample.
        self.status.volume = audio::get();
        self.invalidate();
        if let Some(i) = &self.island {
            unsafe {
                let _ = InvalidateRect(i.hwnd, None, false);
            }
        }
    }

    fn card_action(&mut self, action: cards::Action, card_hwnd: HWND) {
        use cards::{Action, CardKind};
        let today = cards::date_key(self.data.now, 0);
        match action {
            Action::Open(path) => open_path(&path),
            Action::OpenDesktopFolder => {
                if let Some(f) = desktop_items::desktop_folders().first() {
                    open_path(&f.to_string_lossy());
                }
            }
            Action::OpenSettings => {
                let _ = store::Config::load(); // makes sure the file exists
                let file = store::folder().join("config.json");
                let _ = std::process::Command::new("notepad.exe").arg(file).spawn();
            }
            Action::PlayGame(appid) => open_path(&steam::launch_url(&appid)),
            Action::Spin => {
                let n = self.data.games_shown.min(self.data.games.len());
                if n > 0 {
                    let tick = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
                    let mut pick = (tick % n as u64) as usize;
                    if n > 1 && Some(pick) == self.data.picked_game {
                        pick = (pick + 1) % n;
                    }
                    self.data.picked_game = Some(pick);
                    self.invalidate_card(CardKind::Games);
                }
            }
            Action::ToggleTask(i) => {
                if let Some(t) = self.data.store.tasks.get_mut(i) {
                    t.done = !t.done;
                    self.data.store.save();
                    self.invalidate_card(CardKind::Today);
                }
            }
            Action::ClearDone => {
                self.data.store.tasks.retain(|t| !t.done);
                self.data.store.save();
                self.invalidate_card(CardKind::Today);
            }
            Action::StartTyping => {
                self.data.typing = true;
                unsafe {
                    let _ = SetForegroundWindow(card_hwnd);
                    let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(card_hwnd);
                }
                self.invalidate_card(CardKind::Today);
            }
            Action::ToggleHabit(i) => {
                if let Some(h) = self.data.store.habits.get_mut(i) {
                    if let Some(pos) = h.done.iter().position(|d| *d == today) {
                        h.done.remove(pos);
                    } else {
                        h.done.push(today);
                    }
                    self.data.store.save();
                    self.invalidate_card(CardKind::Habits);
                }
            }
            Action::Power(_) => {}
            a @ (Action::Media(_) | Action::SetVolume(_) | Action::ToggleMute) => self.island_action(a),
            Action::CalendarView(v) => {
                self.data.cal_view = v;
                self.data.cal_note.clear();
                self.invalidate_card(CardKind::Calendar);
            }
            Action::PasteCalendar(src) => {
                use calendar::{CalendarLink, Source};
                let d = &mut self.data;
                match calendar::clipboard_text().as_deref().and_then(calendar::clean_link) {
                    None => d.cal_note = "No calendar link on the clipboard yet.".into(),
                    Some(url) if calendar::not_a_feed(&url).is_some() => {
                        d.cal_note = calendar::not_a_feed(&url).unwrap_or_default().into();
                    }
                    Some(url) if d.cal_links.iter().any(|l| l.url == url) => {
                        d.cal_note.clear();
                        d.cal_view = cards::CalView::Upcoming;
                    }
                    Some(url) => {
                        let source = match calendar::detect(&url) {
                            Source::Other => src,
                            found => found,
                        };
                        let mut list = d.cal_links.clone();
                        list.push(CalendarLink { source, url });
                        if store::Config::save_calendars(&list) {
                            d.cal_links = list;
                            d.cal_note.clear();
                            d.cal_view = cards::CalView::Upcoming;
                            d.cal.loaded = false;
                            start_calendar(d.cal_links.clone());
                        } else {
                            d.cal_note = "Couldn't save: config.json has a mistake in it.".into();
                        }
                    }
                }
                self.invalidate_card(CardKind::Calendar);
            }
            Action::RemoveCalendar(i) => {
                let d = &mut self.data;
                if i < d.cal_links.len() {
                    let mut list = d.cal_links.clone();
                    list.remove(i);
                    if store::Config::save_calendars(&list) {
                        d.cal_links = list;
                        d.cal = calendar::CalState { loaded: false, ..Default::default() };
                        if d.cal_links.is_empty() {
                            d.cal_view = cards::CalView::Upcoming;
                        }
                        start_calendar(d.cal_links.clone());
                    } else {
                        d.cal_note = "Couldn't save: config.json has a mistake in it.".into();
                    }
                }
                self.invalidate_card(CardKind::Calendar);
            }
            Action::GitHubConnect => {
                self.data.github = github::GitHub::Starting;
                start_github_sign_in();
                self.invalidate_card(CardKind::GitHub);
            }
            Action::GitHubOpenCode => {
                if let github::GitHub::Code { user_code, page } = &self.data.github {
                    github::set_clipboard(user_code);
                    if github::safe_page(page) {
                        open_path(page);
                    }
                }
            }
            Action::GitHubCancel => {
                GITHUB_SIGN_IN.fetch_add(1, Ordering::SeqCst); // the waiting thread stops
                self.data.github = github::GitHub::Checking;
                start_github_fetch(); // back to the CLI's sign-in, if there is one
                self.invalidate_card(CardKind::GitHub);
            }
            Action::GitHubDisconnect => {
                github::forget_token();
                if let Ok(mut g) = GITHUB_TOKEN.lock() {
                    *g = None;
                }
                self.data.github = github::GitHub::Checking;
                start_github_fetch();
                self.invalidate_card(CardKind::GitHub);
            }
            Action::SetWater(n) => {
                let w = self.data.store.water_today(&today);
                // Clicking the last filled glass takes it back.
                w.glasses = if w.glasses == n { n - 1 } else { n };
                self.data.store.save();
                self.invalidate_card(CardKind::Habits);
            }
        }
    }

    /// Keys typed into the Today card while adding a to-do.
    fn type_char(&mut self, ch: u32) {
        if !self.data.typing {
            return;
        }
        match ch {
            0x0D => {
                let text = self.data.input.trim().to_string();
                if !text.is_empty() {
                    self.data.store.tasks.push(store::Task { text, done: false });
                    self.data.store.save();
                }
                self.data.input.clear();
                self.data.typing = false;
            }
            0x1B => {
                self.data.input.clear();
                self.data.typing = false;
            }
            0x08 => {
                self.data.input.pop();
            }
            c if c >= 0x20 => {
                if let Some(c) = char::from_u32(c) {
                    if self.data.input.chars().count() < 80 {
                        self.data.input.push(c);
                    }
                }
            }
            _ => {}
        }
        self.invalidate_card(cards::CardKind::Today);
    }


    fn click(&mut self, hit: Hit) {
        match hit {
            Hit::Launcher | Hit::Search => self.toggle_launcher(),
            Hit::Classic => self.start_classic(),
            Hit::App(i) => {
                self.hide_previews();
                if let Some(g) = self.groups.get(i) {
                    self.preview_hover = Some((g.key(), None)); // not again until the mouse leaves
                    apps::activate(g);
                }
            }
            Hit::Peek => {
                if self.peeking {
                    self.end_peek();
                } else {
                    self.start_peek();
                }
            }
            Hit::QuickSettings => {
                // Clicking the dock while quick settings is open already closed it
                // (on mouse down); don't open it again on the same click.
                let just_closed = self.quick_settings_closed_at.is_some_and(|t| t.elapsed().as_millis() < 500);
                if !just_closed {
                    // Win+A: Windows' own quick settings popup. The taskbar stays hidden.
                    press_keys(&[VK_LWIN, VK_A]);
                }
            }
        }
    }

    /// The ^ button: opens only Windows' hidden-icons popup, not the whole
    /// taskbar. The taskbar itself stays hidden the whole time.
    fn start_peek(&mut self) {
        self.hide_previews();
        self.peeking = true;
        self.peek_return_to = unsafe { GetForegroundWindow() };
        // Win+B puts keyboard focus on the tray's first button, the "show hidden
        // icons" arrow; Enter (a moment later, once focus has landed) opens its popup.
        press_keys(&[VK_LWIN, VK_B]);
        self.overflow_tries = 3;
        unsafe {
            SetTimer(self.controller(), TIMER_OPEN_OVERFLOW, 120, None);
        }
        self.invalidate();
    }

    fn end_peek(&mut self) {
        self.peeking = false;
        unsafe {
            let fg = GetForegroundWindow();
            if is_overflow_popup(fg) {
                press_keys(&[VK_ESCAPE]);
            }
            // Take focus off the real taskbar, or Windows keeps it ready to slide up.
            let back = self.peek_return_to;
            let fg = GetForegroundWindow();
            if !back.0.is_null()
                && IsWindow(back).as_bool()
                && (taskbar::is_tray_window(fg) || is_overflow_popup(fg))
            {
                let _ = SetForegroundWindow(back);
            }
            taskbar::hide_all();
            // Check again shortly, in case it was still sliding away.
            SetTimer(self.controller(), TIMER_ENFORCE_HIDDEN, 400, None);
        }
        self.invalidate();
    }

    /// The dock's taskbar button: brings back the real Windows taskbar (and
    /// Start on the Win key) until the floating "Back to Homebase" button is clicked.
    fn start_classic(&mut self) {
        if self.classic.is_some() {
            return;
        }
        if self.peeking {
            self.end_peek();
        }
        if let Some(l) = self.launcher.as_mut() {
            l.hide();
        }
        taskbar::PEEKING.store(true, Ordering::SeqCst); // the watchdog leaves it alone
        keyhook::ENABLED.store(false, Ordering::SeqCst);
        self.hide_previews();
        for d in &mut self.docks {
            d.destroy();
        }
        self.docks.clear();
        taskbar::set_autohide(false);
        taskbar::show_all();

        // The way back: a small glass button just above the real taskbar.
        let (mon, _) = taskbar::primary_work_area();
        let dpi = unsafe {
            let m = windows::Win32::Graphics::Gdi::MonitorFromPoint(Default::default(), windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTOPRIMARY);
            let (mut dx, mut dy) = (96, 96);
            let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            dx
        };
        let s = dpi as f32 / 96.0;
        let px = |v: f32| (v * s).round() as i32;
        let (w, h) = (px(CLASSIC_W), px(CLASSIC_H));
        let x = mon.right - w - px(16.0);
        let y = mon.bottom - px(48.0) - h - px(12.0);
        let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        match home::create_card_window(self.hinst, w!("HomebaseWindow"), HWND::default(), ex, x, y, w, h) {
            Ok(hwnd) => {
                self.classic = Some(Classic { hwnd, dpi, hover: false, pressed: false });
                unsafe {
                    let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
            }
            Err(_) => self.end_classic(), // no way back would be shown: don't strand the user
        }
    }

    fn end_classic(&mut self) {
        if let Some(c) = self.classic.take() {
            unsafe {
                let _ = DestroyWindow(c.hwnd);
            }
        }
        keyhook::ENABLED.store(true, Ordering::SeqCst);
        taskbar::PEEKING.store(false, Ordering::SeqCst);
        taskbar::set_autohide(true);
        taskbar::hide_all();
        self.build_docks();
        self.refresh_apps();
        unsafe {
            SetTimer(self.controller(), TIMER_ENFORCE_HIDDEN, 400, None);
        }
    }

    /// Starts the animation clock (it stops itself when nothing moves).
    fn kick_anim(&self) {
        unsafe {
            SetTimer(self.controller(), TIMER_ANIM, 16, None);
        }
    }

    /// One animation frame for everything. Returns true while anything moves.
    fn animate(&mut self) -> bool {
        let mut busy = false;
        for d in &mut self.docks {
            if d.hover.is_some() && d.hover_t < 1.0 {
                d.hover_t = (d.hover_t + 0.25).min(1.0);
                d.invalidate();
                busy = true;
            }
        }
        if let Some(h) = self.home.as_mut() {
            for c in &mut h.cards {
                if c.fb.step() {
                    unsafe {
                        let _ = InvalidateRect(c.hwnd, None, false);
                    }
                    busy = true;
                }
            }
        }
        if let Some(i) = self.island.as_mut() {
            if i.step() {
                unsafe {
                    let _ = InvalidateRect(i.hwnd, None, false);
                }
                busy = true;
            }
        }
        if let Some(l) = self.launcher.as_mut() {
            if l.step() {
                unsafe {
                    let _ = InvalidateRect(l.hwnd, None, false);
                }
                busy = true;
            }
        }
        // Music playing: the equalizer bars dance (about 30 frames a second).
        if self.data.media.as_ref().is_some_and(|m| m.playing) {
            if MUSIC_FRAME.fetch_add(1, Ordering::Relaxed) % 2 == 0 {
                let island_up = self.island.as_ref().is_some_and(|i| i.is_shown());
                if let Some(i) = &self.island {
                    if island_up {
                        unsafe {
                            let _ = InvalidateRect(i.hwnd, None, false);
                        }
                    }
                }
                if !self.island.as_ref().is_some_and(|i| i.covered) {
                    self.invalidate_card(cards::CardKind::NowPlaying);
                }
            }
            busy = true;
        }
        busy
    }

    /// Win key or the dock's launcher button.
    fn toggle_launcher(&mut self) {
        self.hide_previews();
        let Some(l) = self.launcher.as_mut() else { return };
        if l.visible {
            l.hide();
        } else {
            l.show();
            unsafe {
                let _ = InvalidateRect(l.hwnd, None, false);
            }
            self.kick_anim();
            load_apps(); // picks up anything installed since last time
        }
    }

    fn launcher_action(&mut self, action: cards::Action) {
        let controller = self.controller();
        let Some(l) = self.launcher.as_mut() else { return };
        match action {
            cards::Action::Open(target) => {
                l.hide();
                open_path(&target);
            }
            cards::Action::Power(k) => {
                let now = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
                match k {
                    0 => {
                        // This laptop sleeps the Modern Standby way: screen off.
                        let hwnd = l.hwnd;
                        l.hide();
                        unsafe {
                            let _ = PostMessageW(hwnd, WM_SYSCOMMAND, WPARAM(SC_MONITORPOWER as usize), LPARAM(2));
                        }
                    }
                    1 | 2 => {
                        let confirmed = matches!(l.armed, Some((b, t)) if b == k && now - t < launcher::ARM_MS);
                        if confirmed {
                            l.hide();
                            let arg = if k == 1 { "/r" } else { "/s" };
                            use std::os::windows::process::CommandExt;
                            let _ = std::process::Command::new("shutdown")
                                .args([arg, "/t", "0"])
                                .creation_flags(0x0800_0000)
                                .spawn();
                        } else {
                            l.armed = Some((k, now));
                            unsafe {
                                SetTimer(controller, TIMER_DISARM, launcher::ARM_MS as u32, None);
                                let _ = InvalidateRect(l.hwnd, None, false);
                            }
                        }
                    }
                    _ => {
                        l.hide();
                        unsafe {
                            let _ = windows::Win32::System::Shutdown::LockWorkStation();
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn shutdown(&mut self) {
        self.media_tx = None; // lets the music reader's thread end
        if let Some(i) = self.island.take() {
            unsafe {
                let _ = DestroyWindow(i.hwnd);
            }
        }
        if let Some(c) = self.classic.take() {
            unsafe {
                let _ = DestroyWindow(c.hwnd);
            }
        }
        if let Some(l) = self.launcher.take() {
            unsafe {
                let _ = DestroyWindow(l.hwnd);
            }
        }
        if let Some(mut h) = self.home.take() {
            h.destroy();
        }
        for d in &mut self.docks {
            d.destroy();
        }
        self.docks.clear();
        for h in self.hooks.drain(..) {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
        taskbar::restore();
    }
}

unsafe extern "system" fn collect_monitor(mon: HMONITOR, _: HDC, _: *mut RECT, lparam: LPARAM) -> BOOL {
    let list = unsafe { &mut *(lparam.0 as *mut Vec<(HMONITOR, RECT)>) };
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetMonitorInfoW(mon, &mut mi);
    }
    list.push((mon, mi.rcMonitor));
    TRUE
}

/// System events. Never touches app state directly: it only re-hides the old
/// taskbar or posts a note to the controller window.
unsafe extern "system" fn on_win_event(_: HWINEVENTHOOK, event: u32, hwnd: HWND, id_object: i32, _: i32, _: u32, _: u32) {
    let controller = HWND(CONTROLLER.load(Ordering::SeqCst) as _);
    unsafe {
        if event == EVENT_OBJECT_SHOW && id_object == OBJID_WINDOW.0 && taskbar::is_tray_window(hwnd) {
            if !taskbar::PEEKING.load(Ordering::SeqCst) {
                let _ = ShowWindowAsync(hwnd, SW_HIDE);
            }
        } else if event == windows::Win32::UI::WindowsAndMessaging::EVENT_OBJECT_LOCATIONCHANGE {
            // Only the window in front matters; many moves in a row make one check.
            if id_object == OBJID_WINDOW.0 && hwnd == GetForegroundWindow() {
                SetTimer(controller, TIMER_COVER, 150, None);
            }
        } else if event == EVENT_SYSTEM_FOREGROUND || event == EVENT_SYSTEM_MINIMIZESTART || event == EVENT_SYSTEM_MINIMIZEEND {
            let _ = PostMessageW(controller, WM_APP_FOREGROUND, WPARAM(0), LPARAM(hwnd.0 as isize));
        }
    }
}

unsafe extern "system" fn on_console_close(_ctrl: u32) -> BOOL {
    let controller = HWND(CONTROLLER.load(Ordering::SeqCst) as _);
    taskbar::restore();
    unsafe {
        let _ = PostMessageW(controller, WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    std::thread::sleep(std::time::Duration::from_millis(1500));
    TRUE
}

/// Presses the keys down in order, then lets them go in reverse (a shortcut).
fn press_keys(keys: &[VIRTUAL_KEY]) {
    // Marked as Homebase's own, so the Win key watcher ignores them.
    let mut seq: Vec<(VIRTUAL_KEY, bool)> = keys.iter().map(|&k| (k, false)).collect();
    // With Win held, tap an unassigned key before letting go: if Windows misses
    // the shortcut key (the hidden taskbar sometimes drops Win+B), it would
    // otherwise take this as a lone Win press and open Start.
    if keys.contains(&VK_LWIN) {
        seq.push((keyhook::MASK_KEY, false));
        seq.push((keyhook::MASK_KEY, true));
    }
    seq.extend(keys.iter().rev().map(|&k| (k, true)));
    keyhook::send(&seq);
}

/// Windows 11's quick settings popup (Wi-Fi, sound, Bluetooth...).
fn is_quick_settings(hwnd: HWND) -> bool {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n]) == "ControlCenterWindow"
}

/// Windows 11's hidden-icons popup (or the older Windows 10 one).
fn is_overflow_popup(hwnd: HWND) -> bool {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    let class = String::from_utf16_lossy(&buf[..n]);
    class == "TopLevelWindowForOverflowXamlIsland" || class == "NotifyIconOverflowWindow"
}

fn is_tray_related(hwnd: HWND) -> bool {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    let class = String::from_utf16_lossy(&buf[..n]);
    class.starts_with("Shell_")
        || class.contains("Overflow")
        || class.contains("Xaml")
        || class == "NotifyIconOverflowWindow"
        || class == "Windows.UI.Core.CoreWindow"
        || class == "#32768" // tray icon right-click menus
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging as wm;
    // Our windows are part of the desktop: "minimize all" (Win+D, Win+M) must
    // not leave them as stray title bars at the bottom of the screen.
    if msg == wm::WM_SYSCOMMAND && (wparam.0 & 0xFFF0) == wm::SC_MINIMIZE as usize {
        return LRESULT(0);
    }
    if msg == wm::WM_SIZE && wparam.0 == wm::SIZE_MINIMIZED as usize {
        unsafe {
            let _ = wm::ShowWindowAsync(hwnd, wm::SW_SHOWNOACTIVATE);
        }
        return LRESULT(0);
    }
    // Right-click an app in the dock: a menu to close it. Shown outside the app
    // borrow, because the menu runs its own message loop while it is open.
    if msg == wm::WM_RBUTTONUP {
        if let Some(windows) = with_app(|app| app.app_windows_at(hwnd, lparam)).flatten() {
            app_menu(hwnd, lparam, &windows);
            return LRESULT(0);
        }
    }
    let handled = with_app(|app| handle(app, hwnd, msg, wparam, lparam)).flatten();
    match handled {
        Some(r) => r,
        None => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn handle(app: &mut App, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    let controller = app.controller();
    let is_controller = hwnd == controller;

    if is_controller {
        if msg == app.shellhook_msg {
            app.refresh_apps();
            return Some(LRESULT(0));
        }
        if msg == app.taskbar_created_msg {
            // Explorer restarted: hide its new taskbar and claim the space again
            // (unless the real taskbar was asked for).
            if app.classic.is_none() {
                taskbar::set_autohide(true);
                taskbar::hide_all();
            }
            app.request_rebuild(800);
            return Some(LRESULT(0));
        }
        match msg {
            WM_DISPLAYCHANGE => {
                app.display_changed();
                return Some(LRESULT(0));
            }
            WM_TIMER => {
                match wparam.0 {
                    TIMER_CLOCK => unsafe {
                        app.status = Status::now();
                        app.data.now = windows::Win32::System::SystemInformation::GetLocalTime();
                        app.invalidate_card(cards::CardKind::Clock);
                        app.invalidate_card(cards::CardKind::Calendar);
                        app.invalidate();
                        SetTimer(controller, TIMER_CLOCK, Status::ms_to_next_minute(), None);
                    },
                    TIMER_REBUILD => unsafe {
                        let _ = KillTimer(controller, TIMER_REBUILD);
                        // A game may have come up since this was asked for: wait for it.
                        if app.standing_still() {
                            app.rebuild_pending = true;
                            return Some(LRESULT(0));
                        }
                        if app.classic.is_none() {
                            app.build_docks();
                        }
                        app.build_home();
                        app.refresh_apps();
                    },
                    TIMER_END_PEEK => unsafe {
                        let _ = KillTimer(controller, TIMER_END_PEEK);
                        let fg = GetForegroundWindow();
                        if app.peeking && !is_tray_related(fg) {
                            app.end_peek();
                        }
                    },
                    TIMER_OPEN_OVERFLOW => unsafe {
                        let _ = KillTimer(controller, TIMER_OPEN_OVERFLOW);
                        // Only press Enter if Win+B really focused the tray, so the
                        // key never lands in some other app.
                        if !app.peeking {
                            // the ^ button was clicked again meanwhile
                        } else if taskbar::is_tray_window(GetForegroundWindow()) {
                            press_keys(&[VK_RETURN]);
                        } else if app.overflow_tries > 1 {
                            // The hidden taskbar did not take Win+B in time (it often
                            // misses the first one): ask again rather than needing a
                            // second click.
                            app.overflow_tries -= 1;
                            press_keys(&[VK_LWIN, VK_B]);
                            SetTimer(controller, TIMER_OPEN_OVERFLOW, 150, None);
                        }
                    },
                    TIMER_ISLAND_CLOSE => unsafe {
                        let _ = KillTimer(controller, TIMER_ISLAND_CLOSE);
                        if let Some(i) = app.island.as_mut() {
                            let mut pt = windows::Win32::Foundation::POINT::default();
                            let _ = GetCursorPos(&mut pt);
                            if WindowFromPoint(pt) != i.hwnd && !i.dragging_volume {
                                i.open = false;
                                media::WATCHED.store(false, Ordering::SeqCst);
                                app.kick_anim();
                            }
                        }
                    },
                    TIMER_ISLAND_OPEN => unsafe {
                        let _ = KillTimer(controller, TIMER_ISLAND_OPEN);
                        if let Some(i) = app.island.as_mut() {
                            let mut pt = windows::Win32::Foundation::POINT::default();
                            let _ = GetCursorPos(&mut pt);
                            if WindowFromPoint(pt) == i.hwnd && !i.open {
                                i.open = true;
                                media::WATCHED.store(true, Ordering::SeqCst);
                                let _ = InvalidateRect(i.hwnd, None, false);
                                app.kick_anim();
                            }
                        }
                    },
                    TIMER_GAME => app.check_fullscreen(),
                    TIMER_PREVIEW => app.preview_tick(),
                    TIMER_GAME_LAUNCHER => unsafe {
                        let _ = KillTimer(controller, TIMER_GAME_LAUNCHER);
                        app.launcher_from_game();
                    },
                    TIMER_DISPLAY_CALM => unsafe {
                        let _ = KillTimer(controller, TIMER_DISPLAY_CALM);
                        eprintln!("display changes stopped");
                        app.display_storm = false;
                        app.display_changes.clear();
                        app.check_fullscreen();
                        app.update_island();
                        app.run_pending_rebuild();
                    },
                    TIMER_COVER => unsafe {
                        let _ = KillTimer(controller, TIMER_COVER);
                        app.check_fullscreen();
                        app.update_island();
                    },
                    TIMER_ALERT => unsafe {
                        let _ = KillTimer(controller, TIMER_ALERT);
                        if let Some(i) = app.island.as_mut() {
                            i.place();
                            let _ = InvalidateRect(i.hwnd, None, false);
                        }
                    },
                    TIMER_ANIM => {
                        if !app.animate() {
                            unsafe {
                                let _ = KillTimer(controller, TIMER_ANIM);
                            }
                        }
                    }
                    TIMER_DISARM => unsafe {
                        let _ = KillTimer(controller, TIMER_DISARM);
                        if let Some(l) = app.launcher.as_mut() {
                            l.armed = None;
                            let _ = InvalidateRect(l.hwnd, None, false);
                        }
                    },
                    // Game mode: everything it feeds is hidden, so do no work while
                    // the game runs. The first tick after the game catches up.
                    TIMER_SYSTEM => {
                        if app.game.is_none() {
                            app.sample_system();
                        }
                    }
                    TIMER_WEATHER => start_weather(store::Config::load()),
                    TIMER_CALENDAR => start_calendar(app.data.cal_links.clone()),
                    TIMER_GITHUB => {
                        // Not in the middle of signing in.
                        if !matches!(app.data.github, github::GitHub::Starting | github::GitHub::Code { .. }) {
                            start_github_fetch();
                        }
                    }
                    TIMER_CALENDAR_RETRY => unsafe {
                        let _ = KillTimer(controller, TIMER_CALENDAR_RETRY);
                        start_calendar(app.data.cal_links.clone());
                    },
                    TIMER_CONFIG => {
                        // Picks up a city typed into config.json without a restart.
                        let config = store::Config::load();
                        app.apply_icon_style(&config);
                        app.refresh_backdrop();
                        // About once a minute, hand back memory Windows left with us
                        // that nothing is using (mostly graphics libraries, idle at
                        // ~20 MB of ~90). Pages come back from RAM if needed again.
                        // Not while the launcher is open, so it never stutters.
                        static TICKS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                        let launcher_open = app.launcher.as_ref().is_some_and(|l| l.visible);
                        if TICKS.fetch_add(1, Ordering::Relaxed) % 6 == 5 && !launcher_open {
                            unsafe {
                                let _ = windows::Win32::System::Threading::SetProcessWorkingSetSize(
                                    windows::Win32::System::Threading::GetCurrentProcess(),
                                    usize::MAX,
                                    usize::MAX,
                                );
                            }
                        }
                        if config.calendars != app.data.cal_links {
                            // Calendars added or removed by hand in config.json.
                            app.data.cal_links = config.calendars.clone();
                            app.data.cal = calendar::CalState::default();
                            start_calendar(config.calendars.clone());
                        }
                        if config.city != app.city {
                            app.city = config.city.clone();
                            app.data.weather = weather::WeatherState::Loading;
                            app.invalidate_card(cards::CardKind::Clock);
                            start_weather(config);
                        }
                    }
                    TIMER_STEAM => {
                        app.data.games = steam::games();
                        app.data.picked_game = None;
                        app.invalidate_card(cards::CardKind::Games);
                    }
                    TIMER_DESKTOP => unsafe {
                        let _ = KillTimer(controller, TIMER_DESKTOP);
                        app.data.desktop = desktop_items::list();
                        app.invalidate_card(cards::CardKind::Desktop);
                    },
                    TIMER_ENFORCE_HIDDEN => unsafe {
                        let _ = KillTimer(controller, TIMER_ENFORCE_HIDDEN);
                        if !app.peeking && app.classic.is_none() && taskbar::any_visible() {
                            taskbar::hide_all();
                        }
                    },
                    _ => {}
                }
                return Some(LRESULT(0));
            }
            WM_APP_FOREGROUND => {
                let qs_now = is_quick_settings(HWND(lparam.0 as _));
                if app.quick_settings_open && !qs_now {
                    app.quick_settings_closed_at = Some(std::time::Instant::now());
                }
                app.quick_settings_open = qs_now;
                app.check_fullscreen();
                app.update_island();
                // Windows are often still moving: look again in a moment.
                unsafe {
                    SetTimer(controller, TIMER_COVER, 300, None);
                }
                if !app.peeking && app.classic.is_none() && taskbar::any_visible() {
                    taskbar::hide_all();
                }
                if app.peeking && !is_tray_related(HWND(lparam.0 as _)) && app.dock_index(HWND(lparam.0 as _)).is_none() {
                    unsafe {
                        SetTimer(controller, TIMER_END_PEEK, 700, None);
                    }
                }
                app.invalidate(); // the highlighted app changed
                return Some(LRESULT(0));
            }
            WM_APP_GITHUB => {
                let events = GITHUB.lock().map(|mut g| std::mem::take(&mut *g)).unwrap_or_default();
                for e in events {
                    app.github_event(e);
                }
                app.invalidate_card(cards::CardKind::GitHub);
                return Some(LRESULT(0));
            }
            WM_APP_CALENDAR => {
                let done = CALENDAR.lock().ok().and_then(|mut g| g.take());
                if let Some((round, state)) = done {
                    if round == CALENDAR_ROUND.load(Ordering::SeqCst) {
                        let mut state = state;
                        if !state.failed.is_empty() {
                            // Keep what was shown for a calendar that couldn't be read this time.
                            let old = std::mem::take(&mut app.data.cal.events);
                            state.events.extend(old.into_iter().filter(|e| state.failed.contains(&e.feed)));
                            state.events.sort_by(|a, b| (a.start, !a.all_day, &a.title).cmp(&(b.start, !b.all_day, &b.title)));
                            if let Some(hint) = state.failed.iter().find_map(|i| app.data.cal_links.get(*i).and_then(|l| calendar::failure_hint(&l.url))) {
                                app.data.cal_note = hint.into();
                            }
                            unsafe {
                                SetTimer(controller, TIMER_CALENDAR_RETRY, 90_000, None);
                            }
                        }
                        app.data.cal = state;
                        app.invalidate_card(cards::CardKind::Calendar);
                    }
                }
                return Some(LRESULT(0));
            }
            WM_APP_WEATHER => {
                if let Some(w) = WEATHER.lock().ok().and_then(|mut g| g.take()) {
                    app.data.weather = w;
                    app.invalidate_card(cards::CardKind::Clock);
                }
                return Some(LRESULT(0));
            }
            WM_APP_POWER => {
                app.invalidate();
                if let Some(h) = &app.home {
                    for c in &h.cards {
                        unsafe {
                            let _ = InvalidateRect(c.hwnd, None, false);
                        }
                    }
                }
                for hwnd in [app.island.as_ref().map(|i| i.hwnd), app.launcher.as_ref().map(|l| l.hwnd)].into_iter().flatten() {
                    unsafe {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                return Some(LRESULT(0));
            }
            WM_APP_MEDIA => {
                if let Some(news) = media::take() {
                    app.data.media = news;
                    app.invalidate_card(cards::CardKind::NowPlaying);
                    app.kick_anim(); // the music bars move while it plays
                    if let Some(i) = &app.island {
                        unsafe {
                            let _ = InvalidateRect(i.hwnd, None, false);
                        }
                    }
                }
                return Some(LRESULT(0));
            }
            WM_APP_LAUNCHER => {
                if wparam.0 == 1 {
                    // From a game: give it a moment so the launcher doesn't land mid-switch.
                    unsafe {
                        SetTimer(controller, TIMER_GAME_LAUNCHER, 250, None);
                    }
                    return Some(LRESULT(0));
                }
                app.toggle_launcher();
                return Some(LRESULT(0));
            }
            WM_APP_APPS => {
                if let Some(list) = APP_LIST.lock().ok().and_then(|mut g| g.take()) {
                    if let Some(l) = app.launcher.as_mut() {
                        l.apps = list;
                        if l.visible {
                            unsafe {
                                let _ = InvalidateRect(l.hwnd, None, false);
                            }
                        }
                    }
                }
                return Some(LRESULT(0));
            }
            WM_APP_DESKTOP => unsafe {
                // Files often change in bursts; refresh once things settle.
                SetTimer(controller, TIMER_DESKTOP, 500, None);
                return Some(LRESULT(0));
            },
            WM_APP_REFRESH => {
                app.refresh_apps();
                return Some(LRESULT(0));
            }
            WM_HOTKEY if wparam.0 as i32 == HOTKEY_QUIT => unsafe {
                let _ = PostMessageW(controller, WM_CLOSE, WPARAM(0), LPARAM(0));
                return Some(LRESULT(0));
            },
            WM_ENDSESSION if wparam.0 != 0 => {
                app.shutdown();
                return Some(LRESULT(0));
            }
            WM_CLOSE => unsafe {
                app.shutdown();
                PostQuitMessage(0);
                return Some(LRESULT(0));
            },
            _ => return None,
        }
    }

    if app.island.as_ref().map(|i| i.hwnd) == Some(hwnd) {
        return handle_island(app, hwnd, msg, lparam);
    }
    if app.classic.as_ref().map(|c| c.hwnd) == Some(hwnd) {
        return handle_classic(app, hwnd, msg, lparam);
    }
    if app.previews.as_ref().map(|p| p.hwnd) == Some(hwnd) {
        return handle_previews(app, hwnd, msg, lparam);
    }
    if app.launcher.as_ref().map(|l| l.hwnd) == Some(hwnd) {
        return handle_launcher(app, hwnd, msg, wparam, lparam);
    }
    if let Some(card) = app.home.as_ref().and_then(|h| h.index(hwnd)) {
        return handle_card(app, card, hwnd, msg, wparam, lparam);
    }

    let index = app.dock_index(hwnd)?;
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                BeginPaint(hwnd, &mut ps);
            }
            let App { docks, gfx, groups, status, peeking, .. } = app;
            docks[index].paint(hwnd, gfx, groups, status, *peeking);
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            Some(LRESULT(0))
        }
        WM_ERASEBKGND => Some(LRESULT(1)),
        WM_MOUSEACTIVATE => Some(LRESULT(MA_NOACTIVATE as isize)),
        WM_MOUSEMOVE => {
            let (x, y) = xy(lparam);
            let hit = app.docks[index].hit_test(hwnd, x, y);
            if matches!(hit, Some(Hit::App(_))) {
                app.watch_previews();
            }
            if hit != app.docks[index].hover {
                app.docks[index].hover = hit;
                app.docks[index].hover_t = 0.0;
                app.docks[index].pressed = None;
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut tme);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                app.kick_anim();
            }
            Some(LRESULT(0))
        }
        WM_MOUSELEAVE => {
            app.docks[index].clear_hover(hwnd);
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
            Some(LRESULT(0))
        }
        WM_LBUTTONDOWN => {
            let (x, y) = xy(lparam);
            app.docks[index].pressed = app.docks[index].hit_test(hwnd, x, y);
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
            None
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(lparam);
            let was = app.docks[index].pressed.take();
            if let Some(hit) = app.docks[index].hit_test(hwnd, x, y) {
                if was.is_none() || was == Some(hit) {
                    app.click(hit);
                }
            }
            app.invalidate();
            Some(LRESULT(0))
        }
        dock::WM_APPBAR => {
            match wparam.0 as u32 {
                ABN_POSCHANGED => {
                    // Another bar moved (often the real taskbar sliding). Just re-place
                    // this dock; never while the tray is up, or it would cover it.
                    // Not while a game is up: that changes the work area under it.
                    if app.standing_still() {
                        app.rebuild_pending = true;
                    } else if !app.peeking {
                        let mon = monitor_rect(app.docks[index].monitor);
                        app.docks[index].set_position(mon);
                    }
                }
                ABN_FULLSCREENAPP => {
                    // Windows says a full-screen app came or went. It also says so for
                    // windows nobody sees, so look at what is really in front.
                    app.check_fullscreen();
                }
                _ => {}
            }
            Some(LRESULT(0))
        }
        WM_DPICHANGED => {
            app.request_rebuild(200);
            Some(LRESULT(0))
        }
        WM_CLOSE => unsafe {
            let _ = PostMessageW(controller, WM_CLOSE, WPARAM(0), LPARAM(0));
            Some(LRESULT(0))
        },
        _ => None,
    }
}

fn xy(lparam: LPARAM) -> (i32, i32) {
    ((lparam.0 & 0xffff) as i16 as i32, ((lparam.0 >> 16) & 0xffff) as i16 as i32)
}

/// Checks what hiding the taskbar does to the space maximized windows get.
fn probe() {
    let show = |label: &str| {
        let (mon, work) = taskbar::primary_work_area();
        println!(
            "{label}: monitor bottom {} / work-area bottom {} (reserved {} px), autohide={}, visible={}",
            mon.bottom,
            work.bottom,
            mon.bottom - work.bottom,
            taskbar::autohide_on(),
            taskbar::any_visible()
        );
    };
    println!("taskbar windows found: {}", taskbar::tray_windows().len());
    show("before");
    taskbar::save_original_state();
    taskbar::hide_all();
    std::thread::sleep(std::time::Duration::from_millis(800));
    show("hidden");
    taskbar::set_autohide(true);
    std::thread::sleep(std::time::Duration::from_millis(1500));
    taskbar::hide_all();
    std::thread::sleep(std::time::Duration::from_millis(500));
    show("hidden + autohide");
    taskbar::restore();
    std::thread::sleep(std::time::Duration::from_millis(1500));
    show("restored");
}


/// Whether a full-screen game (or video) is in front. Never one of Homebase's own
/// windows. Besides "the window fills its screen", it asks Windows whether a
/// Direct3D app holds the screen exclusively, which stays true while a game is
/// halfway through switching resolution and its size doesn't match the screen yet.
fn game_in_front(fg: HWND) -> bool {
    unsafe {
        if fg.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == windows::Win32::System::Threading::GetCurrentProcessId() {
            return false;
        }
        // Taking a screenshot is not a game: the dock stays put.
        if apps::is_screenshot_overlay(fg) {
            return false;
        }
        if fullscreen_monitor(fg).is_some() {
            return true;
        }
        if IsIconic(fg).as_bool() {
            return false;
        }
        let mut buf = [0u16; 64];
        let n = GetClassNameW(fg, &mut buf) as usize;
        let class = String::from_utf16_lossy(&buf[..n]);
        if ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"].contains(&class.as_str()) {
            return false;
        }
        matches!(
            windows::Win32::UI::Shell::SHQueryUserNotificationState(),
            Ok(s) if s == windows::Win32::UI::Shell::QUNS_RUNNING_D3D_FULL_SCREEN
        )
    }
}

/// The monitor that this window fills completely, if it does (not the desktop or a taskbar).
fn fullscreen_monitor(fg: HWND) -> Option<HMONITOR> {
    unsafe {
        if fg.0.is_null() || IsIconic(fg).as_bool() || !IsWindowVisible(fg).as_bool() {
            return None;
        }
        let mut buf = [0u16; 64];
        let n = GetClassNameW(fg, &mut buf) as usize;
        let class = String::from_utf16_lossy(&buf[..n]);
        if ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"].contains(&class.as_str()) {
            return None;
        }
        let mut r = RECT::default();
        let _ = GetWindowRect(fg, &mut r);
        let mon = windows::Win32::Graphics::Gdi::MonitorFromWindow(fg, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST);
        let m = monitor_rect(mon);
        (r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom).then_some(mon)
    }
}

/// The right-click menu of an app in the dock. Close asks each window to close,
/// as its own X button would, so apps can still ask to save first.
fn app_menu(pod: HWND, lparam: LPARAM, windows: &[HWND]) {
    const CMD_CLOSE: usize = 1;
    const CMD_MONOTONE: usize = 2;
    let label = if windows.len() > 1 { format!("Close all {} windows", windows.len()) } else { "Close window".to_string() };
    let label: Vec<u16> = label.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, CMD_CLOSE, windows::core::PCWSTR(label.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let mono_flags = if gfx::monotone() { MF_STRING | MF_CHECKED } else { MF_STRING };
        let _ = AppendMenuW(menu, mono_flags, CMD_MONOTONE, w!("Monotone icons"));
        let (x, y) = xy(lparam);
        let mut pt = windows::Win32::Foundation::POINT { x, y };
        let _ = windows::Win32::Graphics::Gdi::ClientToScreen(pod, &mut pt);
        // The dock never takes focus, so the menu belongs to the hidden controller
        // window, which is brought to the front so a click elsewhere closes the menu.
        let owner = HWND(CONTROLLER.load(Ordering::SeqCst) as _);
        let before = GetForegroundWindow();
        let _ = SetForegroundWindow(owner);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_CENTERALIGN,
            pt.x,
            pt.y,
            0,
            owner,
            None,
        );
        let _ = PostMessageW(owner, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        if cmd.0 as usize == CMD_MONOTONE {
            // Saved to config.json, so it lasts; applied now.
            let _ = store::Config::save_icon_style(!gfx::monotone());
            let config = store::Config::load();
            with_app(|app| app.apply_icon_style(&config));
            if IsWindow(before).as_bool() {
                let _ = SetForegroundWindow(before);
            }
        } else if cmd.0 as usize == CMD_CLOSE {
            for w in windows {
                let _ = PostMessageW(*w, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        } else if GetForegroundWindow() == owner && IsWindow(before).as_bool() {
            // Cancelled: give focus back to the app that had it.
            let _ = SetForegroundWindow(before);
        }
    }
}

fn monitor_rect(mon: HMONITOR) -> RECT {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetMonitorInfoW(mon, &mut mi);
    }
    mi.rcMonitor
}

fn handle_card(app: &mut App, index: usize, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                BeginPaint(hwnd, &mut ps);
            }
            let App { home, gfx, data, .. } = app;
            if let Some(h) = home.as_mut() {
                home::paint_card(&mut h.cards[index], gfx, data);
            }
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            Some(LRESULT(0))
        }
        WM_ERASEBKGND => Some(LRESULT(1)),
        WM_WINDOWPOSCHANGING => {
            // Stay at the very bottom, right above the desktop, even when clicked.
            let pos = unsafe { &mut *(lparam.0 as *mut WINDOWPOS) };
            pos.hwndInsertAfter = HWND_BOTTOM;
            pos.flags &= !SWP_NOZORDER;
            None
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(lparam);
            let moved = app.home.as_mut().is_some_and(|h| {
                let c = &mut h.cards[index];
                let s = c.dpi as f32 / 96.0;
                c.fb.track(&c.hits, x as f32 / s, y as f32 / s)
            });
            if moved {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut tme);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                app.kick_anim();
            }
            Some(LRESULT(0))
        }
        WM_MOUSELEAVE => {
            if app.home.as_mut().is_some_and(|h| h.cards[index].fb.leave()) {
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            Some(LRESULT(0))
        }
        WM_LBUTTONDOWN => {
            if let Some(h) = app.home.as_mut() {
                if h.cards[index].fb.rect.is_some() {
                    h.cards[index].fb.pressed = true;
                    unsafe {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            None
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(lparam);
            if let Some(h) = app.home.as_mut() {
                h.cards[index].fb.pressed = false;
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            let action = app.home.as_ref().and_then(|h| home::hit_test(&h.cards[index], x, y));
            if let Some(a) = action {
                app.card_action(a, hwnd);
            }
            Some(LRESULT(0))
        }
        WM_CHAR => {
            app.type_char(wparam.0 as u32);
            Some(LRESULT(0))
        }
        WM_KILLFOCUS => {
            if app.data.typing && app.data.input.is_empty() {
                app.data.typing = false;
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            Some(LRESULT(0))
        }
        WM_NCDESTROY => {
            // Destroyed from outside (Explorer restarting takes its owned windows
            // with it): forget it; TaskbarCreated will rebuild the cards.
            if let Some(h) = app.home.as_mut() {
                h.cards.retain(|c| c.hwnd != hwnd);
            }
            None
        }
        _ => None,
    }
}

fn open_path(path: &str) {
    let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    unsafe {
        windows::Win32::UI::Shell::ShellExecuteW(
            HWND::default(),
            w!("open"),
            windows::core::PCWSTR(wide.as_ptr()),
            windows::core::PCWSTR::null(),
            windows::core::PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Hands news from a GitHub thread to the window.
fn github_send(e: github::Event) {
    if let Ok(mut g) = GITHUB.lock() {
        g.push(e);
    }
    let controller = HWND(CONTROLLER.load(Ordering::SeqCst) as _);
    unsafe {
        let _ = PostMessageW(controller, WM_APP_GITHUB, WPARAM(0), LPARAM(0));
    }
}

/// Fetches pull requests on a worker thread, with the saved sign-in or else the
/// GitHub CLI's.
fn start_github_fetch() {
    let own = GITHUB_TOKEN.lock().ok().and_then(|g| g.clone());
    std::thread::spawn(move || {
        let via_cli = own.is_none();
        let Some(token) = own.or_else(github::cli_token) else {
            github_send(github::Event::NoSignIn);
            return;
        };
        github_send(github::Event::Fetched { via_cli, result: github::fetch(&token) });
    });
}

/// Signing in with a code: asks GitHub for one, then waits until it was entered.
fn start_github_sign_in() {
    let round = GITHUB_SIGN_IN.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        let still = || GITHUB_SIGN_IN.load(Ordering::SeqCst) == round;
        let code = match github::request_code() {
            Ok(c) => c,
            Err(e) => {
                if still() {
                    github_send(github::Event::SignInFailed(e));
                }
                return;
            }
        };
        if !still() {
            return;
        }
        github_send(github::Event::Code { user_code: code.user_code.clone(), page: code.page.clone() });
        match github::wait_for_token(&code, still) {
            Ok(token) if still() => github_send(github::Event::Token(token)),
            Err(e) if still() && !e.is_empty() => github_send(github::Event::SignInFailed(e)),
            _ => {}
        }
    });
}

impl App {
    fn github_event(&mut self, e: github::Event) {
        use github::{Event, Fetch, GitHub};
        let signing_in = matches!(self.data.github, GitHub::Starting | GitHub::Code { .. });
        match e {
            Event::Code { user_code, page } => {
                // Copy the code and open the page, so it can just be pasted there.
                github::set_clipboard(&user_code);
                if github::safe_page(&page) {
                    open_path(&page);
                }
                self.data.github = GitHub::Code { user_code, page };
            }
            Event::Token(token) => {
                let saved = github::save_token(&token);
                if let Ok(mut g) = GITHUB_TOKEN.lock() {
                    *g = Some(token);
                }
                let note = if saved { String::new() } else { "Signed in, but couldn't save it for next time".into() };
                self.data.github = GitHub::Connected { via_cli: false, prs: None, note };
                start_github_fetch();
            }
            Event::SignInFailed(note) => self.data.github = GitHub::SignedOut { note },
            // A refresh finishing mid sign-in mustn't hide the code.
            _ if signing_in => {}
            Event::NoSignIn => self.data.github = GitHub::SignedOut { note: String::new() },
            Event::Fetched { via_cli, result } => match result {
                Fetch::Ok(prs) => self.data.github = GitHub::Connected { via_cli, prs: Some(prs), note: String::new() },
                Fetch::SignedOut => {
                    let note = if via_cli {
                        "GitHub CLI is signed out".to_string()
                    } else {
                        github::forget_token();
                        if let Ok(mut g) = GITHUB_TOKEN.lock() {
                            *g = None;
                        }
                        "GitHub signed you out. Connect again.".to_string()
                    };
                    self.data.github = GitHub::SignedOut { note };
                }
                Fetch::Failed(note) => {
                    // Keep what was shown; just say it is out of date.
                    let prs = match &self.data.github {
                        GitHub::Connected { prs, .. } => prs.clone(),
                        _ => None,
                    };
                    self.data.github = GitHub::Connected { via_cli, prs, note };
                }
            },
        }
    }
}

/// Fetches the calendar feeds on a worker thread and tells the window when done.
fn start_calendar(links: Vec<calendar::CalendarLink>) {
    let round = CALENDAR_ROUND.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let state = calendar::fetch_all(&links, &now);
        if round != CALENDAR_ROUND.load(Ordering::SeqCst) {
            return; // a newer fetch has started since
        }
        if let Ok(mut g) = CALENDAR.lock() {
            *g = Some((round, state));
        }
        let controller = HWND(CONTROLLER.load(Ordering::SeqCst) as _);
        unsafe {
            let _ = PostMessageW(controller, WM_APP_CALENDAR, WPARAM(0), LPARAM(0));
        }
    });
}

/// Fetches the weather on a worker thread and tells the window when done.
fn start_weather(config: store::Config) {
    std::thread::spawn(move || {
        let state = weather::fetch(&config);
        if let Ok(mut g) = WEATHER.lock() {
            *g = Some(state);
        }
        let controller = HWND(CONTROLLER.load(Ordering::SeqCst) as _);
        unsafe {
            let _ = PostMessageW(controller, WM_APP_WEATHER, WPARAM(0), LPARAM(0));
        }
    });
}

/// Watches the desktop folders and pokes the window when anything changes.
fn watch_desktop() {
    use windows::Win32::Storage::FileSystem::{
        FindFirstChangeNotificationW, FindNextChangeNotification, FILE_NOTIFY_CHANGE_DIR_NAME,
        FILE_NOTIFY_CHANGE_FILE_NAME,
    };
    use windows::Win32::System::Threading::{WaitForMultipleObjects, INFINITE};
    std::thread::spawn(|| unsafe {
        let mut handles = Vec::new();
        for folder in desktop_items::desktop_folders() {
            let wide: Vec<u16> = folder.to_string_lossy().encode_utf16().chain(Some(0)).collect();
            if let Ok(h) = FindFirstChangeNotificationW(
                windows::core::PCWSTR(wide.as_ptr()),
                false,
                FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME,
            ) {
                handles.push(h);
            }
        }
        if handles.is_empty() {
            return;
        }
        loop {
            let r = WaitForMultipleObjects(&handles, false, INFINITE).0 as usize;
            if r >= handles.len() {
                return;
            }
            let controller = HWND(CONTROLLER.load(Ordering::SeqCst) as _);
            let _ = PostMessageW(controller, WM_APP_DESKTOP, WPARAM(0), LPARAM(0));
            if FindNextChangeNotification(handles[r]).is_err() {
                return;
            }
        }
    });
}

/// A finished list of installed apps, handed from its thread to the window.
static APP_LIST: Mutex<Option<Vec<startapps::Entry>>> = Mutex::new(None);

/// Reads the installed apps on a worker thread (it can take a moment).
fn load_apps() {
    std::thread::spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let apps = startapps::apps();
        windows::Win32::System::Com::CoUninitialize();
        if let Ok(mut g) = APP_LIST.lock() {
            *g = Some(apps);
        }
        let controller = HWND(CONTROLLER.load(Ordering::SeqCst) as _);
        let _ = PostMessageW(controller, WM_APP_APPS, WPARAM(0), LPARAM(0));
    });
}

fn handle_launcher(app: &mut App, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    let redraw = || unsafe {
        let _ = InvalidateRect(hwnd, None, false);
    };
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                BeginPaint(hwnd, &mut ps);
            }
            let App { launcher, gfx, data, .. } = app;
            if let Some(l) = launcher.as_mut() {
                l.paint(gfx, &data.store);
            }
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            Some(LRESULT(0))
        }
        WM_ERASEBKGND => Some(LRESULT(1)),
        WM_ACTIVATE => {
            // Clicked somewhere else: close, like Start does.
            if wparam.0 & 0xffff == 0 {
                if let Some(l) = app.launcher.as_mut() {
                    l.hide();
                }
            }
            None
        }
        WM_CHAR | WM_KEYDOWN => {
            let l = app.launcher.as_mut()?;
            let result = if msg == WM_CHAR { l.key_char(wparam.0 as u32) } else { l.key_down(wparam.0 as u16) };
            match result {
                launcher::Key::Nothing => return if msg == WM_CHAR { Some(LRESULT(0)) } else { None },
                launcher::Key::Redraw => redraw(),
                launcher::Key::Close => l.hide(),
                launcher::Key::Open(t) => {
                    l.hide();
                    open_path(&t);
                }
            }
            Some(LRESULT(0))
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(lparam);
            if app.launcher.as_mut().is_some_and(|l| l.track_mouse(x, y)) {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut tme);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                app.kick_anim();
            }
            Some(LRESULT(0))
        }
        WM_MOUSELEAVE => {
            if app.launcher.as_mut().is_some_and(|l| l.fb.leave()) {
                redraw();
            }
            Some(LRESULT(0))
        }
        WM_LBUTTONDOWN => {
            if let Some(l) = app.launcher.as_mut() {
                if l.fb.rect.is_some() {
                    l.fb.pressed = true;
                    redraw();
                }
            }
            None
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(lparam);
            if let Some(l) = app.launcher.as_mut() {
                l.fb.pressed = false;
                redraw();
            }
            if let Some(a) = app.launcher.as_ref().and_then(|l| l.hit_test(x, y)) {
                app.launcher_action(a);
            }
            Some(LRESULT(0))
        }
        WM_RBUTTONUP => {
            let (x, y) = xy(lparam);
            let App { launcher, data, .. } = app;
            if let Some(l) = launcher.as_ref() {
                if let Some(cards::Action::Open(t)) = l.hit_test(x, y) {
                    l.toggle_pin(&mut data.store, &t);
                    redraw();
                }
            }
            Some(LRESULT(0))
        }
        _ => None,
    }
}

const CLASSIC_W: f32 = 210.0;
const CLASSIC_H: f32 = 44.0;

/// The floating "Back to Homebase" button shown while the real taskbar is up.
struct Classic {
    hwnd: HWND,
    dpi: u32,
    hover: bool,
    pressed: bool,
}

/// The window previews above a dock app: hover highlights, click to switch, × to close.
fn handle_previews(app: &mut App, hwnd: HWND, msg: u32, lparam: LPARAM) -> Option<LRESULT> {
    let redraw = || unsafe {
        let _ = InvalidateRect(hwnd, None, false);
    };
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                BeginPaint(hwnd, &mut ps);
            }
            let App { previews, gfx, .. } = app;
            if let Some(p) = previews.as_mut() {
                p.paint(gfx);
            }
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            Some(LRESULT(0))
        }
        WM_ERASEBKGND => Some(LRESULT(1)),
        WM_MOUSEACTIVATE => Some(LRESULT(MA_NOACTIVATE as isize)),
        WM_MOUSEMOVE => {
            let (x, y) = xy(lparam);
            if let Some(p) = app.previews.as_mut() {
                let spot = p.hit_test(x, y);
                if spot != p.hover {
                    p.hover = spot;
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    redraw();
                }
            }
            app.preview_inside = std::time::Instant::now();
            app.watch_previews();
            Some(LRESULT(0))
        }
        WM_MOUSELEAVE => {
            if let Some(p) = app.previews.as_mut() {
                p.hover = None;
                p.pressed = None;
                redraw();
            }
            Some(LRESULT(0))
        }
        WM_LBUTTONDOWN => {
            let (x, y) = xy(lparam);
            if let Some(p) = app.previews.as_mut() {
                p.pressed = p.hit_test(x, y);
                redraw();
            }
            Some(LRESULT(0))
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(lparam);
            let mut close = false;
            if let Some(p) = app.previews.as_mut() {
                let was = p.pressed.take();
                if let Some(spot) = p.hit_test(x, y).filter(|s| Some(*s) == was) {
                    close = p.activate(spot);
                }
                redraw();
            }
            if close {
                app.hide_previews();
                // The mouse is probably still near the icon: don't pop straight back up.
                if let Some((_, since)) = app.preview_hover.as_mut() {
                    *since = None;
                }
            }
            Some(LRESULT(0))
        }
        _ => None,
    }
}

fn handle_classic(app: &mut App, hwnd: HWND, msg: u32, lparam: LPARAM) -> Option<LRESULT> {
    let redraw = || unsafe {
        let _ = InvalidateRect(hwnd, None, false);
    };
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                BeginPaint(hwnd, &mut ps);
            }
            let App { classic, gfx, .. } = app;
            if let Some(c) = classic.as_ref() {
                let (hover, pressed) = (c.hover, c.pressed);
                home::paint_with(c.hwnd, c.dpi, gfx, home::Feedback::default(), |p, (w, h)| {
                    let bg = if pressed { 0.24 } else if hover { 0.16 } else { 0.08 };
                    p.fill(home::rect(4.0, 4.0, w - 8.0, h - 8.0), 10.0, cards::white(bg));
                    // Four little squares, like the dock's launcher button.
                    let (cx, cy) = (24.0, h / 2.0);
                    for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                        let x = cx + dx * 3.5 - 2.75;
                        let y = cy + dy * 3.5 - 2.75;
                        p.fill(home::rect(x, y, 5.5, 5.5), 1.4, cards::white(0.95));
                    }
                    p.text("Back to Glasshaven dock", home::rect(40.0, 0.0, w - 48.0, h), 13.0, 600, -1, cards::white(1.0));
                });
            }
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            Some(LRESULT(0))
        }
        WM_ERASEBKGND => Some(LRESULT(1)),
        WM_MOUSEACTIVATE => Some(LRESULT(MA_NOACTIVATE as isize)),
        WM_MOUSEMOVE => {
            if let Some(c) = app.classic.as_mut() {
                if !c.hover {
                    c.hover = true;
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    redraw();
                }
            }
            Some(LRESULT(0))
        }
        WM_MOUSELEAVE => {
            if let Some(c) = app.classic.as_mut() {
                c.hover = false;
                c.pressed = false;
                redraw();
            }
            Some(LRESULT(0))
        }
        WM_LBUTTONDOWN => {
            if let Some(c) = app.classic.as_mut() {
                c.pressed = true;
                redraw();
            }
            Some(LRESULT(0))
        }
        WM_LBUTTONUP => {
            let _ = lparam;
            if app.classic.as_ref().is_some_and(|c| c.pressed) {
                app.end_classic();
            }
            Some(LRESULT(0))
        }
        _ => None,
    }
}

/// What the island's alerts remember between samples.
#[derive(Default)]
struct Watch {
    charging: Option<bool>,
    battery: Option<u8>,
    ram_high: u32,
    cpu_high: u32,
    ram_alert_at: u64,
    cpu_alert_at: u64,
    claude: std::collections::HashMap<u32, claude_status::State>,
    claude_seen: bool,
}

fn handle_island(app: &mut App, hwnd: HWND, msg: u32, lparam: LPARAM) -> Option<LRESULT> {
    let redraw = || unsafe {
        let _ = InvalidateRect(hwnd, None, false);
    };
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                BeginPaint(hwnd, &mut ps);
            }
            let cards_glance = {
                let d = &mut app.data;
                let today = cards::date_key(d.now, 0);
                let water = d.store.water_today(&today).clone();
                let habits_done = d.store.habits.iter().filter(|h| h.done.contains(&today)).count();
                island::CardsGlance {
                    weather: match &d.weather {
                        weather::WeatherState::Ready(w, _) => {
                            Some(format!("{:.0}°  {}", w.temp, weather::describe(w.code)))
                        }
                        _ => None,
                    },
                    tasks_open: d.store.tasks.iter().filter(|t| !t.done).count(),
                    water: (water.glasses, water.goal),
                    habits: (habits_done, d.store.habits.len()),
                }
            };
            let App { island, gfx, data, status, claude, .. } = app;
            if let Some(i) = island.as_mut() {
                let view = island::View {
                    time: &status.time,
                    media: data.media.as_ref(),
                    volume: status.volume,
                    sys: data.sys,
                    battery: data.battery,
                    claude,
                    cards: cards_glance,
                };
                i.paint(gfx, &view);
            }
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            Some(LRESULT(0))
        }
        WM_ERASEBKGND => Some(LRESULT(1)),
        WM_MOUSEACTIVATE => Some(LRESULT(MA_NOACTIVATE as isize)),
        WM_MOUSEMOVE => {
            let (x, y) = xy(lparam);
            let controller = app.controller();
            let Some(i) = app.island.as_mut() else { return Some(LRESULT(0)) };
            // Dragging the volume bar: follow the mouse, even past the ends.
            if i.dragging_volume {
                let p = i.volume_at(x, y, true);
                if let Some(p) = p {
                    if app.status.volume != Some((p, false)) {
                        app.island_action(cards::Action::SetVolume(p));
                    }
                }
                return Some(LRESULT(0));
            }
            unsafe {
                let _ = KillTimer(controller, TIMER_ISLAND_CLOSE);
            }
            let opening = !i.open;
            if opening {
                // Passing over it on the way to the clock should not pop it open.
                unsafe {
                    SetTimer(controller, TIMER_ISLAND_OPEN, 250, None);
                }
            }
            if i.track_mouse(x, y) || opening {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut tme);
                }
                redraw();
                app.kick_anim();
            }
            Some(LRESULT(0))
        }
        WM_MOUSELEAVE => {
            if let Some(i) = app.island.as_mut() {
                i.fb.leave();
                redraw();
            }
            // Close a moment later, so brushing past the edge doesn't snap it shut.
            unsafe {
                let _ = KillTimer(app.controller(), TIMER_ISLAND_OPEN);
                SetTimer(app.controller(), TIMER_ISLAND_CLOSE, 350, None);
            }
            Some(LRESULT(0))
        }
        WM_LBUTTONDOWN => {
            let (x, y) = xy(lparam);
            let mut volume = None;
            if let Some(i) = app.island.as_mut() {
                if i.fb.rect.is_some() {
                    i.fb.pressed = true;
                    redraw();
                }
                // Pressing the volume bar sets the volume there at once; holding
                // and moving drags it.
                if i.open {
                    volume = i.volume_at(x, y, false);
                    if volume.is_some() {
                        i.dragging_volume = true;
                        unsafe {
                            SetCapture(hwnd);
                        }
                    }
                }
            }
            if let Some(p) = volume {
                app.island_action(cards::Action::SetVolume(p));
            }
            Some(LRESULT(0))
        }
        WM_CAPTURECHANGED => {
            if let Some(i) = app.island.as_mut() {
                i.dragging_volume = false;
            }
            None
        }
        WM_LBUTTONUP => {
            let (x, y) = xy(lparam);
            if app.island.as_ref().is_some_and(|i| i.dragging_volume) {
                // The volume was already set while pressing and dragging.
                if let Some(i) = app.island.as_mut() {
                    i.dragging_volume = false;
                    i.fb.pressed = false;
                }
                unsafe {
                    let _ = ReleaseCapture();
                    // Watch for the mouse leaving again, and if it was let go
                    // outside the island, close it like leaving it would.
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    SetTimer(app.controller(), TIMER_ISLAND_CLOSE, 350, None);
                }
                redraw();
                return Some(LRESULT(0));
            }
            let action = app.island.as_mut().and_then(|i| {
                i.fb.pressed = false;
                i.hit_test(x, y)
            });
            redraw();
            if let Some(a) = action {
                app.island_action(a);
            }
            Some(LRESULT(0))
        }
        _ => None,
    }
}

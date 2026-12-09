//! What's playing, from Windows' own media controls (the same source as the
//! volume flyout): any app that shows there, Spotify, browsers, Media Player.
//! Runs on its own thread because Windows answers these questions slowly.

use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlayStatus,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

#[derive(Clone, Default, PartialEq)]
pub struct NowPlaying {
    pub title: String,
    pub artist: String,
    /// The app playing it, e.g. "Spotify" (cleaned from Windows' app id).
    pub app: String,
    pub playing: bool,
}

#[derive(Clone, Copy)]
pub enum Command {
    PlayPause,
    Next,
    Previous,
}

static LATEST: Mutex<Option<Option<NowPlaying>>> = Mutex::new(None);
/// Look more often while someone is looking (the island is open).
pub static WATCHED: AtomicBool = AtomicBool::new(false);

/// Starts the reader. `notify` is called (from the reader's thread) whenever
/// what's playing changes; then `take()` the news on the main thread.
pub fn start(notify: impl Fn() + Send + 'static) -> Sender<Command> {
    let (tx, rx) = channel::<Command>();
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(manager) = Manager::RequestAsync().and_then(|op| op.get()) else { return };
        let mut last: Option<NowPlaying> = None;
        loop {
            let now = read(&manager);
            if now != last {
                last = now.clone();
                if let Ok(mut g) = LATEST.lock() {
                    *g = Some(now);
                }
                notify();
            }
            let wait = if WATCHED.load(Ordering::SeqCst) { 700 } else { 2500 };
            match rx.recv_timeout(Duration::from_millis(wait)) {
                Ok(cmd) => {
                    if let Ok(s) = manager.GetCurrentSession() {
                        let op = match cmd {
                            Command::PlayPause => s.TryTogglePlayPauseAsync(),
                            Command::Next => s.TrySkipNextAsync(),
                            Command::Previous => s.TrySkipPreviousAsync(),
                        };
                        let _ = op.and_then(|o| o.get());
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    tx
}

fn read(manager: &Manager) -> Option<NowPlaying> {
    let s = manager.GetCurrentSession().ok()?;
    let props = s.TryGetMediaPropertiesAsync().ok()?.get().ok()?;
    let title = props.Title().ok()?.to_string();
    if title.is_empty() {
        return None;
    }
    let playing = s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()).map(|st| st == PlayStatus::Playing).unwrap_or(false);
    Some(NowPlaying {
        title,
        artist: props.Artist().map(|a| a.to_string()).unwrap_or_default(),
        app: app_name(&s.SourceAppUserModelId().map(|a| a.to_string()).unwrap_or_default()),
        playing,
    })
}

/// "Spotify.exe" → "Spotify"; "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify" → "Spotify".
fn app_name(id: &str) -> String {
    let last = id.rsplit(['!', '\\', '.']).find(|p| !p.is_empty() && !p.eq_ignore_ascii_case("exe")).unwrap_or(id);
    let name = match last.to_ascii_lowercase().as_str() {
        "msedge" => "Edge",
        "chrome" => "Chrome",
        "firefox" => "Firefox",
        "app" => "Media Player",
        _ => last,
    };
    let mut c = name.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// The latest change, if any since the last call: Some(None) = nothing playing now.
pub fn take() -> Option<Option<NowPlaying>> {
    LATEST.lock().ok().and_then(|mut g| g.take())
}

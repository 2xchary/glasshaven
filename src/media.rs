//! What's playing, from Windows' own media controls (the same source as the
//! volume flyout): any app that shows there, Spotify, browsers, Media Player.
//! Runs on its own thread because Windows answers these questions slowly.

use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlayStatus,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

#[derive(Clone, Default)]
pub struct NowPlaying {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// The app playing it, e.g. "Spotify" (cleaned from Windows' app id).
    pub app: String,
    pub playing: bool,
    /// The cover art, saved to a temp file (None if the app gives none).
    pub cover: Option<String>,
    /// How far in, in milliseconds, as of `at`.
    pub position_ms: i64,
    /// Song length in milliseconds; 0 when the app doesn't say.
    pub duration_ms: i64,
    pub at: Option<Instant>,
}

impl NowPlaying {
    /// How far in right now, in milliseconds.
    pub fn position_now(&self) -> i64 {
        let ran = if self.playing { self.at.map_or(0, |t| t.elapsed().as_millis() as i64) } else { 0 };
        let p = self.position_ms + ran;
        if self.duration_ms > 0 { p.clamp(0, self.duration_ms) } else { p.max(0) }
    }

    fn same_track(&self, o: &NowPlaying) -> bool {
        self.title == o.title && self.artist == o.artist && self.album == o.album && self.app == o.app
    }
}

/// Changed enough to repaint: another song, play/pause, new art, or a jump in position.
impl PartialEq for NowPlaying {
    fn eq(&self, o: &NowPlaying) -> bool {
        self.same_track(o)
            && self.playing == o.playing
            && self.cover == o.cover
            && self.duration_ms == o.duration_ms
            && (self.position_now() - o.position_now()).abs() < 3000
    }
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
            let now = read(&manager, &last);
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

fn read(manager: &Manager, last: &Option<NowPlaying>) -> Option<NowPlaying> {
    let s = manager.GetCurrentSession().ok()?;
    let props = s.TryGetMediaPropertiesAsync().ok()?.get().ok()?;
    let title = props.Title().ok()?.to_string();
    if title.is_empty() {
        return None;
    }
    let playing = s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()).map(|st| st == PlayStatus::Playing).unwrap_or(false);
    let mut np = NowPlaying {
        title,
        artist: props.Artist().map(|a| a.to_string()).unwrap_or_default(),
        album: props.AlbumTitle().map(|a| a.to_string()).unwrap_or_default(),
        app: app_name(&s.SourceAppUserModelId().map(|a| a.to_string()).unwrap_or_default()),
        playing,
        ..Default::default()
    };
    // Where in the song: the app's last report, moved on by the time since then.
    if let Ok(t) = s.GetTimelineProperties() {
        let span = |r: windows::core::Result<windows::Foundation::TimeSpan>| r.map(|d| d.Duration / 10_000).unwrap_or(0);
        let (start, end, pos) = (span(t.StartTime()), span(t.EndTime()), span(t.Position()));
        np.duration_ms = (end - start).max(0);
        np.position_ms = pos - start;
        if playing {
            if let Ok(updated) = t.LastUpdatedTime() {
                let now = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
                let now = ((now.dwHighDateTime as i64) << 32 | now.dwLowDateTime as i64) / 10_000;
                let since = now - updated.UniversalTime / 10_000;
                if (0..6 * 3600 * 1000).contains(&since) {
                    np.position_ms += since;
                }
            }
        }
        np.at = Some(Instant::now());
    }
    // Cover art: kept while the song stays the same; fetched again if it had none yet.
    np.cover = match last {
        Some(l) if l.same_track(&np) && l.cover.is_some() => l.cover.clone(),
        _ => {
            let old = last.as_ref().and_then(|l| l.cover.clone());
            let new = save_cover(&props);
            if let Some(o) = old.filter(|o| Some(o) != new.as_ref()) {
                let _ = std::fs::remove_file(o);
            }
            new
        }
    };
    Some(np)
}

/// Writes the song's thumbnail to a temp file and returns its path.
fn save_cover(props: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties) -> Option<String> {
    use windows::core::Interface;
    use windows::Storage::Streams::{DataReader, IInputStream};
    let stream = props.Thumbnail().ok()?.OpenReadAsync().ok()?.get().ok()?;
    let size = stream.Size().ok()?;
    if size == 0 || size > 20_000_000 {
        return None;
    }
    let reader = DataReader::CreateDataReader(&stream.cast::<IInputStream>().ok()?).ok()?;
    let got = reader.LoadAsync(size as u32).ok()?.get().ok()?;
    let mut buf = vec![0u8; got as usize];
    reader.ReadBytes(&mut buf).ok()?;
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("glasshaven-cover-{}-{n}.img", std::process::id()));
    std::fs::write(&path, &buf).ok()?;
    Some(path.to_string_lossy().into_owned())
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

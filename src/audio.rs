//! The speakers' volume and mute, read and set through Windows' own volume
//! control. The connection is kept and made again if the output changes
//! (headphones plugged in, Bluetooth connecting).

use std::cell::RefCell;

use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eMultimedia, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

thread_local! {
    static ENDPOINT: RefCell<Option<IAudioEndpointVolume>> = const { RefCell::new(None) };
}

/// Lets go of Windows' volume object. Call before COM shuts down, or
/// releasing it later crashes the process on exit.
pub fn release() {
    ENDPOINT.with(|e| *e.borrow_mut() = None);
}

fn connect() -> Option<IAudioEndpointVolume> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let speakers = devices.GetDefaultAudioEndpoint(eRender, eMultimedia).ok()?;
        speakers.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()
    }
}

/// Runs `f` on the current output, reconnecting once if the old one is gone.
fn with<R>(f: impl Fn(&IAudioEndpointVolume) -> windows::core::Result<R>) -> Option<R> {
    ENDPOINT.with(|e| {
        let mut e = e.borrow_mut();
        if e.is_none() {
            *e = connect();
        }
        if let Some(Ok(r)) = e.as_ref().map(&f) {
            return Some(r);
        }
        *e = connect();
        e.as_ref().map(&f).and_then(|r| r.ok())
    })
}

/// (level 0-100, muted)
pub fn get() -> Option<(u8, bool)> {
    let level = with(|v| unsafe { v.GetMasterVolumeLevelScalar() })?;
    let muted = with(|v| unsafe { v.GetMute() }).map(|m| m.0 != 0).unwrap_or(false);
    Some(((level * 100.0).round() as u8, muted))
}

pub fn set_level(percent: u8) {
    let level = percent.min(100) as f32 / 100.0;
    with(|v| unsafe { v.SetMasterVolumeLevelScalar(level, std::ptr::null()) });
    if percent > 0 {
        with(|v| unsafe { v.SetMute(false, std::ptr::null()) });
    }
}

pub fn set_muted(muted: bool) {
    with(|v| unsafe { v.SetMute(muted, std::ptr::null()) });
}

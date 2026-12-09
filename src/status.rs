//! Clock and battery for the right side of the dock.

use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::core::w;
use windows::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ};
use windows::Win32::System::SystemInformation::GetLocalTime;

#[derive(Default, PartialEq, Clone)]
pub struct Status {
    pub time: String,
    pub date: String,
    pub battery: Option<u8>,
    pub charging: bool,
    /// Windows has installed updates and is waiting for a restart.
    pub restart_needed: bool,
    /// Some(true) online, Some(false) offline, None if it could not be read.
    pub online: Option<bool>,
    /// Speakers: (level 0-100, muted).
    pub volume: Option<(u8, bool)>,
}

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

impl Status {
    pub fn now() -> Self {
        let t = unsafe { GetLocalTime() };
        let hour12 = match t.wHour % 12 {
            0 => 12,
            h => h,
        };
        let ampm = if t.wHour < 12 { "AM" } else { "PM" };
        let mut power = SYSTEM_POWER_STATUS::default();
        let has_power = unsafe { GetSystemPowerStatus(&mut power).is_ok() };
        let battery = if has_power && power.BatteryFlag & 128 == 0 && power.BatteryLifePercent <= 100 {
            Some(power.BatteryLifePercent)
        } else {
            None
        };
        Status {
            time: format!("{hour12}:{:02} {ampm}", t.wMinute),
            date: format!("{}, {} {}", DAYS[t.wDayOfWeek as usize % 7], MONTHS[(t.wMonth as usize + 11) % 12], t.wDay),
            battery,
            charging: has_power && power.ACLineStatus == 1,
            restart_needed: restart_needed(),
            online: online(),
            volume: crate::audio::get(),
        }
    }

    /// Milliseconds until the clock next changes (the start of the next minute).
    pub fn ms_to_next_minute() -> u32 {
        let t = unsafe { GetLocalTime() };
        let into = t.wSecond as u32 * 1000 + t.wMilliseconds as u32;
        60_000u32.saturating_sub(into).max(200) + 50
    }
}

/// Whether Windows says this PC can reach the internet.
fn online() -> Option<bool> {
    use windows::Win32::Networking::NetworkListManager::{INetworkListManager, NetworkListManager};
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    NLM.with(|n| {
        let mut n = n.borrow_mut();
        if n.is_none() {
            *n = unsafe { CoCreateInstance::<_, INetworkListManager>(&NetworkListManager, None, CLSCTX_ALL).ok() };
        }
        n.as_ref().and_then(|n| unsafe { n.IsConnectedToInternet().ok() }).map(|b| b.as_bool())
    })
}

thread_local! {
    static NLM: std::cell::RefCell<Option<windows::Win32::Networking::NetworkListManager::INetworkListManager>> =
        const { std::cell::RefCell::new(None) };
}

/// Lets go of Windows' network object before COM shuts down (see audio::release).
pub fn release() {
    NLM.with(|n| *n.borrow_mut() = None);
}

/// The same flags Windows itself sets while updates wait for a restart.
fn restart_needed() -> bool {
    let keys = [
        w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\WindowsUpdate\\Auto Update\\RebootRequired"),
        w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Component Based Servicing\\RebootPending"),
    ];
    keys.iter().any(|&key| unsafe {
        let mut h = HKEY::default();
        let found = RegOpenKeyExW(HKEY_LOCAL_MACHINE, key, 0, KEY_READ, &mut h).is_ok();
        if found {
            let _ = RegCloseKey(h);
        }
        found
    })
}

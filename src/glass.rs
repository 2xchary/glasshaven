//! See-through blurred glass behind a window, with a tint we choose.
//!
//! Uses user32's SetWindowCompositionAttribute (the same call TranslucentTB and
//! other taskbar tools use). It is not in the public headers, so it is looked
//! up at runtime; if it is ever missing, the window just stays plain.

use std::ffi::c_void;

use windows::core::{s, w};
use windows::Win32::Foundation::{BOOL, HWND};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

/// Tint as (red, green, blue, opacity 0-255). Low opacity = more see-through.
/// Matches the draft: a deep violet at about 15%.
pub const TINT: (u8, u8, u8, u8) = (16, 12, 36, 40);


#[repr(C)]
struct AccentPolicy {
    state: u32,
    flags: u32,
    gradient_abgr: u32,
    animation: u32,
}

#[repr(C)]
struct CompositionData {
    attribute: u32,
    data: *mut c_void,
    size: usize,
}

const WCA_ACCENT_POLICY: u32 = 19;
const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;
const ACCENT_ENABLE_BLURBEHIND: u32 = 3;

type SetWca = unsafe extern "system" fn(HWND, *mut CompositionData) -> BOOL;

pub fn apply(hwnd: HWND, tint: (u8, u8, u8, u8)) {
    set_accent(hwnd, ACCENT_ENABLE_ACRYLICBLURBEHIND, tint);
}

/// Lighter glass: blur and tint only.
pub fn apply_blur(hwnd: HWND) {
    // Flags 0: Windows draws the blur alone, without a colour layer. (With the
    // colour flag this mode turns black on these windows; tested on this PC.)
    set_accent_flags(hwnd, ACCENT_ENABLE_BLURBEHIND, 0, (0, 0, 0, 0));
}

fn set_accent(hwnd: HWND, state: u32, tint: (u8, u8, u8, u8)) {
    set_accent_flags(hwnd, state, 2, tint);
}

fn set_accent_flags(hwnd: HWND, state: u32, flags: u32, (r, g, b, a): (u8, u8, u8, u8)) {
    unsafe {
        let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else { return };
        let Some(proc) = GetProcAddress(user32, s!("SetWindowCompositionAttribute")) else { return };
        let set: SetWca = std::mem::transmute(proc);
        let mut policy = AccentPolicy {
            state,
            flags,
            gradient_abgr: (a as u32) << 24 | (b as u32) << 16 | (g as u32) << 8 | r as u32,
            animation: 0,
        };
        let mut data = CompositionData {
            attribute: WCA_ACCENT_POLICY,
            data: &mut policy as *mut _ as *mut c_void,
            size: std::mem::size_of::<AccentPolicy>(),
        };
        let _ = set(hwnd, &mut data);
    }
}

/// True while Windows' Energy Saver is on. It switches the blur off, so the glass
/// would turn black: windows paint a solid violet instead.
pub static SOLID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static NOTIFY: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static NOTIFY_MSG: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// How bright the wallpaper is, 0 to 1000 (measured by Gfx::refresh_backdrop;
/// 0 until then). On a light wallpaper the washes get thicker so white text
/// and icons on the glass still read; on a dark one they stay thin.
static BACKDROP: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Records the wallpaper's brightness (0 to 1). True if the washes changed.
pub fn set_backdrop(brightness: f32) -> bool {
    let v = (brightness.clamp(0.0, 1.0) * 1000.0) as u32;
    BACKDROP.swap(v, std::sync::atomic::Ordering::SeqCst) != v
}

/// Extra wash for a light wallpaper: 0 up to middling brightness, rising to 1
/// for a nearly white one.
fn lightness() -> f32 {
    let b = BACKDROP.load(std::sync::atomic::Ordering::Relaxed) as f32 / 1000.0;
    ((b - 0.40) / 0.45).clamp(0.0, 1.0)
}

/// The violet painted over the glass (a thin wash, or solid under Energy Saver).
pub fn wash() -> windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
    if SOLID.load(std::sync::atomic::Ordering::Relaxed) {
        crate::gfx::rgba(36, 26, 66, 0.97)
    } else {
        crate::gfx::rgba(40, 26, 76, 0.26 + 0.30 * lightness())
    }
}

/// The dock pods' wash: the same violet, much thinner than the cards', so the
/// pods read as floating clear glass. Solid like the cards under Energy Saver.
pub fn dock_wash() -> windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
    if SOLID.load(std::sync::atomic::Ordering::Relaxed) {
        wash()
    } else {
        crate::gfx::rgba(40, 26, 76, 0.10 + 0.38 * lightness())
    }
}

unsafe extern "system" fn on_power_mode(mode: windows::Win32::System::Power::EFFECTIVE_POWER_MODE, _: *const c_void) {
    let saver = mode == windows::Win32::System::Power::EffectivePowerModeBatterySaver;
    let was = SOLID.swap(saver, std::sync::atomic::Ordering::SeqCst);
    if was != saver {
        let hwnd = HWND(NOTIFY.load(std::sync::atomic::Ordering::SeqCst) as _);
        let msg = NOTIFY_MSG.load(std::sync::atomic::Ordering::SeqCst);
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                hwnd,
                msg,
                windows::Win32::Foundation::WPARAM(0),
                windows::Win32::Foundation::LPARAM(0),
            );
        }
    }
}

/// Watches Energy Saver; posts `msg` to `hwnd` when it turns on or off.
pub fn watch_power(hwnd: HWND, msg: u32) {
    NOTIFY.store(hwnd.0 as isize, std::sync::atomic::Ordering::SeqCst);
    NOTIFY_MSG.store(msg, std::sync::atomic::Ordering::SeqCst);
    let mut handle: *mut c_void = std::ptr::null_mut();
    unsafe {
        let _ = windows::Win32::System::Power::PowerRegisterForEffectivePowerModeNotifications(
            windows::Win32::System::Power::EFFECTIVE_POWER_MODE_V2,
            Some(on_power_mode),
            None,
            &mut handle,
        );
    }
}

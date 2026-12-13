//! The Windows key. Tapping Win on its own opens Homebase's launcher instead
//! of Start; Win shortcuts (Win+E, Win+V, Win+Shift+S, ...) still go to
//! Windows untouched.
//!
//! How: a low-level keyboard hook watches Win. If Win goes down and comes back
//! up with no other key in between, the real Win key-up is held back and
//! replaced by "unassigned key down/up, then Win up". Windows only opens Start
//! for a lone Win press, so it stays shut, and the launcher is opened instead.
//!
//! The hook runs on its own thread that does nothing else, so it is never
//! slowed by drawing or file scans on the main thread (Windows removes hooks
//! that answer too slowly, and every keypress waits on it).

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_LWIN, VK_RWIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PostMessageW, SetWindowsHookExW, TranslateMessage, HHOOK,
    KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_SYSKEYDOWN,
};

/// Tag on keys Homebase sends itself, so the hook lets them straight through.
pub const MAGIC: usize = 0x484F_4D45; // "HOME"
/// An unassigned key code, used to make Windows think Win was a shortcut.
pub const MASK_KEY: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);

/// Off while the real taskbar is back: then Win opens the real Start.
pub static ENABLED: AtomicBool = AtomicBool::new(true);
/// On while a full-screen game is in front: Win goes to Windows untouched, so
/// the launcher never pops up over (and knocks out) a game. Kept apart from
/// ENABLED, which belongs to the old-taskbar mode.
pub static GAME: AtomicBool = AtomicBool::new(false);
static WIN_DOWN: AtomicBool = AtomicBool::new(false);
static OTHER_KEY: AtomicBool = AtomicBool::new(false);
static TARGET: AtomicIsize = AtomicIsize::new(0);
static TARGET_MSG: AtomicU32 = AtomicU32::new(0);

/// Starts watching. `msg` is posted to `target` each time Win is tapped alone.
pub fn start(target: HWND, msg: u32) {
    TARGET.store(target.0 as isize, Ordering::SeqCst);
    TARGET_MSG.store(msg, Ordering::SeqCst);
    std::thread::spawn(|| unsafe {
        let hmod = GetModuleHandleW(None).unwrap_or_default();
        let Ok(hook) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), hmod, 0) else {
            eprintln!("could not watch the Windows key");
            return;
        };
        let _keep: HHOOK = hook;
        let mut m = MSG::default();
        while GetMessageW(&mut m, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    });
}

unsafe extern "system" fn on_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if k.dwExtraInfo != MAGIC && ENABLED.load(Ordering::SeqCst) {
            let game = GAME.load(Ordering::SeqCst);
            let down = wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN;
            let vk = VIRTUAL_KEY(k.vkCode as u16);
            // Alt+Tab opens the wheel (see wheel.rs). 0x20 = LLKHF_ALTDOWN.
            // Not over a game: there Alt+Tab stays with Windows.
            if !game && crate::wheel::hook(vk, down, k.flags.0 & 0x20 != 0) {
                return LRESULT(1);
            }
            if vk == VK_LWIN || vk == VK_RWIN {
                if down {
                    if !WIN_DOWN.swap(true, Ordering::SeqCst) {
                        OTHER_KEY.store(false, Ordering::SeqCst);
                    }
                } else if WIN_DOWN.swap(false, Ordering::SeqCst) && !OTHER_KEY.load(Ordering::SeqCst) {
                    // A lone tap: hide it from Start, then open the launcher.
                    // WPARAM 1 = over a game: the app lets the game step aside first.
                    send(&[(MASK_KEY, false), (MASK_KEY, true), (vk, true)]);
                    let target = HWND(TARGET.load(Ordering::SeqCst) as _);
                    let from_game = WPARAM(game as usize);
                    let _ = unsafe { PostMessageW(target, TARGET_MSG.load(Ordering::SeqCst), from_game, LPARAM(0)) };
                    return LRESULT(1);
                }
            } else if down && WIN_DOWN.load(Ordering::SeqCst) {
                OTHER_KEY.store(true, Ordering::SeqCst);
            }
        }
    }
    unsafe { CallNextHookEx(HHOOK::default(), code, wparam, lparam) }
}

/// Sends keys tagged as Homebase's own: (key, is_key_up).
pub fn send(keys: &[(VIRTUAL_KEY, bool)]) {
    let inputs: Vec<INPUT> = keys
        .iter()
        .map(|&(vk, up)| {
            let mut flags = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
            if vk == VK_LWIN || vk == VK_RWIN {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: flags, dwExtraInfo: MAGIC, ..Default::default() } },
            }
        })
        .collect();
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

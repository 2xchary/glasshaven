//! What Claude Code is doing. Claude Code keeps one small JSON file per open
//! session in ~/.claude/sessions with its process number and a status word
//! ("busy", "waiting" for you, "idle", ...). Only those two fields are read;
//! nothing else in the files (and none of the .key files) is touched.

use std::collections::HashMap;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Working,
    NeedsYou,
    Idle,
}

#[derive(Clone, Default, PartialEq)]
pub struct Claude {
    pub working: usize,
    pub needs_you: usize,
    pub open: usize,
}

/// Every running session: process number → state.
pub fn sessions() -> HashMap<u32, State> {
    let mut out = HashMap::new();
    let Ok(home) = std::env::var("USERPROFILE") else { return out };
    let Ok(dir) = std::fs::read_dir(std::path::Path::new(&home).join(".claude").join("sessions")) else { return out };
    for e in dir.flatten() {
        let path = e.path();
        if path.extension().map(|x| x != "json").unwrap_or(true) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let Some(pid) = field(&text, "\"pid\":").and_then(|v| v.split(|c: char| !c.is_ascii_digit()).next()?.parse::<u32>().ok())
        else {
            continue;
        };
        let word = field(&text, "\"status\":\"").and_then(|v| v.split('"').next()).unwrap_or("");
        if !alive(pid) {
            continue;
        }
        let state = match word {
            "busy" => State::Working,
            "waiting" => State::NeedsYou,
            _ => State::Idle,
        };
        out.insert(pid, state);
    }
    out
}

pub fn summary(s: &HashMap<u32, State>) -> Claude {
    Claude {
        working: s.values().filter(|v| **v == State::Working).count(),
        needs_you: s.values().filter(|v| **v == State::NeedsYou).count(),
        open: s.len(),
    }
}

fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.find(key).map(|i| &text[i + key.len()..])
}

fn alive(pid: u32) -> bool {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code).is_ok();
        let _ = CloseHandle(h);
        ok && code == 259 // still running
    }
}

/// The program using the most memory right now, by name (for the "slowing
/// the laptop down" alert).
pub fn biggest_app() -> Option<String> {
    use windows::Win32::System::ProcessStatus::{EnumProcesses, GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::{QueryFullProcessImageNameW, PROCESS_NAME_FORMAT};
    unsafe {
        let mut pids = vec![0u32; 2048];
        let mut bytes = 0u32;
        EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut bytes).ok()?;
        pids.truncate(bytes as usize / 4);
        let mut best: Option<(usize, String)> = None;
        for pid in pids {
            let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { continue };
            let mut m = PROCESS_MEMORY_COUNTERS::default();
            let ok = GetProcessMemoryInfo(h, &mut m, std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32).is_ok();
            if ok && best.as_ref().map(|b| m.WorkingSetSize > b.0).unwrap_or(true) {
                let mut buf = [0u16; 260];
                let mut n = buf.len() as u32;
                if QueryFullProcessImageNameW(h, PROCESS_NAME_FORMAT(0), windows::core::PWSTR(buf.as_mut_ptr()), &mut n).is_ok() {
                    let path = String::from_utf16_lossy(&buf[..n as usize]);
                    let name = std::path::Path::new(&path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or(path);
                    best = Some((m.WorkingSetSize, name));
                }
            }
            let _ = CloseHandle(h);
        }
        best.map(|b| b.1)
    }
}

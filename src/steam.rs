//! Your installed Steam games, read from Steam's own files (no sign-in).

use std::path::{Path, PathBuf};

use windows::core::w;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};

#[derive(Clone, Debug)]
pub struct Game {
    pub appid: String,
    pub name: String,
    pub last_played: u64,
    pub cover: Option<String>,
}

/// Steam's own tools and runtimes, which aren't games.
const NOT_GAMES: [&str; 6] = ["228980", "1070560", "1391110", "1628350", "1493710", "2180100"];

fn steam_dir() -> Option<PathBuf> {
    let mut buf = [0u16; 520];
    let mut len = (buf.len() * 2) as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Valve\\Steam"),
            w!("SteamPath"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut len),
        )
        .ok()
        .ok()?;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

/// Every `"key"  "value"` pair on one line of a Steam .vdf/.acf file.
fn pairs(text: &str) -> impl Iterator<Item = (String, String)> + '_ {
    text.lines().filter_map(|line| {
        let parts: Vec<&str> = line.split('"').collect();
        // `"key"		"value"` splits into ["", key, ws, value, ""]
        if parts.len() >= 5 {
            Some((parts[1].to_string(), parts[3].replace("\\\\", "\\")))
        } else {
            None
        }
    })
}

pub fn games() -> Vec<Game> {
    let Some(steam) = steam_dir() else { return Vec::new() };
    let mut libraries = vec![steam.clone()];
    if let Ok(text) = std::fs::read_to_string(steam.join("steamapps").join("libraryfolders.vdf")) {
        for (k, v) in pairs(&text) {
            if k == "path" {
                let p = PathBuf::from(v);
                if !libraries.iter().any(|l| same_path(l, &p)) {
                    libraries.push(p);
                }
            }
        }
    }
    let cache = steam.join("appcache").join("librarycache");
    let mut games = Vec::new();
    for lib in libraries {
        let Ok(entries) = std::fs::read_dir(lib.join("steamapps")) else { continue };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
            let (mut appid, mut title, mut last, mut flags) = (String::new(), String::new(), 0u64, 0u32);
            for (k, v) in pairs(&text) {
                match k.as_str() {
                    "appid" => appid = v,
                    "name" => title = v,
                    "LastPlayed" => last = v.parse().unwrap_or(0),
                    "StateFlags" => flags = v.parse().unwrap_or(0),
                    _ => {}
                }
            }
            // StateFlags bit 4 = fully installed.
            if appid.is_empty() || flags & 4 == 0 || NOT_GAMES.contains(&appid.as_str()) {
                continue;
            }
            let cover = find_cover(&cache.join(&appid));
            games.push(Game { appid, name: title, last_played: last, cover });
        }
    }
    games.sort_by(|a, b| b.last_played.cmp(&a.last_played).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    games
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase().replace('/', "\\").trim_end_matches('\\')
        == b.to_string_lossy().to_lowercase().replace('/', "\\").trim_end_matches('\\')
}

/// The tall cover picture. Newer Steam versions put it in a hashed subfolder.
fn find_cover(dir: &Path) -> Option<String> {
    let mut found: Vec<PathBuf> = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                found.push(p);
            }
        }
    }
    let named = |n: &str| found.iter().find(|p| p.file_name().map(|f| f == n).unwrap_or(false));
    named("library_600x900.jpg")
        .or_else(|| named("library_capsule.jpg"))
        .or_else(|| named("library_header.jpg"))
        .or_else(|| named("header.jpg"))
        .map(|p| p.to_string_lossy().to_string())
}

pub fn launch_url(appid: &str) -> String {
    format!("steam://rungameid/{appid}")
}

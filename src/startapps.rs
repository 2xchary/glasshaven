//! What the launcher can open: every app Windows knows about (the same list
//! Start's "All apps" shows, Store apps included), recent files, and the
//! usual folders.

use std::path::PathBuf;

use windows::core::GUID;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    IEnumShellItems, IShellItem, SHGetKnownFolderItem, SHGetKnownFolderPath, BHID_EnumItems, FOLDERID_AppsFolder,
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Recent,
    FOLDERID_Videos, KF_FLAG_DEFAULT, KNOWN_FOLDER_FLAG, SIGDN, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
};

#[derive(Clone)]
pub struct Entry {
    pub name: String,
    /// What to open: "shell:AppsFolder\..." for apps, a path otherwise.
    pub target: String,
    pub kind: &'static str,
}

/// Every installed app. Needs COM on the calling thread.
pub fn apps() -> Vec<Entry> {
    let mut out = Vec::new();
    unsafe {
        let Ok(folder) = SHGetKnownFolderItem::<_, IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, HANDLE::default())
        else {
            return out;
        };
        let Ok(list) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return out };
        loop {
            let mut item = [None];
            let mut got = 0u32;
            if list.Next(&mut item, Some(&mut got)).is_err() || got == 0 {
                break;
            }
            let Some(item) = item[0].take() else { break };
            let (Some(name), Some(id)) = (display(&item, SIGDN_NORMALDISPLAY), display(&item, SIGDN_PARENTRELATIVEPARSING)) else {
                continue;
            };
            if is_clutter(&name, &id) {
                continue;
            }
            out.push(Entry { name, target: format!("shell:AppsFolder\\{id}"), kind: "App" });
        }
    }
    out.sort_by_key(|e| e.name.to_lowercase());
    out.dedup_by(|a, b| a.name.eq_ignore_ascii_case(&b.name));
    out
}

unsafe fn display(item: &IShellItem, how: SIGDN) -> Option<String> {
    unsafe {
        let p = item.GetDisplayName(how).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// Uninstallers, help pages and web links that Start lists next to real apps.
fn is_clutter(name: &str, id: &str) -> bool {
    let n = name.to_lowercase();
    let id = id.to_lowercase();
    n.starts_with("uninstall")
        || id.starts_with("http")
        || id.ends_with(".url")
        || id.ends_with(".html")
        || id.ends_with(".htm")
        || id.ends_with(".txt")
        || id.ends_with(".chm")
        || id.ends_with(".pdf")
        || ["website", "documentation", "release notes", "faqs", "readme", "read me", "help"]
            .iter()
            .any(|w| n.contains(w))
}

pub fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), HANDLE::default()).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

/// Documents, Downloads, Desktop, Pictures, Videos, Music.
pub fn quick_folders() -> Vec<Entry> {
    [
        ("Documents", &FOLDERID_Documents),
        ("Downloads", &FOLDERID_Downloads),
        ("Desktop", &FOLDERID_Desktop),
        ("Pictures", &FOLDERID_Pictures),
        ("Videos", &FOLDERID_Videos),
        ("Music", &FOLDERID_Music),
    ]
    .into_iter()
    .filter_map(|(name, id)| {
        let p = known_folder(id)?;
        Some(Entry { name: name.into(), target: p.to_string_lossy().into(), kind: "Folder" })
    })
    .collect()
}

/// Files Windows remembers opening, newest first.
pub fn recent_files(max: usize) -> Vec<Entry> {
    let Some(dir) = known_folder(&FOLDERID_Recent) else { return Vec::new() };
    let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new() };
    let mut list: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter(|e| e.path().extension().map(|x| x.eq_ignore_ascii_case("lnk")).unwrap_or(false))
        // Windows also records system links here ("ms-screenclip:", "ms-gamingoverlay:").
        .filter(|e| !e.file_name().to_string_lossy().to_ascii_lowercase().starts_with("ms-"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    list.sort_by(|a, b| b.0.cmp(&a.0));
    list.into_iter()
        .take(max)
        .map(|(_, p)| {
            let name = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            // A shortcut to a folder is usually named like the folder, without a dot.
            let kind = if name.contains('.') { "File" } else { "Folder" };
            Entry { name, target: p.to_string_lossy().into(), kind }
        })
        .collect()
}

/// How well `name` matches what was typed: lower is better, None = no match.
pub fn score(name: &str, query: &str) -> Option<u32> {
    let n = name.to_lowercase();
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(3);
    }
    if n.starts_with(&q) {
        return Some(0);
    }
    if n.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(&q)) {
        return Some(1);
    }
    // Initials, e.g. "vsc" for Visual Studio Code.
    let initials: String = n.split(|c: char| !c.is_alphanumeric()).filter_map(|w| w.chars().next()).collect();
    if initials.starts_with(&q) {
        return Some(1);
    }
    if n.contains(&q) {
        return Some(2);
    }
    None
}

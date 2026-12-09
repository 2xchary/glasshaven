//! The files, folders and shortcuts on your desktop (yours and the shared
//! "Public" desktop), sorted into apps, folders and files.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ItemKind {
    App,
    Folder,
    File,
}

#[derive(Clone, Debug)]
pub struct DesktopItem {
    pub name: String,
    pub path: String,
    pub kind: ItemKind,
}

/// The folders Explorer shows on the desktop: the user's own (wherever
/// Windows or OneDrive put it) and the shared Public one.
pub fn desktop_folders() -> Vec<PathBuf> {
    use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_PublicDesktop, SHGetKnownFolderPath, KNOWN_FOLDER_FLAG};
    let mut v = Vec::new();
    for id in [&FOLDERID_Desktop, &FOLDERID_PublicDesktop] {
        unsafe {
            if let Ok(p) = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None) {
                if let Ok(s) = p.to_string() {
                    v.push(PathBuf::from(s));
                }
                windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
            }
        }
    }
    v
}

pub fn list() -> Vec<DesktopItem> {
    let mut items = Vec::new();
    for dir in desktop_folders() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if name.eq_ignore_ascii_case("desktop.ini") || name.starts_with('~') || is_hidden(&path) {
                continue;
            }
            let kind = if path.is_dir() {
                ItemKind::Folder
            } else {
                match path.extension().and_then(|x| x.to_str()).map(|x| x.to_ascii_lowercase()).as_deref() {
                    Some("lnk") | Some("url") | Some("exe") | Some("appref-ms") => ItemKind::App,
                    _ => ItemKind::File,
                }
            };
            let shown = match kind {
                ItemKind::App => Path::new(&name).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or(name),
                _ => name,
            };
            items.push(DesktopItem { name: shown, path: path.to_string_lossy().to_string(), kind });
        }
    }
    items.sort_by_key(|i| i.name.to_lowercase());
    items.dedup_by(|a, b| a.name == b.name && a.kind == b.kind);
    items
}

fn is_hidden(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    std::fs::metadata(path).map(|m| m.file_attributes() & 0x2 != 0).unwrap_or(false)
}

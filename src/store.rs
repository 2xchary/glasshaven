//! Things Homebase remembers between runs: settings, the to-do list, habits
//! and water. Kept as readable JSON in %APPDATA%\Homebase, so it can also be
//! edited by hand (for example to rename habits).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub fn folder() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("Homebase")
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Config {
    /// City for the weather card, e.g. "Boston". Empty = weather off.
    #[serde(default)]
    pub city: String,
    /// A second place shown smaller under the first, e.g. "Springfield, Illinois".
    #[serde(default)]
    pub other_city: String,
    /// "fahrenheit" or "celsius".
    #[serde(default = "default_units")]
    pub units: String,
    /// Connected calendar feeds (Google Calendar, Canvas, ...). Added from the
    /// Calendar card; the links are private, like passwords.
    #[serde(default)]
    pub calendars: Vec<crate::calendar::CalendarLink>,
    /// App icons in the dock and launcher: "color" (as the apps draw them) or
    /// "monotone" (one tint that matches the glass). Also switched from the
    /// right-click menu of any app in the dock.
    #[serde(default = "default_icon_style")]
    pub icon_style: String,
    /// The monotone cut-out colour as "#RRGGBB"; empty = white.
    #[serde(default)]
    pub icon_tint: String,
}

fn default_units() -> String {
    "fahrenheit".into()
}

fn default_icon_style() -> String {
    "color".into()
}

impl Default for Config {
    fn default() -> Self {
        Config {
            city: String::new(),
            other_city: String::new(),
            units: default_units(),
            calendars: Vec::new(),
            icon_style: default_icon_style(),
            icon_tint: String::new(),
        }
    }
}

impl Config {
    pub fn monotone_icons(&self) -> bool {
        self.icon_style.trim().eq_ignore_ascii_case("monotone")
    }

    pub fn icon_tint(&self) -> u32 {
        crate::gfx::parse_hex(&self.icon_tint).unwrap_or(crate::gfx::DEFAULT_TINT)
    }

    /// Saves the icon style into config.json, keeping everything else as it is.
    pub fn save_icon_style(monotone: bool) -> bool {
        Self::save_value("icon_style", serde_json::Value::String(if monotone { "monotone" } else { "color" }.into()))
    }

    fn save_value(key: &str, value: serde_json::Value) -> bool {
        let path = folder().join("config.json");
        let mut v: serde_json::Value = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(_) => return false,
            },
            Err(_) => serde_json::to_value(Config::default()).unwrap_or_default(),
        };
        let Some(obj) = v.as_object_mut() else { return false };
        obj.insert(key.into(), value);
        let _ = std::fs::create_dir_all(folder());
        let tmp = folder().join("config.json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&v).unwrap_or_default()).is_ok() && std::fs::rename(&tmp, &path).is_ok()
    }

    /// Saves the calendar list into config.json, keeping everything else in the
    /// file as it is. False if the file could not be read as JSON (it is then
    /// left alone rather than overwritten).
    pub fn save_calendars(list: &[crate::calendar::CalendarLink]) -> bool {
        let path = folder().join("config.json");
        let mut v: serde_json::Value = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(_) => return false,
            },
            Err(_) => serde_json::to_value(Config::default()).unwrap_or_default(),
        };
        let (Some(obj), Ok(cals)) = (v.as_object_mut(), serde_json::to_value(list)) else { return false };
        obj.insert("calendars".into(), cals);
        let _ = std::fs::create_dir_all(folder());
        let tmp = folder().join("config.json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&v).unwrap_or_default()).is_ok() && std::fs::rename(&tmp, &path).is_ok()
    }

    pub fn load() -> Config {
        let path = folder().join("config.json");
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => {
                // First run: write the file so it is easy to find and fill in.
                let c = Config::default();
                let _ = std::fs::create_dir_all(folder());
                let _ = std::fs::write(&path, serde_json::to_string_pretty(&c).unwrap_or_default());
                c
            }
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Task {
    pub text: String,
    pub done: bool,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Habit {
    pub name: String,
    /// Days it was done, as "YYYY-MM-DD".
    #[serde(default)]
    pub done: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Water {
    pub day: String,
    pub glasses: u32,
    pub goal: u32,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Store {
    #[serde(default)]
    pub tasks: Vec<Task>,
    #[serde(default = "default_habits")]
    pub habits: Vec<Habit>,
    #[serde(default = "default_water")]
    pub water: Water,
    /// Launcher pins (what to open, e.g. "shell:AppsFolder..."). None until
    /// the first pin change; until then a starter set is shown.
    #[serde(default)]
    pub pinned: Option<Vec<String>>,
}

fn default_habits() -> Vec<Habit> {
    ["Read", "Run", "Stretch"].iter().map(|n| Habit { name: n.to_string(), done: Vec::new() }).collect()
}

fn default_water() -> Water {
    Water { day: String::new(), glasses: 0, goal: 8 }
}

impl Store {
    pub fn load() -> Store {
        let text = std::fs::read_to_string(folder().join("data.json")).unwrap_or_default();
        serde_json::from_str(&text)
            .unwrap_or(Store { tasks: Vec::new(), habits: default_habits(), water: default_water(), pinned: None })
    }

    pub fn save(&self) {
        let _ = std::fs::create_dir_all(folder());
        let path = folder().join("data.json");
        let tmp = folder().join("data.json.tmp");
        if std::fs::write(&tmp, serde_json::to_string_pretty(self).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }

    /// Water resets each day.
    pub fn water_today(&mut self, today: &str) -> &mut Water {
        if self.water.day != today {
            self.water.day = today.to_string();
            self.water.glasses = 0;
        }
        &mut self.water
    }
}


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
}

fn default_units() -> String {
    "fahrenheit".into()
}

impl Default for Config {
    fn default() -> Self {
        Config { city: String::new(), other_city: String::new(), units: default_units() }
    }
}

impl Config {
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

use crate::denoise::{Engine, Strength};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::path::PathBuf;

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Input device name; None = system default.
    pub input_device: Option<String>,
    pub engine: Engine,
    pub strength: Strength,
    pub enabled: bool,
    pub voice_gate: bool,
    pub monitor: bool,
    /// e.g. "Ctrl+Alt+M". Ignored on Wayland; bind `noise-cancellation --toggle-mute` instead.
    pub hotkey: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            input_device: None,
            engine: Engine::default(),
            strength: Strength::default(),
            enabled: true,
            voice_gate: false,
            monitor: false,
            hotkey: "Ctrl+Alt+M".into(),
        }
    }
}

const APP: &str = "noise-cancellation";

/// `<config dir>/<app>/config.toml`
pub fn path(app: &str) -> PathBuf {
    dirs::config_dir().unwrap_or_default().join(app).join("config.toml")
}

/// Missing or unreadable file = defaults.
pub fn load<T: DeserializeOwned + Default>(app: &str) -> T {
    std::fs::read_to_string(path(app)).ok().and_then(|s| toml::from_str(&s).ok()).unwrap_or_default()
}

pub fn save<T: Serialize>(app: &str, value: &T) {
    let p = path(app);
    let res = std::fs::create_dir_all(p.parent().unwrap())
        .and_then(|_| std::fs::write(&p, toml::to_string(value).unwrap()));
    if let Err(e) = res {
        eprintln!("can't save {}: {e}", p.display());
    }
}

impl Config {
    pub fn load() -> Self {
        load(APP)
    }

    pub fn save(&self) {
        save(APP, self)
    }

    pub fn path() -> PathBuf {
        path(APP)
    }
}

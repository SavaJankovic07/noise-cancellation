use crate::denoise::{Engine, Strength};
use serde::{Deserialize, Serialize};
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

pub fn path() -> PathBuf {
    dirs::config_dir().unwrap_or_default().join("noise-cancellation").join("config.toml")
}

impl Config {
    pub fn load() -> Self {
        std::fs::read_to_string(path()).ok().and_then(|s| toml::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        let p = path();
        let res = std::fs::create_dir_all(p.parent().unwrap())
            .and_then(|_| std::fs::write(&p, toml::to_string(self).unwrap()));
        if let Err(e) = res {
            eprintln!("can't save {}: {e}", p.display());
        }
    }
}

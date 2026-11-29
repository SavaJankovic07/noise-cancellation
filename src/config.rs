use serde::{Serialize, de::DeserializeOwned};
use std::path::PathBuf;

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

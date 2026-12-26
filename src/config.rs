use serde::{Serialize, de::DeserializeOwned};
use std::path::{Path, PathBuf};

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
        .and_then(|_| write(&p, &toml::to_string(value).unwrap()));
    if let Err(e) = res {
        eprintln!("can't save {}: {e}", p.display());
    }
}

/// Replaces the file in one step, so a crash can't leave half of one (which loads as defaults).
pub fn write(path: &Path, text: &str) -> std::io::Result<()> {
    let path = std::fs::canonicalize(path).unwrap_or(path.into()); // keep a symlink, e.g. to a dotfiles repo
    let mut tmp = path.clone().into_os_string();
    tmp.push(".tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)
}

#[cfg(all(test, unix))] // on Windows the reader itself can block the rename
mod tests {
    #[test]
    fn files_are_never_seen_half_written() {
        let dir = std::env::temp_dir().join(format!("noise-cancellation-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        let texts = ["a".repeat(500), "b".repeat(400)];
        super::write(&path, &texts[0]).unwrap();
        std::thread::scope(|s| {
            let writer = s.spawn(|| (0..2000).for_each(|i| super::write(&path, &texts[i % 2]).unwrap()));
            while !writer.is_finished() {
                let seen = std::fs::read_to_string(&path).unwrap();
                assert!(texts.contains(&seen), "read {} bytes: {seen:?}", seen.len());
            }
        });
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

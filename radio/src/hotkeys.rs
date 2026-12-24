//! Global keys (push-to-talk, mute). They run outside the GUI loop, so they work while the
//! window is closed.
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Key {
    /// X11 hotkey, and the suggested key for the Wayland portal, e.g. "F8".
    pub name: String,
    /// Windows virtual-key code; mouse buttons included.
    pub vk: u8,
}

impl Key {
    pub fn new(name: &str, vk: u8) -> Self {
        Self { name: name.into(), vk }
    }
}

impl Default for Key {
    fn default() -> Self {
        Key::new("F8", 0x77) // VK_F8
    }
}

/// Called with true on press and false on release.
pub type OnKey = Box<dyn Fn(bool) + Send + Sync>;

#[cfg_attr(windows, allow(dead_code))] // id/description are for the Wayland portal
pub struct Binding {
    pub key: Key,
    /// Portal shortcut id.
    pub id: &'static str,
    /// Shown in the desktop's shortcut settings.
    pub description: &'static str,
    pub on: OnKey,
}

/// Only report changes: X11 auto-repeat sends extra presses, which would re-fire a toggle.
fn edges(on: OnKey) -> OnKey {
    let last = AtomicBool::new(false);
    Box::new(move |down| {
        if last.swap(down, Relaxed) != down {
            on(down)
        }
    })
}

/// Windows: watches one key, or waits for the user to press the one to bind while it's 0.
#[cfg(any(windows, test))]
#[derive(Default)]
struct Poller {
    last: u8,
    was_down: bool,
    before: Option<[bool; 256]>,
}

#[cfg(any(windows, test))]
impl Poller {
    /// `down` says whether a key is down right now.
    fn step(&mut self, key: &std::sync::atomic::AtomicU8, on: &OnKey, down: impl Fn(u8) -> bool) {
        match key.load(Relaxed) {
            0 => {
                if std::mem::take(&mut self.was_down) {
                    on(false); // still held when "Bind…" was clicked
                }
                // Skip 1 (left click): that's the click on "Bind…".
                let now: [bool; 256] = std::array::from_fn(|v| v > 1 && down(v as u8));
                if let Some(prev) = self.before
                    && let Some(v) = (0..256).find(|&v| now[v] && !prev[v])
                {
                    let vk = if v == 0x1B { self.last } else { v as u8 }; // Esc cancels
                    self.was_down = now[vk as usize]; // this press only binds
                    key.store(vk, Relaxed);
                }
                self.before = Some(now);
            }
            vk => {
                (self.last, self.before) = (vk, None);
                let d = down(vk);
                if d != self.was_down {
                    self.was_down = d;
                    on(d); // only on change, so the on-screen button still works
                }
            }
        }
    }
}

#[cfg(windows)]
pub use windows::Hotkeys;

#[cfg(windows)]
mod windows {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicU8;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetKeyNameTextW, MAPVK_VK_TO_VSC, MapVirtualKeyW};

    /// Polls keys instead of registering hotkeys: works for mouse buttons, and the game
    /// still receives the key.
    pub struct Hotkeys {
        /// Per binding; 0 while waiting for the user to press the key to bind.
        keys: Vec<Arc<AtomicU8>>,
    }

    impl Hotkeys {
        pub fn new(bindings: Vec<Binding>) -> Self {
            let keys = bindings
                .into_iter()
                .map(|b| {
                    let shared = Arc::new(AtomicU8::new(b.key.vk));
                    let (key, on) = (shared.clone(), edges(b.on));
                    std::thread::spawn(move || poll(&key, &on));
                    shared
                })
                .collect();
            Self { keys }
        }

        /// The key picker for binding `i`.
        pub fn ui(&mut self, ui: &mut egui::Ui, i: usize, key: &mut Key) {
            ui.horizontal(|ui| match self.keys[i].load(Relaxed) {
                0 => {
                    ui.label("Press a key or mouse button… (Esc cancels)");
                }
                vk => {
                    key.vk = vk;
                    ui.label(format!("Key: {}", name(vk)));
                    if ui.button("Bind…").clicked() {
                        self.keys[i].store(0, Relaxed);
                    }
                }
            });
        }

        /// "Bind…" needs no explanation.
        pub fn hint(&self, _: &mut egui::Ui) {}
    }

    fn down(vk: u8) -> bool {
        // SAFETY: plain Win32 call; the high bit means "down right now".
        unsafe { GetAsyncKeyState(vk as i32) < 0 }
    }

    fn poll(key: &AtomicU8, on: &OnKey) {
        let mut poller = Poller::default();
        loop {
            poller.step(key, on, down);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    fn name(vk: u8) -> String {
        match vk {
            2 => "Right mouse".into(),
            4 => "Middle mouse".into(),
            5 => "Mouse 4 (back)".into(),
            6 => "Mouse 5 (forward)".into(),
            _ => {
                let mut buf = [0u16; 64];
                // Navigation keys, Win, Menu, Num / and Num Lock: without the flag they get the name
                // of the numpad key with the same scan code.
                let extended = matches!(vk, 0x21..=0x28 | 0x2D | 0x2E | 0x5B..=0x5D | 0x6F | 0x90) as u32;
                // SAFETY: buf outlives the call and its length is passed.
                let n = unsafe {
                    let lparam = MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) << 16 | extended << 24;
                    GetKeyNameTextW(lparam as i32, buf.as_mut_ptr(), 64)
                };
                match n > 0 {
                    true => String::from_utf16_lossy(&buf[..n as usize]),
                    false => format!("Key {vk}"),
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux::Hotkeys;

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut, Shortcut};
    use futures_util::StreamExt;
    use global_hotkey::hotkey::{HotKey, Modifiers};
    use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
    use std::sync::{Arc, Mutex};

    /// Hotkey ids and the binding each one belongs to.
    type Ids = Vec<(u32, usize)>;

    pub enum Hotkeys {
        /// global-hotkey has one event handler per process, so it looks up the binding in `ids`.
        /// `names` and `errors` are per binding.
        X11 { manager: Option<GlobalHotKeyManager>, ids: Arc<Mutex<Ids>>, hotkeys: Vec<HotKey>, names: Vec<String>, errors: Vec<String> },
        /// Wayland apps can't grab keys; the desktop's shortcut portal does it for us.
        /// `status` per binding: the bound key, or why there is none.
        Portal { status: Arc<Mutex<Vec<String>>>, failed: Arc<AtomicBool> },
    }

    impl Hotkeys {
        pub fn new(bindings: Vec<Binding>) -> Self {
            let n = bindings.len();
            if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                let status = Arc::new(Mutex::new(vec!["Connecting to the shortcut portal…".to_string(); n]));
                let failed = Arc::new(AtomicBool::new(false));
                let (s, f) = (status.clone(), failed.clone());
                std::thread::spawn(move || {
                    if let Err(e) = async_io::block_on(portal(bindings, &s)) {
                        s.lock().unwrap().fill(format!("Shortcut portal failed: {e}"));
                        f.store(true, Relaxed);
                    }
                });
                return Hotkeys::Portal { status, failed };
            }
            let manager = GlobalHotKeyManager::new().map_err(|e| eprintln!("hotkeys disabled: {e}")).ok();
            let ids = Arc::<Mutex<Ids>>::default();
            let names = bindings.iter().map(|b| b.key.name.clone()).collect();
            let ons: Vec<OnKey> = bindings.into_iter().map(|b| edges(b.on)).collect();
            let lookup = ids.clone();
            GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
                let i = lookup.lock().unwrap().iter().find(|(id, _)| *id == e.id).map(|(_, i)| *i);
                if let Some(i) = i {
                    ons[i](e.state == HotKeyState::Pressed);
                }
            }));
            let mut keys = Hotkeys::X11 { manager, ids, hotkeys: vec![], names, errors: vec![String::new(); n] };
            keys.register();
            keys
        }

        /// Replaces what's registered with the keys in `names`.
        fn register(&mut self) {
            let Hotkeys::X11 { manager: Some(manager), ids, hotkeys, names, errors } = self else { return };
            let _ = manager.unregister_all(hotkeys);
            hotkeys.clear();
            let (mut found, mut extra, mut extra_ids) = (vec![], vec![], vec![]);
            for (i, name) in names.iter().enumerate() {
                let res = name.parse::<HotKey>().map_err(|e| e.to_string());
                errors[i] = match res.and_then(|h| manager.register(h).map(|_| h).map_err(|e| e.to_string())) {
                    Ok(h) => {
                        hotkeys.push(h);
                        found.push((h.id(), i));
                        extra_ids.extend(with_modifiers(h).iter().map(|h| (h.id(), i)));
                        extra.extend(with_modifiers(h));
                        String::new()
                    }
                    Err(e) => format!("Can't use {name:?}: {e}"),
                };
            }
            // Last, so the keys themselves win: one can be the other plus Ctrl. Combinations that
            // another program has are left to it.
            let _ = manager.register_all(&extra);
            hotkeys.extend(extra);
            found.extend(extra_ids);
            *ids.lock().unwrap() = found;
        }

        /// The key picker for binding `i`. `hint` explains them all, once.
        pub fn ui(&mut self, ui: &mut egui::Ui, i: usize, key: &mut Key) {
            match self {
                Hotkeys::Portal { status, .. } => {
                    ui.label(status.lock().unwrap()[i].as_str());
                }
                Hotkeys::X11 { errors, names, .. } => {
                    let error = errors[i].clone();
                    let edit = ui.horizontal(|ui| {
                        ui.label("Key:");
                        ui.text_edit_singleline(&mut key.name)
                    });
                    if edit.inner.lost_focus() {
                        names[i].clone_from(&key.name);
                        self.register();
                    }
                    if !error.is_empty() {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                }
            }
        }

        /// How to change the keys.
        pub fn hint(&self, ui: &mut egui::Ui) {
            ui.small(match self {
                Hotkeys::Portal { failed, .. } if failed.load(Relaxed) => {
                    "Instead, bind `radio-voice-changer --ptt` (toggles push-to-talk) and \
                     `radio-voice-changer --toggle-mute` in your desktop's shortcut settings."
                }
                Hotkeys::Portal { .. } => {
                    "Change keys in System Settings → Shortcuts. For a mouse button, map it to that key \
                     (KDE: System Settings → Mouse → extra buttons)."
                }
                Hotkeys::X11 { .. } => "e.g. F8, CapsLock, Ctrl+Shift+T. Press Enter to apply. X11 can't bind mouse buttons.",
            });
        }
    }

    /// X11 only reports a key with exactly the modifiers asked for, but in a game Shift (sprint) or
    /// Ctrl (crouch) is often held already. So a plain key is also registered with those.
    pub fn with_modifiers(key: HotKey) -> Vec<HotKey> {
        if !key.mods.is_empty() {
            return vec![];
        }
        let all = [Modifiers::SHIFT, Modifiers::CONTROL, Modifiers::ALT];
        let some = |bits: usize| (0..all.len()).filter(|i| bits >> i & 1 == 1).map(|i| all[i]).collect::<Modifiers>();
        (1..1 << all.len()).map(|bits| HotKey::new(Some(some(bits)), key.key)).collect()
    }

    /// Updates the status of every binding mentioned in `shortcuts`.
    fn show(ids: &[&str], shortcuts: &[Shortcut], status: &Mutex<Vec<String>>) {
        let mut status = status.lock().unwrap();
        for s in shortcuts {
            if let Some(i) = ids.iter().position(|id| *id == s.id()) {
                status[i] = match s.trigger_description() {
                    "" => "No key set yet: assign one in System Settings → Shortcuts.".into(),
                    k => format!("Key: {k}"),
                };
            }
        }
    }

    enum Event {
        Key(String, bool),
        Changed(Vec<Shortcut>),
    }

    async fn portal(bindings: Vec<Binding>, status: &Mutex<Vec<String>>) -> ashpd::Result<()> {
        if let Err(e) = install_desktop_file() {
            eprintln!("can't write the .desktop file: {e}");
        }
        ashpd::register_host_app(crate::APP_ID.parse().expect("valid app id")).await?;
        let gs = GlobalShortcuts::new().await?;
        let session = gs.create_session(Default::default()).await?;
        let new: Vec<_> = bindings
            .iter()
            .map(|b| NewShortcut::new(b.id, b.description).preferred_trigger(b.key.name.as_str()))
            .collect();
        let bound = gs.bind_shortcuts(&session, &new, None, Default::default()).await?.response()?;
        let ids: Vec<&str> = bindings.iter().map(|b| b.id).collect();
        show(&ids, bound.shortcuts(), status);
        let ons: Vec<OnKey> = bindings.into_iter().map(|b| edges(b.on)).collect();

        let on = gs.receive_activated().await?.map(|a| Event::Key(a.shortcut_id().into(), true));
        let off = gs.receive_deactivated().await?.map(|d| Event::Key(d.shortcut_id().into(), false));
        let changed = gs.receive_shortcuts_changed().await?.map(|c| Event::Changed(c.shortcuts().to_vec()));
        let mut events = futures_util::stream::select(futures_util::stream::select(on, off), changed);
        while let Some(event) = events.next().await {
            match event {
                Event::Key(id, down) => {
                    if let Some(i) = ids.iter().position(|i| *i == id) {
                        ons[i](down);
                    }
                }
                Event::Changed(shortcuts) => show(&ids, &shortcuts, status),
            }
        }
        Ok(())
    }

    /// The portal only serves apps with an ID, and the ID needs a matching .desktop file.
    /// This also puts the app in the launcher menu, with its icon: Wayland shows the window
    /// with the entry's icon. An entry from install.sh wins, so it's left alone.
    fn install_desktop_file() -> std::io::Result<()> {
        let name = format!("{}.desktop", crate::APP_ID);
        let user = dirs::data_dir().ok_or(std::io::ErrorKind::NotFound)?;
        let system = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
        let dirs = std::iter::once(user.clone()).chain(system.split(':').filter(|d| !d.is_empty()).map(Into::into));
        let installed = |d: std::path::PathBuf| {
            std::fs::read_to_string(d.join("applications").join(&name)).is_ok_and(|e| e.contains(crate::INSTALLED))
        };
        if dirs.into_iter().any(installed) {
            return Ok(());
        }
        let icon = user.join("icons/hicolor/256x256/apps").join(format!("{}.png", crate::APP_ID));
        write_if_changed(&icon, crate::ICON_PNG)?;
        let entry = format!(
            "[Desktop Entry]\nType=Application\nName=Radio Voice Changer\nComment={}\nExec=\"{}\"\nIcon={}\n\
             Categories=AudioVideo;Audio;\nTerminal=false\n",
            crate::COMMENT,
            std::env::current_exe()?.display(),
            crate::APP_ID,
        );
        write_if_changed(&user.join("applications").join(&name), entry.as_bytes())
    }

    fn write_if_changed(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
        if std::fs::read(path).ok().as_deref() != Some(data) {
            std::fs::create_dir_all(path.parent().ok_or(std::io::ErrorKind::NotFound)?)?;
            std::fs::write(path, data)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn repeats_fire_once() {
        let n = Arc::new(AtomicUsize::new(0));
        let count = n.clone();
        let on = edges(Box::new(move |down| {
            if down {
                count.fetch_add(1, Relaxed);
            }
        }));
        for down in [true, true, true, false, true, false, false] {
            on(down);
        }
        assert_eq!(n.load(Relaxed), 2); // auto-repeat presses don't re-toggle mute
    }

    #[test]
    fn binding_a_key_does_not_press_it() {
        use std::sync::atomic::AtomicU8;
        let log = Arc::new(std::sync::Mutex::new(vec![]));
        let seen = log.clone();
        let on = edges(Box::new(move |down| seen.lock().unwrap().push(down)));
        let (key, mut poller) = (AtomicU8::new(0x77), Poller::default());
        let mut run = |held: &[u8]| {
            poller.step(&key, &on, |vk| held.contains(&vk));
            poller.step(&key, &on, |vk| held.contains(&vk));
            std::mem::take(&mut *log.lock().unwrap())
        };
        assert_eq!(run(&[0x77]), [true]);
        key.store(0, Relaxed); // "Bind…" with the old key held
        assert_eq!(run(&[0x77]), [false]);
        assert!(run(&[]).is_empty());
        assert!(run(&[0x79]).is_empty()); // F10 to bind it, still down when it's being watched
        assert_eq!(key.load(Relaxed), 0x79);
        assert!(run(&[]).is_empty());
        assert_eq!(run(&[0x79]), [true]);
        assert_eq!(run(&[]), [false]);
        key.store(0, Relaxed);
        run(&[]);
        assert!(run(&[0x1B]).is_empty()); // Esc keeps the old one
        assert_eq!(key.load(Relaxed), 0x79);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn plain_keys_also_work_with_modifiers_held() {
        use global_hotkey::hotkey::HotKey;
        let names = |key: &str| linux::with_modifiers(key.parse().unwrap()).iter().map(HotKey::to_string).collect::<Vec<_>>();
        let f8 = names("F8");
        assert_eq!(f8.len(), 7, "{f8:?}");
        for key in ["shift+F8", "control+F8", "shift+control+F8", "shift+control+alt+F8"] {
            assert!(f8.iter().any(|k| k == key), "no {key} in {f8:?}");
        }
        assert!(names("Ctrl+F8").is_empty());
    }
}

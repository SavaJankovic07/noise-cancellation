//! Push-to-talk key → `held`. Runs outside the GUI loop, so it works while the window is closed.
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Key {
    /// X11 hotkey, and the suggested key for the Wayland portal, e.g. "F8".
    pub name: String,
    /// Windows virtual-key code; mouse buttons included.
    pub vk: u8,
}

impl Default for Key {
    fn default() -> Self {
        Self { name: "F8".into(), vk: 0x77 } // VK_F8
    }
}

#[cfg(windows)]
pub use windows::Ptt;

#[cfg(windows)]
mod windows {
    use super::*;
    use std::sync::atomic::AtomicU8;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetKeyNameTextW, MAPVK_VK_TO_VSC, MapVirtualKeyW};

    /// Polls the key instead of registering a hotkey: works for mouse buttons, and the game
    /// still receives the key.
    pub struct Ptt {
        /// 0 while waiting for the user to press the key to bind.
        key: Arc<AtomicU8>,
    }

    impl Ptt {
        pub fn new(key: &Key, held: Arc<AtomicBool>) -> Self {
            let shared = Arc::new(AtomicU8::new(key.vk));
            let k = shared.clone();
            std::thread::spawn(move || poll(&k, &held));
            Self { key: shared }
        }

        pub fn ui(&mut self, ui: &mut egui::Ui, key: &mut Key) {
            ui.horizontal(|ui| match self.key.load(Relaxed) {
                0 => {
                    ui.label("Press a key or mouse button… (Esc cancels)");
                }
                vk => {
                    key.vk = vk;
                    ui.label(format!("Key: {}", name(vk)));
                    if ui.button("Bind…").clicked() {
                        self.key.store(0, Relaxed);
                    }
                }
            });
        }
    }

    fn down(vk: u8) -> bool {
        // SAFETY: plain Win32 call; the high bit means "down right now".
        unsafe { GetAsyncKeyState(vk as i32) < 0 }
    }

    fn poll(key: &AtomicU8, held: &AtomicBool) {
        let (mut last, mut was_down, mut before) = (key.load(Relaxed), false, None::<[bool; 256]>);
        loop {
            match key.load(Relaxed) {
                0 => {
                    // Skip 1 (left click): that's the click on "Bind…".
                    let now: [bool; 256] = std::array::from_fn(|v| v > 1 && down(v as u8));
                    if let Some(prev) = before
                        && let Some(v) = (0..256).find(|&v| now[v] && !prev[v])
                    {
                        key.store(if v == 0x1B { last } else { v as u8 }, Relaxed); // Esc cancels
                    }
                    before = Some(now);
                }
                vk => {
                    (last, before) = (vk, None);
                    let d = down(vk);
                    if d != was_down {
                        was_down = d;
                        held.store(d, Relaxed); // only on change, so the on-screen button still works
                    }
                }
            }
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
                // SAFETY: buf outlives the call and its length is passed.
                let n = unsafe {
                    GetKeyNameTextW((MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) << 16) as i32, buf.as_mut_ptr(), 64)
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
pub use linux::Ptt;

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut, Shortcut};
    use futures_util::StreamExt;
    use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};
    use std::sync::Mutex;

    pub enum Ptt {
        X11 { manager: Option<GlobalHotKeyManager>, hotkey: Option<HotKey>, error: String },
        /// Wayland apps can't grab keys; the desktop's shortcut portal does it for us.
        Portal(Arc<Mutex<String>>),
    }

    impl Ptt {
        pub fn new(key: &Key, held: Arc<AtomicBool>) -> Self {
            if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                let status = Arc::new(Mutex::new("Connecting to the shortcut portal…".to_string()));
                let (s, trigger) = (status.clone(), key.name.clone());
                std::thread::spawn(move || {
                    if let Err(e) = async_io::block_on(portal(&trigger, &held, &s)) {
                        *s.lock().unwrap() = format!(
                            "Shortcut portal failed: {e}\nInstead, bind `radio-voice-changer --ptt` (toggles) in your desktop's shortcut settings."
                        );
                    }
                });
                return Ptt::Portal(status);
            }
            let manager = GlobalHotKeyManager::new().map_err(|e| eprintln!("hotkeys disabled: {e}")).ok();
            GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
                held.store(e.state == HotKeyState::Pressed, Relaxed);
            }));
            let mut ptt = Ptt::X11 { manager, hotkey: None, error: String::new() };
            ptt.register(&key.name);
            ptt
        }

        fn register(&mut self, spec: &str) {
            let Ptt::X11 { manager: Some(manager), hotkey, error } = self else { return };
            if let Some(old) = hotkey.take() {
                let _ = manager.unregister(old);
            }
            let res = spec.parse::<HotKey>().map_err(|e| e.to_string());
            match res.and_then(|h| manager.register(h).map(|_| h).map_err(|e| e.to_string())) {
                Ok(h) => (*hotkey, *error) = (Some(h), String::new()),
                Err(e) => *error = format!("Can't use {spec:?}: {e}"),
            }
        }

        pub fn ui(&mut self, ui: &mut egui::Ui, key: &mut Key) {
            match self {
                Ptt::Portal(status) => {
                    ui.label(status.lock().unwrap().as_str());
                    ui.small(
                        "Change the key in System Settings → Shortcuts. For a mouse button, map it to that key \
                         (KDE: System Settings → Mouse → extra buttons).",
                    );
                }
                Ptt::X11 { error, .. } => {
                    let error = error.clone();
                    let edit = ui.horizontal(|ui| {
                        ui.label("Key:");
                        ui.text_edit_singleline(&mut key.name)
                    });
                    if edit.inner.lost_focus() {
                        self.register(&key.name);
                    }
                    if !error.is_empty() {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    ui.small("e.g. F8, CapsLock, Ctrl+Shift+T. Press Enter to apply. X11 can't bind mouse buttons.");
                }
            }
        }
    }

    fn describe(shortcuts: &[Shortcut]) -> String {
        match shortcuts.first().map(|s| s.trigger_description()) {
            Some(k) if !k.is_empty() => format!("Key: {k}"),
            _ => "No key set yet: assign one in System Settings → Shortcuts.".into(),
        }
    }

    enum Event {
        Held(bool),
        Changed(String),
    }

    async fn portal(trigger: &str, held: &AtomicBool, status: &Mutex<String>) -> ashpd::Result<()> {
        if let Err(e) = install_desktop_file() {
            eprintln!("can't write the .desktop file: {e}");
        }
        ashpd::register_host_app(crate::APP_ID.parse().expect("valid app id")).await?;
        let gs = GlobalShortcuts::new().await?;
        let session = gs.create_session(Default::default()).await?;
        let shortcut = NewShortcut::new("ptt", "Radio push-to-talk").preferred_trigger(trigger);
        let bound = gs.bind_shortcuts(&session, &[shortcut], None, Default::default()).await?.response()?;
        *status.lock().unwrap() = describe(bound.shortcuts());

        let on = gs.receive_activated().await?.map(|_| Event::Held(true));
        let off = gs.receive_deactivated().await?.map(|_| Event::Held(false));
        let changed = gs.receive_shortcuts_changed().await?.map(|c| Event::Changed(describe(c.shortcuts())));
        let mut events = futures_util::stream::select(futures_util::stream::select(on, off), changed);
        while let Some(event) = events.next().await {
            match event {
                Event::Held(down) => held.store(down, Relaxed),
                Event::Changed(text) => *status.lock().unwrap() = text,
            }
        }
        Ok(())
    }

    /// The portal only serves apps with an ID, and the ID needs a matching .desktop file.
    /// This also puts the app in the launcher menu.
    fn install_desktop_file() -> std::io::Result<()> {
        let exe = std::env::current_exe()?;
        let dir = dirs::data_dir().ok_or(std::io::ErrorKind::NotFound)?.join("applications");
        let path = dir.join(format!("{}.desktop", crate::APP_ID));
        let entry = format!(
            "[Desktop Entry]\nType=Application\nName=Radio Voice Changer\nComment=Radio voice effect for your microphone\n\
             Exec=\"{}\"\nIcon=audio-input-microphone\nCategories=AudioVideo;Audio;\nTerminal=false\n",
            exe.display()
        );
        if std::fs::read_to_string(&path).ok().as_deref() != Some(&entry) {
            std::fs::create_dir_all(&dir)?;
            std::fs::write(&path, entry)?;
        }
        Ok(())
    }
}

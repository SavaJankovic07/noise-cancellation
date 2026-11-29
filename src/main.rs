#![cfg_attr(windows, windows_subsystem = "windows")]
use auto_launch::{AutoLaunch, AutoLaunchBuilder};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};
use noise_cancellation::audio::Audio;
use noise_cancellation::config::Config;
use noise_cancellation::denoise::{Engine, FRAME, Live, Strength};
use noise_cancellation::tray::dot;
#[cfg(windows)]
use noise_cancellation::tray::pump_messages;
use std::sync::{Arc, Mutex, atomic::Ordering::Relaxed};
use tray_icon::menu::{CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{TrayIcon, TrayIconBuilder};

const ENGINES: [(Engine, &str); 2] =
    [(Engine::DeepFilterNet, "DeepFilterNet3 (best quality)"), (Engine::RNNoise, "RNNoise (light, lowest delay)")];
const STRENGTHS: [&str; 4] = ["Low (keep some background)", "Medium", "High", "Max"];
const VIRTUAL_MIC: &str = "Noise Cancelled Mic";

fn main() {
    let instance = noise_cancellation::instance::claim("noise-cancellation", "toggle-mute");
    let mut app = App::new(Config::load());
    loop {
        #[cfg(windows)]
        pump_messages();
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if !app.on_menu(&ev.id) {
                return;
            }
        }
        while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
            if ev.state == HotKeyState::Pressed {
                app.toggle_mute();
            }
        }
        while instance.cmd_received() {
            app.toggle_mute();
        }
        if let Some(e) = app.audio.take_error() {
            app.status = format!("Error: {e}");
            app.sync();
        }
        // shortcut: polls every 50 ms, switch to MsgWaitForMultipleObjects/channels if idle wakeups matter
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

struct App {
    cfg: Config,
    audio: Audio,
    tray: TrayIcon,
    status: String,
    device: String,
    autolaunch: Option<AutoLaunch>,
    _hotkeys: Option<GlobalHotKeyManager>,
    status_item: MenuItem,
    enabled: CheckMenuItem,
    mute: CheckMenuItem,
    devices_menu: Submenu,
    devices: Vec<(CheckMenuItem, String)>,
    refresh: MenuItem,
    engines: Vec<CheckMenuItem>,
    strengths: Vec<CheckMenuItem>,
    gate: CheckMenuItem,
    monitor: CheckMenuItem,
    autostart: CheckMenuItem,
    config_item: MenuItem,
    quit: MenuItem,
}

impl App {
    fn new(cfg: Config) -> Self {
        let audio = Audio::new(Arc::new(Live::default()), VIRTUAL_MIC, Arc::new(Mutex::new(|_: &mut [f32; FRAME]| {})));
        let hotkeys = register_hotkey(&cfg.hotkey);
        let check = |text: &str| CheckMenuItem::new(text, true, false, None);
        let mute_label = match hotkeys {
            Some(_) => format!("Mute ({})", cfg.hotkey),
            None => "Mute".into(),
        };
        let app = App {
            status_item: MenuItem::new("", false, None),
            enabled: check("Noise cancellation"),
            mute: check(&mute_label),
            devices_menu: Submenu::new("Input device", true),
            devices: vec![],
            refresh: MenuItem::new("Refresh list", true, None),
            engines: ENGINES.iter().map(|(_, l)| check(l)).collect(),
            strengths: STRENGTHS.iter().map(|l| check(l)).collect(),
            gate: check("Voice gate (silence between words)"),
            monitor: check("Hear myself"),
            autostart: check("Start with system"),
            config_item: MenuItem::new("Open config file", true, None),
            quit: MenuItem::new("Quit", true, None),
            tray: TrayIconBuilder::new().with_icon(dot([0, 0, 0])).build().expect("no system tray available"),
            status: String::new(),
            device: String::new(),
            autolaunch: std::env::current_exe().ok().and_then(|exe| {
                AutoLaunchBuilder::new().set_app_name("noise-cancellation").set_app_path(exe.to_str()?).build().ok()
            }),
            _hotkeys: hotkeys,
            audio,
            cfg,
        };
        let engine_menu = Submenu::new("Engine", true);
        let strength_menu = Submenu::new("Strength", true);
        let menu = Menu::new();
        let sep = PredefinedMenuItem::separator();
        app.devices_menu.append_items(&[&app.refresh, &sep]).unwrap();
        engine_menu.append_items(&app.engines.iter().map(|i| i as &dyn IsMenuItem).collect::<Vec<_>>()).unwrap();
        strength_menu.append_items(&app.strengths.iter().map(|i| i as &dyn IsMenuItem).collect::<Vec<_>>()).unwrap();
        menu.append_items(&[
            &app.status_item,
            &sep,
            &app.enabled,
            &app.mute,
            &app.devices_menu,
            &engine_menu,
            &strength_menu,
            &app.gate,
            &app.monitor,
            &sep,
            &app.autostart,
            &app.config_item,
            &app.quit,
        ])
        .unwrap();
        app.tray.set_menu(Some(Box::new(menu)));

        let mut app = app;
        app.rebuild_devices();
        app.restart_capture();
        if let Err(e) = app.audio.set_monitor(app.cfg.monitor) {
            app.cfg.monitor = false;
            app.status = format!("Error: {e}");
        }
        app.sync();
        app
    }

    /// Handle a menu click. Returns false on Quit.
    fn on_menu(&mut self, id: &MenuId) -> bool {
        let pos = |items: &[CheckMenuItem]| items.iter().position(|i| i.id() == id);
        if id == self.quit.id() {
            return false;
        } else if id == self.enabled.id() {
            self.cfg.enabled ^= true;
        } else if id == self.mute.id() {
            return self.toggle_mute();
        } else if id == self.refresh.id() {
            self.audio.refresh_devices();
            self.rebuild_devices();
        } else if let Some(i) = self.devices.iter().position(|(i, _)| i.id() == id) {
            self.cfg.input_device = Some(self.devices[i].1.clone());
            self.restart_capture();
        } else if let Some(i) = pos(&self.engines) {
            self.cfg.engine = ENGINES[i].0;
            self.restart_capture();
        } else if let Some(i) = pos(&self.strengths) {
            self.cfg.strength = Strength::ALL[i];
        } else if id == self.gate.id() {
            self.cfg.voice_gate ^= true;
        } else if id == self.monitor.id() {
            self.cfg.monitor ^= true;
            if let Err(e) = self.audio.set_monitor(self.cfg.monitor) {
                self.cfg.monitor = false;
                self.status = format!("Error: {e}");
            }
        } else if id == self.autostart.id() {
            if let Some(a) = &self.autolaunch {
                let res = if a.is_enabled().unwrap_or(false) { a.disable() } else { a.enable() };
                if let Err(e) = res {
                    self.status = format!("Error: autostart: {e}");
                }
            }
        } else if id == self.config_item.id() {
            self.cfg.save(); // make sure it exists
            open_in_editor(&Config::path());
        }
        self.cfg.save();
        self.sync();
        true
    }

    fn toggle_mute(&mut self) -> bool {
        self.audio.live.muted.fetch_xor(true, Relaxed);
        self.sync();
        true
    }

    fn restart_capture(&mut self) {
        match self.audio.start_capture(self.cfg.input_device.as_deref(), self.cfg.engine) {
            Ok(name) => {
                self.status = format!("{name} → {}", self.audio.mic);
                self.device = name;
            }
            Err(e) => {
                self.status = format!("Error: {e}");
                self.device.clear();
            }
        }
    }

    fn rebuild_devices(&mut self) {
        for (item, _) in self.devices.drain(..) {
            let _ = self.devices_menu.remove(&item);
        }
        for name in self.audio.input_devices() {
            let item = CheckMenuItem::new(&name, true, false, None);
            let _ = self.devices_menu.append(&item);
            self.devices.push((item, name));
        }
    }

    /// Push config to the audio thread and redraw menu/icon from the current state.
    fn sync(&mut self) {
        let live = &self.audio.live;
        live.enabled.store(self.cfg.enabled, Relaxed);
        live.gate.store(self.cfg.voice_gate, Relaxed);
        live.strength.store(self.cfg.strength as u8, Relaxed);
        let muted = live.muted.load(Relaxed);

        self.enabled.set_checked(self.cfg.enabled);
        self.mute.set_checked(muted);
        for (item, name) in &self.devices {
            item.set_checked(*name == self.device);
        }
        for (item, (engine, _)) in self.engines.iter().zip(ENGINES) {
            item.set_checked(engine == self.cfg.engine);
        }
        for (item, s) in self.strengths.iter().zip(Strength::ALL) {
            item.set_checked(s == self.cfg.strength);
        }
        self.gate.set_checked(self.cfg.voice_gate);
        self.monitor.set_checked(self.cfg.monitor);
        self.autostart.set_checked(self.autolaunch.as_ref().is_some_and(|a| a.is_enabled().unwrap_or(false)));

        let status = self.audio.output_error.as_ref().map_or(self.status.clone(), |e| format!("Error: {e}"));
        self.status_item.set_text(&status);
        let (color, state) = match (muted, self.cfg.enabled) {
            (true, _) => ([220, 50, 50], "muted"),
            (false, false) => ([140, 140, 140], "off (raw mic)"),
            (false, true) => ([40, 190, 80], "on"),
        };
        let _ = self.tray.set_icon(Some(dot(color)));
        // Also makes the KSNI backend re-read the menu, so check marks update on Linux.
        let _ = self.tray.set_tooltip(Some(format!("Noise cancellation: {state}\n{status}")));
    }
}

/// Global hotkey on Windows and X11. Wayland doesn't allow key grabs: bind `--toggle-mute` instead.
fn register_hotkey(spec: &str) -> Option<GlobalHotKeyManager> {
    if cfg!(target_os = "linux") && std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return None;
    }
    let hotkey: HotKey = spec.parse().map_err(|e| eprintln!("bad hotkey {spec:?}: {e}")).ok()?;
    let manager = GlobalHotKeyManager::new().ok()?;
    manager.register(hotkey).map_err(|e| eprintln!("can't register hotkey {spec:?}: {e}")).ok()?;
    Some(manager)
}

fn open_in_editor(path: &std::path::Path) {
    #[cfg(windows)]
    let cmd = std::process::Command::new("notepad").arg(path).spawn();
    #[cfg(not(windows))]
    let cmd = std::process::Command::new("xdg-open").arg(path).spawn();
    if let Err(e) = cmd {
        eprintln!("can't open {}: {e}", path.display());
    }
}

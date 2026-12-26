#![cfg_attr(windows, windows_subsystem = "windows")]
mod hotkeys;
mod radio;

use auto_launch::{AutoLaunch, AutoLaunchBuilder};
use eframe::egui;
use noise_cancellation::audio::Audio;
use noise_cancellation::config;
use noise_cancellation::denoise::{Engine, FRAME, GATE_THRESHOLD, Strength};
use radio::{PRESETS, Params, Radio};
use serde::{Deserialize, Serialize};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const APP: &str = "radio-voice-changer";
const APP_ID: &str = "io.github.radio_voice_changer";
const MIC: &str = "Radio Mic";
const ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");
/// Launcher entries from install.sh carry this line; the app then leaves them alone.
#[cfg_attr(windows, allow(dead_code))]
const INSTALLED: &str = "X-RadioVoiceChanger-Installed=true";
#[cfg_attr(windows, allow(dead_code))]
const COMMENT: &str = "AI noise cancellation and a radio voice effect for your microphone";
const ENGINES: [(Engine, &str); 2] = [(Engine::DeepFilterNet, "DeepFilterNet3 (best)"), (Engine::RNNoise, "RNNoise (light)")];
const STRENGTHS: [&str; 4] = ["Low", "Medium", "High", "Max"];
/// Voice gate threshold, % speech score. 100 would never open.
const GATE: RangeInclusive<f32> = 5.0..=95.0;
/// Passed by "Start with system": open in the tray instead of showing the window.
const HIDDEN: &str = "--hidden";

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    input_device: Option<String>,
    monitor: bool,
    noise_cancellation: bool,
    engine: Engine,
    strength: Strength,
    voice_gate: bool,
    /// % speech score; mic-dependent, so not in share codes.
    gate_threshold: f32,
    filter: bool,
    params: Params,
    ptt: bool,
    ptt_key: hotkeys::Key,
    vox_squelch: bool,
    /// Open-mic voice detection, dBFS; mic-dependent, so not in share codes.
    talk_db: f32,
    mute_key: hotkeys::Key,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            input_device: None,
            monitor: false,
            noise_cancellation: true,
            engine: Engine::default(),
            strength: Strength::default(),
            voice_gate: false,
            gate_threshold: GATE_THRESHOLD as f32,
            filter: true,
            params: Params::default(),
            ptt: false,
            ptt_key: hotkeys::Key::default(),
            vox_squelch: false,
            talk_db: radio::TALK_DB,
            mute_key: hotkeys::Key::new("F9", 0x78), // VK_F9
        }
    }
}

fn main() -> eframe::Result {
    let instance = noise_cancellation::instance::claim(APP, &["ptt", "toggle-mute", "show"]);
    let (held, muted) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let show = Arc::new(AtomicBool::new(false));
    // `radio-voice-changer --ptt` / `--toggle-mute`: for desktops without a shortcut portal.
    #[cfg(unix)]
    {
        let (held, muted, show) = (held.clone(), muted.clone(), show.clone());
        std::thread::spawn(move || {
            loop {
                match instance.received() {
                    Some("ptt") => drop(held.fetch_xor(true, Relaxed)),
                    Some("show") => show.store(true, Relaxed),
                    Some(_) => drop(muted.fetch_xor(true, Relaxed)),
                    None => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        });
    }
    #[cfg(windows)]
    drop(instance);
    let tray = Tray::new(muted.clone(), show);
    let mut app = App::new(held, muted);
    if std::env::args().any(|a| a == HIDDEN)
        && let Some(tray) = &tray
        && !tray.wait_for_show(&mut app)
    {
        return Ok(());
    }
    let icon = Arc::new(eframe::icon_data::from_png_bytes(ICON_PNG).expect("valid icon"));
    loop {
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([483.0, 760.0])
                .with_app_id(APP_ID)
                .with_icon(icon.clone()),
            ..Default::default()
        };
        let window = Window { app: &mut app, tray: tray.as_ref() };
        let setup = |cc: &eframe::CreationContext| {
            if let Some(tray) = &tray {
                tray.clicked.set(Instant::now()); // opening took a while: the second click is still queued
            }
            // The default text font lacks → and ●; the bundled monospace font has them.
            let mut fonts = egui::FontDefinitions::default();
            fonts.families.entry(egui::FontFamily::Proportional).or_default().push("Hack".into());
            cc.egui_ctx.set_fonts(fonts);
            Ok(Box::new(window) as Box<dyn eframe::App + '_>)
        };
        eframe::run_native("Radio Voice Changer", options, Box::new(setup))?;
        // Closed while holding "Hold to talk": the release never arrives, so don't stay on air.
        if std::mem::take(&mut app.button) {
            app.held.store(false, Relaxed);
        }
        // The window closed (eframe returns): keep running in the tray until "Open".
        match &tray {
            Some(tray) if !app.quit && desktop_has_tray() && tray.wait_for_show(&mut app) => continue,
            _ => return Ok(()),
        }
    }
}

enum TrayCmd {
    Show,
    /// Left click on the icon: show the window, or send it back to the tray.
    Toggle,
    Quit,
}

/// Right-click menu with just "Open" and "Quit": everything else is in the window.
/// Closing the window keeps the app here. The icon turns red while muted.
struct Tray {
    icon: TrayIcon,
    show: MenuItem,
    quit: MenuItem,
    muted: Arc<AtomicBool>,
    shown_muted: std::cell::Cell<bool>,
    /// The app was started again: open the window.
    show_again: Arc<AtomicBool>,
    /// When the icon was last clicked or the window opened: a double-click counts as one click.
    clicked: std::cell::Cell<Instant>,
}

const DOUBLE_CLICK: Duration = Duration::from_millis(500);

const GREEN: [u8; 3] = [110, 140, 70];
const RED: [u8; 3] = [220, 50, 50];

impl Tray {
    /// None without D-Bus: closing the window then quits.
    fn new(muted: Arc<AtomicBool>, show_again: Arc<AtomicBool>) -> Option<Self> {
        let (show, quit) = (MenuItem::new("Open", true, None), MenuItem::new("Quit", true, None));
        let menu = Menu::new();
        menu.append_items(&[&show, &quit]).ok()?;
        let icon = TrayIconBuilder::new()
            .with_icon(noise_cancellation::tray::dot(GREEN))
            .with_tooltip("Radio Voice Changer")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false) // left click shows the window (Windows; Linux never opens the menu on it)
            .build()
            .map_err(|e| eprintln!("no tray icon: {e}"))
            .ok()?;
        Some(Self { icon, show, quit, muted, shown_muted: false.into(), show_again, clicked: Instant::now().into() })
    }

    /// Also keeps the icon colour in step with mute, which hotkeys can change anytime.
    fn poll(&self) -> Option<TrayCmd> {
        let muted = self.muted.load(Relaxed);
        if self.shown_muted.replace(muted) != muted {
            let _ = self.icon.set_icon(Some(noise_cancellation::tray::dot(if muted { RED } else { GREEN })));
            let _ = self.icon.set_tooltip(Some(if muted { "Radio Voice Changer (muted)" } else { "Radio Voice Changer" }));
        }
        if self.show_again.swap(false, Relaxed) {
            return Some(TrayCmd::Show);
        }
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev
                && self.clicked.replace(Instant::now()).elapsed() > DOUBLE_CLICK
            {
                return Some(TrayCmd::Toggle);
            }
        }
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if &ev.id == self.show.id() {
                return Some(TrayCmd::Show);
            } else if &ev.id == self.quit.id() {
                return Some(TrayCmd::Quit);
            }
        }
        None
    }

    /// Blocks while the window is closed. False = Quit.
    fn wait_for_show(&self, app: &mut App) -> bool {
        loop {
            app.tick();
            #[cfg(windows)]
            noise_cancellation::tray::pump_messages();
            match self.poll() {
                Some(TrayCmd::Show | TrayCmd::Toggle) => return true,
                Some(TrayCmd::Quit) => return false,
                None => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }
}

/// Without one (e.g. GNOME without the AppIndicator extension) the icon is just invisible, and
/// closing the window has to quit, or the app would keep listening with no way to stop it.
fn desktop_has_tray() -> bool {
    #[cfg(target_os = "linux")]
    return async_io::block_on(async {
        use ashpd::zbus::{Connection, fdo::DBusProxy, names::BusName};
        let bus = Connection::session().await?;
        let tray = BusName::from_static_str("org.kde.StatusNotifierWatcher")?;
        Ok::<_, ashpd::zbus::Error>(DBusProxy::new(&bus).await?.name_has_owner(tray).await?)
    })
    .unwrap_or(false);
    #[cfg(windows)]
    true
}

/// One opening of the window. Audio and settings live in `App`, which outlives it.
struct Window<'a> {
    app: &'a mut App,
    tray: Option<&'a Tray>,
}

impl eframe::App for Window<'_> {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        // Polls tray clicks, push-to-talk/mute state, and dead audio streams; animates the meters.
        // Here and not in `ui`, which isn't called while the window is minimized.
        ctx.request_repaint_after(Duration::from_millis(50));
        self.app.tick();
        match self.tray.and_then(Tray::poll) {
            // Back to the tray, but if it's minimized to the taskbar (unknown on Wayland), restore it.
            Some(TrayCmd::Toggle) if ctx.input(|i| i.viewport().minimized != Some(true)) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Some(TrayCmd::Show | TrayCmd::Toggle) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            Some(TrayCmd::Quit) => {
                self.app.quit = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            None => {}
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        self.app.ui(ui);
    }
}

struct App {
    s: Settings,
    audio: Audio,
    radio: Arc<Mutex<Radio>>,
    held: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    keys: hotkeys::Hotkeys,
    devices: Vec<String>,
    /// A microphone was picked in the list, even if it's the same one: restart it.
    picked: bool,
    paste: String,
    share_msg: String,
    /// The on-screen "Hold to talk" button is down.
    button: bool,
    quit: bool,
    autolaunch: Option<AutoLaunch>,
    autostart: bool,
    autostart_error: Option<String>,
    user_presets: Vec<(String, Params)>,
    preset_name: String,
    preset_msg: String,
}

impl App {
    fn new(held: Arc<AtomicBool>, muted: Arc<AtomicBool>) -> Self {
        let mut s: Settings = config::load(APP);
        // The file is hand-editable.
        s.params = s.params.clamp();
        s.gate_threshold = clamp(s.gate_threshold, GATE, GATE_THRESHOLD as f32);
        s.talk_db = clamp(s.talk_db, radio::TALK, radio::TALK_DB);
        let radio = Arc::new(Mutex::new(Radio::new(held.clone(), muted.clone())));
        let r = radio.clone();
        let post = move |f: &mut [f32; FRAME]| {
            if let Ok(mut r) = r.lock() {
                r.process(f);
            }
        };
        let audio = Audio::new(Arc::default(), MIC, Arc::new(Mutex::new(post)));
        if let Err(e) = std::fs::create_dir_all(presets_dir()) {
            eprintln!("can't create {}: {e}", presets_dir().display());
        }
        let autolaunch = std::env::current_exe().ok().and_then(|exe| {
            let exe = format!("\"{}\"", exe.to_str()?); // written as is, and the path can have spaces
            AutoLaunchBuilder::new().set_app_name(APP).set_app_path(&exe).set_args(&[HIDDEN]).build().ok()
        });
        let autostart = autolaunch.as_ref().is_some_and(|a| a.is_enabled().unwrap_or(false));
        // Point "Start with system" at this copy, e.g. after switching from a download to an install.
        if autostart && let Some(Err(e)) = autolaunch.as_ref().map(AutoLaunch::enable) {
            eprintln!("can't update autostart: {e}");
        }
        let mut app = App {
            autostart,
            autostart_error: None,
            autolaunch,
            user_presets: load_presets(),
            preset_name: String::new(),
            preset_msg: String::new(),
            keys: hotkeys::Hotkeys::new(vec![
                hotkeys::Binding {
                    key: s.ptt_key.clone(),
                    id: "ptt",
                    description: "Radio push-to-talk",
                    on: Box::new({
                        let held = held.clone();
                        move |down| held.store(down, Relaxed)
                    }),
                },
                hotkeys::Binding {
                    key: s.mute_key.clone(),
                    id: "mute",
                    description: "Mute radio mic (toggle)",
                    on: Box::new({
                        let muted = muted.clone();
                        move |down| {
                            if down {
                                muted.fetch_xor(true, Relaxed);
                            }
                        }
                    }),
                },
            ]),
            devices: audio.input_devices(),
            picked: false,
            paste: String::new(),
            share_msg: String::new(),
            button: false,
            quit: false,
            s,
            audio,
            radio,
            held,
            muted,
        };
        app.audio.start_capture(app.s.input_device.as_deref(), app.s.engine);
        app.audio.set_monitor(app.s.monitor);
        app.sync();
        app
    }

    /// Runs many times a second, with the window open or not.
    fn tick(&mut self) {
        if self.audio.recover() {
            self.devices = self.audio.input_devices();
        }
    }

    /// Push settings to the audio thread.
    fn sync(&self) {
        let (s, live) = (&self.s, &self.audio.live);
        live.enabled.store(s.noise_cancellation, Relaxed);
        live.gate.store(s.voice_gate, Relaxed);
        live.strength.store(s.strength as u8, Relaxed);
        live.gate_threshold.store(s.gate_threshold.round() as u8, Relaxed);
        let mut r = self.radio.lock().unwrap();
        (r.params, r.filter, r.ptt, r.vox_squelch, r.talk_db) = (s.params, s.filter, s.ptt, s.vox_squelch, s.talk_db);
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        match self.audio.error().or(self.autostart_error.clone()) {
            Some(e) => ui.colored_label(ui.visuals().error_fg_color, format!("Error: {e}")),
            None => ui.label(format!("{} → {}", self.audio.device, self.audio.mic)),
        };
        let s = &mut self.s;
        ui.horizontal(|ui| {
            egui::ComboBox::from_label("Microphone").selected_text(&self.audio.device).show_ui(ui, |ui| {
                for d in &self.devices {
                    if ui.selectable_label(s.input_device.as_ref() == Some(d), d).clicked() {
                        s.input_device = Some(d.clone());
                        self.picked = true;
                    }
                }
            });
            if ui.button("Refresh").clicked() {
                self.audio.refresh_devices();
                self.devices = self.audio.input_devices();
            }
        });
        // Applies with the radio filter on or off. Presets and share codes still carry it.
        ui.add(egui::Slider::new(&mut s.params.volume_db, radio::VOLUME).suffix(" dB").text("Volume"));
        ui.checkbox(&mut s.monitor, "Hear myself (plays the result on your speakers)");
        if let Some(a) = &self.autolaunch
            && ui.checkbox(&mut self.autostart, "Start with system (opens in the tray)").changed()
        {
            let res = if self.autostart { a.enable() } else { a.disable() };
            self.autostart_error = res.err().map(|e| format!("autostart: {e}"));
            self.autostart = a.is_enabled().unwrap_or(false);
        }

        // Same key with the radio filter on or off: squelch and static only play with it on.
        ui.separator();
        ui.heading("Push to talk and mute");
        ui.checkbox(&mut s.ptt, "Push to talk (silent unless you hold the key)");
        ui.indent("ptt key", |ui| ui.add_enabled_ui(s.ptt, |ui| self.keys.ui(ui, 0, &mut s.ptt_key)));
        let mut muted = self.muted.load(Relaxed);
        if ui.checkbox(&mut muted, "Mute (silences the virtual mic)").changed() {
            self.muted.store(muted, Relaxed);
        }
        ui.indent("mute key", |ui| self.keys.ui(ui, 1, &mut s.mute_key));
        self.keys.hint(ui);
        ui.horizontal(|ui| {
            // Drag sense keeps the press alive: a click-only button stops counting as held after
            // egui's 0.8 s click window, or once the mouse moves 6 px.
            let button = egui::Button::new("Hold to talk").sense(egui::Sense::click_and_drag());
            let down = ui.add_enabled(s.ptt, button).is_pointer_button_down_on();
            if down != self.button {
                self.button = down;
                self.held.store(down, Relaxed);
            }
            match (self.muted.load(Relaxed), !s.ptt || self.held.load(Relaxed)) {
                (true, _) => ui.colored_label(egui::Color32::from_rgb(230, 140, 30), "● MUTED"),
                (false, true) => ui.colored_label(egui::Color32::from_rgb(220, 50, 50), "● ON AIR"),
                (false, false) => ui.weak("○ Standby"),
            };
        });

        ui.separator();
        ui.heading("Noise cancellation");
        ui.checkbox(&mut s.noise_cancellation, "On (runs before the radio filter)");
        ui.add_enabled_ui(s.noise_cancellation, |ui| {
            ui.horizontal(|ui| {
                for (e, label) in ENGINES {
                    ui.radio_value(&mut s.engine, e, label);
                }
            });
            ui.horizontal(|ui| {
                ui.label("Strength:");
                for (st, label) in Strength::ALL.into_iter().zip(STRENGTHS) {
                    ui.radio_value(&mut s.strength, st, label);
                }
            });
            ui.checkbox(&mut s.voice_gate, "Voice gate (silence between words)");
            ui.add_enabled_ui(s.voice_gate, |ui| {
                let speech = self.audio.live.speech.load(Relaxed) as f32;
                ui.horizontal(|ui| {
                    threshold(ui, &mut s.gate_threshold, GATE, speech, "Voice gate threshold").on_hover_text(
                        "The bar shows how sure the AI is that you're talking. The gate opens while it's \
                         past the marker: drag right if noise gets through, left if words get cut.",
                    );
                    ui.label(format!("{:.0}%  Gate threshold", s.gate_threshold));
                });
            });
        });

        ui.separator();
        ui.heading("Radio filter");
        ui.checkbox(&mut s.filter, "On");
        ui.add_enabled_ui(s.filter, |ui| {
            // Before the list opens, which is when it takes its size.
            let list = ui.make_persistent_id(egui::IdSalt::new("preset"));
            if ui.ctx().read_response(list).is_some_and(|r| r.clicked()) {
                self.user_presets = load_presets(); // files can be added or deleted by hand
            }
            let builtin = PRESETS.iter().map(|(n, p)| (*n, p));
            let mut all = builtin.chain(self.user_presets.iter().map(|(n, p)| (n.as_str(), p)));
            let preset = all.clone().find(|(_, p)| **p == s.params).map_or("Custom", |(n, _)| n);
            egui::ComboBox::new("preset", "Preset").selected_text(preset).show_ui(ui, |ui| {
                for (name, p) in all.by_ref() {
                    ui.selectable_value(&mut s.params, *p, name);
                }
            });
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.preset_name).hint_text("Preset name").desired_width(140.0));
                if ui.button("Save preset").clicked() {
                    self.preset_msg = match save_preset(&self.preset_name, &s.params) {
                        Ok(name) => format!("Saved \"{name}\"."),
                        Err(e) => e,
                    };
                    self.user_presets = load_presets();
                }
                if ui.button("Open presets folder").clicked() {
                    open_folder(&presets_dir());
                }
            });
            if !self.preset_msg.is_empty() {
                ui.label(&self.preset_msg);
            }
            let p = &mut s.params;
            ui.add(egui::Slider::new(&mut p.low_cut, radio::LOW_CUT).logarithmic(true).suffix(" Hz").text("Low cut"));
            ui.add(egui::Slider::new(&mut p.high_cut, radio::HIGH_CUT).logarithmic(true).suffix(" Hz").text("High cut"));
            ui.add(egui::Slider::new(&mut p.drive, radio::UNIT).text("Distortion"));
            ui.add(egui::Slider::new(&mut p.crush, radio::UNIT).text("Lo-fi"));
            let off = *radio::STATIC.start();
            ui.add(
                egui::Slider::new(&mut p.static_db, radio::STATIC)
                    .custom_formatter(move |v, _| if v <= off as f64 { "off".into() } else { format!("{v:.0} dB") })
                    .text("Static"),
            );
            ui.checkbox(&mut s.params.squelch, "Squelch sounds at start and end of push-to-talk");
            ui.add_enabled_ui(s.params.squelch, |ui| {
                ui.add(egui::Slider::new(&mut s.params.squelch_db, radio::SQUELCH).suffix(" dB").text("Squelch volume"));
                ui.add_enabled(
                    !s.ptt,
                    egui::Checkbox::new(&mut s.vox_squelch, "Without push-to-talk: play them when you start and stop talking"),
                );
            });
            ui.add_enabled_ui(!s.ptt, |ui| {
                let level = self.radio.lock().unwrap().level_db;
                ui.horizontal(|ui| {
                    threshold(ui, &mut s.talk_db, radio::TALK, level, "Voice detection threshold").on_hover_text(
                        "Without push-to-talk, static and squelch follow your voice: you count as talking \
                         while the bar is past the marker. Drag right if breathing or noise sets it off.",
                    );
                    ui.label(format!("{:.0} dB  Voice detection (no push-to-talk)", s.talk_db));
                });
            });
        });

        ui.separator();
        ui.heading("Share settings");
        ui.horizontal(|ui| {
            if ui.button("Copy share code").clicked() {
                ui.ctx().copy_text(s.params.share_code());
                self.share_msg = "Copied. Paste it to your friends.".into();
            }
            let pasted = !self.paste.trim().is_empty(); // it's cleared once applied: a double-click applies it once
            if ui.add_enabled(pasted, egui::Button::new("Apply pasted code")).clicked() {
                self.share_msg = match Params::from_share_code(&self.paste) {
                    Ok(p) => {
                        s.params = p;
                        self.paste.clear();
                        "Applied.".into()
                    }
                    Err(e) => format!("Not a valid share code: {e}"),
                };
            }
            ui.label(&self.share_msg);
        });
        ui.add(
            egui::TextEdit::multiline(&mut self.paste)
                .hint_text("Paste a friend's share code here")
                .desired_rows(4)
                .desired_width(f32::INFINITY),
        );
    }
}

impl App {
    fn ui(&mut self, ui: &mut egui::Ui) {
        let before = self.s.clone();
        egui::CentralPanel::default().show(ui, |ui| egui::ScrollArea::vertical().show(ui, |ui| self.draw(ui)));
        if std::mem::take(&mut self.picked) || self.s.engine != before.engine {
            self.audio.start_capture(self.s.input_device.as_deref(), self.s.engine);
        }
        if self.s != before {
            if self.s.monitor != before.monitor {
                self.audio.set_monitor(self.s.monitor);
            }
            self.sync();
            config::save(APP, &self.s);
        }
    }
}

/// Discord-style threshold: the bar shows `level` live, green while it's past the marker. Drag the
/// marker, or focus it and use the arrow keys, to set `value`. Both are in `range`.
fn threshold(ui: &mut egui::Ui, value: &mut f32, range: RangeInclusive<f32>, level: f32, name: &str) -> egui::Response {
    let (lo, hi) = (*range.start(), *range.end());
    let size = egui::vec2(ui.spacing().slider_width, ui.spacing().interact_size.y);
    let (rect, mut response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    if let Some(p) = response.interact_pointer_pos() {
        *value = egui::remap_clamp(p.x, rect.x_range(), range.clone());
        response.mark_changed();
    }
    if response.has_focus() {
        let steps = ui.input(|i| i.num_presses(egui::Key::ArrowRight) as f32 - i.num_presses(egui::Key::ArrowLeft) as f32);
        if steps != 0.0 {
            *value = (*value + steps * (hi - lo) / 50.0).clamp(lo, hi);
            response.mark_changed();
        }
    }
    let x = |v: f32| egui::remap_clamp(v, range.clone(), rect.x_range());
    let bar = rect.shrink2(egui::vec2(0.0, rect.height() / 4.0));
    let fill = match level > *value {
        true => egui::Color32::from_rgb(80, 170, 80),
        false => ui.visuals().widgets.inactive.bg_fill,
    };
    let marker = ui.style().interact(&response).fg_stroke.color;
    let painter = ui.painter();
    painter.rect_filled(bar, 2.0, ui.visuals().extreme_bg_color);
    painter.rect_filled(egui::Rect::from_x_y_ranges(bar.left()..=x(level), bar.y_range()), 2.0, fill);
    let m = x(*value);
    painter.line_segment([egui::pos2(m, rect.top()), egui::pos2(m, rect.bottom())], egui::Stroke::new(3.0, marker));
    response.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), *value as f64, name));
    response
}

/// Keeps a hand-edited config value in its slider range (NaN too).
fn clamp(v: f32, range: RangeInclusive<f32>, default: f32) -> f32 {
    if v.is_nan() { default } else { v.clamp(*range.start(), *range.end()) }
}

/// Linux: $XDG_DATA_HOME/radio-voice-changer/presets (~/.local/share/...).
/// Windows: %APPDATA%\radio-voice-changer\presets, next to the config.
fn presets_dir() -> PathBuf {
    dirs::data_dir().unwrap_or_default().join(APP).join("presets")
}

/// Each preset is a share-code file, `<name>.toml`, so friends can swap files too.
fn load_presets() -> Vec<(String, Params)> {
    let Ok(dir) = std::fs::read_dir(presets_dir()) else { return vec![] };
    let mut presets: Vec<_> = dir
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if path.extension()? != "toml" {
                return None;
            }
            let params = Params::from_share_code(&std::fs::read_to_string(&path).ok()?).ok()?;
            Some((path.file_stem()?.to_string_lossy().into_owned(), params))
        })
        .collect();
    presets.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    presets
}

/// Returns the name actually used.
fn save_preset(name: &str, params: &Params) -> Result<String, String> {
    let name = safe_file_name(name);
    if name.is_empty() {
        return Err("Type a name for the preset first.".into());
    }
    let path = presets_dir().join(format!("{name}.toml"));
    std::fs::create_dir_all(presets_dir())
        .and_then(|_| config::write(&path, &params.share_code()))
        .map_err(|e| format!("Can't save {}: {e}", path.display()))?;
    Ok(name)
}

/// A plain file name: no path separators, characters or names Windows forbids, or leading dots.
fn safe_file_name(name: &str) -> String {
    let name: String = name.chars().filter(|c| !r#"/\:*?"<>|"#.contains(*c) && !c.is_control()).collect();
    let name = name.trim().trim_start_matches('.').trim();
    // Windows takes these for devices, with any extension.
    let device = name.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let numbered = |p| device.strip_prefix(p).is_some_and(|n| n.len() == 1 && ('1'..='9').contains(&n.chars().next().unwrap()));
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&device.as_str()) || numbered("COM") || numbered("LPT");
    if reserved { format!("_{name}") } else { name.to_string() }
}

fn open_folder(path: &Path) {
    let opener = if cfg!(windows) { "explorer" } else { "xdg-open" };
    if let Err(e) = std::process::Command::new(opener).arg(path).spawn() {
        eprintln!("can't open {}: {e}", path.display());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn preset_names_stay_inside_the_folder() {
        assert_eq!(super::safe_file_name("../../etc/passwd"), "etcpasswd");
        assert_eq!(super::safe_file_name(" ..hidden "), "hidden");
        assert_eq!(super::safe_file_name("C:\\Squad <Alpha>?"), "CSquad Alpha");
        assert_eq!(super::safe_file_name("..."), "");
        for (name, safe) in [("COM1", "_COM1"), ("nul", "_nul"), ("Aux.2", "_Aux.2"), ("COM10", "COM10"), ("Convoy", "Convoy")] {
            assert_eq!(super::safe_file_name(name), safe);
        }
    }
}

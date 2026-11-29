#![cfg_attr(windows, windows_subsystem = "windows")]
mod ptt;
mod radio;

use eframe::egui;
use noise_cancellation::audio::Audio;
use noise_cancellation::config;
use noise_cancellation::denoise::{Engine, FRAME, Strength};
use radio::{PRESETS, Params, Radio};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder};

const APP: &str = "radio-voice-changer";
const APP_ID: &str = "io.github.radio_voice_changer";
const MIC: &str = "Radio Mic";
const ENGINES: [(Engine, &str); 2] = [(Engine::DeepFilterNet, "DeepFilterNet3 (best)"), (Engine::RNNoise, "RNNoise (light)")];
const STRENGTHS: [&str; 4] = ["Low", "Medium", "High", "Max"];

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    input_device: Option<String>,
    monitor: bool,
    noise_cancellation: bool,
    engine: Engine,
    strength: Strength,
    voice_gate: bool,
    filter: bool,
    params: Params,
    ptt: bool,
    ptt_key: ptt::Key,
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
            filter: true,
            params: Params::default(),
            ptt: false,
            ptt_key: ptt::Key::default(),
        }
    }
}

fn main() -> eframe::Result {
    let instance = noise_cancellation::instance::claim(APP, "ptt");
    let held = Arc::new(AtomicBool::new(false));
    // `radio-voice-changer --ptt` toggles transmit: the fallback where no shortcut portal exists.
    #[cfg(unix)]
    {
        let held = held.clone();
        std::thread::spawn(move || {
            loop {
                if instance.cmd_received() {
                    held.fetch_xor(true, Relaxed);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
    }
    #[cfg(windows)]
    drop(instance);
    let tray = Tray::new();
    let mut app = App::new(held);
    loop {
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_inner_size([460.0, 760.0]).with_app_id(APP_ID),
            ..Default::default()
        };
        let window = Window { app: &mut app, tray: tray.as_ref() };
        eframe::run_native("Radio Voice Changer", options, Box::new(|_| Ok(Box::new(window))))?;
        // The window closed (eframe returns): keep running in the tray until "Show window".
        match &tray {
            Some(tray) if !app.quit && tray.wait_for_show() => continue,
            _ => return Ok(()),
        }
    }
}

enum TrayCmd {
    Show,
    Quit,
}

/// Right-click menu with "Show window" and "Quit". Closing the window keeps the app here.
struct Tray {
    _icon: TrayIcon,
    show: MenuItem,
    quit: MenuItem,
}

impl Tray {
    /// None when the desktop has no tray: closing the window then quits.
    fn new() -> Option<Self> {
        let (show, quit) = (MenuItem::new("Show window", true, None), MenuItem::new("Quit", true, None));
        let menu = Menu::new();
        menu.append_items(&[&show, &quit]).ok()?;
        let icon = TrayIconBuilder::new()
            .with_icon(noise_cancellation::tray::dot([110, 140, 70]))
            .with_tooltip("Radio Voice Changer")
            .with_menu(Box::new(menu))
            .build()
            .map_err(|e| eprintln!("no tray icon: {e}"))
            .ok()?;
        Some(Self { _icon: icon, show, quit })
    }

    fn poll(&self) -> Option<TrayCmd> {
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
    fn wait_for_show(&self) -> bool {
        loop {
            #[cfg(windows)]
            noise_cancellation::tray::pump_messages();
            match self.poll() {
                Some(TrayCmd::Show) => return true,
                Some(TrayCmd::Quit) => return false,
                None => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }
}

/// One opening of the window. Audio and settings live in `App`, which outlives it.
struct Window<'a> {
    app: &'a mut App,
    tray: Option<&'a Tray>,
}

impl eframe::App for Window<'_> {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        match self.tray.and_then(Tray::poll) {
            Some(TrayCmd::Show) => ctx.send_viewport_cmd(egui::ViewportCommand::Focus),
            Some(TrayCmd::Quit) => {
                self.app.quit = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            None => {}
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        self.app.ui(ui);
        // Polls tray clicks, push-to-talk state for ON AIR, and async audio errors.
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
}

struct App {
    s: Settings,
    audio: Audio,
    radio: Arc<Mutex<Radio>>,
    held: Arc<AtomicBool>,
    ptt: ptt::Ptt,
    devices: Vec<String>,
    device: String,
    status: String,
    paste: String,
    share_msg: String,
    /// The on-screen "Hold to talk" button is down.
    button: bool,
    quit: bool,
}

impl App {
    fn new(held: Arc<AtomicBool>) -> Self {
        let mut s: Settings = config::load(APP);
        s.params = s.params.clamp(); // the file is hand-editable
        let radio = Arc::new(Mutex::new(Radio::new(held.clone())));
        let r = radio.clone();
        let post = move |f: &mut [f32; FRAME]| {
            if let Ok(mut r) = r.lock() {
                r.process(f);
            }
        };
        let audio = Audio::new(Arc::default(), MIC, Arc::new(Mutex::new(post)));
        let mut app = App {
            ptt: ptt::Ptt::new(&s.ptt_key, held.clone()),
            devices: audio.input_devices(),
            device: String::new(),
            status: String::new(),
            paste: String::new(),
            share_msg: String::new(),
            button: false,
            quit: false,
            s,
            audio,
            radio,
            held,
        };
        app.restart_capture();
        if let Err(e) = app.audio.set_monitor(app.s.monitor) {
            app.s.monitor = false;
            app.status = format!("Error: {e}");
        }
        app.sync();
        app
    }

    fn restart_capture(&mut self) {
        match self.audio.start_capture(self.s.input_device.as_deref(), self.s.engine) {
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

    /// Push settings to the audio thread.
    fn sync(&self) {
        let (s, live) = (&self.s, &self.audio.live);
        live.enabled.store(s.noise_cancellation, Relaxed);
        live.gate.store(s.voice_gate, Relaxed);
        live.strength.store(s.strength as u8, Relaxed);
        let mut r = self.radio.lock().unwrap();
        (r.params, r.filter, r.ptt) = (s.params, s.filter, s.ptt);
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        let status = self.audio.output_error.as_ref().map_or(self.status.clone(), |e| format!("Error: {e}"));
        match status.starts_with("Error") {
            true => ui.colored_label(ui.visuals().error_fg_color, status),
            false => ui.label(status),
        };
        let s = &mut self.s;
        ui.horizontal(|ui| {
            egui::ComboBox::from_label("Microphone").selected_text(&self.device).show_ui(ui, |ui| {
                for d in &self.devices {
                    ui.selectable_value(&mut s.input_device, Some(d.clone()), d);
                }
            });
            if ui.button("Refresh").clicked() {
                self.audio.refresh_devices();
                self.devices = self.audio.input_devices();
            }
        });
        ui.checkbox(&mut s.monitor, "Hear myself (plays the result on your speakers)");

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
        });

        ui.separator();
        ui.heading("Radio filter");
        ui.checkbox(&mut s.filter, "On");
        ui.add_enabled_ui(s.filter, |ui| {
            let preset = PRESETS.iter().find(|(_, p)| *p == s.params).map_or("Custom", |(n, _)| n);
            egui::ComboBox::from_label("Preset").selected_text(preset).show_ui(ui, |ui| {
                for (name, p) in PRESETS {
                    ui.selectable_value(&mut s.params, p, name);
                }
            });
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
            ui.add(egui::Slider::new(&mut p.volume_db, radio::VOLUME).suffix(" dB").text("Volume"));
        });

        ui.separator();
        ui.heading("Push to talk");
        ui.checkbox(&mut s.ptt, "On (silent unless you hold the key)");
        ui.add_enabled_ui(s.ptt, |ui| {
            self.ptt.ui(ui, &mut s.ptt_key);
            ui.checkbox(&mut s.params.squelch, "Squelch sounds at start and end");
            ui.add_enabled(
                s.params.squelch,
                egui::Slider::new(&mut s.params.squelch_db, radio::SQUELCH).suffix(" dB").text("Squelch volume"),
            );
        });
        ui.horizontal(|ui| {
            let down = ui.add_enabled(s.ptt, egui::Button::new("Hold to talk")).is_pointer_button_down_on();
            if down != self.button {
                self.button = down;
                self.held.store(down, Relaxed);
            }
            match !s.ptt || self.held.load(Relaxed) {
                true => ui.colored_label(egui::Color32::from_rgb(220, 50, 50), "● ON AIR"),
                false => ui.weak("○ Standby"),
            };
        });

        ui.separator();
        ui.heading("Share settings");
        ui.horizontal(|ui| {
            if ui.button("Copy share code").clicked() {
                ui.ctx().copy_text(s.params.share_code());
                self.share_msg = "Copied. Paste it to your friends.".into();
            }
            if ui.button("Apply pasted code").clicked() {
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
        if let Some(e) = self.audio.take_error() {
            self.status = format!("Error: {e}");
        }
        let before = self.s.clone();
        egui::CentralPanel::default().show(ui, |ui| egui::ScrollArea::vertical().show(ui, |ui| self.draw(ui)));
        if self.s != before {
            if self.s.input_device != before.input_device || self.s.engine != before.engine {
                self.restart_capture();
            }
            if self.s.monitor != before.monitor
                && let Err(e) = self.audio.set_monitor(self.s.monitor)
            {
                self.s.monitor = false;
                self.status = format!("Error: {e}");
            }
            self.sync();
            config::save(APP, &self.s);
        }
    }
}

//! Against a real PipeWire: a private one with fake devices, without a session manager. Skipped
//! where `pipewire` isn't installed.
#![cfg(target_os = "linux")]
use cpal::traits::{DeviceTrait, HostTrait};
use noise_cancellation::audio::Audio;
use noise_cancellation::denoise::Engine;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MIC: &str = "Test Mic";
const VIRTUAL: &str = "Virtual Mic";
const MIC_ARGS: &str = r#"{ factory.name = audiotestsrc node.name = "test" node.description = "Test Mic"
    media.class = Audio/Source object.linger = true node.driver = true audio.channels = 1 audio.position = [ MONO ] }"#;
const CONF: &str = r#"
context.properties = { core.daemon = true, core.name = pipewire-0 }
context.spa-libs = { audio.convert.* = audioconvert/libspa-audioconvert, support.* = support/libspa-support
    audiotestsrc = audiotestsrc/libspa-audiotestsrc }
context.modules = [
    { name = libpipewire-module-protocol-native }
    { name = libpipewire-module-metadata }
    { name = libpipewire-module-spa-node-factory }
    { name = libpipewire-module-client-node }
    { name = libpipewire-module-access }
    { name = libpipewire-module-adapter }
    { name = libpipewire-module-link-factory }
]
"#;

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_server(conf: &std::path::Path) -> Server {
    Server(Command::new("pipewire").arg("-c").arg(conf).stderr(Stdio::null()).spawn().expect("pipewire starts"))
}

fn plug_in_mic() {
    let plug = || Command::new("pw-cli").args(["create-node", "adapter", MIC_ARGS]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    while !plug().unwrap().success() {
        std::thread::sleep(Duration::from_millis(100)); // PipeWire is still starting
    }
}

/// Calls `recover` like the app does until `done` is true.
fn wait(audio: &mut Audio, what: &str, done: impl Fn(&Audio) -> bool) {
    let start = Instant::now();
    while !done(audio) {
        assert!(start.elapsed() < Duration::from_secs(15), "timed out: {what}. Error: {:?}", audio.error());
        audio.recover();
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn virtual_mic_exists() -> bool {
    let host = cpal::host_from_id(cpal::HostId::PipeWire);
    host.is_ok_and(|h| h.input_devices().unwrap().any(|d| d.description().is_ok_and(|d| d.name() == VIRTUAL)))
}

#[test]
fn recovers_when_the_mic_or_pipewire_comes_back() {
    if Command::new("pipewire").arg("--version").stdout(Stdio::null()).status().is_err() {
        return eprintln!("skipped: pipewire isn't installed");
    }
    let dir = std::env::temp_dir().join(format!("noise-cancellation-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: the only test in this binary, and no other thread is running yet.
    unsafe { std::env::set_var("XDG_RUNTIME_DIR", &dir) };
    let conf = dir.join("test.conf");
    std::fs::write(&conf, CONF).unwrap();

    // At login: the app can be there before PipeWire, and PipeWire before the mic.
    let mut audio = Audio::new(Arc::default(), VIRTUAL, Arc::new(Mutex::new(|_: &mut _| {})));
    audio.start_capture(Some(MIC), Engine::RNNoise);
    assert!(audio.error().is_some_and(|e| e.contains("PipeWire")), "{:?}", audio.error());
    let server = start_server(&conf);
    wait(&mut audio, "virtual mic", |a| a.error().is_some_and(|e| e == "Test Mic isn't connected") && virtual_mic_exists());
    plug_in_mic();
    wait(&mut audio, "mic plugged in", |a| a.error().is_none());

    // Only real mics are listed: not our own, and not what other programs (here: we) record with.
    audio.refresh_devices();
    assert_eq!(audio.input_devices(), [MIC]);

    drop(server);
    wait(&mut audio, "PipeWire gone", |a| a.error().is_some());
    let _server = start_server(&conf);
    plug_in_mic();
    wait(&mut audio, "PipeWire back", |a| a.error().is_none());
    assert!(virtual_mic_exists());
    let _ = std::fs::remove_dir_all(&dir);
}

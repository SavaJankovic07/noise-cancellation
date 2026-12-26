use crate::denoise::{Denoiser, Engine, FRAME, Live, RATE, Resampler};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use ringbuf::{HeapCons, HeapProd, HeapRb, traits::*};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(windows)]
const CABLE_PLAYBACK: &str = "CABLE Input";

const RING: usize = RATE as usize; // 1 s
/// Clock-drift control: when more than HIGH samples are left over in every read for a second, drop
/// the oldest down to TARGET. The mic's blocks can be long: only the lowest level shows drift.
const HIGH: usize = 2400; // 50 ms
const TARGET: usize = 960; // 20 ms
/// More than this is no block but a backlog (nobody was recording): drop it right away.
const BACKLOG: usize = RING / 2;

type Prod = Arc<Mutex<Option<HeapProd<f32>>>>;
/// Why a stream died or couldn't be opened. Each opening gets a new slot, so a late error from the
/// old stream (dropping it counts as a disconnect) can't blame the new one.
pub(crate) type ErrSlot = Arc<Mutex<Option<String>>>;
/// Extra effect run on each denoised frame, before the virtual mic and the monitor.
pub type Post = Arc<Mutex<dyn FnMut(&mut [f32; FRAME]) + Send>>;

/// How often `recover` tries to reopen dead streams.
const RETRY: Duration = Duration::from_secs(2);

pub struct Audio {
    /// None while PipeWire is down.
    host: Option<cpal::Host>,
    pub live: Arc<Live>,
    /// What apps should pick as their microphone; also hidden from our input list (feedback loop).
    pub mic: &'static str,
    post: Post,
    /// Feeds the virtual mic; lives for the whole app so apps never lose the device.
    out: Prod,
    mon: Prod,
    /// The mic in use, or the one we're waiting for. Empty until there is one.
    pub device: String,
    engine: Engine,
    out_error: ErrSlot,
    capture_error: ErrSlot,
    mon_error: ErrSlot,
    last_try: Instant,
    #[cfg(windows)]
    output: Option<cpal::Stream>,
    capture: Option<cpal::Stream>,
    monitor: Option<cpal::Stream>,
}

impl Audio {
    /// `mic` names the virtual mic on Linux. Windows always uses VB-CABLE.
    pub fn new(live: Arc<Live>, mic: &'static str, post: Post) -> Self {
        let mut audio = Self {
            host: host(),
            live,
            mic: if cfg!(windows) { "CABLE Output" } else { mic }, // VB-CABLE's recording side
            post,
            out: Prod::default(),
            mon: Prod::default(),
            device: String::new(),
            engine: Engine::default(),
            out_error: ErrSlot::default(),
            capture_error: ErrSlot::default(),
            mon_error: ErrSlot::default(),
            last_try: Instant::now(),
            #[cfg(windows)]
            output: None,
            capture: None,
            monitor: None,
        };
        audio.open_output();
        audio
    }

    /// What doesn't work right now, if anything. The virtual mic (e.g. VB-CABLE missing) comes
    /// first: nothing works without it.
    pub fn error(&self) -> Option<String> {
        [&self.out_error, &self.capture_error, &self.mon_error].into_iter().find_map(|e| e.lock().unwrap().clone())
    }

    /// Reopens streams that died, e.g. because the mic was unplugged, the PC slept or PipeWire
    /// restarted. Call it often: it does nothing unless one is down, and then tries every RETRY.
    /// True if it tried, which also refreshes the device list.
    pub fn recover(&mut self) -> bool {
        let down = |e: &ErrSlot| e.lock().unwrap().is_some();
        let (out, capture, mon) = (down(&self.out_error), down(&self.capture_error), down(&self.mon_error));
        if !(out || capture || mon) || self.last_try.elapsed() < RETRY {
            return false;
        }
        self.refresh_devices();
        if out {
            self.open_output();
        }
        if capture {
            self.restart_capture();
        }
        if mon {
            self.set_monitor(true);
        }
        self.last_try = Instant::now();
        true
    }

    pub fn refresh_devices(&mut self) {
        self.host = host(); // PipeWire host snapshots devices at creation
    }

    fn open_output(&mut self) {
        let (prod, cons) = HeapRb::<f32>::new(RING).split();
        self.out_error = ErrSlot::default();
        #[cfg(target_os = "linux")]
        let res = crate::linux_source::spawn(cons, self.mic, self.out_error.clone());
        #[cfg(windows)]
        let res = {
            self.output = None;
            open_cable(self.host.as_ref(), cons, &self.out_error).map(|s| self.output = Some(s))
        };
        match res {
            Ok(()) => *self.out.lock().unwrap() = Some(prod),
            Err(e) => *self.out_error.lock().unwrap() = Some(e),
        }
    }

    /// Real microphones only: never our own virtual mic (feedback loop), never PipeWire's
    /// "default_input" placeholder (it follows the system default, which may be our mic), never
    /// the streams of programs that are recording.
    fn devices(&self) -> Vec<cpal::Device> {
        let Some(Ok(devs)) = self.host.as_ref().map(HostTrait::input_devices) else { return vec![] };
        devs.filter(|d| !d.supports_output()) // PipeWire lists sinks as duplex; keep real sources
            // cpal lists recording streams as devices too, and only their Debug output tells.
            .filter(|d| !format!("{d:?}").contains("role: StreamInput"))
            .filter(|d| {
                let n = name(d);
                !n.contains(self.mic) && n != "default_input"
            })
            .collect()
    }

    pub fn input_devices(&self) -> Vec<String> {
        self.devices().iter().map(name).collect()
    }

    /// (Re)start capture from `device` through `engine`. None = the mic in use; at first the system
    /// default if it's a real mic (Windows), else the first mic.
    pub fn start_capture(&mut self, device: Option<&str>, engine: Engine) {
        if let Some(d) = device {
            self.device = d.into();
        }
        self.engine = engine;
        self.restart_capture();
        self.last_try = Instant::now();
    }

    fn restart_capture(&mut self) {
        self.capture = None;
        self.capture_error = ErrSlot::default();
        match self.open_capture() {
            Ok(stream) => self.capture = Some(stream),
            Err(e) => *self.capture_error.lock().unwrap() = Some(e),
        }
    }

    fn open_capture(&mut self) -> Result<cpal::Stream, String> {
        let mut devs = self.devices();
        if self.device.is_empty() {
            let default = self.host.as_ref().and_then(HostTrait::default_input_device).map(|d| name(&d));
            let names = || devs.iter().map(name);
            self.device = names().find(|n| Some(n) == default.as_ref()).or(names().next()).ok_or("no microphone found")?;
        }
        let i = devs.iter().position(|d| name(d) == self.device).ok_or_else(|| format!("{} isn't connected", self.device))?;
        let dev = devs.swap_remove(i);
        let cfg = dev.default_input_config().map_err(err)?;
        let ch = cfg.channels() as usize;
        let mut resampler = Resampler::new(cfg.sample_rate());
        let (tx, rx) = std::sync::mpsc::sync_channel::<[f32; FRAME]>(64);
        let (mut frame, mut n) = ([0f32; FRAME], 0);
        let config = cpal::StreamConfig {
            channels: cfg.channels(),
            sample_rate: cfg.sample_rate(),
            buffer_size: cpal::BufferSize::Default,
        };
        let stream = dev
            .build_input_stream(
                config,
                move |data: &[f32], _: &_| {
                    for s in data.chunks_exact(ch) {
                        resampler.push(s.iter().sum::<f32>() / ch as f32, |x| {
                            frame[n] = x;
                            n += 1;
                            if n == FRAME {
                                n = 0;
                                let _ = tx.try_send(frame); // full = worker stalled; drop rather than block
                            }
                        });
                    }
                },
                reporter(&self.capture_error),
                None,
            )
            .map_err(err)?;
        // After the device opened: loading DeepFilterNet takes a second, too long for every retry.
        spawn_denoiser(self.engine, rx, self.live.clone(), self.post.clone(), self.out.clone(), self.mon.clone())?;
        stream.play().map_err(err)?;
        Ok(stream)
    }

    /// "Hear myself": play the cleaned audio on the default output.
    pub fn set_monitor(&mut self, on: bool) {
        *self.mon.lock().unwrap() = None;
        self.monitor = None;
        self.mon_error = ErrSlot::default();
        if on && let Err(e) = self.open_monitor() {
            *self.mon_error.lock().unwrap() = Some(e);
        }
    }

    fn open_monitor(&mut self) -> Result<(), String> {
        let dev = self.host.as_ref().and_then(HostTrait::default_output_device).ok_or("no output device")?;
        let (prod, cons) = HeapRb::<f32>::new(RING).split();
        self.monitor = Some(play(&dev, cons, &self.mon_error)?);
        *self.mon.lock().unwrap() = Some(prod);
        Ok(())
    }
}

/// On Linux only PipeWire will do: while it's down, cpal's default is raw ALSA.
fn host() -> Option<cpal::Host> {
    #[cfg(target_os = "linux")]
    return cpal::host_from_id(cpal::HostId::PipeWire).ok();
    #[cfg(windows)]
    Some(cpal::default_host())
}

/// The denoiser runs on its own thread (DeepFilterNet's model isn't Send, and this keeps
/// heavy work off the audio callback). It exits when the capture stream drops `tx`.
fn spawn_denoiser(
    engine: Engine,
    rx: std::sync::mpsc::Receiver<[f32; FRAME]>,
    live: Arc<Live>,
    post: Post,
    out: Prod,
    mon: Prod,
) -> Result<(), String> {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut den = match Denoiser::new(engine) {
            Ok(d) => d,
            Err(e) => return ready_tx.send(Err(e)).unwrap_or(()),
        };
        let _ = ready_tx.send(Ok(()));
        while let Ok(mut frame) = rx.recv() {
            den.process(&mut frame, &live);
            if let Ok(mut post) = post.lock() {
                (*post)(&mut frame);
            }
            push(&out, &frame);
            push(&mon, &frame);
        }
    });
    ready_rx.recv().unwrap_or(Err("denoiser thread died".into()))
}

#[cfg(windows)]
fn open_cable(host: Option<&cpal::Host>, cons: HeapCons<f32>, error: &ErrSlot) -> Result<cpal::Stream, String> {
    let dev = host
        .ok_or("no audio system")?
        .output_devices()
        .map_err(err)?
        .find(|d| name(d).contains(CABLE_PLAYBACK))
        .ok_or("VB-CABLE not found - install it from vb-audio.com/Cable and restart")?;
    play(&dev, cons, error)
}

fn play(dev: &cpal::Device, cons: HeapCons<f32>, error: &ErrSlot) -> Result<cpal::Stream, String> {
    let ch = dev.default_output_config().map_err(err)?.channels();
    let config = cpal::StreamConfig { channels: ch, sample_rate: RATE, buffer_size: cpal::BufferSize::Default };
    let mut player = Player::new(cons);
    let stream = dev
        .build_output_stream(config, move |out: &mut [f32], _: &_| player.fill(out, ch as usize), reporter(error), None)
        .map_err(err)?;
    stream.play().map_err(err)?;
    Ok(stream)
}

/// The reading end of a ring, for a real-time output callback.
pub struct Player {
    cons: HeapCons<f32>,
    /// The fewest samples left after a read, over the last `seen` samples.
    low: usize,
    seen: usize,
}

impl Player {
    pub fn new(cons: HeapCons<f32>) -> Self {
        Self { cons, low: usize::MAX, seen: 0 }
    }

    /// Fill an interleaved output buffer from the mono ring. Underflow plays silence.
    // shortcut: drift is fixed by dropping/padding samples (rare clicks), use adaptive resampling if audible
    pub fn fill(&mut self, out: &mut [f32], channels: usize) {
        let frames = out.len() / channels;
        let left = self.cons.occupied_len().saturating_sub(frames);
        (self.low, self.seen) = (self.low.min(left), self.seen + frames);
        let extra = if left > BACKLOG {
            left
        } else if self.seen >= RATE as usize && self.low > HIGH {
            self.low
        } else {
            0
        };
        if extra > 0 {
            self.cons.skip(extra - TARGET);
        }
        if extra > 0 || self.seen >= RATE as usize {
            (self.low, self.seen) = (usize::MAX, 0);
        }
        for f in out.chunks_mut(channels) {
            f.fill(self.cons.try_pop().unwrap_or(0.0));
        }
    }
}

fn push(p: &Prod, frame: &[f32]) {
    // try_lock: never block the audio thread; contention only happens while toggling the monitor
    if let Ok(mut g) = p.try_lock()
        && let Some(p) = g.as_mut()
    {
        p.push_slice(frame);
    }
}

fn reporter(slot: &ErrSlot) -> impl FnMut(cpal::Error) + Send + 'static {
    let slot = slot.clone();
    move |e| {
        use cpal::ErrorKind::*;
        if !matches!(e.kind(), Xrun | DeviceChanged | RealtimeDenied) {
            *slot.lock().unwrap() = Some(e.to_string());
        }
    }
}

fn name(d: &cpal::Device) -> String {
    d.description().map(|d| d.name().to_string()).unwrap_or_default()
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_handles_backlog_drift_and_underflow() {
        let (mut prod, cons) = HeapRb::<f32>::new(RING).split();
        let mut player = Player::new(cons);
        let mut out = [1.0f32; 2 * 256];
        player.fill(&mut out, 2); // empty -> silence
        assert!(out.iter().all(|&s| s == 0.0));

        prod.push_slice(&(0..40_000).map(|i| i as f32).collect::<Vec<_>>());
        player.fill(&mut out, 2); // backlog trimmed to TARGET after this read
        assert_eq!(prod.occupied_len(), TARGET);
        assert_eq!(out[0], out[1]); // mono duplicated to both channels
        assert_eq!(out[0], (40_000 - 256 - TARGET) as f32); // oldest samples dropped

        prod.push_slice(&[0.0; HIGH]);
        for second in 0..2 {
            assert_eq!(prod.occupied_len() > HIGH, second == 0); // drift: a level that stays high
            for _ in 0..RATE.div_ceil(256) {
                prod.push_slice(&[0.0; 256]);
                player.fill(&mut out, 2);
            }
        }
        assert_eq!(prod.occupied_len(), TARGET);
    }

    /// Plays a mic that delivers `mic` samples at a time, `ppm` too fast, to an app that reads
    /// `app` at a time. Returns the breaks (silence or skips) in a minute and the highest level.
    fn breaks(mic: usize, app: usize, ppm: f64) -> (usize, usize) {
        let (mut prod, cons) = HeapRb::<f32>::new(RING).split();
        let mut player = Player::new(cons);
        let mut out = vec![0f32; app];
        let (mut breaks, mut max) = (0, 0);
        let (mut recorded, mut pushed, mut last) = (0, 0, 0.0);
        for read in 1..=65 * RATE as usize / app {
            // The denoiser passes on whole frames of the blocks that have arrived by now.
            while (recorded + mic) as f64 <= (read * app) as f64 * (1.0 + ppm * 1e-6) {
                recorded += mic;
            }
            while pushed + FRAME <= recorded {
                prod.push_slice(&[1.0; FRAME].map(|_| {
                    pushed += 1;
                    pushed as f32
                }));
            }
            player.fill(&mut out, 1);
            max = max.max(prod.occupied_len());
            // Settling in at the start doesn't count.
            if read * app > 5 * RATE as usize {
                breaks += (out[0] != last + 1.0 || out.windows(2).any(|w| w[1] != w[0] + 1.0)) as usize; // numbered
            }
            last = out[app - 1];
        }
        (breaks, max)
    }

    #[test]
    fn long_mic_blocks_play_without_breaks() {
        for (mic, app) in [(1024, 480), (2048, 256), (4096, 256), (4096, 1024)] {
            for ppm in [-20.0, 20.0] {
                let (breaks, max) = breaks(mic, app, ppm);
                println!("mic {mic}, app {app}, {ppm} ppm: {breaks} breaks a minute, at most {max} queued");
                assert!(breaks <= 3, "mic {mic}, app {app}, {ppm} ppm: {breaks} breaks a minute");
                assert!(max <= mic + app + HIGH + 2 * TARGET, "mic {mic}, app {app}, {ppm} ppm: latency grew to {max}");
            }
        }
    }
}

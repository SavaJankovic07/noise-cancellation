use crate::denoise::{Denoiser, Engine, FRAME, Live, RATE, Resampler};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use ringbuf::{HeapCons, HeapProd, HeapRb, traits::*};
use std::sync::{Arc, Mutex};

#[cfg(windows)]
const CABLE_PLAYBACK: &str = "CABLE Input";

const RING: usize = RATE as usize; // 1 s
/// Clock-drift control: when more than HIGH samples are queued, drop the oldest down to TARGET.
const HIGH: usize = 2400; // 50 ms
const TARGET: usize = 960; // 20 ms

type Prod = Arc<Mutex<Option<HeapProd<f32>>>>;
type ErrSlot = Arc<Mutex<Option<String>>>;
/// Extra effect run on each denoised frame, before the virtual mic and the monitor.
pub type Post = Arc<Mutex<dyn FnMut(&mut [f32; FRAME]) + Send>>;

pub struct Audio {
    host: cpal::Host,
    pub live: Arc<Live>,
    /// What apps should pick as their microphone; also hidden from our input list (feedback loop).
    pub mic: &'static str,
    post: Post,
    /// Feeds the virtual mic; lives for the whole app so apps never lose the device.
    out: Prod,
    mon: Prod,
    error: ErrSlot,
    /// Virtual mic couldn't be created (e.g. VB-CABLE missing); nothing works until fixed.
    pub output_error: Option<String>,
    #[cfg(windows)]
    _output: Option<cpal::Stream>,
    capture: Option<cpal::Stream>,
    monitor: Option<cpal::Stream>,
}

impl Audio {
    /// `mic` names the virtual mic on Linux. Windows always uses VB-CABLE.
    pub fn new(live: Arc<Live>, mic: &'static str, post: Post) -> Self {
        let (prod, cons) = HeapRb::<f32>::new(RING).split();
        let error = ErrSlot::default();
        let host = cpal::default_host();
        #[cfg(target_os = "linux")]
        let res = crate::linux_source::spawn(cons, mic);
        #[cfg(windows)]
        let (res, _output) = match open_cable(&host, cons, &error) {
            Ok(s) => (Ok(()), Some(s)),
            Err(e) => (Err(e), None),
        };
        Self {
            output_error: res.err(),
            host,
            live,
            mic: if cfg!(windows) { "CABLE Output" } else { mic }, // VB-CABLE's recording side
            post,
            out: Arc::new(Mutex::new(Some(prod))),
            mon: Prod::default(),
            error,
            #[cfg(windows)]
            _output,
            capture: None,
            monitor: None,
        }
    }

    /// Latest async error from a stream or from startup, if any.
    pub fn take_error(&self) -> Option<String> {
        self.error.lock().unwrap().take()
    }

    pub fn refresh_devices(&mut self) {
        self.host = cpal::default_host(); // PipeWire host snapshots devices at creation
    }

    /// Real microphones only: never our own virtual mic (feedback loop), never PipeWire's
    /// "default_input" placeholder (it follows the system default, which may be our mic).
    fn devices(&self) -> Vec<cpal::Device> {
        let Ok(devs) = self.host.input_devices() else { return vec![] };
        devs.filter(|d| !d.supports_output()) // PipeWire lists sinks as duplex; keep real sources
            .filter(|d| {
                let n = name(d);
                !n.contains(self.mic) && n != "default_input"
            })
            .collect()
    }

    pub fn input_devices(&self) -> Vec<String> {
        self.devices().iter().map(name).collect()
    }

    /// (Re)start capture from `device` through `engine`. None = the system default if it's a
    /// real mic (Windows), else the first mic. Returns the device name.
    pub fn start_capture(&mut self, device: Option<&str>, engine: Engine) -> Result<String, String> {
        self.capture = None;
        let mut devs = self.devices();
        let default = self.host.default_input_device().map(|d| name(&d));
        let i = match device {
            Some(n) => devs.iter().position(|d| name(d) == n),
            None => Some(devs.iter().position(|d| Some(name(d)) == default).unwrap_or(0)).filter(|_| !devs.is_empty()),
        }
        .ok_or("input device not found")?;
        let dev = devs.swap_remove(i);
        let cfg = dev.default_input_config().map_err(err)?;
        let ch = cfg.channels() as usize;
        let mut resampler = Resampler::new(cfg.sample_rate());
        let (tx, rx) = std::sync::mpsc::sync_channel::<[f32; FRAME]>(64);
        spawn_denoiser(engine, rx, self.live.clone(), self.post.clone(), self.out.clone(), self.mon.clone())?;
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
                reporter(&self.error),
                None,
            )
            .map_err(err)?;
        stream.play().map_err(err)?;
        self.capture = Some(stream);
        Ok(name(&dev))
    }

    /// "Hear myself": play the cleaned audio on the default output.
    pub fn set_monitor(&mut self, on: bool) -> Result<(), String> {
        *self.mon.lock().unwrap() = None;
        self.monitor = None;
        if on {
            let dev = self.host.default_output_device().ok_or("no output device")?;
            let (prod, cons) = HeapRb::<f32>::new(RING).split();
            self.monitor = Some(play(&dev, cons, &self.error)?);
            *self.mon.lock().unwrap() = Some(prod);
        }
        Ok(())
    }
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
fn open_cable(host: &cpal::Host, cons: HeapCons<f32>, error: &ErrSlot) -> Result<cpal::Stream, String> {
    let dev = host
        .output_devices()
        .map_err(err)?
        .find(|d| name(d).contains(CABLE_PLAYBACK))
        .ok_or("VB-CABLE not found - install it from vb-audio.com/Cable and restart")?;
    play(&dev, cons, error)
}

fn play(dev: &cpal::Device, mut cons: HeapCons<f32>, error: &ErrSlot) -> Result<cpal::Stream, String> {
    let ch = dev.default_output_config().map_err(err)?.channels();
    let config = cpal::StreamConfig { channels: ch, sample_rate: RATE, buffer_size: cpal::BufferSize::Default };
    let stream = dev
        .build_output_stream(config, move |out: &mut [f32], _: &_| fill(&mut cons, out, ch as usize), reporter(error), None)
        .map_err(err)?;
    stream.play().map_err(err)?;
    Ok(stream)
}

/// Fill an interleaved output buffer from the mono ring. Underflow plays silence.
// shortcut: drift is fixed by dropping/padding samples (rare clicks), use adaptive resampling if audible
pub fn fill(cons: &mut HeapCons<f32>, out: &mut [f32], channels: usize) {
    let frames = out.len() / channels;
    let queued = cons.occupied_len();
    if queued > frames + HIGH {
        cons.skip(queued - frames - TARGET);
    }
    for f in out.chunks_mut(channels) {
        f.fill(cons.try_pop().unwrap_or(0.0));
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
    fn fill_handles_drift_and_underflow() {
        let (mut prod, mut cons) = HeapRb::<f32>::new(RING).split();
        let mut out = [1.0f32; 2 * 256];
        fill(&mut cons, &mut out, 2); // empty -> silence
        assert!(out.iter().all(|&s| s == 0.0));

        prod.push_slice(&(0..10_000).map(|i| i as f32).collect::<Vec<_>>());
        fill(&mut cons, &mut out, 2); // backlog trimmed to TARGET after this read
        assert_eq!(cons.occupied_len(), TARGET);
        assert_eq!(out[0], out[1]); // mono duplicated to both channels
        assert_eq!(out[0], (10_000 - 256 - TARGET) as f32); // oldest samples dropped
    }
}

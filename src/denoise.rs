use df::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::{ArrayView2, ArrayViewMut2};
use nnnoiseless::DenoiseState;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};

/// 10 ms at 48 kHz: the hop size of both engines.
pub const FRAME: usize = 480;
pub const RATE: u32 = 48_000;
/// Gate stays open this many frames (300 ms) after the last speech.
const HOLD_FRAMES: u32 = 30;
/// Default voice-gate threshold: the speech score (%) a frame needs to count as speech.
pub const GATE_THRESHOLD: u8 = 60;
/// The speech meter's peak falls by this much per frame: full scale in 1 s.
const METER_FALL: f32 = 0.01;

/// DeepFilterNet's local SNR estimate (dB, -15..35) as a 0-1 speech score, on the same scale as
/// RNNoise's speech probability. 0 dB maps to 0.6, the default threshold (measured: no noise
/// frames above 0 dB, ~60% of speech frames); 10 dB and up is 1.
fn df_score(lsnr: f32) -> f32 {
    ((lsnr + 15.0) / 25.0).clamp(0.0, 1.0)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Engine {
    #[default]
    DeepFilterNet,
    RNNoise,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Strength {
    Low,
    Medium,
    #[default]
    High,
    Max,
}

impl Strength {
    pub const ALL: [Strength; 4] = [Strength::Low, Strength::Medium, Strength::High, Strength::Max];
    /// Maximum noise attenuation in dB (100 = unlimited).
    fn db(self) -> f32 {
        [12.0, 24.0, 40.0, 100.0][self as usize]
    }
}

/// Settings the audio thread reads live, without restarting anything.
pub struct Live {
    pub enabled: AtomicBool,
    pub muted: AtomicBool,
    pub gate: AtomicBool,
    pub strength: AtomicU8,
    /// Voice gate: the speech score (0-100) a frame needs to count as speech.
    pub gate_threshold: AtomicU8,
    /// Out, for a meter: the recent peak speech score (0-100). 0 while noise cancellation is off.
    pub speech: AtomicU8,
}

impl Default for Live {
    fn default() -> Self {
        Self {
            enabled: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            gate: AtomicBool::new(false),
            strength: AtomicU8::new(0),
            gate_threshold: AtomicU8::new(GATE_THRESHOLD),
            speech: AtomicU8::new(0),
        }
    }
}

enum Model {
    Deep(Box<DfTract>, f32),
    /// RNNoise state + previous dry frame (RNNoise output lags input by one frame).
    Rnn(Box<DenoiseState<'static>>, Box<[f32; FRAME]>),
}

pub struct Denoiser {
    model: Model,
    gain: f32,
    hold: u32,
    /// Peak speech score for `Live::speech`.
    meter: f32,
    tmp: [f32; FRAME],
}

impl Denoiser {
    pub fn new(engine: Engine) -> Result<Self, String> {
        let model = match engine {
            Engine::DeepFilterNet => {
                let df = DfTract::new(DfParams::default(), &RuntimeParams::default())
                    .map_err(|e| format!("DeepFilterNet failed to load: {e:#}"))?;
                assert_eq!(df.hop_size, FRAME);
                Model::Deep(Box::new(df), 100.0)
            }
            Engine::RNNoise => Model::Rnn(DenoiseState::new(), Box::new([0.0; FRAME])),
        };
        Ok(Self { model, gain: 1.0, hold: 0, meter: 0.0, tmp: [0.0; FRAME] })
    }

    /// Process one 10 ms mono frame in place.
    pub fn process(&mut self, frame: &mut [f32; FRAME], live: &Live) {
        let enabled = live.enabled.load(Relaxed);
        let db = Strength::ALL[live.strength.load(Relaxed) as usize % 4].db();
        // 0-1, None while noise cancellation is off (no model runs).
        let score = enabled.then(|| match &mut self.model {
            Model::Deep(df, applied) => {
                if *applied != db {
                    df.set_atten_lim(db);
                    *applied = db;
                }
                let noisy = ArrayView2::from_shape((1, FRAME), &frame[..]).unwrap();
                let enh = ArrayViewMut2::from_shape((1, FRAME), &mut self.tmp[..]).unwrap();
                let lsnr = df.process(noisy, enh).unwrap_or(-15.0);
                frame.copy_from_slice(&self.tmp);
                df_score(lsnr)
            }
            Model::Rnn(st, dry) => {
                let input = frame.map(|s| s * 32768.0);
                let vad = st.process_frame(&mut self.tmp, &input);
                let g = 10f32.powf(-db / 20.0);
                for i in 0..FRAME {
                    let wet = self.tmp[i] / 32768.0;
                    (dry[i], frame[i]) = (frame[i], wet * (1.0 - g) + dry[i] * g);
                }
                vad
            }
        });
        let threshold = live.gate_threshold.load(Relaxed) as f32 / 100.0;
        let speech = score.is_none_or(|s| s > threshold);
        self.meter = score.unwrap_or(0.0).max(self.meter - METER_FALL);
        live.speech.store((self.meter * 100.0).round() as u8, Relaxed);

        if speech {
            self.hold = HOLD_FRAMES;
        } else {
            self.hold = self.hold.saturating_sub(1);
        }
        let gated = enabled && live.gate.load(Relaxed) && self.hold == 0;
        let target = if live.muted.load(Relaxed) || gated { 0.0 } else { 1.0 };
        // Linear fade over the frame to avoid clicks.
        let start = self.gain;
        for (i, s) in frame.iter_mut().enumerate() {
            *s *= start + (target - start) * (i + 1) as f32 / FRAME as f32;
        }
        self.gain = target;
    }
}

/// Streaming linear resampler to 48 kHz, for mics that only run at e.g. 44.1 kHz
/// (WASAPI capture can't convert rates). Fine for voice going into a denoiser.
pub struct Resampler {
    step: f64,
    pos: f64,
    prev: f32,
}

impl Resampler {
    pub fn new(in_rate: u32) -> Self {
        Self { step: in_rate as f64 / RATE as f64, pos: 0.0, prev: 0.0 }
    }

    pub fn push(&mut self, x: f32, mut out: impl FnMut(f32)) {
        while self.pos < 1.0 {
            out(self.prev + (x - self.prev) * self.pos as f32);
            self.pos += self.step;
        }
        self.pos -= 1.0;
        self.prev = x;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic white noise in [-amp, amp].
    fn noise(n: usize, amp: f32) -> Vec<f32> {
        let mut x = 0x2545F491u32;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as f32 / u32::MAX as f32 * 2.0 - 1.0) * amp
            })
            .collect()
    }

    /// A 140 Hz buzz with harmonics, pulsing on and off 3 times a second.
    fn voice(n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let env = (t * 2.0 * std::f32::consts::PI * 3.0).sin().max(0.0);
                env * (1..20).map(|h| (t * 140.0 * h as f32 * std::f32::consts::TAU).sin() / h as f32).sum::<f32>() * 0.1
            })
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
    }

    fn live(strength: Strength) -> Live {
        let l = Live::default();
        l.enabled.store(true, Relaxed);
        l.strength.store(strength as u8, Relaxed);
        l
    }

    fn run(d: &mut Denoiser, input: &[f32], live: &Live) -> Vec<f32> {
        let mut out = Vec::new();
        for chunk in input.chunks_exact(FRAME) {
            let mut f: [f32; FRAME] = chunk.try_into().unwrap();
            d.process(&mut f, live);
            out.extend_from_slice(&f);
        }
        out
    }

    /// Output/input noise RMS ratio over the last second of 3 s of white noise.
    fn noise_ratio(engine: Engine, strength: Strength) -> f32 {
        let input = noise(3 * RATE as usize, 0.05);
        let out = run(&mut Denoiser::new(engine).unwrap(), &input, &live(strength));
        let tail = 2 * RATE as usize;
        rms(&out[tail..]) / rms(&input[tail..])
    }

    #[test]
    fn engines_remove_noise_and_strength_limits_it() {
        for engine in [Engine::RNNoise, Engine::DeepFilterNet] {
            let max = noise_ratio(engine, Strength::Max);
            let low = noise_ratio(engine, Strength::Low);
            println!("{engine:?}: max {max:.3}, low {low:.3}");
            assert!(max < 0.2, "{engine:?} barely removed noise: {max}");
            // Low = at most 12 dB (x0.25) attenuation.
            assert!(low > 0.2 && low > max * 1.5, "{engine:?} strength ignored: {low} vs {max}");
        }
    }

    #[test]
    fn mute_and_gate_silence_output() {
        let input = noise(RATE as usize, 0.05);
        let l = live(Strength::Low);
        l.muted.store(true, Relaxed);
        let out = run(&mut Denoiser::new(Engine::RNNoise).unwrap(), &input, &l);
        assert!(out[FRAME..].iter().all(|&s| s == 0.0));

        // Noise isn't speech, so the gate closes once RNNoise's VAD settles and the hold runs out.
        let l = live(Strength::Low);
        l.gate.store(true, Relaxed);
        let out = run(&mut Denoiser::new(Engine::RNNoise).unwrap(), &input, &l);
        assert!(out[out.len() / 2..].iter().all(|&s| s == 0.0));

        // Bypass passes audio through untouched.
        let l = live(Strength::Max);
        l.enabled.store(false, Relaxed);
        l.gate.store(true, Relaxed);
        assert_eq!(run(&mut Denoiser::new(Engine::RNNoise).unwrap(), &input, &l), input);
    }

    #[test]
    fn gate_threshold_decides_what_is_speech() {
        assert_eq!((df_score(-15.0), df_score(0.0), df_score(35.0)), (0.0, 0.6, 1.0));
        let input = voice(2 * RATE as usize);
        for engine in [Engine::RNNoise, Engine::DeepFilterNet] {
            let gate = |threshold| {
                let l = live(Strength::High);
                l.gate.store(true, Relaxed);
                l.gate_threshold.store(threshold, Relaxed);
                let out = run(&mut Denoiser::new(engine).unwrap(), &input, &l);
                (out[out.len() / 2..].iter().all(|&s| s == 0.0), l.speech.load(Relaxed))
            };
            let (silent, meter) = gate(GATE_THRESHOLD);
            assert!(!silent, "{engine:?} gated the voice at the default threshold");
            assert!(meter > 50, "{engine:?} speech meter only at {meter}");
            assert!(gate(100).0, "{engine:?} let something through a 100% threshold");
        }
    }

    #[test]
    fn rnnoise_dry_path_is_aligned() {
        // Cross-correlate the wet-only output with the input: the peak lag must be one
        // frame, the delay the dry signal gets in the strength blend.
        let input = voice(RATE as usize);
        let out = run(&mut Denoiser::new(Engine::RNNoise).unwrap(), &input, &live(Strength::Max));
        let corr = |lag: usize| -> f32 { (0..input.len() - lag).map(|i| input[i] * out[i + lag]).sum() };
        let best = (0..2 * FRAME).max_by(|&a, &b| corr(a).total_cmp(&corr(b))).unwrap();
        // ±1: RNNoise's input high-pass filter adds a fraction of a sample of phase delay.
        assert!(best.abs_diff(FRAME) <= 1, "{best}");
    }

    #[test]
    fn resampler_keeps_pitch() {
        let mut r = Resampler::new(44_100);
        let mut out = Vec::new();
        for i in 0..44_100 {
            r.push((i as f32 * 440.0 / 44_100.0 * std::f32::consts::TAU).sin(), |s| out.push(s));
        }
        assert!((out.len() as i32 - 48_000).abs() <= 1, "{}", out.len());
        let crossings = out.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        assert!((crossings as i32 - 440).abs() <= 1, "{crossings}");
    }
}

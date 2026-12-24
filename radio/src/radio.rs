//! The radio effect, run on every denoised 10 ms frame (48 kHz mono).
use noise_cancellation::denoise::{FRAME, RATE};
use serde::{Deserialize, Serialize};
use std::ops::RangeInclusive;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

pub const LOW_CUT: RangeInclusive<f32> = 100.0..=1000.0;
pub const HIGH_CUT: RangeInclusive<f32> = 1500.0..=6000.0;
pub const UNIT: RangeInclusive<f32> = 0.0..=1.0;
/// The minimum means off.
pub const STATIC: RangeInclusive<f32> = -60.0..=-10.0;
pub const VOLUME: RangeInclusive<f32> = -20.0..=12.0;
pub const SQUELCH: RangeInclusive<f32> = -30.0..=0.0;
/// Open-mic voice detection threshold, dBFS RMS per 10 ms frame.
pub const TALK: RangeInclusive<f32> = -70.0..=-20.0;
pub const TALK_DB: f32 = -50.0;

/// The sound settings, which is also what a share code contains.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Params {
    pub low_cut: f32,
    pub high_cut: f32,
    pub drive: f32,
    pub crush: f32,
    /// Static noise while on air, dBFS.
    pub static_db: f32,
    pub volume_db: f32,
    pub squelch: bool,
    pub squelch_db: f32,
}

const fn preset(low_cut: f32, high_cut: f32, drive: f32, static_db: f32) -> Params {
    Params { low_cut, high_cut, drive, crush: 0.0, static_db, volume_db: 0.0, squelch: true, squelch_db: -6.0 }
}

/// Tuned so a test voice matches reference recordings (freesound, CC-BY: timkahn, klankbeeld,
/// xperseai) in speech band (within 20 dB of peak), crest factor, and noise floor under speech.
pub const PRESETS: [(&str, Params); 3] = [
    ("Ground", preset(650.0, 4500.0, 0.3, -36.0)),   // 460-3970 Hz, crest 12 dB, floor -29 dB
    ("Aircraft", preset(300.0, 2200.0, 0.1, -54.0)), // 230-1850 Hz, crest 14 dB, floor -46 dB
    ("HF", preset(100.0, 2100.0, 0.1, -12.0)),       // 90-2500 Hz, crest 11 dB, floor -8 dB
];

impl Default for Params {
    fn default() -> Self {
        PRESETS[0].1
    }
}

impl Params {
    /// Share codes come from other people: keep every value in its slider range (NaN too).
    pub fn clamp(self) -> Self {
        let c = |v: f32, r: RangeInclusive<f32>| if v.is_nan() { *r.start() } else { v.clamp(*r.start(), *r.end()) };
        Params {
            low_cut: c(self.low_cut, LOW_CUT),
            high_cut: c(self.high_cut, HIGH_CUT),
            drive: c(self.drive, UNIT),
            crush: c(self.crush, UNIT),
            static_db: c(self.static_db, STATIC),
            volume_db: c(self.volume_db, VOLUME),
            squelch: self.squelch,
            squelch_db: c(self.squelch_db, SQUELCH),
        }
    }

    pub fn share_code(&self) -> String {
        format!("# radio-voice-changer share code\n{}", toml::to_string(self).unwrap())
    }

    /// Missing settings get their default, but text without any isn't a code.
    pub fn from_share_code(text: &str) -> Result<Self, String> {
        let known = toml::Table::try_from(Params::default()).unwrap();
        let code = text.parse::<toml::Table>().map_err(|e| e.message().to_string())?;
        if !code.keys().any(|k| known.contains_key(k)) {
            return Err("there are no sound settings in it".into());
        }
        code.try_into::<Params>().map(Params::clamp).map_err(|e| e.message().to_string())
    }
}

/// CC0 "radio sign-off squelch" by joviansounds (freesound #524205), 48 kHz mono s16le.
const CLIP: &[u8] = include_bytes!("../assets/squelch.s16");
const CLIP_LEN: usize = CLIP.len() / 2;
/// Key-up plays just the start of the clip, faded out.
const KEY_UP: usize = RATE as usize / 20;
/// Open mic: static (and optionally squelch) follows your voice, so voice activity can still close.
const TALK_HOLD: u32 = 30; // 300 ms
/// The level meter's peak falls this many dB per frame (50 dB/s).
const METER_FALL_DB: f32 = 0.5;

fn db(x: f32) -> f32 {
    10f32.powf(x / 20.0)
}

fn clip(i: usize) -> f32 {
    i16::from_le_bytes([CLIP[2 * i], CLIP[2 * i + 1]]) as f32 / 32768.0
}

pub struct Radio {
    pub params: Params,
    pub filter: bool,
    /// Push-to-talk mode: silent unless `held`.
    pub ptt: bool,
    /// Without PTT: play the squelch when you start and stop talking.
    pub vox_squelch: bool,
    /// Without PTT: a frame this loud (dBFS) counts as talking.
    pub talk_db: f32,
    /// Out, for a meter: the recent peak frame level, dBFS.
    pub level_db: f32,
    held: Arc<AtomicBool>,
    /// Silences everything, squelch and static included.
    muted: Arc<AtomicBool>,
    mute_gain: f32,
    /// Last frame's transmit state: the key with PTT, voice detected without.
    was_on: bool,
    /// Band-pass before and after the drive: clipping adds harmonics outside the band.
    voice: [Band; 2],
    hiss: [Band; 2],
    tuned: (f32, f32),
    sample: (u32, f32),
    rng: u32,
    talk: u32,
    voice_gain: f32,
    air_gain: f32,
    /// Squelch clip playback: (position, end).
    playing: (usize, usize),
}

impl Radio {
    pub fn new(held: Arc<AtomicBool>, muted: Arc<AtomicBool>) -> Self {
        Self {
            muted,
            mute_gain: 1.0,
            params: Params::default(),
            filter: true,
            ptt: false,
            held,
            vox_squelch: false,
            talk_db: TALK_DB,
            level_db: -100.0,
            was_on: false,
            voice: Default::default(),
            hiss: Default::default(),
            tuned: (0.0, 0.0),
            sample: (0, 0.0),
            rng: 0x2545F491,
            talk: 0,
            voice_gain: 0.0,
            air_gain: 0.0,
            playing: (0, 0),
        }
    }

    pub fn process(&mut self, frame: &mut [f32; FRAME]) {
        let p = self.params;
        if self.tuned != (p.low_cut, p.high_cut) {
            self.tuned = (p.low_cut, p.high_cut);
            for b in self.voice.iter_mut().chain(&mut self.hiss) {
                b.tune(p.low_cut, p.high_cut);
            }
        }
        let key = self.held.load(Relaxed);
        let power = frame.iter().map(|x| x * x).sum::<f32>() / FRAME as f32;
        let level = 10.0 * power.max(1e-10).log10();
        self.level_db = level.max(self.level_db - METER_FALL_DB);
        self.talk = if level > self.talk_db { TALK_HOLD } else { self.talk.saturating_sub(1) };
        let on = if self.ptt { key } else { self.talk > 0 };
        // Squelch is part of the radio sound: with the filter off, push-to-talk just gates the mic.
        if p.squelch && self.filter && (self.ptt || self.vox_squelch) && on != self.was_on {
            self.playing = (0, if on { KEY_UP } else { CLIP_LEN });
        }
        self.was_on = on;
        let held = !self.ptt || key;
        let on_air = on || self.playing.0 < self.playing.1;

        let k = p.drive * 20.0;
        let hold = 1 + (p.crush * 7.0).round() as u32;
        // Uniform noise has power 1/3; the band keeps roughly bandwidth/Nyquist of it.
        let hiss = match self.filter && p.static_db > *STATIC.start() {
            true => db(p.static_db) * (3.0 * RATE as f32 / 2.0 / (p.high_cut - p.low_cut)).sqrt(),
            false => 0.0,
        };
        let (squelch, volume) = (db(p.squelch_db), db(p.volume_db));
        let (v0, v1) = (self.voice_gain, held as u8 as f32);
        let (a0, a1) = (self.air_gain, on_air as u8 as f32);
        let (m0, m1) = (self.mute_gain, !self.muted.load(Relaxed) as u8 as f32);
        for (i, s) in frame.iter_mut().enumerate() {
            let t = (i + 1) as f32 / FRAME as f32; // linear ramps across the frame avoid clicks
            let mut x = *s;
            if self.filter {
                x = self.voice[0].run(x);
                if k > 0.01 {
                    x = (k * x).tanh() / k.tanh();
                }
                x = self.voice[1].run(x);
                if self.sample.0 == 0 {
                    self.sample.1 = x;
                }
                self.sample.0 = (self.sample.0 + 1) % hold;
                x = self.sample.1;
            }
            x *= v0 + (v1 - v0) * t;
            if hiss > 0.0 {
                let n = self.noise();
                let n = self.hiss.iter_mut().fold(n, |n, b| b.run(n));
                x += n * hiss * (a0 + (a1 - a0) * t);
            }
            let (pos, end) = self.playing;
            if pos < end {
                let fade = if end == KEY_UP { 1.0 - pos as f32 / end as f32 } else { 1.0 };
                x += clip(pos) * squelch * fade;
                self.playing.0 += 1;
            }
            *s = (x * volume * (m0 + (m1 - m0) * t)).clamp(-1.0, 1.0);
        }
        (self.voice_gain, self.air_gain, self.mute_gain) = (v1, a1, m1);
    }

    fn noise(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        self.rng as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

/// 24 dB/oct high-pass + 24 dB/oct low-pass (two RBJ biquads each).
#[derive(Default)]
struct Band([Biquad; 4]);

impl Band {
    /// Keeps the filter state, so moving a slider doesn't click.
    fn tune(&mut self, low: f32, high: f32) {
        for (i, b) in self.0.iter_mut().enumerate() {
            b.design(i < 2, if i < 2 { low } else { high });
        }
    }

    fn run(&mut self, x: f32) -> f32 {
        self.0.iter_mut().fold(x, |x, b| b.run(x))
    }
}

#[derive(Default)]
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

impl Biquad {
    fn design(&mut self, highpass: bool, freq: f32) {
        let (sin, cos) = (std::f32::consts::TAU * freq / RATE as f32).sin_cos();
        let alpha = sin / std::f32::consts::SQRT_2; // Q = 1/sqrt(2)
        let a0 = 1.0 + alpha;
        let b = match highpass {
            true => [(1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0],
            false => [(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0],
        };
        self.b = b.map(|x| x / a0);
        self.a = [-2.0 * cos / a0, (1.0 - alpha) / a0];
    }

    /// Transposed direct form II.
    fn run(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        // In silence the state decays into denormals, which are ~10x slower to compute with.
        if self.z[0].abs() < 1e-20 && self.z[1].abs() < 1e-20 {
            self.z = [0.0; 2];
        }
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn radio(params: Params, ptt: bool) -> (Radio, Arc<AtomicBool>) {
        let held = Arc::new(AtomicBool::new(false));
        let mut r = Radio::new(held.clone(), Arc::default());
        r.params = params;
        r.ptt = ptt;
        (r, held)
    }

    fn run(r: &mut Radio, input: &[f32]) -> Vec<f32> {
        let mut out = Vec::new();
        for chunk in input.chunks_exact(FRAME) {
            let mut f: [f32; FRAME] = chunk.try_into().unwrap();
            r.process(&mut f);
            out.extend_from_slice(&f);
        }
        out
    }

    fn sine(freq: f32, secs: f32) -> Vec<f32> {
        (0..(secs * RATE as f32) as usize).map(|i| 0.1 * (i as f32 * freq / RATE as f32 * std::f32::consts::TAU).sin()).collect()
    }

    fn rms_db(x: &[f32]) -> f32 {
        10.0 * (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).log10()
    }

    fn clean() -> Params {
        Params { drive: 0.0, static_db: *STATIC.start(), ..Params::default() }
    }

    #[test]
    fn band_pass_keeps_voice_band() {
        let level = |f: f32| {
            let out = run(&mut radio(clean(), false).0, &sine(f, 0.5));
            rms_db(&out[RATE as usize / 4..])
        };
        let mid = level(1000.0);
        assert!(mid > -26.0, "1 kHz lost: {mid}");
        for f in [100.0, 8000.0] {
            assert!(level(f) < mid - 12.0, "{f} Hz only {} dB below 1 kHz", mid - level(f));
        }
    }

    #[test]
    fn silence_leaves_no_denormals_in_the_filters() {
        let (mut r, _) = radio(Params::default(), false);
        run(&mut r, &[sine(1000.0, 0.1), vec![0.0; RATE as usize]].concat());
        let state: Vec<f32> = r.voice.iter().flat_map(|band| &band.0).flat_map(|b| b.z).collect();
        assert!(state.iter().all(|z| !z.is_subnormal()), "slow to compute with: {state:?}");
    }

    #[test]
    fn push_to_talk_gates_and_plays_squelch() {
        let (mut r, held) = radio(Params::default(), true);
        let speech = sine(1000.0, 0.3);
        assert!(run(&mut r, &speech).iter().all(|&s| s == 0.0), "not held must be silent");

        held.store(true, Relaxed);
        let silence = vec![0.0; RATE as usize / 10];
        let key_up = run(&mut r, &silence);
        assert!(key_up.iter().any(|&s| s.abs() > 0.01), "no key-up squelch");

        held.store(false, Relaxed);
        let tail = run(&mut r, &speech);
        let after = (CLIP_LEN / FRAME + 2) * FRAME;
        assert!(tail[..after].iter().any(|&s| s.abs() > 0.01), "no release squelch");
        assert!(tail[after..].iter().all(|&s| s == 0.0), "voice or static leaked after the tail");
    }

    #[test]
    fn voice_activity_plays_squelch_without_ptt() {
        let quiet = |secs: f32| vec![0.0; (secs * RATE as f32) as usize];
        let input = [quiet(0.2), sine(1000.0, 0.3), quiet(1.0)].concat();
        let render = |vox| {
            let (mut r, _) = radio(clean(), false);
            r.vox_squelch = vox;
            run(&mut r, &input)
        };
        let (plain, vox) = (render(false), render(true));
        let ms = |t: usize| t * RATE as usize / 1000;
        assert!(vox[..ms(200)].iter().all(|&s| s == 0.0), "squelch before any voice");
        assert!((ms(200)..ms(250)).any(|i| (vox[i] - plain[i]).abs() > 0.01), "no key-up squelch");
        // The tail starts once the 300 ms hold after the voice runs out.
        let tail = ms(500 + 300 + 10)..ms(500 + 300 + 200);
        assert!(tail.clone().any(|i| vox[i].abs() > 0.01), "no release squelch");
        assert!(plain[tail].iter().all(|s| s.abs() < 1e-3), "open mic without vox should be quiet here");
    }

    #[test]
    fn talk_threshold_is_adjustable() {
        let input = [vec![0.0; RATE as usize / 5], sine(1000.0, 0.3), vec![0.0; RATE as usize]].concat();
        let render = |vox, talk_db| {
            let (mut r, _) = radio(clean(), false);
            (r.vox_squelch, r.talk_db) = (vox, talk_db);
            let out = run(&mut r, &input[..RATE as usize / 2]); // up to the end of the tone
            let level = r.level_db;
            (out.into_iter().chain(run(&mut r, &input[RATE as usize / 2..])).collect::<Vec<_>>(), level)
        };
        let (plain, level) = render(false, TALK_DB);
        assert!((level + 23.0).abs() < 1.0, "a 0.1 sine is -23 dBFS, meter says {level}");
        assert_ne!(render(true, -30.0).0, plain, "a -23 dBFS voice should trip a -30 dB threshold");
        assert_eq!(render(true, -20.0).0, plain, "a -23 dBFS voice shouldn't trip a -20 dB threshold");
    }

    #[test]
    fn mute_silences_squelch_and_static_too() {
        let (held, muted) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let mut r = Radio::new(held.clone(), muted.clone());
        r.ptt = true;
        muted.store(true, Relaxed);
        held.store(true, Relaxed); // key-up squelch + static would play now
        let out = run(&mut r, &sine(1000.0, 0.5));
        assert!(out[FRAME..].iter().all(|&s| s == 0.0)); // the first frame fades out
        muted.store(false, Relaxed);
        assert!(run(&mut r, &sine(1000.0, 0.1)).iter().any(|s| s.abs() > 0.01), "unmute didn't come back");
    }

    #[test]
    fn static_level_matches_slider() {
        let (mut r, held) = radio(Params { static_db: -20.0, ..Params::default() }, true);
        held.store(true, Relaxed);
        let out = run(&mut r, &vec![0.0; RATE as usize]);
        let level = rms_db(&out[RATE as usize / 2..]);
        assert!((level + 20.0).abs() < 3.0, "static at {level} dBFS, want -20");
    }

    #[test]
    fn filter_off_passes_voice_untouched() {
        let (mut r, _) = radio(Params::default(), false);
        (r.filter, r.vox_squelch) = (false, true); // squelch is a radio sound: none without the filter
        let input = [vec![0.0; 10 * FRAME], sine(300.0, 0.1), vec![0.0; RATE as usize / 2]].concat();
        assert_eq!(run(&mut r, &input)[FRAME..], input[FRAME..]); // first frame fades in
    }

    #[test]
    fn filter_off_push_to_talk_is_plain() {
        let (mut r, held) = radio(Params::default(), true); // squelch and static on
        r.filter = false;
        let speech = sine(300.0, 0.2);
        assert!(run(&mut r, &speech).iter().all(|&s| s == 0.0), "not held must be silent");

        held.store(true, Relaxed);
        assert!(run(&mut r, &vec![0.0; RATE as usize / 2]).iter().all(|&s| s == 0.0), "squelch or static");
        assert_eq!(run(&mut r, &speech), speech, "voice changed while held");

        held.store(false, Relaxed);
        assert!(run(&mut r, &speech)[FRAME..].iter().all(|&s| s == 0.0), "squelch tail or voice after release");
    }

    #[test]
    fn share_codes_round_trip_and_get_clamped() {
        for (_, p) in PRESETS {
            assert_eq!(Params::from_share_code(&p.share_code()), Ok(p));
        }
        let evil = Params::from_share_code("volume_db = 999.0\nlow_cut = nan\nsquelch_db = -inf").unwrap();
        assert_eq!((evil.volume_db, evil.low_cut, evil.squelch_db), (12.0, 100.0, -30.0));
        assert_eq!(evil.high_cut, Params::default().high_cut); // missing = default
        assert!(Params::from_share_code("volume_db = \"loud\"").is_err());
        for nothing in ["", " \n", "# radio-voice-changer share code", "name = \"Bravo\""] {
            assert!(Params::from_share_code(nothing).is_err(), "{nothing:?} would reset the sound to the default");
        }
    }
}

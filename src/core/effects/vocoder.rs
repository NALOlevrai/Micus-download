//! Channel vocoder (talk-box voice): the voice's spectral envelope shapes a bright stack of saws that sings the notes given.
//! `BANDS` band-passes cut the voice, an envelope follower on each gives that band's level, and the same band-passes cut the
//! carrier, which is then scaled band by band. The carrier follows the pitch it is given (the tuned voice, see `voice`); where
//! the voice has no pitch (s, t, breath) it is filtered noise, so words stay understandable. The saws are slightly detuned
//! from each other (a supersaw: richer, it chorus-beats). Offline only (a block effect's render).

use super::psola::Pitch;
use crate::core::{decode, sys, task::TaskCtl, Error, Result};
use std::f32::consts::TAU;

pub(super) const BANDS: usize = 16;
const LOW_HZ: f32 = 120.0;
const HIGH_HZ: f32 = 7500.0;
/// Selectivity of each of the two band-pass stages of a band: neighbouring bands (0.375 octave apart) cross about -4 dB, and the
/// skirts fall 12 dB per octave, so a strong band does not fill the weak ones around it.
const Q: f32 = 2.8;
/// Envelope follower time (s). One smooth pole both ways: a faster attack lets the rectifier's ripple (twice the band's
/// frequency) modulate the carrier and spill a strong band into the ones above it.
const ENV: f32 = 0.010;
/// How fast the carrier fades between pitched and noise (s).
const FADE: f32 = 0.006;
/// Noise carrier level where the voice has no pitch, and the part of it that stays under a pitched voice (breath).
const NOISE: f32 = 0.35;
const NOISE_UNDER: f32 = 0.1;
/// Peaks above KNEE bend towards CEIL (-0.18 dBFS), which nothing passes.
const KNEE: f32 = 0.7;
const CEIL: f32 = 0.98;
/// Added to the carrier band's level before dividing by it: a band with no carrier in it is not boosted into noise.
const FLOOR: f32 = 0.004;
/// The room's noise is not vocoded: the output closes below the first of these (against the take's loud parts) and is open at the second.
pub(super) const GATE_SHUT: f32 = 0.01;
pub(super) const GATE_OPEN: f32 = 0.03;
/// How much of the carrier's own band levels is evened out (1 = all: the saws sound the same whatever they are; less = the track's
/// instrument keeps its colour, a dark one stays dark).
pub(super) const EQ_SAWS: f32 = 1.0;
pub(super) const EQ_AUDIO: f32 = 0.55;
/// Bands run on this many threads at most: each one holds a full-length buffer.
const THREADS: usize = 4;
/// Spacing of the stacked saws (cents): 7 of them span +-27 cents.
const DETUNE_CENTS: f32 = 9.0;

/// The centre of band `b`: `BANDS` of them from `LOW_HZ` up to `high` (Hz), evenly spread in octaves.
pub(super) fn band_hz(b: usize, high: f32) -> f32 {
    LOW_HZ * (high / LOW_HZ).powf(1.0 / (BANDS - 1) as f32).powi(b as i32)
}

/// The top band of a vocoder at `rate`; `None` when the rate is too low for one.
pub(super) fn high_hz(rate: u32) -> Option<f32> {
    Some(HIGH_HZ.min(0.45 * rate as f32)).filter(|h| *h >= 4.0 * LOW_HZ)
}

/// A vocoder's peaks are high: bend what passes KNEE instead of turning the whole take down.
pub fn soft_limit(x: f32) -> f32 {
    let a = x.abs();
    if a <= KNEE { x } else { x.signum() * (KNEE + (CEIL - KNEE) * ((a - KNEE) / (CEIL - KNEE)).tanh()) }
}

/// One band: two biquad band-passes in a row.
#[derive(Clone, Copy)]
struct Bp(Biquad, Biquad);

impl Bp {
    fn new(hz: f32, rate: f32) -> Bp {
        Bp(Biquad::new(hz, rate), Biquad::new(hz, rate))
    }

    fn tick(&mut self, x: f32) -> f32 {
        let y = self.0.tick(x);
        self.1.tick(y)
    }
}

/// One band of the vocoder: the voice's band and the carrier's, each with its envelope follower.
pub(super) struct Band {
    m: Bp,
    c: Bp,
    env: f32,
    ec: f32,
}

impl Band {
    pub(super) fn new(hz: f32, fs: f32) -> Band {
        Band { m: Bp::new(hz, fs), c: Bp::new(hz, fs), env: 0.0, ec: 0.0 }
    }

    /// The carrier's band sits at `hz` from now on: another place than the voice's moves the formants.
    pub(super) fn carrier_at(&mut self, hz: f32, fs: f32) {
        for f in [&mut self.c.0, &mut self.c.1] {
            (f.b0, f.a1, f.a2) = Biquad::coefficients(hz, fs);
        }
    }

    /// The followers' smoothing for `ENV` at `fs`.
    pub(super) fn smooth(fs: f32) -> f32 {
        1.0 - (-1.0 / (ENV * fs)).exp()
    }

    /// One sample of the voice `v` and of the carrier `k`: the carrier's band at the voice's level (`eq`: see `EQ_SAWS`).
    pub(super) fn tick(&mut self, v: f32, k: f32, smooth: f32, eq: f32) -> f32 {
        let r = self.m.tick(v).abs();
        self.env += (r - self.env) * smooth;
        let x = self.c.tick(k);
        let r = x.abs();
        self.ec += (r - self.ec) * smooth;
        // Silence must not leave the followers decaying through denormals.
        if self.env < 1e-12 {
            self.env = 0.0;
        }
        if self.ec < 1e-12 {
            self.ec = 0.0;
        }
        // The band of the carrier takes the voice's level, whatever the carrier's own spectrum (an equalised vocoder).
        if eq == 1.0 { x * self.env / (self.ec + FLOOR) } else { x * self.env * (self.ec + FLOOR).powf(-eq) }
    }
}

/// One biquad band-pass (constant 0 dB peak), transposed direct form II.
#[derive(Clone, Copy)]
struct Biquad {
    b0: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn new(hz: f32, rate: f32) -> Biquad {
        let (b0, a1, a2) = Biquad::coefficients(hz, rate);
        Biquad { b0, a1, a2, z1: 0.0, z2: 0.0 }
    }

    fn coefficients(hz: f32, rate: f32) -> (f32, f32, f32) {
        let w = TAU * hz / rate;
        let alpha = w.sin() / (2.0 * Q);
        let a0 = 1.0 + alpha;
        (alpha / a0, -2.0 * w.cos() / a0, (1.0 - alpha) / a0)
    }

    fn tick(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = -self.a1 * y + self.z2;
        self.z2 = -self.b0 * x - self.a2 * y;
        y
    }
}

/// The voice cut into bands, each band's level imposed on the same band of the carrier, summed. Bands run on several threads.
fn bands(voice: &[f32], carrier: &[f32], rate: u32, high: f32, eq: f32, ctl: &TaskCtl) -> Result<Vec<f32>> {
    let fs = rate as f32;
    let smooth = Band::smooth(fs);
    let threads = std::thread::available_parallelism().map_or(4, usize::from).min(THREADS);
    let done = std::sync::atomic::AtomicUsize::new(0);
    let parts: Vec<Result<Vec<f32>>> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..threads)
            .map(|t| {
                let done = &done;
                s.spawn(move || {
                    let mut sum = vec![0.0f32; voice.len()];
                    for b in (t..BANDS).step_by(threads) {
                        ctl.check()?;
                        let mut band = Band::new(band_hz(b, high), fs);
                        for ((o, &v), &k) in sum.iter_mut().zip(voice).zip(carrier) {
                            *o += band.tick(v, k, smooth, eq);
                        }
                        ctl.set_progress((done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1) as f32 / BANDS as f32);
                    }
                    Ok(sum)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap_or_else(|_| crate::core::err("Vocoder stopped (internal error)."))).collect()
    });
    let mut out = vec![0.0f32; voice.len()];
    for p in parts {
        out.iter_mut().zip(p?).for_each(|(o, v)| *o += v);
    }
    Ok(out)
}

/// A bright saw (PolyBLEP, so no aliasing) at a changing frequency.
struct Saw {
    ph: f32,
}

impl Saw {
    fn next(&mut self, hz: f32, rate: f32) -> f32 {
        let dt = (hz / rate).clamp(0.0, 0.45);
        let t = self.ph;
        let mut y = 2.0 * t - 1.0;
        if t < dt {
            let x = t / dt;
            y -= 2.0 * x - x * x - 1.0;
        } else if t > 1.0 - dt {
            let x = (t - 1.0) / dt;
            y -= x * x + 2.0 * x + 1.0;
        }
        self.ph = (t + dt).fract();
        y
    }
}

/// What the vocoder's carrier is made of.
#[derive(Clone, Copy)]
pub enum Osc<'a> {
    /// `n` detuned saws on each of the pitches given.
    Saws(usize),
    /// Audio already made (the track's instrument playing the pitches): used as it is, only faded in and out with the voiced parts.
    Audio(&'a [f32]),
}

/// The voice through a vocoder whose carrier sings `voices` (each a MIDI pitch per frame of `p`, `None` = no pitch; the first one
/// says where the voice is pitched) on `osc`. As loud as `voice`, the room's noise gated out; not limited (see `soft_limit`).
pub fn vocode(voice: &[f32], p: &Pitch, voices: &[&[Option<f32>]], osc: Osc, ctl: &TaskCtl) -> Result<Vec<f32>> {
    let n = voice.len();
    let high = HIGH_HZ.min(0.45 * p.rate as f32);
    if n == 0 || high < 4.0 * LOW_HZ {
        return Ok(voice.to_vec());
    }
    // The carrier, gate and result, and one sum per thread, all full length.
    decode::check_fits(decode::estimate_bytes(n as u64 * (THREADS as u64 + 3), 1), sys::free_ram()).map_err(|_| Error::Msg("Too long for the vocoder.".into()))?;
    let (carrier, gate) = carrier(n, p, voices, osc, ctl)?;
    let mut wet = bands(voice, &carrier, p.rate, high, if matches!(osc, Osc::Audio(_)) { EQ_AUDIO } else { EQ_SAWS }, ctl)?;
    drop(carrier);
    wet.iter_mut().zip(&gate).for_each(|(w, g)| *w *= g);
    let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
    let (r_in, r_wet) = (rms(voice), rms(&wet));
    // Same loudness as the voice; a silent voice stays silent.
    let g = if r_wet > 1e-9 { r_in / r_wet } else { 0.0 };
    wet.iter_mut().for_each(|v| *v *= g);
    Ok(wet)
}

/// Most saws a carrier stacks (the Talk box has 7).
pub(super) const MAX_SAWS: usize = 7;

/// The carrier's state, one sample at a time: the saws on the pitches given (or the audio given), noise where the voice has no pitch.
pub(super) struct CarrierGen {
    oscs: Vec<Vec<Saw>>,
    spread: Vec<f32>,
    amp: f32,
    fade: f32,
    fs: f32,
    voiced: f32,
    rng: u32,
    prev: f32,
}

impl CarrierGen {
    /// `voices` pitches, each `saws` detuned saws (up to `MAX_SAWS`).
    pub(super) fn new(voices: usize, saws: usize, fs: f32) -> CarrierGen {
        let mut c = CarrierGen { oscs: (0..voices).map(|_| Vec::with_capacity(MAX_SAWS)).collect(), spread: Vec::with_capacity(MAX_SAWS), amp: 1.0, fade: 1.0 - (-1.0 / (FADE * fs)).exp(), fs, voiced: 0.0, rng: 0x1234_5678, prev: 0.0 };
        c.set_saws(saws);
        c
    }

    /// Another number of saws, with no allocation (they start again from their first phases).
    pub(super) fn set_saws(&mut self, saws: usize) {
        let saws = saws.clamp(1, MAX_SAWS);
        self.spread.clear();
        self.spread.extend((0..saws).map(|i| ((i as f32 - (saws - 1) as f32 / 2.0) * DETUNE_CENTS / 12.0 / 100.0).exp2()));
        for o in &mut self.oscs {
            o.clear();
            o.extend((0..saws).map(|i| Saw { ph: (i as f32 * 0.37).fract() }));
        }
        self.amp = 1.0 / (saws as f32).sqrt();
    }

    /// The next sample. `target`: 1 where the voice has a pitch, 0 where not. `hz`: the frequency of each voice; `audio`: the next sample
    /// of a carrier already made, used instead of the saws.
    pub(super) fn next(&mut self, target: f32, hz: &[f32], audio: Option<f32>) -> f32 {
        self.voiced += (target - self.voiced) * self.fade;
        let s = match audio {
            Some(a) => a * self.voiced,
            None => {
                let mut s = 0.0;
                for (h, o) in hz.iter().zip(&mut self.oscs) {
                    s += o.iter_mut().zip(&self.spread).map(|(o, d)| o.next(h * d, self.fs)).sum::<f32>();
                }
                s * self.amp * self.voiced
            }
        };
        // Pre-emphasis: a saw falls 6 dB per octave, the bands should start level.
        let emph = s - 0.95 * self.prev;
        self.prev = s;
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        let white = self.rng as f32 / u32::MAX as f32 * 2.0 - 1.0;
        emph + white * NOISE * (NOISE_UNDER + (1.0 - NOISE_UNDER) * (1.0 - self.voiced))
    }
}

/// The carrier: the oscillators on the pitches given, noise where there is none; and the gain that closes the output where the voice
/// is only the room (per sample).
fn carrier(n: usize, p: &Pitch, voices: &[&[Option<f32>]], osc: Osc, ctl: &TaskCtl) -> Result<(Vec<f32>, Vec<f32>)> {
    let out_midi = voices.first().copied().unwrap_or(&[]);
    let fs = p.rate as f32;
    let mut levels: Vec<f32> = p.frames.iter().map(|f| f.level()).collect();
    levels.sort_by(f32::total_cmp);
    let loud = levels.get(levels.len() * 95 / 100).copied().unwrap_or(0.0);
    let open: Vec<f32> = p.frames.iter().map(|f| if loud > 0.0 { ((f.level() / loud - GATE_SHUT) / (GATE_OPEN - GATE_SHUT)).clamp(0.0, 1.0) } else { 1.0 }).collect();
    // The last pitch held through the frames without one.
    let held: Vec<Vec<f32>> = voices.iter().map(|v| { let mut last = 60.0; v.iter().map(|m| { last = m.unwrap_or(last); last }).collect() }).collect();
    let saws = if let Osc::Saws(s) = osc { s.max(1) } else { 1 };
    let mut car = CarrierGen::new(voices.len(), saws, fs);
    let (mut out, mut gate) = (Vec::with_capacity(n), Vec::with_capacity(n));
    let mut hz = [0.0f32; 2];
    for i in 0..n {
        if i % (1 << 16) == 0 {
            ctl.check()?;
        }
        let q = p.pos(i as f32);
        let near = q.round() as usize;
        let target = if out_midi.get(near).is_some_and(Option::is_some) { 1.0 } else { 0.0 };
        gate.push(if open.is_empty() { 1.0 } else { p.lerp(&open, i as f32) });
        let audio = match osc {
            Osc::Audio(a) => Some(a.get(i).copied().unwrap_or(0.0)),
            Osc::Saws(_) => {
                for (h, v) in hz.iter_mut().zip(&held) {
                    *h = 440.0 * ((p.lerp(v, i as f32) - 69.0) / 12.0).exp2();
                }
                None
            }
        };
        out.push(car.next(target, &hz[..voices.len().min(2)], audio));
    }
    Ok((out, gate))
}

#[cfg(test)]
#[path = "vocoder_tests.rs"]
pub(crate) mod tests;

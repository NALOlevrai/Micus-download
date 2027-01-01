//! Voice style live: the same styles as `voice` (autotune, copies, vocoder, compression, drive, air, echo, reverb), made one sample at a time so
//! the ear hears them while singing. The offline render looks at the whole take (its key, its loud parts); here everything is
//! learnt as it goes, and nothing waits for the future:
//! - the pitch comes from a short YIN on the voice decimated to ~16 kHz, a reading every 2.5 ms;
//! - the autotune is TD-PSOLA. Natural's (and Normal's) analysis marks are a grid one period apart (extrapolated, so no mark is waited for): the added
//!   delay is about half a period plus 1 ms. The other styles snap their marks to the waveform, as offline: truer, about 2 periods late;
//! - the vocoder, compressor, air, reverb and loudness are the same pieces as the offline ones (`vocoder::Band`, `CarrierGen`,
//!   `voice::Compressor`, `psola::Notes`, `psola::Retune`, `instrument::Fx`), run per sample; the key is guessed from the
//!   pitches heard so far (every semitone counts until a second of voice has been heard).
//!
//! Everything is allocated in `new`: `configure` and `process` take no lock and allocate nothing (they run in the output callback).
//! Taking longer than the audio it makes sends the ear back to the raw voice for a while (`process`).

use super::{
    psola::{harmony_offsets, tonic_of, Notes, Retune, FLOOR, MARK_SCORE},
    vocoder::{band_hz, high_hz, soft_limit, Band, CarrierGen, BANDS, EQ_AUDIO, EQ_SAWS, GATE_OPEN, GATE_SHUT},
    voice::{lowpass_k, moved_key, tau_ms, Compressor, Drive, VoiceSet, AIR_HZ, COPY_HZ, HARMONY_CARRIER, LAYERS, NORMAL, STYLES},
};
use crate::core::instrument::{fx::Fx, NoteEvent, Sound, Synth, BEND_RANGE};
use std::{
    f32::consts::{FRAC_PI_4, PI, SQRT_2},
    time::Instant,
};

/// Time between two pitch readings (ms).
const HOP_MS: f32 = 2.5;
/// The pitch is read on the voice at about this rate (Hz), and between these pitches (Hz).
const DEC_HZ: u32 = 16_000;
const VOICE_LOW_HZ: f32 = 70.0;
const VOICE_HIGH_HZ: f32 = 1800.0;
/// A YIN dip under this is a pitch.
const YIN: f32 = 0.15;
/// The level (rms) a sound must pass to be looked at, and the level under which it has stopped (as the Notes detector's).
const GATE_ON: f32 = 0.006;
const GATE_OFF: f32 = 0.003;
/// Readings without a pitch bridged inside a voiced run; readings in a row that confirm a new pitch (a leap of more than `LEAP_ST` semitones needs `CONFIRM` of them too).
const BRIDGE: u8 = 6;
const CONFIRM: u8 = 3;
const LEAP_ST: f32 = 7.0;
/// The retune looks this many readings ahead along the pitch's slope (a reading is about 10 ms old), by at most `MAX_AHEAD` semitones.
const AHEAD_HOPS: f32 = 3.5;
const MAX_AHEAD: f32 = 0.4;
/// The dry voice is this late (ms), so that it lines up with the autotuned one (about half a period plus the next constant).
const DRY_MS: f32 = 3.5;
/// A grain may be read this far ahead of its place in the output (ms): the smaller, the less the sound is delayed, the nearer the grain's centre may fall behind.
const AHEAD_MS: f32 = 1.0;
const HIST: usize = 8192;
/// Voiced readings heard before the key counts in the choice of notes, and how often it is guessed again (readings).
const KEY_READINGS: u32 = 400;
const KEY_EVERY: u32 = 40;
/// What a turned knob changes, each reaching its new value in `GLIDE_MS` (no click): the levels below, then one per `LAYERS`.
const VOICE: usize = 0;
const ROBOT: usize = 1;
const CARRIER: usize = 2;
const PUNCH: usize = 3;
const DRIVE: usize = 4;
const AIR: usize = 5;
const ECHO: usize = 6;
const REVERB: usize = 7;
const AMOUNT: usize = 8;
const COPIES: usize = 9;
const GLIDES: usize = COPIES + LAYERS.len();
const GLIDE_MS: f32 = 8.0;
/// Where the voice moved down has holes between its grains, the real voice comes back over this long after the last one (ms).
const HOLE_MS: f32 = 5.0;
/// The downward expander before the compressor: under this level (rms; the tracker hears no voice there) the wet voice is turned down
/// as much as it is under it, 12 dB at most, so the compressor and the air do not lift the room. Opens in 1 ms, closes in 60 ms.
const EXPAND_UNDER: f32 = GATE_ON;
const EXPAND_MIN: f32 = 0.25;
const EXPAND_MS: (f32, f32) = (1.0, 60.0);
/// Two octaves up (High, with Pitch at its top) lays a grain every quarter of a period.
const GRAINS: usize = 12;
const DELAY: usize = 2048;
/// Where the vocoder's followers and loudness matching average over (s).
const MATCH_S: f32 = 1.0;
/// The loudest the voice is taken to be at least (rms): a room's noise next to it stays closed.
const LOUD_FLOOR: f32 = 0.05;
/// How the loudest level forgets, per hop: half in about 8 s.
const LOUD_DECAY: f32 = 0.999_13;
/// A block that takes more than this share of its own time sends the ear back to the raw voice, for `BYPASS_S` seconds.
const BUDGET: f32 = 0.8;
const BYPASS_S: f32 = 1.0;
/// Late blocks in a row before the ear leaves the style: one hiccup of the PC is not a slow PC.
const LATE_BLOCKS: u8 = 3;

/// The voice so far (mono, at the output rate).
struct Hist {
    buf: Box<[f32]>,
    /// Samples ever pushed.
    n: i64,
}

impl Hist {
    fn push(&mut self, x: f32) {
        self.buf[self.n as usize & (HIST - 1)] = x;
        self.n += 1;
    }

    fn at(&self, i: i64) -> f32 {
        if i < 0 || i >= self.n || self.n - i > HIST as i64 { 0.0 } else { self.buf[i as usize & (HIST - 1)] }
    }
}

/// Reads the pitch of the voice: YIN on a short window of the decimated voice, every hop.
struct Tracker {
    d: usize,
    acc: f32,
    acc_n: usize,
    dec: Box<[f32]>,
    dn: usize,
    lin: Box<[f32]>,
    cmnd: Box<[f32]>,
    tau_min: usize,
    tau_max: usize,
    energy: [f32; 4],
    ei: usize,
    gate: bool,
    off: u8,
    /// The pitch the voice holds (MIDI), `None` while it has none; the period at that pitch (samples, output rate).
    midi: Option<f32>,
    /// How fast it moves (semitones per hop, smoothed): the reading is a few ms old, so the retune looks that far ahead.
    slope: f32,
    period: f32,
    waiting: Option<(f32, u8)>,
    gap: u8,
    level: f32,
    rate: f32,
}

impl Tracker {
    fn new(rate: u32) -> Tracker {
        let d = ((rate + DEC_HZ / 2) / DEC_HZ).max(1) as usize;
        let dec_rate = rate as f32 / d as f32;
        let (tau_min, tau_max) = ((dec_rate / VOICE_HIGH_HZ).ceil() as usize, (dec_rate / VOICE_LOW_HZ) as usize);
        Tracker {
            d,
            acc: 0.0,
            acc_n: 0,
            dec: vec![0.0; 1024].into(),
            dn: 0,
            lin: vec![0.0; 2 * tau_max].into(),
            cmnd: vec![0.0; tau_max + 2].into(),
            tau_min,
            tau_max,
            energy: [0.0; 4],
            ei: 0,
            gate: false,
            off: 0,
            midi: None,
            slope: 0.0,
            period: rate as f32 / 200.0,
            waiting: None,
            gap: 0,
            level: 0.0,
            rate: rate as f32,
        }
    }

    fn reset(&mut self) {
        (self.acc, self.acc_n, self.dn, self.ei, self.off, self.gap) = (0.0, 0, 0, 0, 0, 0);
        (self.energy, self.gate, self.midi, self.slope, self.waiting, self.level) = ([0.0; 4], false, None, 0.0, None, 0.0);
        self.dec.fill(0.0);
    }

    /// The pitch the voice has now: the reading and where it is heading in `AHEAD_HOPS`.
    fn now(&self) -> Option<f32> {
        self.midi.map(|m| m + (self.slope * AHEAD_HOPS).clamp(-MAX_AHEAD, MAX_AHEAD))
    }

    fn push(&mut self, x: f32) {
        self.acc += x;
        self.acc_n += 1;
        if self.acc_n == self.d {
            let mask = self.dec.len() - 1;
            self.dec[self.dn & mask] = self.acc / self.d as f32;
            self.dn += 1;
            (self.acc, self.acc_n) = (0.0, 0);
        }
    }

    /// The period (samples at the output rate) of the voice in the last ~28 ms, `None` where nothing is periodic enough.
    fn yin(&mut self) -> Option<f32> {
        let (tmax, win) = (self.tau_max, self.tau_max);
        if self.dn < tmax + win {
            return None;
        }
        let mask = self.dec.len() - 1;
        for i in 0..tmax + win {
            self.lin[i] = self.dec[(self.dn - tmax - win + i) & mask];
        }
        let cur = &self.lin[tmax..tmax + win];
        let (mut sum, mut best) = (0.0f32, None);
        for t in 1..=tmax {
            let lag = &self.lin[tmax - t..tmax - t + win];
            let d: f32 = cur.iter().zip(lag).map(|(a, b)| (a - b) * (a - b)).sum();
            sum += d;
            self.cmnd[t] = if sum > 1e-12 { d * t as f32 / sum } else { 1.0 };
            match best {
                None if t >= self.tau_min && self.cmnd[t] < YIN => best = Some(t),
                // The dip is over when the curve rises again: the lowest point was one before.
                Some(b) if t > b && self.cmnd[t] > self.cmnd[t - 1] => {
                    let m = t - 1;
                    let (a, c) = (self.cmnd[m - 1], self.cmnd[t]);
                    let denom = a - 2.0 * self.cmnd[m] + c;
                    let delta = if denom.abs() > 1e-9 { (0.5 * (a - c) / denom).clamp(-1.0, 1.0) } else { 0.0 };
                    return Some((m as f32 + delta) * self.d as f32);
                }
                _ => {}
            }
        }
        None
    }

    /// One hop is over: `ms` is the mean square of its samples.
    fn hop(&mut self, ms: f32) {
        self.energy[self.ei] = ms;
        self.ei = (self.ei + 1) & 3;
        self.level = (self.energy.iter().sum::<f32>() / 4.0).sqrt();
        if !self.gate {
            if self.level > GATE_ON {
                (self.gate, self.off) = (true, 0);
            }
        } else if self.level < GATE_OFF {
            self.off += 1;
            self.gate = self.off < 4;
        } else {
            self.off = 0;
        }
        let raw = if self.gate { self.yin() } else { None };
        let Some(period) = raw else {
            self.gap = self.gap.saturating_add(1);
            if self.gap >= BRIDGE {
                (self.midi, self.waiting, self.slope) = (None, None, 0.0);
            }
            return;
        };
        self.gap = 0;
        let m = 69.0 + 12.0 * (self.rate / period / 440.0).log2();
        let accept = match (self.midi, self.waiting) {
            (Some(h), _) if (m - h).abs() <= LEAP_ST => true,
            (Some(_), Some((w, n))) if (m - w).abs() <= 2.0 && n + 1 >= CONFIRM => true,
            (None, Some((w, n))) if (m - w).abs() <= 1.5 && n + 1 >= CONFIRM => true,
            (_, Some((w, n))) if (m - w).abs() <= 2.0 => {
                self.waiting = Some((m, n + 1));
                false
            }
            _ => {
                self.waiting = Some((m, 1));
                false
            }
        };
        if accept {
            let slope = self.midi.map_or(0.0, |p| m - p);
            self.slope += (slope - self.slope) * 0.5;
            (self.midi, self.waiting, self.period) = (Some(m), None, period);
        }
    }
}

/// Analysis marks one period apart, the latest ones: a grid that goes on into the future (nothing is waited for, but the error of the
/// pitch reading is heard), or with `snap` marks that sit on the voice's own periods.
struct Marks {
    snap: bool,
    at: [(f64, f32); 16],
    len: usize,
}

impl Marks {
    fn reset(&mut self) {
        self.len = 0;
    }

    /// The grid up to `limit` (a sample count), a period of `t` samples apart; a first mark one period before `now` when there is none.
    fn extend(&mut self, limit: f64, t: f64, now: f64) {
        if self.len == 0 || limit - self.at[(self.len - 1) % 16].0 > 12.0 * t {
            self.len = 0;
            self.at[0] = (now - t, t as f32);
            self.len = 1;
        }
        loop {
            let last = self.at[(self.len - 1) % 16].0;
            if last + t > limit {
                break;
            }
            self.at[self.len % 16] = (last + t, t as f32);
            self.len += 1;
        }
    }

    /// The marks up to now, each one where the waveform before it looks most like the waveform before the last one, within 15 % of a
    /// period of `t` samples (offline: `psola::marks`). It only looks back, so a mark is known as soon as its search range is over.
    fn follow(&mut self, hist: &Hist, t: f32) {
        let (now, span) = (hist.n - 1, t as i64);
        if self.len == 0 || now as f64 - self.at[(self.len - 1) % 16].0 > 12.0 * t as f64 {
            let peak = (now - span..=now).max_by(|a, b| hist.at(*a).total_cmp(&hist.at(*b))).unwrap_or(now);
            (self.at[0], self.len) = ((peak as f64, t), 1);
        }
        loop {
            let p = self.at[(self.len - 1) % 16].0 as i64;
            let (lo, hi) = (p + (0.85 * t) as i64, p + (1.15 * t).ceil() as i64);
            if hi > now {
                break;
            }
            let step = (span / 48).max(1) as usize;
            let mut best = (MARK_SCORE, p + t.round() as i64);
            let energy: f32 = (0..span).step_by(step).map(|i| hist.at(p - i).powi(2)).sum();
            for c in lo..=hi {
                let (mut ab, mut bb) = (0.0f32, 0.0f32);
                for i in (0..span).step_by(step) {
                    let (u, v) = (hist.at(p - i), hist.at(c - i));
                    ab += u * v;
                    bb += v * v;
                }
                let score = ab / (energy * bb + 1e-12).sqrt();
                if score > best.0 {
                    best = (score, c);
                }
            }
            self.at[self.len % 16] = (best.1 as f64, (best.1 - p) as f32);
            self.len += 1;
        }
    }

    /// The latest mark at or before `limit`, with the spacing it was made with.
    fn last_leq(&self, limit: f64) -> Option<(f64, f32)> {
        (self.len.saturating_sub(16)..self.len).rev().map(|i| self.at[i % 16]).find(|m| m.0 <= limit)
    }
}

#[derive(Clone, Copy, Default)]
struct Grain {
    /// Where its centre is read (a sample count), where it is laid down (aligned output count), its half-width.
    src: i64,
    dst: i64,
    l: i32,
    /// How fast it is read (`VoiceSet::formant`).
    formant: f32,
}

/// One re-pitched copy of the voice: grains laid one after the other at the new period.
struct Engine {
    grains: [Grain; GRAINS],
    n: usize,
    /// Where the next grain's centre goes.
    next: f64,
    on: bool,
    retune: Retune,
    /// Semitones the voice is moved now.
    shift: f32,
    /// How late the grains are heard, for the tests: (samples, grains).
    #[cfg(test)]
    late: (f64, u32),
}

impl Engine {
    fn new() -> Engine {
        Engine { grains: [Grain::default(); GRAINS], n: 0, next: 0.0, on: false, retune: Retune::new(0.0, 1.0, HOP_MS), shift: 0.0, #[cfg(test)] late: (0.0, 0) }
    }

    /// The new sound at the output place `tau` and how much grain covers it. `ahead`: samples a grain may be read ahead of its place.
    fn step(&mut self, tau: i64, hist: &Hist, marks: &mut Marks, period: f32, ahead: i64, formant: f32) -> (f32, f32) {
        if self.on {
            // A snapped mark is searched as late as the grain allows: the later, the newer the mark. A grain read slowly is longer.
            let lead = if marks.snap { 1.1 } else { 1.3 } / formant.min(1.0);
            // One read fast reaches its end sooner: it is taken a little earlier, or it would read what is not sung yet.
            let early = period * (1.0 - 1.0 / formant.max(1.0));
            for _ in 0..4 {
                if self.next - (lead * period) as f64 > tau as f64 || self.n == GRAINS {
                    break;
                }
                let limit = self.next + ahead as f64 - early as f64;
                if marks.snap {
                    marks.follow(hist, period);
                } else {
                    marks.extend(limit, period as f64, hist.n as f64 - 1.0);
                }
                let Some((a, per)) = marks.last_leq(limit) else { break };
                let per = per.max(8.0);
                self.grains[self.n] = Grain { src: a.floor() as i64, dst: self.next.round() as i64, l: (per / formant).round() as i32, formant };
                self.n += 1;
                #[cfg(test)]
                {
                    self.late = (self.late.0 + limit - a, self.late.1 + 1);
                }
                // The spacing comes from the period read now, like the shift: the voice's jitter between the mark's making and now cancels,
                // and the new period is the note's, whatever the voice does.
                self.next += (period / (self.shift.clamp(-26.0, 26.0) / 12.0).exp2()) as f64;
            }
        }
        let (mut wet, mut weight) = (0.0f32, 0.0f32);
        let mut i = 0;
        while i < self.n {
            let g = self.grains[i];
            let x = (tau - g.dst) as i32;
            if x > g.l {
                self.n -= 1;
                self.grains[i] = self.grains[self.n];
                continue;
            }
            if x >= -g.l {
                let w = 0.5 + 0.5 * (PI * x as f32 / g.l as f32).cos();
                wet += w * if g.formant == 1.0 {
                    hist.at(g.src + x as i64)
                } else {
                    let at = x as f32 * g.formant;
                    let (from, part) = (g.src + at.floor() as i64, at - at.floor());
                    hist.at(from) * (1.0 - part) + hist.at(from + 1) * part
                };
                weight += w;
            }
            i += 1;
        }
        (wet, weight)
    }

    fn start(&mut self, tau: i64, period: f32) {
        (self.on, self.next) = (true, tau as f64 + period as f64);
    }
}

/// One copy of the voice beside the main one: what it sings, how loud, how it is brought to the voice's level and dulled and delayed.
struct CopyLayer {
    engine: Engine,
    dly: Box<[f32]>,
    di: usize,
    lp: f32,
    /// Averages of the voice and of the copy where the copy sounds, and the gain that brings the copy to the voice's level.
    sq_voice: f32,
    sq_copy: f32,
    g: f32,
}

impl CopyLayer {
    /// Turned off: what it held is forgotten, or turned up again it would play it.
    fn clear(&mut self) {
        (self.engine.on, self.engine.n, self.engine.shift) = (false, 0, 0.0);
        self.dly.fill(0.0);
        (self.lp, self.sq_voice, self.sq_copy, self.g) = (0.0, 0.0, 0.0, 1.0);
    }
}

/// The levels the knobs ask for (see `GLIDES`), on their way.
struct Glide {
    now: [f32; GLIDES],
    to: [f32; GLIDES],
    moving: bool,
    k: f32,
}

impl Glide {
    fn step(&mut self) {
        self.moving = false;
        for (v, to) in self.now.iter_mut().zip(&self.to) {
            *v += (to - *v) * self.k;
            if (to - *v).abs() < 1e-4 { *v = *to } else { self.moving = true }
        }
    }

    fn jump(&mut self) {
        (self.now, self.moving) = (self.to, false);
    }

    /// Level `i` is heard, or about to be.
    fn on(&self, i: usize) -> bool {
        self.now[i] > 0.0 || self.to[i] > 0.0
    }
}

/// The vocoder's live parts: bands, carrier, and what keeps it as loud as the voice.
struct Voc {
    bands: Vec<Band>,
    car: CarrierGen,
    /// The carrier's pitch, held through the readings without one (Hz), per voice.
    hz: [f32; 2],
    /// Averages of the modulator and the vocoder output, and the gain between.
    sq_in: f32,
    sq_out: f32,
    g: f32,
}

impl Voc {
    fn new(voices: usize, fs: f32, high: f32) -> Voc {
        Voc { bands: (0..BANDS).map(|b| Band::new(band_hz(b, high), fs)).collect(), car: CarrierGen::new(voices, 1, fs), hz: [261.6; 2], sq_in: 0.0, sq_out: 0.0, g: 1.0 }
    }

    fn reset(&mut self, fs: f32, high: f32) {
        for (b, band) in self.bands.iter_mut().enumerate() {
            *band = Band::new(band_hz(b, high), fs);
        }
        (self.sq_in, self.sq_out, self.g) = (0.0, 0.0, 1.0);
    }

    /// The formants move by `formant`: each band of the voice is heard in a carrier's band that far away.
    fn size(&mut self, fs: f32, high: f32, formant: f32) {
        for (b, band) in self.bands.iter_mut().enumerate() {
            band.carrier_at((band_hz(b, high) * formant).min(0.45 * fs), fs);
        }
    }

    /// One sample of the modulator `v` through the bands, the carrier sung at `target` on `audio` or its saws; `eq`: `EQ_SAWS`/`EQ_AUDIO`.
    fn tick(&mut self, v: f32, target: f32, audio: Option<f32>, smooth: f32, eq: f32, avg: f32) -> f32 {
        let k = self.car.next(target, &self.hz, audio);
        let out: f32 = self.bands.iter_mut().map(|b| b.tick(v, k, smooth, eq)).sum();
        self.sq_in += (v * v - self.sq_in) * avg;
        self.sq_out += (out * out - self.sq_out) * avg;
        out * self.g
    }

    /// Once a hop: the loudness gain moves toward the voice's level.
    fn match_level(&mut self) {
        let want = if self.sq_out > 1e-14 { (self.sq_in / self.sq_out).sqrt().min(30.0) } else { self.g };
        self.g += (want - self.g) * 0.1;
    }
}

/// A note held by one of the carrier synths.
#[derive(Default)]
struct Held {
    key: Option<u8>,
    third: Option<u8>,
    fifth: Option<u8>,
}

pub struct LiveVoice {
    rate: u32,
    fs: f32,
    hop: usize,
    since: usize,
    sq: f32,
    dry_n: i64,
    ahead_n: i64,
    hist: Hist,
    tr: Tracker,
    marks: Marks,
    notes: Notes,
    note: Option<f32>,
    pitches: [f32; 12],
    heard: u32,
    tonic: usize,
    // What the style asks.
    set: Option<VoiceSet>,
    sound: Option<Sound>,
    formant: f32,
    glide: Glide,
    layers: [CopyLayer; LAYERS.len()],
    main: Engine,
    /// How much the grains still cover the real voice in the holes between them.
    held: f32,
    lead: Voc,
    harm: Voc,
    /// The carrier synths: the lead's note and the harmony's two.
    synths: (Synth, Synth),
    scratch: [Box<[f32]>; 4],
    held_lead: Held,
    audio_carrier: bool,
    quiet: usize,
    // After the layers.
    comp: Compressor,
    loud: f32,
    open: f32,
    /// The expander's gain, and where it goes.
    room: (f32, f32),
    air_lp: [f32; 2],
    /// One-pole steps of the copies' dulling and of the air's split.
    copy_k: f32,
    air_k: f32,
    drive: Drive,
    /// `loud` without its steps, for the drive.
    drive_loud: f32,
    fx: Fx,
    /// The echo and reverb lines were not run: they hold an old sound.
    fx_stale: bool,
    sq_dry: f32,
    sq_wet: f32,
    out_g: f32,
    // The ear's way back to the raw voice.
    running: bool,
    /// The last block was the raw voice (Amount at 0).
    raw: bool,
    bypass: usize,
    late_blocks: u8,
    bad: bool,
    /// Share of a block's own time it may take (`BUDGET`); tests move it.
    pub budget: f32,
    /// The slowest block so far, in share of its own time (for the report of a long run).
    pub worst: f32,
    /// Tests hear the tuned voice alone (no copy, no finish).
    #[cfg(test)]
    lead_only: bool,
}

impl LiveVoice {
    pub fn new(rate: u32) -> LiveVoice {
        let fs = rate as f32;
        let hop = ((rate as f32 * HOP_MS / 1000.0).round() as usize).max(1);
        let high = high_hz(rate).unwrap_or(1000.0);
        let copy = || CopyLayer { engine: Engine::new(), dly: vec![0.0; DELAY].into(), di: 0, lp: 0.0, sq_voice: 0.0, sq_copy: 0.0, g: 1.0 };
        LiveVoice {
            rate,
            fs,
            hop,
            since: 0,
            sq: 0.0,
            dry_n: (DRY_MS * fs / 1000.0).round() as i64,
            ahead_n: (AHEAD_MS * fs / 1000.0).round() as i64,
            hist: Hist { buf: vec![0.0; HIST].into(), n: 0 },
            tr: Tracker::new(rate),
            marks: Marks { snap: false, at: [(0.0, 0.0); 16], len: 0 },
            notes: Notes::default(),
            note: None,
            pitches: [0.0; 12],
            heard: 0,
            tonic: 0,
            set: None,
            sound: None,
            formant: 1.0,
            glide: Glide { now: [0.0; GLIDES], to: [0.0; GLIDES], moving: false, k: 1.0 - (-1000.0 / (GLIDE_MS * fs)).exp() },
            layers: LAYERS.map(|_| copy()),
            main: Engine::new(),
            held: 0.0,
            lead: Voc::new(1, fs, high),
            harm: Voc::new(2, fs, high),
            synths: (Synth::carrier(rate), Synth::carrier(rate)),
            scratch: [(); 4].map(|_| vec![0.0; hop].into()),
            held_lead: Held::default(),
            audio_carrier: true,
            quiet: 0,
            comp: Compressor::new(0.0, rate),
            loud: LOUD_FLOOR,
            open: 1.0,
            room: (1.0, 1.0),
            air_lp: [0.0; 2],
            copy_k: lowpass_k(rate, COPY_HZ),
            air_k: lowpass_k(rate, AIR_HZ),
            drive: Drive::new(1.0),
            drive_loud: LOUD_FLOOR,
            fx: Fx::new(fs),
            fx_stale: false,
            sq_dry: 0.0,
            sq_wet: 0.0,
            out_g: 1.0,
            running: false,
            raw: false,
            bypass: 0,
            late_blocks: 0,
            bad: false,
            budget: BUDGET,
            worst: 0.0,
            #[cfg(test)]
            lead_only: false,
        }
    }

    /// The style and the track's sound (the vocoder's carrier) to hear; `None`: the raw voice. Safe in the audio callback.
    pub fn configure(&mut self, to: Option<(VoiceSet, Sound)>) {
        let Some((set, sound)) = to else {
            self.set = None;
            return;
        };
        let mut set = set.clamped();
        if set.is_dry() {
            set.amount = 0.0; // the raw voice, with no delay
        }
        let style = &STYLES[set.style as usize];
        // Natural and Normal keep the shortest delay (NALO's choice).
        let snap = !matches!(set.style, 0 | NORMAL);
        if self.marks.snap != snap {
            self.marks.snap = snap;
            self.marks.reset();
        }
        self.main.retune.tune(tau_ms(set.tune), set.strength(), HOP_MS);
        let robot = set.robot / 100.0;
        let [low, third, fifth, octave, high, left, right] = set.layers();
        self.glide.to = [
            style.voice, robot, set.harmony / 100.0 * HARMONY_CARRIER * robot, set.punch / 100.0, set.drive / 100.0, set.air / 100.0,
            set.echo / 100.0, set.reverb / 100.0, set.amount / 100.0, low, third, fifth, octave, high, left, right,
        ];
        self.glide.moving = true;
        if self.formant != set.formant() {
            self.formant = set.formant();
            let top = high_hz(self.rate).unwrap_or(1000.0);
            self.lead.size(self.fs, top, self.formant);
            self.harm.size(self.fs, top, self.formant);
        }
        if self.set.map(|s| s.style) != Some(set.style) {
            self.lead.car.set_saws(style.saws);
            self.harm.car.set_saws(style.saws);
        }
        if self.sound != Some(sound) {
            self.sound = Some(sound);
            self.audio_carrier = true;
            self.quiet = 0;
            self.synths.0.jump_to(sound);
            self.synths.1.jump_to(sound);
        }
        self.set = Some(set);
    }

    /// Forget everything heard (the take is over, or the ear starts again).
    pub fn reset(&mut self) {
        self.since = 0;
        self.sq = 0.0;
        self.hist.buf.fill(0.0);
        self.hist.n = 0;
        self.tr.reset();
        self.marks.reset();
        self.notes = Notes::default();
        (self.note, self.pitches, self.heard, self.tonic) = (None, [0.0; 12], 0, 0);
        self.main.on = false;
        self.main.n = 0;
        self.main.shift = 0.0;
        self.held = 0.0;
        self.glide.jump();
        self.layers.iter_mut().for_each(CopyLayer::clear);
        let high = high_hz(self.rate).unwrap_or(1000.0);
        self.lead.reset(self.fs, high);
        self.harm.reset(self.fs, high);
        if self.formant != 1.0 {
            self.lead.size(self.fs, high, self.formant);
            self.harm.size(self.fs, high, self.formant);
        }
        let held = std::mem::take(&mut self.held_lead);
        for k in [held.key, held.third, held.fifth].into_iter().flatten() {
            self.synths.0.event(NoteEvent::NoteOff { key: k });
            self.synths.1.event(NoteEvent::NoteOff { key: k });
        }
        self.comp = Compressor::new(self.glide.now[PUNCH], self.rate);
        self.drive_loud = LOUD_FLOOR;
        (self.loud, self.open, self.air_lp, self.sq_dry, self.sq_wet, self.out_g) = (LOUD_FLOOR, 1.0, [0.0; 2], 0.0, 0.0, 1.0);
        self.room = (1.0, 1.0);
        self.fx.clear();
        self.fx_stale = false;
        self.quiet = 0;
        self.audio_carrier = true;
    }

    /// The ear is not in Voice mode: what was running is forgotten once.
    pub fn idle(&mut self) {
        self.raw = false;
        if self.running {
            self.running = false;
            self.reset();
        }
    }

    /// `input` (the raw voice, mono) styled into `left` and `right` (the same length). Where the style takes longer than the audio it
    /// makes, the raw voice comes out instead, and the style is tried again a second later.
    pub fn process(&mut self, input: &[f32], left: &mut [f32], right: &mut [f32]) {
        let n = input.len();
        let Some(set) = self.set.filter(|s| s.amount > 0.0 || self.running) else {
            self.idle();
            self.raw = true;
            left[..n].copy_from_slice(input);
            right[..n].copy_from_slice(input);
            return;
        };
        if self.bypass > 0 {
            self.bypass = self.bypass.saturating_sub(n);
            left[..n].copy_from_slice(input);
            right[..n].copy_from_slice(input);
            if self.bypass == 0 {
                // The singer is the same: the key heard so far stays.
                let key = (self.pitches, self.heard, self.tonic);
                self.reset();
                (self.pitches, self.heard, self.tonic) = key;
            }
            return;
        }
        // Amount left or reached 0 while singing: a block goes from one voice to the other (the raw one is `DRY_MS` earlier).
        let starts = !self.running && self.raw;
        let ends = set.amount == 0.0 && self.glide.now[AMOUNT] == 0.0;
        let holes = set.holes();
        if !self.running {
            (self.running, self.since) = (true, 0);
            self.reset();
        }
        let t0 = Instant::now();
        let mut done = 0;
        while done < n {
            let chunk = (self.hop - self.since).min(n - done);
            self.render_carriers(chunk);
            for i in 0..chunk {
                (left[done + i], right[done + i]) = self.tick(input[done + i], i, holes);
            }
            done += chunk;
            self.since += chunk;
            if self.since == self.hop {
                self.since = 0;
                self.hop_update(&set);
            }
        }
        if std::mem::take(&mut self.bad) {
            self.reset();
        }
        let share = t0.elapsed().as_secs_f32() / (n as f32 / self.fs);
        self.worst = self.worst.max(share);
        self.late_blocks = if share > self.budget { self.late_blocks + 1 } else { 0 };
        if self.late_blocks == LATE_BLOCKS {
            self.late_blocks = 0;
            self.bypass = (BYPASS_S * self.fs) as usize;
        }
        // This block already goes over to the raw voice.
        if starts || ends || self.bypass > 0 {
            for (i, x) in input.iter().enumerate() {
                let k = (i + 1) as f32 / n as f32;
                let k = if ends || self.bypass > 0 { k } else { 1.0 - k };
                left[i] += (x - left[i]) * k;
                right[i] += (x - right[i]) * k;
            }
        }
        self.raw = false;
        if ends {
            self.idle();
        }
    }

    /// The carrier synths play `chunk` samples (when the vocoder is heard).
    fn render_carriers(&mut self, chunk: usize) {
        if !self.glide.on(ROBOT) || !self.audio_carrier {
            return;
        }
        let [a, b, c, d] = &mut self.scratch;
        self.synths.0.render(&mut a[..chunk], &mut b[..chunk]);
        if self.glide.on(CARRIER) {
            self.synths.1.render(&mut c[..chunk], &mut d[..chunk]);
        }
    }

    /// One sample of the voice in: the two sides of the styled voice.
    fn tick(&mut self, x: f32, at: usize, holes: bool) -> (f32, f32) {
        if self.glide.moving {
            self.glide.step();
            self.comp.set(self.glide.now[PUNCH]);
            if self.glide.now[DRIVE] > 0.0 {
                self.drive = Drive::new(self.glide.now[DRIVE]);
            }
        }
        let level = self.glide.now;
        self.hist.push(x);
        self.tr.push(x);
        self.sq += x * x;
        let idx = self.hist.n - 1;
        let tau = idx - self.ahead_n;
        let dry = self.hist.at(idx - self.dry_n);
        let avg = 1.0 / (MATCH_S * self.fs);
        let (room, to) = self.room;
        self.room.0 += (to - room) / (if to > room { EXPAND_MS.0 } else { EXPAND_MS.1 } * self.fs / 1000.0);
        // The loudness is matched to the voice without its room, or the match would lift the room again in the silences.
        self.sq_dry += ((dry * room).powi(2) - self.sq_dry) * avg;
        // The voice itself, autotuned: the dry voice gives way to the grains where they cover it.
        let (w, weight) = self.main.step(tau, &self.hist, &mut self.marks, self.tr.period, self.ahead_n, self.formant);
        let mut cover = (weight / FLOOR).min(1.0);
        // Moved down, or with a small head, the grains leave holes: the real voice does not show there.
        if !holes || cover >= self.held {
            self.held = cover;
        } else {
            if !self.main.on {
                self.held = (self.held - 1000.0 / (HOLE_MS * self.fs)).max(cover);
            }
            cover = self.held;
        }
        let tuned = dry * (1.0 - cover) + w / weight.max(FLOOR);
        #[cfg(test)]
        if self.lead_only {
            return (tuned, tuned);
        }
        let mut wet = [tuned * level[VOICE]; 2];
        let dry_sq = dry * dry;
        for ((c, layer), k) in self.layers.iter_mut().zip(&LAYERS).zip(&level[COPIES..]) {
            if *k == 0.0 {
                continue;
            }
            let (cw, cweight) = c.engine.step(tau, &self.hist, &mut self.marks, self.tr.period, self.ahead_n, self.formant);
            let copy = cw / cweight.max(FLOOR);
            if cweight > 0.5 * FLOOR {
                c.sq_voice += (dry_sq - c.sq_voice) * avg;
                c.sq_copy += (copy * copy - c.sq_copy) * avg;
            }
            // A copy is a little duller than the voice, and late.
            c.lp += self.copy_k * (copy * c.g - c.lp);
            c.dly[c.di] = c.lp;
            let late = ((layer.delay_ms * self.fs / 1000.0) as usize).min(DELAY - 1);
            let s = c.dly[(c.di + DELAY - late) % DELAY];
            c.di = (c.di + 1) % DELAY;
            let theta = (layer.pan + 1.0) * FRAC_PI_4;
            let g = layer.gain * k;
            wet[0] += g * theta.cos() * SQRT_2 * s;
            wet[1] += g * theta.sin() * SQRT_2 * s;
        }
        if level[ROBOT] > 0.0 {
            // The bands read the voice as it comes in (not the tuned one, which is half a period late): the same formants, sooner.
            self.vocode(x, at, level[ROBOT], level[CARRIER], &mut wet);
        }
        // Compressor, drive, air, echo and reverb, loudness of the voice, the limit, and the dry voice beside it.
        wet.iter_mut().for_each(|v| *v *= room);
        if level[PUNCH] > 0.0 {
            let g = self.comp.gain(wet[0].abs().max(wet[1].abs()), self.loud * 0.5);
            wet.iter_mut().for_each(|v| *v *= g);
        }
        if level[DRIVE] > 0.0 {
            self.drive_loud += (self.loud - self.drive_loud) * self.glide.k;
            wet.iter_mut().for_each(|v| *v = self.drive.tick(*v, self.drive_loud));
        }
        if level[AIR] > 0.0 {
            for (v, low) in wet.iter_mut().zip(&mut self.air_lp) {
                *low += self.air_k * (*v - *low);
                *v += level[AIR] * (*v - *low);
            }
        }
        if level[ECHO] > 0.0 || level[REVERB] > 0.0 {
            if std::mem::take(&mut self.fx_stale) {
                self.fx.clear();
            }
            let m = (wet[0] + wet[1]) * 0.5;
            let (rl, rr) = self.fx.process(m, level[ECHO], level[REVERB], 0.0);
            wet[0] += rl - m;
            wet[1] += rr - m;
        } else {
            self.fx_stale = true;
        }
        self.sq_wet += ((wet[0] * wet[0] + wet[1] * wet[1]) * 0.5 - self.sq_wet) * avg;
        let a = level[AMOUNT];
        let set = self.set.unwrap_or_else(VoiceSet::natural);
        let [l, r] = wet.map(|w| set.blend(dry, soft_limit(w * self.out_g), a));
        // A value gone wrong (NaN) would stay in the filters for good: the voice starts again at the end of the block.
        self.bad |= !(l.is_finite() && r.is_finite());
        (if l.is_finite() { l } else { 0.0 }, if r.is_finite() { r } else { 0.0 })
    }

    /// The vocoder's lead and harmony, added to `wet`.
    fn vocode(&mut self, tuned: f32, at: usize, gain: f32, harmony_gain: f32, wet: &mut [f32; 2]) {
        let smooth = Band::smooth(self.fs);
        let avg = 1.0 / (MATCH_S * self.fs);
        let eq = if self.audio_carrier { EQ_AUDIO } else { EQ_SAWS };
        let target = self.tr.midi.is_some() as u8 as f32;
        let open = self.open;
        let audio = |s: &[Box<[f32]>; 4], on: bool, a: usize, b: usize| on.then(|| (s[a][at] + s[b][at]) * 0.5);
        let lead = self.lead.tick(tuned, target, audio(&self.scratch, self.audio_carrier, 0, 1), smooth, eq, avg) * open;
        wet[0] += gain * lead;
        wet[1] += gain * lead;
        if harmony_gain > 0.0 {
            let h = self.harm.tick(tuned, target, audio(&self.scratch, self.audio_carrier, 2, 3), smooth, eq, avg) * open * harmony_gain;
            wet[0] += h;
            wet[1] += h;
        }
        // A synth carrier that stays silent while the voice sings is replaced by the saws (as offline when the sound makes no audio).
        if self.audio_carrier && target > 0.5 {
            self.quiet += 1;
            let heard = (self.scratch[0][at].abs() + self.scratch[1][at].abs()).max(0.0);
            if heard > 1e-4 {
                self.quiet = 0;
            } else if self.quiet > self.rate as usize / 4 {
                self.audio_carrier = false;
            }
        }
    }

    /// Every hop: the pitch, the note, the retune, the grains that start and stop, the carriers' notes.
    fn hop_update(&mut self, set: &VoiceSet) {
        self.tr.hop(self.sq / self.hop as f32);
        self.sq = 0.0;
        let level = self.tr.level;
        self.room.1 = if set.style == NORMAL { 1.0 } else { (level / EXPAND_UNDER).clamp(EXPAND_MIN, 1.0) };
        self.loud = (self.loud * LOUD_DECAY).max(level).max(LOUD_FLOOR);
        let o = (level / self.loud - GATE_SHUT) / (GATE_OPEN - GATE_SHUT);
        self.open += (o.clamp(0.0, 1.0) - self.open) * 0.3;
        let midi = self.tr.midi;
        if let Some(m) = midi {
            self.pitches[(m.round() as i32).rem_euclid(12) as usize] += 1.0;
            self.heard += 1;
            if self.heard.is_multiple_of(KEY_EVERY) {
                self.tonic = tonic_of(&self.pitches);
            }
        }
        let key = set.tonic.map(usize::from).or((self.heard >= KEY_READINGS).then_some(self.tonic));
        self.note = self.notes.step(midi, key);
        let tonic = key.unwrap_or(self.tonic);
        let tau = self.hist.n - 1 - self.ahead_n;
        let period = self.tr.period;
        let voiced = midi.is_some();
        if !voiced {
            self.marks.reset();
        }
        let grains = voiced && set.repitches();
        if grains != self.main.on {
            if grains {
                self.main.start(tau, period);
            } else {
                self.main.on = false;
            }
        }
        // Looking ahead makes up for the late reading of a grid; snapped marks do not need it.
        let now = if self.marks.snap { midi } else { self.tr.now() };
        self.main.shift = self.main.retune.step(now, self.note);
        if voiced {
            self.main.shift += set.moved(self.hist.n as f64 / self.fs as f64);
        }
        for (i, (c, layer)) in self.layers.iter_mut().zip(&LAYERS).enumerate() {
            if !self.glide.on(COPIES + i) {
                if c.engine.on || c.lp != 0.0 {
                    c.clear();
                }
                continue;
            }
            if voiced != c.engine.on {
                if voiced {
                    c.engine.start(tau, period);
                } else {
                    c.engine.on = false;
                }
            }
            // Tune corrects the voice; the copy is always its whole interval away from it.
            c.engine.shift = self.main.shift + self.note.map_or(0.0, |n| layer.above(n, tonic));
            // A copy that moved down is quieter (fewer grains): brought to the voice's level, as offline.
            if c.sq_copy > 1e-14 {
                c.g = (c.sq_voice / c.sq_copy).sqrt().clamp(0.5, 2.5);
            }
        }
        if self.sq_wet > 1e-14 {
            let want = (self.sq_dry / self.sq_wet).sqrt().clamp(0.25, 4.0);
            self.out_g += (want - self.out_g) * 0.05;
        }
        if self.glide.on(ROBOT) {
            self.lead.match_level();
            self.harm.match_level();
            self.drive_carriers(now.map(|m| m + self.main.shift), tonic, set.pitch);
        }
    }

    /// The carriers sing the tuned voice: a note for each stretch of it, bent inside, and a 3rd and a 5th above in the key.
    fn drive_carriers(&mut self, sung: Option<f32>, tonic: usize, pitch: f32) {
        let hz = |m: f32| 440.0 * ((m - 69.0) / 12.0).exp2();
        if let Some(m) = sung {
            let (third, fifth) = harmony_offsets(self.note.unwrap_or(m.round()), tonic);
            self.lead.hz = [hz(m); 2];
            self.harm.hz = [hz(m + third), hz(m + fifth)];
        }
        let (l, h) = &mut self.synths;
        let held = &mut self.held_lead;
        match (sung, held.key) {
            (Some(m), Some(k)) if (m - k as f32).abs() <= 0.75 => {
                let wheel = NoteEvent::Pitch((m - k as f32) / BEND_RANGE);
                l.event(wheel);
                h.event(wheel);
            }
            (Some(m), _) => {
                for k in [held.key.take(), held.third.take(), held.fifth.take()].into_iter().flatten() {
                    l.event(NoteEvent::NoteOff { key: k });
                    h.event(NoteEvent::NoteOff { key: k });
                }
                let key = m.round().clamp(0.0, 127.0) as u8;
                let up = |by: f32| u8::try_from(key as i32 + by as i32).ok().filter(|k| *k <= 127);
                let (t, f) = harmony_offsets(key as f32, moved_key(tonic, pitch));
                (held.key, held.third, held.fifth) = (Some(key), up(t), up(f));
                let wheel = NoteEvent::Pitch((m - key as f32) / BEND_RANGE);
                l.event(wheel);
                h.event(wheel);
                l.event(NoteEvent::NoteOn { key, velocity: 100 });
                for k in [held.third, held.fifth].into_iter().flatten() {
                    h.event(NoteEvent::NoteOn { key: k, velocity: 100 });
                }
            }
            (None, Some(_)) => {
                for k in [held.key.take(), held.third.take(), held.fifth.take()].into_iter().flatten() {
                    l.event(NoteEvent::NoteOff { key: k });
                    h.event(NoteEvent::NoteOff { key: k });
                }
            }
            (None, None) => {}
        }
    }
}

#[cfg(test)]
#[path = "live_tests.rs"]
pub(super) mod tests;

//! Pitch detection for a sung voice: the McLeod pitch method (ported from `prototype/micus-proto.html`),
//! one reading every 10 ms. Pure: no device, no allocation after `new`, so it runs live and offline.
//! Raw mic in (no echo, noise or gain processing); a note's first reading comes 20 ms after its onset.
//! Covers a whistle up to ~4 kHz. `Steady` then drops what cannot be a sung line: a sure reading starts a
//! note at once, a doubtful one needs a second like it, and a jump of more than 7 semitones (an octave
//! error, a click) must hold 3 readings before it counts. The window of a new note starts where the sound began
//! (found inside the 10 ms step), and its first reading may come 8 ms later when it is very sure; once a pitch is
//! held the window shrinks to 4 of its periods.
//! With `range`, when two octaves look alike the one near where the voice has been wins (see `prefer_register`).

/// Samples of analysis window (before decimation).
const WIN: usize = 2048;
/// Milliseconds between two readings.
pub const HOP_MS: u32 = 10;
/// Level (rms) a sound must pass to be looked at, and the level under which it has stopped.
pub const GATE_ON: f32 = 0.006;
const GATE_OFF: f32 = 0.003;
/// A hop this many times louder than the loudest of the last three starts a new attack.
const JUMP: f32 = 2.5;
/// Shortest stretch of a new note (ms) a reading is made from.
const FIRST_MS: usize = 8;
const LOWEST_HZ: f32 = 70.0;
const HIGHEST_HZ: f32 = 4200.0;
/// Readings less sure than this are not a note.
pub const CLARITY: f32 = 0.85;
/// The level gate may be moved by the room's noise (`Detector::set_gate`), between these.
pub const GATE_MIN: f32 = 0.004;
pub const GATE_MAX: f32 = 0.012;
/// A gate the user dragged (the voice view's Level marker, -70 to -10 dB) may sit anywhere between these.
pub const LEVEL_MIN: f32 = 0.000_316;
pub const LEVEL_MAX: f32 = 0.316;
/// A reading this sure starts a note alone; a less sure one waits for a second reading near it.
const SURE: f32 = 0.95;
/// Semitones a pitch may move between two readings before the move has to hold, and for how many readings.
const LEAP_ST: f32 = 7.0;
const HOLD: u8 = 3;
/// With `range`: readings in a row that keep to the voice's octave against the detector's other one before the
/// move counts as a real leap (200 ms: a voice with a strong 2nd harmonic that really leaps down an octave looks like a
/// hesitation until then; leaps up, and other leaps, never wait), how far (semitones) the other octave must be, and how fast the register follows.
const RANGE_RUN: u8 = 20;
const RANGE_FAR: f32 = 6.0;
const RANGE_EASE: f32 = 0.02;

/// One reading, quantised so that what is saved in a song and what is derived from it are the same numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    /// Pitch in tenths of a Hz; 0 = no pitch heard.
    pub hz10: u16,
    /// How sure the pitch is, 0..10000.
    pub clar: u16,
    /// Loudness (rms) 0..1 as 0..65535.
    pub level: u16,
}

impl Frame {
    pub fn new(hz: f32, clarity: f32, level: f32) -> Frame {
        let q = |v: f32, s: f32| (v * s).round().clamp(0.0, 65535.0) as u16;
        Frame { hz10: q(hz, 10.0), clar: q(clarity, 10_000.0), level: q(level, 65_535.0) }
    }

    pub fn hz(&self) -> f32 {
        self.hz10 as f32 / 10.0
    }

    pub fn clarity(&self) -> f32 {
        self.clar as f32 / 10_000.0
    }

    pub fn level(&self) -> f32 {
        self.level as f32 / 65_535.0
    }
}

/// Keeps the readings that can be a sung line (see the module note). A reading it drops comes out as "no pitch".
#[derive(Default)]
struct Steady {
    /// The last pitch let through (MIDI), until 3 readings in a row had no pitch.
    held: Option<f32>,
    /// A pitch waiting to be confirmed (MIDI) and how many readings so far.
    waiting: Option<(f32, u8)>,
    gap: u8,
}

impl Steady {
    /// The note let through last (MIDI).
    fn held(&self) -> Option<f32> {
        self.held
    }

    fn clean(&mut self, f: Frame) -> Frame {
        if f.hz10 == 0 || f.clarity() < CLARITY {
            self.gap = self.gap.saturating_add(1);
            if self.gap >= 3 {
                (self.held, self.waiting) = (None, None);
            }
            return f;
        }
        self.gap = 0;
        let m = 69.0 + 12.0 * (f.hz() / 440.0).log2();
        let dropped = Frame::new(0.0, 0.0, f.level());
        match (self.held, self.waiting) {
            (None, _) if f.clarity() >= SURE => (self.held, self.waiting) = (Some(m), None),
            (None, Some((w, _))) if (m - w).abs() <= 1.5 => (self.held, self.waiting) = (Some(m), None),
            (Some(h), _) if (m - h).abs() <= LEAP_ST => (self.held, self.waiting) = (Some(m), None),
            (Some(_), Some((w, n))) if (m - w).abs() <= 2.0 && n + 1 >= HOLD => (self.held, self.waiting) = (Some(m), None),
            (Some(_), Some((w, n))) if (m - w).abs() <= 2.0 => {
                self.waiting = Some((m, n + 1));
                return dropped;
            }
            _ => {
                self.waiting = Some((m, 1));
                return dropped;
            }
        }
        f
    }
}

pub struct Detector {
    /// Samples averaged into one for the analysis (1 for low rates, 2 at 44.1/48 kHz...).
    d: usize,
    hop: usize,
    ring: Vec<f32>,
    lin: Vec<f32>,
    x: Vec<f32>,
    nsdf: Vec<f32>,
    peaks: Vec<usize>,
    wp: usize,
    since_hop: usize,
    total: u64,
    gate: bool,
    off_count: u8,
    /// Where the current attack began (sample count): the window never reaches back before it.
    seg: u64,
    last: [f32; 3],
    rate: f32,
    steady: Steady,
    gate_on: f32,
    gate_off: f32,
    /// Prefer the octave the voice sits in (`prefer_register`).
    pub range: bool,
    /// Read only the level (the pitch is most of the work): every reading is one without a pitch.
    pub level_only: bool,
    /// Where the voice has been, MIDI (it moves slowly), and the readings in a row that went against the other octave.
    center: Option<f32>,
    kept: u8,
    /// Readings where `prefer_register` kept the voice's octave against the detector's choice (the mic view flashes on each).
    pub kept_total: u32,
}

impl Detector {
    pub fn new(rate: u32) -> Detector {
        let d = ((rate as usize + 12_000) / 24_000).max(1);
        Detector {
            d,
            hop: (rate * HOP_MS / 1000).max(1) as usize,
            ring: vec![0.0; WIN],
            lin: vec![0.0; WIN],
            x: vec![0.0; WIN / d],
            nsdf: vec![0.0; WIN / d + 2],
            peaks: Vec::with_capacity(WIN / d),
            wp: 0,
            since_hop: 0,
            total: 0,
            gate: false,
            off_count: 0,
            seg: 0,
            last: [0.0; 3],
            rate: rate as f32,
            steady: Steady::default(),
            gate_on: GATE_ON,
            gate_off: GATE_OFF,
            range: false,
            level_only: false,
            center: None,
            kept: 0,
            kept_total: 0,
        }
    }

    /// The level a sound must pass (rms); the level it has stopped at is half of it. `None`: the built-in one.
    pub fn set_gate(&mut self, on: Option<f32>) {
        let on = on.map_or(GATE_ON, |g| g.clamp(LEVEL_MIN, LEVEL_MAX));
        (self.gate_on, self.gate_off) = (on, if on == GATE_ON { GATE_OFF } else { on / 2.0 });
    }

    /// Samples into the last hop where the sound begins: the first millisecond that carries a third of the hop's level.
    fn onset_in_hop(&self) -> u64 {
        let (hop, blk) = (self.hop.min(WIN - 1), (self.rate as usize / 1000).max(1));
        let last = &self.lin[WIN - hop..];
        let rms = |s: &[f32]| (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32).sqrt();
        let level = rms(last);
        last.chunks(blk).position(|c| rms(c) > 0.35 * level).map_or(0, |b| (b * blk) as u64)
    }

    /// Feeds mono samples; `out` gets one `Frame` for every 10 ms completed.
    pub fn push(&mut self, samples: &[f32], mut out: impl FnMut(Frame)) {
        for &s in samples {
            self.ring[self.wp] = s;
            self.wp = (self.wp + 1) & (WIN - 1);
            self.total += 1;
            self.since_hop += 1;
            if self.since_hop == self.hop {
                self.since_hop = 0;
                let f = self.analyse();
                let f = self.steady.clean(f);
                if f.hz10 > 0 {
                    let m = 69.0 + 12.0 * (f.hz() / 440.0).log2();
                    self.center = Some(self.center.map_or(m, |c| c + (m - c) * RANGE_EASE));
                }
                out(f);
            }
        }
    }

    fn analyse(&mut self) -> Frame {
        for i in 0..WIN {
            self.lin[i] = self.ring[(self.wp + i) & (WIN - 1)];
        }
        let hop = self.hop.min(WIN - 1);
        let e: f32 = self.lin[WIN - hop..].iter().map(|v| v * v).sum();
        let level = (e / hop as f32).sqrt();
        let start = self.total.saturating_sub(self.hop as u64);
        let prev = self.last.iter().copied().fold(0.0, f32::max);
        self.last = [self.last[1], self.last[2], level];
        let jump = level > self.gate_on && level > JUMP * prev;
        if !self.gate {
            if level > self.gate_on {
                (self.gate, self.off_count, self.seg) = (true, 0, start + self.onset_in_hop());
            }
        } else {
            if level < self.gate_off {
                self.off_count += 1;
                if self.off_count >= 3 {
                    self.gate = false;
                }
            } else {
                self.off_count = 0;
            }
            if jump {
                self.seg = start + self.onset_in_hop();
            }
        }
        if !self.gate || self.level_only {
            return Frame::new(0.0, 0.0, level);
        }
        // The window: a held pitch needs 4 of its periods (at least 2 hops), a new note what it has.
        let cap = self.steady.held().map_or(WIN, |m| ((4.0 * self.rate / (440.0 * ((m - 69.0) / 12.0).exp2())) as usize).clamp(2 * self.hop, WIN));
        let len = ((self.total - self.seg) as usize).min(cap);
        if len < (self.rate as usize * FIRST_MS / 1000).min(self.hop) {
            return Frame::new(0.0, 0.0, level);
        }
        let (hz, clarity) = self.mpm(len);
        // A short stretch is a reading only when it is very sure and holds 2.5 periods of what it found (a low voice waits).
        if (len < 2 * self.hop && clarity < SURE) || (len < 4 * self.hop && (len as f32) < 2.0 * self.rate / hz.max(1.0)) {
            return Frame::new(0.0, 0.0, level);
        }
        Frame::new(hz, clarity, level)
    }

    /// McLeod pitch method on the last `len` samples: (Hz, clarity), (0, 0) when nothing periodic is there.
    fn mpm(&mut self, len: usize) -> (f32, f32) {
        let d = self.d;
        let (fs, n, o) = (self.rate / d as f32, len / d, WIN - len);
        for i in 0..n {
            let s: f32 = self.lin[o + i * d..o + (i + 1) * d].iter().sum();
            self.x[i] = s / d as f32;
        }
        let x = &self.x[..n];
        let tmax = ((fs / LOWEST_HZ).ceil() as usize).min(n >> 1);
        let tmin = (fs / HIGHEST_HZ).floor() as usize;
        if tmax < 3 {
            return (0.0, 0.0);
        }
        let mut m: f64 = x.iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>() * 2.0;
        let ns = &mut self.nsdf;
        for t in 0..=tmax {
            let r: f64 = x[..n - t].iter().zip(&x[t..]).map(|(a, b)| *a as f64 * *b as f64).sum();
            ns[t] = if m > 1e-9 { (2.0 * r / m) as f32 } else { 0.0 };
            m -= (x[n - 1 - t] as f64).powi(2) + (x[t] as f64).powi(2);
        }
        // Peaks: the highest point of every positive stretch after the first one (the lobe around lag 0).
        self.peaks.clear();
        let (mut t, mut top) = (1, 0.0f32);
        while t < tmax && ns[t] > 0.0 {
            t += 1;
        }
        while t < tmax {
            while t < tmax && (ns[t].is_nan() || ns[t] <= 0.0) {
                t += 1; // a NaN is skipped too, it cannot freeze the loop
            }
            let mut best = 0;
            while t < tmax && ns[t] > 0.0 {
                if best == 0 || ns[t] > ns[best] {
                    best = t;
                }
                t += 1;
            }
            if best >= tmin.max(2) && best < tmax {
                self.peaks.push(best);
                top = top.max(ns[best]);
            }
        }
        let Some(&p0) = self.peaks.iter().find(|&&q| ns[q] >= 0.93 * top) else { return (0.0, 0.0) };
        let p = self.prefer_register(p0, top, fs);
        let ns = &self.nsdf;
        let (a, b, c) = (ns[p - 1], ns[p], ns[p + 1]);
        let den = a - 2.0 * b + c;
        let hz = fs / (p as f32 + if den != 0.0 { (a - c) / (2.0 * den) } else { 0.0 });
        let clarity = if den != 0.0 { b - (a - c) * (a - c) / (8.0 * den) } else { b };
        if hz.is_finite() && clarity.is_finite() { (hz, clarity.clamp(0.0, 1.0)) } else { (0.0, 0.0) }
    }

    /// The lag to use instead of `p0` (the detector's choice): with `range`, when the octave above it (half the lag) is
    /// also a peak, a little weaker (0.7 to 0.93 of the highest) and much nearer where the voice has been, the voice
    /// stays there: the detector hesitated and took the lower octave. (A real leap up or down finds no such peak and
    /// passes at once.) It is not kept for good: `RANGE_RUN` readings in a row against the detector's choice mean the voice really
    /// moved (the register moves there and the note is let through at once, as after a silence).
    fn prefer_register(&mut self, p0: usize, top: f32, fs: f32) -> usize {
        let Some(center) = self.center.filter(|_| self.range) else { return p0 };
        let dist = |p: usize| (69.0 + 12.0 * (fs / p as f32 / 440.0).log2() - center).abs();
        let near = self.peaks.iter().copied().filter(|&q| {
            let r = q as f32 / p0 as f32;
            (0.7 * top..0.93 * top).contains(&self.nsdf[q]) && (0.47..0.53).contains(&r)
        });
        let best = near.min_by(|&a, &b| dist(a).total_cmp(&dist(b))).filter(|&q| dist(p0) - dist(q) >= RANGE_FAR);
        match best {
            Some(q) if self.kept + 1 < RANGE_RUN => {
                self.kept += 1;
                self.kept_total += 1;
                q
            }
            Some(_) => {
                self.kept = 0;
                self.center = Some(69.0 + 12.0 * (fs / p0 as f32 / 440.0).log2());
                self.steady.held = None;
                p0
            }
            None => {
                self.kept = 0;
                p0
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::f32::consts::TAU;

    pub const RATE: u32 = 48_000;

    /// A sine at `hz(t)` with a few harmonics (a voice is not a pure sine), `amp` loud.
    pub fn voice(secs: f32, amp: f32, hz: impl Fn(f32) -> f32) -> Vec<f32> {
        let mut ph = 0.0f32;
        (0..(secs * RATE as f32) as usize)
            .map(|i| {
                ph += TAU * hz(i as f32 / RATE as f32) / RATE as f32;
                amp * ((ph).sin() * 0.7 + (2.0 * ph).sin() * 0.25 + (3.0 * ph).sin() * 0.1)
            })
            .collect()
    }

    pub fn frames(sig: &[f32]) -> Vec<Frame> {
        let mut d = Detector::new(RATE);
        let mut out = Vec::new();
        for chunk in sig.chunks(512) {
            d.push(chunk, |f| out.push(f));
        }
        out
    }

    /// A tiny deterministic noise.
    pub fn noise(secs: f32, amp: f32) -> Vec<f32> {
        let mut s = 0x1234_5678u32;
        (0..(secs * RATE as f32) as usize)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                (s as f32 / u32::MAX as f32 * 2.0 - 1.0) * amp
            })
            .collect()
    }

    #[test]
    fn sines_are_found_within_one_percent() {
        for f0 in [220.0, 440.0, 880.0] {
            let fr = frames(&voice(1.0, 0.2, |_| f0));
            assert_eq!(fr.len(), 100, "one reading every 10 ms");
            let good = fr[20..].iter().filter(|f| f.clarity() > 0.85 && (f.hz() / f0 - 1.0).abs() < 0.01).count();
            assert_eq!(good, 80, "{f0} Hz: every reading after the first 200 ms");
        }
    }

    #[test]
    fn the_first_reading_comes_two_hops_after_the_onset() {
        let mut sig = vec![0.0; RATE as usize / 5];
        sig.extend(voice(0.5, 0.2, |_| 330.0));
        let fr = frames(&sig);
        let first = fr.iter().position(|f| f.hz10 > 0 && f.clarity() > 0.85).unwrap();
        // onset at 200 ms = hop 20; the gate opens on hop 20, the first reading is hop 21.
        assert!((20..=23).contains(&first), "first confident reading at hop {first}");
        assert!((fr[first].hz() / 330.0 - 1.0).abs() < 0.02, "{} Hz", fr[first].hz());
    }

    #[test]
    fn a_glide_from_300_to_400_hz_is_followed() {
        let fr = frames(&voice(1.0, 0.2, |t| 300.0 + 100.0 * t));
        for (i, f) in fr.iter().enumerate().skip(15) {
            // the reading describes the last ~40 ms: compare with the glide at its middle
            let want = 300.0 + 100.0 * (i as f32 * 0.01 - 0.02);
            assert!(f.clarity() > 0.8 && (f.hz() / want - 1.0).abs() < 0.03, "hop {i}: {} Hz, wanted ~{want}", f.hz());
        }
    }

    #[test]
    fn silence_and_noise_have_no_pitch() {
        assert!(frames(&vec![0.0; RATE as usize]).iter().all(|f| f.hz10 == 0));
        // noise loud enough to pass the gate: it is there, but not a note
        let fr = frames(&noise(1.0, 0.3));
        assert!(fr.iter().all(|f| f.clarity() < 0.85), "max clarity {}", fr.iter().map(|f| f.clar).max().unwrap());
    }

    #[test]
    fn frames_survive_quantising() {
        let f = Frame::new(261.63, 0.9234, 0.1234);
        assert_eq!(f, Frame::new(f.hz(), f.clarity(), f.level()));
    }

    fn rng() -> impl FnMut() -> f32 {
        let mut s = 0x9e37_79b9u32;
        move || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s as f32 / u32::MAX as f32 * 2.0 - 1.0
        }
    }

    fn voiced(f: &Frame) -> bool {
        f.hz10 > 0 && f.clarity() >= CLARITY
    }

    /// Paul Kellet's pink-noise filter: breath and room noise are not white.
    fn pink(secs: f32, amp: f32) -> Vec<f32> {
        let mut r = rng();
        let mut b = [0.0f32; 7];
        (0..(secs * RATE as f32) as usize)
            .map(|_| {
                let w = r();
                b[0] = 0.99886 * b[0] + w * 0.0555179;
                b[1] = 0.99332 * b[1] + w * 0.0750759;
                b[2] = 0.96900 * b[2] + w * 0.153_852;
                b[3] = 0.86650 * b[3] + w * 0.3104856;
                b[4] = 0.55000 * b[4] + w * 0.5329522;
                b[5] = -0.7616 * b[5] - w * 0.0168980;
                let o = b[..6].iter().sum::<f32>() + b[6] + w * 0.5362;
                b[6] = w * 0.115926;
                o * 0.11 * amp
            })
            .collect()
    }

    /// White noise through a one-pole low-pass (a breath) or a first difference ("s", "ch"), or short bursts (claps).
    fn shaped(secs: f32, amp: f32, kind: &str) -> Vec<f32> {
        let mut r = rng();
        let (mut y, mut prev) = (0.0f32, 0.0f32);
        let a = (-TAU * 600.0 / RATE as f32).exp();
        (0..(secs * RATE as f32) as usize)
            .map(|i| {
                let w = r();
                match kind {
                    "breath" => {
                        y = a * y + (1.0 - a) * w;
                        y * amp * 4.0
                    }
                    "hiss" => {
                        let o = w - prev;
                        prev = w;
                        o * amp * 0.7
                    }
                    _ => w * amp * 3.0 * (-((i % (RATE as usize * 2 / 5)) as f32 / RATE as f32) * 300.0).exp(),
                }
            })
            .collect()
    }

    #[test]
    fn breath_consonants_and_claps_are_no_pitch_at_any_level() {
        for amp in [0.03, 0.3] {
            let sigs = [("white", noise(1.5, amp)), ("pink", pink(1.5, amp)), ("breath", shaped(1.5, amp, "breath")), ("hiss", shaped(1.5, amp, "hiss")), ("claps", shaped(1.5, amp, "claps"))];
            for (name, sig) in sigs {
                let n = frames(&sig).iter().filter(|f| voiced(f)).count();
                assert_eq!(n, 0, "{name} at {amp}: {n} readings read as a pitch");
            }
        }
    }

    #[test]
    fn a_whistle_up_to_4_khz_is_followed_even_with_breath_in_it() {
        for f0 in [1000.0f32, 2000.0, 3000.0, 3900.0] {
            let breath = shaped(1.0, 0.03, "breath");
            let sig: Vec<f32> = (0..RATE as usize).map(|i| 0.2 * (TAU * f0 * i as f32 / RATE as f32).sin() + breath[i]).collect();
            let fr = frames(&sig);
            let good = fr[10..].iter().filter(|f| voiced(f) && (f.hz() / f0 - 1.0).abs() < 0.01).count();
            assert!(good >= 88, "{f0} Hz whistle: {good} of 90 readings right");
        }
    }

    fn at(hz: f32, clar: f32) -> Frame {
        Frame::new(hz, clar, 0.1)
    }

    #[test]
    fn a_jump_of_more_than_7_semitones_must_hold_3_readings_a_one_reading_spike_vanishes() {
        let run = |seq: &[f32]| -> Vec<u16> {
            let mut s = Steady::default();
            seq.iter().map(|&hz| s.clean(at(hz, 0.99)).hz10).collect()
        };
        // 220 Hz with one reading at 440 (an octave error): that reading is "no pitch", the line goes on after it.
        let spike = [220.0, 220.0, 220.0, 440.0, 220.0, 220.0];
        assert_eq!(run(&spike), [2200, 2200, 2200, 0, 2200, 2200]);
        // Two in a row is still not enough.
        assert_eq!(run(&[220.0, 220.0, 440.0, 440.0, 220.0]), [2200, 2200, 0, 0, 2200]);
        // Three in a row is a real leap: the first two are dropped, the third counts, then it goes on.
        assert_eq!(run(&[220.0, 220.0, 440.0, 440.0, 440.0, 440.0]), [2200, 2200, 0, 0, 4400, 4400]);
        // Smaller moves (a glide, a vibrato, a fifth) pass at once.
        assert_eq!(run(&[220.0, 247.0, 277.0, 311.0]), [2200, 2470, 2770, 3110]);
    }

    #[test]
    fn a_doubtful_first_reading_waits_for_a_second_one_like_it_a_sure_one_does_not() {
        let mut s = Steady::default();
        assert_eq!(s.clean(at(300.0, 0.97)).hz10, 3000, "sure: the note starts at once");
        let mut s = Steady::default();
        assert_eq!(s.clean(at(300.0, 0.9)).hz10, 0, "doubtful: held back");
        assert_eq!(s.clean(at(301.0, 0.9)).hz10, 3010, "a second like it: the note starts");
        let mut s = Steady::default();
        assert_eq!(s.clean(at(300.0, 0.9)).hz10, 0);
        assert_eq!(s.clean(at(0.0, 0.0)).hz10, 0);
        assert_eq!(s.clean(at(900.0, 0.9)).hz10, 0, "a lone bit and another far away: still nothing");
        // After a silence the next note may be anywhere.
        let mut s = Steady::default();
        s.clean(at(220.0, 0.99));
        for _ in 0..3 {
            s.clean(Frame::default());
        }
        assert_eq!(s.clean(at(880.0, 0.99)).hz10, 8800);
    }

    /// The first voiced reading of a note that starts `lead_ms` into the signal: (hops after the onset, Hz).
    fn first_reading(f0: f32, lead_ms: f32) -> Option<(f32, f32)> {
        let mut sig = vec![0.0; (lead_ms * RATE as f32 / 1000.0) as usize];
        sig.extend(voice(0.5, 0.2, |_| f0));
        let i = frames(&sig).iter().position(voiced)?;
        Some((i as f32 * 10.0 + 10.0 - lead_ms, frames(&sig)[i].hz()))
    }

    #[test]
    fn the_first_reading_comes_within_30_ms_at_any_phase_and_is_the_right_octave() {
        for f0 in [90.0, 110.0, 150.0, 220.0, 330.0, 440.0, 880.0] {
            for lead in [200.0, 203.0, 206.0, 209.0] {
                let (ms, hz) = first_reading(f0, lead).unwrap_or_else(|| panic!("{f0} Hz: no reading"));
                assert!((hz / f0 - 1.0).abs() < 0.03, "{f0} Hz at {lead} ms: first reading {hz} Hz");
                assert!(ms <= 35.0, "{f0} Hz at {lead} ms: {ms} ms after the onset");
            }
        }
    }

    #[test]
    fn a_gate_from_the_room_hides_a_quiet_voice_the_built_in_gate_hears() {
        let sig = voice(1.0, 0.02, |_| 220.0); // rms about 0.011
        let count = |gate: Option<f32>| {
            let mut d = Detector::new(RATE);
            d.set_gate(gate);
            let mut n = 0;
            for c in sig.chunks(512) {
                d.push(c, |f| n += voiced(&f) as u32);
            }
            n
        };
        assert!(count(None) > 80, "the built-in gate hears it");
        assert_eq!(count(Some(0.05)), 0, "a gate above the voice's level hides it");
        assert!(count(Some(0.0001)) > 80, "a gate below it (and under LEVEL_MIN) hears it");
        assert_eq!(count(Some(0.5)), count(Some(LEVEL_MAX)), "a gate is never higher than LEVEL_MAX");
    }

    /// 220 Hz with a 110 Hz part that comes and goes every 150 ms: where it is there the detector hesitates and takes 110.
    fn hesitant(secs: f32) -> Vec<f32> {
        let v = voice(secs, 0.2, |_| 220.0);
        v.iter().enumerate().map(|(i, x)| {
            let t = i as f32 / RATE as f32;
            let sub = if (t / 0.15) as u32 % 2 == 1 { 0.2 } else { 0.0 };
            x + sub * 0.2 * (TAU * 110.0 * t).sin()
        }).collect()
    }

    fn frames_range(sig: &[f32], range: bool) -> Vec<Frame> {
        let mut d = Detector::new(RATE);
        d.range = range;
        let mut out = Vec::new();
        for c in sig.chunks(512) {
            d.push(c, |f| out.push(f));
        }
        out
    }

    #[test]
    fn auto_range_keeps_the_octave_the_voice_sits_in_when_the_detector_hesitates() {
        let sig = hesitant(3.0);
        let low = |fr: &[Frame]| fr[100..].iter().filter(|f| voiced(f) && f.hz() < 160.0).count();
        let off = low(&frames_range(&sig, false));
        let on = low(&frames_range(&sig, true));
        assert!(off > 20, "without it the detector flips to 110 Hz ({off} readings)");
        assert!(on == 0, "with it the voice stays at 220 Hz ({on} readings at 110)");
    }

    #[test]
    fn auto_range_counts_the_readings_it_kept_and_a_steady_voice_counts_none() {
        let kept = |sig: &[f32], range: bool| {
            let mut d = Detector::new(RATE);
            d.range = range;
            sig.chunks(512).for_each(|c| d.push(c, |_| {}));
            d.kept_total
        };
        assert!(kept(&hesitant(3.0), true) > 5, "it kept the octave in the hesitating stretches");
        assert_eq!(kept(&hesitant(3.0), false), 0, "off: nothing kept");
        assert_eq!(kept(&voice(2.0, 0.2, |_| 220.0), true), 0, "a steady note keeps nothing");
    }

    #[test]
    fn auto_range_lets_a_real_octave_leap_through_quickly_both_ways() {
        for (from, to) in [(220.0, 440.0), (440.0, 220.0), (220.0, 110.0), (110.0, 220.0)] {
            let mut sig = voice(1.5, 0.2, |_| from);
            sig.extend(voice(1.0, 0.2, |_| to));
            let fr = frames_range(&sig, true);
            let at = fr[150..].iter().position(|f| voiced(f) && (f.hz() / to - 1.0).abs() < 0.03).unwrap_or(999);
            assert!(at <= 12, "{from} -> {to} Hz: arrived after {at} readings");
        }
    }

    #[test]
    fn an_octave_jump_in_a_signal_leaves_a_gap_not_a_glide() {
        let mut sig = voice(0.5, 0.2, |_| 220.0);
        sig.extend(voice(0.5, 0.2, |_| 440.0));
        let fr = frames(&sig);
        let line: Vec<f32> = fr.iter().filter(|f| voiced(f)).map(|f| f.hz()).collect();
        assert!(line.iter().all(|h| (h / 220.0 - 1.0).abs() < 0.02 || (h / 440.0 - 1.0).abs() < 0.02), "nothing between the two pitches: {:?}", line.iter().filter(|h| (**h - 220.0).abs() > 5.0 && (**h - 440.0).abs() > 10.0).collect::<Vec<_>>());
        assert!(line.windows(2).filter(|w| (w[1] / w[0] - 1.0).abs() > 0.3).count() <= 1, "one jump at most");
        assert!(fr[56..].iter().any(|f| voiced(f) && (f.hz() / 440.0 - 1.0).abs() < 0.02), "the new pitch is there");
    }
}

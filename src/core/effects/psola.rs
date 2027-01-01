//! Autotune on the real voice: the voiced parts are re-pitched with TD-PSOLA (pitch-synchronous overlap-add), so the
//! formants stay where they were (no chipmunk); unvoiced parts (s, t, breath) and silence are not touched.
//! The pitch comes from the Notes detector (`instrument::pitch`). Each voiced run gets pitch marks (one per period, found by
//! waveform similarity, so they follow the real period and not the detector's coarse reading); a grain of two periods around
//! each mark is windowed and laid down again at the new period. Where each frame should land is the nearest note of the key
//! guessed from the take, reached at a retune speed (`Pitch::shifts`).

use crate::core::{
    instrument::pitch::{Detector, Frame, CLARITY, HOP_MS},
    task::TaskCtl,
    Result,
};
use std::f32::consts::PI;

/// The detector's readings describe the window that ended this long ago (s).
pub const LAG: f32 = 0.012;
/// Gaps of up to this many frames inside a voiced run are bridged; runs shorter than `MIN_RUN` frames are not voiced.
const BRIDGE: usize = 3;
const MIN_RUN: usize = 5;
/// The major scale; a minor key is the same notes from its relative major.
const MAJOR: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];
/// The waveform of a period must look at least this much (correlation) like the one before for the voice to count as periodic there.
pub(super) const MARK_SCORE: f32 = 0.35;
/// How much farther (semitones) a note outside the key counts.
const OFF_KEY: f32 = 0.25;
/// Least total window weight a synthesised sample is divided by.
pub(super) const FLOOR: f32 = 0.5;
/// A note is left for another one only when the voice is this many semitones nearer to the other (no flutter on a boundary).
const HYSTERESIS: f32 = 0.3;

/// What the detector heard in a take (mono), cleaned.
pub struct Pitch {
    pub frames: Vec<Frame>,
    /// Pitch of each frame as a MIDI number; `None` = not voiced.
    pub midi: Vec<Option<f32>>,
    pub hop: usize,
    pub rate: u32,
}

impl Pitch {
    pub fn analyse(voice: &[f32], rate: u32, ctl: &TaskCtl) -> Result<Pitch> {
        let mut det = Detector::new(rate);
        det.range = true;
        let hop = (rate * HOP_MS / 1000).max(1) as usize;
        let mut frames: Vec<Frame> = Vec::with_capacity(voice.len() / hop + 1);
        for chunk in voice.chunks(1 << 16) {
            ctl.check()?;
            det.push(chunk, |f| frames.push(f));
        }
        let mut midi: Vec<Option<f32>> = frames.iter().map(|f| (f.hz10 > 0 && f.clarity() >= CLARITY).then(|| 69.0 + 12.0 * (f.hz() / 440.0).log2())).collect();
        bridge(&mut midi);
        Ok(Pitch { frames, midi, hop, rate })
    }

    /// Where sample `n` is on the frames' axis: frame k describes the window that ended at (k+1) hops, its middle `LAG` earlier.
    pub fn pos(&self, n: f32) -> f32 {
        ((n + LAG * self.rate as f32) / self.hop as f32 - 1.0).clamp(0.0, self.frames.len().saturating_sub(1) as f32)
    }

    /// `v` (one value per frame) at sample `n`, linear between frames.
    pub fn lerp(&self, v: &[f32], n: f32) -> f32 {
        let q = self.pos(n);
        let (k, f) = (q as usize, q.fract());
        let next = (k + 1).min(v.len().saturating_sub(1));
        v.get(k).map_or(0.0, |a| a + (v[next] - a) * f)
    }

    /// The voiced runs: first and last frame of each.
    pub fn runs(&self) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut k = 0;
        while k < self.midi.len() {
            if self.midi[k].is_none() {
                k += 1;
                continue;
            }
            let k0 = k;
            while k < self.midi.len() && self.midi[k].is_some() {
                k += 1;
            }
            out.push((k0, k - 1));
        }
        out
    }

    /// The tonic of the major scale (0 = C) that best fits the take's pitches: Krumhansl-Schmuckler on the note counts; a minor key gives its relative major.
    pub fn tonic(&self) -> usize {
        tonic_of(&self.classes())
    }

    /// How many frames are sung on each pitch class (0 = C).
    pub fn classes(&self) -> [f32; 12] {
        let mut h = [0.0f32; 12];
        self.midi.iter().flatten().for_each(|m| h[(m.round() as i32).rem_euclid(12) as usize] += 1.0);
        h
    }

    /// The note (MIDI) each frame is sung at: the nearest semitone, a note outside the major scale on `tonic` counting `OFF_KEY`
    /// semitones farther (the key is only a guess: a sustained chromatic note stays, a wobble between two scale notes does not).
    /// It is kept until the voice is clearly nearer another.
    pub fn notes(&self, tonic: usize) -> Vec<Option<f32>> {
        let mut notes = Notes::default();
        self.midi.iter().map(|m| notes.step(*m, Some(tonic))).collect()
    }

    /// Semitones to move each frame to reach `goal` (a MIDI note per frame), approached with time constant `tau_ms`
    /// (a few ms: the pitch jumps to the note; 100 ms: it glides and keeps part of the voice's own movement). 0 where not voiced.
    #[cfg(test)]
    pub fn shifts(&self, goal: &[Option<f32>], tau_ms: f32) -> Vec<f32> {
        self.shifts_by(goal, tau_ms, 1.0)
    }

    /// `shifts` that goes only `strength` (0..1) of the way to the note: below 1 the voice keeps part of its own error.
    pub fn shifts_by(&self, goal: &[Option<f32>], tau_ms: f32, strength: f32) -> Vec<f32> {
        let mut r = Retune::new(tau_ms, strength, HOP_MS as f32);
        self.midi.iter().zip(goal).map(|(m, g)| r.step(*m, *g)).collect()
    }
}

/// The tonic of the major scale (0 = C) that best fits a histogram of pitch classes (Krumhansl-Schmuckler); a minor key gives its relative major.
pub fn tonic_of(h: &[f32; 12]) -> usize {
    const MAJ: [f32; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
    const MIN: [f32; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];
    let corr = |p: &[f32; 12], t: usize| {
        let (mh, mp) = (h.iter().sum::<f32>() / 12.0, p.iter().sum::<f32>() / 12.0);
        let (mut num, mut dh, mut dp) = (0.0, 0.0, 0.0);
        for i in 0..12 {
            let (a, b) = (h[(t + i) % 12] - mh, p[i] - mp);
            (num, dh, dp) = (num + a * b, dh + a * a, dp + b * b);
        }
        if dh * dp > 0.0 { num / (dh * dp).sqrt() } else { 0.0 }
    };
    let mut best = (f32::MIN, 0);
    for t in 0..12 {
        for (p, tonic) in [(&MAJ, t), (&MIN, (t + 3) % 12)] {
            let c = corr(p, t);
            if c > best.0 {
                best = (c, tonic);
            }
        }
    }
    best.1
}

/// Picks the note (MIDI) a pitch is sung at, one reading after the other: the nearest semitone, a note outside the major scale on
/// `tonic` counting `OFF_KEY` semitones farther (the key is only a guess), kept until the voice is clearly nearer another.
/// `tonic` `None` = no key known yet: every semitone counts the same.
#[derive(Default)]
pub struct Notes {
    cur: Option<i32>,
}

impl Notes {
    pub fn step(&mut self, m: Option<f32>, tonic: Option<usize>) -> Option<f32> {
        let cost = |m: f32, n: i32| (m - n as f32).abs() + if tonic.is_none_or(|t| MAJOR.contains(&(n - t as i32).rem_euclid(12))) { 0.0 } else { OFF_KEY };
        let near = |m: f32| (m.round() as i32 - 2..=m.round() as i32 + 2).min_by(|a, b| cost(m, *a).total_cmp(&cost(m, *b))).unwrap_or(0);
        self.cur = m.map(|m| {
            let cand = near(m);
            match self.cur {
                Some(c) if c == cand || cost(m, c) - cost(m, cand) <= HYSTERESIS => c,
                _ => cand,
            }
        });
        self.cur.map(|n| n as f32)
    }
}

/// Semitones to move the voice to reach its note, one reading after the other (see `Pitch::shifts_by`): a one-pole approach with time
/// constant `tau_ms`, going `strength` (0..1) of the way; 0 where there is no pitch.
pub struct Retune {
    a: f32,
    strength: f32,
    s: f32,
}

impl Retune {
    /// The same state with a new retune speed and strength (a knob moved while singing).
    pub fn tune(&mut self, tau_ms: f32, strength: f32, hop_ms: f32) {
        (self.a, self.strength) = (1.0 - (-hop_ms / tau_ms.max(0.1)).exp(), strength);
    }

    /// `hop_ms`: the time between two readings.
    pub fn new(tau_ms: f32, strength: f32, hop_ms: f32) -> Retune {
        Retune { a: 1.0 - (-hop_ms / tau_ms.max(0.1)).exp(), strength, s: 0.0 }
    }

    pub fn step(&mut self, m: Option<f32>, goal: Option<f32>) -> f32 {
        match (m, goal) {
            (Some(m), Some(g)) => {
                self.s += self.a * (self.strength * (g - m) - self.s);
            }
            _ => self.s = 0.0,
        }
        self.s
    }
}

/// Short gaps between two voiced frames take a pitch in between; voiced runs too short to be a sung note are dropped.
fn bridge(midi: &mut [Option<f32>]) {
    let mut k = 0;
    while k < midi.len() {
        if midi[k].is_some() {
            k += 1;
            continue;
        }
        let g0 = k;
        while k < midi.len() && midi[k].is_none() {
            k += 1;
        }
        if g0 > 0 && k < midi.len() && k - g0 <= BRIDGE {
            let (a, b) = (midi[g0 - 1].unwrap_or(0.0), midi[k].unwrap_or(0.0));
            let steps = (k - g0 + 1) as f32;
            for (s, m) in midi[g0..k].iter_mut().enumerate() {
                *m = Some(a + (b - a) * (s + 1) as f32 / steps);
            }
        }
    }
    let mut k = 0;
    while k < midi.len() {
        if midi[k].is_none() {
            k += 1;
            continue;
        }
        let k0 = k;
        while k < midi.len() && midi[k].is_some() {
            k += 1;
        }
        if k - k0 < MIN_RUN {
            midi[k0..k].iter_mut().for_each(|m| *m = None);
        }
    }
}

/// Semitones from the sung pitch `m` up to the note a 3rd and a 5th above it (scale steps) in the major scale on `tonic`.
pub fn harmony_offsets(m: f32, tonic: usize) -> (f32, f32) {
    let rel = m - tonic as f32;
    let oct = (rel / 12.0).floor() as i32;
    let pc = rel - 12.0 * oct as f32;
    // Nearest scale step (the 7 steps and the next octave's first).
    let (deg, _) = (0..8).map(|d| (d, (pc - (MAJOR[d % 7] + 12 * (d / 7) as i32) as f32).abs())).fold((0, f32::MAX), |a, b| if b.1 < a.1 { b } else { a });
    let at = |d: i32| MAJOR[d.rem_euclid(7) as usize] + 12 * d.div_euclid(7);
    let here = at(deg as i32);
    ((at(deg as i32 + 2) - here) as f32, (at(deg as i32 + 4) - here) as f32)
}

/// One voiced run with its pitch marks (sample positions, one per period).
pub struct Voiced {
    pub marks: Vec<usize>,
}

/// The pitch marks of every voiced run of `x`.
pub fn find_voiced(x: &[f32], p: &Pitch, ctl: &TaskCtl) -> Result<Vec<Voiced>> {
    let fs = p.rate as f32;
    let lag = LAG * fs;
    let mut out = Vec::new();
    for (k0, k1) in p.runs() {
        ctl.check()?;
        let a = (((k0 + 1) * p.hop) as f32 - lag - p.hop as f32 / 2.0).max(0.0) as usize;
        let b = ((((k1 + 1) * p.hop) as f32 - lag + p.hop as f32 / 2.0) as usize).min(x.len());
        let period = |n: usize| {
            let k = (p.pos(n as f32).round() as usize).clamp(k0, k1);
            fs / (440.0 * ((p.midi[k].unwrap_or(60.0) - 69.0) / 12.0).exp2())
        };
        out.extend(marks(x, a, b, period).into_iter().map(|marks| Voiced { marks }));
    }
    Ok(out)
}

/// Marks in `a..b`: the first on the highest peak of the first period, each next one where the waveform around it looks most
/// like the waveform around the one before, within 15 % of the period the detector gave. Where nothing looks like it any more
/// (breath, a consonant the detector took for a pitch) the piece ends: it is left as it was. Pieces of 3 marks or more.
fn marks(x: &[f32], a: usize, b: usize, period: impl Fn(usize) -> f32) -> Vec<Vec<usize>> {
    let at = |i: isize| if i >= 0 && (i as usize) < x.len() { x[i as usize] } else { 0.0 };
    let mut pieces = Vec::new();
    let mut from = a;
    loop {
        let t0 = period(from).round() as usize;
        if t0 < 8 || b < from + 3 * t0 {
            break;
        }
        let mut p = (from..from + t0).max_by(|&i, &j| x[i].total_cmp(&x[j])).unwrap_or(from);
        let mut out = vec![p];
        loop {
            let t = period(p);
            let half = (t / 2.0) as isize;
            let step = ((2 * half) / 48).max(1) as usize;
            let (lo, hi) = (p + (0.85 * t) as usize, p + (1.15 * t).ceil() as usize);
            if hi + half as usize >= b {
                from = b;
                break;
            }
            let aa: f32 = (-half..half).step_by(step).map(|i| at(p as isize + i).powi(2)).sum();
            let mut best = (f32::MIN, lo);
            for c in lo..=hi {
                let (mut ab, mut bb) = (0.0f32, 0.0f32);
                for i in (-half..half).step_by(step) {
                    let (u, v) = (at(p as isize + i), at(c as isize + i));
                    ab += u * v;
                    bb += v * v;
                }
                let score = ab / (aa * bb + 1e-12).sqrt();
                if score > best.0 {
                    best = (score, c);
                }
            }
            if best.0 < MARK_SCORE {
                from = p + t as usize;
                break;
            }
            p = best.1;
            out.push(p);
        }
        if out.len() >= 3 {
            pieces.push(out);
        }
        if from >= b {
            break;
        }
    }
    pieces
}

/// The voiced runs of `x` re-pitched by `shift` (semitones per frame). `wet` holds the new sound over the runs (nothing elsewhere)
/// and `cover` how much of it replaces the original there: 1 inside a run, fading in and out over a period at its ends.
pub struct Psola {
    pub wet: Vec<f32>,
    pub cover: Vec<f32>,
}

///
/// `formant`: the voice's own colour (its formants) is moved by this factor without the note: each grain is read that much faster.
pub fn shift(x: &[f32], voiced: &[Voiced], p: &Pitch, shift: &[f32], formant: f32, ctl: &TaskCtl) -> Result<Psola> {
    let n = x.len();
    let (mut wet, mut weight) = (vec![0.0f32; n], vec![0.0f32; n]);
    for v in voiced {
        ctl.check()?;
        let m = &v.marks;
        // The spacing of the marks after and before mark j.
        let last = m.len() - 1;
        let fwd = |j: usize| (if j < last { m[j + 1] - m[j] } else { m[j] - m[j - 1] }).max(8) as f32;
        let back = |j: usize| (if j > 0 { m[j] - m[j - 1] } else { m[1] - m[0] }).max(8) as f32;
        let end = *m.last().unwrap_or(&0) as f32;
        let (mut t, mut j) = (m[0] as f32, 0usize);
        while t <= end {
            while j + 1 < m.len() && (m[j + 1] as f32 - t).abs() < (m[j] as f32 - t).abs() {
                j += 1;
            }
            let ratio = (p.lerp(shift, t) / 12.0).exp2();
            let (h, l) = (fwd(j), fwd(j).max(back(j)));
            // Two periods of the voice, however fast they are read.
            let li = (l / formant).round() as isize;
            let (src, dst) = (m[j] as isize, t.round() as isize);
            for i in -li..=li {
                let at = i as f32 * formant;
                let (s, d) = (src + at.floor() as isize, dst + i);
                if s < 0 || d < 0 || s as usize >= n || d as usize >= n {
                    continue;
                }
                let w = 0.5 + 0.5 * (PI * i as f32 / li as f32).cos();
                let (a, f) = (x[s as usize], at - at.floor());
                wet[d as usize] += w * if f == 0.0 { a } else { a + (x.get(s as usize + 1).unwrap_or(&0.0) - a) * f };
                weight[d as usize] += w;
            }
            // With no shift the next grain lands on the next mark: the sound comes back as it was.
            t += h / ratio;
        }
    }
    // Grains that overlap more than once are divided out; where they leave gaps (a lower pitch) the sound is only made up for
    // up to twice, and the original fades out over the rest.
    for (w, c) in wet.iter_mut().zip(weight.iter_mut()) {
        *w /= c.max(FLOOR);
        *c = (*c / FLOOR).min(1.0);
    }
    Ok(Psola { wet, cover: weight })
}

impl Psola {
    /// Nothing of the original shows in the holes between grains: a voice moved far down is only its grains. It comes back over the last
    /// period of each run.
    pub fn closed(mut self, voiced: &[Voiced]) -> Psola {
        for m in voiced.iter().map(|v| &v.marks) {
            let end = m[m.len() - 1];
            let last = (end - m[m.len() - 2]).max(1) as f32;
            for i in m[0]..end {
                self.cover[i] = self.cover[i].max(((end - i) as f32 / last).min(1.0));
            }
        }
        self
    }

    /// The original with its voiced runs replaced.
    pub fn into_tuned(self, x: &[f32]) -> Vec<f32> {
        x.iter().zip(self.wet.iter().zip(&self.cover)).map(|(d, (w, c))| d * (1.0 - c) + w).collect()
    }
}

#[cfg(test)]
#[path = "psola_tests.rs"]
mod tests;

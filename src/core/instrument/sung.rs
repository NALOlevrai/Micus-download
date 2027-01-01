//! From a sung voice to notes. `Singer` turns pitch readings (one per 10 ms) into note events, the same
//! way live (to play them at once) and offline (`derive`: a voice take's notes, again whenever Tune moves).
//!
//! Tune 0..100 is how much the singing is corrected: 0 = as sung (glides and wobbles kept, one note per
//! phrase), 100 = notes held perfectly (each one flat on its semitone from its first reading, nothing under ~100 ms). Above 0 the
//! line stays connected: going on to another semitone is a `Move` (the same voice slides there, no new
//! attack); a new note only starts after a silence, a leap of more than a fifth, or when the voice clearly
//! attacks again. A note's key is decided when the voice has landed (not on the first reading), so a scoop
//! into a note is heard as a scoop, never as a wrong note, and a glide is one slide, not a staircase.

use super::{pitch::Frame, Bend, Note};
use std::sync::Arc;

/// The four voice options a take is made with (`ON`: what a take is made with now; Bright voice is off, only an old take has it). `default()` is all off: how Micus 0.2.13 behaved, what a take made before them has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct VoiceOpts {
    /// A consonant or a dropout under 60 ms does not end the note.
    pub gaps: bool,
    /// The level gate is set from the room's noise when the mic turns on (live only: the readings carry its effect).
    pub threshold: bool,
    /// A louder voice also opens the filter (no longer offered: an old take keeps it).
    pub bright: bool,
    /// The octave the voice sits in wins when the detector hesitates between two (in the readings).
    pub range: bool,
}

impl VoiceOpts {
    pub const ON: VoiceOpts = VoiceOpts { gaps: true, threshold: true, bright: false, range: true };

    pub fn bits(self) -> u8 {
        self.gaps as u8 | (self.threshold as u8) << 1 | (self.bright as u8) << 2 | (self.range as u8) << 3
    }

    pub fn from_bits(b: u8) -> VoiceOpts {
        VoiceOpts { gaps: b & 1 != 0, threshold: b & 2 != 0, bright: b & 4 != 0, range: b & 8 != 0 }
    }
}

/// The readings a voice take keeps, and how its notes were made from them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceSrc {
    pub frames: Vec<Frame>,
    /// Tune, 0..=100 (a song or take from before it holds its old Snap here).
    pub tune: u8,
    /// Octaves added to the sung pitch (the strip's "Oct": 4 plays the voice as sung).
    pub octave: i8,
    /// The options the take was made with: its notes are derived with them again.
    pub opts: VoiceOpts,
    /// The notes it may land on, one bit per semitone above C (0: all of them).
    pub scale: u16,
}

use super::pitch::CLARITY;
/// Unvoiced readings in a row that end a note (30 ms: a consonant does not cut it), and with `VoiceOpts::gaps` 60 ms, up to 100 ms at Tune 100.
const LOST: u8 = 3;
const BRIDGE: u8 = 6;
/// A reading's time in the take is this many readings earlier than its place in the stream: the
/// first one comes two hops after the sound began.
const LEAD: u64 = 2;
/// Tune above 0: semitones the voice must be away from the note's key before it can step to the next semitone.
const BAND: f32 = 0.7;
/// Readings a note's deviation takes to ease from the raw voice to `1 - tune` once the voice has landed.
const RAMP: f32 = 6.0;
/// A move bigger than this many semitones is a new note, and so is a level this many times the quietest
/// of the last readings (the voice attacked again).
const LEAP: i32 = 8;
const REATTACK: f32 = 2.0;
/// Tune 0: how far (semitones) the voice may drift from the key before it is a new note.
const SPLIT: f32 = 7.0;

/// Milliseconds a slide to the next semitone takes: 60 at Tune 1, 30 at Tune 100.
pub fn glide_ms(tune: u8) -> u8 {
    (60.0 - 30.0 * tune.min(100) as f32 / 100.0).round() as u8
}

/// Loudness 0..1 from a reading's level: -45 dB is nothing, -20 dB is full.
pub fn loudness(level: f32) -> f32 {
    ((20.0 * level.max(1e-6).log10() + 45.0) / 25.0).clamp(0.0, 1.0)
}

/// How loud the synth plays a sung note whose loudness is `loud` (0..1), normal singing (about -28 dB, loudness 0.7) is
/// as loud as a keyboard key, louder singing is louder, softer softer (measured in `voice_level_tests`).
pub fn voice_gain(loud: f32) -> f32 {
    0.5 + 0.7 * loud.clamp(0.0, 1.0)
}

/// The loudness a note's velocity was made from (the inverse of what `Singer` sets).
pub fn loudness_of(velocity: u8) -> f32 {
    ((velocity as f32 - 40.0) / 87.0).clamp(0.0, 1.0)
}

/// The note of `scale` (see `VoiceSrc`) nearest to `pitch`.
fn nearest(pitch: f32, scale: u16) -> i32 {
    let n = pitch.round() as i32;
    let off = |k: &i32| (pitch - *k as f32).abs();
    (n - 6..=n + 6).filter(|k| scale >> k.rem_euclid(12) & 1 != 0).min_by(|a, b| off(a).total_cmp(&off(b))).unwrap_or(n)
}

/// MIDI pitch (fractional) of `hz`.
pub fn midi(hz: f32) -> f32 {
    69.0 + 12.0 * (hz / 440.0).log2()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ev {
    /// A note starts on `key` with the pitch `cents` away from it. `i`: the reading's number.
    On { i: u64, key: i32, velocity: u8, cents: i16 },
    Bend { i: u64, cents: i16 },
    /// The same note goes on at the semitone `key` (no new attack), `cents` away from it, sliding over `ms`.
    Move { i: u64, key: i32, cents: i16, ms: u8 },
    /// The note ended at reading `i`.
    Off { i: u64 },
}

#[derive(Default)]
pub struct Singer {
    key: Option<i32>,
    /// The last seven pitches heard (MIDI), newest last.
    hist: [f32; 7],
    heard: usize,
    /// The note's first reading, and the reading its key was settled on (`None`: the key still follows the voice).
    started: u64,
    settled_at: Option<u64>,
    /// The semitone the voice has been sitting on away from the key, and for how many readings.
    cand: Option<(i32, u8)>,
    lost: u8,
    last_voiced: u64,
    cents: i16,
    /// The levels of the last readings of the note, to tell a new attack.
    levels: [f32; 8],
    /// The smoothed pitch of the last four readings (is the voice still?).
    ps: [f32; 4],
    /// The key the note just moved away from, and the readings since.
    left: Option<i32>,
    since: u8,
    pub opts: VoiceOpts,
    pub scale: u16,
    /// Notes `gaps` kept alive so far (the mic view flashes on each).
    pub saved: u32,
}

impl Singer {
    pub fn playing(&self) -> bool {
        self.key.is_some()
    }

    /// The pitch being played, in MIDI semitones (key plus bend).
    pub fn heard(&self) -> Option<f32> {
        self.key.map(|k| k as f32 + self.cents as f32 / 100.0)
    }

    /// Median of the last `3 + 2 * tune` readings (30 to 50 ms).
    fn smoothed(&self, k: f32) -> f32 {
        let w = ((3.0 + 2.0 * k).round() as usize).min(self.heard).max(1);
        let mut v = self.hist[7 - w..].to_vec();
        v.sort_by(f32::total_cmp);
        if v.len() == 2 { (v[0] + v[1]) / 2.0 } else { v[v.len() / 2] }
    }

    /// Reading number `i`. `tune` 0..=100.
    ///
    /// Tune 0 is the voice as sung. Above it a note starts on the first reading's semitone but plays the raw
    /// voice while it settles (until it has been still for a moment); then the key is the semitone it landed on and
    /// the deviation eases from the voice to `1 - tune`. On a held note a step needs the voice still, away from the key
    /// for a while; a glide away from the key goes back to settling, so a slide is one move, not a staircase.
    pub fn step(&mut self, i: u64, f: Frame, tune: u8, mut out: impl FnMut(Ev)) {
        let k = tune.min(100) as f32 / 100.0;
        if f.hz10 == 0 || f.clarity() < CLARITY {
            if self.key.is_some() {
                self.lost += 1;
                if self.lost >= if self.opts.gaps { BRIDGE + (4.0 * k) as u8 } else { LOST } {
                    self.key = None;
                    out(Ev::Off { i: self.last_voiced + 1 });
                }
            }
            return;
        }
        // The voice came back from a hole that would have ended the note without `gaps`.
        if self.opts.gaps && self.key.is_some() && self.lost >= LOST {
            self.saved += 1;
        }
        self.lost = 0;
        self.last_voiced = i;
        self.hist.rotate_left(1);
        self.hist[6] = midi(f.hz());
        self.heard += 1;
        let level = f.level();
        let velocity = (40.0 + 87.0 * loudness(level)) as u8;
        let cents_of = |p: f32, key: i32, scale: f32| ((p - key as f32) * 100.0 * scale).round().clamp(-1200.0, 1200.0) as i16;
        // Above Tune 50 a note is flat on its semitone as soon as the voice has settled there: none of it at 50, all of it at 100. Until then
        // the raw voice plays (its first reading is often the wrong semitone).
        let at_once = (2.0 * k - 1.0).max(0.0);
        let start = 1.0 - at_once;
        let Some(key) = self.key else {
            self.heard = 1;
            let m = self.hist[6];
            let key = nearest(m, self.scale);
            (self.key, self.started, self.settled_at, self.cand, self.left, self.since, self.levels, self.ps) = (Some(key), i, None, None, None, 0, [level; 8], [m; 4]);
            self.cents = cents_of(m, key, 1.0);
            out(Ev::On { i, key, velocity, cents: self.cents });
            return;
        };
        let p = self.smoothed(k);
        self.ps.rotate_left(1);
        self.ps[3] = p;
        let moving = (p - self.ps[0]).abs() > 0.3; // more than 10 semitones a second
        let quietest = self.levels.iter().copied().fold(f32::MAX, f32::min);
        self.levels.rotate_left(1);
        self.levels[7] = level;
        self.since = self.since.saturating_add(1);
        let target = nearest(p, self.scale);
        let away = (p - key as f32).abs();
        // The same at any distance between two notes of the scale: `BAND` for a semitone.
        let far = away - (p - target as f32).abs() > 2.0 * BAND - 1.0;
        let kk = (2.0 * k).min(1.0);
        let dwell = (3.0 + 7.0 * kk).round() as u8; // 30..100 ms away from the key, voice still, before a step counts
        let mut new_key = None;
        if k == 0.0 {
            if away > SPLIT {
                let c = match self.cand { Some((t, n)) if t == target => n + 1, _ => 1 };
                self.cand = Some((target, c));
                new_key = (c >= 3).then_some(target);
            } else {
                self.cand = None;
            }
        } else if self.settled_at.is_none() {
            // Settling: the pitch is the raw voice, the key waits until the voice is still.
            if i - self.started >= (3.0 + 5.0 * kk).round() as u64 && !moving {
                self.settled_at = Some(i);
                new_key = (target != key).then_some(target);
            }
        } else if far && moving {
            // The voice leaves the note in a glide: follow it raw, decide when it lands.
            (self.started, self.settled_at, self.cand) = (i, None, None);
        } else if far {
            let need = if self.left == Some(target) && self.since < 16 { dwell + 5 } else { dwell };
            let c = match self.cand { Some((t, n)) if t == target => n + 1, _ => 1 };
            self.cand = Some((target, c));
            new_key = (c >= need).then_some(target);
        } else {
            self.cand = None;
        }
        if let Some(t) = new_key {
            (self.key, self.cand) = (Some(t), None);
            if k > 0.0 && (t - key).abs() <= LEAP && level < REATTACK * quietest {
                // A step on a held note eases in again from the voice.
                (self.settled_at, self.left, self.since) = (Some(i), Some(key), 0);
                self.cents = cents_of(p, t, start);
                out(Ev::Move { i, key: t, cents: self.cents, ms: glide_ms(tune) });
            } else {
                // A new note: the old one stops a reading earlier above Tune 0, so the two are not taken for one slid note.
                (self.started, self.settled_at, self.left, self.since, self.levels) = (i, None, None, 0, [level; 8]);
                self.cents = cents_of(p, t, 1.0);
                out(Ev::Off { i: if k > 0.0 { i.saturating_sub(1) } else { i } });
                out(Ev::On { i, key: t, velocity, cents: self.cents });
            }
            return;
        }
        let scale = self.settled_at.map_or(1.0, |s| start - (k - at_once) * ((i - s) as f32 / RAMP).min(1.0));
        let cents = cents_of(p, key, scale);
        if cents != self.cents {
            self.cents = cents;
            out(Ev::Bend { i, cents });
        }
    }

    /// What `Off` the open note gets when the readings stop.
    pub fn end(&mut self, out: impl FnOnce(Ev)) {
        if self.key.take().is_some() {
            out(Ev::Off { i: self.last_voiced + 1 });
        }
    }
}

struct Raw {
    start: u64,
    end: u64,
    key: i32,
    velocity: u8,
    /// (reading, cents)
    pts: Vec<(u64, i16)>,
}

/// The notes of a voice take, with positions in frames at `rate`.
///
/// The same Singer as live, then what only a take can do because it sees the whole voice: a boundary between two
/// touching notes moves back to where the voice got nearer the new key, a note too short to hear goes into its longer
/// touching neighbour, close notes on one key join, and the pitch is read off the voice along each note.
pub fn derive(v: &VoiceSrc, rate: u32) -> Vec<Note> {
    let mut raw: Vec<Raw> = Vec::new();
    let mut singer = Singer { opts: v.opts, scale: v.scale, ..Singer::default() };
    let apply = |e: Ev, raw: &mut Vec<Raw>| match e {
        Ev::On { i, key, velocity, cents } => raw.push(Raw { start: i, end: i + 1, key, velocity, pts: vec![(i, cents)] }),
        Ev::Bend { i, cents } => {
            if let Some(r) = raw.last_mut() {
                r.pts.push((i, cents));
            }
        }
        Ev::Move { i, key, cents, .. } => {
            // The next note starts where this one ends: render slides from one to the other.
            let next = raw.last_mut().map(|r| {
                r.end = i.max(r.start + 1);
                Raw { start: r.end, end: r.end + 1, key, velocity: r.velocity, pts: vec![(r.end, cents)] }
            });
            raw.extend(next);
        }
        Ev::Off { i } => {
            if let Some(r) = raw.last_mut() {
                r.end = i.max(r.start + 1);
            }
        }
    };
    for (i, f) in v.frames.iter().enumerate() {
        let mut evs = Vec::new();
        singer.step(i as u64, *f, v.tune, |e| evs.push(e));
        evs.into_iter().for_each(|e| apply(e, &mut raw));
    }
    let mut tail = None;
    singer.end(|e| tail = Some(e));
    tail.into_iter().for_each(|e| apply(e, &mut raw));

    let k = v.tune.min(100) as f32 / 100.0;
    if k > 0.0 {
        let pitch = |j: u64| v.frames.get(j as usize).filter(|f| f.hz10 > 0 && f.clarity() >= CLARITY).map(|f| midi(f.hz()));
        for j in 1..raw.len() {
            if raw[j - 1].end != raw[j].start {
                continue;
            }
            let (a, b) = (raw[j - 1].key as f32, raw[j].key as f32);
            let mut x = raw[j].start;
            while x > raw[j - 1].start + 1 && pitch(x - 1).is_some_and(|p| (p - b).abs() < (p - a).abs()) {
                x -= 1;
            }
            (raw[j - 1].end, raw[j].start) = (x, x);
        }
        // The shortest note under 40..100 ms that touches another goes into the longer one of its neighbours.
        let min_len = (4.0 + 6.0 * k).round() as u64;
        let touches = |raw: &[Raw], j: usize| (j > 0 && raw[j - 1].end == raw[j].start, j + 1 < raw.len() && raw[j].end == raw[j + 1].start);
        while let Some(j) = (0..raw.len()).filter(|&j| raw[j].end - raw[j].start < min_len && touches(&raw, j) != (false, false)).min_by_key(|&j| raw[j].end - raw[j].start) {
            let (prev, next) = touches(&raw, j);
            let into_next = next && (!prev || raw[j + 1].end - raw[j + 1].start >= raw[j - 1].end - raw[j - 1].start);
            let r = raw.remove(j);
            if into_next {
                raw[j].start = r.start;
            } else {
                raw[j - 1].end = r.end;
            }
        }
        // What is left under half of that is alone (a stray reading, a breath): not a note.
        raw.retain(|r| r.end - r.start >= min_len / 2);
    }
    let gap = (8.0 * k).round() as u64;
    let mut merged: Vec<Raw> = Vec::new();
    for r in raw {
        match merged.last_mut() {
            Some(a) if a.key == r.key && r.start.saturating_sub(a.end) <= gap => {
                a.end = r.end;
                a.pts.extend(r.pts);
            }
            _ => merged.push(r),
        }
    }
    if k > 0.0 {
        // The pitch along a note: the voice's deviation from the key, scaled by `1 - tune` (a hole keeps the last one).
        for r in &mut merged {
            let mut last = 0i16;
            r.pts = (r.start..r.end)
                .map(|j| {
                    let near: Vec<f32> = (j.saturating_sub(1)..=j + 1).filter_map(|j| v.frames.get(j as usize)).filter(|f| f.hz10 > 0 && f.clarity() >= CLARITY).map(|f| midi(f.hz())).collect();
                    if !near.is_empty() {
                        let mut s = near;
                        s.sort_by(f32::total_cmp);
                        last = ((s[s.len() / 2] - r.key as f32) * 100.0 * (1.0 - k)).round().clamp(-1200.0, 1200.0) as i16;
                    }
                    (j, last)
                })
                .collect();
        }
    }
    let at = |i: u64| i.saturating_sub(LEAD) * rate as u64 / 100;
    let shift = v.octave as i32 * 12;
    merged
        .into_iter()
        .map(|r| {
            let (start, end) = (at(r.start), at(r.end));
            let pts: Vec<(u32, i16)> = r.pts.iter().map(|&(i, c)| (at(i).saturating_sub(start) as u32, c)).collect();
            Note { start, len: end.saturating_sub(start).max(1), key: (r.key + shift).clamp(0, 127) as u8, velocity: r.velocity.clamp(1, 127), bend: Bend::from_points(&pts) }
        })
        .collect()
}

impl VoiceSrc {
    pub fn notes(&self, rate: u32) -> Vec<Note> {
        derive(self, rate)
    }

    /// The same readings with another Tune.
    pub fn with_tune(&self, tune: u8) -> Arc<VoiceSrc> {
        Arc::new(VoiceSrc { tune: tune.min(100), ..self.clone() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::instrument::pitch::tests::{frames, noise, voice, RATE};

    fn src(sig: &[f32], tune: u8) -> VoiceSrc {
        VoiceSrc { frames: frames(sig), tune, octave: 0, opts: Default::default(), scale: 0 }
    }

    /// Notes of `hz` Hz sung `secs` seconds each, with a 100 ms silence between.
    fn melody(parts: &[(f32, f32)], vibrato_cents: f32) -> Vec<f32> {
        let mut sig = vec![0.0; RATE as usize / 10];
        for &(hz, secs) in parts {
            sig.extend(voice(secs, 0.2, |t| hz * (vibrato_cents / 1200.0 * (std::f32::consts::TAU * 5.0 * t).sin()).exp2()));
            sig.extend(vec![0.0; RATE as usize / 10]);
        }
        sig
    }

    #[test]
    fn three_sung_notes_make_three_notes_on_the_right_keys() {
        let v = src(&melody(&[(261.63, 0.5), (329.63, 0.5), (392.0, 0.5)], 0.0), 70);
        let n = derive(&v, 48_000);
        assert_eq!(n.iter().map(|n| n.key).collect::<Vec<_>>(), [60, 64, 67]);
        for (n, want) in n.iter().zip([0.1, 0.7, 1.3]) {
            let got = n.start as f32 / 48_000.0;
            assert!((got - want).abs() < 0.04, "starts at {got} s, wanted {want}");
            assert!((n.len as f32 / 48_000.0 - 0.5).abs() < 0.08, "{} frames long", n.len);
        }
    }

    #[test]
    fn a_vibrato_note_is_one_flat_note_at_tune_100_and_keeps_its_bend_at_tune_0() {
        let sig = melody(&[(261.63, 1.0)], 40.0);
        let flat = derive(&src(&sig, 100), 48_000);
        assert_eq!(flat.len(), 1);
        assert_eq!(flat[0].bend, Bend::NONE, "flat on its semitone");
        let free = derive(&src(&sig, 0), 48_000);
        assert_eq!(free.len(), 1, "a wobble is not a new note");
        assert!(free[0].bend.points().iter().any(|p| p.1.abs() > 20), "the wobble is kept: {:?}", free[0].bend.points());
        assert!(free[0].bend.points().len() <= crate::core::instrument::BEND_POINTS);
    }

    #[test]
    fn a_slow_glide_is_one_bent_note_at_tune_0_and_steps_at_tune_100() {
        let sig = {
            let mut s = vec![0.0; RATE as usize / 10];
            s.extend(voice(1.0, 0.2, |t| 300.0 + 100.0 * t));
            s
        };
        let free = derive(&src(&sig, 0), 48_000);
        assert_eq!(free.len(), 1);
        assert!(free[0].bend.points().last().unwrap().1 > 300, "ends about 5 semitones up: {:?}", free[0].bend.points());
        let clean = derive(&src(&sig, 100), 48_000);
        assert!(clean.len() >= 4, "{} notes", clean.len());
        assert!(clean.iter().all(|n| n.bend == Bend::NONE));
    }

    #[test]
    fn silence_and_noise_give_no_note() {
        assert!(derive(&src(&vec![0.0; RATE as usize], 50), 48_000).is_empty());
        assert!(derive(&src(&noise(1.0, 0.3), 50), 48_000).is_empty());
    }

    #[test]
    fn tune_scales_the_wobble_inside_a_note_0_is_as_sung_100_is_flat_and_slides_between_notes_stay() {
        let sig = melody(&[(261.63, 1.0)], 40.0);
        let at = |tune: u8| derive(&src(&sig, tune), 48_000);
        let peak = |n: &[Note]| n[0].bend.points().iter().map(|p| p.1.abs()).max().unwrap_or(0);
        let (free, half, flat) = (at(0), at(50), at(100));
        assert_eq!((free.len(), half.len(), flat.len()), (1, 1, 1), "a wobble is never a new note");
        assert!(peak(&free) > 20, "as sung: {}", peak(&free));
        assert!(peak(&half) > 8 && (peak(&half) as f32) < peak(&free) as f32 * 0.7, "half: {} of {}", peak(&half), peak(&free));
        assert_eq!(flat[0].bend, Bend::NONE, "Tune 100: the note sits on its pitch, no bend");
        // Slides between two semitones still happen at 100: two notes that touch.
        let n = derive(&fake("..aaaaaaaaaaaaaabbbbbbbbbbbbbb..", 100), 48_000);
        assert_eq!(n.iter().map(|n| n.key).collect::<Vec<_>>(), [57, 58]);
        assert_eq!(n[0].start + n[0].len, n[1].start, "the slide keeps the notes joined");
        // Live: the wobble only bends the note while it eases in from the voice (the first readings), never after.
        let (mut last, mut s) = (0, Singer::default());
        for (i, f) in src(&sig, 0).frames.iter().enumerate() {
            s.step(i as u64, *f, 100, |e| if let Ev::Bend { i, .. } = e { last = i });
        }
        assert!(last < 30, "the last bend came at reading {last}");
    }

    /// Readings of notes sung as `(midi, readings)` (NAN = silence).
    fn line(parts: &[(f32, usize)]) -> Vec<Frame> {
        parts.iter().flat_map(|&(m, n)| std::iter::repeat_n(if m.is_nan() { Frame::new(0.0, 0.0, 0.0) } else { Frame::new(440.0 * ((m - 69.0) / 12.0).exp2(), 0.95, 0.1) }, n)).collect()
    }

    /// (new notes, slides, the key at the end of the sound) the live singer makes of `frames`.
    fn live_of(frames: &[Frame], tune: u8) -> (usize, usize, i32) {
        let (mut on, mut mv, mut key, mut s) = (0, 0, 0, Singer::default());
        for (i, f) in frames.iter().enumerate() {
            s.step(i as u64, *f, tune, |e| match e {
                Ev::On { key: k, .. } | Ev::Move { key: k, .. } => {
                    (on, mv, key) = (on + matches!(e, Ev::On { .. }) as usize, mv + matches!(e, Ev::Move { .. }) as usize, k)
                }
                _ => {}
            });
        }
        (on, mv, key)
    }

    #[test]
    fn a_scoop_into_a_note_is_one_note_on_the_key_it_lands_on() {
        // NALO's onset: a semitone high, falling into the note in 40 ms.
        let f = line(&[(f32::NAN, 5), (58.0, 1), (57.7, 1), (57.4, 1), (57.1, 1), (57.0, 40), (f32::NAN, 12)]);
        let take = derive(&VoiceSrc { frames: f.clone(), tune: 100, octave: 0, opts: Default::default(), scale: 0 }, 48_000);
        assert_eq!(take.iter().map(|n| n.key).collect::<Vec<_>>(), [57], "the take plays the note it landed on from its start");
        assert!(take[0].start < 48_000 * 7 / 100, "and starts where the scoop did: {}", take[0].start);
        let (on, mv, key) = live_of(&f, 100);
        assert_eq!((on, key), (1, 57), "live: one attack, the held note is the landing key ({mv} slides)");
        // At Tune 50 the scoop is heard as a scoop: the played pitch follows the voice, 0.6 semitone at most.
        let mut s = Singer::default();
        for (i, fr) in f.iter().enumerate() {
            s.step(i as u64, *fr, 50, |_| {});
            if let (Some(h), true) = (s.heard(), fr.hz10 > 0) {
                assert!((h - super::midi(fr.hz())).abs() < 0.6, "reading {i}: heard {h}, sung {}", super::midi(fr.hz()));
            }
        }
    }

    #[test]
    fn a_scale_keeps_the_sung_notes_on_its_own_live_and_in_a_take() {
        // C major; C, then a C# held a little high, D, and an F# a little low.
        let c_major = 0b1010_1011_0101;
        let f = line(&[(60.0, 40), (61.1, 40), (62.0, 40), (65.9, 40), (f32::NAN, 12)]);
        let keys = |tune, scale| derive(&VoiceSrc { frames: f.clone(), tune, octave: 0, opts: VoiceOpts::ON, scale }, 48_000).iter().map(|n| (n.key, n.bend.points().is_empty())).collect::<Vec<_>>();
        assert_eq!(keys(100, 0).iter().map(|k| k.0).collect::<Vec<_>>(), [60, 61, 62, 66], "all the notes");
        assert_eq!(keys(100, c_major), [(60, true), (62, true), (65, true)], "held flat on the notes of the scale");
        let mut s = Singer { scale: c_major, ..Singer::default() };
        for (i, fr) in f.iter().enumerate() {
            s.step(i as u64, *fr, 100, |e| if let Ev::On { key, .. } | Ev::Move { key, .. } = e {
                assert!([60, 62, 65].contains(&key), "live: {key} at {i}");
            });
        }
        // A voice wobbling between two notes of the scale stays on the first.
        let mut wobble = line(&[(60.0, 30)]);
        (0..10).for_each(|_| wobble.extend(line(&[(60.9, 12), (61.1, 12)])));
        let mut s = Singer { scale: c_major, ..Singer::default() };
        let mut moves = 0;
        wobble.iter().enumerate().for_each(|(i, fr)| s.step(i as u64, *fr, 100, |e| moves += matches!(e, Ev::Move { .. }) as u32));
        assert_eq!(moves, 0);
    }

    #[test]
    fn a_stray_reading_alone_in_silence_is_no_note_in_a_take_above_tune_0() {
        let f = line(&[(f32::NAN, 5), (57.0, 1), (f32::NAN, 20), (60.0, 30), (f32::NAN, 12)]);
        let at = |tune| derive(&VoiceSrc { frames: f.clone(), tune, octave: 0, opts: VoiceOpts::ON, scale: 0 }, 48_000).iter().map(|n| n.key).collect::<Vec<_>>();
        assert_eq!(at(70), [60]);
        assert_eq!(at(0), [57, 60], "as sung: every reading");
    }

    #[test]
    fn a_fast_glide_of_five_semitones_is_one_slide_not_five_notes() {
        // 57 to 62 in 150 ms (what NALO sings), then held.
        let mut parts = vec![(f32::NAN, 5), (57.0, 30)];
        parts.extend((1..=15).map(|k| (57.0 + k as f32 / 3.0, 1)));
        parts.extend([(62.0, 30), (f32::NAN, 12)]);
        let f = line(&parts);
        assert_eq!(live_of(&f, 100), (1, 1, 62), "live: one attack, one slide");
        let n = derive(&VoiceSrc { frames: f, tune: 100, octave: 0, opts: Default::default(), scale: 0 }, 48_000);
        assert_eq!(n.iter().map(|n| n.key).collect::<Vec<_>>(), [57, 62]);
        assert_eq!(n[0].start + n[0].len, n[1].start, "joined");
    }

    fn fake(pattern: &str, tune: u8) -> VoiceSrc {
        // one char per frame: '.' silence, a letter = a pitch (a = 220 Hz, b = 233.08 Hz, c = 261.63 Hz)
        let hz = |c| match c {
            'a' => 220.0,
            'b' => 233.08,
            _ => 261.63,
        };
        VoiceSrc { frames: pattern.chars().map(|c| if c == '.' { Frame::new(0.0, 0.0, 0.0) } else { Frame::new(hz(c), 0.95, 0.1) }).collect(), tune, octave: 0, opts: Default::default(), scale: 0 }
    }

    #[test]
    fn tune_drops_short_notes_and_closes_small_gaps() {
        // a 20 ms blip of another pitch between two long 'a' stretches, and a 40 ms gap in a 'c'
        let p = "..aaaaaaaaaaaaaa...cc...ccccccccccc...aaaaaaaa....aaaaaaaaaa......";
        assert_eq!(derive(&fake(p, 0), 48_000).len(), 5, "as sung: every blip and gap");
        let clean = derive(&fake(p, 100), 48_000);
        let keys: Vec<u8> = clean.iter().map(|n| n.key).collect();
        assert_eq!(keys, [57, 60, 57], "the blip is gone and the gaps are closed: {keys:?}");
        assert!(clean.iter().all(|n| n.len > 0));
    }

    fn notes_with(p: &str, tune: u8, gaps: bool) -> usize {
        let mut v = fake(p, tune);
        v.opts.gaps = gaps;
        derive(&v, 48_000).len()
    }

    #[test]
    fn a_dropout_under_60_ms_keeps_one_note_a_longer_silence_makes_two_and_off_is_as_before() {
        let short = "..aaaaaaaaaaaaaa....aaaaaaaaaaaaaa.."; // 40 ms hole
        let long = "..aaaaaaaaaaaaaa...............aaaaaaaaaaaaaa.."; // 150 ms
        assert_eq!(notes_with(short, 0, false), 2, "as 0.2.13: Tune 0 splits at a 40 ms hole");
        for tune in [0, 70, 100] {
            assert_eq!(notes_with(short, tune, true), 1, "Tune {tune}: the hole is bridged");
            assert_eq!(notes_with(long, tune, true), 2, "Tune {tune}: 150 ms of silence is an end");
        }
        // Live: no note off during the hole, one when the silence lasts, and the note is the same one after the hole.
        let live = |p: &str, gaps: bool| {
            let v = fake(p, 0);
            let mut s = Singer { opts: VoiceOpts { gaps, ..Default::default() }, ..Singer::default() };
            let (mut on, mut off) = (0, 0);
            for (i, f) in v.frames.iter().enumerate() {
                s.step(i as u64, *f, 0, |e| match e {
                    Ev::On { .. } => on += 1,
                    Ev::Off { .. } => off += 1,
                    _ => {}
                });
            }
            s.end(|_| off += 1);
            (on, off)
        };
        assert_eq!(live(short, true), (1, 1));
        assert_eq!(live(short, false), (2, 2));
        assert_eq!(live(long, true), (2, 2));
    }

    #[test]
    fn the_octave_moves_every_note_and_notes_never_overlap() {
        let mut v = fake("..aaaaaaaaaa...ccccccccccc", 70);
        v.octave = -1;
        let n = derive(&v, 48_000);
        assert_eq!(n.iter().map(|n| n.key).collect::<Vec<_>>(), [45, 48]);
        assert!(n[0].start + n[0].len <= n[1].start);
    }

    #[test]
    fn bend_curves_keep_few_points() {
        let pts: Vec<(u32, i16)> = (0..200).map(|i| (i * 480, ((i as f32 * 0.3).sin() * 60.0) as i16)).collect();
        let b = Bend::from_points(&pts);
        assert_eq!(b.points().len(), crate::core::instrument::BEND_POINTS);
        assert_eq!(Bend::from_points(&[(0, 2), (480, -3)]), Bend::NONE);
        let b = Bend::from_points(&[(0, 0), (1000, 100)]);
        assert_eq!((b.at(0), b.at(500), b.at(1000), b.at(5000)), (0, 50, 100, 100));
    }

    /// A steady 220 Hz with `hole` unvoiced readings in the middle.
    fn saved(hole: usize, opts: VoiceOpts) -> (u32, usize) {
        let mut s = Singer { opts, ..Singer::default() };
        let (mut offs, voiced, silent) = (0, Frame::new(220.0, 0.95, 0.1), Frame::new(0.0, 0.0, 0.0));
        for i in 0..40u64 {
            let f = if (15..15 + hole as u64).contains(&i) { silent } else { voiced };
            s.step(i, f, 70, |e| offs += matches!(e, Ev::Off { .. }) as usize);
        }
        (s.saved, offs)
    }

    #[test]
    fn a_hole_the_gaps_option_bridges_counts_once_and_a_normal_note_counts_none() {
        let on = VoiceOpts { gaps: true, ..Default::default() };
        assert_eq!(saved(4, on), (1, 0), "a 40 ms hole is bridged: one save, no note ended");
        assert_eq!(saved(2, on).0, 0, "a 20 ms hole never ended the note");
        assert_eq!(saved(0, on).0, 0, "a steady note saves nothing");
        assert_eq!(saved(8, on).0, 0, "a hole past the bridge ends the note: nothing saved");
        assert_eq!(saved(4, VoiceOpts::default()).0, 0, "without the option nothing is saved (the note ended)");
    }
}

//! The mouse as an instrument: twelve strings of the chord to pluck, strum and run through with the wheel, a melody that glides over them
//! and takes the chord along, one of its notes pinned: a second mouse that sings and never moves.
//! Pure logic (no clock, no Windows): `Player::step` takes the mouse as it is now and gives the notes that change.
//! The feel numbers are the ones NALO tried in `prototype/mouse.html`.

use super::{
    pad::{chord_steps, level, melody_step, root, Mix, Part},
    synth::{FRONT_VELOCITY, VOICES},
    NoteEvent,
};

/// The mouse at one moment: 0..1 over the strings (y down), the buttons held, and the notches the wheel turned since the last look
/// (away from the hand is positive: higher strings).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mouse {
    pub x: f32,
    pub y: f32,
    pub buttons: u8,
    pub wheel: f32,
    /// It is on the pin as drawn: the middle button takes that away.
    pub on_pin: bool,
}

/// Left, right, middle.
pub const SING: u8 = 1;
pub const STRUM: u8 = 2;
pub const PIN: u8 = 4;

pub const STRINGS: usize = 12;
/// Melody places.
pub const NOTES: usize = 12;
/// The octaves the strings and the melody can go down and up.
pub const OCTAVES: i32 = 1;

/// The strings are the chord's notes from here, always 12: four octaves. Lower than `LOWEST` a note is a bass, and there is one at a time.
const LOW: i32 = 48;
const LOWEST: i32 = 43;
/// The pick must pass a string by this much (strip widths): a trembling hand does not repeat it.
const SLACK: f32 = 0.004;
/// A flick faster than the ear is spread: one string per `GAP_MS`, none later than `LATE_MS`.
const GAP_MS: f64 = 8.0;
const LATE_MS: f64 = 90.0;
const CATCH_UP_MS: f64 = 16.0;
/// Smoothing of the speed, and the longest time one move is thought to take.
const SPEED_MS: f64 = 12.0;
const STALL_MS: f64 = 16.0;
/// Strip widths per second that give `VEL_MIN` and 127.
const SLOW: f32 = 0.25;
const FAST: f32 = 7.0;
const VEL_MIN: f32 = 35.0;
const VEL_CLICK: u8 = 96;
const VEL_LEAD: u8 = 96;
/// The melody leaves the pin's key: it cannot slide, its new note is soft.
const VEL_LEAVE: u8 = 35;
/// The clicked string is not played again by the sweep it starts.
const CLICK_MS: f64 = 120.0;
/// The life of a string.
const RING_MS: f64 = 2600.0;
/// After this rest the wheel forgets a part of a notch, and starts again under the pointer if that is on another string.
const WHEEL_IDLE_MS: f64 = 400.0;
/// Notches passed in one look are played this far apart, none later than `LATE_MS`.
const NOTCH_GAP_MS: f64 = 30.0;
/// Time between two notches, and how hard they pluck: the slowest, the fastest. The first one has nothing to compare with.
const NOTCH_SLOW: (f64, f64) = (300.0, 70.0);
const NOTCH_FAST: (f64, f64) = (40.0, 115.0);
const VEL_NOTCH: u8 = 80;
/// A string this many further is the same note an octave away.
const OCTAVE: usize = 3;
/// The melody stays this long on its note before the chord follows: a fast glide does not shake it.
const FOLLOW_MS: f64 = 120.0;
/// Extra part of a melody place to leave it.
const STICKY: f32 = 0.15;
const SLIDE_MS: u8 = 70;
/// Loudness and brightness without a melody, and how fast they come back once it has ended. Strings, pin and melody are ten notes at once:
/// a little under the sound's own loudness they stay out of the limiter.
pub(super) const LOUD: f32 = 0.87;
const NEUTRAL: [f32; 2] = [LOUD, 0.5];
/// As the synth has them when nothing plays it.
const REST: [f32; 2] = [1.0, 0.5];
const BACK_MS: f64 = 80.0;

/// Of Major and Minor: the chords' degrees in the order the melody looks for the next one, home first, mostly rising fourths; no diminished chord.
const ORDER: [[u8; 6]; 2] = [[0, 3, 2, 5, 1, 4], [0, 3, 6, 2, 5, 4]];
const CHORDS: usize = ORDER[0].len();


/// The note the middle button pinned: the melody place, the height of the click, the key it sings.
#[derive(Clone, Copy)]
struct Pin {
    note: usize,
    y: f32,
    key: u8,
}

pub struct Player {
    scale: u8,
    key: u8,
    octave: i32,
    /// Place in `ORDER` of the chord of the strings.
    chord: usize,
    /// The buttons of the last step: one still down after `release_all` has to be pressed again.
    was: u8,
    t: f64,
    x: f32,
    /// Where the pick is, a little behind the hand.
    pick: f32,
    moved: f64,
    speed: f32,
    /// Strings to pluck, in time order: when, which one, how hard.
    due: Vec<(f64, usize, u8)>,
    last_due: f64,
    /// The clicked string, and until when it is not played again.
    skip: Option<(usize, f64)>,
    /// The right button is down, pressed on the strings.
    strum: bool,
    wheel: f32,
    wheeled: f64,
    /// The last string the wheel played and the one that was under the pointer (`None`: it starts under the pointer).
    notch: Option<(usize, usize)>,
    /// When the last notch came, and when its string plays.
    notched: f64,
    notch_due: f64,
    /// The keys of the strings that ring, the oldest first, and when each has died away.
    ring: Vec<(u8, f64)>,
    /// When each string was last plucked and how hard, for the picture.
    struck: [(f64, f32); STRINGS],
    pin: Option<Pin>,
    lead: Option<u8>,
    note: usize,
    /// When the melody glided to its note (a press: long ago). The chord follows `FOLLOW_MS` later.
    noted: f64,
    /// Loudness and brightness as last sent, and where they go.
    swell: [f32; 2],
    swell_to: [f32; 2],
    m: Mix,
}

impl Default for Player {
    fn default() -> Self {
        Player { scale: 1, key: 0, octave: 0, chord: 0, was: SING | STRUM | PIN, t: 0.0, x: 0.5, pick: 0.5, moved: f64::MIN, speed: 0.0, due: Vec::new(), last_due: f64::MIN, skip: None, strum: false, wheel: 0.0, wheeled: f64::MIN, notch: None, notched: f64::MIN, notch_due: f64::MIN, ring: Vec::new(), struck: [(f64::MIN, 0.0); STRINGS], pin: None, lead: None, note: 0, noted: f64::MIN, swell: REST, swell_to: NEUTRAL, m: Mix::default() }
    }
}

fn string_x(i: usize) -> f32 {
    (i as f32 + 0.5) / STRINGS as f32
}

/// The touch of a note in the middle of the strip.
#[cfg(test)]
pub(super) fn middle() -> u8 {
    ((level(Part::Lead, VEL_LEAD) as f32 * share(0.5)) as u8).max(FRONT_VELOCITY)
}

/// How loud a place this high is, as a share.
fn share(y: f32) -> f32 {
    0.65 + 0.35 * (1.0 - y.clamp(0.0, 1.0))
}

/// The string or the melody place nearest to `x`.
pub fn nearest(x: f32, n: usize) -> usize {
    ((x * n as f32) as usize).min(n - 1)
}

impl Player {
    pub fn tuning(&self) -> (u8, u8, i32) {
        (self.scale, self.key, self.octave)
    }

    /// Scale, key and octave chosen on screen. What sounds follows at once.
    pub fn set(&mut self, scale: u8, key: u8, octave: i32) -> Vec<NoteEvent> {
        let new = (scale.min(ORDER.len() as u8 - 1), key.min(11), octave.clamp(-OCTAVES, OCTAVES));
        if new != self.tuning() {
            (self.scale, self.key, self.octave) = new;
            self.settle();
        }
        self.events()
    }

    /// Pitch classes of the chord at `chord` in `ORDER`, its root first.
    fn chord_notes(&self, chord: usize) -> [i32; 3] {
        chord_steps(self.scale, ORDER[self.scale as usize][chord]).map(|s| (root(self.key) + s) % 12)
    }

    /// The keys of the strings, low to high.
    fn strings(&self) -> [u8; STRINGS] {
        let pcs = self.chord_notes(self.chord);
        let mut up = ((LOW + 12 * self.octave).max(LOWEST)..).filter(|k| pcs.contains(&(k % 12)));
        [(); STRINGS].map(|()| up.next().unwrap_or_default() as u8)
    }

    /// Over the home chord whatever the chord is: a new chord does not move the note under the hand.
    fn lead_key(&self, note: usize) -> u8 {
        let k = root(self.key) + 12 * self.octave + melody_step(self.scale, ORDER[self.scale as usize][0], note as u8);
        (if k < LOWEST { k + 12 } else { k }) as u8
    }

    fn pin_key(&self) -> Option<u8> {
        self.pin.map(|p| p.key)
    }

    /// The melody or the pin sings it.
    fn sung(&self, key: u8) -> bool {
        self.lead == Some(key) || self.pin_key() == Some(key)
    }

    /// The first chord, from the one that sounds, with the melody's note and the pin's; none has both: with the melody's.
    fn fitting(&self) -> usize {
        let sung: Vec<i32> = self.lead.map(|_| self.note).into_iter().chain(self.pin.map(|p| p.note)).map(|n| self.lead_key(n) as i32 % 12).collect();
        let first = |pcs: &[i32]| (self.chord..self.chord + CHORDS).map(|c| c % CHORDS).find(|c| pcs.iter().all(|pc| self.chord_notes(*c).contains(pc)));
        first(&sung).or_else(|| first(&sung[..1])).unwrap_or(self.chord)
    }

    /// The string on `key` ends.
    fn mute(&mut self, key: u8) {
        if let Some(i) = self.ring.iter().position(|r| r.0 == key) {
            self.ring.remove(i);
            self.m.off(Part::String, key);
        }
    }

    /// Strings the chord has left end; those both chords share ring on.
    fn mute_old(&mut self) {
        let keep = self.strings();
        let gone: Vec<u8> = self.ring.iter().map(|r| r.0).filter(|k| !keep.contains(k)).collect();
        gone.into_iter().for_each(|k| self.mute(k));
    }

    /// String `i` rings and dies away.
    fn pluck(&mut self, i: usize, touch: u8, t: f64) {
        // The melody and the pin keep their keys for themselves: the pluck is an octave higher, or two.
        let mut key = self.strings()[i];
        while self.sung(key) {
            key += 12;
        }
        self.mute(key);
        self.struck[i] = (t, touch as f32 / 127.0);
        self.m.join(Part::String, key, level(Part::String, touch));
        self.ring.push((key, t + RING_MS));
    }

    /// The sweep and the wheel share `due`.
    fn queue(&mut self, at: f64, i: usize, touch: u8) {
        let place = self.due.partition_point(|d| d.0 <= at);
        self.due.insert(place, (at, i, touch));
    }

    /// The wheel turned by `n` whole notches: each one plays the next string, higher or lower.
    fn turn(&mut self, n: f32, t: f64) {
        let under = nearest(self.x, STRINGS);
        let further = |i: usize| match (n > 0.0, i) {
            (true, i) if i + 1 < STRINGS => i + 1,
            (true, i) => i + 1 - OCTAVE,
            (false, 0) => OCTAVE - 1,
            (false, i) => i - 1,
        };
        let mut gap = t - self.notched;
        for _ in 0..n.abs() as usize {
            let at = t.max(self.notch_due + NOTCH_GAP_MS);
            if at > t + LATE_MS {
                break;
            }
            let i = self.notch.map_or(under, |(last, _)| further(last));
            let slow = ((gap - NOTCH_FAST.0) / (NOTCH_SLOW.0 - NOTCH_FAST.0)).clamp(0.0, 1.0);
            let touch = if self.notch.is_none() { VEL_NOTCH } else { (NOTCH_FAST.1 + slow * (NOTCH_SLOW.1 - NOTCH_FAST.1)).round() as u8 };
            self.queue(at, i, touch);
            (self.notch, self.notch_due) = (Some((i, under)), at);
            gap = 0.0; // the others came in the same look
        }
        self.notched = t;
    }

    /// Every string between two places of the pick, in order.
    fn sweep(&mut self, t0: f64, t1: f64) {
        let from = self.pick;
        self.pick = from.clamp(self.x - SLACK, self.x + SLACK);
        let (to, up) = (self.pick, self.pick > from);
        let loud = ((self.speed / SLOW).ln() / (FAST / SLOW).ln()).clamp(0.0, 1.0);
        let touch = (VEL_MIN + loud * (127.0 - VEL_MIN)).round() as u8;
        let mut crossed: Vec<usize> = (0..STRINGS).filter(|i| if up { string_x(*i) > from && string_x(*i) <= to } else { string_x(*i) < from && string_x(*i) >= to }).collect();
        if !up {
            crossed.reverse();
        }
        let first = crossed.first().map_or(0.0, |i| string_x(*i));
        for i in crossed {
            if self.skip.take().is_some_and(|(s, until)| s == i && t1 < until) {
                continue;
            }
            let at = t1 + (t1 - t0) * ((string_x(i) - first) / (to - from)) as f64;
            self.last_due = at.max((self.last_due + GAP_MS).min(t1 + LATE_MS));
            self.queue(self.last_due, i, touch);
        }
    }

    /// A new attack; on the pin's key it is the pin's note that is struck again, as loud as it was.
    fn lead_on(&mut self) {
        let k = self.lead_key(self.note);
        self.mute(k);
        let on_pin = self.pin_key() == Some(k);
        self.m.join(Part::Lead, k, if on_pin { self.m.loudest(k) } else { level(Part::Lead, VEL_LEAD) });
        self.lead = Some(k);
    }

    fn lead_off(&mut self) {
        self.lead.take().into_iter().for_each(|k| self.m.off(Part::Lead, k));
    }

    fn lead_to(&mut self) {
        let to = self.lead_key(self.note);
        let Some(from) = self.lead.filter(|k| *k != to) else { return };
        self.mute(to);
        // The pin's note neither stops nor slides: the melody melts into it, and leaves it with a note of its own.
        if self.pin_key() == Some(to) {
            self.m.off(Part::Lead, from);
            self.m.on.push((Part::Lead, to, self.m.loudest(to)));
        } else if self.pin_key() == Some(from) {
            self.m.off(Part::Lead, from);
            self.m.join(Part::Lead, to, level(Part::Lead, VEL_LEAVE));
        } else {
            self.m.slide(Part::Lead, from, to, SLIDE_MS);
        }
        self.lead = Some(to);
    }

    /// The pin sings at this place, a new attack. A melody already on that key shares the note.
    fn pin_on(&mut self, note: usize, y: f32) {
        let key = self.lead_key(note);
        // However low, it is a melody: what is under it makes room.
        let velocity = ((level(Part::Lead, VEL_LEAD) as f32 * share(y)) as u8).max(FRONT_VELOCITY);
        self.mute(key);
        let shared = self.lead == Some(key);
        if shared {
            self.m.off(Part::Lead, key);
        }
        self.m.join(Part::Pin, key, velocity);
        if shared {
            self.m.on.push((Part::Lead, key, velocity));
        }
        self.pin = Some(Pin { note, y, key });
    }

    fn pin_off(&mut self) {
        self.pin.take().into_iter().for_each(|p| self.m.off(Part::Pin, p.key));
    }

    /// All that sounds goes to the chord of the melody's note and the pin's, the pin to the note its place has now.
    fn settle(&mut self) {
        self.chord = self.fitting();
        self.mute_old();
        let moved = self.pin.filter(|p| self.lead_key(p.note) != p.key);
        if moved.is_some() {
            self.pin_off(); // first: the melody may slide to the key it leaves
        }
        self.lead_to();
        if let Some(p) = moved {
            self.pin_on(p.note, p.y);
        }
    }

    /// Higher on the strip is louder and brighter. The synth has one loudness for all: it goes down from `LOUD`, never above.
    fn reach(&mut self, y: f32) {
        self.swell_to = [LOUD * share(y), 0.25 + 0.55 * (1.0 - y.clamp(0.0, 1.0))];
    }

    fn send_swell(&mut self, share: f32) {
        for (i, (now, to)) in self.swell.iter_mut().zip(self.swell_to).enumerate() {
            if *now != to {
                *now = if (to - *now).abs() < 0.005 { to } else { *now + (to - *now) * share };
                self.m.out.push(if i == 0 { NoteEvent::Expression(*now) } else { NoteEvent::Brightness(*now) });
            }
        }
    }

    /// What changed: the melody and the pin keep their level, the strings die away (`Hold`). More keys than the synth has voices: the oldest strings end.
    fn events(&mut self) -> Vec<NoteEvent> {
        let shared = self.lead.is_some() && self.lead == self.pin_key();
        while self.m.on.len() - shared as usize > VOICES {
            let Some(&(k, _)) = self.ring.first() else { break };
            self.mute(k);
        }
        // Said before every run of notes: the synth, or the take, may be a new one.
        let mut hold = None;
        let mut out = Vec::new();
        for e in self.m.events() {
            let holds = match e {
                NoteEvent::NoteOn { key, .. } => Some(self.sung(key)),
                NoteEvent::Slide { .. } => Some(true),
                _ => hold,
            };
            if holds != hold {
                hold = holds;
                out.extend(holds.map(NoteEvent::Hold));
            }
            out.push(e);
        }
        out
    }

    /// The mouse as it is at `t` (ms, any origin): the notes and controls that change. Called every few ms, moved or not.
    pub fn step(&mut self, m: &Mouse, t: f64) -> Vec<NoteEvent> {
        let (hit, let_go, dt) = (m.buttons & !self.was, self.was & !m.buttons, t - self.t);
        (self.was, self.t) = (m.buttons, t);
        while let Some(&(k, _)) = self.ring.iter().find(|r| t >= r.1) {
            self.mute(k);
        }

        let x = m.x.clamp(0.0, 1.0);
        if x != self.x {
            let gap = t - self.moved;
            let took = gap.clamp(0.5, STALL_MS);
            self.speed = self.speed * (-gap / SPEED_MS).exp() as f32 + (x - self.x).abs() / took as f32 * 1000.0 * (1.0 - (-took / SPEED_MS).exp()) as f32;
            (self.x, self.moved) = (x, t);
            if self.strum {
                self.sweep(t - took, t);
            }
        }
        if self.lead.is_some() {
            self.reach(m.y);
            if (x * NOTES as f32 - self.note as f32 - 0.5).abs() > 0.5 + STICKY {
                (self.note, self.noted) = (nearest(x, NOTES), t);
                self.lead_to();
            }
        }

        if let_go & SING != 0 {
            self.lead_off();
            self.swell_to = NEUTRAL;
        }
        self.strum &= let_go & STRUM == 0;
        if !self.strum {
            self.pick = x;
        }
        if hit & SING != 0 {
            (self.note, self.noted) = (nearest(x, NOTES), f64::MIN);
            self.reach(m.y);
            self.lead_on();
        }
        let pins = hit & PIN != 0 && !m.on_pin;
        if hit & PIN != 0 {
            self.pin_off();
        }
        if pins {
            self.pin_on(nearest(x, NOTES), m.y.clamp(0.0, 1.0));
        }
        // The chord follows a melody at rest; without one, a new pin.
        let follows = if self.lead.is_some() { t - self.noted >= FOLLOW_MS } else { pins };
        if follows && self.fitting() != self.chord {
            self.settle();
        }
        if hit & STRUM != 0 {
            (self.strum, self.pick, self.last_due) = (true, x, t);
            let i = nearest(x, STRINGS);
            self.queue(t, i, VEL_CLICK);
            self.skip = Some((i, t + CLICK_MS));
        }

        // After the buttons: the strings are those of the chord as it is now.
        if m.wheel != 0.0 {
            let rested = t - self.wheeled > WHEEL_IDLE_MS;
            if rested || self.wheel * m.wheel < 0.0 {
                self.wheel = 0.0;
            }
            if rested {
                self.notch = self.notch.filter(|n| n.1 == nearest(x, STRINGS));
            }
            (self.wheel, self.wheeled) = (self.wheel + m.wheel, t);
            let n = self.wheel.trunc();
            self.wheel -= n;
            if n != 0.0 {
                self.turn(n, t);
            }
        }

        // One string a look, so that they are heard in the order they were crossed; more only to catch up.
        let mut most = t;
        while let Some(&(_, i, touch)) = self.due.first().filter(|d| d.0 <= most) {
            self.due.remove(0);
            self.pluck(i, touch, t);
            most = t - CATCH_UP_MS;
        }
        self.send_swell(if self.lead.is_some() { 1.0 } else { 1.0 - (-dt / BACK_MS).exp() as f32 });
        self.events()
    }

    /// Another window, track or input: everything ends. A button still down has to be pressed again.
    pub fn release_all(&mut self) -> Vec<NoteEvent> {
        self.pin_off();
        self.lead_off();
        self.due.clear();
        while let Some(&(k, _)) = self.ring.first() {
            self.mute(k);
        }
        (self.strum, self.was, self.swell_to) = (false, SING | STRUM | PIN, REST);
        self.send_swell(1.0);
        self.swell_to = NEUTRAL;
        self.events()
    }

    /// The notes of the pin and of the melody (the strings are left out: they are dying away), for a take that starts under them.
    pub fn held(&self) -> Vec<NoteEvent> {
        let keys = self.pin_key().into_iter().chain(self.lead.filter(|k| self.pin_key() != Some(*k)));
        let mut out: Vec<_> = keys.map(|key| NoteEvent::NoteOn { key, velocity: self.m.loudest(key) }).collect();
        if !out.is_empty() {
            out.insert(0, NoteEvent::Hold(true));
        }
        out
    }

    /// The pin's melody place and the height of its click.
    pub fn pin(&self) -> Option<(usize, f32)> {
        self.pin.map(|p| (p.note, p.y))
    }

    /// The melody's place while it sounds.
    pub fn note(&self) -> Option<usize> {
        self.lead.map(|_| self.note)
    }

    pub fn struck(&self) -> [(f64, f32); STRINGS] {
        self.struck
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::instrument::{params::index, preset, render, take, Sound, Synth};
    use std::collections::BTreeSet;

    /// A hand on the mouse. Checks on every event that the notes stay coherent.
    struct Rig {
        p: Player,
        m: Mouse,
        t: f64,
        on: BTreeSet<u8>,
        log: Vec<(f64, NoteEvent)>,
    }

    impl Rig {
        fn new() -> Self {
            let mut r = Rig { p: Player::default(), m: Mouse { x: 0.5, y: 0.5, ..Default::default() }, t: 0.0, on: BTreeSet::new(), log: Vec::new() };
            r.run(600.0);
            r.log.clear();
            r
        }

        fn check(&mut self, events: Vec<NoteEvent>) {
            let (mut late, mut hold) = (-0.05, None);
            for e in events {
                match e {
                    NoteEvent::NoteOn { key, velocity } => {
                        assert!(key <= 127 && (1..=127).contains(&velocity) && self.on.insert(key), "double on {key}");
                        assert_eq!(hold, Some(self.p.sung(key)), "only the melody and the pin are held");
                    }
                    NoteEvent::NoteOff { key } => assert!(self.on.remove(&key), "off without on {key}"),
                    NoteEvent::Slide { from, to, .. } => assert!(self.on.remove(&from) && self.on.insert(to) && self.p.lead == Some(to), "slide {from} {to}"),
                    NoteEvent::Hold(h) => hold = Some(h),
                    _ => {}
                }
                // As a take has them: notes with another `Hold` are a little later.
                if matches!(e, NoteEvent::Hold(_)) {
                    late += 0.05;
                }
                self.log.push((self.t + late, e));
            }
            let parts = |p: Part| self.p.m.on.iter().filter(|o| o.0 == p).count();
            let shared = self.p.lead.is_some() && self.p.lead == self.p.pin_key();
            assert!(self.on.len() <= VOICES && parts(Part::Lead) <= 1 && parts(Part::Pin) <= 1 && self.p.m.on.len() - shared as usize == self.on.len(), "too many notes");
            assert_eq!(self.on, self.p.m.on.iter().map(|o| o.1).collect());
            assert_eq!(parts(Part::String), self.p.ring.len());
        }

        fn after(&mut self, ms: f64, f: impl FnOnce(&mut Mouse)) {
            f(&mut self.m);
            self.t += ms;
            let e = self.p.step(&self.m, self.t);
            self.m.wheel = 0.0;
            self.check(e);
        }

        fn step(&mut self, f: impl FnOnce(&mut Mouse)) {
            self.after(4.0, f);
        }

        fn press(&mut self, buttons: u8) {
            self.step(|m| m.buttons = buttons);
        }

        fn at(&mut self, x: f32) {
            self.step(|m| m.x = x);
        }

        fn turn(&mut self, notches: f32) {
            self.step(|m| m.wheel = notches);
        }

        fn run(&mut self, ms: f64) {
            (0..(ms / 4.0) as usize).for_each(|_| self.step(|_| {}));
        }

        fn to(&mut self, x: f32, ms: f64) {
            let (from, n) = (self.m.x, (ms / 4.0) as usize);
            (1..=n).for_each(|i| self.at(from + (x - from) * i as f32 / n as f32));
        }

        /// The notes that began since the last call (time, key, velocity).
        fn ons(&mut self) -> Vec<(f64, u8, u8)> {
            self.log.drain(..).filter_map(|(t, e)| if let NoteEvent::NoteOn { key, velocity } = e { Some((t, key, velocity)) } else { None }).collect()
        }

        fn keys(&mut self) -> Vec<u8> {
            self.ons().iter().map(|o| o.1).collect()
        }

        fn take(&mut self) -> Vec<NoteEvent> {
            self.log.drain(..).map(|l| l.1).filter(|e| !matches!(e, NoteEvent::Hold(_))).collect()
        }

        /// The strings that ring.
        fn ringing(&self) -> Vec<u8> {
            self.p.ring.iter().map(|r| r.0).collect()
        }

        /// A middle click at `x`: on the pin or beside it.
        fn pin(&mut self, x: f32, on_pin: bool) {
            self.at(x);
            let buttons = self.m.buttons;
            self.step(|m| (m.buttons, m.on_pin) = (buttons | PIN, on_pin));
            self.press(buttons);
        }

        /// The right button pressed at `x`, and its click gone.
        fn grab(&mut self, x: f32) {
            self.at(x);
            self.press(STRUM);
            self.run(300.0);
            self.log.clear();
        }
    }

    /// The middle of a melody place.
    fn place(i: usize) -> f32 {
        (i as f32 + 0.5) / NOTES as f32
    }

    fn slides(e: &[NoteEvent]) -> usize {
        e.iter().filter(|e| matches!(e, NoteEvent::Slide { .. })).count()
    }

    #[test]
    fn moving_without_a_button_is_silent() {
        let mut r = Rig::new();
        r.to(0.0, 100.0);
        r.to(1.0, 50.0);
        assert!(r.take().is_empty());
    }

    #[test]
    fn a_click_plucks_the_nearest_string_once() {
        for i in 0..STRINGS {
            for d in [-0.01, 0.01] {
                let mut r = Rig::new();
                let key = r.p.strings()[i];
                r.at(string_x(i) + d);
                r.run(100.0);
                r.press(STRUM);
                r.to(string_x(i) - d, 20.0); // passing the string right after is the same pluck
                r.press(0);
                assert_eq!(r.keys(), [key]);
            }
        }
    }

    #[test]
    fn the_clicked_string_plays_again_when_crossed_later() {
        let (mut r, x) = (Rig::new(), string_x(5));
        r.at(x - 0.01);
        r.press(STRUM);
        r.run(300.0);
        r.to(x + 0.01, 40.0);
        assert_eq!(r.keys().len(), 2);
    }

    #[test]
    fn one_look_across_all_the_strings_plays_them_all_in_order_spread_in_time() {
        for (a, b) in [(0.0, 1.0), (1.0, 0.0)] {
            let mut r = Rig::new();
            r.grab(a);
            r.at(b);
            let t = r.t;
            r.run(200.0);
            let mut keys = r.p.strings().to_vec();
            if a > b {
                keys.reverse();
            }
            let on = r.ons();
            assert_eq!(on.iter().map(|o| o.1).collect::<Vec<_>>(), keys);
            assert!(on.windows(2).all(|w| w[1].0 - w[0].0 >= GAP_MS - 0.001), "spread");
            assert!(on[0].0 == t && on[11].0 - t <= LATE_MS + 4.0);
        }
    }

    #[test]
    fn a_sweep_in_many_looks_misses_and_doubles_nothing_there_and_back() {
        for ms in [40.0, 200.0, 2000.0] {
            let mut r = Rig::new();
            r.grab(0.0);
            r.to(1.0, ms);
            r.to(0.0, ms);
            r.run(120.0);
            let keys = r.p.strings();
            assert_eq!(r.keys(), keys.iter().chain(keys.iter().rev()).copied().collect::<Vec<_>>(), "{ms} ms");
        }
    }

    #[test]
    fn mad_shaking_never_makes_the_strings_late() {
        let mut r = Rig::new();
        r.press(STRUM);
        for i in 0..100 {
            r.after(16.0, |m| m.x = (i % 2) as f32);
            assert!(r.p.due.iter().all(|d| d.0 <= r.t + LATE_MS));
        }
    }

    #[test]
    fn a_hand_trembling_on_a_string_plays_it_once_at_most() {
        let (mut r, x) = (Rig::new(), string_x(5));
        r.grab(x - 0.03);
        (0..50).for_each(|i| r.at(x + if i % 2 == 0 { -0.0015 } else { 0.0015 }));
        assert!(r.keys().len() <= 1);
    }

    #[test]
    fn faster_is_louder_whatever_the_rate_of_the_mouse() {
        let vel = |ms: usize, every: usize| {
            let mut r = Rig::new();
            r.grab(0.0);
            (every..=ms).step_by(every).for_each(|i| r.after(every as f64, |m| m.x = i as f32 / ms as f32));
            r.run(100.0);
            let on = r.ons();
            on[on.len() / 2].2
        };
        let v = [3200, 1600, 800, 400, 200].map(|ms| vel(ms, 4));
        assert!(v.windows(2).all(|w| w[1] > w[0] + 1), "{v:?}");
        assert!([1600, 400].iter().all(|&ms| vel(ms, 1).abs_diff(vel(ms, 8)) <= 3), "rate");
        assert!(v[0] < 60 && v[4] > 75, "{v:?}");
    }

    /// The strings plucked since the last call: when, which one, how hard.
    fn plucked(r: &mut Rig) -> Vec<(f64, usize, u8)> {
        let keys = r.p.strings();
        r.ons().iter().filter_map(|o| Some((o.0, keys.iter().position(|k| *k == o.1)?, o.2))).collect()
    }

    /// One notch at a time, `ms` apart: the strings heard.
    fn notches(r: &mut Rig, by: f32, n: usize, ms: f64) -> Vec<usize> {
        (0..n).for_each(|_| {
            r.turn(by);
            r.run(ms);
        });
        plucked(r).iter().map(|p| p.1).collect()
    }

    #[test]
    fn a_notch_plays_the_string_under_the_pointer_then_its_neighbours_and_turns_back_an_octave_at_the_ends() {
        let mut r = Rig::new();
        r.at(string_x(8));
        assert_eq!(notches(&mut r, 1.0, 8, 100.0), [8, 9, 10, 11, 9, 10, 11, 9]);
        assert_eq!(notches(&mut r, -1.0, 13, 100.0), [8, 7, 6, 5, 4, 3, 2, 1, 0, 2, 1, 0, 2]);
        assert_eq!(notches(&mut r, 1.0, 2, 1000.0), [3, 4], "however slowly");
        r.at(string_x(6));
        assert_eq!(notches(&mut r, 1.0, 1, 500.0), [6], "rested, and the pointer is over another string");
        r.turn(1.0);
        r.at(string_x(1));
        r.run(100.0);
        assert_eq!(notches(&mut r, 1.0, 1, 100.0), [7, 8], "not rested: it goes on");
    }

    #[test]
    fn parts_of_a_notch_add_up_until_the_wheel_rests_or_turns_back() {
        let mut r = Rig::new();
        r.at(string_x(5));
        assert!(notches(&mut r, 0.125, 7, 4.0).is_empty());
        assert_eq!(notches(&mut r, 0.125, 1, 4.0), [5]);
        for (part, rest, next) in [(0.75, 500.0, 0.75), (0.75, 4.0, -0.75)] {
            r.turn(part);
            r.run(rest);
            assert!(notches(&mut r, next, 1, 500.0).is_empty(), "{part} then {next}");
        }
    }

    #[test]
    fn every_notch_moves_a_string_and_is_heard_over_the_melody() {
        for by in [1.0, -1.0] {
            for place in 0..NOTES {
                let mut r = Rig::new();
                r.at((place as f32 + 0.5) / NOTES as f32);
                r.press(SING);
                r.take();
                for n in 0..30 {
                    let t = r.t;
                    r.turn(by);
                    r.run(60.0);
                    let moved = r.p.struck.iter().filter(|s| s.0 > t).count();
                    let ons = r.ons();
                    assert!(moved == 1 && ons.len() == 1 && Some(ons[0].1) != r.p.lead, "{place}, notch {n}: {moved} {ons:?}");
                }
            }
        }
    }

    #[test]
    fn a_faster_wheel_is_louder() {
        let mut r = Rig::new();
        r.turn(1.0);
        r.run(500.0);
        assert_eq!(r.ons()[0].2, level(Part::String, VEL_NOTCH));
        let v = [600.0, 300.0, 170.0, 100.0, 40.0, 32.0].map(|ms| {
            (0..3).for_each(|_| r.after(ms, |m| m.wheel = 1.0));
            r.run(20.0);
            r.ons().last().unwrap().2
        });
        assert!(v[0] == v[1] && v[1] < v[2] && v[2] < v[3] && v[3] < v[4] && v[4] == v[5], "{v:?}");
        assert_eq!((v[0], v[5]), (level(Part::String, 70), level(Part::String, 115)));
    }

    #[test]
    fn a_fast_spin_is_spread_and_stops_with_the_hand() {
        let mut r = Rig::new();
        r.at(string_x(0));
        r.turn(20.0);
        let t = r.t;
        r.run(500.0);
        let p = plucked(&mut r);
        assert_eq!(p.iter().map(|p| p.1).collect::<Vec<_>>(), [0, 1, 2, 3]);
        assert!(p[0].0 == t && p.windows(2).all(|w| (w[1].0 - w[0].0 - NOTCH_GAP_MS).abs() <= 4.0));
        for _ in 0..60 {
            r.after(16.0, |m| m.wheel = 2.0);
            assert!(r.p.due.iter().all(|d| d.0 <= r.t + LATE_MS));
        }
        let t = r.t;
        r.run(500.0);
        let p = plucked(&mut r);
        assert!(p.windows(2).all(|w| w[1].1 == w[0].1 + 1 || (w[0].1, w[1].1) == (11, 9)) && p.last().unwrap().0 <= t + LATE_MS + 8.0, "{p:?}");
    }

    #[test]
    fn the_wheel_and_a_sweep_share_the_queue_in_time_order() {
        let mut r = Rig::new();
        r.grab(0.0);
        r.step(|m| (m.x, m.wheel, m.buttons) = (1.0, 4.0, STRUM));
        assert!(r.p.due.len() > 10 && r.p.due.is_sorted_by(|a, b| a.0 <= b.0));
        r.run(200.0);
        assert!(r.p.due.is_empty() && r.keys().len() == STRINGS + 4);
        r.turn(4.0);
        let e = r.p.release_all();
        r.check(e);
        r.take();
        r.run(200.0);
        assert!(r.keys().is_empty(), "nothing after the end");
    }

    /// Over each place in turn, up and down, in every scale, key and octave.
    #[test]
    fn the_chord_follows_the_melody_and_never_moves_it() {
        for (key, scale, octave) in (0..12).flat_map(|k| [0, 1].into_iter().flat_map(move |s| (-1..=1).map(move |o| (k, s, o)))) {
            let mut r = Rig::new();
            r.at(0.0);
            r.press(SING);
            let e = r.p.set(scale, key, octave);
            r.check(e);
            let mut heard = vec![BTreeSet::new(); NOTES];
            let fits = |r: &Rig| {
                let chord = r.p.chord_notes(r.p.chord);
                r.on.iter().all(|k| chord.contains(&(*k as i32 % 12)))
            };
            assert!(fits(&r), "a new key under the melody");
            for i in (0..NOTES).chain((0..NOTES).rev()).chain((0..NOTES).map(|i| i * 5 % NOTES)) {
                r.at((i as f32 + 0.5) / NOTES as f32);
                let (was, stays) = (r.p.chord, fits(&r));
                heard[i].insert(r.p.lead);
                r.run(FOLLOW_MS + 8.0);
                heard[i].insert(r.p.lead);
                assert!(fits(&r) && (!stays || r.p.chord == was), "place {i}");
            }
            assert!(heard.iter().all(|h| h.len() == 1), "the melody stays where it is");
            let last = r.p.chord;
            r.press(0);
            r.run(500.0);
            assert_eq!(r.p.chord, last);
        }
    }

    #[test]
    fn the_melody_reaches_every_chord() {
        for scale in [0, 1] {
            let (mut p, mut reached) = (Player { scale, ..Default::default() }, BTreeSet::from([0]));
            for _ in 0..CHORDS {
                for (chord, note) in reached.clone().into_iter().flat_map(|c| (0..NOTES).map(move |n| (c, n))) {
                    (p.chord, p.note, p.lead) = (chord, note, Some(p.lead_key(note)));
                    reached.insert(p.fitting());
                }
            }
            assert_eq!(reached.len(), CHORDS);
        }
    }

    #[test]
    fn a_press_changes_the_chord_at_once_a_fast_glide_only_where_it_rests() {
        let mut r = Rig::new();
        r.at(0.5 / NOTES as f32);
        r.press(SING);
        assert_eq!(r.p.chord, 0);
        for i in (0..NOTES).chain((2..NOTES).rev()) {
            r.at((i as f32 + 0.5) / NOTES as f32);
            r.run(60.0);
            assert_eq!(r.p.chord, 0, "passing {i}");
        }
        r.run(FOLLOW_MS);
        assert_eq!(r.p.chord, 1, "where it rests");
        r.press(0);
        r.at(4.5 / NOTES as f32);
        r.press(SING);
        assert_eq!(r.p.chord, 2);
    }

    #[test]
    fn a_pin_holds_alone_moves_and_goes() {
        let mut r = Rig::new();
        r.pin(place(3), false);
        let key = r.p.lead_key(3);
        r.run(10_000.0);
        assert!(r.keys() == [key] && r.on == BTreeSet::from([key]) && r.p.swell == NEUTRAL);
        assert_eq!(r.p.held(), [NoteEvent::Hold(true), NoteEvent::NoteOn { key, velocity: (level(Part::Lead, VEL_LEAD) as f32 * share(0.5)) as u8 }]);
        for y in [0.0, 1.0] {
            r.step(|m| m.y = y);
            r.pin(place(8), false);
            assert!(r.on == BTreeSet::from([r.p.lead_key(8)]) && r.p.pin() == Some((8, y)), "never two");
        }
        let on = r.ons();
        assert!(on.len() == 2 && on[0].2 as f32 > 1.3 * on[1].2 as f32 && on[1].2 >= FRONT_VELOCITY, "higher is louder: {on:?}");
        r.press(SING);
        r.press(SING | STRUM);
        r.press(0);
        r.run(RING_MS);
        assert_eq!(r.p.pin(), Some((8, 1.0)), "the other buttons leave it");
        r.pin(place(8), true);
        assert!(r.on.is_empty() && r.p.pin().is_none());
    }

    /// For every pin the melody goes over all the places, both ways.
    #[test]
    fn the_melody_plays_over_the_pin_onto_it_and_away() {
        for i in 0..NOTES {
            let mut r = Rig::new();
            r.pin(place(i), false);
            let (key, far) = (r.p.pin_key().unwrap(), (i + 6) % NOTES);
            r.at(place(far));
            r.press(SING);
            r.take();
            for n in (0..far).rev().chain(1..NOTES).chain((0..NOTES).rev()) {
                r.at(place(n));
                r.run(if n % 2 == 0 { 200.0 } else { 0.0 });
                assert_eq!(r.on.len(), if n == i { 1 } else { 2 });
            }
            let touched = |e: &NoteEvent| match *e {
                NoteEvent::NoteOn { key: k, .. } | NoteEvent::NoteOff { key: k } => k == key,
                NoteEvent::Slide { from, to, .. } => from == key || to == key,
                _ => false,
            };
            let e = r.take();
            assert!(slides(&e) > 10 && !e.iter().any(touched), "the pin's note goes on");
            r.press(0);
            r.at(place(i));
            r.take();
            r.press(SING);
            let e: Vec<_> = r.take().into_iter().filter(touched).collect();
            assert!(matches!(e[..], [NoteEvent::NoteOff { .. }, NoteEvent::NoteOn { .. }]), "a new attack on it: {e:?}");
            r.press(0);
            assert!(!r.take().iter().any(touched) && r.on.contains(&key), "let go: the pin sings on");
            r.press(SING);
            r.pin(place(i), true);
            assert_eq!(r.on, BTreeSet::from([key]), "taken away under the melody, that sings on");
            r.pin(place(i), false);
            r.at(place(far));
            assert_eq!(r.on.len(), 2);
            let e = r.p.release_all();
            r.check(e);
            assert!(r.on.is_empty() && r.p.pin().is_none());
        }
    }

    #[test]
    fn a_string_on_a_held_key_is_an_octave_higher_or_two() {
        let mut r = Rig::new();
        let (low, high) = (0..NOTES).flat_map(|a| (0..NOTES).map(move |b| (a, b))).find(|&(a, b)| r.p.lead_key(b) == r.p.lead_key(a) + 12).unwrap();
        r.pin(place(low), false);
        let key = r.p.lead_key(low);
        let i = r.p.strings().iter().position(|k| *k == key).unwrap();
        for (sing, up) in [(0, 12), (SING, 24)] {
            r.at(place(high));
            r.press(sing);
            r.take();
            r.p.queue(r.t, i, VEL_CLICK);
            r.run(8.0);
            assert_eq!(r.keys(), [key + up]);
        }
    }

    #[test]
    fn the_chord_has_the_melody_and_the_pin_when_one_does() {
        for (scale, chord, pin, note) in [0, 1].into_iter().flat_map(|s| (0..CHORDS * NOTES * NOTES).map(move |i| (s, i / NOTES / NOTES, i / NOTES % NOTES, i % NOTES))) {
            let mut r = Rig::new();
            let e = r.p.set(scale, 0, 0);
            r.check(e);
            let has = |r: &Rig, c: usize, n: usize| r.p.chord_notes(c).contains(&(r.p.lead_key(n) as i32 % 12));
            let first = |r: &Rig, from: usize, ns: &[usize]| (from..from + CHORDS).map(|c| c % CHORDS).find(|c| ns.iter().all(|n| has(r, *c, *n)));
            r.p.chord = chord;
            r.pin(place(pin), false);
            let alone = first(&r, chord, &[pin]).unwrap();
            assert_eq!(r.p.chord, alone);
            r.at(place(note));
            r.press(SING);
            let both = first(&r, alone, &[pin, note]).or(first(&r, alone, &[note])).unwrap();
            assert_eq!(r.p.chord, both, "scale {scale}, pin {pin}, melody {note}");
            r.press(0);
            r.run(200.0);
            assert_eq!(r.p.chord, both, "it stays after the melody");
        }
    }

    #[test]
    fn a_new_key_moves_the_pin_with_its_place_and_a_take_begins_with_it() {
        for (pin, note) in (0..NOTES).flat_map(|p| (0..NOTES).map(move |n| (p, n))) {
            let mut r = Rig::new();
            r.pin(place(pin), false);
            r.at(place(note));
            r.press(SING);
            for (scale, key, octave) in [(1, 2, 0), (0, 2, 0), (0, 2, 1), (1, 9, -1), (1, 9, 0)] {
                let e = r.p.set(scale, key, octave);
                r.check(e);
                let want = BTreeSet::from([pin, note].map(|n| r.p.lead_key(n)));
                assert!(r.on == want && r.p.pin().unwrap().0 == pin);
                let held: Vec<u8> = r.p.held().iter().filter_map(|e| if let NoteEvent::NoteOn { key, .. } = e { Some(*key) } else { None }).collect();
                assert!(held.len() == want.len() && held.into_iter().collect::<BTreeSet<_>>() == want);
            }
        }
    }

    #[test]
    fn left_held_slides_without_a_new_attack() {
        let mut r = Rig::new();
        r.at(0.1);
        r.press(SING);
        r.to(0.9, 600.0);
        r.to(0.3, 100.0);
        let e = r.take();
        assert!(e.iter().filter(|e| matches!(e, NoteEvent::NoteOn { .. })).count() == 1 && !e.iter().any(|e| matches!(e, NoteEvent::NoteOff { .. })) && slides(&e) > 10);
        r.press(0);
        assert!(r.on.is_empty());
    }

    #[test]
    fn the_melody_sticks_to_its_notes_and_height_drives_it() {
        let (mut r, edge) = (Rig::new(), 6.0 / NOTES as f32);
        r.at(edge + 0.01);
        r.press(SING);
        r.take();
        (0..20).for_each(|i| r.at(edge + if i % 2 == 0 { -0.008 } else { 0.008 }));
        assert!(r.take().is_empty());
        let mut reach = |y| {
            r.step(|m| m.y = y);
            r.take()
        };
        assert_eq!(reach(0.0), [NoteEvent::Expression(LOUD), NoteEvent::Brightness(0.8)]);
        assert_eq!(reach(3.0), [NoteEvent::Expression(LOUD * 0.65), NoteEvent::Brightness(0.25)]);
        r.press(0);
        r.run(1000.0);
        assert_eq!(r.p.swell, NEUTRAL, "the strings are as loud as before");
        assert!(r.take().len() < 200);
    }

    #[test]
    fn both_buttons_sing_and_strum_at_once() {
        let mut r = Rig::new();
        r.at(0.2);
        r.press(SING);
        r.run(100.0);
        r.take();
        r.press(SING | STRUM);
        r.run(150.0);
        assert_eq!(r.keys(), [r.p.strings()[2]], "the press plucks the string under the hand");
        r.to(0.8, 100.0);
        r.run(100.0);
        // Every string between the two places, an octave higher where the melody is on it; it still slides.
        assert!(slides(&r.log.iter().map(|l| l.1).collect::<Vec<_>>()) >= 4);
        let (strummed, all) = (r.keys(), r.p.strings());
        assert!(strummed.len() == 8 && strummed.iter().zip(&all[2..10]).all(|(k, s)| k == s || *k == s + 12) && r.p.lead.is_some(), "{strummed:?}");
        r.press(STRUM);
        assert!(r.p.lead.is_none());
        r.take();
        r.to(0.2, 100.0);
        r.run(100.0);
        assert!(r.keys().len() > 4, "right still held strums on");
    }

    #[test]
    fn a_new_chord_ends_the_strings_it_has_left_and_only_those() {
        let mut r = Rig::new();
        r.grab(0.0);
        r.to(1.0, 200.0);
        r.press(0);
        r.run(100.0);
        r.at(2.5 / NOTES as f32);
        r.take();
        r.press(SING);
        assert!(r.p.chord == 1 && r.take().iter().filter(|e| matches!(e, NoteEvent::NoteOff { .. })).count() >= 4);
        let keys = r.p.strings();
        assert!(!r.ringing().is_empty() && r.ringing().iter().all(|k| keys.contains(k)));
        r.press(0);
        r.run(3000.0);
        assert!(r.on.is_empty(), "strings end by themselves");
    }

    #[test]
    fn losing_the_pointer_or_the_window_leaves_no_stuck_note() {
        let (mut r, all) = (Rig::new(), STRUM | SING | PIN);
        r.press(all);
        r.run(100.0);
        r.press(0);
        r.run(3000.0);
        assert!(r.on.len() == 1 && r.p.pin().is_some());
        r.press(all & !PIN);
        r.run(50.0);
        let e = r.p.release_all();
        r.check(e);
        assert!(r.on.is_empty() && r.p.pin().is_none() && r.p.swell == REST, "window left: the pin goes too");
        r.take();
        r.to(0.0, 200.0);
        r.to(1.0, 200.0);
        assert!(r.keys().is_empty(), "buttons still down stay quiet");
        r.press(0);
        r.press(SING);
        assert_eq!(r.on.len(), 1);
    }

    #[test]
    fn no_wrong_note_in_any_key_scale_octave_and_chord() {
        for (key, scale, octave) in (0..12).flat_map(|k| [0, 1].into_iter().flat_map(move |s| (-1..=1).map(move |o| (k, s, o)))) {
            let mut p = Player { key, scale, octave, ..Default::default() };
            let pcs: BTreeSet<i32> = (0..CHORDS).flat_map(|c| p.chord_notes(c)).collect();
            assert_eq!(pcs.len(), 7, "the chords are made of the scale");
            for c in 0..CHORDS {
                p.chord = c;
                let chord = p.chord_notes(c);
                assert_eq!((chord[2] - chord[0]).rem_euclid(12), 7, "no diminished chord");
                let s = p.strings();
                assert!(s.windows(2).all(|w| w[1] > w[0]) && s[0] as i32 >= LOWEST && s[11] <= 127 && s.iter().all(|k| chord.contains(&(*k as i32 % 12))));
                for i in 0..NOTES {
                    let n = p.lead_key(i) as i32;
                    assert!((LOWEST..=127).contains(&n) && pcs.contains(&(n % 12)));
                }
            }
        }
    }

    #[test]
    fn an_hour_of_random_hands_leaves_no_stuck_note() {
        let mut seed = 1u64;
        let mut rnd = move || {
            seed = seed * 16_807 % 2_147_483_647;
            seed as f32 / 2_147_483_647.0
        };
        let mut r = Rig::new();
        for _ in 0..200_000 {
            let (x, y, wheel) = (if rnd() < 0.3 { rnd() * 1.2 - 0.1 } else { r.m.x }, rnd(), if rnd() < 0.05 { (rnd() - 0.5) * 5.0 } else { 0.0 });
            let on_pin = rnd() < 0.3;
            let buttons = if rnd() < 0.1 { (rnd() * 8.0) as u8 } else { r.m.buttons };
            r.after(1.0 + rnd() as f64 * 30.0, |m| *m = Mouse { x, y, buttons, wheel, on_pin });
            if rnd() < 0.01 {
                let e = r.p.set((rnd() * 2.0) as u8, (rnd() * 12.0) as u8, (rnd() * 3.0) as i32 - 1);
                r.check(e);
            }
            if rnd() < 0.002 {
                let e = r.p.release_all();
                r.check(e);
                assert!(r.on.is_empty());
            }
            r.log.clear();
        }
    }

    /// The pin at its loudest, strums up and down over it, the wheel, then the melody with strums, that crosses the pin and is pressed on it.
    fn full(r: &mut Rig) {
        r.step(|m| m.y = 0.0);
        r.pin(place(7), false);
        r.at(0.0);
        r.press(STRUM);
        r.to(1.0, 160.0);
        r.run(300.0);
        r.to(0.0, 160.0);
        r.run(200.0);
        r.press(0);
        r.at(0.55);
        r.step(|m| (m.buttons, m.y) = (SING, 0.0));
        r.run(400.0);
        r.press(SING | STRUM);
        r.run(400.0);
        r.turn(3.0);
        r.to(0.8, 300.0);
        r.step(|m| m.y = 0.6);
        r.run(300.0);
        r.press(0);
        r.at(place(7));
        r.press(SING);
        r.run(300.0);
    }

    /// `log` through the synth, at the times it was played, `gain` times the sound's volume.
    fn sound_of(log: &[(f64, NoteEvent)], sound: Sound, gain: f32) -> [Vec<f32>; 2] {
        let mut s = Synth::new(48_000);
        let mut quiet = sound;
        quiet.set(index("volume"), sound.0[index("volume")] * gain);
        s.jump_to(quiet);
        s.event(NoteEvent::Expression(LOUD)); // sent before the first note
        let n = (log.last().map_or(0.0, |l| l.0) * 48.0) as usize + 4800;
        let (mut l, mut r, mut at) = (vec![0.0; n], vec![0.0; n], 0);
        for (t, e) in log {
            let to = (t * 48.0) as usize;
            s.render(&mut l[at..to], &mut r[at..to]);
            at = to;
            s.event(*e);
        }
        s.render(&mut l[at..], &mut r[at..]);
        [l, r]
    }

    #[test]
    fn the_synth_keeps_the_melody_and_the_pin_and_loses_only_the_oldest_strings() {
        let (mut r, mut s) = (Rig::new(), Synth::new(48_000));
        let mut buf = [vec![0.0; 192], vec![0.0; 192]];
        full(&mut r);
        let log = std::mem::take(&mut r.log);
        let (mut i, mut on, mut most) = (0, BTreeSet::new(), 0);
        for t in (0..(r.t as usize)).step_by(4) {
            while i < log.len() && log[i].0 <= t as f64 {
                s.event(log[i].1);
                match log[i].1 {
                    NoteEvent::NoteOn { key, .. } => { on.insert(key); }
                    NoteEvent::NoteOff { key } => { on.remove(&key); }
                    NoteEvent::Slide { from, to, .. } => { on.remove(&from); on.insert(to); }
                    _ => {}
                }
                i += 1;
            }
            assert_eq!(s.held(), on.iter().copied().collect::<Vec<_>>(), "every key that is down has its voice at {t} ms");
            most = most.max(on.len());
            let [l, r] = &mut buf;
            s.render(l, r);
        }
        assert!(most == VOICES && r.p.lead.is_some() && r.p.pin().is_some());
    }

    #[test]
    fn a_strum_past_ten_voices_does_not_click() {
        let mut sine = Sound::default();
        for (name, v) in [("shape", 0.0), ("brightness", 1.0), ("attack", 1.0), ("sustain", 1.0), ("release", 5.0), ("echo", 0.0), ("reverb", 0.0), ("drive", 0.0)] {
            sine.set(index(name), v);
        }
        let mut r = Rig::new();
        full(&mut r);
        // What is left of the sines (1.6 kHz at most) after four differences is next to nothing; a cut stays.
        let edge = |x: &[f32]| x.windows(5).map(|w| (w[0] - 4.0 * w[1] + 6.0 * w[2] - 4.0 * w[3] + w[4]).abs()).fold(0.0, f32::max);
        let [mut l, _] = sound_of(&r.log, sine, 0.3); // out of the limiter
        let (played, top) = (edge(&l), l.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0);
        l[top..].fill(0.0);
        assert!(played < 0.05 * edge(&l), "{played} against {} for a cut", edge(&l));
    }

    #[test]
    fn a_block_sounds_as_it_did_live() {
        let mut r = Rig::new();
        full(&mut r);
        r.press(0);
        r.turn(1.0);
        r.run(400.0);
        let at = |t: f64| (t * 48.0) as u64;
        let mut notes = take::Notes::default();
        notes.event(NoteEvent::Expression(LOUD), 0);
        r.log.iter().for_each(|(t, e)| notes.event(*e, at(*t)));
        let live = sound_of(&r.log, Sound::default(), 1.0);
        let (notes, moves) = notes.close(live[0].len() as u64);
        assert!(moves.iter().any(|m| matches!(m.1, NoteEvent::Slide { .. })) && moves.iter().any(|m| matches!(m.1, NoteEvent::Expression(_))));
        let block = render::notes_to(&Sound::default(), &notes, &moves, 48_000, live[0].len() as u64, 0, false, &Default::default()).unwrap();
        let off = live.iter().zip(&block).flat_map(|(a, b)| a.iter().zip(b)).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(off < 0.001, "{off} apart");
    }

    /// `cargo test --lib mouse_levels -- --ignored --nocapture`: the pin, strums, the wheel and the melody together on six sounds, and what the
    /// melody (the pin with it) and the strings lose, at worst and on average.
    #[test]
    #[ignore = "a table"]
    fn mouse_levels() {
        let mut r = Rig::new();
        full(&mut r);
        for name in ["Soft piano", "Electric piano", "Crystal", "Sunrise", "Magma", "Pluck bass"] {
            let mut sound = preset::factory(name).expect("a factory sound");
            crate::core::instrument::bank::Bank::global().load(sound.instrument());
            if sound.0[index("clarity")] < 0.5 {
                sound.set(index("drive"), 0.0); // it would hide what the limiters do
            }
            let mut s = Synth::new(48_000);
            s.jump_to(sound);
            s.event(NoteEvent::Expression(LOUD));
            let (mut log, mut lost, mut peak) = (r.log.iter().peekable(), [Vec::new(), Vec::new()], 0.0f32);
            for t in (0..r.t as usize).step_by(4) {
                while let Some((_, e)) = log.next_if(|l| l.0 <= t as f64) {
                    s.event(*e);
                }
                let mut out = [[0.0; 192]; 2];
                let [left, right] = &mut out;
                s.render(left, right);
                peak = out.iter().flatten().fold(peak, |m, x| m.max(x.abs()));
                if t >= 200 {
                    lost.iter_mut().zip(s.gains()).for_each(|(l, g)| l.push(-20.0 * g.log10()));
                }
            }
            let [melody, strings] = lost.map(|l| format!("{:.1} dB at worst, {:.1} on average", l.iter().copied().fold(0.0, f32::max), l.iter().sum::<f32>() / l.len() as f32));
            println!("{name}: melody {melody}; strings {strings}; peak {peak:.2}");
        }
    }
}

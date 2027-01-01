//! Instruments: a synth that is pure DSP (no UI, no audio device, no allocation while it renders), the
//! sound settings table, the preset files, and the note data an instrument track holds. The same
//! synth plays live (gui/live.rs) and renders note blocks to audio (`render`).

pub mod bank;
mod even;
pub(crate) mod fx;
pub mod gm;
mod hold;
pub mod mouse;
pub mod pad;
pub mod params;
pub mod pitch;
pub mod preset;
pub mod render;
pub mod sample;
pub mod sf;
pub mod sung;
pub mod take;
mod synth;
#[cfg(test)]
mod bank_real_tests;
#[cfg(test)]
mod bank_tests;
#[cfg(test)]
mod settings_tests;
#[cfg(test)]
pub(crate) mod loud_tests;
#[cfg(test)]
mod sounds_tests;
#[cfg(test)]
mod tune_tests;
#[cfg(test)]
mod level_tests;
#[cfg(test)]
mod takes_tests;
#[cfg(test)]
mod frozen_tests;
#[cfg(test)]
mod diag_tests;
#[cfg(test)]
mod huge_tests;
#[cfg(test)]
mod hold_tests;
#[cfg(test)]
mod save_tests;
#[cfg(test)]
mod speed_tests;
mod voice;

pub use params::Sound;
pub use synth::{BEND_RANGE, MAX_EXPRESSION, MAX_LEVEL};
pub use pitch::Frame;
pub use synth::{late_levels, line_levels, swap_gain, Synth, LATE_TENTHS, LINE_TOP};

/// What an input (keyboard now, mouse, mic, gamepad or MIDI later) tells the synth. The synth never
/// knows which input sent it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NoteEvent {
    /// `key` is a MIDI note number (60 = C4), `velocity` 1..=127.
    NoteOn { key: u8, velocity: u8 },
    NoteOff { key: u8 },
    /// A sung note goes on at another semitone without a new attack: the held note `from` becomes `to` and
    /// its pitch slides there over `ms` (the wheel with it).
    Slide { from: u8, to: u8, ms: u8 },
    /// Pitch wheel: -1..1 is an octave down to an octave up (a sung glide can go far).
    Pitch(f32),
    /// Loudness control: 1 = as the sound is (0..`MAX_EXPRESSION`: a loud voice plays above 1).
    Expression(f32),
    /// How loud the voice is, 0..1, for the filter: 0.5 changes nothing, louder opens it, softer closes it
    /// (by the sound's own Brightness: a dark sound hardly moves). Only a singing voice sends it.
    Brightness(f32),
    /// From now on the notes that start keep their level for as long as they are held, whatever the sound (a gamepad), or die away
    /// as the sound does.
    Hold(bool),
    /// The held note `key` alone sounds this far from its pitch from now on (0: on it), also after a slide.
    Bend { key: u8, cents: i16 },
    /// The note `key` struck next lies under the others (on the gamepad): the bass of a chord 8 dB quieter, a step of
    /// the cascade with no accent 5 dB, whatever the sound.
    Soft(u8),
    /// The note `key` struck next is a step of the gamepad's cascade: a melody over it takes 5 dB of it at most, not 10. Then its
    /// loudness, in % of what it would be: always 100 now, the arpeggio had a Volume up to v1.12.1.
    Near(u8, u8),
    /// The note `key`, held or struck next, sounds at this much of its level until it ends, wherever it slides: the balance of the
    /// gamepad's two sticks (0..1), more for its walking bass. Its timbre and its place in the mix are those of its velocity.
    Level { key: u8, by: f32 },
    /// The note `key` struck next comes in gently over `ms`, to its full level.
    Ease { key: u8, ms: u8 },
    /// In the takes of up to v1.12.2: what still rings of `key`, which is up, goes out at once.
    Cut(u8),
    /// What still rings of `key`, which is up, dies away over `ms` whatever the sound's release: the next note of a bass line comes in over it.
    Fade { key: u8, ms: u16 },
    /// Everything the synth plays dives like a record being braked and stays down, or is back at once.
    Drop(bool),
    /// Every note is over at once, with its release, its echo and its reverb. Only told where the brake lets go: the cut is not heard.
    Stop,
}

/// One note of a take. `start` counts from the start of its note source, in samples at the project rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Note {
    pub start: u64,
    pub len: u64,
    pub key: u8,
    pub velocity: u8,
    /// How the pitch moves away from `key` while the note lasts (a sung note); none for a played key.
    pub bend: Bend,
}

/// Most points of a note's bend curve: a glide or a slow wobble, not every wiggle.
pub const BEND_POINTS: usize = 8;

/// A note's pitch curve: up to `BEND_POINTS` points (frames from the note's start, cents from its key),
/// the pitch moving in straight lines between them and holding the last one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bend {
    n: u8,
    pts: [(u32, i16); BEND_POINTS],
}

impl Bend {
    pub const NONE: Bend = Bend { n: 0, pts: [(0, 0); BEND_POINTS] };

    pub fn points(&self) -> &[(u32, i16)] {
        &self.pts[..self.n as usize]
    }

    /// The curve through `pts` (time order), kept to `BEND_POINTS` by dropping the points that matter least.
    /// A curve that never leaves 5 cents of the key is no bend.
    pub fn from_points(pts: &[(u32, i16)]) -> Bend {
        if pts.iter().all(|p| p.1.abs() < 5) {
            return Bend::NONE;
        }
        let mut keep: Vec<(u32, i16)> = pts.to_vec();
        // Drop the point closest to the line between its neighbours until few enough remain.
        while keep.len() > BEND_POINTS {
            let miss = |i: usize| {
                let (a, b, c) = (keep[i - 1], keep[i], keep[i + 1]);
                let t = (b.0 - a.0) as f32 / (c.0 - a.0).max(1) as f32;
                (a.1 as f32 + (c.1 - a.1) as f32 * t - b.1 as f32).abs()
            };
            let Some(i) = (1..keep.len() - 1).min_by(|&x, &y| miss(x).total_cmp(&miss(y))) else { break };
            keep.remove(i);
        }
        let mut out = Bend::NONE;
        out.pts[..keep.len()].copy_from_slice(&keep);
        out.n = keep.len() as u8;
        out
    }

    /// The same curve with its times moved (a rate change).
    pub fn map_time(&self, f: impl Fn(u32) -> u32) -> Bend {
        let mut out = *self;
        out.pts[..out.n as usize].iter_mut().for_each(|p| p.0 = f(p.0));
        out
    }

    /// Cents at `t` frames after the note's start.
    pub fn at(&self, t: u32) -> i16 {
        let p = self.points();
        let Some(i) = p.iter().position(|q| q.0 > t) else { return p.last().map_or(0, |q| q.1) };
        if i == 0 {
            return p[0].1;
        }
        let (a, b) = (p[i - 1], p[i]);
        let f = (t - a.0) as f32 / (b.0 - a.0).max(1) as f32;
        (a.1 as f32 + (b.1 - a.1) as f32 * f).round() as i16
    }
}

/// Seconds a take keeps past its last played sample, so a release, echo or reverb tail can ring out.
/// A note source's length is fixed when the take ends, so a block's offsets stay valid after any re-render.
pub const TAIL_SECS: u64 = 4;

/// What makes a `Source` a *note source*: a take's notes (which are what is saved) and the sound its
/// audio was rendered with. The audio itself is a cache: rebuilt on load, on take end and when the track's
/// sound changes (`render::refresh`), never saved.
#[derive(Clone, Debug, PartialEq)]
pub struct NoteSrc {
    pub notes: Vec<Note>,
    /// What moved while they were played (a gamepad): every event but the notes themselves, at frames of the take, in time order. A slide at
    /// `t` joins the note that ends there to the one that starts there.
    /// Shared by the undo steps of a take: the mouse makes twenty thousand a minute.
    pub moves: std::sync::Arc<[(u64, NoteEvent)]>,
    pub sound: Sound,
    /// A sung take: the pitch readings its notes are derived from (see `sung`).
    pub voice: Option<std::sync::Arc<sung::VoiceSrc>>,
    /// Its audio was rendered with the oscillator because the track's recorded instrument was not ready: it renders again
    /// once it is (`render::stale`).
    pub stand_in: bool,
    /// Its block was made sound (`edit::to_sound`): it is a wave that keeps `sound` whatever its track plays, and the notes wait here for
    /// `edit::to_notes`. The name of the preset `sound` came from.
    pub frozen: Option<std::sync::Arc<str>>,
}

/// A track's sound: every track has one, and its note blocks are rendered with it.
#[derive(Clone, Debug, PartialEq)]
pub struct Instrument {
    /// Name of the preset it started from (the sound may have moved away from it since). Empty: a raw instrument was picked.
    pub preset: String,
    pub sound: Sound,
}

impl Default for Instrument {
    fn default() -> Self {
        let (name, sound) = preset::first();
        Instrument::new(name, sound)
    }
}

impl Instrument {
    /// Another instrument, sample or ready-made sound than `old`, not `old` with a knob turned, renamed or saved (a file keeps three decimals).
    pub fn picked_after(&self, old: &Instrument) -> bool {
        let (a, b) = (&self.sound, &old.sound);
        a.instrument() != b.instrument() || a.sample() != b.sample() || self.preset != old.preset && a.0.iter().zip(b.0).any(|(a, b)| (a - b).abs() > 0.001)
    }

    pub fn new(preset: impl Into<String>, sound: Sound) -> Self {
        Instrument { preset: preset.into(), sound }
    }
}

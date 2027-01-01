//! The synth: 10 voices, a pitch wheel (a held note follows it, a note that has been released keeps the
//! pitch it ended with) and a loudness control, then drive, echo and reverb.
//! It allocates nothing after `new`.

use super::{
    bank::{Bank, Inst, Src, MAX_LAYERS},
    even::Tone,
    fx::{self, Brake, Coef, Fx, Limiter, Mouth, Svf, CEILING},
    gm,
    params::{index, Sound},
    sample::{self, Samples},
    voice::{role_sub, Ctx, Lib, Role, Voice, SAMPLE_SLOT},
    NoteEvent,
};
use std::sync::Arc;

pub const VOICES: usize = 10;
/// Samples between two updates of the smoothed settings.
const CHUNK: usize = 32;
/// Share of the way to the target each smoothed setting moves per chunk (a slider drag does not zipper).
const SMOOTH: f32 = 0.15;
const VIBRATO_HZ: f32 = 5.5;
/// Tremolo at 100 %: how much of the level goes, at the same speed.
pub(super) const TREMOLO_MAX: f32 = 0.85;
/// The pitch wheel's full range, in semitones (a sung glide can go far from its note).
pub const BEND_RANGE: f32 = 12.0;
/// Share of the way to the new wheel or loudness value made per chunk: no zipper, no click.
const CONTROL_SMOOTH: f32 = 0.3;
/// The most the Expression control goes to: the voice's loudness gain (up to 1.2).
pub const MAX_EXPRESSION: f32 = 2.0;
/// How much of a slide's time the wheel takes to follow too (its value changes with the key).
const SLIDE_TO: f32 = 3.0;
/// The velocity a slide starts a note with when the one it came from is gone.
const SLID_IN: u8 = 90;
/// A sound picked under held notes: the old one is gone in this time (s), its echo and its reverb too.
const SWAP_SECS: f32 = 0.02;
/// Octaves the filter moves between a whisper and full voice, at Brightness 100 % (less at less).
const VOICE_OCT: f32 = 3.0;

// Clarity: each note takes its place in the mix by how it is played (see `Role`), so nothing piles up. At 100 %:
/// a key under this one (a low G) is the bass: one at a time, in the middle, out of the echo and the reverb;
const BASS_BELOW: u8 = 43;
/// a softer note than this lies under the melody (the gamepad's chords do);
pub(super) const FRONT_VELOCITY: u8 = 88;
/// notes of one role grow by this power of their number instead of piling up (front, back: a chord under a melody is three notes at once, always);
const STACK: [f32; 2] = [-0.33, -0.1];
/// over a bass, the front and the back lose their low end (Hz), and under a melody the back's middle steps back (gain, a wide band
/// around `DIP_HZ`);
const CUT: [f32; 2] = [120.0, 230.0];
const NO_CUT: f32 = 25.0;
const DIP: f32 = 0.4;
const DIP_HZ: f32 = 1500.0;
/// the bass is felt under the others and does not drown them (alone, it is as loud as they are), and what is soft is not thin;
const BASS_GAIN: f32 = 0.55;
const BASS_ALONE: f32 = 0.6;
const BACK_GAIN: f32 = 1.5;
/// octaves the filter closes on the bass, and on what lies under something;
const BASS_OCT: f32 = -1.5;
const BACK_OCT: f32 = -0.6;
/// a new bass note, or a new chord, cuts the one before in this time (s);
const BASS_FADE: f32 = 0.02;
const BACK_FADE: f32 = 0.25;
/// and these changes take this share of the way per chunk (about 30 ms).
const MIX_SMOOTH: f32 = 0.022;

/// What is under the melody makes room for it where the two would pass the top: together they may pass it by this much (0.8 dB), the most the
/// melody ever gives.
const GIVE: f32 = 1.1;
/// But never more than 10 dB further down than the melody: past that the last limiter takes both, a chord does not vanish.
const LEAST: f32 = 0.3;
/// 5 dB for the gamepad's cascade: one note at a time, its run has to be followed.
const LEAST_NEAR: f32 = 0.56;

/// A bass line may be this much quieter to the ear than its loudness says (6 dB) before it is played louder, and by this much at most (8 dB):
/// past that the limiters would take it back.
const LINE_SPARE: f32 = 2.0;
const LINE_MOST: f32 = 2.5;
/// The highest peak it is brought to.
const LINE_PEAK: f32 = 0.9;
/// A slower attack than this (ms) does not get to its level in a note of the line: this much more at most (6 dB).
const LINE_ATTACK: f32 = 400.0;
const LINE_SWELL: f32 = 2.0;
/// The most a line asks for with that.
pub const LINE_TOP: f32 = LINE_MOST * LINE_SWELL;
/// A sound that comes in late, its first 200 ms this much (dB) under its loudest, more and more then wholly, is brought to where the median sound has its
/// line against its chord (dB, as `late_levels` hears them), by this much at most.
const LATE: (f32, f32) = (9.0, 10.0);
const LATE_PLACE: f32 = -5.5;
const LATE_MOST: f32 = 12.0;
/// The lengths of a note it is worked out for, by tenths of a second.
pub const LATE_TENTHS: usize = 20;
/// The most a `NoteEvent::Level` asks for.
pub const MAX_LEVEL: f32 = 20.0;

const SNARE: u8 = 38;
const KIT_TOUCH: u8 = 100;

const ATTACK: usize = index("attack");
const INSTRUMENT: usize = index("instrument");
const SAMPLE_ID: usize = index("sample");

const SHAPE: usize = index("shape");
const METAL: usize = index("metal");
const RATIO: usize = index("ratio");
const NOISE: usize = index("noise");
const VOLUME: usize = index("volume");
const BRIGHTNESS: usize = index("brightness");
const RESONANCE: usize = index("resonance");
const MOVEMENT: usize = index("movement");
const DECAY: usize = index("decay");
const SUSTAIN: usize = index("sustain");
const RELEASE: usize = index("release");
const VIBRATO: usize = index("vibrato");
const TREMOLO: usize = index("tremolo");
const START_BEND: usize = index("bend");
const GLIDE: usize = index("glide");
const DRIVE: usize = index("drive");
const ECHO: usize = index("echo");
const REVERB: usize = index("reverb");
const PAN: usize = index("pan");
const OCTAVE: usize = index("octave");
const UNISON: usize = index("unison");
const FENV: usize = index("fenv");
const CHORUS: usize = index("chorus");
const WIDTH: usize = index("width");
const SUB: usize = index("sub");
const PULSE: usize = index("pulse");
const VOWEL: usize = index("vowel");
const BLOOM: usize = index("bloom");
const CLARITY: usize = index("clarity");

/// Where the notes of each role stand (see `Role`), as heard now.
struct Places {
    /// Gain of the front and of the back, by how many notes are held there.
    gain: [f32; 2],
    /// 0..1: a bass note is held; something lies under the melody.
    over_bass: f32,
    under_front: f32,
    bass_gain: f32,
    /// Of the front and of the back, left and right.
    cut: [[Svf; 2]; 2],
    dip: [Svf; 2],
}

/// A key that is down, as it was struck: it is struck again when another sound is picked.
#[derive(Clone, Copy)]
struct Struck {
    velocity: u8,
    soft: bool,
    /// The loudness (%) of a step of the cascade (`NoteEvent::Near`).
    near: Option<u8>,
    ease: u8,
    cents: i16,
}

pub struct Synth {
    rate: f32,
    target: Sound,
    /// The settings in use: they move toward `target`.
    cur: Sound,
    voices: [Voice; VOICES],
    notes: u64,
    /// Pitch of the last note, where a glide starts.
    last_freq: f32,
    bend: f32,
    expression: f32,
    /// The voice's loudness for the filter (0.5: neutral).
    bright: f32,
    /// The keys whose next note lies under the others (`NoteEvent::Soft`), one bit each.
    soft: u128,
    /// The keys whose next note is the cascade's (`NoteEvent::Near`), one bit each, and `LEAST` for the last note under the melody.
    near: u128,
    /// Their loudness (%).
    near_loud: [u8; 128],
    least: f32,
    /// How much of its level each key sounds at, until it is up (`NoteEvent::Level`).
    levels: [f32; 128],
    struck: [Option<Struck>; 128],
    /// What the settings of `target` make of the level of a note.
    tone: Tone,
    /// Another sound was picked: samples until the old one is gone, then (0) silence until `target` is ready and the keys that are down start again.
    swap: Option<usize>,
    /// It plays now, not a render: what is still being read is waited for in silence.
    live: bool,
    /// Its sound is only what a voice is made of (see `carrier`).
    carrier: bool,
    /// A note was struck without what its sound plays.
    stand_in: bool,
    /// How long (ms) the next note of each key takes to come in (`NoteEvent::Ease`; 0: it is struck).
    ease: [u8; 128],
    /// The notes that start now keep their level (`NoteEvent::Hold`).
    hold: bool,
    /// `bend`, `expression` and `bright` as heard: they move toward the values above.
    bend_now: f32,
    expression_now: f32,
    bright_now: f32,
    /// A slide in progress: samples left, and the share of the way the wheel makes per chunk meanwhile.
    slide_left: usize,
    slide_k: f32,
    /// All the notes, and the melody (`Role::Front`) alone: the difference is what is under it, down to its last echo.
    whole: Path,
    front: Path,
    /// `front` does not run while it would do what `whole` does: nothing has sounded under the melody since both were the same. `None`: it does
    /// not run; else how many samples in a row were silent with no note left.
    apart: Option<usize>,
    /// The gain of the melody, as if it played alone, and of what is under it.
    lead: Limiter,
    under: Limiter,
    limiter: Limiter,
    brake: Brake,
    places: Places,
    /// Semitones the Octave setting moved each key that is down (a note off finds its voice after the setting moved).
    shifted: [i8; 128],
    bank: Arc<Bank>,
    /// The audio of the sample the sound plays (see `sample`), once it is ready.
    sample: Option<(u32, Arc<Inst>)>,
}

/// What the notes go through once they are added up.
struct Path {
    mouth: Mouth,
    fx: Fx,
}

impl Path {
    fn new(rate: f32) -> Self {
        Path { mouth: Mouth::new(rate), fx: Fx::new(rate) }
    }

    fn copy(&mut self, o: &Path) {
        self.mouth.state = o.mouth.state;
        self.fx.copy(&o.fx);
    }

    /// `to_echo`: what goes to the echo, before the volume `gain` (none: all of it).
    fn tick(&mut self, mut x: [f32; 2], to_echo: Option<f32>, s: &[f32], gain: f32, drive: f32) -> (f32, f32) {
        if s[VOWEL] > 0.001 {
            x = self.mouth.tick(x, s[VOWEL]);
        }
        x = x.map(|x| x * gain);
        if drive > 0.001 {
            x = x.map(|x| (x * (1.0 + drive * 10.0)).tanh() / (1.0 + drive * 1.2));
        }
        let to_echo = to_echo.map_or((x[0] + x[1]) * 0.5, |e| e * gain);
        self.fx.stereo(x, to_echo, s[ECHO], s[REVERB], s[CHORUS], s[CLARITY])
    }
}

/// The Volume of a sound as a gain.
pub fn volume(v: f32) -> f32 {
    v * v * 1.2 // x2 (v0.2.35, NALO: instruments too quiet)
}

/// Frequency of MIDI note `key` (A4 = 69 = 440 Hz).
pub fn key_freq(key: u8) -> f32 {
    440.0 * ((key as f32 - 69.0) / 12.0).exp2()
}

/// How much is heard of a sound that has `left` of its `of` samples to go: down to 0, with no corner.
pub fn swap_gain(left: usize, of: usize) -> f32 {
    let x = left as f32 / of.max(1) as f32;
    x * x * (3.0 - 2.0 * x)
}

/// What the place of a note does to its filter (octaves), and the sine it adds: how much, at how many times its frequency.
fn placed(s: &Sound, role: Role) -> (f32, (f32, f32)) {
    let s = &s.0;
    ([0.0, BACK_OCT, BASS_OCT][role as usize] * s[CLARITY], (role_sub(role, s[SUB], s[CLARITY], true), if role == Role::Bass { 1.0 } else { 0.5 }))
}

/// How much louder than their loudness asks the notes of a bass line from the key `low` up are to be played, for the ear to follow it: it hears a
/// low note with few overtones far less. (A sample or a kit stays as it is.)
pub fn line_levels<const N: usize>(sound: &Sound, low: u8) -> [f32; N] {
    let slot = sound.instrument();
    if slot == gm::KIT || sound.sample() > 0 {
        return [1.0; N];
    }
    let (bank, tone) = (Bank::global(), Tone::new(sound));
    let inst = bank.get(slot).filter(|_| slot != 0);
    std::array::from_fn(|i| {
        let key = low + i as u8;
        let (oct, sub) = placed(sound, if key < BASS_BELOW { Role::Bass } else { Role::Back });
        let key = (key as i32 + sound.0[OCTAVE].round() as i32 * 12).clamp(0, 127) as u8;
        let src = inst.map_or(Src::OSC, |i| i.pick(slot, key, FRONT_VELOCITY - 1));
        let (faint, peak) = tone.faint(key_freq(key), &src, inst, oct, sub);
        // One that swells is over before it is there.
        let swell = (sound.0[ATTACK] / LINE_ATTACK).clamp(1.0, LINE_SWELL);
        (faint / LINE_SPARE).min(LINE_MOST).min(LINE_PEAK / peak.max(1e-6)).max(1.0) * swell
    })
}

/// How much louder still the line is played on a sound that comes in late, by the length of its notes (`LATE_TENTHS`): 1 on the others. Its notes,
/// at their `level`, and a chord are played here as the pad plays them, and measured, for all that makes one late to count: attack, filter,
/// recording. It takes about 30 ms: not in a frame, not in the sound.
pub fn late_levels(sound: &Sound, level: impl Fn(u8) -> f32) -> [f32; LATE_TENTHS] {
    const RATE: usize = 16_000;
    let slot = sound.instrument();
    if slot == gm::KIT || sound.sample() > 0 || slot != 0 && Bank::global().get(slot).is_none() {
        return [1.0; LATE_TENTHS];
    }
    let mut plain = *sound;
    plain.0[VOLUME] = super::params::PARAMS[VOLUME].default;
    // The power of each tenth of a second, low notes weighted as the ear has them (the two poles of the A curve that count there).
    let play = |keys: &[(u8, u8, f32)]| {
        let mut synth = Synth::new(RATE as u32);
        synth.jump_to(plain);
        synth.event(NoteEvent::Hold(true));
        for &(key, velocity, by) in keys {
            synth.event(NoteEvent::Level { key, by });
            synth.event(NoteEvent::NoteOn { key, velocity });
        }
        let poles = [107.7, 737.9].map(|hz: f32| 1.0 - (-std::f32::consts::TAU * hz / RATE as f32).exp());
        let (mut l, mut r, mut low) = ([0.0; RATE / 10], [0.0; RATE / 10], [0.0; 2]);
        std::array::from_fn::<f32, LATE_TENTHS, _>(|_| {
            synth.render(&mut l, &mut r);
            l.iter().zip(&r).map(|(l, r)| {
                let high = low.iter_mut().zip(poles).fold((l + r) * 0.5, |x, (low, k)| {
                    *low += (x - *low) * k;
                    x - *low
                });
                high * high
            }).sum::<f32>() + 1e-9
        })
    };
    // The loudest two tenths in a row of the first `n`.
    let top = |p: &[f32; LATE_TENTHS], n: usize| p[..n.max(2)].windows(2).map(|w| w[0] + w[1]).fold(0.0, f32::max);
    let db = |x: f32| 10.0 * x.log10();
    let notes = [36, 43, 48].map(|key| play(&[(key, 84, level(key))]));
    let line = std::array::from_fn(|i| notes.iter().map(|n| n[i]).sum::<f32>() / 3.0);
    let late = db(top(&line, LATE_TENTHS) / top(&line, 2));
    let on = ((late - LATE.0) / (LATE.1 - LATE.0)).clamp(0.0, 1.0);
    if on == 0.0 {
        return [1.0; LATE_TENTHS];
    }
    let chord = play(&[(55, 71, 1.0), (60, 71, 1.0), (63, 71, 1.0)]);
    let chord = top(&chord, LATE_TENTHS);
    std::array::from_fn(|n| {
        let lacks = LATE_PLACE - db(top(&line, n + 1) / chord);
        10f32.powf(on * lacks.clamp(0.0, LATE_MOST) / 20.0)
    })
}

impl Synth {
    pub fn new(rate: u32) -> Self {
        Self::with_bank(rate, Bank::global())
    }

    pub fn with_bank(rate: u32, bank: Arc<Bank>) -> Self {
        let rate = rate.max(8000) as f32;
        Synth { rate, target: Sound::default(), cur: Sound::default(), voices: std::array::from_fn(|i| Voice::new(i as u32)), notes: 0, last_freq: 0.0, bend: 0.0, expression: 1.0, bright: 0.5, soft: 0, near: 0, near_loud: [100; 128], least: LEAST, levels: [1.0; 128], struck: [None; 128], tone: Tone::new(&Sound::default()), swap: None, live: false, carrier: false, stand_in: false, ease: [0; 128], hold: false, bend_now: 0.0, expression_now: 1.0, bright_now: 0.5, slide_left: 0, slide_k: CONTROL_SMOOTH, whole: Path::new(rate), front: Path::new(rate), apart: None, brake: Brake::new(rate), lead: Limiter::new(rate), under: Limiter::new(rate), limiter: Limiter::new(rate), places: Places { gain: [1.0; 2], over_bass: 0.0, under_front: 0.0, bass_gain: BASS_ALONE, cut: Default::default(), dip: Default::default() }, shifted: [0; 128], bank, sample: None }
    }

    /// The one that is played live.
    pub fn live(rate: u32) -> Self {
        Synth { live: true, ..Self::new(rate) }
    }

    /// The one a vocoder sings with: nobody hears its level, and a dark sound lifted to that of the others would not be dark in the bands.
    pub fn carrier(rate: u32) -> Self {
        Synth { carrier: true, ..Self::new(rate) }
    }

    /// The sound to move toward: a knob turns.
    pub fn set_sound(&mut self, s: Sound) {
        self.target = s;
        if self.swap.is_none() {
            self.cur.0[INSTRUMENT] = s.0[INSTRUMENT];
            self.cur.0[SAMPLE_ID] = s.0[SAMPLE_ID];
            self.even_out();
        }
    }

    /// Another sound is picked: the old one stops, and the keys that are down start again in this one as soon as it is ready.
    pub fn swap_to(&mut self, s: Sound) {
        self.target = s;
        self.swap.get_or_insert(self.swap_len());
    }

    fn swap_len(&self) -> usize {
        (SWAP_SECS * self.rate) as usize
    }

    /// Live, before each block: how many samples of the old sound are left to fade out (0: none does).
    pub fn fading(&mut self) -> usize {
        if self.stand_in && self.swap.is_none() && self.ready() {
            self.swap = Some(self.swap_len());
        }
        self.swap.unwrap_or(0)
    }

    /// What `target` plays is there.
    fn ready(&self) -> bool {
        match (self.target.sample(), self.target.instrument()) {
            (0, slot) => self.bank.is_ready(slot),
            (id, _) => Samples::global().inst(id).is_some(),
        }
    }

    /// What `target` plays is being read.
    fn loading(&self) -> bool {
        match (self.target.sample(), self.target.instrument()) {
            (0, slot) => self.bank.is_loading(slot),
            (id, _) => Samples::global().is_loading(id),
        }
    }

    /// The new sound is there: the keys that are down start again.
    fn restart(&mut self) {
        (self.swap, self.stand_in, self.slide_left) = (None, false, 0);
        self.cur = self.target;
        self.even_out();
        for key in 0..128u8 {
            if let Some(s) = self.struck[key as usize] {
                self.last_freq = 0.0; // no glide from the old sound
                self.strike(key, s);
            }
        }
    }

    /// The level of every note for the settings of `target`.
    fn even_out(&mut self) {
        if self.tone.is_of(&self.target) {
            return;
        }
        self.tone = Tone::new(&self.target);
        self.sync_sample();
        for i in 0..VOICES {
            if !self.voices[i].is_free() {
                self.even_voice(i);
            }
        }
    }

    fn even_voice(&mut self, i: usize) {
        let (src, start, hz, role) = self.voices[i].plays();
        let to = self.even(&src, start, hz, role);
        self.voices[i].even_out(to);
    }

    /// What makes a note as loud as any other (see `even`).
    fn even(&self, src: &Src, start: f32, hz: f32, role: Role) -> f32 {
        let inst = if src.slot == SAMPLE_SLOT { self.sample.as_ref().map(|(_, a)| &**a) } else { self.bank.get(src.slot).filter(|_| src.slot != 0) };
        if self.carrier && inst.is_none() {
            return 1.0;
        }
        let (oct, sub) = placed(&self.target, role);
        let gain = |src: &Src, start, hz| self.tone.gain(hz, start, src, inst, oct, sub);
        match inst {
            // The pieces of a kit are not all as loud: half of the way to its snare.
            Some(i) if src.slot == gm::KIT => {
                let snare = key_freq(SNARE);
                (gain(src, start, hz) * gain(&i.pick(gm::KIT, SNARE, KIT_TOUCH), snare, snare)).sqrt()
            }
            _ => gain(src, start, hz),
        }
    }

    /// Everything that sounds is gone at once, down to the last echo.
    fn cut(&mut self) {
        self.voices.iter_mut().for_each(Voice::stop);
        for p in [&mut self.whole, &mut self.front] {
            p.fx.clear();
            p.mouth = Mouth::new(self.rate);
        }
        (self.places.cut, self.places.dip) = Default::default();
    }

    /// The note of `key` starts.
    fn strike(&mut self, key: u8, s: Struck) {
        let (k, by) = self.shift(key);
        self.shifted[key as usize & 127] = by;
        let role = self.role_of(key, s.velocity);
        if role == Role::Back {
            self.least = if s.near.is_some() { LEAST_NEAR } else { LEAST };
        }
        self.note_on(k, s.velocity.clamp(1, 127), role, s.soft, s.ease, s.near.unwrap_or(100));
        self.at_level(key);
        if s.cents != 0 {
            self.bend_key(key, s.cents);
        }
    }

    fn bend_key(&mut self, key: u8, cents: i16) {
        let k = self.shifted_key(key);
        self.voices.iter_mut().filter(|v| (v.is_held() || v.is_pending()) && v.key == k).for_each(|v| v.bend_to(cents as f32));
    }

    /// Takes the sound at once (a new track, no slide from the old settings).
    pub fn jump_to(&mut self, s: Sound) {
        self.target = s;
        if self.swap.is_none() {
            self.cur = s;
            self.even_out();
        }
    }

    /// Notes still sounding (held or dying away).
    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|v| !v.is_free()).count()
    }

    /// The keys held, in order.
    #[cfg(test)]
    pub fn held(&self) -> Vec<u8> {
        let mut k: Vec<u8> = self.voices.iter().filter(|v| v.is_held() || v.is_pending()).map(|v| v.key).collect();
        k.sort_unstable();
        k
    }

    /// The gains of the melody and of what is under it now.
    #[cfg(test)]
    pub fn gains(&self) -> [f32; 2] {
        [self.lead.gain, self.under.gain].map(|g| g * self.limiter.gain)
    }

    /// `key` moved by the Octave setting (a drum kit is not moved: each key is another drum).
    fn shift(&self, key: u8) -> (u8, i8) {
        let by = if self.target.0[INSTRUMENT].round() as u8 == gm::KIT { 0 } else { self.target.0[OCTAVE].round() as i32 * 12 };
        ((key as i32 + by).clamp(0, 127) as u8, by as i8)
    }

    /// The place of a note played at `key` (before the Octave setting) with `velocity`. Drums have none: a low key is another drum, not a bass.
    fn role_of(&self, key: u8, velocity: u8) -> Role {
        match key {
            _ if self.target.0[INSTRUMENT].round() as u8 == gm::KIT => Role::Front,
            ..BASS_BELOW => Role::Bass,
            _ if velocity < FRONT_VELOCITY => Role::Back,
            _ => Role::Front,
        }
    }

    /// `key` as it was moved when it went down.
    fn shifted_key(&self, key: u8) -> u8 {
        (key as i32 + self.shifted[key as usize & 127] as i32).clamp(0, 127) as u8
    }

    pub fn event(&mut self, e: NoteEvent) {
        match e {
            NoteEvent::NoteOn { key, velocity } => {
                let soft = self.soft & 1 << (key & 127) != 0;
                self.soft &= !(1 << (key & 127));
                let near = self.near & 1 << (key & 127) != 0;
                self.near &= !(1 << (key & 127));
                let ease = std::mem::take(&mut self.ease[key as usize & 127]);
                let s = Struck { velocity, soft, near: near.then_some(self.near_loud[key as usize & 127]), ease, cents: 0 };
                self.struck[key as usize & 127] = Some(s);
                if self.live && self.swap.is_none() && self.loading() {
                    self.swap = Some(self.swap_len());
                }
                if self.swap.is_none() {
                    self.strike(key, s);
                }
            }
            NoteEvent::NoteOff { key } => {
                self.levels[key as usize & 127] = 1.0;
                self.struck[key as usize & 127] = None;
                let k = self.shifted_key(key);
                self.voices.iter_mut().filter(|v| v.key == k).for_each(Voice::note_off);
            }
            NoteEvent::Slide { from, to, ms } => {
                self.levels[to as usize & 127] = std::mem::replace(&mut self.levels[from as usize & 127], 1.0);
                let s = self.struck[from as usize & 127].take();
                self.struck[to as usize & 127] = s.or(Some(Struck { velocity: SLID_IN, soft: false, near: None, ease: 0, cents: 0 }));
                if self.swap.is_some() {
                    return;
                }
                let (from, (k, by)) = (self.shifted_key(from), self.shift(to));
                self.shifted[to as usize & 127] = by;
                self.slide(from, k, ms, self.role_of(to, SLID_IN));
                self.at_level(to);
            }
            NoteEvent::Level { key, by } => {
                self.levels[key as usize & 127] = by;
                self.at_level(key);
            }
            NoteEvent::Pitch(b) => self.bend = b.clamp(-1.0, 1.0),
            NoteEvent::Expression(x) => self.expression = x.clamp(0.0, MAX_EXPRESSION),
            NoteEvent::Brightness(x) => self.bright = x.clamp(0.0, 1.0),
            NoteEvent::Hold(on) => self.hold = on,
            NoteEvent::Bend { key, cents } => {
                if let Some(s) = &mut self.struck[key as usize & 127] {
                    s.cents = cents;
                }
                self.bend_key(key, cents);
            }
            NoteEvent::Soft(key) => self.soft |= 1 << (key & 127),
            NoteEvent::Near(key, loud) => {
                self.near |= 1 << (key & 127);
                self.near_loud[key as usize & 127] = loud;
            }
            NoteEvent::Ease { key, ms } => self.ease[key as usize & 127] = ms,
            NoteEvent::Cut(key) => {
                let k = self.shifted_key(key);
                self.voices.iter_mut().filter(|v| !v.is_held() && v.key == k).for_each(Voice::choke);
            }
            NoteEvent::Fade { key, ms } => {
                let k = self.shifted_key(key);
                self.voices.iter_mut().filter(|v| !v.is_held() && v.key == k).for_each(|v| v.cross(ms as f32 * 0.001));
            }
            NoteEvent::Drop(on) => self.brake.down = on,
            NoteEvent::Stop => {
                self.struck = [None; 128];
                self.cut();
            }
        }
    }

    /// The note held on `key` goes to its level.
    fn at_level(&mut self, key: u8) {
        let (k, by) = (self.shifted_key(key), self.levels[key as usize & 127]);
        self.voices.iter_mut().filter(|v| (v.is_held() || v.is_pending()) && v.key == k).for_each(|v| v.level_to(by));
    }

    /// Takes the audio of the sample the sound names (none while it is still being read, or when it can't be).
    fn sync_sample(&mut self) {
        let id = self.cur.0[SAMPLE_ID] as u32;
        if id == 0 {
            self.sample = None;
        } else if self.sample.as_ref().is_none_or(|(i, _)| *i != id) {
            self.sample = Samples::global().inst(id).map(|a| (id, a));
        }
    }

    fn note_on(&mut self, key: u8, velocity: u8, role: Role, soft: bool, ease: u8, loud: u8) {
        let freq = key_freq(key);
        let slot = self.cur.0[INSTRUMENT].round() as u8;
        self.sync_sample();
        let (inst, src) = if self.cur.0[SAMPLE_ID] as u32 > 0 {
            // A sample sound whose audio is not there (still being read, file missing) is silent: the oscillator does not stand in.
            let Some((_, i)) = &self.sample else { return self.stand_in = self.live };
            let (inst, pcm) = (&**i, &i.pcm[0]);
            (Some(inst), Src { slot: SAMPLE_SLOT, n: 1, zones: [0; MAX_LAYERS], over: Some(sample::zone(&self.cur, pcm.data.len(), pcm.rate)) })
        } else {
            // A recorded instrument that is not ready (bank missing, still decoding) sounds as the oscillator for this note.
            let inst = self.bank.get(slot).filter(|_| slot != 0);
            self.stand_in = self.live && slot != 0 && inst.is_none();
            (inst, inst.map_or(Src::OSC, |i| i.pick(slot, key, velocity)))
        };
        if inst.is_some() {
            // An exclusive class (the hi-hat) cuts the notes of the same class that still sound.
            let class = src.zones[..src.n as usize].iter().map(|&z| inst.map_or(0, |i| i.zones[z as usize].excl)).find(|&c| c != 0);
            if let Some(class) = class {
                self.voices.iter_mut().filter(|v| v.source() == (slot, class)).for_each(Voice::choke);
            }
        }
        if self.target.0[CLARITY] > 0.5 {
            // One bass at a time; a new chord does not ring over the tail of the last one.
            let back = BACK_FADE.min(self.cur.0[RELEASE] * 0.001); // never longer than the sound's own release
            for v in self.voices.iter_mut().filter(|v| v.role == role && !v.crosses) {
                match role {
                    Role::Bass => v.fade(BASS_FADE),
                    Role::Back if !v.is_held() => v.fade(back),
                    _ => {}
                }
            }
        }
        let from = if self.cur.0[GLIDE] > 0.5 && self.last_freq > 0.0 { self.last_freq } else { freq };
        self.last_freq = freq;
        self.notes += 1;
        // A free voice, else the oldest one that no other note waits for (one whose key is up first: a held note is the last to go), else the oldest.
        let pick = self
            .voices
            .iter()
            .position(Voice::is_free)
            .or_else(|| (0..VOICES).filter(|&i| !self.voices[i].is_pending()).min_by_key(|&i| (self.voices[i].is_held(), self.voices[i].age)))
            .or_else(|| (0..VOICES).min_by_key(|&i| self.voices[i].age));
        let even = self.even(&src, freq, freq, role);
        if let Some(i) = pick {
            self.voices[i].note_on(key, velocity, freq, from, self.notes, self.rate, src, role, self.hold && slot != gm::KIT, inst, even);
            if soft {
                self.voices[i].soften();
            }
            if loud != 100 {
                self.voices[i].louder(loud as f32 / 100.0);
            }
            if ease > 0 {
                self.voices[i].ease_in(1000.0 / (ease as f32 * self.rate));
            }
        }
    }

    /// The held note `from` goes on at `to`: same voice, same envelope, the pitch slides over `ms`.
    fn slide(&mut self, from: u8, to: u8, ms: u8, role: Role) {
        let samples = (ms.max(1) as f32 * 0.001 * self.rate).max(1.0);
        let freq = key_freq(to);
        self.last_freq = freq;
        let mut moved = false;
        for i in 0..VOICES {
            let v = &mut self.voices[i];
            if (v.is_held() || v.is_pending()) && v.key == from {
                v.slide(to, freq, 1.0 - (-SLIDE_TO / samples).exp());
                self.even_voice(i);
                moved = true;
            }
        }
        if moved {
            self.slide_left = samples as usize;
            self.slide_k = 1.0 - (-SLIDE_TO * CHUNK as f32 / samples).exp();
        } else {
            // The note was stolen meanwhile: it starts again at the new key.
            self.note_on(to, SLID_IN, role, false, 0, 100);
        }
    }

    /// The settings one chunk of samples is made with.
    fn ctx(&self, held: [usize; 3]) -> Ctx {
        let s = &self.cur.0;
        let samples = |ms: f32| (ms * 0.001 * self.rate).max(1.0);
        let duty = 0.5 - 0.4 * s[PULSE].max((s[SHAPE] - 1.0) * 3.0);
        let clarity = s[CLARITY];
        let back = self.places.over_bass.max(self.places.under_front);
        Ctx {
            rate: self.rate,
            shape: s[SHAPE],
            // With Clarity a swell brings overtones too: a pure tone has nothing for the filter to open.
            metal: s[METAL] * (1.0 + (self.bright_now - 0.5) * 2.0 * clarity),
            // With Clarity a harmonic of the note, so chords ring instead of clashing.
            ratio: s[RATIO] + (s[RATIO].floor() - s[RATIO]) * clarity,
            noise: s[NOISE],
            cutoff_oct: s[BRIGHTNESS] * ((18_000.0f32 / 30.0).log2() + (self.bright_now - 0.5) * VOICE_OCT),
            k: 1.0 / (0.7 + s[RESONANCE] * s[RESONANCE] * 9.0),
            movement_oct: s[MOVEMENT] * 6.0,
            attack_inc: 1.0 / samples(s[ATTACK]),
            decay_coef: (-4.6 / samples(s[DECAY])).exp(),
            sustain: s[SUSTAIN],
            release_coef: (-4.6 / samples(s[RELEASE])).exp(),
            vib_cents: s[VIBRATO] * 60.0,
            tremolo: s[TREMOLO] * TREMOLO_MAX,
            start_bend: s[START_BEND],
            lfo_inc: VIBRATO_HZ / self.rate,
            glide: if s[GLIDE] > 0.5 { 1.0 - (-3.0 / samples(s[GLIDE])).exp() } else { 1.0 },
            bend: (self.bend_now * BEND_RANGE / 12.0).exp2(),
            unison: s[UNISON],
            fenv: s[FENV],
            width: s[WIDTH],
            duty,
            duty_gain: 0.5 / (duty * (1.0 - duty)).sqrt(),
            bloom: s[BLOOM],
            clarity,
            drive: s[DRIVE] * clarity,
            role_oct: [0.0, BACK_OCT * back * clarity, BASS_OCT * clarity],
            role_sub: [Role::Front, Role::Back, Role::Bass].map(|r| role_sub(r, s[SUB], clarity, held[r as usize] < 2)),
        }
    }

    /// How many notes each role holds; the places move toward where these put them.
    fn place(&mut self, clarity: f32) -> [usize; 3] {
        let mut held = [0; 3];
        self.voices.iter().filter(|v| v.is_held()).for_each(|v| held[v.role as usize] += 1);
        let [front, back, bass] = held;
        let p = &mut self.places;
        for (role, n) in [(Role::Front, front), (Role::Back, back)] {
            let g = &mut p.gain[role as usize];
            let to = (n.max(1) as f32).powf(STACK[role as usize] * clarity);
            if n > 0 {
                // Nothing there but what starts now: no slide from the last one's gain.
                let fresh = !self.voices.iter().any(|v| v.role == role && !v.is_free() && !v.is_new());
                *g = if fresh { to } else { *g + (to - *g) * MIX_SMOOTH };
            }
        }
        p.over_bass += ((bass > 0) as u8 as f32 - p.over_bass) * MIX_SMOOTH;
        if bass > 0 {
            p.bass_gain += (if front + back > 0 { BASS_GAIN } else { BASS_ALONE } - p.bass_gain) * MIX_SMOOTH;
        }
        p.under_front += ((front > 0 && back > 0) as u8 as f32 - p.under_front) * MIX_SMOOTH;
        held
    }

    /// Fills `left` and `right` (the same length) with the next samples.
    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        let n = left.len().min(right.len());
        self.sync_sample();
        let mut at = 0;
        while at < n {
            if self.swap == Some(0) && !self.loading() {
                self.restart();
            }
            let len = CHUNK.min(n - at).min(self.swap.filter(|left| *left > 0).unwrap_or(CHUNK));
            // The old sound goes out as it was.
            for (i, (c, t)) in self.cur.0.iter_mut().zip(self.target.0).enumerate().filter(|_| self.swap.is_none()) {
                *c = if i == INSTRUMENT || i == SAMPLE_ID { t } else { *c + (t - *c) * SMOOTH };
            }
            let k = if self.slide_left > 0 { self.slide_k } else { CONTROL_SMOOTH };
            self.slide_left = self.slide_left.saturating_sub(len);
            self.bend_now += (self.bend - self.bend_now) * k;
            self.expression_now += (self.expression - self.expression_now) * CONTROL_SMOOTH;
            self.bright_now += (self.bright - self.bright_now) * CONTROL_SMOOTH;
            let clarity = self.cur.0[CLARITY];
            let clear = clarity > 0.001;
            let held = self.place(clarity);
            let ctx = self.ctx(held);
            let rest = self.voices.iter().all(Voice::is_free);
            // Left and right of each role; without Clarity every note is in front.
            let mut bus = [[[0.0f32; CHUNK]; 2]; 3];
            let mut melody = [[0.0f32; CHUNK]; 2];
            let lib = Lib { bank: &self.bank, sample: self.sample.as_ref().map(|(_, a)| &**a) };
            for v in &mut self.voices {
                let role = v.role; // a note that takes over from another changes it on the way
                let mut one = [[0.0f32; CHUNK]; 2];
                let [l, r] = &mut one;
                v.render([&mut l[..len], &mut r[..len]], &ctx, &lib);
                let add = |to: &mut [[f32; CHUNK]; 2]| to.iter_mut().zip(&one).for_each(|(to, one)| to.iter_mut().zip(one).for_each(|(a, b)| *a += b));
                add(&mut bus[if clear { role as usize } else { 0 }]);
                if role == Role::Front {
                    add(&mut melody);
                }
            }
            let s = &self.cur.0;
            let gain = volume(s[VOLUME]) * self.expression_now;
            // With Clarity each note has its own drive (see `Ctx::drive`), and the sum less.
            let drive = s[DRIVE] * (1.0 - clarity);
            let p = &mut self.places;
            let cut = CUT.map(|hz| Coef::new(NO_CUT * (hz / NO_CUT).powf(p.over_bass * clarity), 0.7, self.rate));
            let (dip, dip_gain) = (Coef::new(DIP_HZ, 0.5, self.rate), 1.0 - (1.0 - DIP) * p.under_front * clarity);
            // Pan is a balance: the side it leans away from gets quieter, the centre leaves both as they are.
            let wet = fx::even(s[ECHO], s[REVERB], s[CHORUS]);
            let (pan_l, pan_r) = ((1.0 - s[PAN].max(0.0)) * wet, (1.0 + s[PAN].min(0.0)) * wet);
            let (bass_gain, back_gain) = (1.0 - (1.0 - p.bass_gain) * clarity, p.gain[1] * (1.0 + (BACK_GAIN - 1.0) * clarity * p.over_bass.max(p.under_front)));
            for i in 0..len {
                let mut x = [bus[0][0][i], bus[0][1][i]];
                let mut front = [melody[0][i], melody[1][i]];
                let mut echoes = [None; 2];
                let mut bass = 0.0;
                if clear {
                    for c in 0..2 {
                        front[c] = p.cut[0][c].high(&cut[0], x[c] * p.gain[0]);
                        let back = p.cut[1][c].high(&cut[1], bus[1][c][i] * back_gain);
                        x[c] = front[c] + p.dip[c].bell(&dip, back, dip_gain);
                    }
                    let low = bus[2][0][i] * bass_gain;
                    bass = low * clarity * gain;
                    x = x.map(|x| x + low * (1.0 - clarity));
                    // A chord with something over or under it is not in the echo: only the melody answers itself.
                    let dry = clarity * p.over_bass.max(p.under_front);
                    let lead = (front[0] + front[1]) * 0.5;
                    echoes = [Some((x[0] + x[1]) * 0.5 * (1.0 - dry) + lead * dry), Some(lead)];
                }
                if self.apart.is_none() && (x != front || echoes[0] != echoes[1]) {
                    self.front.copy(&self.whole);
                    self.apart = Some(0);
                }
                let (l, r) = self.whole.tick(x, echoes[0], s, gain, drive);
                let front = match &mut self.apart {
                    None => (l, r),
                    Some(quiet) => {
                        let front = self.front.tick(front, echoes[1], s, gain, drive);
                        let silent = rest && [l, r, front.0, front.1].iter().all(|v| v.abs() < 1e-7);
                        *quiet = if silent { *quiet + 1 } else { 0 };
                        // A second: longer than the longest line, nothing is left in either.
                        if *quiet > self.rate as usize {
                            self.apart = None;
                        }
                        front
                    }
                };
                let (all, front) = ([(l + bass) * pan_l, (r + bass) * pan_r], [front.0 * pan_l, front.1 * pan_r]);
                let lead = self.lead.follow(CEILING / front[0].abs().max(front[1].abs()).max(CEILING));
                let fits = [0, 1].map(|c| {
                    let (over, under) = (front[c] * lead, all[c] - front[c]);
                    let (sum, top) = (over + under, CEILING * GIVE);
                    if sum.abs() <= top { 1.0 } else { (top.copysign(sum) - over) / under }
                });
                let under = self.under.follow(fits[0].min(fits[1]).max(lead * self.least));
                // At full gain this is `all`, bit for bit.
                let [l, r] = [0, 1].map(|c| all[c] * lead - (all[c] - front[c]) * (lead - under));
                (left[at + i], right[at + i]) = self.limiter.tick(l, r);
            }
            self.brake.run(&mut left[at..at + len], &mut right[at..at + len]);
            if let Some(left_over) = self.swap.filter(|n| *n > 0) {
                let to = self.swap_len();
                for i in 0..len {
                    let g = swap_gain(left_over - i, to);
                    (left[at + i], right[at + i]) = (left[at + i] * g, right[at + i] * g);
                }
                self.swap = Some(left_over - len);
                if left_over == len {
                    self.cut();
                }
            }
            at += len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// E11: the melody's own path is left out while it would do the same as the whole's. Nothing is heard of it, and an idle synth costs half.
    #[test]
    fn the_second_path_only_runs_when_something_lies_under_the_melody() {
        use super::super::params::index;
        for clarity in [0.0, 1.0] {
            let mut sound = Sound::default();
            for (k, v) in [("echo", 0.4), ("reverb", 0.3), ("chorus", 0.3), ("clarity", clarity)] {
                sound.set(index(k), v);
            }
            let (mut a, mut b) = (Synth::new(48_000), Synth::new(48_000));
            let mut ran = [0; 2];
            for s in [&mut a, &mut b] {
                s.jump_to(sound);
            }
            for i in 0..400 {
                let e = match i {
                    20 => vec![NoteEvent::NoteOn { key: 76, velocity: 115 }],
                    60 => vec![NoteEvent::Soft(40), NoteEvent::NoteOn { key: 40, velocity: 75 }, NoteEvent::NoteOn { key: 60, velocity: 60 }],
                    120 => [40, 60, 76].map(|key| NoteEvent::NoteOff { key }).into(),
                    _ => vec![],
                };
                b.apart.get_or_insert(0); // always both, as before
                let mut out = [[0.0f32; 480]; 4];
                let [al, ar, bl, br] = &mut out;
                for e in e {
                    a.event(e);
                    b.event(e);
                }
                a.render(al, ar);
                b.render(bl, br);
                assert!(al == bl && ar == br, "clarity {clarity}, at {i}");
                ran[(i >= 60) as usize] += a.apart.is_some() as usize;
            }
            assert!(ran[0] == 0 && ran[1] > 60, "{ran:?}");
        }
    }

    const RATE: u32 = 48_000;

    fn render(s: &mut Synth, n: usize) -> Vec<f32> {
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        s.render(&mut l, &mut r);
        l
    }

    fn sound(f: impl FnOnce(&mut Sound)) -> Sound {
        let mut s = Sound::default();
        f(&mut s);
        s
    }

    /// Zero crossings per second of the middle of `x`.
    fn pitch(x: &[f32]) -> f32 {
        let x = &x[x.len() / 4..];
        let crossings = x.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        crossings as f32 / (x.len() as f32 / RATE as f32)
    }

    fn max_jump(x: &[f32]) -> f32 {
        x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn a4_is_440_hz() {
        for shape in [0.0, 0.33, 0.66, 1.0] {
            let mut s = Synth::new(RATE);
            s.jump_to(sound(|s| {
                s.set(SHAPE, shape);
                s.set(BRIGHTNESS, 1.0);
            }));
            s.event(NoteEvent::NoteOn { key: 69, velocity: 100 });
            let x = render(&mut s, RATE as usize);
            let hz = pitch(&x);
            assert!((hz - 440.0).abs() < 4.4, "shape {shape}: {hz} Hz");
            assert!(x.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
        }
    }

    #[test]
    fn no_click_on_note_on_off_and_steal() {
        // Sines at 80 to 260 Hz step 0.01 per sample at most; a note that starts or stops abruptly steps about 0.3.
        let mut s = Synth::new(RATE);
        s.jump_to(sound(|s| {
            s.set(SHAPE, 0.0);
            s.set(ATTACK, 1.0);
            s.set(RELEASE, 5.0);
            s.set(BRIGHTNESS, 1.0);
        }));
        let mut all = Vec::new();
        s.event(NoteEvent::NoteOn { key: 60, velocity: 127 });
        all.extend(render(&mut s, 4800));
        s.event(NoteEvent::NoteOff { key: 60 });
        all.extend(render(&mut s, 4800));
        // past 10 voices: the oldest are stolen
        for k in 0..14u8 {
            s.event(NoteEvent::NoteOn { key: 40 + k, velocity: 127 });
            all.extend(render(&mut s, 480));
        }
        assert_eq!(s.active_voices(), VOICES, "voices past 10 steal the oldest");
        let step = max_jump(&all);
        assert!(step < 0.1, "max jump {step}");
    }

    /// A plain synth sound with a long release, echo and reverb, and the same made of a sample at another pitch (still to be read).
    fn two_sounds(name: &str) -> (Sound, Sound, impl Fn()) {
        use super::super::sample::{pcm_of, SampleRef};
        let r = SampleRef { path: format!("swap-{name}.wav").into(), rate: RATE, channels: 1, start: 0, end: RATE as u64 * 2 };
        let id = Samples::global().intern(&r);
        let old = sound(|s| [(SHAPE, 0.0), (BRIGHTNESS, 1.0), (SUSTAIN, 1.0), (RELEASE, 3000.0), (ECHO, 0.5), (REVERB, 0.5)].into_iter().for_each(|(i, v)| s.set(i, v)));
        let mut new = Sound::default();
        new.pick_sample(id);
        let load = move || {
            let x: Vec<f32> = (0..RATE * 2).map(|i| (i as f32 * 880.0 / RATE as f32 * std::f32::consts::TAU).sin() * 0.5).collect();
            assert_eq!(Samples::global().put(&r, pcm_of(&[&x], RATE)), id);
        };
        (old, new, load)
    }

    fn peak(x: &[f32]) -> f32 {
        x.iter().fold(0.0, |m, v| m.max(v.abs()))
    }

    #[test]
    fn a_held_note_starts_again_in_the_sound_picked_once_it_is_ready() {
        let (old, new, load) = two_sounds("held");
        let mut s = Synth::live(RATE);
        s.jump_to(old);
        let on = |key| NoteEvent::NoteOn { key, velocity: 100 };
        for e in [NoteEvent::Hold(true), on(60), NoteEvent::Level { key: 60, by: 0.5 }, NoteEvent::Bend { key: 60, cents: 100 }, on(64), on(67), NoteEvent::Slide { from: 67, to: 72, ms: 20 }] {
            s.event(e);
        }
        let before = render(&mut s, 9600);
        s.swap_to(new);
        let gone = render(&mut s, 960);
        let quiet = render(&mut s, 9600);
        assert!(peak(&gone[..200]) > 0.5 * peak(&before) && max_jump(&gone) < 1.5 * max_jump(&before), "it fades, no click");
        assert!(peak(&quiet) == 0.0, "silence while it is read, no echo: {}", peak(&quiet));
        // Let go meanwhile: it does not start. Struck meanwhile: it waits too.
        s.event(NoteEvent::NoteOff { key: 64 });
        s.event(on(76));
        assert!(peak(&render(&mut s, 960)) == 0.0);
        load();
        let x = render(&mut s, 9600);
        assert!(peak(&x) > 0.05 && max_jump(&x[..64]) < 0.05);
        assert_eq!(s.held(), [60, 72, 76]);
        assert_eq!(s.struck.iter().flatten().map(|s| s.cents).collect::<Vec<_>>(), [100, 0, 0]);
        [72, 76].into_iter().for_each(|key| s.event(NoteEvent::NoteOff { key }));
        render(&mut s, RATE as usize);
        let hz = pitch(&render(&mut s, 24_000));
        assert!((hz - 880.0 * (1.0f32 / 12.0).exp2()).abs() < 8.0, "a semitone up, as it was bent: {hz}");
        s.event(NoteEvent::NoteOff { key: 60 });
        render(&mut s, RATE as usize * 2);
        assert_eq!(s.active_voices(), 0, "nothing stuck");
    }

    #[test]
    fn a_note_is_as_loud_after_the_sound_is_picked_as_struck_in_it() {
        let (old, new, load) = two_sounds("loud");
        load();
        let level = |swap: bool| {
            let mut s = Synth::live(RATE);
            s.jump_to(if swap { old } else { new });
            for e in [NoteEvent::Hold(true), NoteEvent::Near(60, 100), NoteEvent::Level { key: 60, by: 0.5 }, NoteEvent::NoteOn { key: 60, velocity: 80 }] {
                s.event(e);
            }
            if swap {
                render(&mut s, 4800);
                s.swap_to(new);
                render(&mut s, 960);
            }
            render(&mut s, 24_000)
        };
        let (a, b) = (level(true), level(false));
        assert!((peak(&a[12_000..]) / peak(&b[12_000..]) - 1.0).abs() < 0.02);
    }

    #[test]
    fn sounds_picked_quickly_neither_pile_up_nor_click() {
        let (old, new, load) = two_sounds("quick");
        load();
        for every in [240, 960, 1500, 4800] {
            let mut s = Synth::live(RATE);
            s.jump_to(old);
            [60, 64, 67].into_iter().for_each(|key| s.event(NoteEvent::NoteOn { key, velocity: 100 }));
            let mut x = render(&mut s, 9600);
            for i in 0..40 {
                s.swap_to(if i % 2 == 0 { new } else { old });
                x.extend(render(&mut s, every));
                assert!(s.active_voices() <= 3, "{}", s.active_voices());
            }
            x.extend(render(&mut s, 9600));
            assert_eq!((s.held(), s.active_voices()), (vec![60, 64, 67], 3));
            assert!(max_jump(&x) < 0.2 && peak(&x[x.len() - 4800..]) > 0.05, "every {every}: {}", max_jump(&x));
        }
    }

    /// The instruments were not on disk, or a sample came back: the note held in what stood in for it starts again.
    #[test]
    fn a_file_that_finishes_loading_starts_the_held_note_again() {
        let mut s = Synth::live(RATE);
        s.bank = super::super::bank_tests::sine_bank("swap-late", false);
        let slot = 1.0;
        s.jump_to(sound(|s| s.set(INSTRUMENT, slot)));
        s.event(NoteEvent::NoteOn { key: 60, velocity: 100 });
        render(&mut s, 4800);
        assert!(s.fading() == 0 && s.voices.iter().any(|v| v.is_held() && v.source().0 == 0), "the oscillator");
        s.bank.load(1);
        assert!(s.fading() > 0);
        render(&mut s, 4800);
        assert!(s.fading() == 0 && s.held() == [60] && s.voices.iter().any(|v| v.is_held() && v.source().0 == 1));
    }

    #[test]
    fn a_knob_does_not_cut_what_is_held() {
        let mut s = Synth::live(RATE);
        s.jump_to(sine_sound());
        s.event(NoteEvent::NoteOn { key: 69, velocity: 100 });
        render(&mut s, 9600);
        let mut x = Vec::new();
        for i in 0..20 {
            s.set_sound(sound(|s| [(SHAPE, 0.0), (BRIGHTNESS, 1.0 - i as f32 * 0.01), (SUSTAIN, 1.0)].into_iter().for_each(|(i, v)| s.set(i, v))));
            assert_eq!(s.fading(), 0);
            x.extend(render(&mut s, 960));
        }
        assert!(x.chunks(480).all(|c| peak(c) > 0.7 * peak(&x)));
    }

    #[test]
    fn a_tap_while_every_voice_is_busy_does_not_stay_stuck() {
        let mut s = Synth::new(RATE);
        s.jump_to(sound(|s| s.set(RELEASE, 5.0)));
        for key in 50..50 + VOICES as u8 {
            s.event(NoteEvent::NoteOn { key, velocity: 100 });
        }
        render(&mut s, 4800);
        s.event(NoteEvent::NoteOn { key: 80, velocity: 100 });
        render(&mut s, 48); // 1 ms: the voice it takes is still fading
        for key in (50..50 + VOICES as u8).chain([80]) {
            s.event(NoteEvent::NoteOff { key });
        }
        render(&mut s, RATE as usize);
        assert!(!s.voices.iter().any(Voice::is_held), "every key is up");
    }

    #[test]
    fn a_note_struck_after_a_cancelled_one_takes_its_voice_not_a_held_one() {
        let mut s = Synth::new(RATE);
        s.jump_to(sound(|s| s.set(RELEASE, 5.0)));
        let on = |key| NoteEvent::NoteOn { key, velocity: 100 };
        (50..60).for_each(|key| s.event(on(key)));
        render(&mut s, 4800);
        [NoteEvent::NoteOff { key: 59 }, on(80), NoteEvent::NoteOff { key: 80 }, on(81)].into_iter().for_each(|e| s.event(e));
        assert_eq!(s.held(), [50, 51, 52, 53, 54, 55, 56, 57, 58, 81]);
    }

    #[test]
    fn stolen_voice_is_the_oldest_and_notes_end() {
        let mut s = Synth::new(RATE);
        s.jump_to(Sound::default());
        for k in 0..12u8 {
            s.event(NoteEvent::NoteOn { key: 50 + k, velocity: 100 });
            render(&mut s, 2000);
        }
        let mut keys: Vec<u8> = s.voices.iter().map(|v| v.key).collect();
        keys.sort_unstable();
        assert_eq!(keys, (52..62).collect::<Vec<u8>>(), "keys 50 and 51 were the oldest");
        for k in 52..62u8 {
            s.event(NoteEvent::NoteOff { key: k });
        }
        render(&mut s, RATE as usize * 3);
        assert_eq!(s.active_voices(), 0);
    }

    fn sine_sound() -> Sound {
        sound(|s| {
            s.set(SHAPE, 0.0);
            s.set(BRIGHTNESS, 1.0);
            s.set(ATTACK, 1.0);
            s.set(SUSTAIN, 1.0);
        })
    }

    #[test]
    fn the_pitch_wheel_bends_a_held_note_and_a_released_one_keeps_its_pitch() {
        let mut s = Synth::new(RATE);
        s.jump_to(sine_sound());
        s.event(NoteEvent::NoteOn { key: 69, velocity: 100 });
        render(&mut s, 4800);
        // +1 octave is the full wheel: the 440 Hz note sounds at 880 Hz
        s.event(NoteEvent::Pitch(1.0));
        render(&mut s, 2400); // the wheel settles
        let up = render(&mut s, RATE as usize / 2);
        assert!((pitch(&up) - 880.0).abs() < 9.0, "{} Hz", pitch(&up));
        // +50 cents: 440 * 2^(1/24) = 452.9 Hz
        s.event(NoteEvent::Pitch(50.0 / (BEND_RANGE * 100.0)));
        render(&mut s, 2400);
        let half = render(&mut s, RATE as usize);
        assert!((pitch(&half) - 452.9).abs() < 3.0, "{} Hz", pitch(&half));
        // released, then a new note and a new wheel position: the released voice does not follow it
        s.event(NoteEvent::NoteOff { key: 69 });
        s.event(NoteEvent::Pitch(0.0));
        s.event(NoteEvent::NoteOn { key: 57, velocity: 100 });
        let both = render(&mut s, RATE as usize / 4);
        assert!(both.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
        assert_eq!(s.voices.iter().filter(|v| v.is_held()).count(), 1);
    }

    #[test]
    fn a_slide_moves_the_held_note_without_a_new_attack_or_a_click() {
        let mut s = Synth::new(RATE);
        s.jump_to(sine_sound());
        s.event(NoteEvent::NoteOn { key: 57, velocity: 100 });
        let mut all = render(&mut s, 4800);
        s.event(NoteEvent::Slide { from: 57, to: 59, ms: 40 });
        assert_eq!(s.voices.iter().filter(|v| v.is_held()).count(), 1, "still one voice");
        all.extend(render(&mut s, 4800));
        let after = render(&mut s, RATE as usize / 2);
        assert!((pitch(&after) - key_freq(59)).abs() < 3.0, "{} Hz", pitch(&after));
        assert!(max_jump(&all) < 0.04, "max jump {}", max_jump(&all));
        // The note now answers to its new key, with the Octave setting too.
        s.event(NoteEvent::NoteOff { key: 59 });
        assert_eq!(s.voices.iter().filter(|v| v.is_held()).count(), 0);
        s.jump_to(sound(|s| s.set(OCTAVE, 1.0)));
        for e in [NoteEvent::NoteOn { key: 57, velocity: 100 }, NoteEvent::Slide { from: 57, to: 59, ms: 40 }, NoteEvent::Slide { from: 59, to: 60, ms: 40 }] {
            s.event(e);
        }
        assert_eq!(s.held(), [72]);
        s.event(NoteEvent::NoteOff { key: 60 });
        assert!(s.held().is_empty());
    }

    /// The gamepad's triggers: one note of a chord goes to its target, alone, with no click and no drop in level, and one struck bent starts there.
    #[test]
    fn a_bend_takes_one_note_exactly_to_its_target() {
        for octave in [0.0, 1.0] {
            let mut s = Synth::new(RATE);
            s.jump_to(sound(|s| {
                *s = sine_sound();
                s.set(OCTAVE, octave);
            }));
            s.event(NoteEvent::NoteOn { key: 57, velocity: 100 });
            let mut all = render(&mut s, 9600);
            let level = |x: &[f32]| x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            let before = level(&all[4800..]);
            // 0 to 300 cents in 80 ms, a step every 4 ms.
            for i in 1..=20 {
                s.event(NoteEvent::Bend { key: 57, cents: i * 15 });
                s.event(NoteEvent::Bend { key: 40, cents: 100 }); // no such note
                all.extend(render(&mut s, 192));
            }
            all.extend(render(&mut s, 4800));
            let up = render(&mut s, RATE as usize);
            let want = key_freq(60) * octave.exp2();
            let (step, steady) = (max_jump(&all), max_jump(&up));
            println!("bend: {:.1} Hz for {want:.1}, largest step {step:.4} ({steady:.4} on the held note), level {:.2} dB", pitch(&up), 20.0 * (level(&up) / before).log10());
            assert!((pitch(&up) - want).abs() < 1.5);
            assert!(step < steady * 1.02 && (level(&up) / before - 1.0).abs() < 0.05, "a click or a drop in level");
            let mut bent = Synth::new(RATE);
            bent.jump_to(s.target);
            bent.event(NoteEvent::NoteOn { key: 57, velocity: 100 });
            bent.event(NoteEvent::Bend { key: 57, cents: 300 });
            let start = render(&mut bent, 4800);
            assert!((pitch(&start) - want).abs() < 15.0, "struck bent: {} Hz from the start", pitch(&start));
        }
    }

    /// Y: the sound dives two octaves and more, goes out, and is back as if nothing had happened.
    #[test]
    fn the_drop_dives_goes_out_and_comes_back_without_a_click() {
        let play = |downs: &[(usize, bool)]| {
            let mut s = Synth::new(RATE);
            s.jump_to(sine_sound());
            s.event(NoteEvent::NoteOn { key: 81, velocity: 100 });
            let (mut out, mut at) = (render(&mut s, 9600), 9600);
            for &(t, on) in downs {
                out.extend(render(&mut s, t - at));
                s.event(NoteEvent::Drop(on));
                at = t;
            }
            out.extend(render(&mut s, 96_000 - at));
            out
        };
        let plain = play(&[]);
        let steady = max_jump(&plain[4800..]);
        // (held for: a tap, half way, long after it stopped)
        for ms in [120, 300, 1500] {
            let end = 9600 + ms * 48;
            let x = play(&[(9600, true), (end, false)]);
            assert!(x[..9600] == plain[..9600] && x[end + 400..] == plain[end + 400..], "before, and 8 ms after, it is the sound itself");
            let step = max_jump(&x);
            println!("drop of {ms} ms: largest step {step:.4} ({steady:.4} on the held note)");
            assert!(step < steady * 1.15, "a click");
        }
        let x = play(&[(9600, true), (90_000, false)]);
        let hz = |ms: usize| pitch(&x[9600 + ms * 48 - 960..9600 + ms * 48 + 960]);
        println!("880 Hz after 150, 300 and 450 ms: {:.0} {:.0} {:.0}", hz(150), hz(300), hz(450));
        assert!((hz(300) - 440.0).abs() < 40.0 && hz(450) < 290.0);
        assert!(x[9600 + 28_900..90_000].iter().all(|v| *v == 0.0), "it stays down, silent");
        // Pressed again before it is all the way back.
        assert!(max_jump(&play(&[(9600, true), (20_000, false), (20_100, true), (40_000, false)])) < steady * 1.15);
    }

    /// The bass of a chord: the next note of its key alone, also when it has to wait for a voice.
    #[test]
    fn a_soft_note_is_8_db_quieter_and_only_that_one() {
        let heard = |busy: bool, soft: &[bool]| {
            let mut s = Synth::new(RATE);
            s.jump_to(sine_sound());
            if busy {
                (0..VOICES as u8).for_each(|k| s.event(NoteEvent::NoteOn { key: 70 + k, velocity: 100 }));
                render(&mut s, 2400);
            }
            soft.iter().for_each(|soft| {
                if *soft {
                    s.event(NoteEvent::Soft(36));
                }
                s.event(NoteEvent::NoteOn { key: 36, velocity: 94 });
            });
            (0..VOICES as u8).for_each(|k| s.event(NoteEvent::NoteOff { key: 70 + k }));
            render(&mut s, 48_000);
            render(&mut s, 24_000).iter().map(|v| v * v).sum::<f32>()
        };
        for busy in [false, true] {
            let by = 10.0 * (heard(busy, &[true]) / heard(busy, &[false])).log10();
            assert!((by + 8.0).abs() < 0.1, "{by} dB");
        }
        let both = 10.0 * (heard(false, &[true, false]) / heard(false, &[false, false])).log10();
        assert!((-4.0..-2.5).contains(&both), "the second one is whole: {both} dB");
    }

    #[test]
    fn wheel_and_loudness_moves_do_not_click() {
        let mut s = Synth::new(RATE);
        s.jump_to(sine_sound());
        s.event(NoteEvent::NoteOn { key: 57, velocity: 100 }); // 220 Hz: at most 0.06 per sample (x2 gain, v0.2.35)
        let mut all = render(&mut s, 4800);
        // a new reading every 10 ms, as a voice sends them: 30 cents and a third of the loudness apart
        for i in 0..40 {
            s.event(NoteEvent::Pitch(if i % 2 == 0 { 0.025 } else { -0.025 }));
            s.event(NoteEvent::Expression(if i % 2 == 0 { 1.0 } else { 0.65 }));
            all.extend(render(&mut s, 480));
        }
        let step = max_jump(&all);
        assert!(step < 0.08, "max jump {step}");
    }

    /// How much high-frequency sound a held saw has (energy of its first difference) with the voice's loudness `voice` at Brightness `b`.
    fn bite(b: f32, voice: Option<f32>) -> f32 {
        let mut s = Synth::new(RATE);
        s.jump_to(sound(|s| {
            s.set(SHAPE, 0.66);
            s.set(BRIGHTNESS, b);
            s.set(ATTACK, 1.0);
            s.set(SUSTAIN, 1.0);
        }));
        voice.into_iter().for_each(|v| s.event(NoteEvent::Brightness(v)));
        s.event(NoteEvent::NoteOn { key: 45, velocity: 100 });
        render(&mut s, 4800);
        let x = render(&mut s, RATE as usize / 2);
        x.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum::<f32>() / x.iter().map(|v| v * v).sum::<f32>()
    }

    #[test]
    fn a_loud_voice_opens_the_filter_a_soft_one_closes_it_neutral_changes_nothing_a_dark_sound_hardly_moves() {
        let (neutral, loud, soft) = (bite(0.5, None), bite(0.5, Some(1.0)), bite(0.5, Some(0.0)));
        assert!(loud > neutral * 1.3 && soft < neutral * 0.7, "soft {soft}, neutral {neutral}, loud {loud}");
        assert_eq!(bite(0.5, Some(0.5)), neutral, "0.5 is the filter as the sound set it");
        assert_eq!(bite(0.0, Some(1.0)), bite(0.0, None), "Brightness 0: nothing to open");
        let (n2, l2) = (bite(0.9, None), bite(0.9, Some(1.0)));
        assert!((l2 / n2 - 1.0).abs() < (loud / neutral - 1.0).abs() * 2.5, "a bright sound still stays itself");
    }

    #[test]
    fn effects_ring_on_and_nothing_overflows() {
        let mut s = Synth::new(RATE);
        s.jump_to(sound(|s| {
            s.set(ECHO, 1.0);
            s.set(REVERB, 1.0);
            s.set(DRIVE, 1.0);
            s.set(RESONANCE, 1.0);
            s.set(METAL, 1.0);
            s.set(NOISE, 0.5);
            s.set(VIBRATO, 1.0);
            s.set(GLIDE, 300.0);
        }));
        for k in [36, 48, 60, 72, 84, 96] {
            s.event(NoteEvent::NoteOn { key: k, velocity: 127 });
        }
        let x = render(&mut s, RATE as usize);
        s.event(NoteEvent::Pitch(0.5));
        s.event(NoteEvent::Expression(0.5));
        let y = render(&mut s, RATE as usize);
        assert!(x.iter().chain(&y).all(|v| v.is_finite() && v.abs() <= 1.0));
        for k in [36, 48, 60, 72, 84, 96] {
            s.event(NoteEvent::NoteOff { key: k });
        }
        let tail = render(&mut s, RATE as usize / 2);
        assert!(tail.iter().any(|v| v.abs() > 1e-4), "echo and reverb ring after the notes end");
    }
}

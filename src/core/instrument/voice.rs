//! One voice: a source (the oscillator with shape morph and FM, or recorded zones from the bank), noise, low-pass filter and envelope.

use super::bank::{Bank, Inst, Pcm, Src, Zone, MAX_LAYERS};
use super::{fx::{sine, turn, wrap}, gm, hold};
use std::f32::consts::TAU;

/// FM index (radians) at Metal 100 % and the loudest part of the envelope.
pub(super) const METAL_INDEX: f32 = 6.0;
/// The oldest voice fades out over this many seconds before its note is replaced.
const STEAL_SECS: f32 = 0.004;
/// A voice cut by its exclusive class (the hi-hat) fades out over this many seconds.
const CHOKE_SECS: f32 = 0.008;
/// What a note that lies under the others keeps of its loudness (-8 dB).
const UNDER: f32 = 0.4;
/// What a note under the melody keeps of its level when it has no accent: -5 dB.
const FAINT: f32 = 0.56;
/// The Micus filter is left out above this cutoff (Hz): Brightness 100 % must not dull a recording.
pub(super) const OPEN_HZ: f32 = 17_990.0;
/// How fast a note comes to the bend it is told, and to the gain of its new pitch or setting (s): the pad is read every 4 ms, this makes one line of its steps.
const LEAN_SECS: f32 = 0.008;
/// The same to the level it is told: a knob moves once a frame.
const LEVEL_SECS: f32 = 0.02;
/// Unison at 100 %: how far (cents) the two side oscillators sit from the note, up and down.
const UNISON_CENTS: f32 = 40.0;
/// Filter env at 100 %: octaves the filter opens at the start of a note, then closes over the Decay time.
pub(super) const FENV_OCT: f32 = 5.0;
/// The fastest a recording plays, as a pitch ratio (two octaves up).
const MAX_RATIO: f32 = 4.0;

/// Bloom at 100 %: octaves a held note's filter opens over its first second (half a turn of this slow wave), then sways under.
const BLOOM_OCT: f32 = 3.0;
const BLOOM_HZ: f32 = 0.45;
const SWAY: f32 = 0.3;
/// The four more oscillators Width brings in: how far they sit from the note, as a share of the Unison's.
const INNER: [f32; 4] = [-0.33, 0.33, 0.6, -0.6];
/// The sub under a bass note (a sine on the note itself), at Clarity 100 %.
const BASS_SUB: f32 = 0.9;
/// Share of the way the sub makes per chunk when notes stack on it or leave it alone.
const SUB_SMOOTH: f32 = 0.05;

/// The slot of a sample sound's `Src`: its audio is the track's own (`Synth::set_sample`), not the bank's.
pub const SAMPLE_SLOT: u8 = 255;

/// Where a voice finds the instrument of a slot: the bank, or the sample of the sound.
pub struct Lib<'a> {
    pub bank: &'a Bank,
    pub sample: Option<&'a Inst>,
}

impl Lib<'_> {
    fn get(&self, slot: u8) -> Option<&Inst> {
        if slot == SAMPLE_SLOT { self.sample } else { self.bank.get(slot) }
    }
}

/// The place a note takes in the mix when Clarity is up. It goes by how the note is played, so a take sounds as it did live:
/// low is the bass, soft is what lies under the melody.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    #[default]
    Front,
    Back,
    Bass,
}

/// Values that stay the same for a chunk of samples: the smoothed sound settings turned into what a voice needs.
#[derive(Clone, Copy, Default)]
pub struct Ctx {
    pub rate: f32,
    pub shape: f32,
    pub metal: f32,
    /// Frequency of the FM modulator against the note's.
    pub ratio: f32,
    pub noise: f32,
    /// Filter cutoff (octaves above 30 Hz), resonance as 1/Q, envelope amount in octaves.
    pub cutoff_oct: f32,
    pub k: f32,
    pub movement_oct: f32,
    pub attack_inc: f32,
    pub decay_coef: f32,
    pub sustain: f32,
    pub release_coef: f32,
    /// Vibrato depth in cents and LFO increment per sample.
    pub vib_cents: f32,
    pub lfo_inc: f32,
    /// How much of the level the same wave takes away at its lowest.
    pub tremolo: f32,
    /// Semitones from its pitch a note starts at; it comes to it over the Decay time.
    pub start_bend: f32,
    /// Share of the way to the target pitch made each sample (1 = no glide).
    pub glide: f32,
    /// Pitch wheel as a frequency factor.
    pub bend: f32,
    /// Unison 0..1: two more oscillators, a little sharp and flat of the note (the oscillator only).
    pub unison: f32,
    /// Filter env 0..1: how far the filter opens at each note start (it closes with the Decay time).
    pub fenv: f32,
    /// Width 0..1: how far apart the unison's oscillators sit, and how much of four more.
    pub width: f32,
    /// The square's duty (0.5: a true square) and the gain that keeps it as loud.
    pub duty: f32,
    pub duty_gain: f32,
    pub bloom: f32,
    pub clarity: f32,
    /// Drive on each note by itself (with Clarity: chords do not grind).
    pub drive: f32,
    /// By `Role`: octaves the filter opens or closes, and how much of the sub a note gets.
    pub role_oct: [f32; 3],
    pub role_sub: [f32; 3],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Idle,
    Attack,
    Decay,
    Sustain,
    Release,
    /// Fading out before the pending note starts.
    Steal,
}

#[derive(Clone, Copy)]
struct Pending {
    key: u8,
    velocity: u8,
    freq: f32,
    from: f32,
    src: Src,
    role: Role,
    hold: bool,
    lean: f32,
    soft: bool,
    loud: f32,
    by: f32,
    ease: f32,
    even: f32,
}

/// One zone of a recorded note being played: where it reads its sample and its own volume envelope.
#[derive(Clone, Copy)]
struct Layer {
    /// Its own copy of the zone: a sample sound's zone is made per note.
    z: Zone,
    alive: bool,
    /// Volume envelope: 0 delay, 1 attack, 2 hold, 3 decay, 4 sustain. It stops moving when the key goes up.
    stage: u8,
    pos: f64,
    /// Frames of the sample per output sample when the voice plays at its key's pitch.
    step: f32,
    gain: f32,
    env: f32,
    count: u32,
    hold_n: u32,
    attack_inc: f32,
    decay_coef: f32,
    sustain: f32,
    /// The zone's own low-pass: state and coefficient (0: none).
    lp: f32,
    lp_a: f32,
    /// Its zone in the instrument, and what brings the gain that holds it to 1 where it starts (0: not held, see `hold`).
    zone: usize,
    even: f32,
}

const NO_LAYER: Layer = Layer { z: Zone::NONE, alive: false, stage: 0, pos: 0.0, step: 0.0, gain: 0.0, env: 0.0, count: 0, hold_n: 0, attack_inc: 0.0, decay_coef: 0.0, sustain: 0.0, lp: 0.0, lp_a: 0.0, zone: 0, even: 0.0 };

impl Layer {
    fn start(z: &Zone, pcm: &Pcm, key: u8, rate: f32) -> Layer {
        let n = |secs: f32| (secs * rate) as u32;
        // Higher keys hold and decay for less time (timecents per key, none at key 60).
        let by_key = |tc: f32| ((60.0 - key as f32) * tc / 1200.0).exp2();
        let (attack, decay) = (n(z.attack), z.decay * by_key(z.decay_key));
        let cents = (key as f32 - z.root) * z.scale + z.cents;
        Layer {
            z: *z,
            alive: true,
            stage: if z.delay > 0.0 { 0 } else if attack > 0 { 1 } else { 2 },
            pos: z.start as f64,
            step: pcm.rate as f32 / rate * (cents / 1200.0).exp2(),
            gain: z.gain,
            env: if attack > 0 || z.delay > 0.0 { 0.0 } else { 1.0 },
            count: if z.delay > 0.0 { n(z.delay) } else { n(z.hold * by_key(z.hold_key)) },
            hold_n: n(z.hold * by_key(z.hold_key)),
            attack_inc: if attack > 0 { 1.0 / attack as f32 } else { 0.0 },
            decay_coef: if decay <= 0.0 { 0.0 } else { 10f32.powf(-5.0 / (decay * rate)) },
            sustain: z.sustain,
            lp: 0.0,
            lp_a: if z.cutoff > 0.0 && z.cutoff < 0.45 * rate { 1.0 - (-TAU * z.cutoff / rate).exp() } else { 0.0 },
            zone: 0,
            even: 0.0,
        }
    }

    /// The next output sample at `ratio` times the key's pitch. `held`: the key is down (the envelope moves and a loop goes on).
    /// `secs`: since the note began. Then what the right side has more than the left (a stereo sample).
    fn next(&mut self, inst: &Inst, ratio: f32, held: bool, secs: f32) -> [f32; 2] {
        let z = self.z;
        let (Some(pcm), true) = (inst.pcm.get(z.pcm), self.alive) else { return [0.0; 2] };
        if held {
            match self.stage {
                0 => {
                    if self.count == 0 {
                        // No attack: the sound starts at full level, as when there is no delay.
                        (self.stage, self.env) = if self.attack_inc > 0.0 { (1, 0.0) } else { (2, 1.0) };
                        self.count = self.hold_n;
                    } else {
                        self.count -= 1;
                    }
                }
                1 => {
                    self.env += self.attack_inc;
                    if self.env >= 1.0 {
                        self.env = 1.0;
                        self.stage = 2;
                        self.count = self.hold_n;
                    }
                }
                2 => {
                    if self.count == 0 {
                        self.stage = 3;
                    } else {
                        self.count -= 1;
                    }
                }
                3 => {
                    self.env *= self.decay_coef;
                    if self.env <= self.sustain {
                        self.env = self.sustain;
                        self.stage = 4;
                    } else if self.even > 0.0 && hold::stays(self.env, self.sustain, secs) {
                        self.stage = 4;
                    }
                }
                _ => {}
            }
            // A sound that has decayed to nothing is over (a percussive instrument).
            if self.stage >= 3 && self.env < 1e-5 {
                self.alive = false;
                return [0.0; 2];
            }
        }
        let looping = z.looped.filter(|_| !z.until_release || held);
        // A loop wraps xfade frames early: the last xfade frames fade into the ones after the loop start, so the wrap is continuous.
        let skip = |ls: usize, le: usize| (le - ls - z.xfade) as i64;
        let last = looping.map_or(z.end, |(_, le)| le.min(z.end)) as i64;
        let more = pcm.fine.as_ref().and_then(|f| f.more.as_deref());
        let tap = |fine: Option<&[f32]>, j: i64| {
            let j = match looping {
                Some((ls, le)) if j >= le as i64 => j - skip(ls, le),
                _ => j,
            };
            if j < 0 || j as usize >= z.end {
                return 0.0;
            }
            match fine {
                Some(f) => f.get(j as usize).copied(),
                None => pcm.data.get(j as usize).map(|&v| v as f32),
            }
            .unwrap_or(0.0)
        };
        // Catmull-Rom: cubic through the four neighbours.
        let interp = |fine: Option<&[f32]>, p: f64| {
            let i = p as i64;
            let t = (p - i as f64) as f32;
            // All four are nearly always there side by side.
            let near = if i > 0 && i + 2 < last { (i - 1) as usize..(i + 3) as usize } else { 0..0 };
            let four = match fine {
                Some(f) => f.get(near).and_then(|f| f.first_chunk::<4>()).copied(),
                None => pcm.data.get(near).and_then(|x| x.first_chunk::<4>()).map(|x| x.map(|v| v as f32)),
            };
            let [a, b, c, d] = four.unwrap_or_else(|| [tap(fine, i - 1), tap(fine, i), tap(fine, i + 1), tap(fine, i + 2)]);
            b + 0.5 * t * (c - a + t * (2.0 * a - 5.0 * b + 4.0 * c - d + t * (3.0 * (b - c) + d - a)))
        };
        // What holds the level of a held note; without a loop it lets go before the end.
        let raise = |p: f64| {
            if self.even == 0.0 {
                return 1.0;
            }
            let g = inst.held[self.zone].at(p) * self.even;
            if looping.is_some() || z.until_release { g } else { 1.0 + (g - 1.0) * ((z.end as f64 - p) as f32 / (hold::END * pcm.rate as f32)).clamp(0.0, 1.0) }
        };
        let side = |fine: Option<&[f32]>| {
            let mut y = interp(fine, self.pos) * raise(self.pos);
            if let Some((ls, le)) = looping.filter(|_| z.xfade > 0) {
                let from = (le - z.xfade) as f64;
                if self.pos >= from {
                    let t = ((self.pos - from) / z.xfade as f64) as f32;
                    y = y * (1.0 - t) + interp(fine, self.pos - from + ls as f64) * raise(self.pos - from + ls as f64) * t;
                }
            } else if z.xfade > 0 {
                // A sound that ends at its End marker fades out over its last frames instead of stopping on a step.
                y *= (((z.end as f64 - self.pos) / z.xfade as f64) as f32).clamp(0.0, 1.0);
            }
            y * (self.gain * self.env * (1.0 / 32768.0))
        };
        let mut y = side(pcm.fine.as_ref().map(|f| &f.left[..]));
        let other = more.map_or(0.0, |m| side(Some(m)));
        if self.lp_a > 0.0 {
            self.lp += self.lp_a * (y - self.lp);
            y = self.lp;
        }
        self.pos += (self.step * ratio) as f64;
        if let Some((ls, le)) = looping {
            while self.pos >= le as f64 {
                self.pos -= skip(ls, le) as f64;
            }
        } else if self.pos >= z.end as f64 {
            self.alive = false;
        }
        [y, other]
    }
}

#[derive(Clone, Copy)]
pub struct Voice {
    stage: Stage,
    pub key: u8,
    /// Order of the note-on that started it: the smallest is the oldest.
    pub age: u64,
    amp: f32,
    level: f32,
    /// How far in a gentle start is (1: all the way, as a struck note is at once), and its step per sample.
    ease: f32,
    ease_inc: f32,
    steal_dec: f32,
    /// The phases of the note's own oscillator, of the two Unison brings, then of the four Width brings.
    phases: Lanes,
    sub_phase: f32,
    /// The sub as heard: it moves toward what the note gets.
    sub_now: f32,
    pub role: Role,
    /// Seconds since the note began (for Bloom).
    age_secs: f32,
    /// What makes it as loud as any other note of any sound (see `even`), as heard, and where that goes.
    even: f32,
    even_to: f32,
    mod_phase: f32,
    lfo: f32,
    /// The filter envelope: 1 at the start of a note, closing toward 0.
    fenv: f32,
    freq: f32,
    target: f32,
    pending: Option<Pending>,
    rng: u32,
    // low-pass state (TPT state variable filter), left and right (the left alone while the two are the same)
    ic1: [f32; 2],
    ic2: [f32; 2],
    /// The pitch wheel (as a frequency factor) this voice sounds with: it follows the wheel while the key is
    /// held and keeps its last value once released, so a new sung note does not drag the old one's tail.
    bend: f32,
    /// Its own bend (cents) as heard, and the one it goes to.
    lean: f32,
    lean_to: f32,
    /// Its own level (`NoteEvent::Level`) as heard, and the one it goes to.
    by: f32,
    by_to: f32,
    /// Share of the way to the new pitch made each sample after a `slide` (0: the sound's own glide).
    slide: f32,
    /// What the note plays: the oscillator (slot 0) or zones of a bank instrument.
    src: Src,
    layers: [Layer; MAX_LAYERS],
    /// 1 / the frequency of the key it started on: a recording plays at `freq * inv_base` times its own pitch.
    inv_base: f32,
    /// Exclusive class of the note (0 for none): a new note of the same class cuts this one.
    excl: u8,
    /// Above 0: fading out over this many seconds (cut by its class or by the next note), not by the sound's Release.
    choked: f32,
    /// It dies away under the note that swells in over it (`NoteEvent::Fade`): that one does not hurry it.
    pub crosses: bool,
    /// It keeps its level while it is held.
    hold: bool,
}

impl Voice {
    /// `i`: which of the synth's voices, for a noise of its own (the same one in each would add up as one).
    pub fn new(i: u32) -> Self {
        Voice { stage: Stage::Idle, key: 0, age: 0, amp: 0.0, level: 0.0, ease: 1.0, ease_inc: 0.0, steal_dec: 0.0, phases: [0.0; LANES], sub_phase: 0.0, sub_now: 0.0, role: Role::Front, age_secs: 0.0, even: 1.0, even_to: 1.0, mod_phase: 0.0, lfo: 0.0, fenv: 0.0, freq: 440.0, target: 440.0, pending: None, rng: 0x1234_5678 ^ i.wrapping_mul(0x9e37_79b9), ic1: [0.0; 2], ic2: [0.0; 2], bend: 1.0, lean: 0.0, lean_to: 0.0, by: 1.0, by_to: 1.0, slide: 0.0, src: Src::OSC, layers: [NO_LAYER; MAX_LAYERS], inv_base: 1.0, excl: 0, choked: 0.0, crosses: false, hold: false }
    }

    /// The bank instrument this voice plays (0: the oscillator) and the class that cuts it.
    pub fn source(&self) -> (u8, u8) {
        (self.src.slot, self.excl)
    }

    /// A note of its exclusive class began: this one fades out fast.
    pub fn choke(&mut self) {
        self.fade(CHOKE_SECS);
    }

    /// Another note takes its place: this one is gone in `secs`.
    pub fn fade(&mut self, secs: f32) {
        if self.stage != Stage::Idle && self.stage != Stage::Steal {
            self.stage = Stage::Release;
            self.choked = secs;
        }
    }

    /// Dies away in `secs` while the next note swells in.
    pub fn cross(&mut self, secs: f32) {
        self.fade(secs);
        self.crosses = true;
    }

    /// Gone now, the note that waits for it too.
    pub fn stop(&mut self) {
        (self.stage, self.pending) = (Stage::Idle, None);
    }

    pub fn is_free(&self) -> bool {
        self.stage == Stage::Idle
    }

    pub fn is_stealing(&self) -> bool {
        self.stage == Stage::Steal
    }

    /// Its note waits for the one before to fade out.
    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// It has not made a sample yet.
    pub fn is_new(&self) -> bool {
        self.age_secs == 0.0
    }

    /// True from the note-on until its key goes up.
    pub fn is_held(&self) -> bool {
        matches!(self.stage, Stage::Attack | Stage::Decay | Stage::Sustain)
    }

    #[allow(clippy::too_many_arguments)] // one note start; a struct for the two callers would only move the fields
    fn begin(&mut self, key: u8, velocity: u8, freq: f32, from: f32, src: Src, role: Role, hold: bool, inst: Option<&Inst>, rate: f32, even: f32) {
        self.stage = Stage::Attack;
        self.key = key;
        self.src = Src::OSC;
        self.excl = 0;
        (self.choked, self.crosses) = (0.0, false);
        self.hold = hold;
        self.role = role;
        self.amp = touch(velocity);
        self.inv_base = 1.0 / freq;
        if let Some(inst) = inst.filter(|_| src.slot != 0 && src.n > 0) {
            self.src = src;
            for (i, &zi) in src.zones[..src.n as usize].iter().enumerate() {
                let (before, l) = self.layers.split_at_mut(i);
                let l = &mut l[0];
                let z = src.over.unwrap_or(inst.zones[zi as usize]);
                *l = Layer::start(&z, &inst.pcm[z.pcm], key, rate);
                if hold {
                    let h = &inst.held[zi as usize];
                    // Two takes of one stroke: held together they would slowly cancel out, so the second dies away as it does.
                    let twin = h.looped.is_some() && before.iter().any(|b| b.even > 0.0 && (b.z.root, b.z.end) == (z.root, z.end));
                    if !twin {
                        (l.zone, l.even) = (zi as usize, 1.0 / h.at(z.start as f64));
                        if let Some((from, to, fade)) = h.looped {
                            (l.z.looped, l.z.xfade, l.z.until_release) = (Some((from, to)), fade, false);
                        }
                    }
                }
                if self.excl == 0 {
                    self.excl = z.excl;
                }
            }
        }
        self.level = 0.0;
        self.ease = 1.0;
        self.phases = [0.0, 0.33, 0.67, 0.15, 0.85, 0.5, 0.25, 0.0]; // not in step with the note: they do not start as one peak
        self.sub_phase = 0.0;
        self.sub_now = -1.0; // the first chunk sets it
        self.age_secs = 0.0;
        (self.even, self.even_to) = (even, even);
        self.fenv = 1.0;
        self.mod_phase = 0.0;
        self.lfo = 0.0;
        self.target = freq;
        self.freq = from;
        self.slide = 0.0;
        (self.lean, self.lean_to, self.by, self.by_to) = (0.0, 0.0, 1.0, 1.0);
        self.ic1 = [0.0; 2];
        self.ic2 = [0.0; 2];
        self.pending = None;
    }

    /// Starts a note; a busy voice fades out first so nothing clicks. `from`: the pitch a glide starts at.
    #[allow(clippy::too_many_arguments)] // see `begin`
    pub fn note_on(&mut self, key: u8, velocity: u8, freq: f32, from: f32, age: u64, rate: f32, src: Src, role: Role, hold: bool, inst: Option<&Inst>, even: f32) {
        self.age = age;
        if self.stage == Stage::Idle {
            return self.begin(key, velocity, freq, from, src, role, hold, inst, rate, even);
        }
        self.pending = Some(Pending { key, velocity, freq, from, src, role, hold, lean: 0.0, soft: false, loud: 1.0, by: 1.0, ease: 0.0, even });
        self.key = key;
        if self.stage != Stage::Steal {
            self.steal_dec = self.level.max(0.001) / (STEAL_SECS * rate);
            self.stage = Stage::Steal;
        }
    }

    /// What it plays, the frequency of the key it was struck at and the one it goes to, its place: what `even` goes by.
    pub fn plays(&self) -> (Src, f32, f32, Role) {
        match &self.pending {
            Some(p) => (p.src, p.freq, p.freq, p.role),
            None => (self.src, 1.0 / self.inv_base, self.target, self.role),
        }
    }

    pub fn even_out(&mut self, even: f32) {
        match &mut self.pending {
            Some(p) => p.even = even,
            None => self.even_to = even,
        }
    }

    /// The held note goes on at `key` with no new attack; the pitch moves there at `coef` of the way per sample.
    pub fn slide(&mut self, key: u8, freq: f32, coef: f32) {
        self.key = key;
        // Not begun yet (it waits for the note it takes over from): it begins there.
        if let Some(p) = &mut self.pending {
            (p.key, p.freq, p.from) = (key, freq, freq);
            return;
        }
        self.target = freq;
        self.slide = coef;
    }

    /// The note just struck lies under the others.
    pub fn soften(&mut self) {
        match &mut self.pending {
            Some(p) => p.soft = true,
            None => self.amp *= if self.role == Role::Back { FAINT } else { UNDER },
        }
    }

    /// The note just struck sounds `by` times as loud.
    pub fn louder(&mut self, by: f32) {
        match &mut self.pending {
            Some(p) => p.loud = by,
            None => self.amp *= by,
        }
    }

    /// The note just struck comes in from silence, by `inc` per sample.
    pub fn ease_in(&mut self, inc: f32) {
        match &mut self.pending {
            Some(p) => p.ease = inc,
            None => (self.ease, self.ease_inc) = (0.0, inc),
        }
    }

    /// This note alone goes `cents` away from its pitch. One that has not sounded yet starts there.
    pub fn bend_to(&mut self, cents: f32) {
        if let Some(p) = &mut self.pending {
            p.lean = cents;
            return;
        }
        self.lean_to = cents;
        if self.is_new() {
            self.lean = cents;
        }
    }

    /// This note alone sounds at `by` of its level. One that has not sounded yet starts there.
    pub fn level_to(&mut self, by: f32) {
        if let Some(p) = &mut self.pending {
            p.by = by;
            return;
        }
        self.by_to = by;
        if self.is_new() {
            self.by = by;
        }
    }

    pub fn note_off(&mut self) {
        // Still fading the note it takes over from: the new one is over before it began (a drum hit still plays).
        if self.is_stealing() && self.pending.as_ref().is_some_and(|p| p.src.slot != gm::KIT) {
            self.pending = None;
        }
        // A drum hit plays out: its key going up does not stop it.
        if self.is_held() && self.src.slot != gm::KIT {
            self.stage = Stage::Release;
        }
    }

    /// Adds this voice into the left and right of `out` (of the same length).
    pub fn render(&mut self, [left, right]: [&mut [f32]; 2], c: &Ctx, lib: &Lib) {
        if self.stage == Stage::Idle {
            return;
        }
        let bass = self.role == Role::Bass;
        let sub = c.role_sub[self.role as usize];
        if self.sub_now < 0.0 {
            self.sub_now = sub;
        } else if self.is_held() {
            self.sub_now += (sub - self.sub_now) * SUB_SMOOTH;
        }
        let sub_on = self.src.slot == 0 && self.sub_now > 0.001;
        let bloom = bloom_oct(c.bloom, self.age_secs);
        self.age_secs += left.len() as f32 / c.rate;
        // The filter moves with the envelope once per chunk.
        let freq_track = (self.target / 261.6).max(0.05).powf(0.4);
        let oct = c.cutoff_oct + c.movement_oct * self.level + c.fenv * FENV_OCT * self.fenv + bloom + c.role_oct[self.role as usize];
        let fc = (30.0 * oct.exp2() * freq_track).clamp(20.0, 0.45 * c.rate);
        let g = (std::f32::consts::PI * fc / c.rate).tan();
        let a1 = 1.0 / (1.0 + g * (g + c.k));
        let (a2, a3) = (g * a1, g * g * a1);
        // A recording is not filtered while the filter is wide open (the filter still runs, so closing it later does not click).
        let open = 30.0 * oct.exp2() >= OPEN_HZ;
        let release_coef = if self.choked > 0.0 { (-4.6 / (self.choked * c.rate)).exp() } else { c.release_coef };
        let fm_on = c.metal > 0.001;
        let noise_on = c.noise > 0.001;
        // A bass note is one oscillator in the middle.
        let unison = if bass { c.unison * (1.0 - c.clarity) } else { c.unison };
        let unison_on = unison > 0.001;
        let wide = unison_on && !bass && c.width > 0.001 && self.src.slot == 0;
        let two_sides = wide || self.src.slot != 0 && lib.get(self.src.slot).is_some_and(|i| i.pcm.first().is_some_and(|p| p.fine.as_ref().is_some_and(|f| f.more.is_some())));
        let drive_on = c.drive > 0.001;
        let (pre, post) = (1.0 + c.drive * 10.0, 1.0 / (1.0 + c.drive * 1.2));
        self.even += (self.even_to - self.even) * (1.0 - (-(left.len() as f32) / (LEAN_SECS * c.rate)).exp());
        let mut amp = self.amp * self.even;
        let (spread, side_gain) = ((unison * UNISON_CENTS / 1200.0).exp2(), unison.min(1.0));
        let norm = 1.0 / (1.0 + 2.0 * side_gain * side_gain).sqrt();
        // One oscillator of each pair leans left, the other right: `far` is what the other side still hears of it.
        // At full width the seven weigh the same, however close they sit.
        let side_gain = if wide { side_gain + ((unison * 8.0).min(1.0) - side_gain) * c.width } else { side_gain };
        let (far, inner_gain) = (1.0 - c.width, side_gain * c.width);
        // The step of each is `dt * up / down`. Those not heard stay where they start: a note that takes this voice over in the middle may need them.
        let (mut up, down) = ([1.0, spread, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0], [1.0, 1.0, spread, 1.0, 1.0, 1.0, 1.0, 1.0]);
        if wide {
            up[3..7].iter_mut().zip(INNER).for_each(|(r, k)| *r = (k * unison * UNISON_CENTS / 1200.0).exp2());
        }
        let wide_norm = 1.0 / (1.0 + (side_gain * side_gain + 2.0 * inner_gain * inner_gain) * (1.0 + far * far)).sqrt();
        // By the length of the chunk: a take is not cut into the same chunks as the live sound.
        self.lean += (self.lean_to - self.lean) * (1.0 - (-(left.len() as f32) / (LEAN_SECS * c.rate)).exp());
        let by_coef = 1.0 - (-1.0 / (LEVEL_SECS * c.rate)).exp();
        let cents = |c: f32| (c / 1200.0).exp2();
        let mut lean = cents(self.lean);
        for (o, o_right) in left.iter_mut().zip(right) {
            self.fenv = if self.fenv < 1e-6 { 0.0 } else { self.fenv * c.decay_coef };
            // envelope
            match self.stage {
                Stage::Attack => {
                    self.level += c.attack_inc;
                    if self.level >= 1.0 {
                        self.level = 1.0;
                        self.stage = Stage::Decay;
                    }
                }
                Stage::Decay => {
                    self.level = c.sustain + (self.level - c.sustain) * c.decay_coef;
                    if (self.level - c.sustain).abs() < 1e-4 || self.hold && hold::stays(self.level, c.sustain, self.age_secs) {
                        self.stage = Stage::Sustain;
                    }
                }
                Stage::Sustain => self.level = if self.hold { self.level.max(c.sustain) } else { c.sustain },
                Stage::Release => self.level *= release_coef,
                Stage::Steal => {
                    self.level -= self.steal_dec;
                    if self.level <= 0.0 {
                        let p = self.pending.take();
                        self.stage = Stage::Idle;
                        match p {
                            Some(p) => {
                                self.begin(p.key, p.velocity, p.freq, p.from, p.src, p.role, p.hold, lib.get(p.src.slot), c.rate, p.even);
                                self.bend_to(p.lean);
                                self.level_to(p.by);
                                if p.soft {
                                    self.soften();
                                }
                                self.amp *= p.loud;
                                if p.ease > 0.0 {
                                    self.ease_in(p.ease);
                                }
                                lean = cents(self.lean);
                                amp = self.amp * self.even;
                                if self.src.slot != p.src.slot {
                                    // The instrument it asked for is not there: the oscillator plays instead.
                                    self.src = Src::OSC;
                                }
                            }
                            None => return,
                        }
                    }
                }
                Stage::Idle => return,
            }
            let inst = if self.src.slot == 0 { None } else { lib.get(self.src.slot) };
            if self.src.slot != 0 && inst.is_none() {
                self.stage = Stage::Idle; // a bank instrument is never unloaded; a sample is gone when the sound moved to another one
                return;
            }
            // Silent for good: a release that has died away, or a decay to nothing.
            if self.level < 1e-4 && (self.stage == Stage::Release || (matches!(self.stage, Stage::Decay | Stage::Sustain) && c.sustain < 1e-4 && !self.hold)) {
                self.stage = Stage::Idle;
                return;
            }
            // pitch: glide, vibrato, wheel
            self.freq += (self.target - self.freq) * if self.slide > 0.0 { self.slide } else { c.glide };
            self.lfo += c.lfo_inc;
            self.lfo = wrap(self.lfo);
            let vib = if c.vib_cents > 0.0 { near_one(c.vib_cents / 1200.0 * sine(self.lfo)) } else { 1.0 };
            if self.is_held() {
                self.bend = c.bend;
            }
            let start = if c.start_bend != 0.0 && self.fenv > 0.0 { (c.start_bend / 12.0 * self.fenv).exp2() } else { 1.0 };
            let f = self.freq * vib * self.bend * lean * start;
            // Full at the start of the note.
            let shake = if c.tremolo > 0.0 { 1.0 - c.tremolo * (0.5 - 0.5 * (self.lfo * TAU).cos()) } else { 1.0 };
            // Let go on its way in, it goes no further.
            if self.ease < 1.0 && self.is_held() {
                self.ease = (self.ease + self.ease_inc).min(1.0);
            }
            let ease = self.ease * self.ease * (3.0 - 2.0 * self.ease);
            // What the right side has more than the left.
            let mut other = 0.0;
            let mut x = if let Some(inst) = inst {
                let (ratio, held, secs) = ((f * self.inv_base).min(MAX_RATIO), self.is_held(), self.age_secs);
                let n = self.src.n as usize;
                let mut sum = 0.0;
                for l in &mut self.layers[..n] {
                    let [y, more] = l.next(inst, ratio, held, secs);
                    sum += y;
                    other += more;
                }
                if !self.layers[..n].iter().any(|l| l.alive) {
                    self.stage = Stage::Idle; // every one-shot has ended
                    return;
                }
                sum
            } else {
                let dt = (f / c.rate).min(0.45);
                // They share the note's FM.
                let mut fm = 0.0;
                if fm_on {
                    self.mod_phase = turn(self.mod_phase + dt * c.ratio);
                    fm = turn(c.metal * METAL_INDEX * self.level * sine(self.mod_phase) / TAU);
                }
                if unison_on {
                    let dts: Lanes = each(|k| dt * up[k] / down[k]);
                    let at = self.phases;
                    self.phases = each(|k| wrap(at[k] + dts[k]));
                    let at = self.phases;
                    let y = morph(c.shape, &each(|k| wrap(at[k] + fm)), &dts, c.duty, c.duty_gain);
                    if wide {
                        let [left, right] = [side_gain * y[1] + inner_gain * (y[3] + y[5]), side_gain * y[2] + inner_gain * (y[4] + y[6])];
                        other = (left - right) * (1.0 - far) * wide_norm;
                        (y[0] + right + left * far) * wide_norm
                    } else {
                        (y[0] + side_gain * (y[1] + y[2])) * norm
                    }
                } else {
                    self.phases[0] = wrap(self.phases[0] + dt);
                    morph(c.shape, &[wrap(self.phases[0] + fm)], &[dt], c.duty, c.duty_gain)[0]
                }
            };
            if noise_on {
                self.rng ^= self.rng << 13;
                self.rng ^= self.rng >> 17;
                self.rng ^= self.rng << 5;
                let white = self.rng as f32 / u32::MAX as f32 * 2.0 - 1.0;
                x = x * (1.0 - c.noise) + white * c.noise * 0.5;
                other *= 1.0 - c.noise;
            }
            let mut two = [x, x + other];
            if drive_on {
                two = two.map(|x| soft(x * pre) * post);
            }
            // low-pass
            let mut low = |i: usize, x: f32| {
                let v3 = x - self.ic2[i];
                let v1 = a1 * self.ic1[i] + a2 * v3;
                let v2 = self.ic2[i] + a2 * self.ic1[i] + a3 * v3;
                self.ic1[i] = 2.0 * v1 - self.ic1[i];
                self.ic2[i] = 2.0 * v2 - self.ic2[i];
                if open && inst.is_some() { x } else { v2 }
            };
            let mut y = low(0, two[0]);
            let mut y_right = if two_sides { low(1, two[1]) } else { y };
            if sub_on {
                // Clean and in the middle: after the drive and the filter.
                self.sub_phase += (f / c.rate).min(0.45) * if bass { 1.0 } else { 0.5 };
                self.sub_phase = wrap(self.sub_phase);
                let s = sine(self.sub_phase) * self.sub_now;
                y += s;
                y_right += s;
            }
            self.by += (self.by_to - self.by) * by_coef;
            *o += y * self.level * amp * ease * shake * self.by;
            *o_right += y_right * self.level * amp * ease * shake * self.by;
        }
        if !two_sides {
            (self.ic1[1], self.ic2[1]) = (self.ic1[0], self.ic2[0]); // Width turned up on a held note starts from the same sound
        }
    }
}

/// Octaves Bloom opens the filter of a note `secs` old.
pub(super) fn bloom_oct(bloom: f32, secs: f32) -> f32 {
    let turn = secs * BLOOM_HZ;
    let sway = 0.5 - 0.5 * (turn * TAU).cos();
    bloom * BLOOM_OCT * if turn < 0.5 { sway } else { 1.0 - SWAY + SWAY * sway }
}

/// The level of a touch, the same for every sound.
pub fn touch(velocity: u8) -> f32 {
    0.3 + 0.7 * velocity as f32 / 127.0
}

/// How much of the sub a note of each role gets, by the Sub setting and Clarity. `alone`: no other note of its role is held.
pub fn role_sub(role: Role, sub: f32, clarity: f32, alone: bool) -> f32 {
    match role {
        Role::Bass => sub + (BASS_SUB - sub).max(0.0) * clarity,
        _ if alone => sub,
        _ => sub * (1.0 - clarity), // an octave under each note of a chord is mud
    }
}

/// tanh, near enough and much faster (a voice does it twice per sample).
fn soft(x: f32) -> f32 {
    let x = x.clamp(-3.0, 3.0);
    x * (27.0 + x * x) / (27.0 + 9.0 * x * x)
}

/// `exp2` of the small way (a semitone at most) a vibrato goes, to the last digit of an f32.
fn near_one(x: f32) -> f32 {
    let y = x * std::f32::consts::LN_2;
    1.0 + y * (1.0 + y / 2.0 * (1.0 + y / 3.0 * (1.0 + y / 4.0)))
}

/// The oscillators of a note, side by side: the compiler makes a few instructions of the eight (the last one is not heard).
const LANES: usize = 8;
type Lanes = [f32; LANES];

/// `f` of each place.
#[inline(always)]
fn each<const N: usize>(f: impl Fn(usize) -> f32) -> [f32; N] {
    let mut out = [0.0; N];
    for (k, o) in out.iter_mut().enumerate() {
        *o = f(k);
    }
    out
}

/// Sine, triangle, saw and square (up for `duty` of its turn, at gain `g`) blended by `shape` 0..1, at each phase of `p` (0..1) and step `dt`.
#[inline(always)]
fn morph<const N: usize>(shape: f32, p: &[f32; N], dt: &[f32; N], duty: f32, g: f32) -> [f32; N] {
    let x = shape.clamp(0.0, 1.0) * 3.0;
    let i = (x as u8).min(2);
    let t = x - i as f32;
    let triangle = |p: f32| if p < 0.25 { 4.0 * p } else if p < 0.75 { 2.0 - 4.0 * p } else { 4.0 * p - 4.0 };
    let saw = |p: f32, dt: f32| {
        let q = wrap(p + 0.5);
        (2.0 * q - 1.0 - blep(N > 1, q, dt)) * 0.8
    };
    let square = |p: f32, dt: f32| (if p < duty { 1.0 } else { -1.0 } + blep(N > 1, p, dt) - blep(N > 1, wrap(p + (1.0 - duty)), dt) - (2.0 * duty - 1.0)) * 0.6 * g;
    match i {
        0 => each(|k| sine(p[k]) * (1.0 - t) + triangle(p[k]) * t),
        1 => each(|k| triangle(p[k]) * (1.0 - t) + saw(p[k], dt[k]) * t),
        _ => each(|k| saw(p[k], dt[k]) * (1.0 - t) + square(p[k], dt[k]) * t),
    }
}

/// Polynomial band-limited step: smooths the jump of a saw or square so it does not alias. For one of several (`many`)
/// both sides are worked out: a jump in the code would keep the compiler from doing them side by side.
#[inline(always)]
fn blep(many: bool, t: f32, dt: f32) -> f32 {
    if !many && t >= dt && t <= 1.0 - dt {
        return 0.0;
    }
    let (a, b) = (t / dt, (t - 1.0) / dt);
    let after = if t < dt { a + a - a * a - 1.0 } else { 0.0 };
    if t > 1.0 - dt { b * b + b + b + 1.0 } else { after }
}

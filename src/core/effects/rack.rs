//! Effects that run as the sound goes by, sample by sample: a track's chain (`Track::fx`), in the player, the export and the live synth,
//! and the same ones on a block. All memory is taken in `new`: a rack holds every kind, a chain says which are heard and in what order.
//! Nothing it is told makes a step in the sound: a knob glides, an effect that comes, goes or is bypassed fades, a new order passes
//! through the plain sound.

use super::chain::Chain;
use crate::core::{
    instrument::fx::{self, Coef, Echoes, Room, Svf},
    task::TaskCtl,
    Result,
};

/// What a track's chain can hold, in the order it is offered.
pub const KINDS: [&str; 6] = ["eq", "compressor", "drive", "pump", "echo", "reverb"];
const N: usize = KINDS.len();
/// Sides of a sound the effects reach.
pub const SIDES: usize = 8;
/// How long a knob, a bypass or a gain takes to get most of the way (s), and how long the chain takes to fade out or in around a new order.
const GLIDE_SECS: f32 = 0.01;
const SWAP_SECS: f32 = 0.01;
/// The most a tail goes on after the sound, the level it is over at, and how long it has to stay under it (an echo's repeats are half a second apart).
pub const TAIL_SECS: u64 = super::chain::TAIL_CAP_SECS;
pub const TAIL_END: f32 = 0.001;
const STILL_SECS: f32 = 0.5;
/// EQ: the middle of Mid (Hz), and a filter so wide that Low ends near 250 Hz and High begins near 4 kHz.
const EQ_HZ: f32 = 1000.0;
const EQ_Q: f32 = 0.235;
/// Pump: how long the dip takes to fall (s, before the beat), the part of the beat it takes to come back in, and what rounds off a jump in time (s).
const PUMP_FALL_SECS: f64 = 0.012;
const PUMP_BACK: f64 = 0.65;
const PUMP_SMOOTH_SECS: f32 = 0.002;
/// Drive: the level (rms) it is as loud at as without.
const DRIVE_LEVEL: f32 = 0.25;
/// Frames between two looks at the cancel flag.
const STEP: usize = 1 << 16;

/// A value on its way to another, without a step.
#[derive(Clone, Copy, Default)]
pub struct Glide {
    pub now: f32,
    pub to: f32,
}

impl Glide {
    /// How much of the way a sample makes.
    pub fn pace(rate: f32) -> f32 {
        1.0 - (-1.0 / (GLIDE_SECS * rate)).exp()
    }

    pub fn step(&mut self, pace: f32) -> f32 {
        if self.now != self.to {
            let left = self.to - self.now;
            self.now = if left.abs() < 1e-5 { self.to } else { self.now + left * pace };
        }
        self.now
    }

    pub fn jump(&mut self) {
        self.now = self.to;
    }
}

/// What a chain asks of a rack: per step its kind (a place in `KINDS`), whether it is on, its values. No heap: it goes to an audio callback as it is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Plan {
    n: usize,
    steps: [(usize, bool, [f32; 3]); N],
}

impl Plan {
    pub fn of(chain: &Chain) -> Plan {
        let mut p = Plan::default();
        for s in &chain.0 {
            if let Some(k) = KINDS.iter().position(|k| *k == s.key).filter(|_| p.n < N) {
                p.steps[p.n] = (k, s.on, std::array::from_fn(|i| s.values.get(i).copied().unwrap_or(0.0)));
                p.n += 1;
            }
        }
        p
    }

    fn steps(&self) -> &[(usize, bool, [f32; 3])] {
        &self.steps[..self.n]
    }
}

/// One knob: the parts louder than the sound is on average go down, the quieter ones come up, by the same rule at any level. The average is its own
/// loudness over the last seconds, so that one stays about where it was.
struct Comp {
    /// The loudness now and the usual one (mean squares), and how many samples made the usual one.
    env: f32,
    usual: f32,
    n: f32,
    /// What it does now (dB).
    gain: f32,
    rate: f32,
}

/// Compressor: how fast the loudness is followed down (up, at once: a struck note does not stand out), how fast the gain comes back up, and how long the usual loudness looks back (s).
const COMP_FALL_SECS: f32 = 0.1;
const COMP_BACK_SECS: f32 = 0.08;
const COMP_USUAL_SECS: f32 = 3.0;
/// How much of a difference in loudness (dB) it takes away at 100 %, and how far under the usual loudness it still brings the sound up: past it, it lets
/// go (a hiss or the end of a room stays where it is).
const COMP_MOST: f32 = 0.75;
const COMP_REACH: f32 = 12.0;
/// Uneven sounds lose more than they gain: this much back at 100 % (dB), half way between a held note and a struck one.
const COMP_MAKEUP: f32 = 2.0;

impl Comp {
    fn new(rate: f32) -> Comp {
        Comp { env: 0.0, usual: 0.0, n: 0.0, gain: 0.0, rate }
    }

    fn tick(&mut self, x: &mut [f32], amount: f32) {
        let pace = |secs: f32| 1.0 / (secs * self.rate);
        let p = x.iter().map(|x| x * x).sum::<f32>() / x.len() as f32;
        self.env = p.max(self.env + (p - self.env) * pace(COMP_FALL_SECS));
        // Silence says nothing of the loudness.
        let there = ((10.0 * (self.env + 1e-12).log10() + 66.0) / 6.0).clamp(0.0, 1.0);
        let mut want = 0.0;
        if there > 0.0 {
            self.n = (self.n + 1.0).min(COMP_USUAL_SECS * self.rate);
            let far = self.usual > 250.0 * self.env; // a gap between two sounds: it hardly counts
            self.usual += (self.env - self.usual) / self.n * if far { 0.1 } else { 1.0 };
            let under = 10.0 * (self.usual / self.env).log10();
            let near = (2.0 - under / COMP_REACH).clamp(0.0, 1.0);
            want = amount * there * near * (COMP_MOST * under.min(COMP_REACH) + COMP_MAKEUP);
        }
        self.gain = want.min(self.gain + (want - self.gain) * pace(COMP_BACK_SECS));
        if amount > 0.0 {
            let g = 10f32.powf(self.gain / 20.0);
            x.iter_mut().for_each(|x| *x *= g);
        }
    }
}

/// How deep the dip of the beat is at `beat` beats (0..1): lowest on the beat, back well before the next one. `fall`: the part of a beat it falls in.
fn dip(beat: f64, fall: f64) -> f32 {
    use std::f64::consts::PI;
    let t = beat.fract();
    (if t < PUMP_BACK {
        0.5 + 0.5 * (PI * t / PUMP_BACK).cos()
    } else if t > 1.0 - fall {
        0.5 + 0.5 * (PI * (1.0 - t) / fall).cos()
    } else {
        0.0
    }) as f32
}

enum Dsp {
    Eq { split: Coef, sides: [Svf; SIDES] },
    Comp(Comp),
    /// The gain (none yet: taken at once), and the tempo, which is not glided through: the place in the beat is all that counts.
    Pump { gain: Option<f32>, rate: f32 },
    /// The curve for the amount it was made for.
    Drive { amount: f32, k: f32, norm: f32 },
    Echo(Echoes),
    Reverb(Box<Room>),
}

struct Node {
    dsp: Dsp,
    /// How much of the effect is heard, and its values as the sound uses them.
    mix: Glide,
    v: [Glide; 3],
    /// It holds nothing of an older sound.
    clean: bool,
}

impl Node {
    fn new(kind: usize, rate: f32) -> Node {
        let dsp = match KINDS[kind] {
            "eq" => Dsp::Eq { split: Coef::new(EQ_HZ, EQ_Q, rate), sides: Default::default() },
            "compressor" => Dsp::Comp(Comp::new(rate)),
            "pump" => Dsp::Pump { gain: None, rate },
            "drive" => Dsp::Drive { amount: 0.0, k: 1.0, norm: 1.0 },
            "echo" => Dsp::Echo(Echoes::new(rate)),
            _ => Dsp::Reverb(Box::new(Room::new(rate))),
        };
        Node { dsp, mix: Glide::default(), v: Default::default(), clean: true }
    }

    fn set(&mut self, values: [f32; 3]) {
        for (i, (g, v)) in self.v.iter_mut().zip(values).enumerate() {
            g.to = match self.dsp {
                Dsp::Eq { .. } => 10f32.powf(v / 20.0),
                Dsp::Pump { .. } if i > 0 => v,
                _ => v / 100.0,
            };
        }
        if self.clean {
            self.v.iter_mut().for_each(Glide::jump);
        }
    }

    fn clear(&mut self) {
        if !std::mem::replace(&mut self.clean, true) {
            match &mut self.dsp {
                Dsp::Drive { .. } => {}
                Dsp::Eq { sides, .. } => *sides = Default::default(),
                Dsp::Comp(c) => *c = Comp::new(c.rate),
                Dsp::Pump { gain, .. } => *gain = None,
                Dsp::Echo(e) => e.clear(),
                Dsp::Reverb(r) => r.clear(),
            }
        }
    }

    /// `thru`: how much of the whole chain is heard. `at`: the frame of the song.
    fn tick(&mut self, x: &mut [f32], pace: f32, thru: f32, at: u64) {
        let v = [self.v[0].step(pace), self.v[1].step(pace), self.v[2].step(pace)];
        let mix = self.mix.step(pace) * thru;
        let mut dry = [0.0; SIDES];
        dry[..x.len()].copy_from_slice(x);
        match &mut self.dsp {
            // What each knob adds to the plain sound: at 1, nothing.
            Dsp::Eq { split, sides } => x.iter_mut().zip(sides).for_each(|(x, s)| {
                let (low, mid) = s.split(split, *x);
                *x += low * (v[0] - 1.0) + mid * (v[1] - 1.0) + (*x - low - mid) * (v[2] - 1.0);
            }),
            Dsp::Comp(c) => c.tick(x, v[0]),
            Dsp::Pump { gain, rate } => {
                let (beats, rate64) = (self.v[1].to as f64 / 60.0, *rate as f64);
                let to = 1.0 - v[0] * dip(at as f64 * beats / rate64, PUMP_FALL_SECS * beats);
                let now = gain.map_or(to, |g| g + (to - g) / (PUMP_SMOOTH_SECS * *rate));
                *gain = Some(now);
                x.iter_mut().for_each(|x| *x *= now);
            }
            Dsp::Drive { amount, k, norm } => {
                if v[0] > 0.0 {
                    if *amount != v[0] {
                        *amount = v[0];
                        *k = 1.0 + v[0] * 9.0;
                        // A sound of a normal level (`DRIVE_LEVEL`) comes out as loud as it went in.
                        *norm = *k / (1.0 + (*k * DRIVE_LEVEL).powi(2)).sqrt();
                    }
                    // The curve at next to nothing is not yet the plain sound: the first per cent goes from one to the other.
                    let w = (v[0] * 100.0).min(1.0);
                    x.iter_mut().for_each(|x| {
                        let y = (*x * *k).tanh() / *norm;
                        *x = if w < 1.0 { *x + (y - *x) * w } else { y };
                    });
                }
            }
            Dsp::Echo(e) => {
                let m = middle(x);
                let wet = e.tick(m);
                spread(x, m, 1.0, wet.map(|w| m + w * v[0] * 0.8));
                let even = fx::even(v[0], 0.0, 0.0);
                x.iter_mut().for_each(|x| *x *= even);
            }
            Dsp::Reverb(r) => {
                let (m, keep) = (middle(x), 1.0 - 0.4 * v[0]); // what `Fx` keeps of the sound itself
                let wet = r.plain(m + m);
                spread(x, m, keep, wet.map(|w| m * keep + w * v[0]));
                let even = fx::even(0.0, v[0], 0.0);
                x.iter_mut().for_each(|x| *x *= even);
            }
        }
        if mix != 1.0 {
            x.iter_mut().zip(dry).for_each(|(x, d)| *x = d + (*x - d) * mix);
        }
    }
}

fn middle(x: &[f32]) -> f32 {
    x.iter().sum::<f32>() / x.len() as f32
}

/// Adds to each side what a line made of the middle `m`: its own sound stays, turned down as the line turns the middle down.
fn spread(x: &mut [f32], m: f32, keep: f32, out: [f32; 2]) {
    let one = x.len() == 1;
    for (c, x) in x.iter_mut().enumerate() {
        let wet = if one { (out[0] + out[1]) / 2.0 } else { out[c % 2] };
        *x = *x * keep + (wet - m * keep);
    }
}

pub struct Rack {
    nodes: [Node; N],
    /// Every kind, in the order they run.
    order: [usize; N],
    /// The order it goes to once the chain has faded out, and how much of the chain is heard.
    next: Option<[usize; N]>,
    thru: f32,
    /// Nothing ran since `reset`: the first plan is taken at once.
    fresh: bool,
    pace: f32,
    swap: f32,
    /// Frames since its output was last over `TAIL_END`, and how many make it over.
    still: usize,
    over: usize,
}

impl Rack {
    pub fn new(rate: u32) -> Rack {
        let r = rate.max(1) as f32;
        let over = (STILL_SECS * r) as usize;
        Rack { nodes: std::array::from_fn(|k| Node::new(k, r)), order: std::array::from_fn(|i| i), next: None, thru: 1.0, fresh: true, pace: Glide::pace(r), swap: 1.0 / (SWAP_SECS * r), still: over, over }
    }

    /// Forgets every sound: the next one starts as an export does (no allocation).
    pub fn reset(&mut self) {
        self.nodes.iter_mut().for_each(Node::clear);
        (self.next, self.thru, self.fresh, self.still) = (None, 1.0, true, self.over);
    }

    /// An echo or a room still sounds after the sound that made it.
    pub fn rings(&self) -> bool {
        self.still < self.over && self.nodes.iter().any(|n| n.mix.to > 0.0 && matches!(n.dsp, Dsp::Echo(_) | Dsp::Reverb(_)))
    }

    /// The order for `plan`. The kinds it does not hold stay after the one they followed (one that was taken off fades out where it was).
    fn order_of(&self, plan: &Plan) -> [usize; N] {
        let (mut to, mut n) = ([0; N], plan.n);
        for (i, s) in plan.steps().iter().enumerate() {
            to[i] = s.0;
        }
        for (i, &k) in self.order.iter().enumerate() {
            if to[..n].contains(&k) {
                continue;
            }
            let after = self.order[..i].iter().rev().find_map(|b| to[..n].iter().position(|t| t == b).filter(|_| self.nodes[*b].mix.now > 0.0));
            let at = after.map_or(0, |a| a + 1);
            to.copy_within(at..n, at + 1);
            to[at] = k;
            n += 1;
        }
        to
    }

    fn follow(&mut self, plan: &Plan) {
        self.nodes.iter_mut().for_each(|n| n.mix.to = 0.0);
        for &(k, on, values) in plan.steps() {
            self.nodes[k].set(values);
            self.nodes[k].mix.to = on as u8 as f32;
        }
        let to = self.order_of(plan);
        if std::mem::take(&mut self.fresh) {
            self.nodes.iter_mut().for_each(|n| n.mix.jump());
            self.order = to;
        }
        // Only the ones that are heard have to be faded out to change places.
        let heard = |o: [usize; N]| {
            let (mut v, mut n) = ([N; N], 0);
            for k in o.into_iter().filter(|k| self.nodes[*k].mix.now > 0.0) {
                v[n] = k;
                n += 1;
            }
            v
        };
        if heard(to) == heard(self.order) {
            (self.order, self.next) = (to, None);
        } else {
            self.next = Some(to);
        }
    }

    /// Runs the first `n` frames of `buf` (a buffer per side) through the chain. `at`: the frame of the song they begin at.
    pub fn run(&mut self, plan: &Plan, buf: &mut [Vec<f32>], n: usize, at: u64) {
        self.follow(plan);
        let sides = buf.len().min(SIDES);
        if sides == 0 || self.nodes.iter().all(|n| n.mix.now == 0.0 && n.mix.to == 0.0) {
            self.nodes.iter_mut().for_each(Node::clear);
            (self.thru, self.still) = (1.0, self.over);
            return;
        }
        let mut last = None;
        for i in 0..n {
            let mut x = [0.0f32; SIDES];
            x.iter_mut().zip(buf.iter()).for_each(|(x, b)| *x = b[i]);
            for k in self.order {
                let node = &mut self.nodes[k];
                if node.mix.now != 0.0 || node.mix.to != 0.0 {
                    node.clean = false;
                    node.tick(&mut x[..sides], self.pace, self.thru, at + i as u64);
                }
            }
            // At 0 every effect gets the plain sound, in the old order as in the new one: what an echo keeps has no step in it either.
            if self.next.is_none() {
                self.thru = (self.thru + self.swap).min(1.0);
            } else if self.thru > 0.0 {
                self.thru = (self.thru - self.swap).max(0.0);
            } else {
                self.order = self.next.take().unwrap_or(self.order);
            }
            buf.iter_mut().zip(x).for_each(|(b, x)| b[i] = x);
            if x[..sides].iter().any(|x| x.abs() > TAIL_END) {
                last = Some(i);
            }
        }
        self.still = last.map_or((self.still + n).min(self.over), |i| n - 1 - i);
        for node in self.nodes.iter_mut().filter(|n| n.mix.now == 0.0 && n.mix.to == 0.0) {
            node.clear();
        }
    }
}

/// The effect `key` alone over a whole sound: what a block's step does.
pub(super) fn whole(key: &str, audio: &mut [Vec<f32>], rate: u32, values: &[f32], ctl: &TaskCtl) -> Result<()> {
    let n = audio.first().map_or(0, Vec::len);
    let kind = KINDS.iter().position(|k| *k == key).expect("a kind of the rack");
    // (A file with more sides than the rack has: its last ones go in groups of their own.)
    for part in audio.chunks_mut(SIDES) {
        let mut node = Node::new(kind, rate as f32);
        node.set(std::array::from_fn(|i| values.get(i).copied().unwrap_or(0.0)));
        (node.mix.now, node.mix.to) = (1.0, 1.0);
        for at in (0..n).step_by(STEP) {
            ctl.check()?;
            ctl.set_progress(at as f32 / n as f32);
            for i in at..(at + STEP).min(n) {
                let mut x = [0.0f32; SIDES];
                x.iter_mut().zip(part.iter()).for_each(|(x, c)| *x = c[i]);
                node.tick(&mut x[..part.len()], 1.0, 1.0, i as u64);
                part.iter_mut().zip(x).for_each(|(c, x)| c[i] = x);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{
        editor::Editor,
        effects::{chain_tests, find},
        model::{Project, Source, SourceInfo},
        render::{render, Mixer},
    };
    use std::sync::Arc;

    const RATE: u32 = 48_000;

    /// `secs` of a rough sound on two sides that differ.
    pub fn song(secs: f32) -> Project {
        let n = (secs * RATE as f32) as usize;
        let side = |f: f32| (0..n).map(|i| ((i as f32 * f).sin() + 0.5 * (i as f32 * f * 7.3).sin()) * 0.4 * (1.0 - (i % 12_000) as f32 / 12_000.0)).collect::<Vec<f32>>();
        Project::from_source(Arc::new(Source::new(RATE, vec![side(0.02), side(0.027)], SourceInfo::default())))
    }

    /// The values at which each kind does nothing.
    fn neutral(key: &str) -> Vec<f32> {
        find(key).unwrap().params().iter().map(|p| if p.key == "tempo" { p.default } else { 0.0 }).collect()
    }

    #[test]
    fn a_chain_at_neutral_changes_nothing_bit_for_bit() {
        let plain = song(1.0);
        let mut p = plain.clone();
        KINDS.iter().for_each(|k| p.tracks[0].fx.set(k, neutral(k)));
        assert!(render(&p, 0..48_000) == render(&plain, 0..48_000));
        // And off, whatever the knobs say.
        KINDS.iter().for_each(|k| p.tracks[0].fx.set(k, crate::core::effects::defaults(find(k).unwrap())));
        assert!(render(&p, 0..48_000) != render(&plain, 0..48_000));
        p.tracks[0].fx.0.iter_mut().for_each(|s| s.on = false);
        assert!(render(&p, 0..48_000) == render(&plain, 0..48_000));
    }

    /// On a track and on its block an effect is the same, whatever the size of the stretches.
    #[test]
    fn a_track_and_a_block_give_the_same_sound() {
        let p = song(1.0);
        for k in KINDS {
            let values = crate::core::effects::defaults(find(k).unwrap());
            let block = chain_tests::with_fx(&p, &[(k, values.clone())]);
            let mut track = p.clone();
            track.tracks[0].fx.set(k, values);
            let (a, b) = (render(&block, 0..48_000), render(&track, 0..48_000));
            let worst = a.iter().flatten().zip(b.iter().flatten()).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(worst < 1e-6, "{k}: {worst}");
            let (mut m, mut out) = (Mixer::new(&track, 2, 777), vec![Vec::new(); 2]);
            let mut buf = vec![vec![0.0; 777]; 2];
            for at in (0..47_000).step_by(777) {
                m.render(&track, at, &mut buf);
                out.iter_mut().zip(&buf).for_each(|(o, b)| o.extend_from_slice(b));
            }
            assert!(out[0][..47_000] == b[0][..47_000], "{k}");
        }
    }

    #[test]
    fn a_new_order_is_heard_and_undo_gives_the_same_samples_back() {
        let mut ed = Editor::new(song(1.0), None);
        let heard = |ed: &Editor| render(ed.project(), 0..48_000);
        let step = |ed: &mut Editor, f: &dyn Fn(&mut Chain)| {
            ed.tweak(|p| f(&mut p.tracks[0].fx)).unwrap();
            ed.end_tweak();
        };
        step(&mut ed, &|c| {
            c.set("drive", vec![80.0]);
            c.set("reverb", vec![60.0]);
        });
        let before = heard(&ed);
        step(&mut ed, &|c| c.arrange(&["reverb", "drive"]));
        assert!(heard(&ed) != before);
        ed.undo().unwrap().expect("a step");
        assert!(heard(&ed) == before);
        ed.undo().unwrap().expect("the first one");
        assert!(ed.project().tracks[0].fx.0.is_empty());
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|x| x * x).sum::<f32>() / x.len() as f32).sqrt()
    }

    fn db(a: f32, b: f32) -> f32 {
        20.0 * (a / b).log10()
    }

    fn run(key: &str, x: &[f32], values: &[f32]) -> Vec<f32> {
        let mut a = vec![x.to_vec()];
        whole(key, &mut a, RATE, values, &TaskCtl::default()).unwrap();
        a.remove(0)
    }

    #[test]
    fn each_eq_knob_moves_its_own_part_of_the_sound() {
        let gain = |hz: f32, values: [f32; 3]| {
            let x: Vec<f32> = (0..RATE).map(|i| (i as f32 * hz * std::f32::consts::TAU / RATE as f32).sin() * 0.3).collect();
            db(rms(&run("eq", &x, &values)[9600..]), rms(&x[9600..]))
        };
        for (hz, i) in [(40.0, 0), (1000.0, 1), (14_000.0, 2)] {
            for v in [-18.0, 12.0] {
                let mut only = [0.0; 3];
                only[i] = v;
                let g = gain(hz, only);
                assert!(g / v > 0.65 && g / v < 1.05, "{hz} Hz at {v} dB: {g}");
                let mut others = [v; 3];
                others[i] = 0.0;
                assert!(gain(hz, others).abs() < 3.5, "{hz} Hz with the others at {v}: {}", gain(hz, others));
            }
        }
    }

    #[test]
    fn the_compressor_evens_the_sound_and_keeps_its_loudness_at_any_level() {
        // A second loud, a second 12 dB under, struck notes that die away in both.
        let x: Vec<f32> = (0..RATE as usize * 8).map(|i| {
            let (t, loud) = ((i % 12_000) as f32 / 12_000.0, if (i / RATE as usize).is_multiple_of(2) { 0.8 } else { 0.2 });
            (i as f32 * 0.04).sin() * loud * (-3.0 * t).exp()
        }).collect();
        for level in [1.0, 0.05] {
            let x: Vec<f32> = x.iter().map(|x| x * level).collect();
            let part = |x: &[f32], s: usize| rms(&x[s * RATE as usize + 4800..(s + 1) * RATE as usize]);
            let mut last = db(part(&x, 6), part(&x, 7));
            for amount in [50.0, 100.0] {
                let y = run("compressor", &x, &[amount]);
                let gap = db(part(&y, 6), part(&y, 7));
                assert!(gap < last - 2.0, "steadier: {last} then {gap} dB");
                last = gap;
                let louder = db(rms(&y[96_000..]), rms(&x[96_000..]));
                assert!(louder.abs() < 2.5, "about as loud: {louder} dB at {amount} %, level {level}");
                let peak = y.iter().fold(0.0f32, |m, x| m.max(x.abs())) / (0.8 * level);
                println!("{amount} %, level {level}: {gap:.1} dB apart, {louder:+.1} dB, peak x{peak:.2}");
                assert!(peak < 1.6, "no peak far over what there was: {peak}");
            }
        }
        // A hiss under the sound stays down once it has stopped.
        let mut x: Vec<f32> = (0..96_000).map(|i| if i < 48_000 { (i as f32 * 0.04).sin() * 0.5 } else { 0.0 }).collect();
        x.iter_mut().enumerate().for_each(|(i, x)| *x += ((i * 7919) % 997) as f32 / 997.0 * 0.002 - 0.001);
        let y = run("compressor", &x, &[100.0]);
        assert!(db(rms(&y[80_000..]), rms(&x[80_000..])) < 1.0);
    }

    #[test]
    fn the_pump_dips_once_a_beat_on_the_beat() {
        let y = run("pump", &vec![1.0; 96_000], &[80.0, 120.0]);
        let low: Vec<usize> = (1..95_999).filter(|&i| y[i] < y[i - 1] && y[i] <= y[i + 1]).collect();
        assert_eq!(low.len(), 3, "{low:?}");
        assert!(low.iter().zip([24_000, 48_000, 72_000]).all(|(l, b)| l.abs_diff(b) < 480 && (y[*l] - 0.2).abs() < 0.02), "{low:?}");
        assert!((y[20_000] - 1.0).abs() < 1e-3, "all of it between the beats");
        assert!(y.windows(2).all(|w| (w[1] - w[0]).abs() < 0.005), "no step");
    }

    /// 8 tracks with 4 effects each: what a second of sound costs (run with `--profile fast`).
    #[test]
    #[ignore]
    fn eight_tracks_of_four_effects_cost() {
        let mut p = song(10.0);
        ["eq", "compressor", "echo", "reverb"].iter().for_each(|k| p.tracks[0].fx.set(k, crate::core::effects::defaults(find(k).unwrap())));
        for _ in 1..8 {
            let t = crate::core::model::Track { id: crate::core::model::next_id(), ..p.tracks[0].clone() };
            p.tracks.push(t);
        }
        let mut plain = p.clone();
        plain.tracks.iter_mut().for_each(|t| t.fx = Chain::default());
        for (name, p) in [("plain", &plain), ("4 effects each", &p)] {
            let (mut m, mut buf) = (Mixer::new(p, 2, 480), vec![vec![0.0; 480]; 2]);
            let (mut worst, all) = (0.0f64, std::time::Instant::now());
            for at in (0..480_000).step_by(480) {
                let t = std::time::Instant::now();
                m.render(p, at, &mut buf);
                worst = worst.max(t.elapsed().as_secs_f64());
            }
            println!("{name}: {:.2} % of one core, worst stretch of 10 ms {:.2} ms", all.elapsed().as_secs_f64() * 10.0, worst * 1000.0);
        }
    }

    /// Each effect off against 25, 50 and 100 %, on sounds of every kind: none changes how loud they are, but the ones made for it.
    #[test]
    fn no_effect_changes_the_loudness() {
        use crate::core::instrument::{loud_tests::Meter, params::Sound, preset, render, Note};
        let level = |x: &[f32]| {
            let mut m = Meter::default();
            x.as_chunks::<192>().0.iter().for_each(|x| m.hear([x, x]));
            (0..12).map(|i| m.top(i as f32 * 0.5, i as f32 * 0.5 + 0.5)).fold((0.0, 0), |(s, n), v| (s + 10f32.powf(v / 10.0), n + 1)).0.log10() * 10.0
        };
        let mut worst = Vec::new();
        for (name, sound) in [("plain", Sound::default()), ("Soft piano", preset::factory("Soft piano").unwrap()), ("Pluck", preset::factory("Pluck").unwrap()), ("Warm pad", preset::factory("Warm pad").unwrap()), ("8-bit bass", preset::factory("8-bit bass").unwrap())] {
            let notes: Vec<Note> = (0..12).flat_map(|i| [0, 4, 7].map(|k| Note { start: i * 24_000, len: 20_000, key: 48 + k + (i % 4) as u8 * 5, velocity: 100, bend: Default::default() })).collect();
            let [x, _] = render::notes(&sound, &notes, 48_000, 0);
            let was = level(&x);
            for key in ["compressor", "drive", "echo", "reverb"] {
                let now = [25.0, 50.0, 100.0].map(|v| level(&run(key, &x, &[v])) - was);
                println!("{key:<12}{name:<12}{}", now.map(|v| format!("{v:6.1}")).join(""));
                // Leveling is the compressor's work; a pad on its way in is under the level the Drive goes by, and is lifted as any quiet sound.
                if key == "compressor" || (key, name) == ("drive", "Warm pad") {
                    continue;
                }
                worst.extend(now.into_iter().filter(|v| v.abs() > 1.5).map(|v| format!("{key} {name} {v:.1}")));
            }
        }
        assert!(worst.is_empty(), "{worst:?}");
    }
}

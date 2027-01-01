//! Effects after the voices: chorus, echo and a small Freeverb-style reverb, and the filter the synth and the vowel share. All memory
//! is allocated in `new`.

/// Chorus: each side reads the sound back from a delay of about 20 ms that a slow wave moves by a few ms (the two sides in step a
/// quarter wave apart, so the left and right differ and the sound widens).
const CHORUS_BASE: f32 = 0.019;
const CHORUS_DEPTH: f32 = 0.0045;
const CHORUS_HZ: [f32; 2] = [0.55, 0.7];

const ECHO_SECS: [f32; 2] = [0.31, 0.47];
const ECHO_FEEDBACK: f32 = 0.38;
/// Freeverb's delay lengths at 44.1 kHz; the right channel is a little longer so the two differ.
const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASSES: [usize; 4] = [556, 441, 341, 225];
const SPREAD: usize = 23;
const ROOM: f32 = 0.84;
const DAMP: f32 = 0.2;
const REVERB_IN: f32 = 0.015;
/// Clarity at 100 %: the low end that stays out of the echo and the reverb (Hz), and how much longer the room rings without it.
const ECHO_CUT: f32 = 400.0;
const REVERB_CUT: f32 = 320.0;
const CLEAR_ROOM: f32 = 0.07;
/// The vowel "ah": what stays under the voice's bands (Hz), then the bands (Hz, gain, Q).
pub(super) const VOWEL_LOW: f32 = 900.0;
pub(super) const VOWEL: [(f32, f32, f32); 3] = [(620.0, 1.6, 4.0), (1150.0, 1.2, 7.0), (2700.0, 1.6, 7.0)];

/// The drop: how long the record takes to stop, the speed under which it goes out (two octaves down), and the way back (s).
const BRAKE_SECS: f32 = 0.6;
const BRAKE_OUT: f32 = 0.25;
const BACK_SECS: f32 = 0.008;

/// The limiter: the loudest a sample gets, how long the gain waits after a peak and how fast it comes back (s).
pub const CEILING: f32 = 0.98;
const LIMIT_HOLD_SECS: f32 = 0.1;
const LIMIT_BACK_SECS: f32 = 1.0;

/// The numbers of a two-pole state variable filter at `hz`.
#[derive(Clone, Copy, Default)]
pub struct Coef {
    k: f32,
    a1: f32,
    a2: f32,
    a3: f32,
}

impl Coef {
    pub fn new(hz: f32, q: f32, rate: f32) -> Coef {
        let (g, k) = ((std::f32::consts::PI * hz.min(0.45 * rate) / rate).tan(), 1.0 / q);
        let a1 = 1.0 / (1.0 + g * (g + k));
        Coef { k, a1, a2: g * a1, a3: g * g * a1 }
    }
}

#[derive(Clone, Copy, Default)]
pub struct Svf {
    ic1: f32,
    ic2: f32,
}

impl Svf {
    /// The low part of `x` and its band (gain 1 at the filter's frequency); the high part is what is left of `x`.
    pub fn split(&mut self, c: &Coef, x: f32) -> (f32, f32) {
        let v3 = x - self.ic2;
        let v1 = c.a1 * self.ic1 + c.a2 * v3;
        let v2 = self.ic2 + c.a2 * self.ic1 + c.a3 * v3;
        self.ic1 = flush(2.0 * v1 - self.ic1);
        self.ic2 = flush(2.0 * v2 - self.ic2);
        (v2, c.k * v1)
    }

    pub fn high(&mut self, c: &Coef, x: f32) -> f32 {
        let (low, band) = self.split(c, x);
        x - low - band
    }

    /// `x` with its band at `gain`.
    pub fn bell(&mut self, c: &Coef, x: f32, gain: f32) -> f32 {
        x + self.split(c, x).1 * (gain - 1.0)
    }
}

/// A mouth: the sound goes through the bands of a sung "ah", the same ones whatever the note (that is what makes a choir).
pub struct Mouth {
    low: Coef,
    bands: [Coef; 3],
    pub state: [[Svf; 4]; 2],
}

impl Mouth {
    pub fn new(rate: f32) -> Self {
        Mouth { low: Coef::new(VOWEL_LOW, 0.7, rate), bands: VOWEL.map(|(hz, _, q)| Coef::new(hz, q, rate)), state: Default::default() }
    }

    pub fn tick(&mut self, x: [f32; 2], amount: f32) -> [f32; 2] {
        std::array::from_fn(|c| {
            let s = &mut self.state[c];
            let mut y = s[3].split(&self.low, x[c]).0;
            for ((s, b), (_, gain, _)) in s.iter_mut().zip(&self.bands).zip(VOWEL) {
                y += s.split(b, x[c]).1 * gain;
            }
            x[c] + (y - x[c]) * amount
        })
    }
}

/// The combs of one side, side by side: the compiler makes a few instructions of the eight.
struct Combs {
    bufs: [Vec<f32>; COMBS.len()],
    i: [usize; COMBS.len()],
    store: [f32; COMBS.len()],
}

impl Combs {
    fn new(len: impl Fn(usize) -> usize) -> Self {
        Combs { bufs: COMBS.map(|n| vec![0.0; len(n).max(1)]), i: Default::default(), store: Default::default() }
    }

    /// Their sum.
    fn tick(&mut self, x: f32, room: f32) -> f32 {
        let out: [f32; COMBS.len()] = std::array::from_fn(|k| self.bufs[k][self.i[k]]);
        let mut back = [0.0; COMBS.len()];
        for k in 0..COMBS.len() {
            self.store[k] = flush(out[k] * (1.0 - DAMP) + self.store[k] * DAMP);
            back[k] = flush(x + self.store[k] * room);
        }
        for ((buf, i), back) in self.bufs.iter_mut().zip(&mut self.i).zip(back) {
            buf[*i] = back;
            *i = next(*i, buf.len());
        }
        out.iter().sum()
    }
}

struct Allpass {
    buf: Vec<f32>,
    i: usize,
}

impl Allpass {
    fn new(n: usize) -> Self {
        Allpass { buf: vec![0.0; n.max(1)], i: 0 }
    }

    fn tick(&mut self, x: f32) -> f32 {
        let held = self.buf[self.i];
        self.buf[self.i] = flush(x + held * 0.5);
        self.i = next(self.i, self.buf.len());
        held - x
    }
}

/// Nothing passes full scale: what would goes down at once with everything else, both sides alike, waits longer than the slowest note's
/// swing and comes back slowly. A gain, not a curve on each sample: a loud chord stays clean. Under `CEILING` it does nothing.
pub struct Limiter {
    pub gain: f32,
    top: f32,
    wait: u32,
    hold: u32,
    back: f32,
}

impl Limiter {
    pub fn new(rate: f32) -> Self {
        Limiter { gain: 1.0, top: CEILING, wait: 0, hold: (LIMIT_HOLD_SECS * rate) as u32, back: 1.0 - (-1.0 / (LIMIT_BACK_SECS * rate)).exp() }
    }

    /// The one on the whole mix (the player, the export, what is played live): up to full scale it is the mix, bit for bit.
    pub fn master(rate: f32) -> Self {
        Limiter { top: 1.0, ..Limiter::new(rate) }
    }

    pub fn tick(&mut self, l: f32, r: f32) -> (f32, f32) {
        let gain = self.follow(self.top / l.abs().max(r.abs()).max(self.top));
        (l * gain, r * gain)
    }

    /// `tick` on every frame of `buf` (one buffer per channel).
    pub fn run(&mut self, buf: &mut [Vec<f32>]) {
        for i in 0..buf.first().map_or(0, Vec::len) {
            let loud = buf.iter().fold(0.0f32, |m, c| m.max(c[i].abs()));
            let gain = self.follow(self.top / loud.max(self.top));
            if gain != 1.0 {
                buf.iter_mut().for_each(|c| c[i] *= gain);
            }
        }
    }

    /// The gain for a sample that `most` brings down to the top.
    pub fn follow(&mut self, most: f32) -> f32 {
        if most <= self.gain {
            (self.gain, self.wait) = (most, self.hold);
        } else if self.wait > 0 {
            self.wait -= 1;
        } else {
            // Never a step too small to count near 1: it has to get there, for the sound to be untouched again.
            self.gain = (self.gain + ((1.0 - self.gain) * self.back).max(1e-7)).min(most);
        }
        self.gain
    }
}

/// What the synth plays, as a record someone brakes: it slows down evenly to a stop. Let go, the sound that went on meanwhile is back.
pub struct Brake {
    pub down: bool,
    /// What was played since the brake went on. A record that slows down evenly to a stop plays half of the time it takes.
    tape: Vec<[f32; 2]>,
    /// Samples since the brake went on, where the tape is read, and how much of it is heard (0: the brake is off).
    t: usize,
    at: f32,
    heard: f32,
    stop: f32,
    back: f32,
}

impl Brake {
    pub fn new(rate: f32) -> Self {
        let stop = BRAKE_SECS * rate;
        Brake { down: false, tape: vec![[0.0; 2]; (stop / 2.0) as usize + 2], t: 0, at: 0.0, heard: 0.0, stop, back: 1.0 / (BACK_SECS * rate) }
    }

    pub fn run(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right) {
            // Pressed again on its way back: it is all the way back first.
            if self.heard == 0.0 {
                if !self.down {
                    return;
                }
                (self.t, self.at, self.heard) = (0, 0.0, 1.0);
            }
            if let Some(x) = self.tape.get_mut(self.t) {
                *x = [*l, *r];
            }
            let speed = (1.0 - self.t as f32 / self.stop).max(0.0);
            let (i, f) = ((self.at as usize).min(self.tape.len() - 2), self.at.fract());
            let gain = (speed / BRAKE_OUT).min(1.0) * self.heard;
            for (c, x) in [l, r].into_iter().enumerate() {
                *x = *x * (1.0 - self.heard) + (self.tape[i][c] * (1.0 - f) + self.tape[i + 1][c] * f) * gain;
            }
            self.at += speed;
            self.t += 1;
            if !self.down || self.heard < 1.0 {
                self.heard = (self.heard - self.back).max(0.0);
            }
        }
    }
}

/// The echo's two lines, one per side.
pub struct Echoes {
    lines: [Vec<f32>; 2],
    i: [usize; 2],
}

impl Echoes {
    pub fn new(rate: f32) -> Self {
        Echoes { lines: ECHO_SECS.map(|t| vec![0.0; (t * rate) as usize + 1]), i: [0; 2] }
    }

    pub fn clear(&mut self) {
        self.lines.iter_mut().for_each(|e| e.fill(0.0));
    }

    /// `x` goes in; what comes back on each side.
    pub fn tick(&mut self, x: f32) -> [f32; 2] {
        std::array::from_fn(|c| {
            let (buf, i) = (&mut self.lines[c], &mut self.i[c]);
            let wet = buf[*i];
            buf[*i] = flush(x + wet * ECHO_FEEDBACK);
            *i = next(*i, buf.len());
            wet
        })
    }
}

/// The room.
pub struct Room {
    combs: [Combs; 2],
    allpasses: [Vec<Allpass>; 2],
}

impl Room {
    pub fn new(rate: f32) -> Self {
        let scale = |n: usize| (n as f32 * rate / 44_100.0) as usize;
        let side = |extra: usize| -> (Combs, Vec<Allpass>) { (Combs::new(|n| scale(n + extra)), ALLPASSES.map(|n| Allpass::new(scale(n + extra))).into()) };
        let (left, right) = (side(0), side(SPREAD));
        Room { combs: [left.0, right.0], allpasses: [left.1, right.1] }
    }

    pub fn clear(&mut self) {
        self.combs.iter_mut().for_each(|c| {
            c.bufs.iter_mut().for_each(|b| b.fill(0.0));
            c.store = Default::default();
        });
        self.allpasses.iter_mut().flatten().for_each(|a| a.buf.fill(0.0));
    }

    /// The room for `both` sides added up, without Clarity.
    pub fn plain(&mut self, both: f32) -> [f32; 2] {
        self.tick(both * REVERB_IN, ROOM)
    }

    fn tick(&mut self, input: f32, room: f32) -> [f32; 2] {
        std::array::from_fn(|c| {
            let mut wet = self.combs[c].tick(input, room);
            for a in &mut self.allpasses[c] {
                wet = a.tick(wet);
            }
            wet
        })
    }
}

pub struct Fx {
    rate: f32,
    chorus: Vec<f32>,
    chorus_i: usize,
    chorus_phase: [f32; 2],
    echo: Echoes,
    room: Room,
    cuts: [(Coef, Svf); 2],
}

impl Fx {
    pub fn new(rate: f32) -> Self {
        Fx { rate, chorus: vec![0.0; ((CHORUS_BASE + CHORUS_DEPTH) * rate) as usize + 4], chorus_i: 0, chorus_phase: [0.0, 0.25], echo: Echoes::new(rate), room: Room::new(rate), cuts: [ECHO_CUT, REVERB_CUT].map(|hz| (Coef::new(hz, 0.7, rate), Svf::default())) }
    }

    /// Forgets every line: the room is empty again (no allocation).
    pub fn clear(&mut self) {
        self.chorus.fill(0.0);
        self.echo.clear();
        self.room.clear();
        self.cuts.iter_mut().for_each(|c| c.1 = Svf::default());
    }

    /// Takes what the lines of `o` hold (the same rate, no allocation).
    pub fn copy(&mut self, o: &Fx) {
        self.chorus.copy_from_slice(&o.chorus);
        (self.chorus_i, self.chorus_phase, self.echo.i, self.cuts) = (o.chorus_i, o.chorus_phase, o.echo.i, o.cuts);
        self.echo.lines.iter_mut().zip(&o.echo.lines).for_each(|(a, b)| a.copy_from_slice(b));
        self.room.combs.iter_mut().zip(&o.room.combs).for_each(|(a, b)| {
            a.bufs.iter_mut().zip(&b.bufs).for_each(|(a, b)| a.copy_from_slice(b));
            (a.i, a.store) = (b.i, b.store);
        });
        self.room.allpasses.iter_mut().flatten().zip(o.room.allpasses.iter().flatten()).for_each(|(a, b)| {
            a.buf.copy_from_slice(&b.buf);
            a.i = b.i;
        });
    }

    /// The sound `x` with the chorus mixed in (the dry sound when `chorus` is 0).
    fn chorus(&mut self, x: [f32; 2], chorus: f32) -> [f32; 2] {
        let n = self.chorus.len();
        self.chorus[self.chorus_i] = (x[0] + x[1]) * 0.5;
        let mut out = x;
        if chorus > 0.001 {
            for (c, o) in out.iter_mut().enumerate() {
                self.chorus_phase[c] = wrap(self.chorus_phase[c] + CHORUS_HZ[c] / self.rate);
                let delay = (CHORUS_BASE + CHORUS_DEPTH * sine(self.chorus_phase[c])) * self.rate;
                // Between two stored samples.
                let (whole, part) = (delay as usize, turn(delay));
                let at = |back: usize| self.chorus[if back > self.chorus_i { self.chorus_i + n - back } else { self.chorus_i - back }];
                *o *= 1.0 - 0.4 * chorus;
                *o += (at(whole) * (1.0 - part) + at(whole + 1) * part) * 0.8 * chorus;
            }
        }
        self.chorus_i = next(self.chorus_i, n);
        out
    }

    /// One mono sample in, one stereo frame out. `chorus`, `echo` and `reverb` are the mixes, 0..1. The lines
    /// always run, so an effect turned up later does not play old sound.
    pub fn process(&mut self, x: f32, echo: f32, reverb: f32, chorus: f32) -> (f32, f32) {
        self.stereo([x, x], x, echo, reverb, chorus, 0.0)
    }

    /// What goes to the echo (0) or the reverb (1), without its low end at `clear` 1.
    fn cut(&mut self, i: usize, x: f32, clear: f32) -> f32 {
        let (c, s) = &mut self.cuts[i];
        if clear > 0.001 { x + (s.high(c, x) - x) * clear } else { x }
    }

    /// `process` for a sound with two sides, of which `to_echo` goes to the echo. `clear`: how much of the low end stays out of the echo and
    /// the reverb, 0..1.
    pub fn stereo(&mut self, x: [f32; 2], to_echo: f32, echo: f32, reverb: f32, chorus: f32, clear: f32) -> (f32, f32) {
        let mut out = self.chorus(x, chorus);
        let x = self.cut(0, to_echo, clear);
        out.iter_mut().zip(self.echo.tick(x)).for_each(|(o, wet)| *o += wet * echo * 0.8);
        let input = self.cut(1, (out[0] + out[1]) * REVERB_IN, clear);
        let room = ROOM + CLEAR_ROOM * clear;
        out.iter_mut().zip(self.room.tick(input, room)).for_each(|(o, wet)| *o = *o * (1.0 - 0.4 * reverb) + wet * reverb);
        (out[0], out[1])
    }
}

/// What makes a sound as loud with these effects as without, half way between one that dies away before its echo and one that goes on: the chorus and
/// the dry sound add up by their power, the room gives back less than it takes.
pub fn even(echo: f32, reverb: f32, chorus: f32) -> f32 {
    let chorus = 1.0 / ((1.0 - 0.4 * chorus).powi(2) + 0.64 * chorus * chorus).sqrt();
    chorus * (1.0 + 0.35 * reverb * (1.0 - 0.7 * reverb)) / (1.0 + 0.15 * echo * echo)
}

/// `x` without its whole turns: 0..1. Much faster than `floor`, which is a call on the processors Micus is built for, and the same to the bit.
#[inline(always)]
pub fn turn(x: f32) -> f32 {
    let part = x - x as i32 as f32;
    if part < 0.0 { part + 1.0 } else { part }
}

/// `turn` for less than two turns: quicker still.
#[inline(always)]
pub fn wrap(x: f32) -> f32 {
    if x >= 1.0 { x - 1.0 } else { x }
}

/// The sine of `p` turns (0..1), within 2.5e-7: several times faster than `sin`, and a voice asks for up to nine per sample.
#[inline(always)]
pub fn sine(p: f32) -> f32 {
    let quarter = if p < 0.25 { p } else if p < 0.75 { 0.5 - p } else { p - 1.0 };
    let x = quarter * std::f32::consts::TAU;
    let x2 = x * x; // not `powi(2)`: without optimisation it rounds differently
    x * (1.0 + x2 * (-1.0 / 6.0 + x2 * (1.0 / 120.0 + x2 * (-1.0 / 5040.0 + x2 * (1.0 / 362_880.0 - x2 / 39_916_800.0)))))
}

/// The place after `i` in a line of `n` (much faster than a division, for more than fifty of them per sample).
fn next(i: usize, n: usize) -> usize {
    if i + 1 == n { 0 } else { i + 1 }
}

/// Tiny values become zero: a decaying loop would end in denormal numbers, which are slow.
fn flush(x: f32) -> f32 {
    if x.abs() < 1e-18 { 0.0 } else { x }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f32 = 48_000.0;

    #[test]
    fn the_quick_sine_and_turn_are_the_real_ones() {
        for i in 0..1_000_000 {
            let p = i as f32 / 1e6;
            assert!((sine(p) as f64 - (p as f64 * std::f64::consts::TAU).sin()).abs() < 2.5e-7, "{p}");
            let x = (p - 0.5) * 7.0;
            assert_eq!(turn(x), x - x.floor(), "{x}");
        }
    }

    #[test]
    fn the_limiter_is_a_gain_and_touches_nothing_under_the_top() {
        let mut lim = Limiter::new(RATE);
        let wave = |i: usize, loud: f32| loud * (i as f32 * 55.0 * std::f32::consts::TAU / RATE).sin();
        for i in 0..9600 {
            let x = wave(i, 0.97);
            assert_eq!(lim.tick(x, -x * 0.5), (x, -x * 0.5), "bit for bit");
        }
        let (mut top, mut left, mut all, mut last, mut gain) = (0.0f32, 0.0, 0.0, 0.0f32, 1.0f32);
        for i in 0..48_000 {
            let x = wave(i, 3.0);
            let (l, r) = lim.tick(x, x * 0.5);
            top = top.max(l.abs());
            assert!(l.abs() <= CEILING * 1.000_001 && (l * 0.5 - r).abs() < 1e-6, "both sides alike");
            assert!((l - last).abs() <= 3.0 * 55.0 * std::f32::consts::TAU / RATE * 1.01, "no step");
            assert!(lim.gain <= gain || i < 480, "a held sound does not pump");
            last = l;
            if i > 480 {
                left += (l - wave(i, CEILING)).powi(2);
                all += l * l;
            } else {
                gain = lim.gain * 1.001;
            }
        }
        assert!(top > 0.97 && 10.0 * (left / all).log10() < -60.0, "clean once the peak has passed: {}", 10.0 * (left / all).log10());
        let mut back = 0;
        while lim.gain < 1.0 && back < 480_000 {
            lim.tick(0.1, 0.1);
            back += 1;
        }
        assert!((48_000..480_000).contains(&back), "back to the sound untouched, slowly");
        assert_eq!(lim.tick(0.7, 0.3), (0.7, 0.3));
    }
}

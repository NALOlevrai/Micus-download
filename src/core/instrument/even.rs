//! Every note as loud as every other, whatever the sound, its settings and the key: how loud a note is going to be is worked out from its
//! settings and, for a recording, from what was read of it once, when it starts or a knob moves. Nothing listens to what is played.
//! Loudness as BS.1770 weighs it, over the loudest 200 ms at the start of a note.

use super::{
    bank::{Inst, Pcm, Src, Zone, MAX_LAYERS},
    gm,
    params::{index, Sound},
    synth::TREMOLO_MAX,
    voice::{bloom_oct, FENV_OCT, METAL_INDEX, OPEN_HZ},
};
use realfft::RealFftPlanner;

/// What a note struck at `TOUCH` is to be with the Volume in the middle, in LUFS.
const TARGET: f32 = -15.2;
/// Half octaves a recording is measured in, from `LOW_HZ` up, `HOPS` times a second.
pub const BANDS: usize = 20;
const LOW_HZ: f32 = 28.0;
const HOPS: usize = 40;
const START_SECS: usize = 4;
/// Hops with one spectrum for all.
const ALIKE: usize = 4;
/// The loudest moment of a note is looked for in its first `REACH` tenths of a second, `PART` hops each; the furthest it is brought down or up (dB).
const REACH: usize = 12;
const PART: usize = HOPS / 10;
/// The highest peak of a note (at `TOUCH`): a pluck much shorter than the ear's 200 ms would hit the limiter to be as loud as the others.
const PEAK: f32 = 0.5;
const MOST: (f32, f32) = (-30.0, 40.0);
/// The partials of the oscillator by quarter octaves, `UNDER` of them below the note.
const PARTIALS: usize = 52;
const UNDER: i32 = 14;
const HARMONICS: usize = 32;
/// How many harmonics the FM spreads one by one.
const SPREAD: usize = 4;

const VOLUME: usize = index("volume");
const BRIGHTNESS: usize = index("brightness");
const RESONANCE: usize = index("resonance");
const ATTACK: usize = index("attack");
const DECAY: usize = index("decay");
const SUSTAIN: usize = index("sustain");
const SHAPE: usize = index("shape");
const PULSE: usize = index("pulse");
const METAL: usize = index("metal");
const RATIO: usize = index("ratio");
const NOISE: usize = index("noise");
const VOWEL: usize = index("vowel");
const MOVEMENT: usize = index("movement");
const FENV: usize = index("fenv");
const BLOOM: usize = index("bloom");
const TREMOLO: usize = index("tremolo");
const DRIVE: usize = index("drive");
const CLARITY: usize = index("clarity");

/// Of each `HOPS`th of a second of a recording, as it was recorded: the power of each band, and its peak against its power.
pub type Heard = Vec<([f32; BANDS], f32)>;

/// `whole`: its notes may start anywhere in it, else near its start (`START_SECS`: as far as a note two octaves up gets while it is looked at, about).
pub fn hear(pcm: &Pcm, whole: bool) -> Heard {
    let hop = hop(pcm);
    let n = (ALIKE * hop).next_power_of_two() / 2;
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(n);
    let (mut w, mut f) = (fft.make_input_vec(), fft.make_output_vec());
    let hops = pcm.data.len().div_ceil(hop).min(if whole { usize::MAX } else { START_SECS * HOPS });
    let band: Vec<usize> = (0..=n / 2).map(|i| ((i.max(1) as f32 * pcm.rate as f32 / n as f32 / LOW_HZ).log2() * 2.0).round().clamp(0.0, BANDS as f32 - 1.0) as usize).collect();
    // Of the middle of each `ALIKE` hops.
    let spectra: Vec<[f32; BANDS]> = (0..hops.div_ceil(ALIKE)).map(|i| {
        let near = &pcm.data[i * ALIKE * hop..];
        let near = &near[..near.len().min(n)];
        w.fill(0.0);
        w.iter_mut().zip(near).enumerate().for_each(|(i, (w, v))| *w = *v as f32 / 32768.0 * (0.5 - 0.5 * (i as f32 * std::f32::consts::TAU / near.len() as f32).cos()));
        let mut out = [0.0; BANDS];
        if fft.process(&mut w, &mut f).is_ok() {
            for (i, v) in f.iter().enumerate().skip(1) {
                out[band[i]] += v.norm_sqr();
            }
        }
        let all = out.iter().sum::<f32>().max(1e-20);
        out.map(|p| p / all)
    }).collect();
    (0..hops).map(|i| {
        let part = &pcm.data[i * hop..((i + 1) * hop).min(pcm.data.len())];
        let power = part.iter().map(|v| (*v as f32 / 32768.0).powi(2)).sum::<f32>() / part.len() as f32;
        let top = part.iter().map(|v| (*v as f32 / 32768.0).powi(2)).fold(0.0, f32::max);
        (spectra[i / ALIKE].map(|p| p * power), top / power.max(1e-12))
    }).collect()
}

/// Two recordings of one stroke: their first half second goes the same way.
pub fn in_step(a: &Pcm, b: &Pcm) -> bool {
    if a.data.len() != b.data.len() {
        return false;
    }
    let (mut both, mut one, mut two) = (0.0f64, 0.0f64, 0.0f64);
    for (a, b) in a.data.iter().zip(&b.data).take(a.rate as usize / 2) {
        let (a, b) = (*a as f64, *b as f64);
        (both, one, two) = (both + a * b, one + a * a, two + b * b);
    }
    both > 0.5 * (one * two).sqrt()
}

fn hop(pcm: &Pcm) -> usize {
    (pcm.rate as usize / HOPS).max(64)
}

/// BS.1770's weight of a frequency (as a power). The very low end is not lifted without end to make up for it.
fn ear(hz: f32) -> f32 {
    let (low, high) = ((hz / 38.0).powi(2), (hz / 1682.0).powi(4));
    (low / (1.0 + low)).powi(2).max(0.4) * (1.0 + 2.51 * high) / (1.0 + high)
}

/// The A weight of a frequency (as a power): what the ear has of a low note, far less than `ear` says.
fn low_ear(hz: f32) -> f32 {
    let q = hz * hz;
    let a = 1.2589 * 12194.0f32.powi(2) * q * q / ((q + 20.6f32.powi(2)) * ((q + 107.7f32.powi(2)) * (q + 737.9f32.powi(2))).sqrt() * (q + 12194.0f32.powi(2)));
    a * a
}

/// The mouth of `fx::Mouth`, as a power.
fn mouth(hz: f32, amount: f32) -> f32 {
    use super::fx::{VOWEL, VOWEL_LOW};
    // 1 / (1 - x^2 + jkx): the low part; its band is jkx times that.
    let part = |at: f32, k: f32| {
        let (x, a) = (hz / at, 1.0 - (hz / at).powi(2));
        let d = a * a + (k * x).powi(2);
        (x * k, a / d, -k * x / d)
    };
    let (_, mut re, mut im) = part(VOWEL_LOW, 1.0 / 0.7);
    for (at, gain, q) in VOWEL {
        let (kx, r, i) = part(at, 1.0 / q);
        (re, im) = (re - i * kx * gain, im + r * kx * gain);
    }
    (1.0 + (re - 1.0) * amount).powi(2) + (im * amount).powi(2)
}

/// Bessel functions of the first kind, 0 up to `out.len()`, at `z` (from the top down, where the sum of them all is known).
fn bessel(z: f32, out: &mut [f32]) {
    let n = out.len();
    let (mut above, mut here, mut sum) = (0.0f64, 1e-30f64, 0.0);
    for m in (0..n).rev() {
        out[m] = here as f32;
        sum += if m == 0 { here } else if m % 2 == 0 { 2.0 * here } else { 0.0 };
        (above, here) = (here, 2.0 * m as f64 / z as f64 * here - above);
        if here.abs() > 1e20 {
            out[m..].iter_mut().for_each(|v| *v *= 1e-20);
            (above, here, sum) = (above * 1e-20, here * 1e-20, sum * 1e-20);
        }
    }
    out.iter_mut().for_each(|v| *v /= sum as f32);
}

/// What the settings of a sound make of the level of its notes.
#[derive(Clone)]
pub struct Tone {
    s: Sound,
    /// Power and mean frequency (times the note's) of the oscillator's partials.
    partials: [(f32, f32); PARTIALS],
}

impl Tone {
    pub fn new(s: &Sound) -> Tone {
        let mut t = Tone { s: *s, partials: [(0.0, 0.0); PARTIALS] };
        t.oscillator(); // it stands in for a recording that is not there
        t
    }

    pub fn is_of(&self, s: &Sound) -> bool {
        self.s == *s
    }

    fn v(&self, i: usize) -> f32 {
        self.s.0[i]
    }

    /// The mean of the envelope and of its square between two times (s) after the attack, and of the envelope of the filter.
    fn envelope(&self, from: f32, to: f32) -> (f32, f32, f32) {
        let (sus, a) = (self.v(SUSTAIN), 4600.0 / self.v(DECAY));
        let fall = |a: f32| ((-a * from).exp() - (-a * to).exp()) / (a * (to - from));
        let (once, twice, gone) = (fall(a), fall(2.0 * a), 1.0 - sus);
        (sus + gone * once, sus * sus + 2.0 * sus * gone * once + gone * gone * twice, once)
    }

    /// The partials `morph` makes, spread by the FM.
    fn oscillator(&mut self) {
        use std::f32::consts::PI;
        let duty = 0.5 - 0.4 * self.v(PULSE).max((self.v(SHAPE) - 1.0) * 3.0);
        let square = 0.6 * 0.5 / (duty * (1.0 - duty)).sqrt();
        let x = self.v(SHAPE).clamp(0.0, 1.0) * 3.0;
        let kind = (x as u8).min(2);
        let blend = x - kind as f32;
        // Cosine and sine parts of harmonic `n`.
        let wave = |kind: u8, n: usize| {
            let (k, sign) = (n as f32, if n.is_multiple_of(2) { -1.0 } else { 1.0 });
            match kind {
                0 => (0.0, if n == 1 { 1.0 } else { 0.0 }),
                1 => (0.0, if n.is_multiple_of(2) { 0.0 } else { 8.0 / (PI * k).powi(2) * if n % 4 == 1 { 1.0 } else { -1.0 } }),
                2 => (0.0, 1.6 / (PI * k) * sign),
                _ => (2.0 * square / (PI * k) * (2.0 * PI * k * duty).sin(), 2.0 * square / (PI * k) * (1.0 - (2.0 * PI * k * duty).cos())),
            }
        };
        let mut out = [(0.0f32, 0.0f32); PARTIALS];
        let add = |out: &mut [(f32, f32); PARTIALS], at: f32, power: f32| {
            let i = ((at.max(1e-3).log2() * 4.0).round() as i32 + UNDER).clamp(0, PARTIALS as i32 - 1) as usize;
            out[i].0 += power;
            out[i].1 += power * at;
        };
        let metal = self.v(METAL) * METAL_INDEX * self.envelope(0.0, 0.2).0;
        let ratio = self.v(RATIO) + (self.v(RATIO).floor() - self.v(RATIO)) * self.v(CLARITY);
        if metal < 0.01 {
            // Nothing spreads them: each harmonic at its place, those up high a few together.
            for n in 1..=PARTIALS {
                let (a, b) = (wave(kind, n), wave(kind + 1, n));
                let (c, s) = (a.0 + (b.0 - a.0) * blend, a.1 + (b.1 - a.1) * blend);
                let i = if n <= 12 { n - 1 } else { 12 + (n - 13) / 8 };
                let power = 0.5 * (c * c + s * s);
                out[i] = (out[i].0 + power, out[i].1 + power * n as f32);
            }
            self.partials = out.map(|(p, sum)| (p, sum / p.max(1e-12)));
            return;
        }
        for n in 1..=HARMONICS {
            let (a, b) = (wave(kind, n), wave(kind + 1, n));
            let (c, s) = (a.0 + (b.0 - a.0) * blend, a.1 + (b.1 - a.1) * blend);
            let power = 0.5 * (c * c + s * s);
            if power < 1e-7 {
                continue;
            }
            let z = metal * n as f32;
            if z < 0.01 || n > SPREAD {
                add(&mut out, n as f32, power);
                continue;
            }
            let mut j = [0.0; 48];
            let far = (z as usize + 10).min(j.len());
            bessel(z, &mut j[..far]);
            add(&mut out, n as f32, power * j[0] * j[0]);
            for (m, j) in j[..far].iter().enumerate().skip(1) {
                [m as f32, -(m as f32)].into_iter().for_each(|m| add(&mut out, (n as f32 + m * ratio).abs(), power * j * j));
            }
        }
        self.partials = out.map(|(p, sum)| (p, sum / p.max(1e-12)));
    }

    /// What brings a note at `hz` to `TARGET`, as a gain. `start`: the frequency of the key it was struck at. `oct`, `sub`: what its place in
    /// the mix does to the filter, and the sine it adds, how much and at how many times the note's frequency.
    pub fn gain(&self, hz: f32, start: f32, src: &Src, inst: Option<&Inst>, oct: f32, sub: (f32, f32)) -> f32 {
        self.look(hz, start, src, inst, oct, sub, ear).0
    }

    /// How much quieter than its loudness a low note at `hz` is to the ear (as a gain), and its peak once `gain` has made it as loud as the others.
    pub fn faint(&self, hz: f32, src: &Src, inst: Option<&Inst>, oct: f32, sub: (f32, f32)) -> (f32, f32) {
        let look = |ear| self.look(hz, hz, src, inst, oct, sub, ear);
        let (_, heard, peak) = look(ear);
        ((heard / look(low_ear).1.max(1e-12)).sqrt(), peak)
    }

    /// The gain of a note, its loudness by `ear` without it (as a power), and its peak with it.
    #[allow(clippy::too_many_arguments)] // `gain`, for one ear or another
    fn look(&self, hz: f32, start: f32, src: &Src, inst: Option<&Inst>, oct: f32, (sub, at): (f32, f32), ear: fn(f32) -> f32) -> (f32, f32, f32) {
        let inst = inst.filter(|_| src.slot != 0 && src.n > 0);
        let track = (hz / 261.6).max(0.05).powf(0.4);
        let k = 1.0 / (0.7 + self.v(RESONANCE).powi(2) * 9.0);
        let oct = self.v(BRIGHTNESS) * (18_000.0f32 / 30.0).log2() + oct;
        let (follow, snap, bloom) = (self.v(MOVEMENT) * 6.0, self.v(FENV) * FENV_OCT, self.v(BLOOM));
        let vowel = self.v(VOWEL);
        // Where the filter is around the time `t`, with the envelopes there, and whether it lets a recording through as it is.
        let filter = |t: f32, (level, _, fenv): (f32, f32, f32)| {
            let cut = 30.0 * (oct + follow * level + snap * fenv + bloom_oct(bloom, t)).exp2();
            ((cut * track).clamp(20.0, 21_600.0), inst.is_some() && cut >= OPEN_HZ)
        };
        // What it leaves of a power at `x` (the square of the frequency against its own).
        let low_pass = |x: f32| 1.0 / ((1.0 - x) * (1.0 - x) + k * k * x);
        let open_mouth = |hz: f32| if vowel > 0.001 { mouth(hz, vowel) } else { 1.0 };
        let weight = |t: f32, env: (f32, f32, f32)| {
            let (cut, open) = filter(t, env);
            move |hz: f32| open_mouth(hz) * if open { 1.0 } else { low_pass((hz / cut).powi(2)) }
        };
        let noise = if self.v(NOISE) > 0.001 { self.v(NOISE) } else { 0.0 };
        let left = (1.0 - noise).powi(2);
        // White, by half octaves.
        let hiss = |b: usize| (0.5 * noise).powi(2) / 3.0 / 24_000.0 * LOW_HZ * (b as f32 / 2.0).exp2() * 0.348;
        // The power that goes into the filter, and what is heard after it, plain and as the ear weighs it.
        let louder = |a: [f32; 3], b: [f32; 3]| if b[2] > a[2] { b } else { a };
        let mut sharp = 0.0f32;
        let still = follow == 0.0 && snap == 0.0 && bloom == 0.0;
        let [before, mut plain, mut heard] = match inst {
            Some(inst) => {
                let mut tenths = [[0.0f32; 3]; REACH];
                let (zones, times) = (&src.zones[..src.n as usize], std::array::from_fn::<_, REACH, _>(|i| (i as f32 * 0.1, self.envelope(i as f32 * 0.1, (i + 1) as f32 * 0.1))));
                // The note's own envelope in each; it is whole as it is struck.
                let fades: [f32; REACH] = std::array::from_fn(|i| if i == 0 { 1.0 } else { times[i].1.1 });
                let zone = |i: usize| src.over.unwrap_or(inst.zones[zones[i] as usize]);
                // Zones that play one stretch (or its two sides) at about one pitch are in step: they add up as one.
                let twins = |a: &Zone, b: &Zone| inst.step[a.pcm] == inst.step[b.pcm] && (a.root, a.scale, a.delay) == (b.root, b.scale, b.delay) && (a.cents - b.cents).abs() <= 15.0 && a.start.abs_diff(b.start) < 256;
                let mut done = [false; MAX_LAYERS];
                for i in 0..zones.len() {
                    if done[i] {
                        continue;
                    }
                    let first = zone(i);
                    let (mut group, mut n) = ([Zone::NONE; MAX_LAYERS], 0);
                    for (j, done) in done.iter_mut().enumerate().take(zones.len()).skip(i) {
                        if !*done && twins(&first, &zone(j)) {
                            (group[n], *done) = (zone(j), true);
                            n += 1;
                        }
                    }
                    sharp += recorded(&group[..n], &inst.pcm[first.pcm], &inst.heard[first.pcm], hz, start, |i| weight(times[i].0, times[i].1), still, &fades, ear, &mut tenths);
                }
                for ((p, (t, env)), fade) in tenths.iter_mut().zip(times).zip(fades) {
                    let w = weight(t, env);
                    let hiss = (0..if noise > 0.0 { BANDS } else { 0 }).fold([0.0; 3], |s, b| {
                        let at = LOW_HZ * (b as f32 / 2.0).exp2();
                        let (p, w) = (hiss(b), w(at));
                        [s[0] + p, s[1] + p * w, s[2] + p * w * ear(at)]
                    });
                    *p = [0, 1, 2].map(|i| (p[i] * left + hiss[i]) * if i == 0 { 1.0 } else { fade });
                }
                sharp *= left;
                // The loudest two tenths in a row.
                tenths.windows(2).map(|w| [0, 1, 2].map(|i| (w[0][i] + w[1][i]) * 0.5)).fold([0.0; 3], louder)
            }
            None => {
                // What each partial (then each band of the noise) brings to the filter, what the mouth leaves of it, and as the ear weighs that.
                let (mut lines, mut n) = ([[0.0f32; 4]; PARTIALS + BANDS], 0);
                let partials = self.partials.iter().map(|&(p, at)| (at * hz, p * left)).filter(|p| p.1 > 1e-6 && p.0 < 22_000.0);
                let white = (0..if noise > 0.0 { BANDS } else { 0 }).map(|b| (LOW_HZ * (b as f32 / 2.0).exp2(), hiss(b)));
                for (at, p) in partials.chain(white) {
                    let kept = p * open_mouth(at);
                    lines[n] = [at * at, p, kept, kept * ear(at)];
                    n += 1;
                }
                let before = lines[..n].iter().map(|l| l[1]).sum::<f32>();
                let at = |t: f32, env: (f32, f32, f32)| {
                    let (cut, _) = filter(t, env);
                    let by = 1.0 / (cut * cut);
                    let (plain, heard) = lines[..n].iter().fold((0.0, 0.0), |s, l| {
                        let low = low_pass(l[0] * by);
                        (s.0 + l[2] * low, s.1 + l[3] * low)
                    });
                    [before, plain * env.1, heard * env.1]
                };
                // Its peak against its power: about 4, more for a thin pulse.
                let thin = (self.v(SHAPE) - 1.0).max(0.0) * 1.2;
                sharp = at(0.0, self.envelope(0.0, 0.025))[1] * ((0.5 + thin) / (0.5 - thin)).max(4.0);
                let first = if still {
                    at(0.0, self.envelope(0.0, 0.2))
                } else {
                    // The filter moves: looked at 40 times a second, for the loudest 200 ms.
                    let steps: [[f32; 3]; 48] = std::array::from_fn(|i| at(i as f32 * 0.025, self.envelope(i as f32 * 0.025, (i + 1) as f32 * 0.025)));
                    steps.windows(8).step_by(2).map(|w| w.iter().fold([0.0; 3], |s, p| [0, 1, 2].map(|i| s[i] + p[i] / 8.0))).fold([0.0; 3], louder)
                };
                // One whose filter closes as it swells is loudest on its way in.
                if follow < 0.0 && self.v(ATTACK) > 100.0 { [0.25, 0.5].into_iter().map(|l| at(0.0, (l, l * l, 1.0))).fold(first, louder) } else { first }
            }
        };
        // The drive of each note (with Clarity) squashes what goes into the filter.
        let (each, whole) = (self.v(DRIVE) * self.v(CLARITY), self.v(DRIVE) * (1.0 - self.v(CLARITY)));
        if each > 0.001 {
            let pre = 1.0 + each * 10.0;
            let by = (pre / (1.0 + each * 1.2)).powi(2) / (1.0 + pre * pre * before);
            (plain, heard, sharp) = (plain * by, heard * by, sharp * by);
        }
        if inst.is_none() && sub > 0.001 {
            let p = 0.5 * sub * sub * self.envelope(0.0, 0.2).1;
            (plain, heard) = (plain + p, heard + p * ear(hz * at));
        }
        // The Tremolo takes from it, by its mean over a turn.
        let shake = self.v(TREMOLO) * TREMOLO_MAX;
        let by = 1.0 - shake + 0.375 * shake * shake;
        let (plain, heard) = (plain * by, heard * by);
        // `TARGET` of one side, at the full amplitude of a voice, behind the Volume in the middle.
        let want = (10f32.powf((TARGET + 0.691) / 10.0) * 0.5).sqrt() / super::voice::touch(TOUCH);
        let volume = super::synth::volume(super::params::PARAMS[VOLUME].default);
        let gain = if whole > 0.001 {
            // The drive on the sum squashes what is behind the Volume: how much has to go in for `want` to come out.
            let out = (want * (plain / heard.max(1e-12)).sqrt() * (1.0 + whole * 1.2)).min(0.8);
            out / (1.0 - out * out).sqrt() / (1.0 + whole * 10.0) / plain.max(1e-12).sqrt()
        } else {
            want / heard.max(1e-12).sqrt()
        };
        // (A kit is played alone.)
        let sharp = if src.slot == gm::KIT { 0.0 } else { sharp };
        let gain = gain.min(PEAK / super::voice::touch(TOUCH) / sharp.max(1e-12).sqrt());
        let peak = gain * super::voice::touch(TOUCH) * sharp.sqrt();
        let gain = (gain / volume).clamp(10f32.powf(MOST.0 / 20.0), 10f32.powf(MOST.1 / 20.0));
        // By steps of 0.004 dB at most: the last digits are not the same in every build, and a take has to be.
        (f32::from_bits((gain.to_bits() + 0x800) & !0xfff), heard, peak)
    }
}

/// The touch `TARGET` is for: the keyboard's.
const TOUCH: u8 = 100;

/// Adds the power of zones that play in step, in each tenth of a second of the note: before the filter, after it, and as heard. `weight`: what the
/// filter leaves in that tenth, the same in all of them when it is `still`. `fades`: what the note's own envelope leaves then. Gives the square of its highest peak, about.
#[allow(clippy::too_many_arguments)] // one part of `gain`
fn recorded<W: Fn(f32) -> f32>(zones: &[Zone], pcm: &Pcm, heard: &Heard, hz: f32, start: f32, weight: impl Fn(usize) -> W, still: bool, fades: &[f32; REACH], ear: fn(f32) -> f32, out: &mut [[f32; 3]; REACH]) -> f32 {
    let z = &zones[0];
    let key = 69.0 + 12.0 * (start / 440.0).log2();
    let ratio = (((key - z.root) * z.scale + z.cents) / 1200.0).exp2() * (hz / start).min(4.0);
    // What a recording played fast has over the top comes back down from there.
    let at = |b: usize| {
        let x = LOW_HZ * (b as f32 / 2.0).exp2() * ratio % 48_000.0;
        x.min(48_000.0 - x)
    };
    let hop = hop(pcm) as f32;
    // What each zone's own filter does to a band, and to its place in time.
    let own: [[(f32, f32); BANDS]; MAX_LAYERS] = std::array::from_fn(|i| std::array::from_fn(|b| {
        let x = zones.get(i).filter(|z| z.cutoff > 0.0).map_or(0.0, |z| at(b) / z.cutoff);
        let g = zones.get(i).map_or(0.0, |z| z.gain) / (1.0 + x * x);
        (g, -g * x)
    }));
    let by_key = |tc: f32| ((60.0 - key) * tc / 1200.0).exp2();
    let env = |z: &Zone, t: f32| {
        let (since, decay) = (t - z.attack - z.hold * by_key(z.hold_key), z.decay * by_key(z.decay_key));
        if t < z.attack { t / z.attack } else if since <= 0.0 { 1.0 } else if decay > 0.0 { 10f32.powf(-5.0 * since / decay).max(z.sustain) } else { z.sustain }
    };
    let (mut w, mut sharp) = ([(0.0f32, 0.0f32); BANDS], 0.0f32);
    for i in 0..REACH * PART {
        if i == 0 || !still && i % PART == 0 {
            let weight = weight(i / PART);
            w = std::array::from_fn(|b| {
                let w = weight(at(b));
                (w, w * ear(at(b)))
            });
        }
        let t = (i as f32 + 0.5) / HOPS as f32 - z.delay;
        if t < 0.0 {
            continue;
        }
        let mut at = z.start as f32 + t * pcm.rate as f32 * ratio;
        if let Some((from, to)) = z.looped.filter(|l| at >= l.1 as f32) {
            at = from as f32 + (at - from as f32) % (to - from) as f32;
        }
        let Some((bands, peak)) = heard.get((at / hop) as usize).filter(|_| at < z.end as f32) else { break };
        let mut envs = [0.0; MAX_LAYERS];
        envs.iter_mut().zip(zones).for_each(|(e, z)| *e = env(z, t));
        let mut sum = [0.0f32; 3];
        for (b, (p, (w, ear))) in bands.iter().zip(&w).enumerate() {
            let (re, im) = own.iter().zip(envs).fold((0.0, 0.0), |s, (o, e)| (s.0 + o[b].0 * e, s.1 + o[b].1 * e));
            let p = p * (re * re + im * im);
            sum = [sum[0] + p, sum[1] + p * w, sum[2] + p * ear];
        }
        sharp = sharp.max(sum[1] * peak * fades[i / PART]);
        out[i / PART].iter_mut().zip(sum).for_each(|(o, p)| *o += p / PART as f32);
    }
    sharp
}

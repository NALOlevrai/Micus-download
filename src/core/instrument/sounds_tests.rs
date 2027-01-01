//! The ready-made sounds, by numbers: as loud as one another, in tune, no click, no endless note, no two alike; and what each knob does
//! over its range. The recorded ones need the bank: `cargo test --profile fast --lib sounds_tests -- --include-ignored --nocapture`.

use super::{
    bank::Bank,
    gm,
    params::{index, Sound, PARAMS},
    preset, NoteEvent, Synth,
};
use realfft::RealFftPlanner;
use std::sync::{
    atomic::{AtomicUsize, Ordering::Relaxed},
    Mutex,
};

const RATE: usize = 48_000;

/// `f` on every item, twelve at a time, in the items' order.
pub(super) fn each<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let (next, out) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
    std::thread::scope(|s| {
        for _ in 0..12 {
            s.spawn(|| {
                while let Some((i, x)) = Some(next.fetch_add(1, Relaxed)).and_then(|i| Some((i, items.get(i)?))) {
                    let r = f(x);
                    out.lock().unwrap().push((i, r));
                }
            });
        }
    });
    let mut out = out.into_inner().unwrap();
    out.sort_by_key(|x| x.0);
    out.into_iter().map(|x| x.1).collect()
}

/// `keys` struck together and held for `hold` seconds, `secs` in all.
fn play(sound: Sound, keys: &[u8], velocity: u8, hold: f32, secs: f32) -> [Vec<f32>; 2] {
    let mut s = Synth::new(RATE as u32);
    s.jump_to(sound);
    keys.iter().for_each(|&key| s.event(NoteEvent::NoteOn { key, velocity }));
    let (n, up) = ((secs * RATE as f32) as usize, (hold * RATE as f32) as usize);
    let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
    s.render(&mut l[..up], &mut r[..up]);
    keys.iter().for_each(|&key| s.event(NoteEvent::NoteOff { key }));
    s.render(&mut l[up..], &mut r[up..]);
    [l, r]
}

/// The loudest 200 ms of `x` (about what the ear adds up: a pluck is not that much softer than a held note), weighed as LUFS are (ITU BS.1770).
fn loudness(x: &[Vec<f32>; 2]) -> f32 {
    let weighted = x.each_ref().map(|x| {
        let biquad = |x: Vec<f64>, b: [f64; 3], a: [f64; 2]| {
            let mut s = [0.0; 2];
            x.into_iter()
                .map(|x| {
                    let y = b[0] * x + s[0];
                    s = [b[1] * x - a[0] * y + s[1], b[2] * x - a[1] * y];
                    y
                })
                .collect::<Vec<f64>>()
        };
        let shelf = biquad(x.iter().map(|v| *v as f64).collect(), [1.53512485958697, -2.69169618940638, 1.19839281085285], [-1.69065929318241, 0.73248077421585]);
        biquad(shelf, [1.0, -2.0, 1.0], [-1.99004745483398, 0.99007225036621])
    });
    let power = |at: usize| weighted.iter().map(|w| w[at..at + 9_600].iter().map(|v| v * v).sum::<f64>() / 9_600.0).sum::<f64>();
    let top = (0..=x[0].len() - 9_600).step_by(2400).map(power).fold(0.0, f64::max);
    (10.0 * (top + 1e-12).log10() - 0.691) as f32
}

/// Third-octave levels (dB) of `x` (both sides added by power) from 40 Hz up, `FRAME` samples at a time.
const FRAME: usize = 4096;
const BANDS: usize = 27;
fn bands(x: &[Vec<f32>; 2]) -> Vec<[f32; BANDS]> {
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FRAME);
    let mut out = vec![[1e-12f32; BANDS]; x[0].len() / FRAME];
    for c in x {
        for (part, out) in c.as_chunks::<FRAME>().0.iter().zip(&mut out) {
            let mut w: Vec<f32> = part.iter().enumerate().map(|(i, v)| v * (0.5 - 0.5 * (i as f32 * std::f32::consts::TAU / FRAME as f32).cos())).collect();
            let mut f = fft.make_output_vec();
            fft.process(&mut w, &mut f).unwrap();
            for (i, v) in f.iter().enumerate().skip(1) {
                let b = ((i as f32 * RATE as f32 / FRAME as f32 / 40.0).log2() * 3.0).round();
                if (0.0..BANDS as f32).contains(&b) {
                    out[b as usize] += v.norm_sqr() / (FRAME * FRAME) as f32;
                }
            }
        }
    }
    out.iter().map(|f| f.map(|p| 10.0 * p.log10())).collect()
}

/// How far apart two sounds are, in dB: the mean difference over the bands and the time in which one of them is heard (45 dB under the top).
/// `level`: their loudness counts too.
fn apart(a: &[[f32; BANDS]], b: &[[f32; BANDS]], level: bool) -> f32 {
    let top = |x: &[[f32; BANDS]]| x.iter().flatten().fold(-200.0f32, |m, v| m.max(*v));
    let mean = |x: &[[f32; BANDS]]| 10.0 * (x.iter().flatten().map(|v| 10f32.powf(v / 10.0)).sum::<f32>() / x.len() as f32).log10();
    let shift = if level { 0.0 } else { mean(a) - mean(b) };
    let floor = top(a).max(top(b) + shift) - 45.0;
    let (mut sum, mut n) = (0.0, 0);
    for (a, b) in a.iter().flatten().zip(b.iter().flatten()) {
        let (a, b) = (a.max(floor), (b + shift).max(floor));
        if a > floor || b > floor {
            sum += (a - b).abs();
            n += 1;
        }
    }
    sum / n.max(1) as f32
}

pub(super) fn factory(name: &str) -> Sound {
    let s = preset::factory(name).expect(name);
    Bank::global().load(s.instrument());
    s
}

/// What each knob does over its range, on several sounds: dB between a tenth of its turn and the next, with the mean of the whole turn.
#[test]
#[ignore = "a table"]
fn knob_table() {
    let mut bases: Vec<(&str, Sound)> = vec![("plain", Sound::default())];
    bases.extend(["Saw lead", "Soft piano", "Warm pad", "Sunrise", "Magma", "Violin"].map(|n| (n, factory(n))));
    let rows: Vec<(usize, usize)> = (0..PARAMS.len()).filter(|&i| !matches!(PARAMS[i].section, "Source")).flat_map(|i| (0..bases.len()).map(move |b| (i, b))).collect();
    let lines = each(&rows, |&(i, b)| {
        let p = &PARAMS[i];
        let at = |t: f32| {
            let mut s = bases[b].1;
            s.set(i, p.from_pos(t));
            let (one, chord) = (play(s, &[57], 100, 1.6, 2.4), play(s, &[48, 55, 64], 100, 1.6, 2.4));
            [bands(&one), bands(&chord)].concat()
        };
        let all: Vec<_> = (0..=10).map(|t| at(t as f32 / 10.0)).collect();
        let steps: Vec<String> = all.windows(2).map(|w| format!("{:5.1}", apart(&w[0], &w[1], true))).collect();
        format!("{:<11}{:<11} whole {:5.1} | {} {}", p.id, bases[b].0, apart(&all[0], &all[10], true), steps.join(""), if bases[b].1.idle(p) { "dim" } else { "" })
    });
    lines.iter().for_each(|l| println!("{l}"));
}

/// The same playing for every sound: single notes from low to high, and chords.
const PLAYED: [&[u8]; 6] = [&[36], &[48], &[60], &[72], &[48, 55, 64], &[60, 64, 67]];
/// And for the drum kit: kick, snare, hats, a tom.
const DRUMS: [&[u8]; 6] = [&[36], &[38], &[42], &[46], &[45], &[36, 42]];

fn levels(s: Sound) -> [f32; 6] {
    (if s.instrument() == gm::KIT { DRUMS } else { PLAYED }).map(|keys| loudness(&play(s, keys, 100, 3.0, 3.4)))
}

fn mean(x: &[f32]) -> f32 {
    10.0 * (x.iter().map(|v| 10f32.powf(v / 10.0)).sum::<f32>() / x.len() as f32).log10()
}

#[test]
#[ignore = "a table"]
fn level_table() {
    let names: Vec<&str> = preset::factory_names().collect();
    for (name, l) in names.iter().zip(each(&names, |n| levels(factory(n)))) {
        println!("{name:<24} vol {:.2}  mean {:6.1} | {}", factory(name).0[index("volume")], mean(&l), l.map(|v| format!("{v:6.1}")).join(""));
    }
}

/// How loud every ready-made sound is for the same playing (`mean` of `levels`, LUFS), and how far from it one may be.
const LOUD: f32 = -13.1;
const NEAR: f32 = 1.0;
/// Over too soon to be as loud without peaks that would hit the limiter (`even::PEAK`): up to 3 dB under.
const SHORT: [&str; 6] = ["Clav", "Slap bass", "Muted guitar", "Drum kit", "Trumpet", "Raindrops"];

/// The sounds of the synth, or those that need the bank.
fn named(recorded: bool) -> Vec<(&'static str, Sound)> {
    if recorded {
        assert!(Bank::global().exists(), "set MICUS_BANK to the bank file");
    }
    preset::factory_names().map(|n| (n, factory(n))).filter(|(_, s)| (s.instrument() > 0) == recorded).collect()
}

fn group(name: &str) -> String {
    preset::parse(&std::fs::read_to_string(format!("sounds/{name}.txt")).unwrap()).group.unwrap()
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0, |m, v| m.max(v.abs()))
}

fn largest_step(x: &[f32]) -> f32 {
    x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
}

fn all_as_loud(recorded: bool) {
    let sounds = named(recorded);
    let off: Vec<String> = sounds.iter().zip(each(&sounds, |(_, s)| (mean(&levels(*s)), play(*s, &[48, 55, 60, 64], 127, 1.0, 1.4)))).filter_map(|((name, _), (loud, hard))| {
        assert!(hard.iter().all(|c| peak(c) < 1.0), "{name} clips");
        ((loud - LOUD).abs() > NEAR && !SHORT.contains(name)).then(|| format!("{name} {loud:.1}"))
    }).collect();
    assert!(off.is_empty(), "not {LOUD} LUFS: {off:?}");
}

#[test]
fn every_synth_sound_is_as_loud_as_the_others() {
    all_as_loud(false);
}

#[test]
#[ignore = "needs the bank"]
fn every_recorded_sound_is_as_loud_as_the_others() {
    all_as_loud(true);
}

/// The pitch of `x` against `hz`, in cents (autocorrelation, a fifth around it), and how clear it is (0..1).
fn cents(x: &[f32], hz: f32) -> (f32, f32) {
    let e = |a: usize, b: usize| x[a..b].iter().map(|v| (v * v) as f64).sum::<f64>();
    let r = |lag: usize| x[..x.len() - lag].iter().zip(&x[lag..]).map(|(a, b)| (a * b) as f64).sum::<f64>() / (e(0, x.len() - lag) * e(lag, x.len())).sqrt().max(1e-12);
    let at = RATE as f32 / hz;
    let best = ((at * 0.8) as usize..(at * 1.25) as usize).max_by(|&a, &b| r(a).total_cmp(&r(b))).unwrap();
    let (a, b, c) = (r(best - 1), r(best), r(best + 1));
    let lag = best as f64 + 0.5 * (a - c) / (a - 2.0 * b + c).min(-1e-12);
    (1200.0 * (at as f64 / lag).log2() as f32, b as f32)
}

/// In tune, no click where a note starts or its key goes up, and it ends by itself.
fn all_sound_right(recorded: bool) {
    let sounds = named(recorded);
    let wrong: Vec<String> = each(&sounds, |(name, s)| {
        let mut wrong = Vec::new();
        let (kit, family) = (s.instrument() == gm::KIT, group(name));
        for key in if kit { [36, 38, 46] } else { [45, 57, 69] } {
            let x = play(*s, &[key], 100, 1.5, 2.0);
            let (up, x) = (RATE * 3 / 2, &x[0]);
            // The pitch of an effect or a drum moves, and a breath has little.
            if !matches!(family.as_str(), "FX" | "Drums") {
                let hz = super::synth::key_freq((key as f32 + s.0[index("octave")] * 12.0) as u8);
                let (off, clear) = cents(&x[RATE / 5..RATE / 5 + 17_454], hz);
                // (A filter on the move bends the sound a little; the samples of Pizzicato are up to 30 cents sharp in the bank's file, and the muted
                // guitar has all but died away here: it is 1 cent off where it is loud.)
                let most = if matches!(*name, "Pizzicato" | "Muted guitar") { 32.0 } else { 20.0 };
                // Two pitches at once (Bell, Organ: the metal of old is no harmonic of the note) can not be read as one.
                if off.abs() > most && clear > 0.85 {
                    wrong.push(format!("{name} key {key}: {off:+.0} cents (clear {clear:.2})"));
                }
            }
            let (start, steady) = (largest_step(&x[..48]).max(x[0].abs()), largest_step(&x[48..4800]));
            let (end, before) = (largest_step(&x[up - 1..up + 480]), largest_step(&x[up - 4800..up]));
            if !kit && start > steady * 1.3 || end > before * 1.3 + 1e-4 {
                wrong.push(format!("{name} key {key}: a click (start {start:.3} of {steady:.3}, end {end:.4} of {before:.4})"));
            }
            let mut synth = Synth::new(RATE as u32);
            synth.jump_to(*s);
            synth.event(NoteEvent::NoteOn { key, velocity: 100 });
            let mut last = [vec![0.0; RATE], vec![0.0; RATE]];
            for i in 0..26 {
                if i == 1 {
                    synth.event(NoteEvent::NoteOff { key });
                }
                let [l, r] = &mut last;
                synth.render(l, r);
            }
            if synth.active_voices() > 0 || peak(&last[0]) > 1e-3 {
                wrong.push(format!("{name} key {key}: still there after 25 s ({:.4})", peak(&last[0])));
            }
        }
        wrong
    })
    .concat();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn every_synth_sound_is_in_tune_without_a_click_and_ends() {
    all_sound_right(false);
}

#[test]
#[ignore = "needs the bank"]
fn every_recorded_sound_is_in_tune_without_a_click_and_ends() {
    all_sound_right(true);
}

/// The nearest two sounds may be to each other (`apart`, loudness aside, over a low, a middle and a high note and a chord).
const ALIKE: f32 = 3.0;

#[test]
#[ignore = "needs the bank"]
fn no_two_sounds_are_alike() {
    let sounds: Vec<_> = [named(false), named(true)].concat().into_iter().filter(|(_, s)| s.instrument() != gm::KIT).collect();
    let heard = each(&sounds, |(_, s)| [&[48][..], &[60], &[76], &[55, 60, 64]].map(|k| bands(&play(*s, k, 100, 1.2, 2.2))).concat());
    let mut pairs: Vec<(f32, String)> = (0..sounds.len()).flat_map(|a| (0..a).map(move |b| (a, b))).map(|(a, b)| (apart(&heard[a], &heard[b], false), format!("{} / {}", sounds[a].0, sounds[b].0))).collect();
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    pairs[..25].iter().for_each(|p| println!("{:.1} dB  {}", p.0, p.1));
    assert!(pairs[0].0 > ALIKE, "{:?}", pairs[0]);
}

/// Tuning tool: writes the volume that brings each sound of `MICUS_FIT` ("a;b", or "all") to `LOUD` in its file.
#[test]
#[ignore = "writes the files of `sounds`"]
fn fit_levels() {
    let want = std::env::var("MICUS_FIT").expect("MICUS_FIT");
    let names: Vec<&str> = preset::factory_names().filter(|n| want == "all" || want.split(';').any(|w| w == *n)).collect();
    let fitted = each(&names, |n| {
        let (mut s, mut lo, mut hi) = (factory(n), 0.05f32, 1.0f32);
        for _ in 0..9 {
            s.set(index("volume"), (lo + hi) / 2.0);
            if mean(&levels(s)) < LOUD { lo = (lo + hi) / 2.0 } else { hi = (lo + hi) / 2.0 }
        }
        s.set(index("volume"), (hi * 100.0).round() / 100.0);
        (s.0[index("volume")], mean(&levels(s)))
    });
    for (n, (v, loud)) in names.iter().zip(fitted) {
        let path = format!("sounds/{n}.txt");
        let text = std::fs::read_to_string(&path).unwrap();
        let mut lines: Vec<String> = text.lines().filter(|l| !l.starts_with("volume")).map(String::from).collect();
        let at = text.lines().position(|l| l.starts_with("volume")).unwrap_or(lines.len());
        lines.insert(at, format!("volume = {v}"));
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        println!("{n:<24} {v:.2} {loud:.1}");
    }
}

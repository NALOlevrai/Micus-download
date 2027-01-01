//! Every setting of the sound panel must change what is heard: the same short phrase is rendered with a
//! setting at its minimum and at its maximum (the others at their defaults), on the synth and on a sample sound.

use super::{
    params::{Sound, PARAMS},
    sample::{pcm_of, SampleRef, Samples},
    NoteEvent, Synth,
};
use std::path::PathBuf;
const FP_DEFAULT: u64 = 1_543_469_855_167_683_837;
const FP_PRESET: u64 = 12_652_686_585_321_104_371;

const RATE: u32 = 48_000;
/// (sample position, key, on?): three notes, the second starts while the first still sounds, the third while the second does.
const PHRASE: [(usize, u8, bool); 6] = [(0, 48, true), (7_200, 55, true), (14_400, 60, true), (24_000, 48, false), (28_800, 55, false), (38_400, 60, false)];
const LEN: usize = 96_000;

/// Brass-like sample: harmonics, so a filter or a drive has something to change.
fn sample_id() -> u32 {
    let x: Vec<f32> = (0..RATE as usize * 3)
        .map(|i| (1..=8).map(|h| (i as f32 * 220.0 * h as f32 / RATE as f32 * std::f32::consts::TAU).sin() / h as f32).sum::<f32>() * 0.3)
        .collect();
    let r = SampleRef { path: PathBuf::from("test-settings.wav"), rate: RATE, channels: 1, start: 0, end: x.len() as u64 };
    Samples::global().put(&r, pcm_of(&[&x], RATE))
}

fn render(s: Sound) -> Vec<f32> {
    let mut synth = Synth::new(RATE);
    synth.jump_to(s);
    let (mut l, mut r) = (vec![0.0; LEN], vec![0.0; LEN]);
    let mut at = 0;
    for (when, key, on) in PHRASE.into_iter().chain([(LEN, 0, false)]) {
        synth.render(&mut l[at..when], &mut r[at..when]);
        at = when;
        if when < LEN {
            synth.event(if on { NoteEvent::NoteOn { key, velocity: 110 } } else { NoteEvent::NoteOff { key } });
        }
    }
    l.iter().zip(&r).map(|(a, b)| a + b).collect()
}

/// RMS of the difference, as a share of the RMS of `base`.
fn diff(a: &[f32], base: &[f32]) -> f32 {
    let rms = |f: &dyn Fn(usize) -> f32| (0..a.len()).map(|i| f(i).powi(2)).sum::<f32>().sqrt();
    rms(&|i| a[i] - base[i]) / rms(&|i| base[i]).max(1e-9)
}

/// % the sound changes between setting `i` at its minimum and at its maximum, and from `base` to the maximum.
fn change(base: Sound, i: usize) -> (f32, f32) {
    let p = &PARAMS[i];
    let at = |v: f32| {
        let mut s = base;
        s.set(i, v);
        render(s)
    };
    let top = at(p.max);
    (diff(&at(p.min), &top) * 100.0, diff(&render(base), &top) * 100.0)
}

/// Below this a change is not a change: the setting does nothing there.
const NOTHING: f32 = 0.5;

#[test]
fn every_setting_changes_the_sound() {
    let id = sample_id();
    let (synth, mut sample) = (Sound::default(), Sound::default());
    sample.pick_sample(id);
    println!("{:<12}{:>12}{:>12}   (min to max, % of the sound)", "setting", "synth", "sample");
    let mut wrong = Vec::new();
    for (i, p) in PARAMS.iter().enumerate().filter(|(_, p)| matches!(p.section, "Main" | "Sound" | "Envelope" | "Movement" | "Effects")) {
        let rows = [("synth", synth), ("sample", sample)].map(|(what, base)| (what, base, change(base, i)));
        println!("{:<12}{:>11.1}{:>12.1}{}", p.id, rows[0].2.0, rows[1].2.0, if rows.iter().any(|r| r.1.idle(p)) { "   dim" } else { "" });
        for (what, base, (spread, up)) in rows {
            // A dim knob changes nothing upward from where it stands; any other one moves the sound between its two ends.
            match base.idle(p) {
                true if up > NOTHING => wrong.push(format!("{} is dim on {what} but moves the sound by {up:.1}%", p.id)),
                false if spread < NOTHING => wrong.push(format!("{} does nothing on {what}: {spread:.2}%", p.id)),
                _ => {}
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// ---- Unison, Chorus, Pan, Octave, Filter env, Reset ----

use super::{params::index, pitch::tests::frames};

/// `secs` of one held note (`key`) at `sound`, left and right.
fn note(sound: Sound, key: u8, secs: f32) -> [Vec<f32>; 2] {
    let mut synth = Synth::new(RATE);
    synth.jump_to(sound);
    synth.event(NoteEvent::NoteOn { key, velocity: 110 });
    let n = (secs * RATE as f32) as usize;
    let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
    synth.render(&mut l, &mut r);
    [l, r]
}

fn with(settings: &[(&str, f32)]) -> Sound {
    let mut s = Sound::default();
    settings.iter().for_each(|(id, v)| s.set(index(id), *v));
    s
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

/// How much of the sound is high-frequency: the energy of its sample-to-sample change over its energy.
fn bite(x: &[f32]) -> f32 {
    x.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum::<f32>() / x.iter().map(|v| v * v).sum::<f32>().max(1e-12)
}

/// A checksum of every bit of the default sound's phrase (and of a typical preset): it was made before these settings existed (and
/// again when every note was brought to one level, and for the quick sine: see `OLD`).
fn fingerprint(s: Sound) -> u64 {
    render(s).iter().fold(0u64, |h, v| h.rotate_left(5) ^ v.to_bits() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

#[test]
fn the_new_settings_at_their_defaults_leave_every_older_sound_bit_for_bit_the_same() {
    let preset = with(&[("shape", 0.66), ("brightness", 0.5), ("metal", 0.2), ("noise", 0.1), ("vibrato", 0.3), ("echo", 0.3), ("reverb", 0.2), ("drive", 0.2), ("movement", 0.4)]);
    println!("{} {}", fingerprint(Sound::default()), fingerprint(preset));
    assert_eq!((fingerprint(Sound::default()), fingerprint(preset)), (FP_DEFAULT, FP_PRESET));
}

/// The factory sounds of the synth from before Clarity and the others, and their checksums then (those that passed 0.8 of full scale,
/// "Soft piano", "Bright piano", "Electric piano", "Clav", "Pluck bass", "Whistle", "Glass pad", "Kalimba" and "Bell": since the limiter is a gain). With their
/// volume of then. Made again when every note was brought to one level: the same sounds, by a gain (0.4 dB apart at most by thirds of an octave);
/// and for the quick sine (`fx::sine`): every factory sound is within -100 dB of what it was (`speed_tests`), those without a sine to the bit.
const OLD: [(&str, f32, u64); 16] = [
    ("Soft piano", 0.75, 10_300_224_449_247_524_255),
    ("Bright piano", 0.7, 301_724_032_665_723_920),
    ("Electric piano", 0.7, 1_887_634_217_145_753_011),
    ("Organ", 0.6, 4_546_287_881_715_331_345),
    ("Clav", 0.8, 12_907_761_930_519_680_822),
    ("Sub bass", 0.4, 4_601_093_943_150_421_352),
    ("Pluck bass", 0.95, 10_201_978_485_187_097_740),
    ("Saw lead", 0.6, 11_362_868_993_206_538_305),
    ("8-bit lead", 0.5, 10_405_255_319_753_066_758),
    ("Whistle", 0.7, 11_276_515_946_417_641_912),
    ("Warm pad", 0.7, 181_007_058_963_394_340),
    ("Glass pad", 0.7, 186_872_056_470_649_473),
    ("Pluck", 0.8, 8_330_363_209_896_941_028),
    ("Kalimba", 0.85, 9_633_939_221_145_580_374),
    ("Bell", 0.7, 14_419_941_856_958_252_000),
    ("Noise sweep", 1.0, 1_731_798_548_577_280_675),
];

#[test]
fn the_factory_sounds_render_as_they_always_did() {
    let now = OLD.map(|(name, volume, _)| {
        let mut s = super::preset::factory(name).expect(name);
        s.set(index("volume"), volume);
        (name, volume, fingerprint(s))
    });
    println!("{now:?}");
    assert_eq!(now, OLD);
}

#[test]
fn pan_leans_the_sound_to_one_side_and_the_centre_leaves_both() {
    let [l, r] = note(Sound::default(), 57, 0.3);
    assert_eq!(l, r, "centre: the same on both sides");
    let [l, r] = note(with(&[("pan", 1.0)]), 57, 0.3);
    assert!(rms(&l) < 1e-6 && rms(&r) > 0.01, "hard right: nothing on the left ({} / {})", rms(&l), rms(&r));
    let [l, r] = note(with(&[("pan", -0.5)]), 57, 0.3);
    assert!(rms(&r) < rms(&l) * 0.6 && rms(&r) > rms(&l) * 0.4, "half left: the right at half ({} / {})", rms(&l), rms(&r));
}

#[test]
fn octave_moves_the_pitch_by_whole_octaves_and_a_note_off_after_a_change_still_ends_the_note() {
    let pitch = |oct: f32| {
        let [l, _] = note(with(&[("shape", 0.0), ("octave", oct)]), 57, 0.5);
        let f = frames(&l);
        let mut hz: Vec<f32> = f.iter().filter(|f| f.hz10 > 0).map(|f| f.hz()).collect();
        hz.sort_by(f32::total_cmp);
        hz[hz.len() / 2]
    };
    let base = pitch(0.0);
    assert!((base - 220.0).abs() < 3.0, "{base}");
    assert!((pitch(1.0) / base - 2.0).abs() < 0.03 && (pitch(-1.0) / base - 0.5).abs() < 0.02, "+1 doubles it, -1 halves it");
    // The setting moves while a key is down: the key up still finds its note.
    let mut synth = Synth::new(RATE);
    synth.jump_to(with(&[("octave", 1.0)]));
    synth.event(NoteEvent::NoteOn { key: 57, velocity: 100 });
    synth.set_sound(with(&[("octave", -2.0)]));
    synth.event(NoteEvent::NoteOff { key: 57 });
    let (mut l, mut r) = (vec![0.0; RATE as usize * 3], vec![0.0; RATE as usize * 3]);
    synth.render(&mut l, &mut r);
    assert_eq!(synth.active_voices(), 0, "the note ended");
    // A drum kit keeps its keys: each one is another drum.
    let kit = |oct: f32| note(with(&[("instrument", super::gm::KIT as f32), ("octave", oct)]), 38, 0.2)[0].clone();
    assert_eq!(kit(0.0), kit(2.0));
}

#[test]
fn unison_thickens_the_oscillator_without_getting_louder_and_does_nothing_on_a_recording() {
    let sound = |u: f32| with(&[("shape", 0.66), ("unison", u)]);
    let (plain, thick) = (note(sound(0.0), 52, 1.0)[0].clone(), note(sound(1.0), 52, 1.0)[0].clone());
    let ratio = rms(&thick) / rms(&plain);
    println!("unison 100 %: level x{ratio:.2}");
    assert!((0.7..1.4).contains(&ratio), "about as loud: x{ratio}");
    // Detuned oscillators beat: the level moves up and down over the second, a single one does not.
    let swing = |x: &[f32]| {
        let w: Vec<f32> = x.chunks(2400).map(rms).collect();
        (w.iter().cloned().fold(0.0, f32::max) - w.iter().cloned().fold(f32::MAX, f32::min)) / w.iter().sum::<f32>() * w.len() as f32
    };
    assert!(swing(&thick[4800..]) > swing(&plain[4800..]) * 3.0 + 0.02, "beating: {} vs {}", swing(&thick[4800..]), swing(&plain[4800..]));
    let rec = |u: f32| {
        let mut s = Sound::default();
        s.pick_sample(sample_id());
        s.set(index("unison"), u);
        note(s, 57, 0.3)[0].clone()
    };
    assert_eq!(rec(0.0), rec(1.0), "a recording is not layered");
}

#[test]
fn chorus_widens_the_sound_and_keeps_its_level() {
    let sound = |c: f32| with(&[("shape", 0.66), ("chorus", c)]);
    let [l, r] = note(sound(1.0), 52, 1.0);
    let [pl, _] = note(sound(0.0), 52, 1.0);
    assert!(l[9600..].iter().zip(&r[9600..]).map(|(a, b)| (a - b).powi(2)).sum::<f32>().sqrt() > 0.2 * rms(&l[9600..]) * (l.len() as f32 - 9600.0).sqrt(), "the two sides differ");
    let ratio = rms(&l[9600..]) / rms(&pl[9600..]);
    assert!((0.7..1.4).contains(&ratio), "about as loud: x{ratio}");
}

#[test]
fn filter_env_opens_the_filter_at_each_note_start_and_closes_it_over_the_decay() {
    let sound = |a: f32| with(&[("shape", 0.66), ("brightness", 0.3), ("decay", 300.0), ("sustain", 1.0), ("fenv", a)]);
    let x = |a: f32| note(sound(a), 52, 1.5)[0].clone();
    let (flat, open) = (x(0.0), x(1.0));
    let at = |v: &[f32], from: f32| bite(&v[(from * RATE as f32) as usize..((from + 0.1) * RATE as f32) as usize]);
    println!("bite at 0.02 s / 1.3 s: no env {:.4} / {:.4}, env {:.4} / {:.4}", at(&flat, 0.02), at(&flat, 1.3), at(&open, 0.02), at(&open, 1.3));
    assert!(at(&open, 0.02) > at(&open, 1.3) * 2.0, "bright at the start, dark once it has closed");
    assert!((at(&flat, 0.02) / at(&flat, 1.3) - 1.0).abs() < 0.2, "no envelope: the same all along");
    assert!((at(&open, 1.3) / at(&flat, 1.3) - 1.0).abs() < 0.15, "it closes back to the filter's own setting");
}

#[test]
fn reset_puts_every_setting_back_and_keeps_the_source() {
    let mut s = with(&[("pan", 0.4), ("chorus", 0.5), ("unison", 0.3), ("fenv", 0.2), ("octave", 1.0), ("volume", 0.2), ("echo", 0.6), ("shape", 0.9)]);
    s.set(index("instrument"), 25.0);
    let mut synth = s;
    synth.reset();
    assert_eq!(synth.instrument(), 25, "the instrument stays");
    for p in PARAMS.iter().filter(|p| !matches!(p.section, "Source") && !["brightness", "sustain", "release", "movement", "attack"].contains(&p.id)) {
        assert_eq!(synth.0[index(p.id)], p.default, "{}", p.id);
    }
    let mut plain = with(&[("pan", 0.4), ("volume", 0.2), ("shape", 0.9)]);
    plain.reset();
    assert_eq!(plain, Sound::default(), "a synth sound is the defaults again");
}

#[test]
fn reset_knobs_to_copies_the_knobs_and_keeps_the_source() {
    let mut s = with(&[("pan", 0.4), ("echo", 0.6), ("root", 50.0), ("loop", 1.0)]);
    s.set(index("sample"), 7.0);
    s.reset_knobs_to(&with(&[("echo", 0.2), ("brightness", 0.3), ("root", 70.0)]));
    assert_eq!((s.0[index("pan")], s.0[index("echo")], s.0[index("brightness")]), (0.0, 0.2, 0.3));
    assert_eq!((s.0[index("root")], s.0[index("loop")], s.sample()), (50.0, 1.0, 7), "root key, loop and sample stay");
}

#[test]
fn bend_starts_a_note_away_from_its_pitch_and_brings_it_there() {
    let [l, _] = note(with(&[("shape", 0.0), ("bend", 12.0), ("decay", 2000.0), ("sustain", 1.0)]), 57, 3.0);
    let hz = |from: f32| l[(from * RATE as f32) as usize..][..4800].windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count() as f32 * 10.0;
    assert!(hz(0.0) > 380.0 && hz(0.0) < 440.0 && (hz(2.8) - 220.0).abs() <= 10.0, "{} Hz, then {}", hz(0.0), hz(2.8));
}

#[test]
fn tremolo_moves_the_level_and_leaves_the_attack() {
    let level = |t: f32| note(with(&[("shape", 0.0), ("tremolo", t), ("sustain", 1.0)]), 69, 1.0)[0].chunks(480).map(rms).collect::<Vec<_>>();
    let (flat, shaken) = (level(0.0), level(1.0));
    let ends = shaken[20..].iter().fold((9.0f32, 0.0f32), |m, v| (m.0.min(*v), m.1.max(*v)));
    assert!(ends.0 < ends.1 * 0.25 && ends.1 > flat[50] * 0.95 && shaken[1] > flat[1] * 0.9, "{ends:?} against {}", flat[50]);
}

/// Songs from before the pulse was the end of Shape: a square made thin with Pulse is the same sound, and one that is part saw is not touched.
#[test]
fn an_old_thin_square_sounds_the_same() {
    let old = with(&[("shape", 1.0), ("pulse", 0.7)]);
    let (now, _) = Sound::from_pairs(old.pairs());
    assert!(now.0[index("pulse")] == 0.0 && diff(&render(now), &render(old)) < 1e-3, "{}", diff(&render(now), &render(old)));
    assert!(diff(&render(old), &render(with(&[("shape", 1.0)]))) > 0.1, "Pulse is heard");
    let part = with(&[("shape", 0.9), ("pulse", 0.7), ("pan", 0.3)]);
    assert_eq!(Sound::from_pairs(part.pairs()).0, part);
}

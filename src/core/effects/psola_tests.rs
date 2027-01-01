use super::*;
use crate::core::{
    effects::vocoder::tests::{cents, db, median, melody, rms, tone, vowel, A},
    instrument::pitch::tests::{frames, noise, RATE},
};

fn ctl() -> TaskCtl {
    TaskCtl::default()
}

/// `sig` tuned in `tau_ms` (the whole chain: key, notes, retune, PSOLA).
fn tune(sig: &[f32], tau_ms: f32) -> Vec<f32> {
    let p = Pitch::analyse(sig, RATE, &ctl()).unwrap();
    let notes = p.notes(p.tonic());
    let voiced = find_voiced(sig, &p, &ctl()).unwrap();
    shift(sig, &voiced, &p, &p.shifts(&notes, tau_ms), 1.0, &ctl()).unwrap().into_tuned(sig)
}

/// A sung line in C major, every note 25-35 cents off.
fn off_key() -> (Vec<f32>, Vec<f32>) {
    let notes = [261.63, 293.66, 329.63, 392.0, 329.63, 261.63, 440.0];
    let sung: Vec<f32> = notes.iter().enumerate().map(|(i, n)| n * ((if i % 2 == 0 { 30.0 } else { -30.0 }) / 1200.0f32).exp2()).collect();
    (melody(&sung, A), notes.to_vec())
}

#[test]
fn hard_tune_lands_held_notes_within_10_cents() {
    let (sig, notes) = off_key();
    let out = tune(&sig, 8.0);
    let f = frames(&out);
    // Held part of each note (0.1 s of room + 0.6 s of vowel): the middle of the vowel.
    let mut gaps = Vec::new();
    for (i, n) in notes.iter().enumerate() {
        let start = ((0.7 * i as f32 + 0.1 + 0.25) * 100.0) as usize;
        for fr in &f[start..start + 25] {
            assert!(fr.hz10 > 0, "note {i} is heard");
            gaps.push(cents(fr.hz(), *n).abs());
        }
    }
    let (worst, med) = (gaps.iter().cloned().fold(0.0, f32::max), median(gaps.clone()));
    println!("held notes: median {med:.1} cents, worst {worst:.1}");
    assert!(med < 6.0 && worst < 10.0, "median {med}, worst {worst}");
    // The input was really out of tune.
    let before = frames(&sig);
    assert!(cents(before[(0.1 + 0.3) as usize * 100 + 25].hz(), notes[0]).abs() > 20.0);
}

#[test]
fn soft_tune_keeps_the_movement_hard_tune_flattens_it() {
    // A held C with a 5.5 Hz vibrato of +-30 cents.
    let sig = vowel(2.0, 0.3, A, |t| 261.63 * (0.3f32 / 12.0 * (std::f32::consts::TAU * 5.5 * t).sin()).exp2());
    let spread = |x: &[f32]| {
        let f = frames(x);
        let c: Vec<f32> = f[60..180].iter().map(|f| cents(f.hz(), 261.63)).collect();
        let mean = c.iter().sum::<f32>() / c.len() as f32;
        (c.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / c.len() as f32).sqrt()
    };
    let (raw, hard, soft) = (spread(&sig), spread(&tune(&sig, 8.0)), spread(&tune(&sig, 110.0)));
    println!("vibrato spread in cents: input {raw:.1}, hard {hard:.1}, soft {soft:.1}");
    assert!(hard < raw * 0.35, "hard tune flattens the vibrato");
    assert!(soft > hard + 3.0 && soft < raw, "soft tune keeps some of it");
}

#[test]
fn a_glide_follows_the_voice_in_steps_of_the_scale() {
    let sig = vowel(1.5, 0.3, A, |t| 200.0 * 1.5f32.powf(t / 1.5));
    let out = tune(&sig, 8.0);
    assert!(out.iter().all(|v| v.is_finite()));
    let f = frames(&out);
    // Every reading sits on a note of the scale (a whole number of semitones), whatever the key guessed.
    let off: Vec<f32> = f[10..140].iter().map(|f| { let st = 12.0 * (f.hz() / 440.0).log2(); (st - st.round()).abs() * 100.0 }).collect();
    println!("glide: median {:.1} cents from a semitone", median(off.clone()));
    assert!(median(off) < 8.0);
    assert!(f[130].hz() > f[10].hz() * 1.3, "and it still goes up");
}

#[test]
fn the_formants_stay_where_they_were_after_a_3_semitone_shift() {
    // Harmonics of 130 Hz shaped by two formants; their energy-weighted centre between 400 and 1100 Hz is where the first one is.
    let f0 = 130.0;
    let sig = vowel(1.5, 0.3, A, |_| f0);
    let p = Pitch::analyse(&sig, RATE, &ctl()).unwrap();
    let voiced = find_voiced(&sig, &p, &ctl()).unwrap();
    let up = shift(&sig, &voiced, &p, &vec![3.0; p.midi.len()], 1.0, &ctl()).unwrap().into_tuned(&sig);
    let centre = |x: &[f32], f0: f32| {
        let mid = &x[RATE as usize / 2..RATE as usize * 5 / 4];
        let (mut num, mut den) = (0.0f32, 0.0f32);
        for h in 1..=40 {
            let hz = h as f32 * f0;
            if (400.0..=1100.0).contains(&hz) {
                let a = tone(mid, hz).powi(2);
                num += hz * a;
                den += a;
            }
        }
        num / den
    };
    let f1 = f0 * (3.0f32 / 12.0).exp2();
    let (a, b) = (centre(&sig, f0), centre(&up, f1));
    println!("formant centre: in {a:.0} Hz, shifted {b:.0} Hz (resampling would give {:.0})", a * (3.0f32 / 12.0).exp2());
    assert!((b / a - 1.0).abs() < 0.10, "formant moved {:.1} %", (b / a - 1.0) * 100.0);
    // And the pitch did move 3 semitones.
    let moved = tone(&up[RATE as usize / 2..RATE as usize * 5 / 4], f1);
    assert!(db(moved) > db(tone(&up[RATE as usize / 2..RATE as usize * 5 / 4], f0)) + 10.0, "the pitch is 3 semitones up");
}

#[test]
fn silence_noise_and_the_unvoiced_parts_stay_as_they_were() {
    assert!(tune(&vec![0.0; RATE as usize], 8.0).iter().all(|v| *v == 0.0));
    let n = noise(1.0, 0.2);
    let out = tune(&n, 8.0);
    assert!(out.iter().all(|v| v.is_finite()));
    println!("noise: level in {:.1} dB, out {:.1} dB", db(rms(&n)), db(rms(&out)));
    assert!((db(rms(&out)) - db(rms(&n))).abs() < 3.0);
    // A hiss between two vowels is not touched, to the sample.
    let mut hiss = noise(0.4, 0.5);
    hiss.iter_mut().enumerate().for_each(|(i, v)| *v *= 0.5 + 0.5 * (i as f32 * 0.9).sin());
    let sig = [vowel(0.5, 0.3, A, |_| 200.0), hiss, vowel(0.5, 0.3, A, |_| 200.0)].concat();
    let out = tune(&sig, 8.0);
    let (a, b) = (RATE as usize * 5 / 10 + 4800, RATE as usize * 9 / 10 - 4800);
    let same = (a..b).filter(|&i| out[i] == sig[i]).count();
    println!("hiss: {same} of {} samples identical", b - a);
    assert!(same * 10 > (b - a) * 9, "the hiss is the original");
}

#[test]
fn no_clicks_at_the_joins_and_never_over_0_dbfs() {
    let (sig, _) = off_key();
    let jump = |x: &[f32]| x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    for tau in [8.0, 110.0] {
        let out = tune(&sig, tau);
        let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        println!("tau {tau}: biggest step in {:.3} out {:.3}, peak {peak:.2}", jump(&sig), jump(&out));
        assert!(out.iter().all(|v| v.is_finite()));
        assert!(jump(&out) < jump(&sig) * 1.5, "no click");
        assert!(peak <= 1.0);
    }
}

#[test]
fn marks_follow_the_period() {
    let sig = vowel(1.0, 0.3, A, |_| 220.0);
    let p = Pitch::analyse(&sig, RATE, &ctl()).unwrap();
    let v = find_voiced(&sig, &p, &ctl()).unwrap();
    assert_eq!(v.len(), 1);
    let gaps: Vec<f32> = v[0].marks.windows(2).map(|w| (w[1] - w[0]) as f32).collect();
    let want = RATE as f32 / 220.0;
    assert!(gaps.len() > 100 && gaps.iter().all(|g| (g / want - 1.0).abs() < 0.03), "{:?}", &gaps[..5.min(gaps.len())]);
}

#[test]
fn harmony_steps_and_key_guess() {
    let steps = |m: f32, t: usize| harmony_offsets(m, t);
    assert_eq!(steps(67.0, 0), (4.0, 7.0), "G in C: B and D");
    assert_eq!(steps(60.0, 0), (4.0, 7.0), "C in C: E and G");
    assert_eq!(steps(64.0, 0), (3.0, 7.0), "E in C: G and B");
    assert_eq!(steps(71.0, 0), (3.0, 6.0), "B in C: D and F");
    assert_eq!(steps(67.3, 0), (4.0, 7.0), "a bit sharp is still G");
    assert_eq!(steps(69.0, 9), (4.0, 7.0), "A in A major: C# and E");
    assert_eq!(steps(48.0, 0), (4.0, 7.0), "any octave");
    let take = |notes: &[i32]| Pitch { frames: Vec::new(), midi: notes.iter().map(|&n| Some(n as f32)).collect(), hop: 480, rate: RATE };
    assert_eq!(take(&[60, 62, 64, 65, 67, 64, 60, 60, 67, 64]).tonic(), 0, "C major");
    assert_eq!(take(&[69, 72, 76, 69, 72, 76, 69, 71, 69, 69]).tonic(), 0, "A minor gives its relative major, C");
    assert_eq!(take(&[62, 64, 66, 67, 69, 66, 62, 62, 69, 66]).tonic(), 2, "D major");
    assert_eq!(take(&[]).tonic(), 0, "no pitch: C");
}

#[test]
fn a_note_does_not_flutter_on_the_boundary_between_two() {
    // Sung on the line between E and F (64.5): the E stays until the voice is clearly nearer F.
    let p = Pitch { frames: Vec::new(), midi: [64.45, 64.55, 64.5, 64.6, 64.4, 64.62, 65.2].iter().map(|m| Some(*m)).collect(), hop: 480, rate: RATE };
    let n: Vec<f32> = p.notes(0).iter().map(|n| n.unwrap()).collect();
    assert_eq!(n[..6], [64.0; 6], "{n:?}");
    assert_eq!(n[6], 65.0, "{n:?}");
    // A held C# is kept when it is clearly that, and a note near a scale note goes to it.
    let held = Pitch { frames: Vec::new(), midi: vec![Some(61.05); 5], hop: 480, rate: RATE };
    assert!(held.notes(0).iter().all(|n| *n == Some(61.0)));
    let near = Pitch { frames: Vec::new(), midi: vec![Some(60.45); 5], hop: 480, rate: RATE };
    assert!(near.notes(0).iter().all(|n| *n == Some(60.0)));
}

#[test]
fn no_shift_gives_the_voice_back() {
    // A held vowel and a gliding one: grains laid on their own marks are the original again.
    for sig in [vowel(1.0, 0.3, A, |_| 220.0), vowel(1.5, 0.3, A, |t| 200.0 * 1.5f32.powf(t / 1.5))] {
        let p = Pitch::analyse(&sig, RATE, &ctl()).unwrap();
        let voiced = find_voiced(&sig, &p, &ctl()).unwrap();
        let out = shift(&sig, &voiced, &p, &vec![0.0; p.midi.len()], 1.0, &ctl()).unwrap().into_tuned(&sig);
        let (a, b) = (RATE as usize / 5, sig.len() - RATE as usize / 5);
        let err: Vec<f32> = (a..b).map(|i| out[i] - sig[i]).collect();
        println!("no shift: error {:.1} dB under the voice", db(rms(&sig[a..b])) - db(rms(&err)));
        assert!(db(rms(&sig[a..b])) - db(rms(&err)) > 25.0);
    }
}

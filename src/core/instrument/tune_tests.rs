//! A sung phrase at Tune 0 / 50 / 100: the line stays connected (few attacks, no clicks) and the pitch glides.

use super::{
    pitch::tests::{frames, voice, RATE},
    render,
    sung::{derive, Ev, Singer, VoiceSrc},
    Note, Sound,
};

const SR: u32 = 48_000;

/// Notes `(midi, secs)` sung without a break: `glide` seconds between them, a 5.5 Hz vibrato of `vib` cents.
fn legato(parts: &[(f32, f32)], glide: f32, vib: f32) -> Vec<f32> {
    let edges: Vec<f32> = parts.iter().scan(0.0, |t, p| { *t += p.1; Some(*t) }).collect();
    let total = *edges.last().unwrap();
    voice(total, 0.2, |t| {
        let k = edges.iter().position(|e| t < *e).unwrap_or(parts.len() - 1);
        let mut m = parts[k].0;
        if k > 0 && t < edges[k - 1] + glide / 2.0 {
            let u = (t - (edges[k - 1] - glide / 2.0)) / glide;
            m = parts[k - 1].0 + (m - parts[k - 1].0) * u * u * (3.0 - 2.0 * u);
        }
        if k + 1 < parts.len() && t > edges[k] - glide / 2.0 {
            let u = (t - (edges[k] - glide / 2.0)) / glide;
            m += (parts[k + 1].0 - m) * u * u * (3.0 - 2.0 * u);
        }
        440.0 * ((m - 69.0) / 12.0 + vib / 1200.0 * (std::f32::consts::TAU * 5.5 * t).sin()).exp2()
    })
}

/// A connected phrase of seven notes, three separate notes, and an octave leap.
fn melody() -> Vec<f32> {
    let gap = || vec![0.0; RATE as usize * 3 / 10];
    let mut sig = vec![0.0; RATE as usize / 10];
    sig.extend(legato(&[(60.0, 0.4), (62.0, 0.4), (64.0, 0.4), (67.0, 0.4), (64.0, 0.4), (62.0, 0.4), (60.0, 0.4)], 0.08, 35.0));
    sig.extend(gap());
    for m in [64.0, 64.0, 67.0] {
        sig.extend(legato(&[(m, 0.35)], 0.08, 35.0));
        sig.extend(vec![0.0; RATE as usize / 10]);
    }
    sig.extend(gap());
    sig.extend(legato(&[(60.0, 0.4), (72.0, 0.4)], 0.03, 35.0));
    sig.extend(gap());
    sig
}

fn src(tune: u8) -> VoiceSrc {
    VoiceSrc { frames: frames(&melody()), tune, octave: 0, opts: Default::default(), scale: 0 }
}

/// (new notes, moves to another semitone) the live singer makes of the voice.
fn live(tune: u8) -> (usize, usize) {
    let (mut on, mut mv) = (0, 0);
    let mut s = Singer::default();
    for (i, f) in src(tune).frames.iter().enumerate() {
        s.step(i as u64, *f, tune, |e| match e {
            Ev::On { .. } => on += 1,
            Ev::Move { .. } => mv += 1,
            _ => {}
        });
    }
    (on, mv)
}

fn max_jump(x: &[f32]) -> f32 {
    x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
}

fn render_take(notes: &[Note], tune: u8) -> Vec<f32> {
    let total = notes.iter().map(|n| n.start + n.len).max().unwrap() + SR as u64;
    let [l, _] = render::notes_to(&Sound::default(), notes, &[], SR, total, tune, false, &Default::default()).unwrap();
    l
}

/// Biggest pitch change (semitones) between two readings 10 ms apart in the connected phrase (its first 2.9 s).
fn max_step(audio: &[f32]) -> f32 {
    let f = frames(&audio[..SR as usize * 3]);
    let voiced = |f: &super::Frame| f.hz10 > 0 && f.clarity() > 0.85;
    f.windows(2).filter(|w| voiced(&w[0]) && voiced(&w[1])).map(|w| (super::sung::midi(w[1].hz()) - super::sung::midi(w[0].hz())).abs()).fold(0.0, f32::max)
}

#[test]
fn a_tuned_phrase_stays_connected_and_does_not_click() {
    // Live: only a silence, a leap or a new attack starts a note; the other semitones are slid to.
    let (free, _) = live(0);
    println!("live, tune 0: {free} new notes");
    for tune in [50, 100] {
        let (on, moves) = live(tune);
        println!("live, tune {tune}: {on} new notes, {moves} slides");
        assert!(on <= free + 2, "tune {tune}: {on} new notes (tune 0: {free})");
        assert!(moves >= 6, "tune {tune}: {moves} slides");
    }
    // Takes: the same notes, rendered; no sample jump bigger than as sung, and no hard pitch step.
    let out = std::env::var("MICUS_TUNE_DIR").ok().map(std::path::PathBuf::from);
    let base = max_jump(&render_take(&derive(&src(0), SR), 0));
    for tune in [0, 50, 100] {
        let notes = derive(&src(tune), SR);
        let audio = render_take(&notes, tune);
        let (jump, step) = (max_jump(&audio), max_step(&audio));
        println!("tune {tune}: {} notes, max sample jump {jump:.3}, max pitch step {step:.2} semitones per 10 ms", notes.len());
        assert!(jump <= base * 1.2 + 0.01, "tune {tune}: click {jump} (as sung {base})");
        assert!(step < 3.0, "tune {tune}: pitch jumps {step} semitones");
        if let Some(dir) = &out {
            std::fs::create_dir_all(dir).unwrap();
            let mut w = hound::WavWriter::create(dir.join(format!("tune-{tune}.wav")), hound::WavSpec { channels: 1, sample_rate: SR, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }).unwrap();
            audio.iter().for_each(|v| w.write_sample((v * 32767.0).round() as i16).unwrap());
            w.finalize().unwrap();
        }
    }
}

/// What the live singer plays, per reading, in MIDI semitones (key plus bend; NaN = nothing), for a voice at `tune`.
fn played(sig: &[f32], tune: u8) -> Vec<f32> {
    let mut s = Singer::default();
    frames(sig).iter().enumerate().map(|(i, f)| {
        s.step(i as u64, *f, tune, |_| {});
        s.heard().unwrap_or(f32::NAN)
    }).collect()
}

/// A note sung on MIDI 57 with a 5 Hz vibrato of 25 cents, that scoops in from 0.4 semitone higher in 40 ms.
fn scooped() -> Vec<f32> {
    let mut sig = vec![0.0; RATE as usize / 10];
    sig.extend(voice(0.7, 0.2, |t| {
        let m = 57.0 + 0.25 * (std::f32::consts::TAU * 5.0 * t).sin() + 0.4 * (1.0 - t / 0.04).max(0.0);
        440.0 * ((m - 69.0) / 12.0).exp2()
    }));
    sig
}

#[test]
fn tune_100_plays_the_raw_attack_then_holds_the_note() {
    let sig = scooped();
    let (free, tuned) = (played(&sig, 0), played(&sig, 100));
    let on = free.iter().position(|m| m.is_finite()).unwrap();
    let dev = |p: &[f32]| p[on..on + 60].iter().filter(|m| m.is_finite()).map(|m| (m - 57.0).abs()).fold(0.0, f32::max);
    println!("max distance from the note in the first 600 ms: tune 0 {:.2}, tune 100 {:.2}", dev(&free), dev(&tuned));
    // The first readings are the voice as sung (their semitone is only a guess: it could be the wrong one); once the voice has settled, a flat line.
    assert!(tuned[on..on + 5].iter().zip(&free[on..]).all(|(t, f)| (t - f).abs() < 0.1), "tune 100 attack: {:?}", &tuned[on..on + 5]);
    assert!(tuned[on + 15..on + 60].iter().all(|m| (m - 57.0).abs() < 0.02), "tune 100 holds the note: {:?}", &tuned[on + 15..on + 60]);
    assert!(free[on..on + 5].iter().any(|m| (m - 57.0).abs() > 0.2), "tune 0 follows the scoop: {:?}", &free[on..on + 5]);
    // And over the whole note the two differ by more than a wobble.
    let rms = (free.iter().zip(&tuned).filter(|(a, b)| a.is_finite() && b.is_finite()).map(|(a, b)| (a - b).powi(2)).sum::<f32>() / free.len() as f32).sqrt();
    assert!(rms * 100.0 > 15.0, "tune 0 and tune 100 differ by {:.0} cents rms", rms * 100.0);
}

#[test]
fn tune_is_heard_more_the_higher_it_goes() {
    let sig = scooped();
    let free = played(&sig, 0);
    let dist = |t: u8| {
        let p = played(&sig, t);
        let n = free.iter().zip(&p).filter(|(a, b)| a.is_finite() && b.is_finite()).count() as f32;
        (free.iter().zip(&p).filter(|(a, b)| a.is_finite() && b.is_finite()).map(|(a, b)| (a - b).powi(2)).sum::<f32>() / n).sqrt()
    };
    let d: Vec<f32> = [25, 50, 75, 100].iter().map(|&t| dist(t)).collect();
    println!("rms cents away from tune 0 at 25/50/75/100: {:?}", d.iter().map(|x| (x * 100.0).round()).collect::<Vec<_>>());
    assert!(d.windows(2).all(|w| w[1] > w[0]), "each step is heard: {d:?}");
}

#[test]
fn a_take_at_tune_100_sounds_flat_on_its_note_and_at_tune_0_follows_the_voice() {
    let sig = scooped();
    let sound_of = |tune: u8| {
        let v = VoiceSrc { frames: frames(&sig), tune, octave: 0, opts: Default::default(), scale: 0 };
        let audio = render_take(&derive(&v, SR), tune);
        // What the take sounds like: the pitch of its readings, over the note's 600 ms (MIDI, 69 = 440 Hz).
        frames(&audio).iter().filter(|f| f.hz10 > 0 && f.clarity() > 0.85).map(|f| super::sung::midi(f.hz())).collect::<Vec<f32>>()
    };
    let spread = |m: &[f32]| m.iter().map(|x| (x - 57.0).abs()).fold(0.0, f32::max);
    let (free, flat) = (sound_of(0), sound_of(100));
    println!("sounding pitch, furthest from the note: tune 0 {:.2} st, tune 100 {:.2} st", spread(&free), spread(&flat));
    assert!(spread(&flat) < 0.1, "tune 100 is flat on the note: {:.2}", spread(&flat));
    assert!(spread(&free) > 0.3, "tune 0 keeps the scoop and the vibrato: {:.2}", spread(&free));
}

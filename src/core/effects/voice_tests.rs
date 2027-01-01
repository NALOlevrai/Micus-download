use super::*;
use crate::core::effects::vocoder::tests::{db, melody, rms, A};
use crate::core::instrument::pitch::tests::{noise, RATE};

fn run(sig: &[f32], style: usize, amount: f32) -> Vec<f32> {
    let mut a = vec![sig.to_vec()];
    VoiceStyle.process(&mut a, RATE, &[style as f32, amount], &TaskCtl::default()).unwrap();
    a.remove(0)
}

#[test]
fn amount_zero_is_the_input_and_every_style_is_finite_and_under_0_dbfs() {
    let sig = melody(&[261.6 * 1.02, 329.6 * 0.98, 392.0 * 1.01, 220.0], A);
    for (i, name) in NAMES.iter().enumerate() {
        assert_eq!(run(&sig, i, 0.0), sig, "{name}: amount 0");
        let out = run(&sig, i, 100.0);
        let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let gap = db(rms(&out)) - db(rms(&sig));
        println!("{name}: peak {peak:.2}, level {gap:+.1} dB");
        assert!(out.iter().all(|v| v.is_finite()), "{name}");
        assert!(peak <= 1.0, "{name}: peak {peak}");
        assert!(gap.abs() < 4.0, "{name}: level {gap} dB");
    }
}

#[test]
fn silence_and_noise_stay_silent_and_clean_in_every_style() {
    for (i, name) in NAMES.iter().enumerate() {
        assert!(run(&vec![0.0; RATE as usize], i, 100.0).iter().all(|v| *v == 0.0), "{name}");
        for amp in [0.01, 0.3] {
            let out = run(&noise(1.0, amp), i, 100.0);
            assert!(out.iter().all(|v| v.is_finite() && v.abs() <= 1.0), "{name} noise {amp}");
        }
    }
}

#[test]
fn amount_blends_with_the_voice() {
    let sig = melody(&[261.6 * 1.02, 329.6 * 0.98], A);
    let corr = |x: &[f32]| x.iter().zip(&sig).map(|(a, b)| a * b).sum::<f32>() / (rms(x) * rms(&sig) * sig.len() as f32);
    let (half, full) = (run(&sig, 1, 50.0), run(&sig, 1, 100.0));
    assert!(corr(&half) > corr(&full) + 0.01, "{} vs {}", corr(&half), corr(&full));
}

#[test]
fn stereo_gets_the_choir_spread_and_mono_stays_one_channel() {
    let sig = melody(&[261.6, 329.6, 392.0], A);
    let mut st = vec![sig.clone(), sig.clone()];
    VoiceStyle.process(&mut st, RATE, &[2.0, 100.0], &TaskCtl::default()).unwrap();
    assert_ne!(st[0], st[1], "the copies are panned");
    assert!(st.iter().flatten().all(|v| v.is_finite() && v.abs() <= 1.0));
}

#[test]
fn an_old_vocoder_step_becomes_talk_box_with_its_mix_as_amount() {
    use crate::core::effects::chain::{Chain, Step};
    let old = Chain(vec![Step::new("vocoder", vec![80.0, 40.0])]);
    let now = old.checked();
    assert_eq!(now.0, vec![Step::new("voice-style", vec![TALK_BOX, 80.0])]);
    assert_eq!(NAMES[TALK_BOX as usize], "Talk box");
    // A cache an old version rendered from that Vocoder is not today's Talk box: its key must not match, so it renders again.
    let old = Chain(vec![Step::new("vocoder", vec![80.0, 40.0])]);
    assert!(old.known().0.is_empty());
}

/// 3 minutes of a sung line, every style: how long each takes (run with `--profile fast`).
#[test]
#[ignore]
fn three_minutes_render_fast() {
    let note = melody(&[261.6, 329.6, 392.0, 220.0, 293.7], A);
    let sig: Vec<f32> = note.iter().cycle().take(RATE as usize * 180).cloned().collect();
    for (i, name) in NAMES.iter().enumerate() {
        let t = std::time::Instant::now();
        let out = run(&sig, i, 100.0);
        println!("3 min, {name}: {:.2} s, peak {:.2}", t.elapsed().as_secs_f32(), out.iter().fold(0.0f32, |m, v| m.max(v.abs())));
    }
}

/// NALO's real voice takes (private, `testdata/voice/src-*.f32`): every style rendered as WAV in `%TEMP%\micus-voice-styles\<file>-<style>.wav`.
#[test]
#[ignore]
#[allow(clippy::chunks_exact_to_as_chunks)]
fn real_voice_styles() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/voice");
    let out_dir = std::env::temp_dir().join("micus-voice-styles");
    std::fs::create_dir_all(&out_dir).unwrap();
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "f32")).collect();
    files.sort();
    assert!(!files.is_empty(), "no src-*.f32 in {}", dir.display());
    let spec = hound::WavSpec { channels: 1, sample_rate: RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    for f in files {
        let b = std::fs::read(&f).unwrap();
        let all: Vec<f32> = b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        // As in the chain: noise reduction comes first.
        let sig = &crate::core::effects::find("denoise").unwrap().render(vec![all[..all.len() / 2].to_vec()], RATE, &[100.0], &TaskCtl::default()).unwrap()[0];
        let stem = f.file_stem().unwrap().to_string_lossy().into_owned();
        // The block's render pads the room for the reverb's tail.
        let mut padded = sig.clone();
        padded.resize(sig.len() + RATE as usize * 3, 0.0);
        for (i, name) in NAMES.iter().enumerate() {
            let t = std::time::Instant::now();
            let out = run(&padded, i, 100.0);
            let secs = t.elapsed().as_secs_f32();
            let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            let (j_in, j_out) = (jumps(&padded), jumps(&out));
            println!("{stem} {name}: {:.1} s audio in {secs:.2} s, rms in {:.1} dB out {:.1} dB, peak {peak:.2}, clicks {j_in} -> {j_out}, off the semitone grid {:.0} % -> {:.0} %", sig.len() as f32 / RATE as f32, db(rms(sig)), db(rms(&out)), off_grid(&padded), off_grid(&out));
            assert!(out.iter().all(|v| v.is_finite()) && peak <= 1.0);
            let mut w = hound::WavWriter::create(out_dir.join(format!("{stem}-{}.wav", name.to_lowercase().replace(' ', "-"))), spec).unwrap();
            out.iter().for_each(|v| w.write_sample((v * 32767.0) as i16).unwrap());
            w.finalize().unwrap();
        }
        let mut w = hound::WavWriter::create(out_dir.join(format!("{stem}-original.wav")), spec).unwrap();
        sig.iter().for_each(|v| w.write_sample((v * 32767.0) as i16).unwrap());
        w.finalize().unwrap();
    }
}

/// How the first real take splits into voiced pieces and how far Pop moves them (numbers only).
#[test]
#[ignore]
#[allow(clippy::chunks_exact_to_as_chunks)]
fn real_voice_pitch_numbers() {
    use crate::core::effects::psola::{find_voiced, Pitch};
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/voice");
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "f32")).collect();
    files.sort();
    for f in files {
        let b = std::fs::read(&f).unwrap();
        let all: Vec<f32> = b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        let sig = &all[..all.len() / 2];
        let ctl = TaskCtl::default();
        let p = Pitch::analyse(sig, RATE, &ctl).unwrap();
        let notes = p.notes(p.tonic());
        let voiced = find_voiced(sig, &p, &ctl).unwrap();
        let sh = p.shifts(&notes, 12.0);
        let mut cents: Vec<f32> = sh.iter().zip(&p.midi).filter(|(_, m)| m.is_some()).map(|(s, _)| (s * 100.0).abs()).collect();
        cents.sort_by(f32::total_cmp);
        let nv = p.midi.iter().flatten().count();
        let marks: usize = voiced.iter().map(|v| v.marks.len()).sum();
        println!(
            "{}: {} frames, voiced {} ({:.0} %), {} pieces with {} marks, tonic {}, shift |cents| median {:.0} p90 {:.0} max {:.0}",
            f.file_name().unwrap().to_string_lossy(),
            p.midi.len(),
            nv,
            100.0 * nv as f32 / p.midi.len() as f32,
            voiced.len(),
            marks,
            p.tonic(),
            cents.get(cents.len() / 2).unwrap_or(&0.0),
            cents.get(cents.len() * 9 / 10).unwrap_or(&0.0),
            cents.last().unwrap_or(&0.0)
        );
    }
}

/// Samples that step more than 6 times the local rms (a click), over the whole sound.
fn jumps(x: &[f32]) -> usize {
    let w = RATE as usize / 200;
    (w..x.len() - w).step_by(1).filter(|&i| {
        let step = (x[i] - x[i - 1]).abs();
        step > 0.004 && step > 6.0 * rms(&x[i - w..i + w])
    }).count()
}

/// Share of the voiced readings more than 15 cents from a semitone.
fn off_grid(x: &[f32]) -> f32 {
    let f = crate::core::instrument::pitch::tests::frames(x);
    let v: Vec<f32> = f.iter().filter(|f| f.hz10 > 0 && f.clarity() >= crate::core::instrument::pitch::CLARITY).map(|f| { let st = 12.0 * (f.hz() / 440.0).log2(); (st - st.round()).abs() * 100.0 }).collect();
    100.0 * v.iter().filter(|c| **c > 15.0).count() as f32 / v.len().max(1) as f32
}

// ---- The track's VOICE setting (Tune, Harmony, Amount) and the instrument as the vocoder's carrier ----

use crate::core::{
    effects::vocoder::tests::{cents, median, tone, vowel},
    instrument::{
        params::index,
        sample::{pcm_of, SampleRef, Samples},
    },
};

fn run_set(sig: &[f32], set: &VoiceSet, carrier: Option<&Sound>) -> Vec<f32> {
    let mut a = vec![sig.to_vec()];
    render_set(&mut a, RATE, set, carrier, &TaskCtl::default()).unwrap();
    a.remove(0)
}

/// Mean frequency of the spectrum (Hz) above the voice's formants (1.5 to 7 kHz, 48 log-spaced probes): the brilliance a filter or a
/// drive changes.
fn centroid(x: &[f32]) -> f32 {
    let (mut num, mut den) = (0.0, 0.0);
    for k in 0..48 {
        let hz = 1500.0 * (7000.0f32 / 1500.0).powf(k as f32 / 47.0);
        let e = tone(x, hz).powi(2);
        (num, den) = (num + e * hz, den + e);
    }
    num / den.max(1e-12)
}

/// How far apart two sounds' spectra are (0 = the same, 1 = nothing in common): the shares of 64 log-spaced probes, 150 Hz to 7 kHz.
fn distance(a: &[f32], b: &[f32]) -> f32 {
    let spectrum = |x: &[f32]| {
        let e: Vec<f32> = (0..64).map(|k| tone(x, 150.0 * (7000.0f32 / 150.0).powf(k as f32 / 63.0)).powi(2)).collect();
        let total: f32 = e.iter().sum();
        e.into_iter().map(|v| v / total.max(1e-12)).collect::<Vec<_>>()
    };
    spectrum(a).iter().zip(spectrum(b)).map(|(p, q)| (p - q).abs()).sum::<f32>() / 2.0
}

/// A line in C major, every note 25-35 cents off: (signal, the notes in Hz).
fn off_key() -> (Vec<f32>, Vec<f32>) {
    let notes = [261.63, 293.66, 329.63, 392.0, 329.63, 261.63, 440.0];
    let sung: Vec<f32> = notes.iter().enumerate().map(|(i, n)| n * ((if i % 2 == 0 { 30.0 } else { -30.0 }) / 1200.0f32).exp2()).collect();
    (melody(&sung, A), notes.to_vec())
}

/// The pitch stage alone at `tune`: the voice re-pitched with PSOLA as `styled` does it.
pub fn tuned_at(sig: &[f32], tune: f32) -> Vec<f32> {
    let ctl = TaskCtl::default();
    let p = Pitch::analyse(sig, RATE, &ctl).unwrap();
    let notes = p.notes(p.tonic());
    let voiced = psola::find_voiced(sig, &p, &ctl).unwrap();
    psola::shift(sig, &voiced, &p, &p.shifts_by(&notes, tau_ms(tune), VoiceSet { tune, ..VoiceSet::natural() }.strength()), 1.0, &ctl).unwrap().into_tuned(sig)
}

#[test]
fn tune_100_snaps_held_notes_and_steps_between_notes_within_a_frame() {
    let (sig, notes) = off_key();
    let f = crate::core::instrument::pitch::tests::frames(&tuned_at(&sig, 100.0));
    let mut gaps = Vec::new();
    for (i, n) in notes.iter().enumerate() {
        let start = ((0.7 * i as f32 + 0.1 + 0.25) * 100.0) as usize;
        gaps.extend(f[start..start + 25].iter().map(|fr| cents(fr.hz(), *n).abs()));
    }
    let (worst, med) = (gaps.iter().cloned().fold(0.0, f32::max), median(gaps.clone()));
    println!("Tune 100 held notes: median {med:.1} cents, worst {worst:.1}");
    assert!(med < 5.0, "median {med}");

    // The step: a glide from C4 to D4 over 60 ms must land on the notes frame by frame (a frame is 10 ms).
    let glide = vowel(1.2, 0.3, A, |t| 261.63 * (2.0 * ((t - 0.5) / 0.06).clamp(0.0, 1.0) / 12.0).exp2());
    let ctl = TaskCtl::default();
    let p = Pitch::analyse(&glide, RATE, &ctl).unwrap();
    let notes = p.notes(p.tonic());
    let sh = p.shifts_by(&notes, tau_ms(100.0), 1.0);
    let off: Vec<f32> = p.midi.iter().zip(&sh).zip(&notes).filter_map(|((m, s), n)| Some(((*m)? + s - (*n)?).abs() * 100.0)).collect();
    let worst = off.iter().cloned().fold(0.0, f32::max);
    println!("Tune 100 glide: sung pitch is at most {worst:.2} cents from its note on every frame (10 ms)");
    assert!(worst < 1.0, "{worst}");
}

#[test]
fn tune_0_keeps_the_vibrato_and_tune_100_flattens_it() {
    let sig = vowel(2.0, 0.3, A, |t| 261.63 * (0.3f32 / 12.0 * (std::f32::consts::TAU * 5.5 * t).sin()).exp2());
    let spread = |x: &[f32]| {
        let c: Vec<f32> = crate::core::instrument::pitch::tests::frames(x)[60..180].iter().map(|f| cents(f.hz(), 261.63)).collect();
        let mean = c.iter().sum::<f32>() / c.len() as f32;
        (c.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / c.len() as f32).sqrt()
    };
    let (raw, soft, hard) = (spread(&sig), spread(&tuned_at(&sig, 0.0)), spread(&tuned_at(&sig, 100.0)));
    println!("vibrato spread in cents: input {raw:.1}, Tune 0 {soft:.1}, Tune 100 {hard:.1}");
    assert!(soft > raw * 0.5, "Tune 0 keeps most of the vibrato");
    assert!(hard < raw * 0.35, "Tune 100 flattens it");
    assert!(tau_ms(100.0) < 1.0 && tau_ms(0.0) >= 200.0 - 1e-3);
}

/// A harmonic-rich sample, put in the registry: a sound that plays it instead of the synth.
fn sample_sound(harmonics: usize) -> Sound {
    let x: Vec<f32> = (0..RATE as usize * 2).map(|i| (1..=harmonics).map(|h| (i as f32 * 261.63 * h as f32 / RATE as f32 * std::f32::consts::TAU).sin() / (h * h) as f32).sum::<f32>() * 0.3).collect();
    let r = SampleRef { path: format!("test-voice-{harmonics}.wav").into(), rate: RATE, channels: 1, start: 0, end: x.len() as u64 };
    let id = Samples::global().put(&r, pcm_of(&[&x], RATE));
    let mut s = Sound::default();
    s.pick_sample(id);
    s.set(index("root"), 60.0);
    s.set(index("loop"), 1.0);
    s
}

/// The synth on a saw (the default shape is a soft one a filter has nothing to cut in), with its filter at `v`.
fn bright(v: f32) -> Sound {
    let mut s = Sound::default();
    s.set(index("volume"), 0.7);
    s.set(index("shape"), 0.9);
    s.set(index("brightness"), v);
    s
}

#[test]
fn the_tracks_instrument_colours_the_vocoder_voice() {
    let sig = melody(&[261.6 * 1.02, 329.6 * 0.98, 392.0 * 1.01, 220.0], A);
    let talk = VoiceSet::of(4, 100.0);
    let (saws, dark, light) = (run_set(&sig, &talk, None), run_set(&sig, &talk, Some(&bright(0.1))), run_set(&sig, &talk, Some(&bright(1.0))));
    let (sample, synth) = (run_set(&sig, &talk, Some(&sample_sound(3))), run_set(&sig, &talk, Some(&bright(0.6))));
    let c = |x: &[f32]| centroid(x);
    println!("spectral distance: synth/sample {:.3}, synth/saws {:.3}, dark/light {:.3}", distance(&synth, &sample), distance(&synth, &saws), distance(&dark, &light));
    println!("centroids (Hz): saws {:.0}, synth {:.0}, sample {:.0}, Brightness 0.1 {:.0}, Brightness 1.0 {:.0}", c(&saws), c(&synth), c(&sample), c(&dark), c(&light));
    assert!(c(&light) > c(&dark) * 1.05, "Brightness changes the spectrum: {} vs {}", c(&light), c(&dark));
    assert!(distance(&synth, &sample) > 0.08, "a sample carrier and the synth sound different");
    assert!(distance(&synth, &saws) > 0.08, "the instrument is not the built-in saws");
    for (name, out) in [("synth", &synth), ("sample", &sample), ("dark", &dark), ("light", &light)] {
        let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(out.iter().all(|v| v.is_finite()) && peak <= 1.0, "{name}: peak {peak}");
        let gap = db(rms(out)) - db(rms(&sig));
        assert!(gap.abs() < 4.0, "{name}: level {gap} dB");
    }
}

#[test]
fn an_instrument_that_makes_no_sound_falls_back_to_the_saws_and_amount_0_is_the_input() {
    let sig = melody(&[261.6 * 1.02, 329.6 * 0.98], A);
    let mut mute = Sound::default();
    mute.set(index("volume"), 0.0);
    let talk = VoiceSet::of(4, 100.0);
    assert_eq!(run_set(&sig, &talk, Some(&mute)), run_set(&sig, &talk, None), "a silent instrument is the saws");
    for (style, name) in NAMES.iter().enumerate() {
        assert_eq!(run_set(&sig, &VoiceSet::of(style, 0.0), Some(&Sound::default())), sig, "{name}: Amount 0");
    }
    // Harmony on a vocoder style: finite, under 0 dBFS, and different from none.
    let with = run_set(&sig, &VoiceSet { harmony: 100.0, ..talk }, Some(&Sound::default()));
    assert!(with.iter().all(|v| v.is_finite() && v.abs() <= 1.0) && with != run_set(&sig, &talk, Some(&Sound::default())));
}

/// NALO's real voice takes with the track's VOICE setting: Pop at Tune 100, Talk box on the default synth, Talk box on a dropped sample
/// (a harmonic pad), as WAV in `%TEMP%\micus-voice-styles2\<file>-<name>.wav` (private files, `testdata/voice/src-*.f32`).
#[test]
#[ignore]
#[allow(clippy::chunks_exact_to_as_chunks)]
fn real_voice_styles_on_the_track() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/voice");
    let out_dir = std::env::temp_dir().join("micus-voice-styles2");
    std::fs::create_dir_all(&out_dir).unwrap();
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "f32")).collect();
    files.sort();
    assert!(!files.is_empty(), "no src-*.f32 in {}", dir.display());
    let spec = hound::WavSpec { channels: 1, sample_rate: RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let synth = crate::core::instrument::preset::first().1;
    let pad: Vec<f32> = (0..RATE as usize * 3).map(|i| (1..=14).map(|h| (i as f32 * 130.8 * h as f32 / RATE as f32 * std::f32::consts::TAU).sin() / (h as f32).powf(1.2)).sum::<f32>() * 0.25).collect();
    let r = SampleRef { path: "test-voice-pad.wav".into(), rate: RATE, channels: 1, start: 0, end: pad.len() as u64 };
    let mut sampled = Sound::default();
    sampled.pick_sample(Samples::global().put(&r, pcm_of(&[&pad], RATE)));
    sampled.set(index("root"), 48.0);
    sampled.set(index("loop"), 1.0);
    let cases: [(&str, VoiceSet, Option<&Sound>); 3] = [
        ("pop-tune100", VoiceSet { tune: 100.0, ..VoiceSet::of(1, 100.0) }, Some(&synth)),
        ("talkbox-synth", VoiceSet::of(4, 100.0), Some(&synth)),
        ("talkbox-sample", VoiceSet::of(4, 100.0), Some(&sampled)),
    ];
    for f in files {
        let b = std::fs::read(&f).unwrap();
        let all: Vec<f32> = b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        let sig = &crate::core::effects::find("denoise").unwrap().render(vec![all[..all.len() / 2].to_vec()], RATE, &[100.0], &TaskCtl::default()).unwrap()[0];
        let stem = f.file_stem().unwrap().to_string_lossy().into_owned();
        let mut padded = sig.clone();
        padded.resize(sig.len() + RATE as usize * 3, 0.0);
        for (name, set, carrier) in cases {
            let t = std::time::Instant::now();
            let out = run_set(&padded, &set, carrier);
            let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            println!("{stem} {name}: {:.1} s audio in {:.2} s, rms in {:.1} dB out {:.1} dB, peak {peak:.2}, off the semitone grid {:.0} % -> {:.0} %", sig.len() as f32 / RATE as f32, t.elapsed().as_secs_f32(), db(rms(sig)), db(rms(&out)), off_grid(&padded), off_grid(&out));
            assert!(out.iter().all(|v| v.is_finite()) && peak <= 1.0);
            let mut w = hound::WavWriter::create(out_dir.join(format!("{stem}-{name}.wav")), spec).unwrap();
            out.iter().for_each(|v| w.write_sample((v * 32767.0) as i16).unwrap());
            w.finalize().unwrap();
        }
        let mut w = hound::WavWriter::create(out_dir.join(format!("{stem}-original.wav")), spec).unwrap();
        sig.iter().for_each(|v| w.write_sample((v * 32767.0) as i16).unwrap());
        w.finalize().unwrap();
    }
}

/// The six styles as they sounded in v1.2.0: 256 samples of each case of `cases_v120`, spread over the sound.
const V120: &[u8] = include_bytes!("voice_v120.f32");
const KEPT: usize = 256;

/// Every style at its own knobs, offline on two sides (the saws, then the synth as carrier), then live (left, right).
fn cases_v120() -> Vec<Vec<f32>> {
    let sig = [melody(&[261.6 * 1.03, 329.6 * 0.97, 392.0 * 1.02, 220.0 * 0.98], A), vec![0.0; RATE as usize / 2]].concat();
    let mut out = Vec::new();
    // As a song from then holds it.
    let mut plain = Sound::default();
    plain.set(index("volume"), 0.7);
    // Normal came later.
    for style in 0..NORMAL as usize {
        for carrier in [None, Some(&plain)] {
            let mut st = vec![sig.clone(), sig.clone()];
            render_set(&mut st, RATE, &VoiceSet::of(style, 100.0), carrier, &TaskCtl::default()).unwrap();
            out.extend(st);
        }
        let mut lv = crate::core::effects::LiveVoice::new(RATE);
        lv.budget = f32::MAX;
        lv.configure(Some((VoiceSet::of(style, 100.0), plain)));
        let (mut l, mut r) = (vec![0.0; sig.len()], vec![0.0; sig.len()]);
        for ((i, o), p) in sig.chunks(480).zip(l.chunks_mut(480)).zip(r.chunks_mut(480)) {
            lv.process(i, o, p);
        }
        out.extend([l, r]);
    }
    out
}

/// Old songs and the styles sound as in v1.2.0. `MICUS_V120=<file>` also compares every sample with that file (written when missing).
#[test]
fn the_styles_sound_as_in_v1_2_0() {
    let cases = cases_v120();
    if let Some(path) = std::env::var_os("MICUS_V120") {
        let all: Vec<u8> = cases.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
        match std::fs::read(&path) {
            Ok(was) => {
                let differ = was.chunks(4).zip(all.chunks(4)).filter(|(a, b)| a != b).count();
                println!("{} samples, {differ} differ", all.len() / 4);
                assert!(was.len() == all.len() && differ == 0);
            }
            Err(_) => {
                std::fs::write(&path, all).unwrap();
                let few: Vec<u8> = cases.iter().flat_map(|c| (0..KEPT).flat_map(|k| c[k * c.len() / KEPT].to_le_bytes())).collect();
                std::fs::write(std::path::Path::new(&path).with_extension("few"), few).unwrap();
                return;
            }
        }
    }
    for (n, (c, was)) in cases.iter().zip(V120.chunks(4 * KEPT)).enumerate() {
        for (k, b) in was.chunks(4).enumerate() {
            let (now, was) = (c[k * c.len() / KEPT], f32::from_le_bytes([b[0], b[1], b[2], b[3]]));
            assert!((now - was).abs() < 1e-4, "{} (case {n}), sample {k}: {now}, was {was}", NAMES[n / 6]);
        }
    }
}

// ---- The 15 knobs ----

/// `style` with its knob `id` at `v`.
pub fn with(style: usize, id: &str, v: f32) -> VoiceSet {
    let mut set = VoiceSet::of(style, 100.0);
    *set.knobs()[KNOBS.iter().position(|k| k.id == id).unwrap()] = v;
    set
}

/// Every knob at one end, Amount full. `top`: all at the maximum (else 0 apart from Amount).
pub fn all_knobs(style: usize, top: bool) -> VoiceSet {
    let mut set = VoiceSet::of(style, 100.0);
    set.knobs().into_iter().zip(&KNOBS).for_each(|(v, k)| *v = if top { k.max } else { 0.0 });
    VoiceSet { amount: 100.0, ..set }
}

pub fn render(sig: &[f32], set: &VoiceSet) -> [Vec<f32>; 2] {
    let mut st = vec![sig.to_vec(), sig.to_vec()];
    render_set(&mut st, RATE, set, None, &TaskCtl::default()).unwrap();
    st.try_into().unwrap()
}

/// The numbers that tell what a knob did to a stereo sound (its last `tail` seconds are after the voice).
#[derive(Debug)]
pub struct Heard {
    /// Rms of the two sides added up (dB), and of their difference against it.
    pub level: f32,
    pub side: f32,
    /// Median pitch (MIDI), and how much it wobbles within a fifth of a second (cents, half of the time more).
    pub midi: f32,
    pub wobble: f32,
    /// Where the spectrum's middle is, 300 Hz to 5 kHz (Hz); the levels under 100 Hz and above 4 kHz (dB).
    pub centre: f32,
    pub bottom: f32,
    pub top: f32,
    /// Peak over rms (dB); how far apart the loud and the middling frames are (dB); the tail's level (dB).
    pub crest: f32,
    pub spread: f32,
    pub tail: f32,
}

pub fn heard([l, r]: &[Vec<f32>; 2], tail: f32) -> Heard {
    let mix = |g: f32| l.iter().zip(r).map(|(a, b)| (a + g * b) * 0.5).collect::<Vec<f32>>();
    let (mono, side) = (mix(1.0), mix(-1.0));
    let end = l.len() - (tail * RATE as f32) as usize;
    let sung = &mono[..end];
    let p = Pitch::analyse(sung, RATE, &TaskCtl::default()).unwrap();
    // The pitch without its slow moves (a fifth of a second around), inside the runs.
    let mut wobble = Vec::new();
    for (a, b) in p.runs().into_iter().filter(|(a, b)| b - a > 30) {
        let m: Vec<f32> = p.midi[a..=b].iter().flatten().copied().collect();
        wobble.extend((9..m.len() - 9).map(|i| ((m[i] - m[i - 9..=i + 9].iter().sum::<f32>() / 19.0) * 100.0).abs()));
    }
    let centre = {
        let (mut num, mut den) = (0.0, 1e-12);
        for k in 0..32 {
            // 10 ms at a time: the colour, not the harmonics.
            let hz = 300.0 * (5000.0f32 / 300.0).powf(k as f32 / 31.0);
            let e = probe(sung, hz, 480);
            (num, den) = (num + e * hz.ln(), den + e);
        }
        (num / den).exp()
    };
    let band = |a: f32, b: f32, len: usize| db((0..12).map(|k| probe(sung, a + (b - a) * k as f32 / 11.0, len).powi(2)).sum::<f32>().sqrt().max(1e-6));
    let mut frames: Vec<f32> = p.frames.iter().map(|f| f.level()).filter(|l| *l > 0.003).collect();
    frames.sort_by(f32::total_cmp);
    let at = |q: usize| frames.get(frames.len() * q / 100).copied().unwrap_or(1e-6);
    let level = db(rms(&mono));
    Heard {
        level,
        side: db(rms(&side).max(1e-6)) - level,
        midi: median(p.midi.iter().flatten().copied().collect()),
        wobble: if wobble.is_empty() { 0.0 } else { median(wobble) },
        centre,
        bottom: band(50.0, 100.0, 4800),
        top: band(4000.0, 9000.0, 480),
        crest: db(sung.iter().fold(0.0f32, |m, v| m.max(v.abs()))) - db(rms(sung)),
        spread: db(at(90)) - db(at(40)),
        tail: db(rms(&mono[end..]).max(1e-6)),
    }
}

/// Level of `hz` in `x`, `len` samples at a time (Hann, every 40 ms at least).
fn probe(x: &[f32], hz: f32, len: usize) -> f32 {
    let window: Vec<f32> = (0..len).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / len as f32).cos()).collect();
    let parts: Vec<f32> = x.windows(len).step_by(len.max(1920)).map(|p| tone(&p.iter().zip(&window).map(|(a, w)| a * w).collect::<Vec<_>>(), hz)).collect();
    rms(&parts)
}

/// How far the colour of `x` (its spectrum 10 ms at a time, without its harmonics) sits above that of `than`, in semitones.
fn colour_shift(x: &[f32], than: &[f32]) -> i32 {
    let colour = |x: &[f32]| (0..60).map(|k| db(probe(x, 200.0 * (k as f32 / 12.0).exp2(), 480))).collect::<Vec<f32>>();
    let (a, b) = (colour(x), colour(than));
    // The shift where the two curves differ least, their levels aside.
    let gap = |s: i32| {
        let d: Vec<f32> = (0..60).filter_map(|k| Some(a.get(usize::try_from(k + s).ok()?)? - b[k as usize])).collect();
        let mean = d.iter().sum::<f32>() / d.len() as f32;
        d.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / d.len() as f32
    };
    (-12..=12).min_by(|p, q| gap(*p).total_cmp(&gap(*q))).unwrap()
}

/// A sung line with 2 s of silence after it.
pub fn line() -> Vec<f32> {
    [melody(&[261.63, 329.63, 392.0, 220.0, 293.66], A), vec![0.0; RATE as usize * 2]].concat()
}

#[test]
fn each_knob_does_what_it_says() {
    let sig = line();
    let at = |id: &str, v: f32| heard(&render(&sig, &with(0, id, v)), 2.0);
    let base = heard(&render(&sig, &VoiceSet::natural()), 2.0);
    println!("natural {base:?}");
    for (id, v) in [("pitch", -12.0), ("pitch", -5.0), ("pitch", 7.0), ("pitch", 12.0)] {
        let h = at(id, v);
        println!("{id} {v} {h:?}");
        assert!((h.midi - base.midi - v).abs() < 0.15, "{id} {v}: {} from {}", h.midi, base.midi);
        assert!((h.level - base.level).abs() < 3.0);
    }
    let h = at("vibrato", 100.0);
    println!("vibrato {h:?}");
    assert!(h.wobble > base.wobble + 20.0 && (h.midi - base.midi).abs() < 0.4, "+-60 cents around the note");
    let (child, giant) = (at("size", -100.0), at("size", 100.0));
    println!("child {child:?}\ngiant {giant:?}");
    assert!((child.midi - base.midi).abs() < 0.15 && (giant.midi - base.midi).abs() < 0.15, "the note stays");
    assert!(child.centre > base.centre * 1.1 && giant.centre < base.centre * 0.9, "{} {} {}", child.centre, base.centre, giant.centre);
    let moved = |v: f32| colour_shift(&render(&sig, &with(0, "size", v))[0], &render(&sig, &VoiceSet::natural())[0]);
    println!("formants: child {:+}, giant {:+} semitones", moved(-100.0), moved(100.0));
    assert!((3..=7).contains(&moved(-100.0)) && (-7..=-3).contains(&moved(100.0)));
    let h = at("drive", 100.0);
    println!("drive {h:?}");
    assert!(h.crest < base.crest - 1.0 && (h.level - base.level).abs() < 1.5);
    for (id, hz, least) in [("low", 130.8, 3.0), ("high", 523.25, 1.2)] {
        // Against the sung note itself, which the copy does not hold (High) or changes little (Low).
        let part = |v: f32| {
            let out = &render(&vowel(2.0, 0.3, A, |_| 261.63), &with(0, id, v))[0];
            probe(out, hz, 4800) / probe(out, 261.63, 4800)
        };
        println!("{id}: {hz} Hz against the note {:.3} -> {:.3}", part(0.0), part(100.0));
        assert!(part(100.0) > least * part(0.0), "{id}");
    }
    let (echo, dry) = (at("echo", 100.0), heard(&render(&sig, &with(0, "reverb", 0.0)), 2.0));
    println!("echo {echo:?}\nno reverb {dry:?}");
    assert!(echo.tail > base.tail + 6.0 && dry.tail < base.tail - 20.0, "echo {} natural {} dry {}", echo.tail, base.tail, dry.tail);
    let wide = at("width", 100.0);
    println!("width {wide:?}");
    assert!(wide.side > base.side + 6.0 && wide.level > base.level - 2.0, "wide, and not hollow in mono");
    let robot = render(&sig, &with(0, "robot", 100.0));
    assert!(distance(&robot[0], &render(&sig, &VoiceSet::natural())[0]) > 0.05);
}

/// Normal is the recorded voice, sample for sample, whatever the Amount; the two sides of a stereo take stay apart under a knob that does
/// not touch the pitch; every other knob is heard; Tune corrects from 1 up, and at 0 not even beside another knob.
#[test]
fn normal_is_the_recorded_voice_until_a_knob_is_turned() {
    let sig = [melody(&[261.6 * 1.03, 329.6 * 0.97], A), vec![0.0; RATE as usize]].concat();
    let normal = VoiceSet::of(NORMAL as usize, 100.0);
    let go = |audio: Vec<Vec<f32>>, set: VoiceSet| {
        let mut out = audio;
        render_set(&mut out, RATE, &set, None, &TaskCtl::default()).unwrap();
        out
    };
    let stereo = vec![sig.clone(), sig.iter().map(|v| v * -0.4).collect::<Vec<f32>>()];
    for set in [normal, VoiceSet { amount: 50.0, tonic: Some(3), ..normal }] {
        assert!(go(vec![sig.clone()], set) == [sig.clone()] && go(stereo.clone(), set) == stereo);
    }
    for k in KNOBS.iter().filter(|k| k.id != "amount") {
        let out = render(&sig, &with(NORMAL as usize, k.id, k.max));
        assert!(distance(&out[0], &sig) > 0.01, "{}: {}", k.id, distance(&out[0], &sig));
    }
    let air = go(stereo.clone(), with(NORMAL as usize, "air", 50.0));
    assert!(air[0].iter().zip(&air[1]).all(|(l, r)| (l * -0.4 - r).abs() < 1e-5), "the sides stay as recorded");
    // Off the semitone (cents): Tune up brings the voice to the note, 0 leaves it where it was sung, also with Air on.
    let sung = vowel(2.0, 0.3, A, |_| 440.0 * 1.02);
    let off = |set: VoiceSet| (heard(&render(&sung, &set), 0.1).midi - 69.0) * 100.0;
    let (raw, tuned, air) = (off(normal), off(with(NORMAL as usize, "tune", 100.0)), off(with(NORMAL as usize, "air", 100.0)));
    assert!(raw > 25.0 && tuned.abs() < 5.0 && (air - raw).abs() < 1.0, "raw {raw}, Tune 100 {tuned}, Air {air}");
    let up = VoiceSet { pitch: 5.0, ..normal };
    assert!((off(up) - 500.0 - raw).abs() < 5.0, "Pitch moves it as it was sung: {}", off(up));
}

#[test]
fn every_knob_at_its_end_stays_finite_and_under_0_dbfs() {
    let loud: Vec<f32> = melody(&[261.6, 329.6, 392.0, 110.0], A).iter().map(|v| (v * 3.0).clamp(-1.0, 1.0)).collect();
    for (style, voice) in NAMES.iter().enumerate() {
        let top = all_knobs(style, true);
        for set in [top, all_knobs(style, false), VoiceSet { pitch: -12.0, size: -100.0, ..top }] {
            for (name, sig) in [("loud voice", loud.clone()), ("noise", noise(1.0, 1.0)), ("silence", vec![0.0; RATE as usize])] {
                let out = render(&sig, &set);
                let peak = out.iter().flatten().fold(0.0f32, |m, v| m.max(v.abs()));
                assert!(out.iter().flatten().all(|v| v.is_finite()) && peak <= 1.0, "{voice} {name}: peak {peak}");
                assert!(name != "silence" || peak == 0.0);
            }
        }
    }
}

#[test]
fn a_song_from_before_the_knobs_gets_its_style_s_values() {
    let old = |style: usize| serde_json::from_str::<VoiceSet>(&format!(r#"{{"style":{style},"tune":33.0,"harmony":20.0,"amount":80.0,"tonic":4}}"#)).unwrap();
    for i in 0..NAMES.len() {
        assert_eq!(old(i), VoiceSet { tune: 33.0, harmony: 20.0, tonic: Some(4), ..VoiceSet::of(i, 80.0) });
    }
    // All of them are kept, and a damaged one is brought back.
    let set = VoiceSet { tonic: Some(2), ..all_knobs(3, true) };
    assert_eq!(serde_json::from_str::<VoiceSet>(&serde_json::to_string(&set).unwrap()).unwrap(), set);
    let bad = VoiceSet { pitch: 40.0, size: -900.0, drive: f32::NAN, echo: f32::INFINITY, width: -3.0, low: 1e9, ..VoiceSet::natural() }.clamped();
    assert_eq!((bad.pitch, bad.size, bad.drive, bad.echo, bad.width, bad.low), (12.0, -100.0, 0.0, 0.0, 0.0, 100.0));
    assert_eq!(VoiceSet { pitch: 2.6, ..VoiceSet::natural() }.clamped().pitch, 3.0);
}

/// Every new knob on NALO's real voice (`testdata/voice/`): WAVs and `knobs.txt` (what `heard` measures of each) in `%TEMP%\micus-voice-shots\wav\`.
#[test]
#[ignore]
fn real_voice_knobs() {
    let b = std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/voice/src-474113.f32")).unwrap();
    let all: Vec<f32> = b.chunks(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let sung = &all[..(all.len() / 2).min(RATE as usize * 12)];
    let mut sig = crate::core::effects::find("denoise").unwrap().render(vec![sung.to_vec()], RATE, &[100.0], &TaskCtl::default()).unwrap().remove(0);
    sig.resize(sig.len() + RATE as usize * 2, 0.0);
    let dir = std::env::temp_dir().join("micus-voice-shots").join("wav");
    std::fs::create_dir_all(&dir).unwrap();
    let mut cases = vec![("original".to_string(), VoiceSet::of(0, 0.0)), ("natural".into(), VoiceSet::natural())];
    for k in &KNOBS[3..] {
        let ends: &[f32] = match k.id { "pitch" => &[-5.0, 0.0, 5.0], "size" => &[-100.0, 0.0, 100.0], _ => &[0.0, 50.0, 100.0] };
        cases.extend(ends.iter().map(|v| (format!("{}_{v:+04.0}", k.id), with(0, k.id, *v))));
    }
    let natural = render(&sig, &VoiceSet::natural());
    let lines = std::sync::Mutex::new(Vec::new());
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| {
                while let Some((n, (name, set))) = Some(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)).and_then(|n| Some((n, cases.get(n)?))) {
                    let out = render(&sig, set);
                    let spec = hound::WavSpec { channels: 2, sample_rate: RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
                    let mut w = hound::WavWriter::create(dir.join(format!("{name}.wav")), spec).unwrap();
                    out[0].iter().zip(&out[1]).flat_map(|(l, r)| [*l, *r]).for_each(|v| w.write_sample((v * 32767.0) as i16).unwrap());
                    w.finalize().unwrap();
                    let h = heard(&out, 2.0);
                    let clicks = jumps(&out[0]);
                    lines.lock().unwrap().push((n, format!("{name:14} level {:6.1} side {:6.1} midi {:6.2} wobble {:5.1} centre {:5.0} bottom {:6.1} top {:6.1} crest {:5.1} spread {:5.1} tail {:6.1} clicks {clicks} formants {:+}", h.level, h.side, h.midi, h.wobble, h.centre, h.bottom, h.top, h.crest, h.spread, h.tail, colour_shift(&out[0], &natural[0]))));
                }
            });
        }
    });
    let mut lines = lines.into_inner().unwrap();
    lines.sort();
    let text = lines.into_iter().map(|l| l.1).collect::<Vec<_>>().join("\n");
    println!("{text}");
    std::fs::write(dir.join("knobs.txt"), text).unwrap();
}

/// Every style at half and at full Amount, and every knob of the voice at its end, as loud as the voice itself.
#[test]
fn no_style_and_no_knob_changes_the_loudness() {
    use crate::core::instrument::loud_tests::Meter;
    let level = |[l, r]: &[Vec<f32>; 2]| {
        let mut m = Meter::default();
        l.as_chunks::<192>().0.iter().zip(r.as_chunks::<192>().0).for_each(|(l, r)| m.hear([l, r]));
        m.over(0.1, l.len() as f32 / RATE as f32)
    };
    let sig = melody(&[261.6 * 1.02, 329.6 * 0.98, 392.0 * 1.02], A);
    let was = level(&[sig.clone(), sig.clone()]);
    let mut worst = Vec::new();
    let mut look = |name: String, set: VoiceSet| {
        let now = level(&render(&sig, &set)) - was;
        println!("{name:<22}{now:6.1}");
        if now.abs() > 1.5 {
            worst.push(format!("{name} {now:.1}"));
        }
    };
    (0..NAMES.len()).for_each(|i| [50.0, 100.0].into_iter().for_each(|a| look(format!("{} {a}", NAMES[i]), VoiceSet::of(i, a))));
    for k in KNOBS.iter().filter(|k| k.id != "amount") {
        look(format!("Natural, {}", k.id), with(0, k.id, k.max));
    }
    assert!(worst.is_empty(), "{worst:?}");
}

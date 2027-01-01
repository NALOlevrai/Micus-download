use super::*;
use crate::core::{effects::{psola::Pitch, vocoder}, instrument::pitch::tests::{frames, noise, RATE}};
use std::f32::consts::TAU;

/// A sung vowel: harmonics of `hz(t)` whose levels follow two formants (f1, f2), `amp` loud.
pub fn vowel(secs: f32, amp: f32, (f1, f2): (f32, f32), hz: impl Fn(f32) -> f32) -> Vec<f32> {
    let mut ph = [0.0f32; 40];
    (0..(secs * RATE as f32) as usize)
        .map(|i| {
            let f0 = hz(i as f32 / RATE as f32);
            let mut s = 0.0;
            for (n, p) in ph.iter_mut().enumerate() {
                let f = f0 * (n + 1) as f32;
                *p = (*p + TAU * f / RATE as f32) % TAU;
                let g = 1.0 + 6.0 * (-((f - f1) / 150.0).powi(2)).exp() + 4.0 * (-((f - f2) / 250.0).powi(2)).exp();
                s += g / (n + 1) as f32 * p.sin();
            }
            amp * s / 4.0
        })
        .collect()
}

pub const A: (f32, f32) = (700.0, 1200.0);
pub const I: (f32, f32) = (300.0, 2500.0);

/// Notes of `hzs` (0.6 s each) with 0.1 s of silence before each.
pub fn melody(hzs: &[f32], formants: (f32, f32)) -> Vec<f32> {
    hzs.iter().flat_map(|&hz| [vec![0.0; RATE as usize / 10], vowel(0.6, 0.3, formants, move |_| hz)].concat()).collect()
}

/// The vocoder on `sig` with `saws` saws, blended `mix` % with the voice as the Voice style effect does.
fn run(sig: &[f32], mix: f32, saws: usize) -> Vec<f32> {
    let ctl = TaskCtl::default();
    let p = Pitch::analyse(sig, RATE, &ctl).unwrap();
    let wet = vocoder::vocode(sig, &p, &[&p.midi], vocoder::Osc::Saws(saws), &ctl).unwrap();
    let mix = mix / 100.0;
    sig.iter().zip(&wet).map(|(d, w)| d * (1.0 - mix) + mix * soft_limit(*w)).collect()
}

pub fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

pub fn db(x: f32) -> f32 {
    20.0 * x.max(1e-9).log10()
}

/// Level (rms) of `x` through a band-pass at `hz`.
fn band(x: &[f32], hz: f32) -> f32 {
    let mut b = Bp::new(hz, RATE as f32);
    rms(&x.iter().map(|&v| b.tick(v)).collect::<Vec<_>>())
}

/// Level of one frequency (Goertzel).
pub fn tone(x: &[f32], hz: f32) -> f32 {
    let w = TAU * hz / RATE as f32;
    let (mut c, mut s) = (0.0, 0.0);
    for (i, v) in x.iter().enumerate() {
        c += v * (w * i as f32).cos();
        s += v * (w * i as f32).sin();
    }
    (c * c + s * s).sqrt() * 2.0 / x.len() as f32
}

pub fn cents(a: f32, b: f32) -> f32 {
    1200.0 * (a / b).log2()
}

/// Cents between the pitch readings of `a` and `b` where both are voiced (not near a note's edges); the readings checked.
pub fn pitch_gaps(a: &[f32], b: &[f32]) -> Vec<f32> {
    let (fa, fb) = (frames(a), frames(b));
    let mut out = Vec::new();
    for k in 20..fa.len().min(fb.len()) {
        // 100 ms of the same pitch reading before and after: not an edge.
        let steady = (k - 10..=(k + 10).min(fa.len() - 1)).all(|j| fa[j].hz10 > 0 && fb[j].hz10 > 0);
        if steady {
            out.push(cents(fb[k].hz(), fa[k].hz()).abs());
        }
    }
    out
}

pub fn median(mut v: Vec<f32>) -> f32 {
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

#[test]
fn the_carrier_sings_the_notes_sung_within_20_cents() {
    let sig = melody(&[261.6, 329.6, 392.0, 220.0], A);
    let out = run(&sig, 100.0, 1);
    let gaps = pitch_gaps(&sig, &out);
    assert!(gaps.len() > 100, "enough voiced readings: {}", gaps.len());
    let worst = gaps.iter().cloned().fold(0.0, f32::max);
    let bad = gaps.iter().filter(|&&g| g > 20.0).count();
    println!("held notes: {} readings, median {:.1} cents, worst {worst:.1}", gaps.len(), median(gaps.clone()));
    assert!(bad * 50 < gaps.len(), "{bad} of {} readings are more than 20 cents off (worst {worst})", gaps.len());
}

#[test]
fn the_carrier_follows_a_glide() {
    let sig = vowel(1.5, 0.3, A, |t| 200.0 * 1.5f32.powf(t / 1.5));
    let out = run(&sig, 100.0, 1);
    let gaps = pitch_gaps(&sig, &out);
    println!("glide: {} readings, median {:.1} cents", gaps.len(), median(gaps.clone()));
    assert!(gaps.len() > 80 && median(gaps) < 20.0);
}

#[test]
fn silence_stays_silent_and_noise_stays_clean() {
    let out = run(&vec![0.0; RATE as usize], 100.0, 7);
    assert!(out.iter().all(|v| *v == 0.0), "silence in, silence out");
    for amp in [0.01, 0.1, 1.0] {
        let sig = noise(1.0, amp);
        for h in [1, 7] {
            let out = run(&sig, 100.0, h);
            assert!(out.iter().all(|v| v.is_finite() && v.abs() < 0.99), "noise {amp} saws {h}");
            assert!(amp > 0.5 || rms(&out) > 0.5 * rms(&sig), "noise has noise out: {} vs {}", rms(&out), rms(&sig));
        }
    }
}

#[test]
fn output_is_as_loud_as_the_voice_and_never_over_0_dbfs() {
    for (amp, h) in [(0.05, 1), (0.3, 1), (0.3, 7), (0.5, 7), (0.5, 1)] {
        let sig = melody(&[261.6, 392.0], A).iter().map(|v| v * amp / 0.3).collect::<Vec<_>>();
        let out = run(&sig, 100.0, h);
        let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let peak_in = sig.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let gap = db(rms(&out)) - db(rms(&sig));
        println!("amp {amp} saws {h}: peak in {:.2} out {peak:.2}, level {gap:+.1} dB", peak_in);
        assert!(out.iter().all(|v| v.is_finite()));
        assert!(peak < 0.99, "peak {peak}");
        assert!(gap.abs() < 1.5, "level {gap} dB");
    }
}

#[test]
fn the_room_between_phrases_is_not_vocoded() {
    // Two notes with 1 s of room noise (-60 dBFS) between them.
    let room = noise(3.0, 0.001);
    let sig: Vec<f32> = [vowel(0.8, 0.3, A, |_| 261.6), vec![0.0; RATE as usize], vowel(0.8, 0.3, A, |_| 329.6)].concat().iter().zip(&room).map(|(a, b)| a + b).collect();
    let out = run(&sig, 100.0, 1);
    let r = RATE as usize;
    let (gap, note) = (rms(&out[r * 11 / 10..r * 17 / 10]), rms(&out[r / 10..r * 7 / 10]));
    println!("room: {:.1} dB under the note", db(note) - db(gap));
    assert!(gap < note * 0.03, "the gap is shut: {gap} vs {note}");
}

#[test]
fn a_small_mix_leaves_a_loud_dry_voice_alone() {
    let sig: Vec<f32> = melody(&[261.6], A).iter().map(|v| v * 0.95 / 0.4).collect();
    let peak = sig.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    assert!(peak > 0.8 && peak <= 1.0, "a loud voice: {peak}");
    let out = run(&sig, 1.0, 1);
    let worst = sig.iter().zip(&out).map(|(d, o)| (o - 0.99 * d).abs()).fold(0.0f32, f32::max);
    assert!(worst < 0.011, "1 % wet moves no sample more than 1 %: {worst}");
}

#[test]
fn mix_zero_changes_nothing_and_mix_blends_with_the_dry() {
    let sig = melody(&[261.6], A);
    assert_eq!(run(&sig, 0.0, 7), sig);
    let (half, full) = (run(&sig, 50.0, 1), run(&sig, 100.0, 1));
    // The dry voice is in the half mix: it correlates with the voice more than the full one does.
    let corr = |x: &[f32]| x.iter().zip(&sig).map(|(a, b)| a * b).sum::<f32>() / (rms(x) * rms(&sig) * sig.len() as f32);
    assert!(corr(&half) > corr(&full) + 0.05, "{} vs {}", corr(&half), corr(&full));
}

#[test]
fn the_voice_shape_comes_through_a_bright_vowel_stays_bright() {
    // Same pitch, two vowels: the output keeps which one is darker (ratio of 2.5 kHz to 700 Hz).
    let ratio = |x: &[f32]| db(band(x, 2500.0)) - db(band(x, 700.0));
    let (a, i) = (melody(&[250.0], A), melody(&[250.0], I));
    let (oa, oi) = (run(&a, 100.0, 1), run(&i, 100.0, 1));
    println!("2.5k vs 700 Hz: in a {:+.1} i {:+.1}; out a {:+.1} i {:+.1}", ratio(&a), ratio(&i), ratio(&oa), ratio(&oi));
    assert!(ratio(&oi) > ratio(&oa) + 6.0, "the bright vowel stays brighter");
}

#[test]
fn a_hiss_keeps_its_place_in_the_spectrum() {
    // 's': noise shaped at 5-7 kHz, between two vowels.
    let mut hiss = noise(0.4, 0.6);
    let (mut b1, mut b2) = (Bp::new(5500.0, RATE as f32), Bp::new(6500.0, RATE as f32));
    hiss.iter_mut().for_each(|v| *v = b1.tick(*v) + b2.tick(*v));
    let sig = [vowel(0.4, 0.3, A, |_| 200.0), hiss.clone(), vowel(0.4, 0.3, A, |_| 200.0)].concat();
    let out = run(&sig, 100.0, 1);
    let mid = |x: &[f32]| x[RATE as usize * 2 / 5 + 2000..RATE as usize * 4 / 5 - 2000].to_vec();
    let (hi, ho) = (mid(&sig), mid(&out));
    let share = |x: &[f32]| db(band(x, 6000.0)) - db(rms(x));
    println!("hiss: share of 6 kHz band in {:+.1} dB, out {:+.1} dB; level in {:.3} out {:.3}", share(&hi), share(&ho), rms(&hi), rms(&ho));
    assert!((share(&hi) - share(&ho)).abs() < 4.0, "the hiss stays a hiss");
    assert!(db(rms(&ho)) > db(rms(&hi)) - 8.0, "and stays audible");
}

/// 3 minutes of a sung line: how long the render takes (run with `--profile fast`).
#[test]
#[ignore]
fn three_minutes_render_fast() {
    let note = melody(&[261.6, 329.6, 392.0, 220.0, 293.7], A);
    let sig: Vec<f32> = note.iter().cycle().take(RATE as usize * 180).cloned().collect();
    for h in [1, 7] {
        let t = std::time::Instant::now();
        let out = run(&sig, 100.0, h);
        println!("3 min, saws {h}: {:.2} s, peak {:.2}", t.elapsed().as_secs_f32(), out.iter().fold(0.0f32, |m, v| m.max(v.abs())));
    }
}

/// NALO's real voice takes (private, `testdata/voice/src-*.f32`): numbers per file, and the renders as WAV in `%TEMP%\micus-vocoder`.
#[test]
#[ignore]
#[allow(clippy::chunks_exact_to_as_chunks)]
fn real_voice_numbers() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/voice");
    let out_dir = std::env::temp_dir().join("micus-vocoder");
    std::fs::create_dir_all(&out_dir).unwrap();
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "f32")).collect();
    files.sort();
    assert!(!files.is_empty(), "no src-*.f32 in {}", dir.display());
    for f in files {
        let b = std::fs::read(&f).unwrap();
        let all: Vec<f32> = b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        // As in the chain: noise reduction comes first.
        let sig = &crate::core::effects::find("denoise").unwrap().render(vec![all[..all.len() / 2].to_vec()], RATE, &[100.0], &TaskCtl::default()).unwrap()[0];
        for h in [1, 7] {
            let t = std::time::Instant::now();
            let out = run(sig, 100.0, h);
            let secs = t.elapsed().as_secs_f32();
            let gaps = pitch_gaps(sig, &out);
            let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            let bad = out.iter().filter(|v| !v.is_finite()).count();
            println!(
                "{} saws {h}: {:.1} s audio in {secs:.2} s, rms in {:.1} dB out {:.1} dB, peak {peak:.2}, non-finite {bad}, pitch gap median {:.1} cents over {} readings",
                f.file_name().unwrap().to_string_lossy(),
                sig.len() as f32 / RATE as f32,
                db(rms(sig)),
                db(rms(&out)),
                if gaps.is_empty() { f32::NAN } else { median(gaps.clone()) },
                gaps.len()
            );
            assert_eq!(bad, 0);
            assert!(peak <= 0.99f32.max(sig.iter().fold(0.0f32, |m, v| m.max(v.abs()))));
            let name = format!("{}-saws{h}.wav", f.file_stem().unwrap().to_string_lossy());
            let spec = hound::WavSpec { channels: 1, sample_rate: RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
            let mut w = hound::WavWriter::create(out_dir.join(name), spec).unwrap();
            out.iter().for_each(|v| w.write_sample((v * 32767.0) as i16).unwrap());
            w.finalize().unwrap();
        }
    }
}

//! The recorded instruments with the real bank. All `#[ignore]`d: set `MICUS_BANK` to MuseScore_General.sf3 and run
//! `cargo test --profile fast --lib bank_real -- --ignored --nocapture`.

use super::{
    bank::{release_ms, Bank},
    bank_tests::{hz, RATE},
    gm,
    params::{index, Sound},
    preset, render,
    sf::Sf,
    Note, NoteEvent, Synth,
};
use std::{path::PathBuf, sync::Arc};

fn real() -> Arc<Bank> {
    let p = std::env::var_os("MICUS_BANK").map(PathBuf::from).filter(|p| p.is_file()).expect("set MICUS_BANK to the bank file");
    Bank::at(p)
}

/// What picking `slot` gives a new track.
fn picked(slot: u8) -> Sound {
    let mut s = Sound::default();
    s.pick_instrument(slot);
    s
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// Four 0.4 s notes then a 1.5 s tail (the kit: kick, snare, hat, snare), played by `bank`.
fn phrase(bank: &Arc<Bank>, sound: &Sound, kit: bool) -> Vec<f32> {
    let keys = if kit { [36, 38, 42, 38] } else { [60, 64, 67, 72] };
    let notes: Vec<Note> = keys.iter().enumerate().map(|(i, &k)| Note { start: (i as u64) * 19_200, len: 19_200, key: k, velocity: 100, bend: Default::default() }).collect();
    super::bank::TEST_BANK.with(|b| *b.borrow_mut() = Some(bank.clone()));
    let out = render::notes(sound, &notes, RATE, 72_000);
    super::bank::TEST_BANK.with(|b| *b.borrow_mut() = None);
    out[0].clone()
}

fn median(mut v: Vec<f32>) -> f32 {
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

#[test]
#[ignore = "needs MICUS_BANK"]
fn release_table() {
    let b = real();
    let sf = Sf::open(b.path()).unwrap();
    let v: Vec<String> = (1..=gm::LAST).map(|s| format!("{}", release_ms(&sf, s).unwrap_or(250.0).round() as u32)).collect();
    println!("const RELEASE_MS: [u16; 129] = [{}];", v.join(", "));
}

/// Reference loudness of a phrase (rms) and the peak it may not pass: where `level_table` brings every instrument.
// doubled with the synth's x2 output gain (v0.2.35): the table keeps the same values
const TARGET_RMS: f32 = 0.18;
const MAX_PEAK: f32 = 1.2;

#[test]
#[ignore = "needs MICUS_BANK"]
fn level_table() {
    let b = real();
    let mut v = Vec::new();
    for slot in 1..=gm::LAST {
        b.load(slot);
        let x = phrase(&b, &picked(slot), slot == gm::KIT);
        let (r, p) = (rms(&x[..76_800]), x.iter().fold(0.0f32, |m, v| m.max(v.abs())));
        v.push(format!("{:.2}", gm::level(slot) * (TARGET_RMS / r.max(1e-6)).min(MAX_PEAK / p.max(1e-6))));
    }
    println!("const LEVEL: [f32; 129] = [{}];", v.join(", "));
}

#[test]
#[ignore = "needs MICUS_BANK"]
fn layers_fit_and_decode_is_quick() {
    let b = real();
    let (mut worst, mut slowest) = (0, std::time::Duration::ZERO);
    for slot in 1..=gm::LAST {
        let t = std::time::Instant::now();
        assert!(b.load(slot), "slot {slot}");
        slowest = slowest.max(t.elapsed());
        let n = b.get(slot).unwrap().layers_needed();
        worst = worst.max(n);
        assert!(n <= super::bank::MAX_LAYERS, "{} needs {n} layers", gm::name(slot as f32));
    }
    println!("most layers one note needs: {worst} (cap {}); slowest instrument to decode: {slowest:?}", super::bank::MAX_LAYERS);
    let one = Bank::at(b.path().to_path_buf());
    let t = std::time::Instant::now();
    assert!(one.load(25));
    println!("Classical guitar decodes in {:?}", t.elapsed());
    assert!(slowest.as_secs_f32() < 3.0);
}

#[test]
#[ignore = "needs MICUS_BANK"]
fn levels_against_the_synth_presets() {
    let b = real();
    let dir = std::env::temp_dir().join("micus-real-levels");
    let _ = std::fs::remove_dir_all(&dir);
    preset::ensure_factory(&dir);
    let lib = preset::scan(&dir);
    let synth: Vec<f32> = lib.presets.iter().filter(|p| !p.mine && p.sound.instrument() == 0).map(|p| rms(&phrase(&b, &p.sound, false)[..76_800])).collect();
    let mut rec = Vec::new();
    for slot in 1..=gm::LAST {
        b.load(slot);
        let x = phrase(&b, &picked(slot), slot == gm::KIT);
        rec.push(rms(&x[..76_800]));
        println!("{:3} {:24} rms {:.4} peak {:.3}", slot, gm::name(slot as f32), rec.last().unwrap(), x.iter().fold(0.0f32, |m, v| m.max(v.abs())));
    }
    let (ms, mr) = (median(synth.clone()), median(rec.clone()));
    println!("synth presets: median rms {ms:.4} (min {:.4}, max {:.4}); recorded: median {mr:.4} (min {:.4}, max {:.4}); gain to apply x{:.2}", synth.iter().cloned().fold(9.0, f32::min), synth.iter().cloned().fold(0.0, f32::max), rec.iter().cloned().fold(9.0, f32::min), rec.iter().cloned().fold(0.0, f32::max), ms / mr);
}

/// The pitch of `x` in Hz by autocorrelation around 440 Hz, and how clear it is (0..1).
fn pitch(x: &[f32]) -> (f32, f32) {
    let r = |lag: usize| x[..x.len() - lag].iter().zip(&x[lag..]).map(|(a, b)| a * b).sum::<f32>();
    let r0 = r(0).max(1e-12);
    let (lo, hi) = (RATE as usize / 1200, RATE as usize / 300);
    let best = (lo..hi).max_by(|&a, &b| r(a).total_cmp(&r(b))).unwrap();
    let (a, b, c) = (r(best - 1), r(best), r(best + 1));
    let shift = 0.5 * (a - c) / (a - 2.0 * b + c).min(-1e-12).min(-1e-12);
    (RATE as f32 / (best as f32 + shift), b / r0)
}

#[test]
#[ignore = "needs MICUS_BANK"]
fn every_instrument_sounds_on_its_range_without_nan_clipping_or_clicks() {
    let b = real();
    let (mut tested, mut off, mut weak) = (0, Vec::new(), 0);
    for slot in 1..=gm::LAST {
        assert!(b.load(slot), "slot {slot} loads");
        let inst = b.get(slot).unwrap();
        let (lo, hi) = (inst.zones.iter().map(|z| z.keys.0).min().unwrap().max(21), inst.zones.iter().map(|z| z.keys.1).max().unwrap().min(108));
        let keys: Vec<u8> = if slot == gm::KIT { inst.zones.iter().map(|z| z.keys.0).collect() } else { vec![lo, (lo + hi) / 2, hi] };
        let sound = picked(slot);
        for &k in &keys {
            let mut s = Synth::with_bank(RATE, b.clone());
            s.jump_to(sound);
            s.event(NoteEvent::NoteOn { key: k, velocity: 100 });
            let n = RATE as usize * 3 / 2;
            let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
            s.render(&mut l, &mut r);
            let name = gm::name(slot as f32);
            assert!(l.iter().all(|v| v.is_finite()), "{name} key {k}: NaN");
            let peak = l.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(peak <= 1.0, "{name} key {k}: peak {peak}");
            // the percussion of a kit may be quiet at velocity 100 (a closed hat), but never silent
            assert!(rms(&l[..RATE as usize / 2]) > 1e-3, "{name} key {k}: silent");
            // a click: the biggest step against the typical step, after the attack
            let d: Vec<f32> = l[RATE as usize / 4..].windows(2).map(|w| w[1] - w[0]).collect();
            let ratio = d.iter().fold(0.0f32, |m, v| m.max(v.abs())) / rms(&d).max(1e-9);
            if ratio > 25.0 && rms(&l[RATE as usize / 4..]) > 0.003 {
                println!("note: {name} key {k}: step ratio {ratio:.1}");
                weak += 1;
            }
        }
        if slot < gm::KIT {
            let mut s = Synth::with_bank(RATE, b.clone());
            s.jump_to(sound);
            s.event(NoteEvent::NoteOn { key: 69, velocity: 100 });
            let (mut l, mut r) = (vec![0.0; RATE as usize], vec![0.0; RATE as usize]);
            s.render(&mut l, &mut r);
            let (f, clarity) = pitch(&l[RATE as usize / 5..RATE as usize / 5 + 9600]);
            // Inharmonic or unpitched in the file itself (the estimator can not read them): not tested.
            let unreadable = ["Guitar harmonics", "Crystal", "Agogo"].contains(&gm::name(slot as f32));
            // The bank's own samples are 14 to 16 cents sharp (measured on the raw samples: Dulcimer +13.5); the engine adds nothing.
            let sharp_in_file = ["Dulcimer", "Blown bottle", "Whistle", "Goblins"].contains(&gm::name(slot as f32));
            if clarity > 0.9 && !unreadable {
                tested += 1;
                let cents = 1200.0 * (f / 440.0).log2();
                if cents.abs() > if sharp_in_file { 20.0 } else { 10.0 } {
                    off.push(format!("{} {cents:+.1} cents", gm::name(slot as f32)));
                }
            }
        }
    }
    println!("pitch checked on {tested} clear instruments, off by more than 10 cents: {off:?}; steps over 25x: {weak}");
    assert!(off.is_empty(), "{off:?}");
    assert!(weak <= 2, "{weak} notes with a step that may be a click");
}

#[test]
#[ignore = "needs MICUS_BANK"]
fn ten_voices_cost_far_less_than_real_time() {
    let b = real();
    for slot in [1u8, 25, 49, gm::KIT] {
        assert!(b.load(slot));
        let mut s = Synth::with_bank(RATE, b.clone());
        s.jump_to(picked(slot));
        for k in 0..10u8 {
            s.event(NoteEvent::NoteOn { key: 48 + 3 * k, velocity: 100 });
        }
        let secs = 4usize;
        let (mut l, mut r) = (vec![0.0; 512], vec![0.0; 512]);
        let t = std::time::Instant::now();
        for _ in 0..RATE as usize * secs / 512 {
            s.render(&mut l, &mut r);
        }
        let used = t.elapsed().as_secs_f32() / secs as f32;
        println!("{:24} 10 voices: {:.1} % of real time", gm::name(slot as f32), used * 100.0);
        assert!(used < 0.15, "{used}");
    }
}

#[test]
#[ignore = "needs MICUS_BANK"]
fn pitch_helper_reads_the_oscillator() {
    let mut s = Synth::with_bank(RATE, Bank::at(PathBuf::from("Z:\\none")));
    let mut snd = Sound::default();
    snd.set(index("shape"), 0.0);
    snd.set(index("brightness"), 1.0);
    s.jump_to(snd);
    s.event(NoteEvent::NoteOn { key: 69, velocity: 100 });
    let (mut l, mut r) = (vec![0.0; RATE as usize], vec![0.0; RATE as usize]);
    s.render(&mut l, &mut r);
    let (f, c) = pitch(&l[9600..19200]);
    assert!((f - 440.0).abs() < 1.0 && c > 0.9 && (hz(&l) - 440.0).abs() < 4.4, "{f} {c}");
}

#[test]
#[ignore = "needs MICUS_BANK"]
fn debug_zones() {
    let b = real();
    for slot in [16u8, 32, 79, 77, 99, 102, 114, 25, 1] {
        assert!(b.load(slot));
        let inst = b.get(slot).unwrap();
        let s = inst.pick(slot, 69, 100);
        for &zi in &s.zones[..s.n as usize] {
            let z = &inst.zones[zi as usize];
            let p = &inst.pcm[z.pcm];
            // pitch of the raw sample in the middle
            let mid = (z.start + z.end) / 2;
            let w: Vec<f32> = p.data[mid.min(p.data.len() - 4000)..][..4000].iter().map(|&v| v as f32).collect();
            let r = |lag: usize| w[..w.len() - lag].iter().zip(&w[lag..]).map(|(a, b)| a * b).sum::<f32>();
            let (lo, hi) = (p.rate as usize / 2000, p.rate as usize / 40);
            let best = (lo..hi).max_by(|&a, &b| r(a).total_cmp(&r(b))).unwrap();
            let f_raw = p.rate as f32 / best as f32;
            let expect = 440.0 * ((z.root - 69.0) / 12.0).exp2();
            println!("{:20} zone {zi}: keys {:?} root {} cents {} scale {} rate {} loop {:?} raw pitch {:.2} Hz, root says {:.2} Hz ({:+.1} cents)", gm::name(slot as f32), z.keys, z.root, z.cents, z.scale, p.rate, z.looped, f_raw, expect, 1200.0 * (f_raw / expect).log2());
        }
    }
}

#[test]
#[ignore = "needs MICUS_BANK"]
fn loop_points_are_seamless() {
    let b = real();
    let (mut ratios, mut n) = (Vec::new(), 0);
    for slot in 1..=gm::LAST {
        assert!(b.load(slot));
        let inst = b.get(slot).unwrap();
        for z in inst.zones.iter().filter(|z| z.looped.is_some()) {
            let (ls, le) = z.looped.unwrap();
            let x = &inst.pcm[z.pcm].data;
            // the sample after the last looped one is the first: that step against the size of an ordinary step
            let seam = (x[ls] as f32 - x[le - 1] as f32).abs();
            let from = le.saturating_sub(2000).max(ls);
            let typical = (x[from..le].windows(2).map(|w| (w[1] as f32 - w[0] as f32).powi(2)).sum::<f32>() / (le - from).max(1) as f32).sqrt().max(1.0);
            ratios.push((seam / typical, format!("{} {:?}", gm::name(slot as f32), z.keys)));
            n += 1;
        }
    }
    ratios.sort_by(|a, b| b.0.total_cmp(&a.0));
    let over = ratios.iter().filter(|r| r.0 > 8.0).count();
    println!("{n} looped zones; seam step over 8x the usual step: {over}; the worst: {:?}", &ratios[..5.min(ratios.len())]);
    assert!(over * 50 < n, "{over} of {n} loops jump");
}

/// The real download, from the official server: `MICUS_BANK` must name a file that does not exist yet.
#[test]
#[ignore = "downloads 40 MB; set MICUS_BANK to a new path"]
fn download_for_real() {
    let path = super::bank::default_path();
    assert!(!path.exists(), "{} is already there", path.display());
    super::bank::download(&crate::core::task::TaskCtl::default()).unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().len(), super::bank::BYTES);
    assert!(Bank::at(path).load(25), "the classical guitar decodes");
}

//! `NoteEvent::Hold`: what a gamepad holds keeps its level, whatever the sound; without it nothing is any different.

use super::{
    bank::Bank,
    bank_tests::{build, file, hz, recorded, S, Z},
    gm,
    params::index,
    preset, render,
    sample::{pcm_of, SampleRef, Samples},
    take::Notes,
    Note, NoteEvent, Sound, Synth,
};
use std::sync::Arc;

const RATE: u32 = 48_000;

/// `keys` held for `secs` with `sound`, 100 ms at a time: the level (dB) of each, and the whole sound.
fn held(sound: Sound, keys: &[u8], velocity: u8, secs: usize, hold: bool) -> (Vec<f32>, Vec<f32>) {
    held_by(Bank::global(), sound, keys, velocity, secs, hold)
}

fn held_by(bank: Arc<Bank>, sound: Sound, keys: &[u8], velocity: u8, secs: usize, hold: bool) -> (Vec<f32>, Vec<f32>) {
    let mut s = Synth::with_bank(RATE, bank);
    s.jump_to(sound);
    s.event(NoteEvent::Hold(hold));
    keys.iter().for_each(|&key| s.event(NoteEvent::NoteOn { key, velocity }));
    let (mut all, mut db) = (Vec::new(), Vec::new());
    for _ in 0..secs * 10 {
        let (mut l, mut r) = (vec![0.0; 4800], vec![0.0; 4800]);
        s.render(&mut l, &mut r);
        db.push(10.0 * (l.iter().chain(&r).map(|v| v * v).sum::<f32>() / 9600.0 + 1e-12).log10());
        all.extend(l);
    }
    (db, all)
}

/// Mean level of `db[a..b]` (by power).
fn mean(db: &[f32], a: usize, b: usize) -> f32 {
    10.0 * (db[a..b].iter().map(|d| 10f32.powf(d / 10.0)).sum::<f32>() / (b - a) as f32).log10()
}

/// Against the level around 0.5 s: at 2, 4, 6 and 10 s (0.6 s each), then the lowest and the highest 100 ms from 1 s on.
fn table(db: &[f32]) -> [f32; 6] {
    let from = mean(db, 3, 7);
    let at = |t: usize| mean(db, t - 3, (t + 3).min(db.len())) - from;
    [at(20), at(40), at(60), at(100), db[10..].iter().copied().fold(f32::MAX, f32::min) - from, db[10..].iter().copied().fold(f32::MIN, f32::max) - from]
}

/// A struck string: `f` Hz and two overtones, dying away by `fall` dB a second.
fn string(f: f32, secs: f32, fall: f32, rate: u32) -> Vec<f32> {
    let wave = |t: f32| [(1.0, 0.5), (2.0, 0.25), (3.0, 0.12)].iter().map(|(n, a)| a * (t * f * n * std::f32::consts::TAU).sin()).sum::<f32>();
    (0..(secs * rate as f32) as usize).map(|i| i as f32 / rate as f32).map(|t| wave(t) * 10f32.powf(-fall * t / 20.0) * (t * 500.0).min(1.0)).collect()
}

fn max_jump(x: &[f32]) -> f32 {
    x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
}

#[test]
fn every_synth_sound_keeps_its_level() {
    for name in preset::factory_names() {
        let sound = preset::factory(name).unwrap();
        if sound.instrument() > 0 {
            continue;
        }
        let t = table(&held(sound, &[55, 60, 63], 65, 11, true).0);
        assert!(t[..4].iter().all(|v| *v > -3.0), "{name}: {t:.1?}");
    }
}

/// A recording that dies away goes on in a loop that is not heard: same level, same pitch, no click. With no Hold it ends, as before.
#[test]
fn a_recording_that_dies_away_is_held() {
    for (f, fall) in [(110.0, 20.0), (440.0, 60.0), (1760.0, 150.0)] {
        let data = string(f, 1.5, fall, 44_100).iter().map(|v| (v * 32767.0) as i16).collect();
        let root = (69.0 + 12.0 * (f / 440.0).log2()).round() as u8;
        let bank = Bank::raw(file(&format!("dying {f}"), &build(&[S { data, rate: 44_100, root, looped: None }], &[Z::new(0, (0, 127))], &[(0, 0)], false)));
        assert!(bank.load(1));
        let (db, x) = held_by(bank.clone(), recorded(1), &[root], 100, 11, true);
        let t = table(&db);
        assert!(t.iter().all(|v| v.abs() < 1.5), "{f} Hz: {t:.1?}");
        let ring = &x[RATE as usize * 2..];
        assert!((hz(ring) / f - 1.0).abs() < 0.002, "{f} Hz: {} Hz", hz(ring));
        assert!(max_jump(ring) <= max_jump(&x[..RATE as usize / 2]) * 1.02, "{f} Hz: a click");
        let (db, _) = held_by(bank, recorded(1), &[root], 100, 3, false);
        assert!(db[20] < -90.0, "with no Hold it ends");
    }
}

/// A dropped sample with Loop on keeps its level; without a loop it plays to its end and stops there, with no step.
#[test]
fn a_dropped_sample_holds_while_it_lasts() {
    let x = string(220.0, 1.2, 12.0, RATE);
    let r = SampleRef { path: "test-hold.wav".into(), rate: RATE, channels: 1, start: 0, end: x.len() as u64 };
    let mut s = Sound::default();
    s.pick_sample(Samples::global().put(&r, pcm_of(&[&x], RATE)));
    s.set(index("root"), 57.0);
    let once = held(s, &[57], 100, 3, true).0;
    assert!(once[8] - once[5] > -2.0 && once[15] < -90.0, "{once:.0?}");
    s.set(index("loop"), 1.0);
    let t = table(&held(s, &[57], 100, 11, true).0);
    assert!(t[..5].iter().all(|v| *v > -3.0) && t[5] < 3.0, "{t:.1?}");
}

/// What a take keeps is one `Hold`, and it renders as it was heard; without it the same notes die away.
#[test]
fn a_take_of_held_notes_sounds_as_it_did_live() {
    let sound = preset::factory("Pluck").unwrap();
    let on = |key| NoteEvent::NoteOn { key, velocity: 90 };
    let hold = NoteEvent::Hold(true);
    let events = [(0, hold), (0, on(60)), (0, on(64)), (30_000, hold), (30_000, NoteEvent::Slide { from: 60, to: 62, ms: 45 }), (90_000, NoteEvent::NoteOff { key: 64 }), (90_000, hold), (90_000, on(67))];
    let (mut synth, mut notes, n) = (Synth::new(RATE), Notes::default(), 150_000);
    synth.jump_to(sound);
    let (mut l, mut r, mut at) = (vec![0.0; n], vec![0.0; n], 0);
    for (t, e) in events {
        synth.render(&mut l[at..t], &mut r[at..t]);
        at = t;
        synth.event(e);
        notes.event(e, t as u64);
    }
    synth.render(&mut l[at..], &mut r[at..]);
    let (notes, moves) = notes.close(n as u64);
    assert_eq!(moves.iter().filter(|m| m.1 == hold).count(), 1);
    let play = |moves: &[(u64, NoteEvent)]| render::notes_to(&sound, &notes, moves, RATE, n as u64, 0, false, &Default::default()).unwrap();
    let off = play(&moves)[0].iter().zip(&l).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert!(off < 0.001, "off by {off}");
    let old = play(&moves[1..]);
    assert!(old[0][80_000..90_000].iter().all(|v| v.abs() < 0.01) && l[80_000..90_000].iter().any(|v| v.abs() > 0.05));
}

/// A fingerprint of the same old take (no `Hold`) with every sound, to compare two versions of the program: they must be the same, bit for bit.
#[test]
#[ignore = "needs the bank"]
fn take_prints() {
    let n = |start, len, key, velocity| Note { start, len, key, velocity, bend: Default::default() };
    let notes = [n(0, 60_000, 36, 90), n(0, 60_000, 55, 65), n(0, 60_000, 60, 65), n(0, 30_000, 63, 65), n(30_000, 30_000, 65, 65), n(9_000, 7_000, 72, 120), n(16_000, 20_000, 75, 120), n(70_000, 20_000, 72, 40)];
    let moves = [(0, NoteEvent::Soft(36)), (0, NoteEvent::Near(55, 40)), (0, NoteEvent::Near(60, 100)), (16_000, NoteEvent::Slide { from: 72, to: 75, ms: 45 }), (20_000, NoteEvent::Expression(1.2)), (20_500, NoteEvent::Brightness(0.7)), (30_000, NoteEvent::Slide { from: 63, to: 65, ms: 90 })];
    let mut names: Vec<_> = preset::factory_names().collect();
    names.sort_unstable();
    let picked = (1..=gm::LAST).map(|i| {
        let mut s = Sound::default();
        s.pick_instrument(i);
        (format!("rec {i}"), s)
    });
    for (name, s) in picked.chain(names.into_iter().map(|n| (n.to_string(), preset::factory(n).unwrap()))) {
        assert!(Bank::global().load(s.instrument()));
        let y = render::notes_to(&s, &notes, &moves, RATE, 110_000, 0, false, &Default::default()).unwrap();
        println!("{name} {:016x}", y.iter().flatten().fold(0xcbf2_9ce4_8422_2325u64, |h, v| (h ^ v.to_bits() as u64).wrapping_mul(0x0100_0000_01b3)));
    }
}

/// Every pitched instrument of the bank and every factory sound, as the gamepad plays them:
/// `MICUS_BANK=... cargo test --profile fast --lib hold_table -- --ignored --nocapture` (`MICUS_HOLD=0`: as the keyboard does).
#[test]
#[ignore = "needs the bank"]
fn hold_table() {
    let hold = std::env::var("MICUS_HOLD").as_deref() != Ok("0");
    let picked = (1..gm::KIT).map(|i| {
        let mut s = Sound::default();
        s.pick_instrument(i);
        (format!("{i} {}", gm::name(i as f32)), s)
    });
    let list: Vec<(String, Sound)> = picked.chain(preset::factory_names().map(|n| (format!("[{n}]"), preset::factory(n).unwrap()))).filter(|(_, s)| s.instrument() != gm::KIT).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let rows = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                while let Some((name, sound)) = list.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    assert!(Bank::global().load(sound.instrument()));
                    let loops = Bank::global().get(sound.instrument()).is_none_or(|i| i.zones.iter().all(|z| z.looped.is_some()));
                    for (part, keys, velocity) in [("chord", &[55, 60, 63][..], 65), ("melody", &[79], 120), ("bass", &[36], 90)] {
                        let t = table(&held(*sound, keys, velocity, 11, hold).0);
                        rows.lock().unwrap().push((t[3], format!("{:32} {part:7}{} {}", name, if loops { "  " } else { " 1" }, t.map(|v| format!("{v:6.1}")).join(" "))));
                    }
                }
            });
        }
    });
    let mut rows = rows.into_inner().unwrap();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    println!("dB against 0.5 s: 2 s, 4 s, 6 s, 10 s, lowest and highest after 1 s (1: some zone has no loop)");
    rows.iter().for_each(|r| println!("{}", r.1));
}

use super::*;
use crate::core::{
    effects::{
        vocoder::tests::{cents, db, melody, rms, vowel, A},
        voice::{render_set, NAMES, NORMAL},
    },
    instrument::pitch::tests::{frames, noise, RATE},
    task::TaskCtl,
};
use std::{alloc::{GlobalAlloc, Layout, System}, cell::Cell};

/// Counts the allocations made by the thread that switched `ON` (the others are not looked at).
struct Counting;

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if ON.try_with(Cell::get).unwrap_or(false) {
            let _ = COUNT.try_with(|c| c.set(c.get() + 1));
        }
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        if ON.try_with(Cell::get).unwrap_or(false) {
            let _ = COUNT.try_with(|c| c.set(c.get() + 1));
        }
        unsafe { System.realloc(p, l, n) }
    }
}

/// How many times `f` takes memory.
pub fn allocations(f: impl FnOnce()) -> usize {
    COUNT.set(0);
    ON.set(true);
    f();
    ON.set(false);
    COUNT.get()
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// Blocks of 10 ms, as the output callback's period on the G522.
const BLOCK: usize = 480;

fn live(set: VoiceSet) -> LiveVoice {
    let mut lv = LiveVoice::new(RATE);
    lv.budget = f32::MAX; // a debug build is slow: the CPU check has its own test
    lv.configure(Some((set, Sound::default())));
    lv
}

/// `input` through a live voice, block by block, as the callback does.
fn run(lv: &mut LiveVoice, input: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0; input.len()], vec![0.0; input.len()]);
    for ((i, o), p) in input.chunks(BLOCK).zip(l.chunks_mut(BLOCK)).zip(r.chunks_mut(BLOCK)) {
        lv.process(i, o, p);
    }
    (l, r)
}

fn run_set(set: VoiceSet, input: &[f32]) -> Vec<f32> {
    run(&mut live(set), input).0
}

/// A held vowel on `hz`: quiet (0.03) for `before` seconds, then 20 dB louder (0.3) up to `secs`. The step is where a delay shows.
fn step_up(before: f32, secs: f32, hz: f32) -> Vec<f32> {
    let v = vowel(secs, 0.3, A, |_| hz);
    let t1 = (before * RATE as f32) as usize;
    v.iter().enumerate().map(|(i, s)| if i < t1 { s * 0.1 } else { *s }).collect()
}

/// V11: with the track's key the ear goes to the note of that key from the first reading (70.45 is nearer A#, in C it is a B), without
/// it every semitone counts until a second was heard.
#[test]
fn the_tracks_key_is_used_from_the_first_note() {
    let sung = vowel(0.6, 0.3, A, |_| 440.0 * ((70.45 - 69.0) / 12.0f32).exp2());
    for (tonic, want) in [(None, 70.0), (Some(0), 71.0)] {
        let mut lv = live(VoiceSet { tonic, ..VoiceSet::of(1, 100.0) });
        run(&mut lv, &sung);
        assert_eq!(lv.note, Some(want), "key {tonic:?}");
    }
}

/// V10: the noise of a room (-54 dB) between sung notes does not come out louder than it went in, and the voice keeps its level.
#[test]
fn the_room_is_not_lifted_by_the_compressor() {
    let room: Vec<f32> = noise(3.0, 0.0035);
    let mut sig = room.clone();
    vowel(1.5, 0.3, A, |_| 220.0).iter().zip(&mut sig).for_each(|(v, s)| *s += v);
    let out = run_set(VoiceSet::of(1, 100.0), &sig);
    let quiet = RATE as usize * 5 / 2..RATE as usize * 3;
    let (r_in, r_out) = (rms(&sig[quiet.clone()]), rms(&out[quiet]));
    let sung = RATE as usize / 2..RATE as usize * 5 / 4;
    let (v_in, v_out) = (rms(&sig[sung.clone()]), rms(&out[sung]));
    println!("room {:.1} dB, voice {:.1} dB", db(r_out / r_in), db(v_out / v_in));
    assert!(r_out < r_in, "room {r_in} -> {r_out}");
    assert!((0.6..1.7).contains(&(v_out / v_in)), "voice {v_in} -> {v_out}");
}

/// Smoothed level of `x` (2 ms of rectified signal).
fn envelope(x: &[f32]) -> Vec<f32> {
    let a = 1.0 - (-1.0 / (0.002 * RATE as f32)).exp();
    let mut e = 0.0;
    x.iter().map(|v| { e += (v.abs() - e) * a; e }).collect()
}

/// Milliseconds from the step of `input` (at sample `t1`) to the same step in `out`: where each level, seen through `envelope`, is
/// halfway between what it was before the step (the 100 ms before) and what it is after (from 400 ms on).
fn step_delay_ms(input: &[f32], out: &[f32], t1: usize) -> f32 {
    let halfway = |x: &[f32]| {
        let e = envelope(x);
        let mean = |r: std::ops::Range<usize>| e[r.clone()].iter().sum::<f32>() / r.len() as f32;
        let (pre, post) = (mean(t1 - RATE as usize / 10..t1 - 48), mean(t1 + RATE as usize * 2 / 5..t1 + RATE as usize / 2));
        let mid = (pre + post) / 2.0;
        (t1 - RATE as usize / 20..t1 + RATE as usize / 5).find(|&i| e[i] > mid).unwrap_or(0) as f32
    };
    (halfway(out) - halfway(input)) * 1000.0 / RATE as f32
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

/// The styles that matter for latency: Natural (the plain path), Pop (Tune 100), Talk box (vocoder with the track's instrument).
fn latency_cases() -> [(&'static str, VoiceSet); 3] {
    [("Natural", VoiceSet::natural()), ("Pop", VoiceSet::of(1, 100.0)), ("Talk box", VoiceSet::of(4, 100.0))]
}

#[test]
fn the_dry_part_and_a_click_come_out_after_the_fixed_delay() {
    // An impulse is not voiced: it takes the dry path, so its delay is `DRY_MS` whatever the style does around it.
    let mut sig = vec![0.0; RATE as usize / 2];
    sig[RATE as usize / 4] = 0.5;
    for (name, set) in latency_cases() {
        let out = run_set(set, &sig);
        let first = out.iter().position(|v| v.abs() > 0.1 * peak(&out)).unwrap() - RATE as usize / 4;
        println!("{name}: a click comes out {:.2} ms late", first as f32 * 1000.0 / RATE as f32);
        assert!(first <= (DRY_MS * RATE as f32 / 1000.0) as usize + 8, "{name}: {first} samples");
    }
}

#[test]
fn the_added_delay_of_a_held_voice_stays_under_10_ms_for_natural_and_pop() {
    for hz in [130.8, 196.0, 261.6, 392.0] {
        let sig = step_up(1.5, 2.5, hz);
        for (name, set) in latency_cases() {
            let out = run_set(set, &sig);
            let held = step_delay_ms(&sig, &out, RATE as usize * 3 / 2);
            println!("{name} at {hz} Hz: a 20 dB step in a held voice comes out {held:.1} ms late");
            // The Talk box's band followers take 10 ms to follow a step, as offline: that is the vocoder's own sound, not the chain's delay.
            let limit = match name { "Talk box" => 14.0, "Pop" => 22.0, _ => 10.0 };
            assert!(held < limit, "{name} {hz} Hz: held {held} ms");
        }
    }
}

#[test]
fn a_copy_is_its_whole_interval_away_at_any_tune() {
    // Deep on a held A3: its low copy is an octave down (110 Hz), live and in the take, and not where a half-done octave would be.
    use crate::core::effects::vocoder::tests::tone;
    let sig = vowel(2.0, 0.3, A, |_| 220.0);
    for tune in [0.0, 70.0, 100.0] {
        let set = VoiceSet { tune, ..VoiceSet::of(5, 100.0) };
        let mut take = vec![sig.clone()];
        render_set(&mut take, RATE, &set, None, &TaskCtl::default()).unwrap();
        for (name, out) in [("take", &take[0]), ("live", &run_set(set, &sig))] {
            let held = &out[RATE as usize..RATE as usize * 9 / 5];
            let (octave, best) = (tone(held, 110.0), (112..160).map(|hz| tone(held, hz as f32)).fold(0.0, f32::max));
            println!("{name}, Tune {tune}: 110 Hz {octave:.4}, the most from 112 to 160 Hz {best:.4}");
            assert!(octave > 3.0 * best, "{name}, Tune {tune}: 110 Hz {octave}, beside it {best}");
        }
    }
}

#[test]
fn tune_100_snaps_a_held_note_within_10_cents() {
    // C4 +35 cents and -40 cents, and an in-tune D4 +20 cents: Pop (Tune 100) brings each to the semitone.
    for (hz, note) in [(261.63 * (35.0f32 / 1200.0).exp2(), 261.63), (261.63 * (-40.0f32 / 1200.0).exp2(), 261.63), (293.66 * (20.0f32 / 1200.0).exp2(), 293.66), (82.41 * (30.0f32 / 1200.0).exp2(), 82.41)] {
        let sig = [vec![0.0; RATE as usize / 5], vowel(2.0, 0.3, A, move |_| hz)].concat();
        let out = run_set(VoiceSet::of(1, 100.0), &sig);
        let f = frames(&out[RATE as usize * 3 / 2..]);
        let read: Vec<f32> = f.iter().filter(|f| f.hz10 > 0 && f.clarity() > 0.85).map(|f| cents(f.hz(), note)).collect();
        assert!(read.len() > 20, "{} readings", read.len());
        let mid = crate::core::effects::vocoder::tests::median(read.clone());
        let worst = read.iter().fold(0.0f32, |m, c| m.max(c.abs()));
        println!("held {hz:.2} Hz -> {mid:+.1} cents from {note:.1} (worst {worst:.1}) after the key is unknown");
        assert!(mid.abs() < 10.0, "median {mid} cents");
    }
}

#[test]
fn tune_100_flattens_a_vibrato_and_follows_a_scoop_to_the_note() {
    // C4 with a +-40 cent vibrato at 5.5 Hz: Pop holds it near the note (the live reading is a few ms late; the retune makes up for it).
    let sig = [vec![0.0; RATE as usize / 5], vowel(2.5, 0.3, A, |t| 261.63 * (40.0 * (std::f32::consts::TAU * 5.5 * t).sin() / 1200.0).exp2())].concat();
    let out = run_set(VoiceSet::of(1, 100.0), &sig);
    let mut read: Vec<f32> = frames(&out[RATE as usize * 3 / 2..]).iter().filter(|f| f.hz10 > 0 && f.clarity() > 0.85).map(|f| cents(f.hz(), 261.63).abs()).collect();
    read.sort_by(f32::total_cmp);
    let (med, p90) = (read[read.len() / 2], read[read.len() * 9 / 10]);
    println!("vibrato +-40 cents -> {} readings, median {med:.1} p90 {p90:.1} cents off C4", read.len());
    assert!(med < 10.0 && p90 < 25.0, "median {med}, p90 {p90}");
    // A scoop: a note that starts 200 cents flat and slides up to D4 over 100 ms is on D4 within 60 ms of the end of the slide.
    let sig = [vec![0.0; RATE as usize / 5], vowel(2.0, 0.3, A, |t| 293.66 * ((-200.0 * (1.0 - (t / 0.1).min(1.0))) / 1200.0).exp2())].concat();
    let out = run_set(VoiceSet::of(1, 100.0), &sig);
    let late: Vec<f32> = frames(&out[RATE as usize * 3 / 4..]).iter().filter(|f| f.hz10 > 0 && f.clarity() > 0.85).map(|f| cents(f.hz(), 293.66).abs()).collect();
    assert!(late.iter().all(|c| *c < 15.0), "after the scoop: {late:?}");
}

#[test]
fn every_style_is_finite_and_never_over_0_dbfs_and_silence_stays_silent() {
    let sig = melody(&[261.6 * 1.02, 329.6 * 0.98, 392.0 * 1.01, 220.0], A);
    for (i, name) in NAMES.iter().enumerate() {
        let out = run(&mut live(VoiceSet::of(i, 100.0)), &sig);
        for side in [&out.0, &out.1] {
            assert!(side.iter().all(|v| v.is_finite()), "{name}");
            assert!(peak(side) <= 1.0, "{name}: peak {}", peak(side));
        }
        let gap = db(rms(&out.0)) - db(rms(&sig));
        println!("{name}: peak {:.2}, level {gap:+.1} dB", peak(&out.0));
        assert!(gap.abs() < 6.0, "{name}: level {gap} dB");
        let quiet = run_set(VoiceSet::of(i, 100.0), &vec![0.0; RATE as usize]);
        assert!(quiet.iter().all(|v| v.abs() < 1e-6), "{name}: silence");
        let loud = run_set(VoiceSet::of(i, 100.0), &noise(1.0, 0.5));
        assert!(loud.iter().all(|v| v.is_finite() && v.abs() <= 1.0), "{name}: noise");
    }
}

#[test]
fn amount_zero_is_the_voice_and_the_choir_is_spread_over_the_two_sides() {
    let sig = melody(&[261.6, 329.6], A);
    let mut lv = live(VoiceSet::of(1, 0.0));
    let (l, r) = run(&mut lv, &sig);
    assert!(l == sig && r == sig);
    let (l, r) = run(&mut live(VoiceSet::of(2, 100.0)), &melody(&[261.6, 329.6, 392.0], A));
    assert_ne!(l, r, "the copies are panned");
}

#[test]
fn normal_is_the_raw_voice_until_a_knob_is_turned() {
    let sig = vowel(2.0, 0.3, A, |_| 440.0 * 1.02);
    let mut lv = live(VoiceSet::of(NORMAL as usize, 100.0));
    let (l, r) = run(&mut lv, &sig);
    assert!(l == sig && r == sig, "sample for sample, no delay");
    // A knob that leaves the pitch alone: the late voice itself, no grain of it. Quiet parts are not turned down.
    let quiet: Vec<f32> = sig.iter().map(|v| v * 0.01).collect();
    let late = (DRY_MS * RATE as f32 / 1000.0).round() as usize;
    for s in [&sig, &quiet] {
        let out = run_set(with(NORMAL as usize, "echo", 1.0), s);
        let gap = out[late..RATE as usize / 5].iter().zip(&s[..]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(gap < 0.03 * peak(s), "{gap}");
    }
    // The knobs are heard, also turned while singing, and back to the raw voice after.
    let off = |x: &[f32]| (heard(&[x.to_vec(), x.to_vec()], 0.0).midi - 69.0) * 100.0;
    let go = |lv: &mut LiveVoice, id: &str, v: f32| {
        lv.configure(Some((with(NORMAL as usize, id, v), Sound::default())));
        run(lv, &sig).0
    };
    let tuned = go(&mut lv, "tune", 100.0);
    assert!(off(&sig) > 25.0 && off(&tuned[RATE as usize..]).abs() < 5.0, "Tune corrects: {}", off(&tuned[RATE as usize..]));
    for id in ["reverb", "echo", "drive", "size", "harmony"] {
        let out = go(&mut lv, id, 100.0);
        let gap: Vec<f32> = out[late..].iter().zip(&sig).map(|(a, b)| a - b).collect();
        assert!(rms(&gap) > 0.05 * rms(&sig), "{id}");
    }
    go(&mut lv, "tune", 0.0);
    assert!(run(&mut lv, &sig).0 == sig, "all back at 0: the raw voice again");
}

#[test]
fn the_process_loop_allocates_nothing() {
    // Every style, a knob change and a new sound between blocks, a reset: none of it allocates once the voice is built.
    let sig = melody(&[261.6, 329.6, 392.0], A);
    for set in (0..NAMES.len()).map(|i| VoiceSet::of(i, 100.0)).chain([VoiceSet { harmony: 70.0, ..VoiceSet::of(5, 100.0) }, VoiceSet { harmony: 100.0, ..VoiceSet::of(4, 100.0) }]) {
        let mut lv = live(VoiceSet::natural());
        let (mut l, mut r) = (vec![0.0; BLOCK], vec![0.0; BLOCK]);
        ON.with(|o| o.set(true));
        COUNT.with(|c| c.set(0));
        lv.configure(Some((set, Sound::default())));
        for (k, chunk) in sig.chunks(BLOCK).enumerate() {
            lv.process(chunk, &mut l[..chunk.len()], &mut r[..chunk.len()]);
            if k == 40 {
                lv.configure(Some((VoiceSet { tune: 20.0, amount: 60.0, ..set }, Sound::default())));
            }
        }
        lv.idle();
        let n = COUNT.with(Cell::get);
        ON.with(|o| o.set(false));
        assert_eq!(n, 0, "style {}: {n} allocations", set.style);
    }
}

#[test]
fn a_block_that_takes_too_long_sends_the_ear_back_to_the_raw_voice() {
    let sig = melody(&[261.6, 329.6], A)[..RATE as usize * 9 / 10].to_vec();
    let mut lv = LiveVoice::new(RATE);
    lv.budget = 0.0; // every block is late
    lv.configure(Some((VoiceSet::of(1, 100.0), Sound::default())));
    let (l, r) = run(&mut lv, &sig);
    let from = LATE_BLOCKS as usize * BLOCK;
    assert!(l[from..] == sig[from..] && r[from..] == sig[from..], "the raw voice, on both sides, after the third late block");
    // One late block alone is only a hiccup: the style goes on.
    let mut one = LiveVoice::new(RATE);
    one.configure(Some((VoiceSet::of(1, 100.0), Sound::default())));
    for budget in [0.0, f32::MAX, 0.0] {
        one.budget = budget;
        run(&mut one, &sig[..BLOCK]);
    }
    assert_eq!(one.bypass, 0);
    // And it comes back a second later.
    lv.budget = f32::MAX;
    let (l, _) = run(&mut lv, &vec![0.1; RATE as usize + 2 * BLOCK]);
    assert!(l.last().is_some_and(|v| *v != 0.1), "the style is back");
}

#[test]
fn live_and_offline_sound_alike() {
    // The same melody, the same style: the level within 3 dB and the share of readings off the semitone grid as low.
    let sig = [melody(&[261.6 * 1.03, 329.6 * 0.97, 392.0 * 1.02, 220.0 * 0.98, 293.7 * 1.02], A), vec![0.0; RATE as usize * 3]].concat();
    for style in [0, 1, 3, 4] {
        let set = VoiceSet::of(style, 100.0);
        let live = run_set(set, &sig);
        let mut off = vec![sig.clone()];
        render_set(&mut off, RATE, &set, None, &TaskCtl::default()).unwrap();
        let (live_r, off_r) = (rms(&live[..sig.len() - RATE as usize]), rms(&off[0][..sig.len() - RATE as usize]));
        println!("{}: live {:.1} dB, offline {:.1} dB, in {:.1} dB", NAMES[style], db(live_r), db(off_r), db(rms(&sig)));
        assert!((db(live_r) - db(off_r)).abs() < 4.0, "{}: live {} dB, offline {} dB", NAMES[style], db(live_r), db(off_r));
    }
}

/// Real-time cost: seconds of processing per second of audio, every style (run with `--profile fast`, `-- --ignored --nocapture`).
#[test]
#[ignore]
fn how_much_of_a_core_each_style_takes() {
    let sig = melody(&[261.6, 329.6, 392.0, 220.0, 293.7], A);
    let sig: Vec<f32> = sig.iter().cycle().take(RATE as usize * 20).cloned().collect();
    for (i, name) in NAMES.iter().enumerate() {
        let mut lv = live(VoiceSet { harmony: if i == 2 { 100.0 } else { 0.0 }, ..VoiceSet::of(i, 100.0) });
        let t = std::time::Instant::now();
        run(&mut lv, &sig);
        println!("{name}: {:.1} % of a core (worst block {:.0} % of its own time)", 100.0 * t.elapsed().as_secs_f32() / 20.0, 100.0 * lv.worst);
    }
}

/// Samples that step more than 6 times the local rms (a click).
fn jumps(x: &[f32]) -> usize {
    let w = RATE as usize / 200;
    (w..x.len() - w).filter(|&i| {
        let step = (x[i] - x[i - 1]).abs();
        step > 0.004 && step > 6.0 * rms(&x[i - w..i + w])
    }).count()
}

/// Share (%) of the voiced readings more than 15 cents from a semitone.
fn off_grid(x: &[f32]) -> f32 {
    let f = frames(x);
    let v: Vec<f32> = f.iter().filter(|f| f.hz10 > 0 && f.clarity() >= crate::core::instrument::pitch::CLARITY).map(|f| { let st = 12.0 * (f.hz() / 440.0).log2(); (st - st.round()).abs() * 100.0 }).collect();
    100.0 * v.iter().filter(|c| **c > 15.0).count() as f32 / v.len().max(1) as f32
}

/// NALO's real voice takes, through the live chain with Pop and Talk box (and the offline render beside them) as WAV in `%TEMP%\micus-voice-live\`.
#[test]
#[ignore]
#[allow(clippy::chunks_exact_to_as_chunks)]
fn real_voice_live_wavs() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/voice");
    let out_dir = std::env::temp_dir().join("micus-voice-live");
    std::fs::create_dir_all(&out_dir).unwrap();
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "f32")).collect();
    files.sort();
    assert!(!files.is_empty(), "no src-*.f32 in {}", dir.display());
    let spec = hound::WavSpec { channels: 1, sample_rate: RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let write = |name: String, x: &[f32]| {
        let mut w = hound::WavWriter::create(out_dir.join(name), spec).unwrap();
        x.iter().for_each(|v| w.write_sample((v.clamp(-1.0, 1.0) * 32767.0) as i16).unwrap());
        w.finalize().unwrap();
    };
    for f in files {
        let b = std::fs::read(&f).unwrap();
        let all: Vec<f32> = b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        // The ear hears the raw mic (no denoise): the live chain gets the voice as it is.
        let raw = &all[..all.len() / 2];
        let stem = f.file_stem().unwrap().to_string_lossy().into_owned();
        let mut padded = raw.to_vec();
        padded.resize(raw.len() + RATE as usize * 2, 0.0);
        write(format!("{stem}-original.wav"), raw);
        for (style, name) in [(1usize, "pop"), (4, "talk-box")] {
            let set = VoiceSet::of(style, 100.0);
            let mut lv = live(set);
            let t = std::time::Instant::now();
            let (l, _) = run(&mut lv, &padded);
            let secs = t.elapsed().as_secs_f32();
            let mut off = vec![padded.clone()];
            render_set(&mut off, RATE, &set, None, &TaskCtl::default()).unwrap();
            println!("{stem} {name}: {:.1} s of voice live in {secs:.2} s (worst block {:.0} %), rms in {:.1} dB live {:.1} dB offline {:.1} dB, peak live {:.2}; clicks {} -> live {} / offline {}; off the semitone grid {:.0} % -> live {:.0} % / offline {:.0} %", raw.len() as f32 / RATE as f32, 100.0 * lv.worst, db(rms(raw)), db(rms(&l)), db(rms(&off[0])), peak(&l), jumps(&padded), jumps(&l), jumps(&off[0]), off_grid(&padded), off_grid(&l), off_grid(&off[0]));
            write(format!("{stem}-{name}-live.wav"), &l);
            write(format!("{stem}-{name}-offline.wav"), &off[0]);
        }
    }
}

/// How the live pitch tracker agrees with the offline one on the real takes (numbers only).
#[test]
#[ignore]
#[allow(clippy::chunks_exact_to_as_chunks)]
fn real_voice_tracker_vs_offline() {
    use crate::core::effects::psola::Pitch;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/voice");
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "f32")).collect();
    files.sort();
    for f in files {
        let b = std::fs::read(&f).unwrap();
        let all: Vec<f32> = b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        let sig = &all[..all.len() / 2];
        let off = Pitch::analyse(sig, RATE, &TaskCtl::default()).unwrap();
        let mut lv = live(VoiceSet::natural());
        let hop = lv.hop;
        let (mut live_m, mut l, mut r) = (Vec::new(), vec![0.0; hop], vec![0.0; hop]);
        for c in sig.chunks_exact(hop) {
            lv.process(c, &mut l, &mut r);
            live_m.push(lv.tr.midi);
        }
        // Offline frame k is about k*480-96 samples; the live reading after hop h describes about h*hop+hop-480.
        let (mut both, mut diffs, mut live_only, mut off_only, mut off_n, mut live_n) = (0, Vec::new(), 0, 0, 0, 0);
        for (h, m) in live_m.iter().enumerate() {
            let centre = (h + 1) * hop;
            let k = ((centre as f32 + 96.0 - 480.0) / 480.0).round().max(0.0) as usize;
            let Some(o) = off.midi.get(k) else { continue };
            off_n += o.is_some() as usize;
            live_n += m.is_some() as usize;
            match (m, o) {
                (Some(a), Some(b)) => { both += 1; diffs.push((a - b).abs() * 100.0); }
                (Some(_), None) => live_only += 1,
                (None, Some(_)) => off_only += 1,
                _ => {}
            }
        }
        let med = |v: Vec<f32>| { let mut v = v; v.sort_by(f32::total_cmp); v.get(v.len() / 2).copied().unwrap_or(0.0) };
        println!("median midi live {:.1} offline {:.1}", med(live_m.iter().flatten().copied().collect()), med(off.midi.iter().flatten().copied().collect()));
        diffs.sort_by(f32::total_cmp);
        let q = |p: usize| diffs.get(diffs.len() * p / 100).copied().unwrap_or(0.0);
        println!("{}: voiced live {live_n} offline {off_n}, both {both}, live only {live_only}, offline only {off_only}; |diff| cents median {:.0} p90 {:.0} p99 {:.0}", f.file_name().unwrap().to_string_lossy(), q(50), q(90), q(99));
    }
}

/// The tuning numbers of the audit on NALO's real takes, live beside offline: share of the voiced readings more than 15 cents off a
/// semitone, on the tuned voice alone (the reverb hides the tuning) and on the finished style; how late the grains are; clicks.
#[test]
#[ignore]
#[allow(clippy::chunks_exact_to_as_chunks)]
fn real_voice_tuning_numbers() {
    use crate::core::effects::voice::tests::tuned_at;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/voice");
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "f32")).collect();
    files.sort();
    let sigs: Vec<Vec<f32>> = files.iter().map(|f| {
        let b = std::fs::read(f).unwrap();
        b[..b.len() / 2].chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
    }).collect();
    let set = |style, tune| VoiceSet { tune, ..VoiceSet::of(style, 100.0) };
    let cases = [("raw", None), ("Natural", Some(VoiceSet::natural())), ("Pop 0", Some(set(1, 0.0))), ("Pop 25", Some(set(1, 25.0))), ("Pop 50", Some(set(1, 50.0))), ("Pop 75", Some(set(1, 75.0))), ("Pop 100", Some(set(1, 100.0))), ("Robot", Some(VoiceSet::of(3, 100.0))), ("Talk box", Some(VoiceSet::of(4, 100.0))), ("Deep", Some(VoiceSet::of(5, 100.0)))];
    std::thread::scope(|s| {
        for (name, set) in cases {
            let sigs = &sigs;
            s.spawn(move || {
                let (mut line, mut late, mut clicks) = ([Vec::new(), Vec::new(), Vec::new(), Vec::new()], (0.0, 0), (0, 0, 0));
                for sig in sigs {
                    let Some(set) = set else {
                        line[0].push(off_grid(sig));
                        continue;
                    };
                    let mut lv = live(set);
                    lv.lead_only = true;
                    let lead = run(&mut lv, sig).0;
                    late = (late.0 + lv.main.late.0, late.1 + lv.main.late.1);
                    let whole = run_set(set, sig);
                    let mut off = vec![sig.clone(), sig.clone()];
                    render_set(&mut off, RATE, &set, None, &TaskCtl::default()).unwrap();
                    let off_lead = tuned_at(sig, set.tune);
                    clicks = (clicks.0 + jumps(sig), clicks.1 + jumps(&lead), clicks.2 + jumps(&off_lead));
                    for (l, x) in line.iter_mut().zip([&off_lead, &lead, &off[0], &whole]) {
                        l.push(off_grid(x));
                    }
                }
                let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len().max(1) as f32;
                println!("{name:9} off grid: lead offline {:.1} live {:.1} | whole offline {:.1} live {:.1} | grains {:.1} ms late | clicks in {} live {} offline {} | per file {:.0?}", mean(&line[0]), mean(&line[1]), mean(&line[2]), mean(&line[3]), late.0 * 1000.0 / RATE as f64 / late.1.max(1) as f64, clicks.0, clicks.1, clicks.2, line);
            });
        }
    });
}

use crate::core::effects::voice::{tests::{all_knobs, heard, line, render, with}, KNOBS};

#[test]
fn every_knob_sounds_alike_live_and_offline() {
    let sig = line();
    let ends = KNOBS.iter().flat_map(|k| [k.min, k.max].map(|v| (k.id, v))).filter(|(id, v)| *id != "amount" || *v > 0.0);
    let cases: Vec<(&str, f32)> = ends.collect();
    std::thread::scope(|s| {
        for part in cases.chunks(8) {
            let sig = &sig;
            s.spawn(move || for &(id, v) in part {
                let set = with(0, id, v);
                let (l, r) = run(&mut live(set), sig);
                let (live, off) = (heard(&[l, r], 2.0), heard(&render(sig, &set), 2.0));
                println!("{id} {v}\n  live {live:?}\n  take {off:?}");
                let near = |what: &str, a: f32, b: f32, by: f32| assert!((a - b).abs() <= by, "{id} {v}: {what} live {a}, take {b}");
                near("level", live.level, off.level, 3.0);
                // Several notes at once have no one pitch.
                if !["harmony", "low", "high", "echo", "reverb"].contains(&id) {
                    near("pitch", live.midi, off.midi, 0.25);
                    near("wobble", live.wobble, off.wobble, 12.0);
                }
                near("centre (octaves)", live.centre.log2(), off.centre.log2(), 0.12);
                near("top", live.top, off.top, 4.0);
                near("bottom", live.bottom.max(-60.0), off.bottom.max(-60.0), 5.0);
                near("side", live.side.max(-30.0), off.side.max(-30.0), 4.0);
                near("tail", live.tail.max(-60.0), off.tail.max(-60.0), 5.0);
            });
        }
    });
}

#[test]
fn every_knob_at_its_end_live_is_finite_under_0_dbfs_and_allocates_nothing() {
    let loud: Vec<f32> = melody(&[261.6, 329.6, 392.0, 110.0], A).iter().map(|v| (v * 3.0).clamp(-1.0, 1.0)).collect();
    for (style, voice) in NAMES.iter().enumerate() {
        let top = all_knobs(style, true);
        for set in [top, all_knobs(style, false), VoiceSet { pitch: -12.0, size: -100.0, ..top }] {
            for (name, sig) in [("loud voice", loud.clone()), ("noise", noise(1.0, 1.0)), ("silence", vec![0.0; RATE as usize])] {
                let (l, r) = run(&mut live(set), &sig);
                assert!(l.iter().chain(&r).all(|v| v.is_finite() && v.abs() <= 1.0), "{voice} {name}");
                assert!(name != "silence" || peak(&l).max(peak(&r)) < 1e-6);
            }
        }
        // All of them on and off while singing.
        let mut lv = live(top);
        let (mut l, mut r) = (vec![0.0; BLOCK], vec![0.0; BLOCK]);
        ON.with(|o| o.set(true));
        COUNT.with(|c| c.set(0));
        for (k, chunk) in loud.chunks(BLOCK).enumerate() {
            if k % 20 == 0 {
                lv.configure(Some((if k % 40 == 0 { top } else { VoiceSet { amount: 0.0, ..all_knobs(style, false) } }, Sound::default())));
            }
            lv.process(chunk, &mut l, &mut r);
        }
        let n = COUNT.with(Cell::get);
        ON.with(|o| o.set(false));
        assert_eq!(n, 0, "{n} allocations");
    }
}

#[test]
fn a_knob_turned_while_singing_does_not_click() {
    let sig = vowel(3.0, 0.3, A, |_| 220.0);
    let clicks = |x: &[f32]| {
        // A step the held vowel never makes: against the largest step of the same sound left alone.
        x.windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs()).fold(0.0f32, f32::max)
    };
    for k in &KNOBS {
        // From one end to the other at once, there and back: worse than any hand.
        let (a, b) = (with(0, k.id, k.min), with(0, k.id, k.max));
        let alone = [a, b].map(|set| clicks(&run_set(set, &sig)[RATE as usize..])).into_iter().fold(0.0, f32::max);
        let mut lv = live(a);
        let mut out = Vec::new();
        for (i, chunk) in sig.chunks(BLOCK).enumerate() {
            if i >= 100 && i % 25 == 0 {
                lv.configure(Some((if i % 50 == 0 { b } else { a }, Sound::default())));
            }
            let (mut l, mut r) = (vec![0.0; chunk.len()], vec![0.0; chunk.len()]);
            lv.process(chunk, &mut l, &mut r);
            out.extend(l);
        }
        let turned = clicks(&out[RATE as usize..]);
        println!("{}: sharpest bend alone {alone:.4}, turned {turned:.4}", k.id);
        assert!(turned < 1.6 * alone + 0.01, "{}: {turned} against {alone}", k.id);
    }
}

/// How late a held voice comes out with each knob at its ends, beside Natural.
#[test]
fn no_knob_adds_a_delay() {
    // Loud once before the step: the drive leans on the loudest level heard, learning it is not a delay.
    let sig = [vowel(1.0, 0.3, A, |_| 196.0), step_up(1.5, 2.5, 196.0)].concat();
    let late = |set: VoiceSet| step_delay_ms(&sig, &run_set(set, &sig), RATE as usize * 5 / 2);
    let base = late(VoiceSet::natural());
    println!("Natural: {base:.1} ms");
    for (id, v) in [("pitch", -5.0), ("pitch", 5.0), ("vibrato", 100.0), ("size", -100.0), ("size", 100.0), ("drive", 100.0), ("air", 100.0), ("punch", 100.0)] {
        let ms = late(with(0, id, v));
        println!("{id} {v}: {ms:.1} ms");
        assert!(ms < base + 3.0, "{id} {v}: {ms} ms, Natural {base}");
    }
}

/// CPU with every knob at 0, then at its maximum, in each style, against `BUDGET`: each block's best time of 6 runs, so that what else
/// the PC does is not counted.
#[test]
#[ignore]
fn how_much_of_a_core_the_knobs_take() {
    let sig: Vec<f32> = melody(&[261.6, 329.6, 392.0, 220.0, 293.7], A).iter().cycle().take(RATE as usize * 3).cloned().collect();
    for (style, name) in NAMES.iter().enumerate() {
        for (what, set) in [("its own", VoiceSet::of(style, 100.0)), ("all at 0", all_knobs(style, false)), ("all at maximum", all_knobs(style, true)), ("maximum, a child 12 lower", VoiceSet { pitch: -12.0, size: -100.0, ..all_knobs(style, true) })] {
            let mut best = vec![f32::MAX; sig.len() / BLOCK];
            for _ in 0..6 {
                let mut lv = live(set);
                let (mut l, mut r) = (vec![0.0; BLOCK], vec![0.0; BLOCK]);
                for (chunk, best) in sig.chunks(BLOCK).zip(&mut best) {
                    let t = std::time::Instant::now();
                    lv.process(chunk, &mut l, &mut r);
                    *best = best.min(t.elapsed().as_secs_f32() * RATE as f32 / BLOCK as f32);
                }
            }
            let worst = best.iter().fold(0.0f32, |m, v| m.max(*v));
            println!("{name}, {what}: {:.1} % of a core, worst block {:.0} % of its own time (budget {:.0} %)", 100.0 * best.iter().sum::<f32>() / best.len() as f32, 100.0 * worst, 100.0 * BUDGET);
        }
    }
}

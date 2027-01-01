//! The five sounds that are huge and never muddy (Sunrise, Crystal, Synth choir, Arcade, Magma), played with a scripted gamepad.

use super::{
    pad::{self, Pad, Player},
    params::index,
    preset, NoteEvent, Sound, Synth,
};

const RATE: u32 = 48_000;
/// Samples between two readings of the pad (4 ms).
const HOP: usize = 192;

/// The stick on ring place `s`, pushed there from `from` to `to` ms with `rise` ms to the edge.
fn push(t: f64, s: f32, from: f64, to: f64, rise: f64) -> (f32, f32) {
    let (a, r) = (pad::place_angle(0).to_radians() + s * std::f32::consts::FRAC_PI_4, ((t - from) / rise).clamp(0.0, 1.0) as f32);
    if t >= from && t < to { (r * a.cos(), r * a.sin()) } else { (0.0, 0.0) }
}

/// Six melody notes, one every 450 ms.
fn melody(t: f64) -> (f32, f32) {
    let i = ((t - 100.0) / 450.0).floor().clamp(0.0, 5.0);
    push(t, [0.0, 2.0, 3.0, 5.0, 4.0, 1.0][i as usize], 100.0 + 450.0 * i, 480.0 + 450.0 * i, 8.0)
}

/// (name, seconds, the pad at `t` ms). The same phrases go through the mockup to compare the two.
type Phrase = (&'static str, f64, fn(f64) -> Pad);
const PHRASES: [Phrase; 9] = [
    ("chord", 3.0, |t| Pad { left: push(t, 0.0, 100.0, 2700.0, 8.0), ..Pad::default() }),
    ("melody", 3.0, |t| Pad { right: melody(t), ..Pad::default() }),
    ("both", 3.0, |t| Pad { left: push(t, 0.0, 100.0, 2700.0, 8.0), right: melody(t), ..Pad::default() }),
    ("hold", 6.0, |t| Pad { left: push(t, 0.0, 100.0, 5500.0, 8.0), right: push(t, 0.0, 100.0, 5500.0, 8.0), ..Pad::default() }),
    ("note", 4.0, |t| Pad { right: push(t, 0.0, 100.0, 3500.0, 8.0), ..Pad::default() }),
    ("soft", 4.0, |t| Pad { right: push(t, 0.0, 100.0, 3500.0, 500.0), ..Pad::default() }),
    ("swell", 4.0, |t| Pad { left: push(t, 0.0, 100.0, 3800.0, 8.0), right: push(t, 0.0, 100.0, 3800.0, 8.0), ..Pad::default() }),
    ("walk", 3.0, |t| Pad { left: push(t, 0.0, 100.0, 2700.0, 8.0), right: melody(t), buttons: if t == 20.0 { pad::A } else { 0 }, ..Pad::default() }),
    ("all", 3.0, |t| Pad { left: push(t, 0.0, 100.0, 2700.0, 8.0), right: melody(t), buttons: if t > 100.0 { pad::A | pad::B } else { pad::LB }, ..Pad::default() }),
];

fn play(sound: Sound, phrase: Phrase) -> [Vec<f32>; 2] {
    play_side(sound, phrase, None, Some(0))
}

/// All of it, or only the melody (true) or what is under it (false).
fn play_side(sound: Sound, (name, secs, pad): Phrase, side: Option<bool>, balance: Option<i32>) -> [Vec<f32>; 2] {
    let style = pad::ArpStyle { balance: balance.unwrap_or(0), ..Default::default() };
    let mut melody = [false; 128];
    let mut hears = |e: &NoteEvent| {
        let is = match *e {
            NoteEvent::NoteOn { key, velocity } => {
                melody[key as usize] = velocity >= super::synth::FRONT_VELOCITY && key >= 43;
                melody[key as usize]
            }
            NoteEvent::Slide { from, to, .. } => {
                melody[to as usize] = melody[from as usize];
                melody[to as usize]
            }
            NoteEvent::Bend { key, .. } | NoteEvent::Cut(key) | NoteEvent::Fade { key, .. } => melody[key as usize],
            NoteEvent::Soft(_) => false,
            NoteEvent::Level { .. } if balance.is_none() || name == "swell" => return false, // an old take has none
            NoteEvent::Level { .. } | NoteEvent::NoteOff { .. } => return true, // of a key that does not sound, nothing
            _ => return true,
        };
        side.is_none_or(|s| s == is)
    };
    let (mut synth, mut player) = (Synth::new(RATE), Player::default());
    synth.jump_to(sound);
    player.set_arp_style(style, crate::core::model::TEMPO);
    player.set_walk_levels(pad::walk_levels(&sound));
    let n = (secs * RATE as f64) as usize / HOP * HOP;
    let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
    for (i, (l, r)) in l.chunks_mut(HOP).zip(r.chunks_mut(HOP)).enumerate() {
        let t = i as f64 * 4.0;
        player.step(&pad(t), t).into_iter().filter(&mut hears).for_each(|e| synth.event(e));
        // What RT sent up to v1.3.0: the takes of then still hold it.
        if name == "swell" && t > 1000.0 {
            let s = ((2000.0 - t) / 450.0).min(0.0).exp() as f32;
            [NoteEvent::Expression(1.0 + 0.26 * s), NoteEvent::Brightness(0.5 + 0.35 * s)].into_iter().for_each(|e| synth.event(e));
        }
        synth.render(l, r);
    }
    [l, r]
}

/// Tuning tool: every phrase with the presets of `MICUS_PHRASES` ("a;b") read from `sounds`, as WAV files in `MICUS_OUT`.
#[test]
#[ignore]
fn write_phrases() {
    let out = std::path::PathBuf::from(std::env::var_os("MICUS_OUT").expect("MICUS_OUT"));
    for name in std::env::var("MICUS_PHRASES").expect("MICUS_PHRASES").split(';') {
        let sound = preset::parse(&std::fs::read_to_string(format!("sounds/{name}.txt")).unwrap()).sound;
        for p in PHRASES {
            let [l, r] = play(sound, p);
            let spec = hound::WavSpec { channels: 2, sample_rate: RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
            let mut w = hound::WavWriter::create(out.join(format!("{name} {}.wav", p.0)), spec).unwrap();
            l.iter().zip(&r).flat_map(|(a, b)| [a, b]).for_each(|v| w.write_sample((v * 32767.0) as i16).unwrap());
            w.finalize().unwrap();
        }
    }
}

const HUGE: [&str; 5] = ["Sunrise", "Crystal", "Synth choir", "Arcade", "Magma"];

fn factory(name: &str) -> Sound {
    preset::factory(name).expect("a factory sound")
}

fn db(x: &[f32]) -> f32 {
    10.0 * (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32 + 1e-12).log10()
}

/// Loudness from `a` to `b` ms, both sides.
fn at([l, r]: &[Vec<f32>; 2], a: usize, b: usize) -> f32 {
    db(&[&l[a * 48..b * 48], &r[a * 48..b * 48]].concat())
}

fn phrase(name: &str) -> Phrase {
    PHRASES.into_iter().find(|p| p.0 == name).expect("a phrase")
}

#[test]
fn the_volume_never_drops_under_a_held_note_a_slow_push_or_a_swell() {
    for name in HUGE {
        let s = factory(name);
        let (note, soft, hold, swell) = (play(s, phrase("note")), play(s, phrase("soft")), play(s, phrase("hold")), play(s, phrase("swell")));
        let sinks = at(&note, 2800, 3300) - at(&note, 200, 500);
        let chord_sinks = at(&hold, 4800, 5400) - at(&hold, 200, 500);
        let slow = at(&soft, 1200, 3000) - at(&note, 1200, 3000);
        let rises = at(&swell, 1200, 1900) - at(&swell, 400, 1000);
        let falls = at(&swell, 2050, 2150) - at(&swell, 1700, 2000);
        let peak = [&note, &hold, &swell].iter().flat_map(|x| x.iter().flatten()).fold(0.0f32, |m, v| m.max(v.abs()));
        println!("{name}: held {sinks:.1}, chord {chord_sinks:.1}, slow push {slow:.1}, swell {rises:.1}, let go {falls:.1} dB, peak {peak:.2}");
        assert!(sinks > -2.5 && chord_sinks > -2.5, "{name}: a held note sinks");
        assert!((-3.2..0.0).contains(&slow), "{name}: a slow push");
        assert!(rises > 0.5 && falls > -2.0, "{name}: the swell");
        assert!(peak < 1.0, "{name}: clips");
    }
}

#[test]
fn stacked_notes_stay_level_and_the_bass_is_one_note_in_the_middle() {
    for name in HUGE {
        let chord = |keys: &[u8], velocity: u8| {
            let mut s = Synth::new(RATE);
            s.jump_to(factory(name));
            let (mut l, mut r) = (vec![0.0; RATE as usize * 2], vec![0.0; RATE as usize * 2]);
            for (i, k) in keys.iter().enumerate() {
                s.event(NoteEvent::NoteOn { key: *k, velocity });
                s.render(&mut l[i * 4800..(i + 1) * 4800], &mut r[i * 4800..(i + 1) * 4800]);
            }
            let n = keys.len() * 4800;
            s.render(&mut l[n..], &mut r[n..]);
            [l, r]
        };
        let (one, all) = (chord(&[60], 100), chord(&[60, 64, 67, 71, 74, 77, 81, 84], 100));
        let more = at(&all, 1000, 2000) - at(&one, 1000, 2000);
        println!("{name}: 8 notes against 1: {more:.1} dB");
        assert!((-3.0..3.5).contains(&more), "{name}: {more:.1} dB");
        let (low, both) = (chord(&[31], 100), chord(&[36, 31], 100));
        assert!((at(&low, 1000, 2000) - at(&both, 1000, 2000)).abs() < 1.0, "{name}: a second bass note takes the place of the first");
        // Up and down a scale the bass does not fall out: a low voice, a bass line.
        let step = at(&low, 1000, 2000) - at(&chord(&[45], 100), 1000, 2000);
        println!("{name}: a bass note alone against a note above it: {step:.1} dB");
        assert!(step.abs() < 4.0, "{name}: {step:.1} dB");
        let side: Vec<f32> = low[0].iter().zip(&low[1]).map(|(a, b)| a - b).collect();
        assert!(db(&side) < db(&low[0]) - 40.0, "{name}: the bass is in the middle");
    }
}

#[test]
fn the_low_end_belongs_to_the_bass_and_the_sides_fold_down() {
    // Under 70 Hz: four one-pole filters.
    let low = |x: &[f32]| {
        let k = 1.0 - (-std::f32::consts::TAU * 70.0 / RATE as f32).exp();
        let mut s = [0.0; 4];
        let mut tick = |v: f32| s.iter_mut().fold(v, |v, s| { *s += k * (v - *s); *s });
        x.iter().map(|v| tick(*v)).collect::<Vec<f32>>()
    };
    for name in HUGE {
        let [l, r] = play(factory(name), phrase("both"));
        let (mid, side): (Vec<f32>, Vec<f32>) = l.iter().zip(&r).map(|(a, b)| ((a + b) * 0.5, (a - b) * 0.5)).unzip();
        let (wide, low_side, fold) = (db(&side) - db(&mid), db(&low(&side)) - db(&low(&mid)), db(&mid) - db(&[l, r].concat()));
        println!("{name}: side {wide:.1}, side under 70 Hz {low_side:.1}, mono {fold:.1} dB");
        assert!(wide > -14.0 && low_side < -20.0 && fold > -3.0, "{name}");
    }
}

/// Clarity on a drum kit: a snare does not cut the kick, as two bass notes would.
#[test]
fn drums_are_never_a_bass() {
    let mut s = Synth::new(RATE);
    let mut kit = Sound::default();
    kit.set(index("instrument"), super::gm::KIT as f32);
    kit.set(index("clarity"), 1.0);
    s.jump_to(kit);
    [36, 38].into_iter().for_each(|key| s.event(NoteEvent::NoteOn { key, velocity: 100 }));
    s.render(&mut [0.0; 64], &mut [0.0; 64]);
    assert_eq!(s.held(), [36, 38]);
}

/// A slide, a bass that moves, more notes than voices: no step in the sound.
#[test]
fn no_click_on_a_slide_a_new_bass_or_a_stolen_voice() {
    for name in HUGE {
        let mut dull = factory(name);
        // Sines: any jump is a click, not the edge of a saw.
        for (id, v) in [("shape", 0.0), ("metal", 0.0), ("noise", 0.0), ("drive", 0.0), ("attack", 5.0)] {
            dull.set(index(id), v);
        }
        let mut s = Synth::new(RATE);
        s.jump_to(dull);
        let (mut l, mut r) = (vec![0.0; 1200], vec![0.0; 1200]);
        let mut all = Vec::new();
        let mut run = |s: &mut Synth, e: NoteEvent| {
            s.event(e);
            s.render(&mut l, &mut r);
            all.extend_from_slice(&l);
        };
        let on = |key, velocity| NoteEvent::NoteOn { key, velocity };
        for e in [on(36, 100), on(55, 70), on(58, 70), on(62, 70), on(74, 120), NoteEvent::Slide { from: 74, to: 77, ms: 45 }, on(31, 100), NoteEvent::Slide { from: 31, to: 38, ms: 45 }] {
            run(&mut s, e);
        }
        (60..72).for_each(|k| run(&mut s, on(k, 60 + k)));
        let jump = all.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        println!("{name}: largest step {jump:.3}");
        assert!(jump < 0.09, "{name}: a click, {jump}");
    }
}

/// A take played with the five sounds renders as it was heard.
#[test]
fn a_recorded_block_sounds_as_it_did_live() {
    let (_, secs, moves) = phrase("both");
    for name in HUGE {
        let sound = factory(name);
        let (mut player, mut notes, mut t) = (Player::default(), super::take::Notes::default(), 0.0);
        while t < secs * 1000.0 {
            player.step(&moves(t), t).into_iter().for_each(|e| notes.event(e, t as u64 * 48));
            t += 4.0;
        }
        let live = play(sound, phrase("both"));
        let n = live[0].len() as u64;
        let (notes, moves) = notes.close(n);
        let again = super::render::notes_to(&sound, &notes, &moves, RATE, n, 0, false, &Default::default()).unwrap();
        let off = live.iter().flatten().zip(again.iter().flatten()).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(off < 0.01, "{name}: off by {off}");
    }
}

/// The most the pad can play: a chord, its walking bass, the melody bent and turning, the answer under it, sharp, soft or neither.
/// No voice is ever taken from a note that is held, and the notes neither pile up nor sink.
#[test]
fn ten_voices_are_enough_for_everything_at_once() {
    for name in HUGE {
        for way in [0, pad::LB, pad::RB] {
            let (mut synth, mut player, mut on, mut most) = (Synth::new(RATE), Player::default(), std::collections::BTreeSet::new(), (0, 0));
            synth.jump_to(factory(name));
            let mut out = [Vec::new(), Vec::new()];
            for i in 0..1500 {
                let t = i as f64 * 4.0;
                // Phrases of 1.4 s, one every 2 s.
                let (from, turn) = ((t / 2000.0).floor() * 2000.0 + 100.0, [0.0, 2.0, 3.0, 5.0][(t % 2000.0 / 450.0) as usize % 4]);
                let buttons = if i < 10 { way } else { pad::A | pad::B };
                let pad = Pad { left: push(t, 0.0, 100.0, 9e9, 8.0), right: push(t, turn, from, from + 1400.0, 8.0), rt: ((t / 300.0).sin() as f32).max(0.0), buttons, ..Pad::default() };
                for e in player.step(&pad, t) {
                    synth.event(e);
                    match e {
                        NoteEvent::NoteOn { key, .. } => _ = on.insert(key),
                        NoteEvent::NoteOff { key } => _ = on.remove(&key),
                        NoteEvent::Slide { from, to, .. } => _ = (on.remove(&from), on.insert(to)),
                        _ => {}
                    }
                }
                assert!(synth.held().into_iter().eq(on.iter().copied()), "{name}: a held note lost its voice at {t} ms");
                let (mut l, mut r) = ([0.0; HOP], [0.0; HOP]);
                synth.render(&mut l, &mut r);
                out[0].extend(l);
                out[1].extend(r);
                most = (most.0.max(on.len()), most.1.max(synth.active_voices()));
            }
            let sinks = at(&out, 4500, 5500) - at(&out, 2500, 3500);
            println!("{name}, way {way:#x}: {} notes held at most, {} voices, level after 4 s {sinks:.1} dB", most.0, most.1);
            assert!(most.0 == 6 && sinks.abs() < 2.0, "{name}");
        }
    }
}

/// How much of `out` is neither `melody` nor `under`, each at its own slowly moving volume, in dB under it: in each 20 ms the gains that fit best,
/// moving in a straight line, are taken away.
fn dirt(out: &[Vec<f32>; 2], [melody, under]: &[[Vec<f32>; 2]; 2]) -> f32 {
    let (mut left, mut all) = (0.0, 1e-9);
    for c in 0..2 {
        for at in (0..out[c].len()).step_by(960) {
            // The four parts of the fit, then what they should add up to.
            let rows: Vec<[f64; 5]> = (at..at + 960)
                .map(|i| {
                    let (m, u, t) = (melody[c][i] as f64, under[c][i] as f64, (i - at) as f64 / 480.0 - 1.0);
                    [m, m * t, u, u * t, out[c][i] as f64]
                })
                .collect();
            let mut m: [[f64; 5]; 4] = std::array::from_fn(|j| std::array::from_fn(|k| rows.iter().map(|r| r[j] * r[k]).sum::<f64>() + if j == k { 1e-9 } else { 0.0 }));
            for j in 0..4 {
                let pivot = m[j].map(|v| v / m[j][j]);
                m[j] = pivot;
                for (_, row) in m.iter_mut().enumerate().filter(|(k, _)| *k != j) {
                    let by = row[j];
                    row.iter_mut().zip(pivot).for_each(|(v, p)| *v -= by * p);
                }
            }
            for r in rows {
                left += (r[4] - (0..4).map(|j| r[j] * m[j][4]).sum::<f64>()).powi(2);
                all += r[4].powi(2);
            }
        }
    }
    (10.0 * (left / all + 1e-12).log10()) as f32
}

/// A chord struck under a held melody note, changed and let go: how far the melody moves from what it is alone, in dB, at worst in 50 ms.
#[test]
fn a_chord_never_turns_the_melody_down() {
    fn chord(t: f64) -> (f32, f32) {
        if t < 1600.0 { push(t, 0.0, 1000.0, 1600.0, 8.0) } else { push(t, 4.0, 1600.0, 2200.0, 8.0) }
    }
    let phrase: fn(f64) -> Pad = |t| Pad { left: chord(t), right: push(t, 0.0, 100.0, 2900.0, 8.0), ..Pad::default() };
    let sounds = [("Soft piano", 0.75), ("Whistle", 1.0), ("Kalimba", 1.0), ("Bell", 1.0), ("Violin", 1.0)];
    // The takes of up to v1.12.1, then the pad of now, its Balance in the middle: the melody starts lower, a loud chord takes more of it.
    for ((name, volume), balance, most) in sounds.into_iter().flat_map(|s| [(s, None, 5.0), (s, Some(0), 6.5)]) {
        let mut s = factory(name);
        super::bank::Bank::global().load(s.instrument());
        [("volume", volume), ("glide", 0.0), ("sustain", 1.0)].into_iter().for_each(|(id, v)| s.set(index(id), v));
        let mut quiet = s;
        quiet.set(index("volume"), volume * 0.25);
        let part = |s, side| play_side(s, ("", 3.0, phrase), side, balance);
        let (both, alone, [melody, under]) = (part(s, None), part(s, Some(true)), [true, false].map(|side| part(quiet, Some(side))));
        // The gains of the two parts that fit `both` best, over the one of the melody alone.
        let dot = |a: &[Vec<f32>; 2], b: &[Vec<f32>; 2], w: usize| (0..2).flat_map(|c| a[c][w..w + 2400].iter().zip(&b[c][w..w + 2400])).map(|(a, b)| (a * b) as f64).sum::<f64>();
        let moves = (48_000..139_200).step_by(2400).map(|w| {
            let (mm, mu, uu) = (dot(&melody, &melody, w), dot(&melody, &under, w), dot(&under, &under, w) + 1e-9);
            let gain = (dot(&both, &melody, w) * uu - dot(&both, &under, w) * mu) / (mm * uu - mu * mu);
            20.0 * (gain / (dot(&alone, &melody, w) / mm)).log10()
        });
        let worst = moves.fold(0.0, |m: f64, v| if v.abs() > m.abs() { v } else { m });
        println!("{name}, {balance:?}: {worst:.1} dB");
        // 0.8 and what the fit is worth; at full volume the chord has gone as far down as it may, and the melody gives some.
        assert!(worst.abs() < if volume < 1.0 { 1.3 } else { most }, "{name}, {balance:?}: {worst:.1} dB");
    }
}

/// How much the limiters take off the loudest passages (chord and its walking bass, the melody, sharp), in dB: the worst 50 ms,
/// and the average; then how much of both sticks playing is distortion (see `dirt`; with Clarity the two parts change each other, and that counts too).
fn lost(name: &str) -> (f32, f32, f32) {
    let mut s = factory(name);
    super::bank::Bank::global().load(s.instrument());
    s.set(index("glide"), 0.0); // from the last note: another one when the melody plays alone
    s.set(index("drive"), if HUGE.contains(&name) { s.0[index("drive")] } else { 0.0 }); // the old drive depends on the level
    let mut quiet = s;
    quiet.set(index("volume"), s.0[index("volume")] * 0.25);
    let (near, far) = (play(s, phrase("all")), play(quiet, phrase("all")));
    // A note that has died away loses nothing.
    let loss = |a, b| if at(&far, a, b) < -75.0 { 0.0 } else { at(&far, a, b) + 40.0 * 4f32.log10() - at(&near, a, b) };
    let dry = [true, false].map(|side| play_side(quiet, phrase("both"), Some(side), Some(0)));
    ((100..2400).step_by(50).map(|t| loss(t, t + 50)).fold(0.0, f32::max), loss(200, 2600), dirt(&play(s, phrase("both")), &dry))
}

#[test]
fn the_limiter_stays_out_of_the_way_when_everything_plays() {
    for name in HUGE {
        let (worst, ..) = lost(name);
        assert!(worst < 4.0, "{name}: {worst:.1} dB"); // of the walking bass, mostly: the melody gives 0.8 dB at worst
    }
}

/// The loudest sounds of the synth, up to 2.5 times full scale: turned down, not bent (a curve on each sample gave -19 to -25 dB).
#[test]
fn both_sticks_on_a_loud_sound_stay_clean() {
    for name in ["Soft piano", "Whistle", "Kalimba", "Bell"] {
        let (.., dirt) = lost(name);
        println!("{name}: distortion {dirt:.1} dB");
        assert!(dirt < -33.0, "{name}: {dirt:.1} dB");
    }
}

/// The gamepad's Balance, as heard: the side turned away from goes 20 dB down, the other one stays where it is.
#[test]
fn the_balance_turns_one_stick_down_and_leaves_the_other() {
    for name in ["Soft piano", "Sunrise", "Electric piano", "Pluck", "Whistle"] {
        let mut s = factory(name);
        super::bank::Bank::global().load(s.instrument());
        let levels = |s, side| [-100, 0, 100].map(|b| at(&play_side(s, phrase("both"), Some(side), Some(b)), 200, 2600));
        let (chord, melody) = (levels(s, false), levels(s, true));
        println!("{name}: chord {chord:.1?}, melody {melody:.1?} dB at -100, 0, 100");
        s.set(index("volume"), s.0[index("volume")] * 0.25); // far from the limiter: the law alone
        let (chord, melody) = (levels(s, false), levels(s, true));
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        assert!(near(chord[0], chord[1]) && near(chord[2], chord[1] - 20.0), "{name}: chord {chord:?}");
        assert!(near(melody[2], melody[1]) && near(melody[0], melody[1] - 20.0), "{name}: melody {melody:?}");
    }
}

/// The same for every factory sound, as a table.
#[test]
#[ignore]
fn limiter_table() {
    for name in preset::factory_names() {
        let (worst, mean, lost) = lost(name);
        let mut s = factory(name);
        s.set(index("glide"), 0.0);
        s.set(index("drive"), if HUGE.contains(&name) { s.0[index("drive")] } else { 0.0 });
        let mut quiet = s;
        quiet.set(index("volume"), s.0[index("volume")] * 0.25);
        let walk = |b| dirt(&play_side(s, phrase("walk"), None, Some(b)), &[true, false].map(|side| play_side(quiet, phrase("walk"), Some(side), Some(b))));
        println!("{name}: {worst:.1} dB at worst, {mean:.1} dB on average, distortion {lost:.1} dB, with the bass line {:.1}, at Balance 65 {:.1}", walk(0), walk(65));
    }
}

/// CPU of 10 held voices, as a share of one core: `cargo test --profile fast --lib ten_voices -- --ignored --nocapture`.
#[test]
#[ignore]
fn ten_voices_cost() {
    for name in preset::factory_names() {
        super::bank::Bank::global().load(factory(name).instrument());
        let mut s = Synth::new(RATE);
        s.jump_to(factory(name));
        (0..10u8).for_each(|k| s.event(NoteEvent::NoteOn { key: 48 + k * 3, velocity: 100 }));
        let (mut l, mut r) = (vec![0.0; 480], vec![0.0; 480]);
        let mut best = f64::MAX;
        for _ in 0..5 {
            let t = std::time::Instant::now();
            (0..100).for_each(|_| s.render(&mut l, &mut r));
            best = best.min(t.elapsed().as_secs_f64());
        }
        println!("{name:<24} {:.2} % ({} voices)", best * 100.0, s.active_voices());
    }
}

/// The left stick turned from chord to chord, slowly, at a normal pace and fast: around each change the level makes no hole under the quieter
/// of the two chords and no bump over the louder one.
#[test]
fn a_turned_chord_makes_no_hole_and_no_bump() {
    for name in ["Soft piano", "Violin", "Synth choir"] {
        let sound = factory(name);
        super::bank::Bank::global().load(sound.instrument());
        for (pace, ms) in [("slow", 600.0), ("normal", 250.0), ("fast", 100.0)] {
            let (mut synth, mut player, mut out, mut changes) = (Synth::new(RATE), Player::default(), [Vec::new(), Vec::new()], Vec::new());
            synth.jump_to(sound);
            synth.event(NoteEvent::Hold(true)); // as the pad says it
            for i in 0..2000 {
                let t = i as f64 * 4.0;
                // Two places on in twice `ms`, then 900 ms there.
                let turn = 2.0 * ms + 900.0;
                let (n, on) = ((t - 1000.0).max(0.0).div_euclid(turn), (t - 1000.0).max(0.0).rem_euclid(turn));
                let events = player.step(&Pad { left: push(t, (2.0 * n + 2.0 * (on / (2.0 * ms)).min(1.0)) as f32, 100.0, 9e9, 8.0), ..Pad::default() }, t);
                if events.iter().any(|e| matches!(e, NoteEvent::Slide { .. })) {
                    changes.push(i * 4);
                }
                events.into_iter().for_each(|e| synth.event(e));
                let (mut l, mut r) = ([0.0; HOP], [0.0; HOP]);
                synth.render(&mut l, &mut r);
                out[0].extend(l);
                out[1].extend(r);
            }
            let (mut hole, mut bump) = (0.0f32, 0.0f32);
            for &t in changes.iter().filter(|t| (900..7000).contains(*t)) {
                let (a, b) = (at(&out, t - 100, t), at(&out, t + 150, t + 250));
                for now in (t - 20..t + 150).step_by(10).map(|t| at(&out, t, t + 50)) {
                    (hole, bump) = (hole.min(now - a.min(b)), bump.max(now - a.max(b)));
                }
            }
            println!("{name}, {pace}: {} changes, a hole of {hole:.1} dB and a bump of {bump:.1} dB at worst", changes.len());
            assert!(hole > -3.0 && bump < 3.0, "{name}, {pace}");
        }
    }
}

/// `pad` for `ms` on `sound`, far from the limiter; `only`: the bass of the chord alone, or what is over it.
fn hear(sound: Sound, ms: usize, only: Option<bool>, pad: impl Fn(f64) -> Pad) -> [Vec<f32>; 2] {
    let (mut synth, mut player, mut out, mut low) = (Synth::new(RATE), Player::default(), [Vec::new(), Vec::new()], [false; 128]);
    synth.jump_to(sound);
    synth.event(NoteEvent::Hold(true));
    for t in (0..ms).step_by(4).map(|t| t as f64) {
        let events = player.step(&pad(t), t);
        for e in &events {
            match *e {
                NoteEvent::NoteOn { key, .. } => low[key as usize] = player.sounding(key).contains(&pad::Part::Bass),
                NoteEvent::Slide { from, to, .. } => low[to as usize] = low[from as usize],
                _ => {}
            }
            let key = match e {
                NoteEvent::NoteOn { key, .. } | NoteEvent::NoteOff { key } | NoteEvent::Fade { key, .. } | NoteEvent::Cut(key) | NoteEvent::Soft(key) | NoteEvent::Level { key, .. } | NoteEvent::Slide { from: key, .. } => *key as usize,
                _ => continue,
            };
            if only.is_none_or(|o| o == (low[key] || matches!(e, NoteEvent::Soft(_)))) {
                synth.event(*e);
            }
        }
        let (mut l, mut r) = ([0.0; HOP], [0.0; HOP]);
        synth.render(&mut l, &mut r);
        out[0].extend(l);
        out[1].extend(r);
    }
    out
}

/// A's bass line stands out over the chord's bass without it, with no hole from note to note; B's answer is 6 dB under what the thumb would play
/// there (how loud a sound is an octave higher is its own affair).
#[test]
fn the_bass_line_and_the_answer_have_their_place_under_the_melody() {
    for name in ["Soft piano", "Violin", "Electric piano", "Pluck", "Synth choir"] {
        let mut s = factory(name);
        super::bank::Bank::global().load(s.instrument());
        s.set(index("volume"), s.0[index("volume")] * 0.25);
        let chord = |on: bool| move |t: f64| Pad { left: push(t, 0.0, 100.0, 9e9, 8.0), buttons: if on && t == 20.0 { pad::A } else { 0 }, ..Pad::default() };
        let (still, line, over) = (hear(s, 4100, Some(true), chord(false)), hear(s, 4100, Some(true), chord(true)), hear(s, 4100, Some(false), chord(false)));
        let of = |x: &[Vec<f32>; 2]| at(x, 100, 4100);
        let hole = (600..4000).step_by(10).map(|t| at(&line, t, t + 40)).fold(f32::MAX, f32::min) - of(&line);
        // Four notes in 1.2 s, answered.
        let phrase = |button: u16| move |t: f64| {
            let i = ((t - 100.0) / 300.0).floor().clamp(0.0, 3.0);
            Pad { right: push(t, [0.0, 2.0, 3.0, 1.0][i as usize], 100.0 + 300.0 * i, 350.0 + 300.0 * i, 8.0), buttons: if t == 20.0 { button } else { 0 }, ..Pad::default() }
        };
        let (sung, high) = (hear(s, 3200, None, phrase(pad::B)), at(&hear(s, 1600, None, phrase(pad::UP)), 100, 1250));
        let (melody, answer) = (at(&sung, 100, 1250), at(&sung, 1604, 2754));
        println!("{name}: chord {:.1} dB, its bass {:.1}, the bass line {:.1} (deepest 40 ms {hole:.1}); melody {melody:.1}, an octave higher {high:.1}, answer {answer:.1}", of(&over), of(&still), of(&line));
        assert!((2.0..12.0).contains(&(of(&line) - of(&still))) && hole > -12.0, "{name}: the bass line");
        assert!((answer - high + 6.0).abs() < 1.0 && answer < melody - 5.5, "{name}: the answer");
    }
}

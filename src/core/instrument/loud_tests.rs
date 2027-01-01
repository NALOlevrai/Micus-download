//! Everything at the same level, by numbers: every sound over its notes and its touches, every role of the gamepad, every input, every
//! setting of the sound panel. Loudness as BS.1770 weighs it. The tests hold the synth's sounds in every run; the tables, and the tests of the
//! recorded ones, need the bank: `cargo test --profile fast --lib loud_tests -- --include-ignored --nocapture`.

use super::{
    bank::Bank,
    gm,
    pad::{self, Pad, Part, Player},
    params::{index, Sound, PARAMS},
    preset,
    sounds_tests::{each, factory},
    NoteEvent, Synth,
};

const RATE: usize = 48_000;
/// Frames between two looks.
const HOP: usize = 192;
/// LUFS of a window (`WINDOW` hops: 200 ms), and what counts as silence.
const WINDOW: usize = 50;
const QUIET: f32 = -90.0;

fn db(p: f64) -> f32 {
    (10.0 * (p + 1e-12).log10() - 0.691) as f32
}

/// The mean of levels in dB, by power.
pub(crate) fn mean(x: &[f32]) -> f32 {
    10.0 * (x.iter().map(|v| 10f32.powf(v / 10.0)).sum::<f32>() / x.len().max(1) as f32).log10()
}

/// The weighted power of each `HOP` of a sound as it is played.
#[derive(Default)]
pub(crate) struct Meter {
    state: [[[f64; 2]; 2]; 2],
    hops: Vec<f64>,
    /// What was heard, for `ear`.
    raw: Vec<f32>,
    peak: f32,
    /// The gain of the melody at each hop.
    lead: Vec<f32>,
}

impl Meter {
    pub(crate) fn hear(&mut self, x: [&[f32]; 2]) {
        const STAGES: [([f64; 3], [f64; 2]); 2] = [
            ([1.53512485958697, -2.69169618940638, 1.19839281085285], [-1.69065929318241, 0.73248077421585]),
            ([1.0, -2.0, 1.0], [-1.99004745483398, 0.99007225036621]),
        ];
        let mut sum = 0.0;
        for (x, state) in x.into_iter().zip(&mut self.state) {
            for v in x {
                let mut v = *v as f64;
                for ((b, a), s) in STAGES.iter().zip(state.iter_mut()) {
                    let y = b[0] * v + s[0];
                    *s = [b[1] * v - a[0] * y + s[1], b[2] * v - a[1] * y];
                    v = y;
                }
                sum += v * v;
            }
        }
        self.hops.push(sum / x[0].len() as f64);
        self.peak = x.iter().flat_map(|x| x.iter()).fold(self.peak, |m, v| m.max(v.abs()));
        self.raw.extend(x[0].iter().zip(x[1]).map(|(l, r)| (l + r) * 0.5));
    }

    /// Closer to the ear for low notes than BS.1770: the loudest 170 ms between two times (s), weighted A, then what is over 120 Hz (dB).
    pub(crate) fn ear(&self, from: f32, to: f32) -> [f32; 2] {
        const N: usize = 8192;
        let fft = realfft::RealFftPlanner::<f32>::new().plan_fft_forward(N);
        let (mut x, mut f, mut top) = (fft.make_input_vec(), fft.make_output_vec(), [0.0f64; 2]);
        let end = ((to * RATE as f32) as usize).min(self.raw.len());
        for at in ((from * RATE as f32) as usize..=end.saturating_sub(N)).step_by(N / 4) {
            x.iter_mut().zip(&self.raw[at..]).enumerate().for_each(|(i, (x, v))| *x = v * (0.5 - 0.5 * (i as f32 * std::f32::consts::TAU / N as f32).cos()));
            fft.process(&mut x, &mut f).unwrap();
            let mut sum = [0.0f64; 2];
            for (i, v) in f.iter().enumerate().skip(1) {
                let (hz, p) = (i as f64 * RATE as f64 / N as f64, v.norm_sqr() as f64);
                let q = hz * hz;
                let a = 1.2589 * 12194.0f64.powi(2) * q * q / ((q + 20.6f64.powi(2)) * ((q + 107.7f64.powi(2)) * (q + 737.9f64.powi(2))).sqrt() * (q + 12194.0f64.powi(2)));
                sum = [sum[0] + p * a * a, sum[1] + if hz > 120.0 { p } else { 0.0 }];
            }
            top = [0, 1].map(|i| top[i].max(sum[i]));
        }
        top.map(db)
    }

    /// The loudest 200 ms between two times (s).
    pub(crate) fn top(&self, from: f32, to: f32) -> f32 {
        let at = |s: f32| ((s * RATE as f32) as usize / HOP).min(self.hops.len());
        let part = &self.hops[at(from)..at(to)];
        db(part.windows(WINDOW).step_by(5).map(|w| w.iter().sum::<f64>() / WINDOW as f64).fold(0.0, f64::max))
    }

    pub(crate) fn over(&self, from: f32, to: f32) -> f32 {
        let at = |s: f32| ((s * RATE as f32) as usize / HOP).min(self.hops.len());
        let part = &self.hops[at(from)..at(to)];
        db(part.iter().sum::<f64>() / part.len().max(1) as f64)
    }
}

/// `keys` struck together and held for `secs`: how loud the start is (its loudest 200 ms in the first 1.2 s), and the end of the hold.
fn struck(sound: Sound, keys: &[u8], velocity: u8, hold: bool, secs: f32) -> [f32; 2] {
    let mut s = Synth::new(RATE as u32);
    s.jump_to(sound);
    s.event(NoteEvent::Hold(hold));
    keys.iter().for_each(|&key| s.event(NoteEvent::NoteOn { key, velocity }));
    let (mut m, mut l, mut r) = (Meter::default(), [0.0; HOP], [0.0; HOP]);
    // A slow attack is waited for.
    let slow = (sound.0[index("attack")] / 1000.0 - 0.3).max(0.0);
    let secs = secs + slow;
    for _ in 0..(secs * RATE as f32) as usize / HOP {
        s.render(&mut l, &mut r);
        m.hear([&l, &r]);
    }
    [m.top(0.0, 1.2 + slow), m.over(secs - 0.3, secs)]
}

/// The useful range, and the drum kit's own keys: kick, snare, hats, a tom.
const KEYS: [u8; 5] = [36, 48, 60, 72, 84];
const DRUMS: [u8; 5] = [36, 38, 42, 46, 45];
const CHORD: [u8; 3] = [60, 64, 67];
const TOUCHES: [u8; 3] = [60, 100, 127];

fn keys_of(s: &Sound) -> [u8; 5] {
    if s.instrument() == gm::KIT { DRUMS } else { KEYS }
}

/// The ready-made sounds, then the raw instruments of the bank, by name.
fn ready() -> Vec<(String, Sound)> {
    preset::factory_names().map(|n| (n.to_string(), factory(n))).filter(|(_, s)| s.instrument() == 0 || Bank::global().exists()).collect()
}

fn raw() -> Vec<(String, Sound)> {
    let mut plain = vec![("plain synth".to_string(), Sound::default())];
    if Bank::global().exists() {
        let slots: Vec<u8> = (1..=gm::LAST).collect();
        each(&slots, |s| Bank::global().load(*s));
        plain.extend(slots.iter().map(|&s| {
            let mut x = Sound::default();
            x.pick_instrument(s);
            (format!("{} {}", s, gm::name(s as f32)), x)
        }));
    }
    plain
}

/// The worst and the average of how far values are from their middle.
fn spread(x: &[f32]) -> String {
    let mid = x.iter().sum::<f32>() / x.len() as f32;
    let off = |f: fn(f32, f32) -> f32, z: f32| x.iter().map(|v| (v - mid).abs()).fold(z, f);
    format!("middle {mid:6.1}, worst {:4.1}, average {:4.1}", off(f32::max, 0.0), off(|a, b| a + b, 0.0) / x.len() as f32)
}

/// A sample dropped on a track, recorded at `level` (its peak): a note with overtones that dies away, or a hiss that goes on.
fn dropped(name: &str, level: f32, hiss: bool) -> Sound {
    use super::sample::{pcm_of, SampleRef, Samples};
    let mut rng = 1u32;
    let x: Vec<f32> = (0..RATE * 2).map(|i| {
        let t = i as f32 / RATE as f32;
        rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let note = (1..6).map(|h| (t * 261.63 * h as f32 * std::f32::consts::TAU).sin() / (h * h) as f32).sum::<f32>() * 0.7 * (-2.0 * t).exp();
        level * if hiss { rng as f32 / u32::MAX as f32 * 2.0 - 1.0 } else { note }
    }).collect();
    let id = Samples::global().put(&SampleRef { path: format!("{name}.wav").into(), rate: RATE as u32, channels: 1, start: 0, end: x.len() as u64 }, pcm_of(&[&x], RATE as u32));
    let mut s = Sound::default();
    s.pick_sample(id);
    s
}

fn samples() -> Vec<(String, Sound)> {
    [("quiet sample", 0.02, false), ("loud sample", 0.9, false), ("a hiss", 0.3, true)].map(|(n, l, h)| (n.to_string(), dropped(n, l, h))).into()
}

/// The user's own sounds, as they are (never written).
fn mine() -> Vec<(String, Sound)> {
    let all = preset::scan(&preset::sounds_dir());
    all.presets.iter().filter(|p| p.group == preset::MINE).map(|p| (format!("Mine: {}", p.name), p.sound)).inspect(|(_, s)| {
        super::sample::Samples::global().load(s.sample());
        Bank::global().load(s.instrument());
    }).collect()
}

struct Level {
    name: String,
    /// By key at a normal touch; the chord; middle C by touch; the hold as the pad and the keyboard hold it.
    keys: [f32; 5],
    chord: f32,
    touch: [f32; 3],
    held: [f32; 2],
}

fn sounds() -> Vec<Level> {
    let all = [ready(), raw(), samples(), mine()].concat();
    each(&all, |(name, s)| {
        let keys = keys_of(s);
        Level { name: name.clone(), keys: keys.map(|k| struck(*s, &[k], 100, false, 1.2)[0]), chord: struck(*s, &if s.instrument() == gm::KIT { [36, 42, 49] } else { CHORD }, 100, false, 1.2)[0], touch: TOUCHES.map(|v| struck(*s, &[60], v, false, 1.2)[0]), held: [true, false].map(|h| struck(*s, &[60], 100, h, 3.0)[1]) }
    })
}

#[test]
#[ignore = "a table"]
fn sound_table() {
    let all = sounds();
    println!("{:<30}{:>7} |{:>7}{:>7}{:>7}{:>7}{:>7} |{:>7} |{:>7}{:>7} |{:>7}{:>7}", "", "mean", "C2", "C3", "C4", "C5", "C6", "chord", "soft", "hard", "hold", "keyb");
    for l in &all {
        let m = mean(&l.keys);
        println!("{:<30}{m:7.1} |{} |{:7.1} |{:7.1}{:7.1} |{:7.1}{:7.1}", l.name, l.keys.map(|v| format!("{:7.1}", v - m)).join(""), l.chord - m, l.touch[0] - l.touch[1], l.touch[2] - l.touch[1], l.held[0] - l.touch[1], l.held[1] - l.touch[1]);
    }
    let n = ready().len();
    for (what, part) in [("ready-made", &all[..n]), ("raw", &all[n..])] {
        let of = |f: &dyn Fn(&Level) -> f32| spread(&part.iter().map(f).filter(|v| *v > QUIET).collect::<Vec<_>>());
        println!("{what}: mean {}", of(&|l| mean(&l.keys)));
        println!("  a key from its sound's mean: {}", spread(&part.iter().flat_map(|l| l.keys.map(|k| k - mean(&l.keys))).filter(|v| *v > -60.0).collect::<Vec<_>>()));
        println!("  chord {}\n  soft {}\n  hard {}\n  hold {}", of(&|l| l.chord - l.touch[1]), of(&|l| l.touch[0] - l.touch[1]), of(&|l| l.touch[2] - l.touch[1]), of(&|l| l.held[0] - l.touch[1]));
    }
}

/// The stick on ring place `s` from `from` to `to` ms, 30 ms from the centre to the edge.
fn push(t: f64, s: u8, from: f64, to: f64) -> (f32, f32) {
    let (a, r) = (pad::place_angle(s).to_radians(), ((t - from) / 30.0).clamp(0.0, 1.0) as f32);
    if t >= from && t < to { (r * a.cos(), r * a.sin()) } else { (0.0, 0.0) }
}

/// One way to play the gamepad for 6 s, and who is heard: the others play and hold their place, without a sound.
#[derive(Clone, Copy)]
struct Hand {
    chord: bool,
    melody: bool,
    /// Held from the start (LB, RB) or pressed at the start (X, A, B).
    buttons: u16,
    style: pad::ArpStyle,
    /// %, of 120 bpm.
    speed: i32,
    heard: Option<Part>,
}

/// When the chord is struck and when it is turned to another (s).
const CHORDS: [f32; 2] = [0.2, 3.0];
const HAND: Hand = Hand { chord: true, melody: true, buttons: 0, style: pad::ArpStyle { preset: 0, mine: None, length: 100, balance: 0, bass: 100, before: None }, speed: 100, heard: None };

/// Its loudness (the mean of the top of each half second), and the least gain of the limiters.
fn played(sound: Sound, h: Hand) -> (f32, f32) {
    let (mut synth, mut player, mut m, mut least) = (Synth::new(RATE as u32), Player::default(), Meter::default(), 1.0f32);
    synth.jump_to(sound);
    synth.event(NoteEvent::Hold(true));
    player.set_arp_style(h.style, pad::tempo_of(h.speed));
    let (mut l, mut r) = ([0.0; HOP], [0.0; HOP]);
    for i in 0..1500 {
        let t = i as f64 * 4.0;
        let mut p = Pad::default();
        if h.chord && t >= 200.0 {
            // Two chords, one struck, one turned to.
            p.left = push(t, if t < 3000.0 { 0 } else { 3 }, 200.0, 9e9);
        }
        if h.melody {
            // Six notes of 400 ms, then a silence (for the answer), twice.
            let (round, at) = (t.div_euclid(3000.0), t.rem_euclid(3000.0));
            let n = (at / 450.0) as usize;
            if n < if h.buttons & pad::B != 0 { 3 } else { 6 } {
                p.right = push(t, [0, 2, 3, 5, 4, 1][n], round * 3000.0 + n as f64 * 450.0 + 20.0, round * 3000.0 + n as f64 * 450.0 + 420.0);
            }
        }
        if (40.0..80.0).contains(&t) {
            p.buttons = h.buttons;
        }
        let events = player.step(&p, t);
        let mute = |e: &NoteEvent| h.heard.is_some_and(|part| match *e {
            NoteEvent::NoteOn { key, .. } | NoteEvent::Level { key, .. } => !player.sounding(key).contains(&part),
            _ => false,
        });
        for e in events {
            match e {
                NoteEvent::Level { .. } if mute(&e) => {}
                NoteEvent::NoteOn { key, .. } if mute(&e) => {
                    synth.event(NoteEvent::Level { key, by: 0.0 });
                    synth.event(e);
                }
                _ => synth.event(e),
            }
        }
        synth.render(&mut l, &mut r);
        m.hear([&l, &r]);
        least = least.min(synth.gains().into_iter().fold(1.0, f32::min));
    }
    // A chord is as loud as it is when it comes: how it dies away is the sound's own.
    if h.heard == Some(Part::Chord) {
        return (mean(&CHORDS.map(|t| m.top(t, t + 1.2))), least);
    }
    let tops: Vec<f32> = (1..12).map(|i| m.top(i as f32 * 0.5, i as f32 * 0.5 + 0.5)).collect();
    let loudest = tops.iter().copied().fold(-200.0, f32::max);
    // The silences between its notes are not its level.
    (mean(&tops.into_iter().filter(|v| *v > loudest - 15.0).collect::<Vec<_>>()), least)
}

fn roles() -> Vec<(String, Vec<f32>, Vec<f32>)> {
    use pad::{A, B, LB, RB, X};
    let hands = |sound: Sound| {
        let p = |h: Hand| played(sound, h).0;
        let lead = p(Hand { heard: Some(Part::Lead), ..HAND });
        let mut out = vec![
            p(Hand { chord: false, ..HAND }),
            lead,
            p(Hand { melody: false, heard: Some(Part::Chord), ..HAND }),
            p(Hand { heard: Some(Part::Chord), ..HAND }),
            p(Hand { heard: Some(Part::Bass), ..HAND }),
            p(Hand { buttons: A, heard: Some(Part::Bass), ..HAND }),
            p(Hand { buttons: X, heard: Some(Part::Arp), ..HAND }),
            p(Hand { buttons: X, heard: Some(Part::Lead), ..HAND }),
            p(Hand { buttons: B, heard: Some(Part::Answer), ..HAND }),
            p(Hand { buttons: LB, heard: Some(Part::Lead), ..HAND }),
            p(Hand { buttons: LB, heard: Some(Part::Chord), ..HAND }),
            p(Hand { buttons: RB, heard: Some(Part::Lead), ..HAND }),
            p(Hand { buttons: RB, heard: Some(Part::Chord), ..HAND }),
            p(HAND),
        ];
        let limits = [played(sound, HAND).1, played(sound, Hand { buttons: X, ..HAND }).1, played(sound, Hand { buttons: X | A | B, ..HAND }).1, played(sound, Hand { buttons: LB, ..HAND }).1];
        out.iter_mut().enumerate().filter(|(i, _)| *i != 1).for_each(|(_, v)| *v -= lead);
        (out, limits.iter().map(|g| 20.0 * g.log10()).collect())
    };
    let all: Vec<_> = ready().into_iter().filter(|(_, s)| s.instrument() != gm::KIT).chain(raw().into_iter().take(1)).collect();
    each(&all, |(name, s)| {
        let (a, b) = hands(*s);
        (name.clone(), a, b)
    })
}

/// Of the gamepad's roles, each as loud as it is among the others, against the melody over a chord.
#[test]
#[ignore = "a table"]
fn role_table() {
    const WHAT: [&str; 14] = ["alone", "LEAD", "ch.alone", "chord", "bass", "walk", "arp", "le/arp", "answer", "LB lead", "LB ch", "RB lead", "RB ch", "all"];
    let all = roles();
    println!("{:<24}{}  | limiter: plain, X, X+A+B, LB", "", WHAT.map(|w| format!("{w:>8}")).join(""));
    for (name, v, lim) in &all {
        println!("{name:<24}{}  |{}", v.iter().map(|v| format!("{v:8.1}")).collect::<String>(), lim.iter().map(|v| format!("{v:6.1}")).collect::<String>());
    }
    for (i, w) in WHAT.iter().enumerate() {
        println!("{w:<9} {}", spread(&all.iter().map(|a| a.1[i]).filter(|v| *v > -60.0).collect::<Vec<_>>()));
    }
}

/// Each knob over its whole travel: the loudness of a low, a middle and a high note and a chord against the sound as it is, on several sounds.
fn knobs<const N: usize>(bases: &[(&'static str, Sound)], turns: [f32; N]) -> Vec<(usize, usize, [f32; N])> {
    let rows: Vec<(usize, usize)> = (0..PARAMS.len()).filter(|&i| !matches!(PARAMS[i].section, "Source" | "Old")).flat_map(|i| (0..bases.len()).map(move |b| (i, b))).collect();
    let level = |s: Sound| mean(&[&[45][..], &[60], &[76], &CHORD].map(|k| struck(s, k, 100, false, 1.2)[0]));
    let own = each(bases, |b| level(b.1));
    each(&rows, |&(i, b)| {
        let v = turns.map(|t| {
            let mut s = bases[b].1;
            s.set(i, PARAMS[i].from_pos(t));
            level(s) - own[b]
        });
        (i, b, v)
    })
}

#[test]
#[ignore = "a table"]
fn setting_table() {
    let mut bases: Vec<(&str, Sound)> = vec![("plain", Sound::default())];
    bases.extend(["Saw lead", "Soft piano", "Warm pad", "Synth choir", "Acid bass"].map(|n| (n, factory(n))));
    if Bank::global().exists() {
        bases.extend(["Violin", "Grand piano"].map(|n| (n, factory(n))));
    }
    let rows = knobs(&bases, [0.0, 0.2, 0.4, 0.6, 0.8, 1.0]);
    for (i, b, v) in &rows {
        println!("{:<11}{:<12}{}  {}", PARAMS[*i].id, bases[*b].0, v.map(|v| format!("{v:7.1}")).join(""), if bases[*b].1.idle(&PARAMS[*i]) { "dim" } else { "" });
    }
    for (i, p) in PARAMS.iter().enumerate() {
        let of: Vec<f32> = rows.iter().filter(|r| r.0 == i).flat_map(|r| r.2).collect();
        if !of.is_empty() {
            println!("{:<11} worst {:5.1}, average {:4.1}", p.id, of.iter().fold(0.0f32, |m, v| if v.abs() > m.abs() { *v } else { m }), of.iter().map(|v| v.abs()).sum::<f32>() / of.len() as f32);
        }
    }
}


/// Each ready grid of the arpeggio against the melody over it, and its speeds and note lengths.
#[test]
#[ignore = "a table"]
fn grid_table() {
    let mut bases = vec![("plain", Sound::default()), ("Synth choir", factory("Synth choir")), ("Pluck", factory("Pluck"))];
    if Bank::global().exists() {
        bases.extend(["Grand piano", "Violin"].map(|n| (n, factory(n))));
    }
    let ways: Vec<(String, pad::ArpStyle, i32)> = (0..pad::PRESETS.len()).map(|i| (pad::PRESETS[i].0.to_string(), pad::ArpStyle { preset: i as u8, ..Default::default() }, 100)).chain([50, 200].map(|speed| (format!("speed {speed}"), pad::ArpStyle::default(), speed))).chain([25, 50].map(|length| (format!("length {length}"), pad::ArpStyle { length, ..Default::default() }, 100))).collect();
    let rows: Vec<(usize, usize)> = (0..ways.len()).flat_map(|w| (0..bases.len()).map(move |b| (w, b))).collect();
    let v = each(&rows, |&(w, b)| {
        let h = Hand { buttons: pad::X, style: ways[w].1, speed: ways[w].2, heard: Some(Part::Arp), ..HAND };
        played(bases[b].1, h).0 - played(bases[b].1, Hand { heard: Some(Part::Lead), ..h }).0
    });
    println!("{:<14}{}", "", bases.iter().map(|b| format!("{:>13}", b.0)).collect::<String>());
    for (w, v) in ways.iter().zip(v.chunks(bases.len())) {
        println!("{:<14}{}", w.0, v.iter().map(|v| format!("{v:13.1}")).collect::<String>());
    }
}

/// The sticks moved for 5 s, `buttons` pressed at the start: what is heard of one part, the others hold their place without a sound.
fn held(sound: Sound, sticks: [&dyn Fn(f64) -> (f32, f32); 2], buttons: u16, heard: Part) -> Meter {
    held_at(sound, sticks, buttons, Some(heard), (0, 100), pad::tempo_of(100))
}

/// The same with the Balance, the Bass and the tempo.
fn held_at(sound: Sound, sticks: [&dyn Fn(f64) -> (f32, f32); 2], buttons: u16, heard: Option<Part>, (balance, bass): (i32, i32), tempo: f32) -> Meter {
    let (mut synth, mut player, mut m) = (Synth::new(RATE as u32), Player::default(), Meter::default());
    player.set_arp_style(pad::ArpStyle { balance, bass, ..Default::default() }, tempo);
    player.set_walk_levels(pad::walk_levels(&sound));
    let mute = |player: &Player, key| heard.is_some_and(|h| !player.sounding(key).contains(&h));
    synth.jump_to(sound);
    synth.event(NoteEvent::Hold(true));
    let (mut l, mut r) = ([0.0; HOP], [0.0; HOP]);
    for i in 0..1250 {
        let t = i as f64 * 4.0;
        for e in player.step(&Pad { left: sticks[0](t), right: sticks[1](t), buttons: if (40.0..80.0).contains(&t) { buttons } else { 0 }, ..Pad::default() }, t) {
            if let NoteEvent::NoteOn { key, .. } = e && mute(&player, key) {
                synth.event(NoteEvent::Level { key, by: 0.0 });
            }
            if !matches!(e, NoteEvent::Level { key, .. } if mute(&player, key)) {
                synth.event(e);
            }
        }
        synth.render(&mut l, &mut r);
        m.hear([&l, &r]);
        m.lead.push(synth.gains()[0]);
    }
    m
}

/// The walking bass under a held melody, against that melody: its five notes, then the chord, the plain bass of the chord, and what the
/// line takes from the melody.
fn walked(sound: Sound) -> [f32; 8] {
    let (chord, melody) = (|t: f64| push(t, 0, 200.0, 9e9), |t: f64| push(t, 2, 200.0, 9e9));
    let part = |buttons, part| held(sound, [&chord, &melody], buttons, part);
    let (lead, walk) = (part(0, Part::Lead).top(0.2, 2.2), part(pad::A, Part::Bass));
    let [a, b, c, d, e] = [(0.2, 0.7), (0.7, 1.2), (1.2, 1.7), (1.7, 2.075), (2.0, 2.2)].map(|(from, to)| walk.top(from, to) - lead);
    [a, b, c, d, e, part(0, Part::Chord).top(0.2, 2.2) - lead, part(0, Part::Bass).top(0.2, 2.2) - lead, part(pad::A, Part::Lead).top(0.2, 2.2) - lead]
}

/// The line of A is a voice of its own, as loud as the melody (it was 6 dB under it, lost under the chord); the bass without A stays down there.
#[test]
fn the_walking_bass_is_heard_under_the_chord() {
    let names = ["Soft piano", "Organ", "Sub bass", "Pluck bass", "Pluck"];
    for (name, v) in names.iter().zip(each(&names, |n| walked(factory(n)))) {
        assert!(v[..5].iter().all(|v| (-3.0..12.0).contains(v)) && v[6] < -5.0 && v[7].abs() < 0.5, "{name}: {v:.1?}");
    }
}

/// The same with the Balance in the middle at 81 bpm, as the ear has it: root, fifth, octave, chord and plain bass against the melody, weighted A;
/// the root, then the chord, over 120 Hz; what the line makes the limiters take from the melody with everything playing: at worst, on average.
fn walked_ear(sound: Sound) -> [f32; 9] {
    let (chord, melody) = (|t: f64| push(t, 0, 200.0, 9e9), |t: f64| push(t, 2, 200.0, 9e9));
    let part = |buttons, part| held_at(sound, [&chord, &melody], buttons, Some(part), (0, 100), 81.0);
    let taken = |b| held_at(sound, [&chord, &melody], b, None, (0, 100), 81.0).lead.iter().map(|g| 20.0 * g.log10()).fold((0.0f32, 0.0f32), |s, g| (s.0.min(g), s.1 + g / 1250.0));
    let (free, under) = (taken(0), taken(pad::A));
    let beat = |n: f32| (0.2 + n * 60.0 / 81.0, 0.2 + (n + 1.0) * 60.0 / 81.0);
    let (lead, walk, back, plain) = (part(0, Part::Lead), part(pad::A, Part::Bass), part(pad::A, Part::Chord), part(0, Part::Bass));
    let (a, z) = (0.2, 3.0);
    let of = |m: &Meter, (from, to): (f32, f32), i: usize| m.ear(from, to)[i] - lead.ear(a, z)[i];
    [of(&walk, beat(0.0), 0), of(&walk, beat(1.0), 0), of(&walk, beat(2.0), 0), of(&back, (a, z), 0), of(&plain, (a, z), 0), of(&walk, beat(0.0), 1), of(&back, (a, z), 1),
        under.0 - free.0, under.1 - free.1]
}

/// The line of A is near the melody and not lost under the chord to the ear, on sounds with overtones and without, and the melody keeps its level.
/// The Balance turns line and chord down together, so what holds in the middle holds between those two everywhere.
#[test]
fn the_walking_bass_is_heard_on_every_kind_of_sound() {
    let names = ["Soft piano", "Electric piano", "Organ", "Sub bass", "Pluck bass", "8-bit lead", "Whistle", "Soft lead", "Synth choir"];
    let wrong: Vec<String> = names.iter().zip(each(&names, |n| walked_ear(factory(n)))).filter(|(_, v)| {
        let line = mean(&v[..3]);
        line < v[3] - 8.0 || line < -8.0 || v[8] < -0.7
    }).map(|(name, v)| format!("{name}: {v:.1?}")).collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
#[ignore = "a table"]
fn walked_ear_table() {
    let all: Vec<_> = ready().into_iter().filter(|(_, s)| s.instrument() != gm::KIT).collect();
    println!("{:<24}{}", "", ["root", "fifth", "octave", "chord", "plain", ">120", "chord", "worst", "mean"].map(|w| format!("{w:>8}")).join(""));
    let rows = each(&all, |s| walked_ear(s.1));
    for ((name, _), v) in all.iter().zip(&rows) {
        println!("{name:<24}{}", v.map(|v| format!("{v:8.1}")).join(""));
    }
    (0..9).for_each(|i| println!("{i:>2} {}", spread(&rows.iter().map(|r| r[i]).collect::<Vec<_>>())));
}

/// Balance, Bass and tempo NALO played with.
const HIS: [((i32, i32), f32); 3] = [((73, 63), 40.0), ((50, 41), 40.0), ((65, 100), 81.0)];

/// The walking bass (its first three notes) over the chord, to the ear, at a Balance, a Bass and a tempo.
fn walk_over_chord(sound: Sound, (mix, tempo): ((i32, i32), f32)) -> f32 {
    let (chord, melody) = (|t: f64| push(t, 0, 200.0, 9e9), |t: f64| push(t, 2, 200.0, 9e9));
    let part = |part| held_at(sound, [&chord, &melody], pad::A, Some(part), mix, tempo);
    let (walk, back, beat) = (part(Part::Bass), part(Part::Chord), 60.0 / tempo);
    let notes: Vec<f32> = (0..3).map(|n| 0.2 + n as f32 * beat).map(|at| walk.ear(at, at + beat)[0]).collect();
    mean(&notes) - back.ear(0.2, 0.2 + 3.0 * beat)[0]
}

/// The sounds that come in late have their line where the median sound has it (`walked_his_table`), none is played over the top, and those that
/// are there at once stay as they were.
#[test]
fn a_late_sound_walks_as_loud_as_the_others() {
    let late = ["Riser", "Noise sweep", "Tremolo strings", "String section", "Deep space", "Tape dream"];
    let jobs: Vec<_> = late.iter().flat_map(|n| HIS.iter().zip([-9.1, -12.8, -5.3]).map(move |(h, median)| (*n, *h, median))).collect();
    let v = each(&jobs, |&(n, h, _)| {
        Bank::global().load(factory(n).instrument());
        let all = held_at(factory(n), [&|t| push(t, 0, 200.0, 9e9), &|t| push(t, 2, 200.0, 9e9)], pad::A, None, h.0, h.1);
        (walk_over_chord(factory(n), h), all.peak)
    });
    for ((name, h, median), (line, peak)) in jobs.iter().zip(v) {
        assert!(line > median - 2.5 && peak <= 1.0, "{name} {h:?}: {line:.1} dB for {median}, peak {peak:.2}");
    }
    for name in ["Soft piano", "Organ", "Sub bass", "Flute", "Cello"] {
        Bank::global().load(factory(name).instrument());
        assert!(pad::walk_levels(&factory(name)).1.iter().all(|by| *by == 1.0), "{name}");
    }
}

#[test]
#[ignore = "a table"]
fn walked_his_table() {
    let all: Vec<_> = ready().into_iter().filter(|(_, s)| s.instrument() != gm::KIT).collect();
    let jobs: Vec<_> = all.iter().flat_map(|(_, s)| HIS.map(|h| (*s, h))).collect();
    let v = each(&jobs, |&(s, h)| walk_over_chord(s, h));
    for ((name, _), v) in all.iter().zip(v.chunks(3)) {
        println!("{name:<24}{:8.2}{:8.2}{:8.2}", v[0], v[1], v[2]);
    }
}

#[test]
#[ignore = "a table"]
fn walked_table() {
    let all: Vec<_> = ready().into_iter().filter(|(_, s)| s.instrument() != gm::KIT).collect();
    println!("{:<24}{}", "", ["root", "fifth", "octave", "fifth", "short", "chord", "plain", "melody"].map(|w| format!("{w:>8}")).join(""));
    let rows = each(&all, |s| walked(s.1));
    for ((name, _), v) in all.iter().zip(&rows) {
        println!("{name:<24}{}", v.map(|v| format!("{v:8.1}")).join(""));
    }
    (0..8).for_each(|i| println!("{i:>2} {}", spread(&rows.iter().map(|r| r[i]).collect::<Vec<_>>())));
}

/// What is held on while something else moves: the melody when a chord comes under it, the chord when it is turned, the walking bass between its notes.
/// The least and the most (dB) against what it was before.
fn steady(sound: Sound) -> [f32; 6] {
    let run = |left: &dyn Fn(f64) -> (f32, f32), right: &dyn Fn(f64) -> (f32, f32), a: bool, part: Part| held(sound, [left, right], if a { pad::A } else { 0 }, part);
    // Of every 100 ms from `from` to `to`, against the same time of `was`.
    let least_most = |m: &Meter, was: &dyn Fn(f32) -> f32, from: f32, to: f32| {
        let v: Vec<f32> = (0..((to - from) / 0.02) as usize).map(|i| from + i as f32 * 0.02).map(|t| m.over(t, t + 0.1) - was(t)).collect();
        [v.iter().copied().fold(99.0, f32::min), v.iter().copied().fold(-99.0, f32::max)]
    };
    let still = |t: f64| push(t, 2, 200.0, 9e9);
    let none = |_: f64| (0.0, 0.0);
    let lead = run(&|t| push(t, 0, 2500.0, 9e9), &still, false, Part::Lead);
    let alone = run(&none, &still, false, Part::Lead);
    let lead = least_most(&lead, &|t| alone.over(t, t + 0.1), 2.5, 4.0);
    let turned = |t: f64| {
        let (a, b) = (push(t, 0, 200.0, 9e9), push(t, 1, 200.0, 9e9));
        let k = ((t - 2500.0) / 120.0).clamp(0.0, 1.0) as f32;
        (a.0 + (b.0 - a.0) * k, a.1 + (b.1 - a.1) * k)
    };
    let chord = run(&turned, &none, false, Part::Chord);
    // The quieter and the louder of the two chords, held.
    let ends = [0, 1].map(|s| run(&|t| push(t, s, 200.0, 9e9), &none, false, Part::Chord));
    let [hole, bump] = [f32::min, f32::max].map(|f| least_most(&chord, &|t| f(ends[0].over(t, t + 0.1), ends[1].over(t, t + 0.1)), 2.5, 3.5));
    let chord = [hole[0], bump[1]];
    let walk = run(&still, &none, true, Part::Bass);
    let whole = walk.over(1.0, 4.5);
    let walk = least_most(&walk, &|_| whole, 1.2, 4.5);
    [lead[0], lead[1], chord[0], chord[1], walk[0], walk[1]]
}

#[test]
#[ignore = "a table"]
fn steady_table() {
    let all: Vec<_> = ready().into_iter().filter(|(_, s)| s.instrument() != gm::KIT).collect();
    println!("{:<24}{:>14}{:>14}{:>14}", "", "melody held", "chord turned", "walking bass");
    for ((n, _), v) in all.iter().zip(each(&all, |s| steady(s.1))) {
        println!("{n:<24}{}", v.map(|v| format!("{v:7.1}")).join(""));
    }
}

/// Middle C as each input plays it: what it sends, on every sound.
fn inputs(s: Sound) -> [f32; 6] {
    use super::{mouse, sung::voice_gain};
    let play = |velocity: u8, by: f32, expression: f32| {
        let mut synth = Synth::new(RATE as u32);
        synth.jump_to(s);
        [NoteEvent::Hold(true), NoteEvent::Expression(expression), NoteEvent::Level { key: 60, by }, NoteEvent::NoteOn { key: 60, velocity }].into_iter().for_each(|e| synth.event(e));
        let (mut m, mut l, mut r) = (Meter::default(), [0.0; HOP], [0.0; HOP]);
        for _ in 0..300 {
            synth.render(&mut l, &mut r);
            m.hear([&l, &r]);
        }
        m.top(0.0, 1.2)
    };
    let pad = pad::ArpStyle::default().level(true);
    // Keyboard; mouse in the middle of the strip; gamepad flicked and slow; voice at a normal and a soft level.
    [play(100, 1.0, 1.0), play(mouse::middle(), 1.0, mouse::LOUD), play(pad::level(Part::Lead, 127), pad, 1.0), play(pad::level(Part::Lead, 35), pad, 1.0), play((40.0f32 + 87.0 * 0.7) as u8, 1.0, voice_gain(0.7)), play((40.0f32 + 87.0 * 0.4) as u8, 1.0, voice_gain(0.4))]
}

#[test]
#[ignore = "a table"]
fn input_table() {
    let all: Vec<_> = ready().into_iter().filter(|(_, s)| s.instrument() != gm::KIT).collect();
    let v = each(&all, |s| inputs(s.1));
    for (i, w) in ["keyboard", "mouse", "pad flick", "pad slow", "voice", "voice soft"].iter().enumerate() {
        println!("{w:<11} against the keyboard: {}", spread(&v.iter().map(|v| v[i] - v[0]).collect::<Vec<_>>()));
    }
}

/// What a note struck as the keyboard strikes it is, and how far from it a sound may be, and a note from its sound's average.
const TARGET: f32 = -15.2;
const SOUND: f32 = 1.0;
const NOTE: f32 = 3.0;

/// Those that can not: over too soon to be as loud without hitting the limiter, or their low notes still swell after a second.
const SHORT: [&str; 7] = ["Clav", "Slap bass", "Muted guitar", "Drum kit", "Trumpet", "Raindrops", "Pluck"];
const UNEVEN: [&str; 9] = ["Slap bass", "Muted guitar", "Harp", "Game strings", "Tremolo strings", "Tape dream", "Synth brass", "Drum kit", "Clav"];

fn all_even(recorded: bool) {
    let sounds: Vec<_> = ready().into_iter().filter(|(_, s)| (s.instrument() > 0) == recorded).chain(if recorded { vec![] } else { [samples(), vec![("plain synth".to_string(), Sound::default())]].concat() }).collect();
    assert!(sounds.len() > 20, "the bank is missing");
    let wrong: Vec<String> = each(&sounds, |(name, s)| {
        let mut wrong = Vec::new();
        let keys = keys_of(s).map(|k| struck(*s, &[k], 100, false, 1.2)[0]);
        let all = mean(&keys);
        if (all - TARGET).abs() > if SHORT.contains(&&**name) { 3.0 } else { SOUND } {
            wrong.push(format!("{name}: {all:.1} LUFS"));
        }
        if !UNEVEN.contains(&&**name) && keys.iter().any(|k| (k - all).abs() > NOTE) {
            wrong.push(format!("{name}: its notes {keys:.1?}"));
        }
        let [soft, hard] = [60, 127].map(|v| struck(*s, &[60], v, false, 1.2)[0] - keys[2]);
        if s.instrument() != gm::KIT && s.0[index("clarity")] == 0.0 && ((soft + 2.6).abs() > 0.5 || (hard - 1.4).abs() > 0.5) {
            wrong.push(format!("{name}: soft {soft:.1}, hard {hard:.1}"));
        }
        let v = inputs(*s);
        // What the mouse, the gamepad and a voice send, against the keyboard: the same gap whatever the sound.
        for (i, gap) in [(1, -1.5), (2, -2.3), (4, 0.0)] {
            if s.instrument() != gm::KIT && (v[i] - v[0] - gap).abs() > 0.5 {
                wrong.push(format!("{name}: input {i} {:.1}", v[i] - v[0]));
            }
        }
        wrong
    })
    .concat();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn every_note_of_every_synth_sound_is_as_loud() {
    all_even(false);
}

#[test]
#[ignore = "needs the bank"]
fn every_note_of_every_recorded_sound_is_as_loud() {
    all_even(true);
}

/// The settings whose work is not the loudness: at most this much over their whole travel.
#[test]
fn no_setting_changes_the_loudness() {
    // Volume is one; Attack is how long the note takes to be there, Decay and Bend whether it is there at all; Release comes after it.
    const LOUDNESS: [&str; 6] = ["volume", "attack", "decay", "release", "bend", "sustain"];
    let bases: Vec<(&str, Sound)> = vec![("plain", Sound::default()), ("Saw lead", factory("Saw lead")), ("Warm pad", factory("Warm pad"))];
    let wrong: Vec<String> = knobs(&bases, [0.0, 0.5, 1.0]).into_iter().filter(|(i, ..)| !LOUDNESS.contains(&PARAMS[*i].id)).filter_map(|(i, b, v)| {
        let (id, name) = (PARAMS[i].id, bases[b].0);
        // A filter shut on the note leaves nothing to lift; Follow the other way opens it only while the note swells.
        let v = &v[matches!(id, "brightness" | "movement") as usize..];
        // (Clarity is there to hold chords back.)
        let most = if id == "clarity" { 2.0 } else { 1.7 };
        v.iter().any(|v| v.abs() > most).then(|| format!("{id} on {name}: {v:.1?}"))
    }).collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The parts of the gamepad stand to one another as on the plain synth, whatever the sound; a chord that comes takes nothing from the melody.
fn all_roles(recorded: bool) {
    // (Swells slower than a note of a melody lasts: that melody never gets to its level.)
    let slow = |s: &Sound| s.0[index("attack")] > 60.0;
    const SWELLS: [&str; 5] = ["String section", "Tremolo strings", "Game strings", "French horn", "Pan flute"];
    let sounds: Vec<_> = ready().into_iter().filter(|(n, s)| (s.instrument() > 0) == recorded && s.instrument() != gm::KIT && !slow(s) && !SWELLS.contains(&&**n)).step_by(if cfg!(debug_assertions) { 3 } else { 1 }).collect();
    let wrong: Vec<String> = each(&sounds, |(name, s)| {
        let p = |h: Hand| played(*s, h);
        let lead = p(Hand { heard: Some(Part::Lead), ..HAND }).0;
        let mut wrong = Vec::new();
        for (what, by, near, h) in [("chord", 4.5, 3.5, Hand { heard: Some(Part::Chord), ..HAND }), ("answer", -6.5, if *name == "Muted guitar" { 5.5 } else { 4.0 }, Hand { buttons: pad::B, heard: Some(Part::Answer), ..HAND }), ("bass", -8.0, 6.0, Hand { heard: Some(Part::Bass), ..HAND })] {
            let v = p(h).0 - lead;
            if (v - by).abs() > near {
                wrong.push(format!("{name}: {what} {v:.1} dB from the melody"));
            }
        }
        let limit = 20.0 * p(HAND).1.log10();
        if limit < if SHORT.contains(&&**name) || *name == "8-bit pluck" { -4.0 } else { -1.0 } {
            wrong.push(format!("{name}: the limiter takes {limit:.1} dB"));
        }
        // (The same for all: a few are enough.)
        let v = if recorded || ["Saw lead", "Sunrise"].contains(&&**name) { steady(*s) } else { [0.0; 6] };
        if v[0] < -0.5 || v[1] > 0.5 {
            wrong.push(format!("{name}: a chord moves the melody by {:.1} {:.1} dB", v[0], v[1]));
        }
        wrong
    })
    .concat();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn the_parts_of_the_gamepad_keep_their_places_on_every_synth_sound() {
    all_roles(false);
}

#[test]
#[ignore = "needs the bank"]
fn the_parts_of_the_gamepad_keep_their_places_on_every_recorded_sound() {
    all_roles(true);
}

/// What working out the level of a note costs, and reading a recording for it.
#[test]
#[ignore = "a measure"]
fn cost() {
    use super::{bank::Src, even::{self, Tone}, synth::key_freq};
    let time = |n: u32, f: &mut dyn FnMut()| {
        let t = std::time::Instant::now();
        (0..n).for_each(|_| f());
        t.elapsed().as_secs_f64() * 1e6 / n as f64
    };
    for name in ["Soft piano", "Synth choir", "Acid bass", "Grand piano", "Violin", "Synth brass"] {
        let s = factory(name);
        let bank = Bank::global();
        let inst = bank.get(s.instrument()).filter(|_| s.instrument() > 0);
        let src = inst.map_or(Src::OSC, |i| i.pick(s.instrument(), 60, 100));
        let tone = Tone::new(&s);
        println!("{name:<14} a knob {:.1} us, a note {:.1} us", time(2000, &mut || _ = std::hint::black_box(Tone::new(&s))), time(2000, &mut || _ = std::hint::black_box(tone.gain(key_freq(60), key_freq(60), &src, inst, 0.0, (0.0, 0.5)))));
        if let Some(i) = inst {
            println!("               {} recordings read in {:.1} ms", i.pcm.len(), time(1, &mut || i.pcm.iter().for_each(|p| _ = std::hint::black_box(even::hear(p, false)))) / 1e3);
        }
    }
}

//! The recorded instruments without the real bank: a tiny SoundFont made here (PCM for SF2, Ogg Vorbis for SF3).

use super::{
    bank::{Bank, State},
    gm,
    params::{index, Sound},
    sf::Sf,
    NoteEvent, Synth,
};
use std::{path::PathBuf, sync::Arc};

pub const RATE: u32 = 48_000;
/// The rate the test samples are recorded at: a 440 Hz sine is 100 frames a cycle.
pub const SRATE: u32 = 44_000;

pub struct S {
    pub data: Vec<i16>,
    pub rate: u32,
    pub root: u8,
    /// Loop points in frames from the sample's start.
    pub looped: Option<(u32, u32)>,
}

pub struct Z {
    pub sample: usize,
    pub keys: (u8, u8),
    pub vels: (u8, u8),
    /// (generator, amount) pairs on top of the key range, the velocity range and the sample.
    pub gens: Vec<(u16, i16)>,
}

impl Z {
    pub fn new(sample: usize, keys: (u8, u8)) -> Z {
        Z { sample, keys, vels: (0, 127), gens: vec![] }
    }
}

/// A sine of `freq` Hz, `secs` long, at `SRATE`.
pub fn sine(freq: f32, secs: f32, amp: f32) -> Vec<i16> {
    (0..(SRATE as f32 * secs) as usize).map(|i| ((i as f32 / SRATE as f32 * freq * std::f32::consts::TAU).sin() * amp * 32767.0) as i16).collect()
}

fn chunk(id: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut v = id.to_vec();
    v.extend((data.len() as u32).to_le_bytes());
    v.extend(data);
    if data.len() % 2 == 1 {
        v.push(0);
    }
    v
}

fn list(kind: &[u8; 4], parts: Vec<Vec<u8>>) -> Vec<u8> {
    let mut body = kind.to_vec();
    body.extend(parts.concat());
    chunk(b"LIST", &body)
}

fn name(s: &str) -> [u8; 20] {
    let mut n = [0u8; 20];
    n[..s.len().min(19)].copy_from_slice(&s.as_bytes()[..s.len().min(19)]);
    n
}

fn ogg(data: &[i16], rate: u32) -> Vec<u8> {
    use std::num::{NonZeroU32, NonZeroU8};
    let mut enc = vorbis_rs::VorbisEncoderBuilder::new(NonZeroU32::new(rate).unwrap(), NonZeroU8::new(1).unwrap(), Vec::new()).unwrap().build().unwrap();
    let f: Vec<f32> = data.iter().map(|&v| v as f32 / 32768.0).collect();
    enc.encode_audio_block([f.as_slice()]).unwrap();
    enc.finish().unwrap()
}

/// A SoundFont with `presets` (bank, number) all playing the one instrument made of `zones`. `vorbis`: an SF3.
pub fn build(samples: &[S], zones: &[Z], presets: &[(u16, u16)], vorbis: bool) -> Vec<u8> {
    let (mut smpl, mut shdr) = (Vec::new(), Vec::new());
    for (i, s) in samples.iter().enumerate() {
        let (start, end, ls, le);
        if vorbis {
            let o = ogg(&s.data, s.rate);
            (start, end) = (smpl.len() as u32, (smpl.len() + o.len()) as u32);
            (ls, le) = s.looped.unwrap_or((0, 0));
            smpl.extend(o);
        } else {
            let at = (smpl.len() / 2) as u32;
            (start, end) = (at, at + s.data.len() as u32);
            (ls, le) = s.looped.map_or((0, 0), |(a, b)| (at + a, at + b));
            smpl.extend(s.data.iter().flat_map(|v| v.to_le_bytes()));
            smpl.extend([0u8; 92]); // the 46 zero frames the format asks after each sample
        }
        shdr.extend(name(&format!("s{i}")));
        for v in [start, end, ls, le, s.rate] {
            shdr.extend(v.to_le_bytes());
        }
        shdr.extend([s.root, 0]);
        shdr.extend(0u16.to_le_bytes());
        shdr.extend((1u16 | if vorbis { 0x10 } else { 0 }).to_le_bytes());
    }
    shdr.extend(name("EOS"));
    shdr.extend([0u8; 26]);
    let (mut phdr, mut pbag, mut pgen) = (Vec::<u8>::new(), Vec::<u8>::new(), Vec::<u8>::new());
    for (i, (bank, preset)) in presets.iter().enumerate() {
        phdr.extend(name(&format!("p{i}")));
        for v in [*preset, *bank, i as u16] {
            phdr.extend(v.to_le_bytes());
        }
        phdr.extend([0u8; 12]);
        pbag.extend((i as u16).to_le_bytes());
        pbag.extend([0u8; 2]);
        pgen.extend([41u8, 0, 0, 0]); // instrument 0
    }
    phdr.extend(name("EOP"));
    for v in [0u16, 0, presets.len() as u16] {
        phdr.extend(v.to_le_bytes());
    }
    phdr.extend([0u8; 12]);
    pbag.extend((presets.len() as u16).to_le_bytes());
    pbag.extend([0u8; 2]);
    pgen.extend([0u8; 4]);
    let mut inst = name("i0").to_vec();
    inst.extend(0u16.to_le_bytes());
    inst.extend(name("EOI"));
    inst.extend((zones.len() as u16).to_le_bytes());
    let (mut ibag, mut igen) = (Vec::new(), Vec::new());
    for z in zones {
        ibag.extend((igen.len() as u16 / 4).to_le_bytes());
        ibag.extend([0u8; 2]);
        igen.extend([43, 0, z.keys.0, z.keys.1, 44, 0, z.vels.0, z.vels.1]);
        for (g, a) in &z.gens {
            igen.extend(g.to_le_bytes());
            igen.extend(a.to_le_bytes());
        }
        if samples[z.sample].looped.is_some() && !z.gens.iter().any(|g| g.0 == 54) {
            igen.extend([54, 0, 1, 0]); // sampleModes: loop
        }
        igen.extend([53, 0]);
        igen.extend((z.sample as u16).to_le_bytes());
    }
    ibag.extend((igen.len() as u16 / 4).to_le_bytes());
    ibag.extend([0u8; 2]);
    igen.extend([0u8; 4]);
    let info = list(b"INFO", vec![chunk(b"ifil", &[2, 0, 4, 0])]);
    let sdta = list(b"sdta", vec![chunk(b"smpl", &smpl)]);
    let pdta = list(b"pdta", vec![chunk(b"phdr", &phdr), chunk(b"pbag", &pbag), chunk(b"pmod", &[0; 10]), chunk(b"pgen", &pgen), chunk(b"inst", &inst), chunk(b"ibag", &ibag), chunk(b"imod", &[0; 10]), chunk(b"igen", &igen), chunk(b"shdr", &shdr)]);
    let mut body = b"sfbk".to_vec();
    body.extend([info, sdta, pdta].concat());
    let mut out = b"RIFF".to_vec();
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(body);
    out
}

pub fn file(name: &str, bytes: &[u8]) -> PathBuf {
    let d = crate::core::sys::test_root().join(format!("micus-test-bank {name} é"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join("bank.sf2");
    std::fs::write(&p, bytes).unwrap();
    p
}

/// A bank of one 440 Hz sine instrument (looped, root A4) as program 0.
pub fn sine_bank(name: &str, vorbis: bool) -> Arc<Bank> {
    let s = S { data: sine(440.0, 0.5, 0.5), rate: SRATE, root: 69, looped: Some((1000, 20_000)) };
    Bank::raw(file(name, &build(&[s], &[Z::new(0, (0, 127))], &[(0, 0)], vorbis)))
}

pub fn play(bank: &Arc<Bank>, sound: &Sound, key: u8, secs: f32) -> Vec<f32> {
    let mut s = Synth::with_bank(RATE, bank.clone());
    s.jump_to(*sound);
    s.event(NoteEvent::NoteOn { key, velocity: 100 });
    let n = (RATE as f32 * secs) as usize;
    let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
    s.render(&mut l, &mut r);
    l
}

pub fn recorded(slot: u8) -> Sound {
    let mut s = Sound::default();
    s.set(index("instrument"), slot as f32);
    s.set(index("attack"), 1.0);
    s.set(index("sustain"), 1.0);
    s.set(index("brightness"), 1.0);
    s.set(index("movement"), 0.0);
    s.set(index("volume"), 0.7);
    s
}

/// Hz from the zero crossings of the second half of `x`.
pub fn hz(x: &[f32]) -> f32 {
    let x = &x[x.len() / 2..];
    let up = x.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
    up as f32 / (x.len() as f32 / RATE as f32)
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

#[test]
fn a_tiny_bank_parses_and_a_note_at_a4_is_440_hz_in_pcm_and_in_vorbis() {
    for vorbis in [false, true] {
        let bank = sine_bank(if vorbis { "sf3" } else { "sf2" }, vorbis);
        let sf = Sf::open(bank.path()).unwrap();
        assert_eq!(sf.zones(sf.find(0, 0).unwrap()).len(), 1);
        assert!(sf.find(0, 1).is_none());
        assert!(bank.load(1), "program 0 is slot 1");
        let x = play(&bank, &recorded(1), 69, 1.5);
        assert!(x.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
        assert!(rms(&x[RATE as usize..]) > 0.02, "it sounds past the end of the sample: the loop holds it, rms {}", rms(&x[RATE as usize..]));
        let f = hz(&x);
        assert!((f - 440.0).abs() < 440.0 * 0.0058, "A4 within 10 cents, vorbis {vorbis}: {f} Hz");
        // an octave up and a fifth down follow the key
        assert!((hz(&play(&bank, &recorded(1), 81, 1.0)) - 880.0).abs() < 8.0);
        assert!((hz(&play(&bank, &recorded(1), 62, 1.0)) - 293.66).abs() < 3.0);
    }
}

#[test]
fn zones_split_by_key_and_by_velocity_and_tune() {
    let (a, b) = (S { data: sine(440.0, 0.4, 0.5), rate: SRATE, root: 69, looped: Some((0, 17_600)) }, S { data: sine(880.0, 0.4, 0.5), rate: SRATE, root: 81, looped: Some((0, 17_600)) });
    let mut up = Z::new(1, (61, 127));
    up.gens.push((51, -12)); // coarse tune, an octave down
    let zones = [Z::new(0, (0, 60)), up];
    let bank = Bank::raw(file("split", &build(&[a, b], &zones, &[(0, 0)], false)));
    assert!(bank.load(1));
    let inst = bank.get(1).unwrap();
    assert_eq!(inst.pick(1, 40, 100).n, 1);
    assert_eq!(inst.pick(1, 40, 100).zones[0], 0);
    assert_eq!(inst.pick(1, 70, 100).zones[0], 1, "the key picks the zone");
    // key 57 plays zone 0 (root 69) an octave down
    assert!((hz(&play(&bank, &recorded(1), 57, 1.0)) - 220.0).abs() < 2.0);
    // zone 1: sample 880 Hz at root 81 tuned -12 semitones: key 81 sounds 440 Hz
    assert!((hz(&play(&bank, &recorded(1), 81, 1.0)) - 440.0).abs() < 4.0);
    // a velocity split
    let mut soft = Z::new(0, (0, 127));
    soft.vels = (0, 63);
    let mut loud = Z::new(1, (0, 127));
    loud.vels = (64, 127);
    let (a, b) = (S { data: sine(440.0, 0.4, 0.5), rate: SRATE, root: 69, looped: Some((0, 17_600)) }, S { data: sine(880.0, 0.4, 0.5), rate: SRATE, root: 69, looped: Some((0, 17_600)) });
    let bank = Bank::raw(file("vel", &build(&[a, b], &[soft, loud], &[(0, 0)], false)));
    assert!(bank.load(1));
    let inst = bank.get(1).unwrap();
    assert_eq!((inst.pick(1, 69, 30).zones[0], inst.pick(1, 69, 100).zones[0]), (0, 1));
}

#[test]
fn a_one_shot_sample_frees_its_voice_and_a_looped_one_does_not() {
    let shot = S { data: sine(440.0, 0.2, 0.5), rate: SRATE, root: 69, looped: None };
    let bank = Bank::raw(file("shot", &build(&[shot], &[Z::new(0, (0, 127))], &[(0, 0)], false)));
    assert!(bank.load(1));
    let mut s = Synth::with_bank(RATE, bank.clone());
    s.jump_to(recorded(1));
    s.event(NoteEvent::NoteOn { key: 69, velocity: 100 });
    let mut l = vec![0.0; 2400];
    let mut r = l.clone();
    s.render(&mut l, &mut r);
    assert_eq!(s.active_voices(), 1, "0.05 s in: still playing");
    let (mut l, mut r) = (vec![0.0; 12_000], vec![0.0; 12_000]);
    s.render(&mut l, &mut r);
    assert_eq!(s.active_voices(), 0, "the sample ended while the key is still down: the voice is free");
    let looped = sine_bank("loop", false);
    assert!(looped.load(1));
    let mut s = Synth::with_bank(RATE, looped);
    s.jump_to(recorded(1));
    s.event(NoteEvent::NoteOn { key: 69, velocity: 100 });
    let (mut l, mut r) = (vec![0.0; RATE as usize * 3], vec![0.0; RATE as usize * 3]);
    s.render(&mut l, &mut r);
    assert_eq!(s.active_voices(), 1, "a loop holds the note for as long as the key is down");
    s.event(NoteEvent::NoteOff { key: 69 });
    s.render(&mut l, &mut r);
    assert_eq!(s.active_voices(), 0, "and the release ends it");
}

#[test]
fn damaged_files_are_errors_not_panics() {
    let good = build(&[S { data: sine(440.0, 0.1, 0.5), rate: SRATE, root: 69, looped: None }], &[Z::new(0, (0, 127))], &[(0, 0)], false);
    let try_open = |name: &str, bytes: &[u8]| {
        let p = file(name, bytes);
        let r = Sf::open(&p);
        // whatever the tables say, reading them never panics (a panic here fails the test; `Bank::load` would catch it)
        if let Ok(sf) = &r {
            (0..sf.phdr.len()).for_each(|i| drop(sf.zones(i)));
            (0..sf.shdr.len()).for_each(|i| drop(sf.read_sample(i)));
        }
        let b = Bank::at(p);
        let _ = b.load(1);
        r.is_ok()
    };
    assert!(try_open("ok", &good));
    assert!(!try_open("empty", b""));
    assert!(!try_open("text", b"hello, not a soundfont at all"));
    assert!(!try_open("riff only", b"RIFF\x04\0\0\0sfbk"));
    for cut in [20, 100, good.len() / 2, good.len() - 5] {
        try_open(&format!("cut{cut}"), &good[..cut]);
    }
    // every byte of the file turned to 0xff, one stretch at a time: no panic, whatever the tables then say
    for from in (0..good.len()).step_by(7) {
        let mut b = good.clone();
        b[from..(from + 4).min(good.len())].fill(0xff);
        try_open("flip", &b);
    }
    // a chunk that claims to be bigger than the file
    let mut huge = good.clone();
    huge[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    try_open("huge riff", &huge);
    // a missing file
    let b = Bank::raw(PathBuf::from("Z:\\nowhere\\bank.sf2"));
    assert!(!b.load(1) && b.get(1).is_none());
    assert_eq!(b.want(1), State::Missing);
}

#[test]
fn an_instrument_that_is_not_ready_sounds_as_the_oscillator() {
    let missing = Bank::raw(PathBuf::from("Z:\\nowhere\\bank.sf2"));
    let mut osc = recorded(0);
    osc.set(index("shape"), 0.0);
    let mut rec = recorded(25);
    rec.set(index("shape"), 0.0);
    let a = play(&missing, &osc, 69, 0.5);
    let b = play(&missing, &rec, 69, 0.5);
    assert_eq!(a, b, "no bank: the same samples as the synth");
    assert!(rms(&b) > 0.02, "never silence");
    assert_eq!(gm::name(25.0), "Classical guitar");
}

#[test]
fn a_zone_of_a_stereo_pair_plays_one_side_only() {
    // the left sample (type 4) and its right twin (type 2): only the left plays
    let (l, r) = (sine(440.0, 0.2, 0.4), sine(440.0, 0.2, 0.4));
    let bytes = build(&[S { data: l, rate: SRATE, root: 69, looped: Some((0, 8_800)) }, S { data: r, rate: SRATE, root: 69, looped: Some((0, 8_800)) }], &[Z::new(0, (0, 127)), Z::new(1, (0, 127))], &[(0, 0)], false);
    let mut v = bytes.clone();
    // shdr is last in the file: its type field of record 0 is 0x4 and of record 1 is 0x2
    let shdr_end = v.len();
    let rec = |i: usize| shdr_end - 46 * (3 - i) + 44;
    v[rec(0)] = 4;
    v[rec(1)] = 2;
    let bank = Bank::raw(file("pair", &v));
    assert!(bank.load(1));
    assert_eq!(bank.get(1).unwrap().zones.len(), 1);
    let x = play(&bank, &recorded(1), 69, 0.5);
    let one = rms(&x[RATE as usize / 4..]);
    assert!(one > 0.02 && one < 0.4, "one side, not two summed: {one}");
}

#[test]
fn exclusive_classes_cut_each_other_and_the_kit_ignores_note_off() {
    // class 1 on the one zone: the second note cuts the first
    let mut z = Z::new(0, (0, 127));
    z.gens.push((57, 1));
    let bank = Bank::raw(file("excl", &build(&[S { data: sine(440.0, 0.5, 0.5), rate: SRATE, root: 69, looped: Some((0, 17_600)) }], &[z], &[(128, 0), (0, 0)], false)));
    assert!(bank.load(1) && bank.load(gm::KIT));
    let mut s = Synth::with_bank(RATE, bank.clone());
    s.jump_to(recorded(1));
    s.event(NoteEvent::NoteOn { key: 60, velocity: 100 });
    let (mut l, mut r) = (vec![0.0; 4800], vec![0.0; 4800]);
    s.render(&mut l, &mut r);
    s.event(NoteEvent::NoteOn { key: 62, velocity: 100 });
    s.render(&mut l, &mut r);
    s.render(&mut l, &mut r);
    assert_eq!(s.active_voices(), 1, "the first note was cut by the second of its class");
    // the kit: note off does not stop a hit
    let mut k = Synth::with_bank(RATE, bank);
    k.jump_to(recorded(gm::KIT));
    k.event(NoteEvent::NoteOn { key: 60, velocity: 100 });
    k.event(NoteEvent::NoteOff { key: 60 });
    k.render(&mut l, &mut r);
    assert_eq!(k.active_voices(), 1);
}

#[test]
fn the_instrument_setting_is_a_choice_that_is_never_smoothed() {
    let p = &super::params::PARAMS[index("instrument")];
    assert_eq!((p.section, p.default, p.min), ("Source", 0.0, 0.0));
    assert_eq!(super::params::PARAMS[0].id, "instrument", "first row of the panel");
    let mut s = Sound::default();
    s.set(index("instrument"), 24.6);
    assert_eq!(s.instrument(), 25);
    assert_eq!(p.show(25.0), "Classical guitar");
    // old preset text has no instrument: it loads as the synth
    let old = super::preset::parse("shape = 0.3\nbrightness = 0.5\n");
    assert_eq!(old.sound.instrument(), 0);
    // the synth takes a new instrument for the next note at once
    let bank = sine_bank("inst-switch", false);
    assert!(bank.load(1));
    let (bank2, mut sound0) = (bank.clone(), recorded(0));
    sound0.set(index("shape"), 0.0);
    let mut syn = Synth::with_bank(RATE, bank);
    syn.jump_to(recorded(0));
    syn.set_sound(recorded(1));
    syn.event(NoteEvent::NoteOn { key: 69, velocity: 100 });
    let (mut l, mut r) = (vec![0.0; 32], vec![0.0; 32]);
    syn.render(&mut l, &mut r);
    syn.set_sound(recorded(0)); // a sounding voice keeps its source
    let (mut l, mut r) = (vec![0.0; 48_000], vec![0.0; 48_000]);
    syn.render(&mut l, &mut r);
    // The two are as loud as each other: told apart by their samples.
    let far = |x: &[f32]| rms(&l[40_000..].iter().zip(x).map(|(a, b)| a - b).collect::<Vec<_>>());
    let (rec, osc) = (play(&bank2, &recorded(1), 69, 1.0), play(&bank2, &sound0, 69, 1.0));
    let level = rms(&rec[40_000..]);
    assert!((rms(&l[40_000..]) - level).abs() < level * 0.02, "the voice went on with the recording: {} vs {level}", rms(&l[40_000..]));
    assert!((32..200).map(|i| far(&rec[40_000 + i..])).fold(9.0, f32::min) < 0.2 * (32..200).map(|i| far(&osc[40_000 + i..])).fold(9.0, f32::min).max(level * 0.1), "and with its wave");
}

#[test]
fn a_block_made_with_the_oscillator_renders_again_once_its_instrument_is_ready_and_an_export_waits_for_it() {
    use super::{bank::TEST_BANK, render, Note};
    use crate::core::{model::{Project, Track}, task::TaskCtl};
    let real = sine_bank("rerender", false);
    let sound = recorded(1);
    let notes = vec![Note { start: 0, len: 24_000, key: 69, velocity: 100, bend: Default::default() }];
    let install = |b: Option<Arc<Bank>>| TEST_BANK.with(|t| *t.borrow_mut() = b);
    // The instrument is not there: the oscillator stands in, and nothing is stale (there is nothing better to render).
    install(Some(Bank::raw(PathBuf::from("Z:/nowhere/bank.sf2"))));
    let mut p = Project { sample_rate: RATE, channels: 2, tracks: vec![Track::new_instrument("Keys", "x", sound)], ..Default::default() };
    p.tracks[0].blocks.push(render::test_block(RATE, 2, 0, 24_000, notes.clone(), sound));
    let (id, stand_in) = (p.tracks[0].blocks[0].source.id, p.tracks[0].blocks[0].source.data.clone());
    assert!(p.tracks[0].blocks[0].source.notes.as_ref().unwrap().stand_in);
    assert!(rms(&stand_in[0]) > 0.01, "never silence");
    assert!(render::stale(&p).is_empty());
    // The instrument is ready (on disk, decoded): the block is stale, and refresh renders it with the recording.
    install(Some(real.clone()));
    assert!(real.load(1));
    assert_eq!(render::stale(&p).len(), 1);
    render::refresh(&mut p, &TaskCtl::default()).unwrap();
    let after = &p.tracks[0].blocks[0].source;
    assert!(render::stale(&p).is_empty() && !after.notes.as_ref().unwrap().stand_in);
    assert_ne!(after.id, id);
    assert_eq!((after.len(), p.tracks[0].blocks[0].len), (p.tracks[0].blocks[0].source.len(), 24_000), "offsets and lengths stay");
    let apart = |a: &[f32], b: &[f32]| rms(&a.iter().zip(b).map(|(a, b)| a - b).collect::<Vec<_>>());
    let [recording, _] = render::notes(&sound, &notes, RATE, RATE as u64);
    assert!(apart(&after.data[0], &stand_in[0]) > rms(&stand_in[0]) * 0.1 && apart(&after.data[0], &recording) < 1e-4, "and it sounds like the recording now");
    // An offline render waits for a bank that is on disk but not decoded yet: no stand-in in an export.
    let cold = sine_bank("cold", false);
    install(Some(cold.clone()));
    assert!(!cold.is_ready(1));
    let [l, _] = render::notes(&sound, &notes, RATE, 4800);
    assert!(cold.is_ready(1) && rms(&l[2400..20_000]) > 0.02, "the render decoded the instrument and used it");
    install(None);
}

#[test]
fn a_zone_delay_keeps_it_silent_then_starts_it_at_full_level_even_with_no_attack() {
    let s = S { data: sine(440.0, 0.5, 0.5), rate: SRATE, root: 69, looped: Some((0, 20_000)) };
    let mut z = Z::new(0, (0, 127));
    z.gens.push((33, -3986)); // delay volume envelope: 0.1 s
    let bank = Bank::raw(file("delay", &build(&[s], &[z], &[(0, 0)], false)));
    assert!(bank.load(1));
    let x = play(&bank, &recorded(1), 69, 0.5);
    let at = |a: f32, b: f32| rms(&x[(a * RATE as f32) as usize..(b * RATE as f32) as usize]);
    assert!(at(0.0, 0.08) < 0.001, "silent during the delay: {}", at(0.0, 0.08));
    assert!(at(0.2, 0.4) > 0.02, "sounds after it: {}", at(0.2, 0.4));
}

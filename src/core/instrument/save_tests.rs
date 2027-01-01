//! What a long mouse take costs the autosave, alone and with a history of sound changes.

use super::{mouse, params::index, take::NoteTake, NoteEvent, NoteSrc, Sound};
use crate::core::{
    model::{Block, Project, Source, SourceInfo, Track},
    session,
};
use std::{sync::Arc, time::Instant};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn f(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
    fn n(&mut self, n: usize) -> usize {
        (self.next() >> 20) as usize % n
    }
}

/// `n` looks (4 ms each) at a mouse played at random: singing, strings, pin, wheel.
fn mouse_ticks(seed: u64, n: usize) -> Vec<Vec<NoteEvent>> {
    let mut g = Rng(seed * 104_729 + 3);
    let mut p = mouse::Player::default();
    let (mut x, mut y, mut tx, mut ty) = (0.5f32, 0.5f32, 0.5f32, 0.5f32);
    let mut down = [0usize; 3];
    (0..n)
        .map(|i| {
            if g.n(40) == 0 {
                (tx, ty) = (g.f(), g.f());
            }
            x += (tx - x) * 0.08;
            y += (ty - y) * 0.08;
            let mut b = 0;
            for (k, d) in down.iter_mut().enumerate() {
                if *d > 0 {
                    *d -= 1;
                    b |= 1 << k;
                } else if g.n(120) == 0 {
                    *d = 2 + g.n(250);
                }
            }
            let wheel = if g.n(25) == 0 { if g.n(2) == 0 { 1.0 } else { -1.0 } } else { 0.0 };
            p.step(&mouse::Mouse { x, y, buttons: b, wheel, on_pin: g.n(4) == 0 }, i as f64 * 4.0)
        })
        .collect()
}

fn take_of(ticks: &[Vec<NoteEvent>]) -> Source {
    let dir = session::tests::dir("savecost take");
    let mut t = NoteTake::begin(&dir, 1, 0, 48_000).unwrap();
    for (i, ev) in ticks.iter().enumerate() {
        ev.iter().for_each(|e| t.event(*e, i as u64 * 192));
    }
    let len = ticks.len() as u64 * 192;
    let f = t.finish(len);
    f.discard();
    session::clear(&dir);
    Source::note(48_000, 2, len + 4 * 48_000, SourceInfo::default(), NoteSrc { notes: f.notes, moves: f.moves.into(), sound: Sound::default(), voice: None, stand_in: false, frozen: None })
}

/// Saves a song of `ticks` looks with `steps` changes of a sound knob behind it, as `render::refresh` makes them (a new source of the same
/// events each), and opens it again. Gives the size of the index.
fn save(name: &str, ticks: usize, steps: usize) -> u64 {
    let s = take_of(&mouse_ticks(5, ticks));
    let project = |x: usize| {
        let mut n = (**s.notes.as_ref().unwrap()).clone();
        n.sound.set(index("brightness"), x as f32 / 100.0);
        let s = Source::note(s.rate, 2, s.len(), s.info.clone(), n);
        let b = Block { offset: 0, start: 0, len: s.len(), source: Arc::new(s), fx: None, name: None };
        Project { sample_rate: 48_000, channels: 2, tracks: vec![Track::new("t", vec![b])], ..Default::default() }
    };
    let undo: Vec<Project> = (0..steps).map(project).collect();
    let now = project(steps);
    let d = session::tests::dir(&format!("savecost {name}"));
    let a = Instant::now();
    let pre = session::prepare(&Default::default(), &now, undo.iter().map(|p| (p, &[][..])), std::iter::empty()).unwrap();
    let window = a.elapsed();
    let a = Instant::now();
    pre.write(&d).unwrap();
    let write = a.elapsed();
    let size = std::fs::metadata(d.join(session::INDEX)).unwrap().len();
    let a = Instant::now();
    let back = session::restore(&d).unwrap().unwrap();
    println!("SAVE {name}: {} events, window {window:?}, write {write:?}, index {:.2} MB, reopen {:?}", s.notes.as_ref().unwrap().moves.len(), size as f64 / 1e6, a.elapsed());
    assert_eq!(back.undo.len(), steps);
    for (a, b) in back.undo.iter().map(|u| &u.0).chain([&back.project]).zip(undo.iter().chain([&now])) {
        assert!(a.tracks[0].blocks[0].notes() == b.tracks[0].blocks[0].notes(), "every step has its events and its own sound");
    }
    session::clear(&d);
    size
}

/// E3: each sound change wrote every event of the take again. Twenty of them must not even double the file.
#[test]
fn the_steps_of_a_sound_knob_do_not_write_the_take_again() {
    let (one, many) = (save("one", 3000, 0), save("steps", 3000, 20));
    assert!(many < one * 2, "{one} bytes alone, {many} with 20 steps");
}

/// 3 min of mouse play (run with `--profile fast -- --ignored --nocapture`).
#[test]
#[ignore]
fn three_minutes_of_mouse_play() {
    save("3 min", 45_000, 0);
    save("3 min, 20 steps", 45_000, 20);
}

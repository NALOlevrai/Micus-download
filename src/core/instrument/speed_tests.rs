//! How long takes keep NALO waiting: `cargo test --profile fast --lib speed_tests -- --ignored --nocapture --test-threads 1`.
//! With `MICUS_REF` set to a folder, the audio of every sound is kept there the first time and compared the next ones; `MICUS_ONLY` names some of them.

use super::{preset, render, Note, Sound, TAIL_SECS};
use crate::core::{
    edit,
    editor::Editor,
    model::{Project, Track},
    session::UiState,
    sys::TempDir,
    task::TaskCtl,
};
use std::time::Instant;

const RATE: u32 = 48_000;

/// What a hand plays: a bass, a soft chord of three and a melody over them, `secs` long.
fn song(secs: u64) -> Vec<Note> {
    let beat = RATE as u64 / 2;
    let mut out = Vec::new();
    for b in 0..secs * 2 {
        let mut add = |len: u64, key: u8, velocity: u8| out.push(Note { start: b * beat, len, key, velocity, bend: Default::default() });
        if b % 4 == 0 {
            add(beat * 4 - 2000, 36 + (b / 4 % 3) as u8 * 2, 90);
            [60, 64, 67].into_iter().for_each(|k| add(beat * 4 - 2000, k + (b / 4 % 3) as u8 * 2, 70));
        }
        add(beat - 1000, 72 + (b * 5 % 12) as u8, 110);
    }
    out
}

#[test]
#[ignore = "a measure"]
fn speed_of_each_sound() {
    let (secs, dir) = (8, std::env::var_os("MICUS_REF").map(std::path::PathBuf::from));
    let only = std::env::var("MICUS_ONLY").unwrap_or_default();
    let mut all: Vec<(f64, String)> = preset::factory_names()
        .filter(|n| only.is_empty() || only.split(',').any(|o| o == *n))
        .map(|name| {
            let (sound, notes) = (preset::factory(name).unwrap(), song(secs));
            render::notes(&sound, &notes[..1], RATE, 0); // its recording is read once
            let mut out = Default::default();
            let ms = (0..3).map(|_| {
                let t = Instant::now();
                out = render::notes(&sound, &notes, RATE, RATE as u64 * 2);
                t.elapsed().as_secs_f64() * 1000.0 / (secs + 2) as f64
            }).fold(f64::MAX, f64::min);
            let mut line = format!("{ms:7.1} ms/s  {name}");
            if let Some(d) = &dir {
                let path = d.join(format!("{name}.f32"));
                let now: Vec<f32> = out.concat();
                match std::fs::read(&path) {
                    Ok(b) => {
                        let old: Vec<f32> = b.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
                        let sum = |f: &dyn Fn(usize) -> f32| (0..old.len()).map(|i| (f(i) as f64).powi(2)).sum::<f64>();
                        let most = (0..old.len()).map(|i| (now[i] - old[i]).abs()).fold(0.0, f32::max);
                        line += &format!("  against before: {:.0} dB, most {:.0} dBFS", 10.0 * (sum(&|i| now[i] - old[i]) / sum(&|i| old[i])).log10(), 20.0 * most.log10());
                    }
                    Err(_) => std::fs::write(&path, now.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).unwrap(),
                }
            }
            (ms, line)
        })
        .collect();
    all.sort_by(|a, b| b.0.total_cmp(&a.0));
    all.iter().for_each(|(_, l)| println!("{l}"));
    println!("median {:.1} ms/s over {}", all[all.len() / 2].0, all.len());
}

fn take(p: &Project, sound: Sound, secs: u64) -> Project {
    let mut p = p.clone();
    p.tracks.push(Track::new_instrument("Keys", "", sound));
    let t = p.tracks.len() - 1;
    edit::add_note_take(&p, t, 0, secs * RATE as u64, crate::core::model::next_id(), song(secs), Vec::new(), None, &Default::default(), "take", &TaskCtl::default()).unwrap().project
}

#[test]
#[ignore = "a measure"]
fn speed_of_opening_and_stopping() {
    println!("tail {TAIL_SECS} s");
    let empty = Project { sample_rate: RATE, channels: 2, tracks: Vec::new(), ..Default::default() };
    for (what, names) in [("light", ["Soft lead", "Toy piano", "Arcade", "Rubber bass"]), ("heavy", ["Crystal", "String machine", "Sunrise", "Synth choir"])] {
        crate::core::kept::TEST_DIR.with(|d| *d.borrow_mut() = None);
        for mins in [1, 5] {
            let t = Instant::now();
            take(&empty, preset::factory(names[0]).unwrap(), mins * 60);
            println!("{what}: {} stopped after {mins} min, there after {:.2} s", names[0], t.elapsed().as_secs_f64());
            let (sound, secs, ahead) = (preset::factory(names[0]).unwrap(), mins * 60, render::Ahead::default());
            ahead.follow(sound, 2, (song(secs), Vec::new()), RATE, (secs - 3) * RATE as u64);
            std::thread::sleep(std::time::Duration::from_millis(50));
            ahead.frames();
            let mut p = empty.clone();
            p.tracks.push(Track::new_instrument("Keys", "", sound));
            let t = Instant::now();
            edit::add_note_take(&p, 0, 0, secs * RATE as u64, 1, song(secs), Vec::new(), None, &ahead, "take", &TaskCtl::default()).unwrap();
            println!("{what}: the same, rendered while it was recorded: {:.2} s", t.elapsed().as_secs_f64());
        }
        let p = super::sounds_tests::each(&names, |n| take(&empty, preset::factory(n).unwrap(), 180).tracks).into_iter().flatten().fold(empty.clone(), |mut p, t| {
            p.tracks.push(t);
            p
        });
        let dir = TempDir::new("speed").unwrap();
        Editor::new(p, Some(dir.0.clone())).save_session(&UiState::default()).unwrap();
        let kept = TempDir::new("speed-kept").unwrap();
        for turn in ["nothing kept", "kept"] {
            crate::core::kept::TEST_DIR.with(|d| *d.borrow_mut() = Some(kept.0.clone()));
            let t = Instant::now();
            let (mut ed, _) = Editor::restore(dir.0.clone()).unwrap().unwrap();
            while !ed.project().is_loaded() {
                ed.poll();
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            println!("{what}: 4 takes of 3 min open after {:.2} s ({turn})", t.elapsed().as_secs_f64());
            while std::fs::read_dir(&kept.0).unwrap().flatten().filter(|f| f.path().extension().is_none()).count() < 4 {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    }
}

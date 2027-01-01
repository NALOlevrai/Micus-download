//! Blocks of notes made sound, and back (`edit::to_sound`, `edit::to_notes`).

use super::{params::index, render, sample::Samples, Instrument, Note, Sound};
use crate::core::{
    detect,
    edit::{self, Edit},
    editor::Editor,
    effects::{chain::add_default, offered_on, VoiceSet},
    model::{Block, Project, Source, SourceInfo, Track},
    pack,
    render::render as mix,
    session::{self, UiState, INDEX},
    task::TaskCtl,
};
use std::{path::PathBuf, sync::Arc, time::Duration};

const RATE: u32 = 48_000;

fn note(start: u64, key: u8) -> Note {
    Note { start, len: 9000, key, velocity: 100, bend: Default::default() }
}

fn notes() -> Vec<Note> {
    vec![note(0, 60), note(12_000, 64), note(24_000, 67), note(36_000, 72)]
}

fn sound(v: f32) -> Sound {
    let mut s = Sound::default();
    s.set(index("brightness"), v);
    s.set(index("shape"), 1.0 - v);
    s
}

fn keys(name: &str, sound: Sound, at: &[u64]) -> Track {
    let blocks = at.iter().map(|&at| render::test_block(RATE, 2, at, 48_000, notes(), sound)).collect();
    Track { blocks, ..Track::new_instrument(name, "Soft piano", sound) }
}

/// Track 0 is audio, track 1 has two takes of `notes()`.
fn song() -> Project {
    let mut p = Project::from_source(edit::tests::ramp(RATE, 2, 3000));
    p.tracks.push(keys("Keys", sound(0.9), &[1000, 60_000]));
    p
}

fn fresh(e: Option<Edit>) -> Project {
    let mut p = e.expect("something to do").project;
    render::refresh(&mut p, &TaskCtl::default()).unwrap();
    for s in p.sources().iter().filter(|s| !s.is_loaded()) {
        p.replace_source(&Arc::new(session::load(s, &TaskCtl::default()).unwrap()));
    }
    render::refresh(&mut p, &TaskCtl::default()).unwrap();
    assert!(p.is_loaded() && !render::pending(&p));
    p
}

fn heard(p: &Project, t: usize) -> Vec<Vec<f32>> {
    let one = Project { tracks: vec![p.tracks[t].clone()], ..p.clone() };
    mix(&one, 0..one.len())
}

fn wait(ed: &mut Editor) {
    while ed.is_locked() || ed.is_rendering() || ed.is_loading() {
        if let Some(r) = ed.poll() {
            r.unwrap();
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn dir(name: &str) -> PathBuf {
    let d = crate::core::sys::test_root().join(format!("micus-test-frozen {name} é"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// An instrument that plays a sample kept in `dir`, as "Use as sample" makes one.
fn sampled(dir: &std::path::Path, level: f32) -> Sound {
    let s = Source::new(RATE, vec![(0..24_000).map(|i| level * (i as f32 * 0.05).sin()).collect(); 2], SourceInfo::default());
    let mut sound = Sound::default();
    sound.pick_sample(Samples::global().intern(&session::sample_ref(&s, 0, 24_000, dir, &TaskCtl::default()).unwrap()));
    sound
}

#[test]
fn a_block_made_sound_keeps_its_sound_and_the_others_follow_the_track() {
    let p = song();
    let q = fresh(edit::to_sound(&p, &[(1, 0)]));
    let [a, b] = [&q.tracks[1].blocks[0], &q.tracks[1].blocks[1]];
    assert!(a.notes().is_none() && a.frozen().is_some() && b.notes().is_some() && b.frozen().is_none());
    assert_eq!(heard(&q, 1), heard(&p, 1), "nothing changes for the ear");
    assert!(edit::to_sound(&q, &[(0, 0), (1, 0)]).is_none(), "audio and a block that is sound already have nothing to do");
    assert!(edit::to_notes(&q, &[(0, 0), (1, 1)]).is_none());
    // Another instrument on the track.
    let mut r = q.clone();
    r.tracks[1].instrument.sound = sound(0.1);
    render::refresh(&mut r, &TaskCtl::default()).unwrap();
    assert_eq!(r.tracks[1].blocks[0].source.data, a.source.data);
    assert_ne!(r.tracks[1].blocks[1].source.data, b.source.data);
    // Rendered with the oscillator while its instrument was not there: it renders again with its own sound, not the track's.
    let mut late = r.clone();
    let old = late.tracks[1].blocks[0].source.clone();
    let waiting = super::NoteSrc { stand_in: true, ..(**old.notes.as_ref().unwrap()).clone() };
    late.tracks[1].swap_source(old.id, &Arc::new(old.with_notes(waiting)));
    assert_eq!(render::stale(&late).len(), 1);
    render::refresh(&mut late, &TaskCtl::default()).unwrap();
    let n = late.tracks[1].blocks[0].frozen().unwrap();
    assert!(!n.stand_in && n.sound == sound(0.9) && late.tracks[1].blocks[0].source.data == a.source.data);
    // Back to notes it plays what the track plays now.
    let back = fresh(edit::to_notes(&r, &[(1, 0)]));
    assert_eq!((back.tracks[1].instrument.sound, back.tracks[1].blocks[0].notes().unwrap().sound), (sound(0.1), sound(0.1)));
    assert_eq!(back.tracks[1].blocks[0].source.data, r.tracks[1].blocks[1].source.data);
}

#[test]
fn a_sound_changed_a_moment_ago_is_the_one_kept() {
    let mut p = song();
    p.tracks[1].instrument.sound = sound(0.1); // not rendered yet
    let now = fresh(edit::to_sound(&p, &[(1, 0)]));
    render::refresh(&mut p, &TaskCtl::default()).unwrap();
    assert_eq!(now.tracks[1].blocks[0].source.data, p.tracks[1].blocks[0].source.data);
}

#[test]
fn several_blocks_are_one_undo_step_each_way() {
    let mut p = song();
    p.tracks.push(keys("Bass", sound(0.3), &[0]));
    let mut ed = Editor::new(p, None);
    let picks = [(0, 0), (1, 0), (1, 1), (2, 0)];
    let count = |ed: &Editor| ed.project().tracks.iter().flat_map(|t| &t.blocks).filter(|b| b.frozen().is_some()).count();
    let was = heard(ed.project(), 1);
    ed.apply(edit::to_sound(ed.project(), &picks).unwrap()).unwrap();
    wait(&mut ed);
    assert_eq!(count(&ed), 3);
    ed.apply(edit::to_notes(ed.project(), &picks).unwrap()).unwrap();
    wait(&mut ed);
    assert_eq!((count(&ed), heard(ed.project(), 1) == was), (0, true));
    for (undo, want) in [(true, 3), (true, 0), (false, 3), (false, 0)] {
        if undo { ed.undo() } else { ed.redo() }.unwrap().unwrap();
        wait(&mut ed);
        assert_eq!(count(&ed), want);
        assert_eq!(heard(ed.project(), 1), was);
    }
}

#[test]
fn the_tools_of_audio_work_on_it() {
    let p = fresh(edit::to_sound(&song(), &[(1, 0), (1, 1)]));
    let was = heard(&p, 1);
    // Trim, volume and fade in.
    let trimmed = edit::trim_block(&p, 1, 0, true, 13_000).unwrap().project;
    assert_eq!((trimmed.tracks[1].blocks[0].offset, trimmed.tracks[1].blocks[0].start), (13_000, 12_000));
    assert_eq!(heard(&trimmed, 1)[0][20_000..40_000], was[0][20_000..40_000]);
    for key in ["amplify", "fade-in", "reverse", "speed", "pitch", "eq", "echo", "denoise"] {
        let q = fresh(edit::set_fx(&p, &[(1, 0)], |f| match key {
            "speed" => f.chain.set(key, vec![2.0]),
            "amplify" => crate::core::effects::chain::set_value(f, key, 0, -6.0, RATE),
            _ => add_default(f, key, RATE),
        }));
        let b = &q.tracks[1].blocks[0];
        assert!(b.frozen().is_some() && (heard(&q, 1) != was || matches!(key, "pitch" | "eq")), "{key}");
        assert_eq!(b.len == 24_000, key == "speed");
        if key == "reverse" {
            assert!(b.source.data[0][..48_000].iter().rev().zip(&p.tracks[1].blocks[0].source.data[0]).all(|(a, b)| (a - b).abs() < 1e-6));
        }
    }
    // Clicks: found in it (never in a block of notes), repaired on it.
    let mut hurt = p.clone();
    let old = hurt.tracks[1].blocks[0].source.clone();
    let mut data = old.data.clone();
    data.iter_mut().for_each(|c| c[20_000] += 0.9);
    hurt.tracks[1].swap_source(old.id, &Arc::new(old.with_data(data)));
    let found = detect::clicks_under(&hurt, 1, 0..hurt.len(), &TaskCtl::default()).unwrap();
    assert!(found.iter().any(|f| f.click.range.contains(&21_000)), "{:?}", found.iter().map(|f| f.click.range.clone()).collect::<Vec<_>>());
    assert!(detect::repair_found(&hurt, &found).is_some_and(|e| e.project.tracks[1].blocks[0].fx.is_some()));
    // Silences: the gap between the two blocks.
    let gaps = detect::silences(&detect::loudness(&p.tracks[1]), p.tracks[1].len(), -50.0, 5000);
    assert!(gaps.iter().any(|g| g.contains(&55_000)), "{gaps:?}");
    // A sample of it.
    let d = dir("tools");
    let r = session::sample_ref(&p.tracks[1].blocks[0].source, 0, 4800, &d, &TaskCtl::default()).unwrap();
    assert_eq!(r.channels_data(&TaskCtl::default()).unwrap()[0], p.tracks[1].blocks[0].source.data[0][..4800]);
}

/// The pieces of a block come back at their place: the same samples as if it had been notes all along.
#[test]
fn pieces_cut_trimmed_moved_and_copied_get_their_own_notes_back() {
    let p = song();
    // Each step on the block of notes, and on the same block made sound: To notes gives the first one's.
    let steps = |p: &Project| {
        let p = edit::split_at(p, &[1], 1000 + 12_000).unwrap().project;
        let p = edit::split_at(&p, &[1], 1000 + 30_000).unwrap().project;
        let p = edit::trim_block(&p, 1, 1, false, 1000 + 20_000).unwrap().project;
        let p = edit::move_block_to(&p, 1, 0, 1, 200_000, false).unwrap().0.project; // the first piece, at the end
        let last = p.tracks[1].blocks.len() - 1;
        let p = edit::move_blocks(&p, &[(1, last)], 50_000, true).unwrap().0.project;
        let clips = edit::copy_spans(&p, &[(1, 31_000..49_000)]);
        edit::paste(&p, 1, 400_000, &clips, &TaskCtl::default()).unwrap().project
    };
    let want = steps(&p);
    let made = steps(&fresh(edit::to_sound(&p, &[(1, 0)])));
    assert_eq!(edit::tests::layout(&made), edit::tests::layout(&want));
    let picks: Vec<_> = (0..made.tracks[1].blocks.len()).map(|i| (1, i)).collect();
    // One piece alone first: the others stay sound.
    let one = fresh(edit::to_notes(&made, &picks[1..2]));
    assert_eq!(one.tracks[1].blocks.iter().filter(|b| b.frozen().is_some()).count(), made.tracks[1].blocks.iter().filter(|b| b.frozen().is_some()).count() - 1);
    let back = fresh(edit::to_notes(&made, &picks));
    assert_eq!(edit::tests::layout(&back), edit::tests::layout(&want));
    assert_eq!(heard(&back, 1), heard(&want, 1));
    for (a, b) in back.tracks[1].blocks.iter().zip(&want.tracks[1].blocks) {
        assert_eq!((a.start, a.len, &a.notes().unwrap().notes), (b.start, b.len, &b.notes().unwrap().notes));
    }
}

#[test]
fn effects_stay_both_ways_and_a_reversed_or_faster_piece_stays_so() {
    let p = song();
    let p = edit::split_at(&p, &[1], 1000 + 24_000).unwrap().project;
    let p = fresh(edit::set_fx(&p, &[(1, 0), (1, 1)], |f| {
        f.chain.set("speed", vec![2.0]);
        f.chain.set("reverse", vec![]);
        f.chain.set("echo", vec![40.0]);
    }));
    let sound = fresh(edit::to_sound(&p, &[(1, 0), (1, 1)]));
    assert_eq!((edit::tests::layout(&sound), heard(&sound, 1)), (edit::tests::layout(&p), heard(&p, 1)));
    let back = fresh(edit::to_notes(&sound, &[(1, 0), (1, 1)]));
    assert_eq!((edit::tests::layout(&back), heard(&back, 1)), (edit::tests::layout(&p), heard(&p, 1)));
    // Taken off after: the notes are where they were.
    let bare = fresh(edit::set_fx(&back, &[(1, 0)], |f| f.chain.0.clear()));
    let b = &bare.tracks[1].blocks[0];
    assert_eq!((b.offset, b.start, b.len, b.fx.is_none(), b.notes().unwrap().notes.len()), (1000, 0, 24_000, true, 4));
}

#[test]
fn a_track_without_an_instrument_takes_the_one_the_notes_had() {
    let p = fresh(edit::to_sound(&song(), &[(1, 0)]));
    // On the audio track.
    let moved = edit::move_block_to(&p, 1, 0, 0, 10_000, false).unwrap().0.project;
    let i = moved.tracks[0].blocks.iter().position(|b| b.frozen().is_some()).unwrap();
    assert_eq!(moved.tracks[0].instrument, Instrument::default());
    let alone = |p: &Project| Track { blocks: vec![p.tracks[0].blocks[i].clone()], ..p.tracks[0].clone() };
    assert!(offered_on(&alone(&moved)).contains(&"echo"), "a track of such blocks alone is a track of audio");
    let back = fresh(edit::to_notes(&moved, &[(0, i)]));
    assert!(!offered_on(&alone(&back)).contains(&"echo"));
    assert_eq!(back.tracks[0].instrument, p.tracks[1].instrument);
    assert_eq!(back.tracks[0].blocks[i].source.data, p.tracks[1].blocks[0].source.data);
    // A robot voice sings with its track's instrument: that one stays.
    let mut robot = moved.clone();
    robot.tracks[0].voice = Some(VoiceSet::of(3, 100.0));
    assert_eq!(edit::to_notes(&robot, &[(0, i)]).unwrap().project.tracks[0].instrument, Instrument::default());
    // The voice of a track is for what is sung, not for a take: it does not touch this block.
    let voice = fresh(Some(Edit { project: robot, changes: vec![] }));
    assert_eq!(voice.tracks[0].blocks[i].source.data, p.tracks[1].blocks[0].source.data);
}

#[test]
fn it_is_saved_with_the_song_and_an_older_micus_refuses_it() {
    let d = dir("save");
    let mut p = song();
    let first = sampled(&d, 0.5);
    p.tracks[1].instrument = Instrument::new("Mine", first);
    render::refresh(&mut p, &TaskCtl::default()).unwrap();
    let copy = Samples::global().reference(first.sample()).unwrap().path;
    let mut ed = Editor::new(p, Some(d.clone()));
    ed.save_session(&UiState::default()).unwrap();
    let version = || std::fs::read_to_string(d.join(INDEX)).unwrap().lines().next().unwrap().to_string();
    assert!(["version = 3", "version = 4"].contains(&version().as_str()), "a song without one opens in an older Micus: {}", version());
    ed.apply(edit::to_sound(ed.project(), &[(1, 0)]).unwrap()).unwrap();
    wait(&mut ed);
    // The track plays something else from now on: only the block needs the sample.
    let mut q = ed.project().clone();
    q.tracks[1].instrument = Instrument::new("Soft piano", sound(0.2));
    ed.apply(Edit { project: q, changes: vec![] }).unwrap();
    wait(&mut ed);
    ed.save_session(&UiState::default()).unwrap();
    assert_eq!(version(), "version = 6");
    let was = heard(ed.project(), 1);
    // The current state alone, as after two hundred more steps: the cleanup keeps the sample.
    let alone = |p: &Project| session::save(&d, &UiState::default(), p, std::iter::empty(), std::iter::empty()).unwrap();
    let (mut back, _) = Editor::restore(d.clone()).unwrap().unwrap();
    wait(&mut back);
    let b = |ed: &Editor| ed.project().tracks[1].blocks[0].clone();
    assert_eq!((b(&back).frozen().unwrap().sound, b(&back).frozen().unwrap().frozen.as_deref()), (first, Some("Mine")));
    assert!(back.project().tracks[1].blocks[1].notes().is_some(), "the other take of the same notes is not one");
    alone(back.project());
    assert!(copy.is_file());
    let (mut again, _) = Editor::restore(d.clone()).unwrap().unwrap();
    wait(&mut again);
    assert_eq!(heard(again.project(), 1), was);
    // Undo steps come back too.
    for _ in 0..2 {
        back.undo().unwrap().unwrap();
        wait(&mut back);
    }
    assert!(b(&back).notes().is_some());
    // What a Micus that knows less says.
    let text = std::fs::read_to_string(d.join(INDEX)).unwrap().replace("version = 6", "version = 99");
    std::fs::write(d.join(INDEX), text).unwrap();
    assert!(session::restore(&d).err().unwrap().to_string().contains("newer Micus"));
}

#[test]
fn it_travels_in_a_micus_file_with_the_sample_it_plays() {
    let d = dir("pack");
    let mut p = song();
    p.tracks[1].instrument = Instrument::new("Mine", sampled(&d, 0.4));
    let mut p = fresh(edit::to_sound(&p, &[(1, 0)]));
    p.tracks[1].instrument = Instrument::new("Soft piano", sound(0.2));
    render::refresh(&mut p, &TaskCtl::default()).unwrap();
    let file = d.join("song.micus");
    pack::export(&p, None, &file, &TaskCtl::default()).unwrap();
    let copy = Samples::global().reference(p.tracks[1].blocks[0].frozen().unwrap().sound.sample()).unwrap().path;
    std::fs::remove_file(copy).unwrap(); // another PC
    let folder = pack::open(&file, &d.join("songs"), &TaskCtl::default()).unwrap();
    let (mut ed, _) = Editor::restore(folder.clone()).unwrap().unwrap();
    wait(&mut ed);
    let n = ed.project().tracks[1].blocks[0].frozen().unwrap().clone();
    assert!(Samples::global().reference(n.sound.sample()).unwrap().path.starts_with(&folder));
    let (a, b) = (heard(&p, 1), heard(ed.project(), 1));
    let worst = a[0].iter().zip(&b[0]).fold(0.0f32, |m, (x, y)| m.max((x - y).abs()));
    assert!(a[0].len() == b[0].len() && worst < 1e-3, "{worst}");
    // A path on another machine's share is taken out of a crafted file.
    let text = std::fs::read_to_string(folder.join(INDEX)).unwrap();
    let name = Samples::global().reference(n.sound.sample()).unwrap().path.file_name().unwrap().to_string_lossy().into_owned();
    let (safe, _) = session::unpack_index(&text.replace(&format!("\"{name}\""), r"'\\host\share\x.wav'")).unwrap();
    assert!(!safe.contains("share"));
}

/// Copied in one song, pasted in another one at a higher rate, on a track with another instrument.
#[test]
fn it_is_pasted_in_another_song_with_its_sound_and_its_notes() {
    let p = fresh(edit::to_sound(&song(), &[(1, 0)]));
    let clips = edit::copy_spans(&p, &[(1, 13_000..49_000)]);
    let mut other = Project::from_source(edit::tests::ramp(2 * RATE, 2, 3000));
    other.tracks[0].instrument = Instrument::new("Organ", sound(0.1));
    let q = fresh(edit::paste(&other, 0, 10_000, &clips, &TaskCtl::default()).ok());
    let b = q.tracks[0].blocks.last().unwrap().clone();
    let n = b.frozen().unwrap();
    assert_eq!((n.sound, b.start, b.len, n.notes[1].start, b.source.rate), (sound(0.9), 24_000, 72_000, 24_000, 2 * RATE));
    assert!(b.source.data[0].iter().any(|v| v.abs() > 0.01));
    let i = q.tracks[0].blocks.len() - 1;
    let back = fresh(edit::to_notes(&q, &[(0, i)]));
    let b: &Block = &back.tracks[0].blocks[i];
    assert_eq!((b.start, b.len, b.notes().unwrap().notes[1].start), (24_000, 72_000, 24_000));
    assert_eq!(back.tracks[0].instrument.sound, sound(0.9), "that track had audio only");
}

/// Everything at once, one edit after the other: a voice track and a track of notes, effects on blocks and on tracks, notes made sound, pieces moved
/// to another track, mono, notes back. Each step comes back by undo and by redo as it was, the song is the same reopened and in a `.micus` file, and
/// its export does not depend on how it is cut in stretches.
#[test]
fn voices_effects_and_notes_made_sound_live_together() {
    use crate::core::render::Chunks;
    let d = dir("together");
    let wave = |hz: f32| (0..RATE).map(|i| { let t = i as f32 / RATE as f32; 0.3 * (t * hz * std::f32::consts::TAU).sin() * (t * 9.0).sin().abs() }).collect::<Vec<f32>>();
    let mut p = Project::from_source(Arc::new(Source::new(RATE, vec![wave(220.0); 2], SourceInfo::default())));
    p.tracks[0].voice = Some(VoiceSet::of(1, 100.0));
    p.tracks.push(keys("Keys", sound(0.9), &[1000, 60_000]));
    let exported = |p: &Project, step: usize| {
        let mut chunks = Chunks::new(p, 0..p.len(), step);
        let mut out: Vec<Vec<f32>> = Vec::new();
        while let Some(c) = chunks.next_chunk() {
            out.resize(c.len(), Vec::new());
            out.iter_mut().zip(c).for_each(|(o, c)| o.extend_from_slice(c));
        }
        out
    };
    // What the window does after any edit: the stale takes and caches are made, and the song waits for them.
    let settle = |ed: &mut Editor| {
        ed.rerender_stale();
        wait(ed);
        assert!(ed.project().is_loaded() && !render::pending(ed.project()));
    };
    let mut ed = Editor::new(p, Some(d.clone()));
    settle(&mut ed);
    type Do = fn(&Project) -> Option<Edit>;
    fn on(p: &Project, f: impl Fn(&mut Project)) -> Option<Edit> {
        let mut project = p.clone();
        f(&mut project);
        Some(Edit { project, changes: vec![] })
    }
    let steps: [(&str, Do); 11] = [
        ("effects of the voice's block", |p| edit::set_fx(p, &[(0, 0)], |f| { f.chain.set("reverse", vec![]); f.chain.set("echo", vec![50.0]) })),
        ("effects of the voice's track", |p| on(p, |p| { p.tracks[0].fx.set("eq", vec![6.0, -3.0, 2.0]); p.tracks[0].fx.set("reverb", vec![40.0]) })),
        ("to sound", |p| edit::to_sound(p, &[(1, 0)])),
        ("effects of the notes' track", |p| on(p, |p| { p.tracks[1].fx.set("compressor", vec![70.0]); p.tracks[1].fx.set("pump", vec![60.0, 140.0]) })),
        ("another instrument", |p| on(p, |p| p.tracks[1].instrument = Instrument::new("Organ", sound(0.2)))),
        ("cut", |p| edit::split_at(p, &[1], 1000 + 24_000)),
        ("effects of a piece of it", |p| edit::set_fx(p, &[(1, 1)], |f| { f.chain.set("speed", vec![1.5]); f.chain.set("drive", vec![40.0]) })),
        ("that piece on the voice's track", |p| Some(edit::move_block_to(p, 1, 1, 0, 400_000, false)?.0)),
        ("the voice in mono", |p| edit::set_fx(p, &[(0, 0)], |f| f.chain.set("mono", vec![]))),
        ("another voice", |p| on(p, |p| p.tracks[0].voice = Some(VoiceSet::of(2, 80.0)))),
        ("back to notes", |p| edit::to_notes(p, &[(1, 0)])),
    ];
    let mut heard = vec![exported(ed.project(), 700)];
    for (name, step) in &steps {
        let e = step(ed.project()).unwrap_or_else(|| panic!("{name}: nothing to do"));
        ed.apply(e).unwrap();
        settle(&mut ed);
        heard.push(exported(ed.project(), 700));
        assert!(heard[heard.len() - 1] != heard[heard.len() - 2] || *name == "to sound" || *name == "cut", "{name}: nothing changed");
        assert!(heard[heard.len() - 1].iter().flatten().all(|x| x.is_finite() && x.abs() <= 1.0), "{name}");
    }
    let last = heard.len() - 1;
    assert_eq!(heard[2], heard[3], "to sound: nothing changes for the ear");
    let track = |ed: &Editor, t: usize| ed.project().tracks[t].clone();
    assert!(track(&ed, 0).blocks[1].frozen().is_some() && track(&ed, 1).blocks[0].notes().is_some());
    assert!(exported(ed.project(), 480) == heard[last], "however it is cut in stretches");
    ed.save_session(&UiState::default()).unwrap();
    let (mut again, _) = Editor::restore(d.clone()).unwrap().unwrap();
    settle(&mut again);
    assert!(exported(again.project(), 700) == heard[last], "reopened");
    // Its undo steps too, whose caches are made again.
    for i in (0..last).rev() {
        again.undo().unwrap().unwrap();
        settle(&mut again);
        let now = exported(again.project(), 700);
        assert!(now == heard[i], "undo to before {}: {} frames for {}", steps[i].0, now[0].len(), heard[i][0].len());
    }
    for i in 1..=last {
        again.redo().unwrap().unwrap();
        settle(&mut again);
        assert!(exported(again.project(), 700) == heard[i], "redo {}", steps[i - 1].0);
    }
    let file = d.join("song.micus");
    pack::export(ed.project(), None, &file, &TaskCtl::default()).unwrap();
    let (mut packed, _) = Editor::restore(pack::open(&file, &d.join("songs"), &TaskCtl::default()).unwrap()).unwrap().unwrap();
    settle(&mut packed);
    let out = exported(packed.project(), 700);
    let worst = out.iter().flatten().zip(heard[last].iter().flatten()).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
    assert!(out[0].len().abs_diff(heard[last][0].len()) < 500 && worst < 1e-2, "in a .micus file: {worst}, {} for {}", out[0].len(), heard[last][0].len());
    // A sound at twice the rate comes in: the song follows, as long and as loud, and still has its notes.
    let high = edit::Clip::from_source(edit::tests::ramp(2 * RATE, 2, 200));
    ed.apply(edit::insert(ed.project(), 1, 400_000, &high, &TaskCtl::default()).unwrap()).unwrap();
    settle(&mut ed);
    assert_eq!(ed.project().sample_rate, 2 * RATE);
    let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
    let doubled = exported(ed.project(), 700);
    let n = 2 * RATE as usize;
    for i in 0..3 {
        let (a, b) = (rms(&heard[last][0][i * n / 2..(i + 1) * n / 2]), rms(&doubled[0][i * n..(i + 1) * n]));
        assert!((a - b).abs() < 0.08 * a.max(0.01), "second {i}: {a} then {b}");
    }
    assert!(track(&ed, 0).blocks[1].frozen().is_some() && track(&ed, 1).blocks[0].notes().is_some());
}

/// A take that finds its place taken, or a block dropped under the tracks, gets a track that sounds as its own: the track's effects too.
#[test]
fn a_track_made_for_a_take_or_a_dropped_block_has_the_effects_of_its_own() {
    let mut p = song();
    p.tracks[1].fx.set("eq", vec![9.0, -6.0, 0.0]);
    p.tracks[1].fx.set("pump", vec![60.0, 140.0]);
    let with = edit::insert(&p, 1, p.tracks[1].blocks[0].offset, &edit::Clip::from_source(edit::tests::ramp(RATE, 2, 1000)), &TaskCtl::default()).unwrap().project;
    assert_eq!((&with.tracks[2].fx, with.tracks[2].blocks.len(), with.tracks[1].blocks.len()), (&p.tracks[1].fx, 1, p.tracks[1].blocks.len()));
    let (moved, _) = edit::to_new_track(&p, &[(1, 0)], 0, false).unwrap();
    let alone = |p: &Project, t: usize| Project { tracks: vec![Track { blocks: vec![p.tracks[t].blocks[0].clone()], ..p.tracks[t].clone() }], ..p.clone() };
    let [a, b] = [alone(&p, 1), alone(&moved.project, 2)].map(|p| mix(&p, 0..p.len()));
    assert!(a == b && a[0].iter().any(|x| x.abs() > 0.01), "it sounds as before");
}

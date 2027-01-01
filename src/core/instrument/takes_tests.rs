//! Takes as note sources: how they render, follow the sound, and take part in the editing every block gets.

use super::{params::index, render, Note, NoteSrc, Sound, TAIL_SECS};
use crate::core::{
    edit::{self, Clip},
    editor::Editor,
    model::{Project, Source, SourceInfo, Track},
    render::render as mix,
    task::TaskCtl,
};
use std::{sync::Arc, time::Duration};

const RATE: u32 = 48_000;

fn notes() -> Vec<Note> {
    vec![Note { start: 0, len: 12_000, key: 60, velocity: 100, bend: Default::default() }, Note { start: 24_000, len: 12_000, key: 67, velocity: 100, bend: Default::default() }]
}

fn bright(v: f32) -> Sound {
    let mut s = Sound::default();
    s.set(index("brightness"), v);
    s.set(index("shape"), 1.0 - v);
    s
}

/// An audio track, and an instrument track with one take of `notes()` (48 000 frames long) at frame 1000.
fn song(sound: Sound) -> Project {
    let mut p = Project::from_source(edit::tests::ramp(RATE, 2, 3000));
    let mut t = Track::new_instrument("Keys", "Soft piano", sound);
    t.blocks = vec![render::test_block(RATE, 2, 1000, 48_000, notes(), sound)];
    p.tracks.push(t);
    p
}

fn peak(p: &Project, t: usize) -> f32 {
    let one = Project { tracks: vec![p.tracks[t].clone()], ..p.clone() };
    mix(&one, 0..one.len()).iter().flatten().fold(0.0, |m, x| m.max(x.abs()))
}

#[test]
fn a_take_renders_to_its_exact_length_and_the_same_notes_give_the_same_samples() {
    let info = SourceInfo::default();
    let frames = 60_000;
    let make = |sound| Source::note(RATE, 2, frames, info.clone(), NoteSrc { notes: notes(), moves: Arc::default(), sound, voice: None, stand_in: false, frozen: None });
    let ctl = TaskCtl::default();
    let a = render::render_source(&make(bright(0.8)), &ctl).unwrap();
    let b = render::render_source(&make(bright(0.8)), &ctl).unwrap();
    assert_eq!((a.len(), a.data.len(), a.data[0].len()), (frames, 2, frames as usize));
    assert_eq!(a.data, b.data, "same notes and sound, same samples");
    assert!(a.data[0][2000..10_000].iter().any(|x| x.abs() > 0.01), "the first note sounds");
    let c = render::render_source(&make(bright(0.1)), &ctl).unwrap();
    assert_ne!(a.data, c.data, "another sound, other samples");
    // Notes past the end are left out, a note running past it is cut, and one channel mixes both.
    let late = Source::note(RATE, 1, 1000, info, NoteSrc { notes: vec![Note { start: 500, len: 99_999, key: 60, velocity: 90, bend: Default::default() }, Note { start: 5000, len: 10, key: 64, velocity: 90, bend: Default::default() }], sound: Sound::default(), moves: Arc::default(), voice: None, stand_in: false, frozen: None });
    let late = render::render_source(&late, &ctl).unwrap();
    assert_eq!((late.data.len(), late.data[0].len()), (1, 1000));
}

#[test]
fn a_take_of_absurd_length_is_refused_not_allocated() {
    let huge = Source::note(RATE, 2, 1 << 50, SourceInfo::default(), NoteSrc { notes: vec![], moves: Arc::default(), sound: Sound::default(), voice: None, stand_in: false, frozen: None });
    assert!(render::render_source(&huge, &TaskCtl::default()).is_err());
}

#[test]
fn a_new_rate_moves_the_notes_and_the_take_renders_again_there() {
    let mut ed = Editor::new(song(Sound::default()), None);
    // A 96 kHz file goes in: the project is raised to 96 kHz and the take is the same notes at twice the frames.
    let hi = Clip::from_source(Arc::new(Source::new(2 * RATE, vec![vec![0.1; 9600]; 2], SourceInfo::default())));
    let e = edit::insert(ed.project(), 0, 3000, &hi, &TaskCtl::default()).unwrap();
    ed.apply(e).unwrap();
    while ed.is_locked() {
        let _ = ed.poll();
        std::thread::sleep(Duration::from_millis(2));
    }
    let p = ed.project();
    assert_eq!(p.sample_rate, 2 * RATE);
    let b = &p.tracks[1].blocks[0];
    let n = b.source.notes.as_ref().unwrap();
    assert_eq!((n.notes[1].start, n.notes[1].len, b.offset, b.len, b.source.rate), (48_000, 24_000, 2000, 96_000, 2 * RATE));
    assert!(b.source.is_loaded() && peak(p, 1) > 0.01, "rendered again at the new rate");
}

#[test]
fn rendering_can_be_cancelled() {
    let ctl = TaskCtl::default();
    ctl.cancel();
    assert!(render::notes_to(&Sound::default(), &notes(), &[], RATE, 1 << 20, 0, false, &ctl).is_err());
}

#[test]
fn a_sound_change_renders_every_take_of_that_track_again_and_keeps_the_offsets() {
    let mut p = song(bright(0.9));
    p.tracks[1].blocks.push(render::test_block(RATE, 2, 60_000, 48_000, notes(), bright(0.9)));
    assert!(render::stale(&p).is_empty());
    let before: Vec<_> = p.tracks[1].blocks.iter().map(|b| (b.offset, b.start, b.len, b.source.len(), b.source.id)).collect();
    let first_audio = p.tracks[1].blocks[0].source.data.clone();
    p.tracks[1].instrument.sound = bright(0.1);
    assert_eq!(render::stale(&p).len(), 2);
    render::refresh(&mut p, &TaskCtl::default()).unwrap();
    assert!(render::stale(&p).is_empty());
    let after: Vec<_> = p.tracks[1].blocks.iter().map(|b| (b.offset, b.start, b.len, b.source.len(), b.source.id)).collect();
    for (b, a) in before.iter().zip(&after) {
        assert_eq!((b.0, b.1, b.2, b.3), (a.0, a.1, a.2, a.3), "offset, start, length and source length stay");
        assert_ne!(b.4, a.4, "it is a new render");
    }
    assert_ne!(p.tracks[1].blocks[0].source.data, first_audio, "and it sounds different");
    assert_eq!(p.tracks[1].blocks[0].source.notes.as_ref().unwrap().notes, notes(), "the notes are what is kept");
    assert_eq!(p.tracks[0].blocks[0].source.notes, None);
}

#[test]
fn a_cut_splits_a_take_and_a_move_or_copy_keeps_its_notes() {
    let p = song(Sound::default());
    let src = p.tracks[1].blocks[0].source.clone();
    // Cut the middle out: two blocks of the same source, the right one starting later in it.
    let cut = edit::delete(&p, 1, 11_000..17_000).project;
    let b = &cut.tracks[1].blocks;
    assert_eq!((b.len(), b[0].len, b[1].start, b[1].offset, b[1].len), (2, 10_000, 16_000, 11_000, 32_000));
    assert!(b.iter().all(|x| Arc::ptr_eq(&x.source, &src)));
    // Move it right, then copy it into a pasted place on the same track.
    let moved = edit::move_block_to(&p, 1, 0, 1, 5000, false).unwrap().0.project;
    assert_eq!(moved.tracks[1].blocks[0].offset, 5000);
    let clip = edit::copy(&p, 1, 1000..49_000);
    let pasted = edit::insert(&p, 1, 60_000, &clip, &TaskCtl::default()).unwrap().project;
    assert_eq!(pasted.tracks[1].blocks.len(), 2);
    assert!(Arc::ptr_eq(&pasted.tracks[1].blocks[1].source, &src), "a copy shares the take");
}

#[test]
fn a_take_goes_to_another_track_and_plays_with_that_tracks_sound() {
    let mut p = song(bright(0.9));
    p.tracks.push(Track::new_instrument("Pad", "Warm pad", bright(0.1)));
    // Moved down: it fits there, and plays with the sound of the track it lands on.
    let (e, _) = edit::move_block_to(&p, 1, 0, 2, 20_000, false).unwrap();
    let mut moved = e.project;
    assert_eq!((moved.tracks[1].blocks.len(), moved.tracks[2].blocks.len(), moved.tracks[2].blocks[0].offset), (0, 1, 20_000));
    assert_eq!(render::stale(&moved).len(), 1);
    let old = moved.tracks[2].blocks[0].source.data.clone();
    render::refresh(&mut moved, &TaskCtl::default()).unwrap();
    assert_eq!(moved.tracks[2].blocks[0].source.notes.as_ref().unwrap().sound, bright(0.1));
    assert_ne!(moved.tracks[2].blocks[0].source.data, old);
    // Pasted there, the original track's take is not touched.
    let clip = edit::copy(&p, 1, 1000..49_000);
    let mut both = edit::insert(&p, 2, 0, &clip, &TaskCtl::default()).unwrap().project;
    render::refresh(&mut both, &TaskCtl::default()).unwrap();
    assert_eq!(both.tracks[1].blocks[0].source.notes.as_ref().unwrap().sound, bright(0.9));
    assert_eq!(both.tracks[2].blocks[0].source.notes.as_ref().unwrap().sound, bright(0.1));
    // A track that holds audio takes it too (one kind of track), and an audio block may sit among notes.
    assert!(edit::move_block_to(&p, 1, 0, 0, 5000, false).is_some());
    assert!(edit::insert(&p, 0, 0, &clip, &TaskCtl::default()).is_ok());
    let audio = Clip::from_source(edit::tests::ramp(RATE, 2, 500));
    assert!(edit::insert(&p, 1, 0, &audio, &TaskCtl::default()).is_ok());
}

fn settle(ed: &mut Editor) {
    while ed.is_rendering() || ed.is_locked() {
        let _ = ed.poll();
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn an_effect_on_a_take_keeps_its_notes_in_one_undo_step() {
    let sound = bright(0.8);
    let mut ed = Editor::new(song(sound), None);
    assert!(ed.set_fx(&[(1, 0)], |f| f.chain.set("normalize", vec![-6.0])).unwrap());
    settle(&mut ed);
    let b = &ed.project().tracks[1].blocks[0];
    assert!(b.notes().is_some(), "still a take: the notes are under the effect");
    assert!(b.fx.is_some() && b.source.fx_key.is_some() && b.source.notes.is_none(), "it plays the cache");
    assert!(peak(ed.project(), 1) > 0.1);
    // The sound changing: the notes render again, then the chain on them.
    ed.tweak(|p| p.tracks[1].instrument.sound = bright(0.1)).unwrap();
    ed.end_tweak();
    settle(&mut ed);
    let b = &ed.project().tracks[1].blocks[0];
    assert_eq!(b.notes().unwrap().sound, bright(0.1), "it follows the sound");
    assert_eq!(b.source.fx_key.as_ref().unwrap().dry_id, b.dry().id, "the cache was made from the new notes");
    // One step back for the sound, one for the effect: the take is plain again.
    ed.undo().unwrap();
    settle(&mut ed);
    ed.undo().unwrap();
    settle(&mut ed);
    let b = &ed.project().tracks[1].blocks[0];
    assert!(b.fx.is_none() && b.source.notes.is_some());
    // Convert to mono too: the take keeps its notes.
    ed.set_fx(&[(1, 0)], |f| f.chain.set("mono", vec![])).unwrap();
    settle(&mut ed);
    let b = &ed.project().tracks[1].blocks[0];
    assert!(b.notes().is_some() && b.source.data[0] == b.source.data[1]);
}

#[test]
fn changing_the_sound_renders_in_the_background_and_an_edit_cancels_it() {
    let mut ed = Editor::new(song(bright(0.9)), None);
    let old = ed.project().tracks[1].blocks[0].source.clone();
    // A slider drag: many values, nothing renders until the end.
    for v in [0.7, 0.5, 0.2] {
        ed.tweak(|p| p.tracks[1].instrument.sound = bright(v)).unwrap();
        assert!(!ed.is_rendering());
    }
    ed.end_tweak();
    assert!(ed.is_rendering() && !ed.is_locked(), "it renders while the song can still be edited");
    assert!(Arc::ptr_eq(&ed.project().tracks[1].blocks[0].source, &old), "the old audio plays until the swap");
    // The next change cancels that render and starts another one.
    ed.tweak(|p| p.tracks[1].instrument.sound = bright(0.05)).unwrap();
    assert!(!ed.is_rendering());
    ed.end_tweak();
    let v = ed.version();
    while ed.is_rendering() {
        let _ = ed.poll();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(ed.version() > v, "the swap is a normal change of the project");
    let now = &ed.project().tracks[1].blocks[0];
    assert_eq!(now.source.notes.as_ref().unwrap().sound, bright(0.05));
    assert_ne!(now.source.data, old.data);
    assert_eq!((now.offset, now.len), (1000, 48_000));
    // Undo goes back to the old sound and its old audio, with no new render.
    ed.undo().unwrap();
    ed.undo().unwrap();
    assert!(!ed.is_rendering() && ed.project().tracks[1].blocks[0].source.data == old.data);
}

#[test]
fn a_finished_take_is_one_block_that_lasts_until_the_sound_dies_away() {
    let sound = bright(0.8);
    let mut p = Project::from_source(edit::tests::ramp(RATE, 2, 3000));
    p.tracks.push(Track::new_instrument("Keys", "Soft piano", sound));
    let e = edit::add_note_take(&p, 1, 2000, 48_000, 77, notes(), vec![], None, &Default::default(), "take 1", &TaskCtl::default()).unwrap();
    let b = &e.project.tracks[1].blocks;
    assert_eq!(b.len(), 1);
    let (len, src_len) = (b[0].len, b[0].source.len());
    assert_eq!((b[0].offset, b[0].start), (2000, 0));
    assert_eq!(src_len, 48_000 + RATE as u64 * TAIL_SECS, "room for the tail is fixed");
    assert!(len >= 48_000 && len < src_len, "the block ends where the sound has died away, not at the end of the room");
    assert!(b[0].source.data.iter().all(|c| c[len as usize..].iter().all(|x| x.abs() <= 0.001)), "past the block it is under -60 dB");
    // It is also an edit like any other: one undo step.
    let mut ed = Editor::new(p, None);
    ed.apply(e).unwrap();
    ed.undo().unwrap();
    assert!(ed.project().tracks[1].blocks.is_empty());
    ed.redo().unwrap();
    // Dragging the end edge shows more of the room.
    let more = edit::trim_block(ed.project(), 1, 0, false, 2000 + src_len + 10).unwrap().project;
    assert_eq!(more.tracks[1].blocks[0].len, src_len);
}

/// How long a two-minute take of busy playing takes to render: it runs on a worker thread, never the UI's.
/// `cargo test --release --lib two_minute -- --ignored --nocapture`
#[test]
#[ignore = "a timing, run in release"]
fn a_two_minute_take_render_time() {
    let notes: Vec<Note> = (0..480u64).map(|i| Note { start: i * 12_000, len: 20_000, key: 48 + (i * 7 % 36) as u8, velocity: 100, bend: Default::default() }).collect();
    let mut sound = Sound::default();
    sound.set(index("reverb"), 0.6);
    sound.set(index("echo"), 0.5);
    let frames = 120 * RATE as u64 + RATE as u64 * TAIL_SECS;
    let src = Source::note(RATE, 2, frames, SourceInfo::default(), NoteSrc { notes, moves: Arc::default(), sound, voice: None, stand_in: false, frozen: None });
    let t = std::time::Instant::now();
    let out = render::render_source(&src, &TaskCtl::default()).unwrap();
    println!("2 min take (480 notes, echo and reverb): {} ms for {} s of audio", t.elapsed().as_millis(), out.len() / RATE as u64);
}

/// 3 sung notes (C4, E4, G4), 0.4 s each with 0.1 s between, as pitch readings.
fn sung(tune: u8) -> super::sung::VoiceSrc {
    use super::pitch::Frame;
    let mut frames = vec![Frame::default(); 10];
    for hz in [261.63, 329.63, 392.0] {
        frames.extend(std::iter::repeat_n(Frame::new(hz, 0.95, 0.1), 40));
        frames.extend(std::iter::repeat_n(Frame::default(), 10));
    }
    super::sung::VoiceSrc { frames, tune, octave: 0, opts: Default::default(), scale: 0 }
}

/// B1, C2: a take played in a gap moves nothing after it, and a ring-out takes no room: it stops at the next block, on both sides.
#[test]
fn a_take_in_a_gap_moves_nothing_and_its_ring_out_stops_at_the_next_block() {
    let ctl = TaskCtl::default();
    let mut p = song(bright(0.9));
    p.tracks[1].blocks.clear();
    let key = |start: u64, len: u64| vec![Note { start, len, key: 60, velocity: 100, bend: Default::default() }];
    let take = |p: &Project, at: u64, keys: u64| edit::add_note_take(p, 1, at, keys, crate::core::model::next_id(), key(0, keys), vec![], None, &Default::default(), "take", &ctl).unwrap();
    let at = |p: &Project, t: usize| p.tracks[t].blocks.iter().map(|b| (b.offset, b.keys_end(), b.end())).collect::<Vec<_>>();
    // The last of three comes first: then the first and the middle one, whose keys end right before their neighbours.
    p = take(&p, 60_000, 10_000).project;
    let last = at(&p, 1);
    let tracks = p.tracks.len();
    assert!(last[0].2 > 70_000, "it rings on after the keys: {last:?}");
    p = take(&p, 0, 29_000).project;
    let e = take(&p, 30_000, 29_500);
    assert_eq!(edit::map_position(30_000, &e.changes), 59_500, "the playhead goes to where the keys ended");
    p = e.project;
    assert_eq!((p.tracks.len(), at(&p, 1)), (tracks, vec![(0, 29_000, 30_000), (30_000, 59_500, 60_000), last[0]]));
    // Keys still down where the next block starts: no room.
    let over = take(&p, 28_999, 500).project;
    assert_eq!((over.tracks.len(), at(&over, 1), over.tracks[2].blocks[0].offset), (tracks + 1, at(&p, 1), 28_999));
    // A cut piece with only the ring-out in it is a block as any other.
    let tail = edit::split_at(&p, &[1], 65_000).and_then(|e| edit::split_at(&e.project, &[1], 70_500)).unwrap().project;
    let b = tail.tracks[1].blocks.last().unwrap();
    assert_eq!((b.offset, b.keys_end()), (70_500, b.end()));
    // Twice as fast, the keys end twice as soon; played backwards, the ring-out comes first.
    for (kind, value, end) in [("speed", vec![2.0], 65_000), ("reverse", vec![], last[0].2)] {
        let mut q = edit::set_fx(&p, &[(1, 2)], |f| f.chain.set(kind, value.clone())).unwrap().project;
        render::refresh(&mut q, &ctl).unwrap();
        assert_eq!(q.tracks[1].blocks[2].keys_end(), end, "{kind}");
    }
}

#[test]
fn a_voice_take_is_an_audio_block_with_denoise_where_a_take_goes_and_a_sung_take_derives_its_notes_again_with_tune() {
    let sound = bright(0.8);
    let mut p = Project::from_source(edit::tests::ramp(RATE, 2, 3000));
    p.tracks.push(Track::new_instrument("Keys", "Soft piano", sound));
    p.tracks.push(Track::new("Last", Vec::new()));
    let ctl = TaskCtl::default();
    let v = Arc::new(sung(70));
    let voice = || Source::new(RATE, vec![vec![0.1; 24_000]], SourceInfo { name: "recording_x".into(), ..Default::default() });
    // A voice take on the instrument track: an audio block with Denoise on, nothing else added.
    let e = edit::add_voice_take(&p, 1, 2000, voice(), "take 1", &ctl).unwrap();
    let names: Vec<_> = e.project.tracks.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["ramp", "Keys", "Last"], "no extra track when there is room");
    let b = &e.project.tracks[1].blocks[0];
    assert_eq!((b.offset, b.source.info.name.as_str()), (2000, "take 1"));
    assert!(b.fx.as_ref().is_some_and(|f| f.chain.get("denoise").is_some_and(|s| s.on)), "Denoise is in the block's chain");
    // A second take that would land on the first goes on a new track right under it (same sound), Denoise too.
    let over = edit::add_voice_take(&e.project, 1, 10_000, voice(), "take 2", &ctl).unwrap();
    let names: Vec<_> = over.project.tracks.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names[..3], ["ramp", "Keys", "Keys 1"]);
    assert!(over.project.tracks[2].blocks[0].fx.as_ref().is_some_and(|f| f.chain.get("denoise").is_some()));
    assert_eq!(over.project.tracks[1].blocks.len(), 1, "the first block is not run over");
    // Notes: one block of notes, no voice audio with it.
    let e = edit::add_note_take(&p, 1, 2000, 36_000, 5, v.notes(RATE), vec![], Some(v.clone()), &Default::default(), "take 1", &ctl).unwrap();
    assert_eq!(e.project.tracks.len(), 3);
    let keys: Vec<u8> = e.project.tracks[1].blocks[0].source.notes.as_ref().unwrap().notes.iter().map(|n| n.key).collect();
    assert_eq!(keys, [60, 64, 67]);

    // Tune again: the same readings give other notes, the block keeps its place, and it is one undo step.
    let rough = Arc::new(sung(0));
    let mut frames = rough.frames.clone();
    frames.splice(20..24, std::iter::repeat_n(super::pitch::Frame::default(), 4)); // a 40 ms hole in the first note
    let holey = Arc::new(super::sung::VoiceSrc { frames, ..(*rough).clone() });
    let src = Source::note(RATE, 2, 36_000 + RATE as u64 * TAIL_SECS, SourceInfo::default(), NoteSrc { notes: holey.notes(RATE), moves: Arc::default(), sound, voice: Some(holey.clone()), stand_in: false, frozen: None });
    let mut q = p.clone();
    q.tracks[1].blocks = vec![crate::core::model::Block { offset: 100, len: 36_000, start: 0, source: Arc::new(render::render_source(&src, &ctl).unwrap()), fx: None, name: None }];
    let id = q.tracks[1].blocks[0].source.id;
    assert_eq!(q.tracks[1].blocks[0].source.notes.as_ref().unwrap().notes.len(), 4, "as sung: the hole splits a note");
    let mut ed = Editor::new(q, None);
    ed.apply(edit::set_feel(ed.project(), 1, &[id], 100, &ctl).unwrap()).unwrap();
    let b = &ed.project().tracks[1].blocks[0];
    let n = b.source.notes.as_ref().unwrap();
    assert_eq!((n.notes.len(), n.voice.as_ref().unwrap().tune, b.offset, b.len), (3, 100, 100, 36_000), "the hole is closed");
    ed.undo().unwrap();
    assert_eq!(ed.project().tracks[1].blocks[0].source.notes.as_ref().unwrap().notes.len(), 4);
}

#[test]
fn a_sung_take_in_the_recovery_file_comes_back_with_its_readings() {
    let d = crate::core::session::tests::dir("voicetake");
    let v = sung(70);
    let mut t = super::take::NoteTake::begin_voice(&d, 7, 48_000, RATE, super::sung::VoiceSrc { frames: Vec::new(), tune: 70, octave: -1, opts: Default::default(), scale: 0 }, 1234).unwrap();
    v.frames.iter().for_each(|f| t.frame(*f));
    assert!(!t.is_empty());
    let found = super::take::leftovers(&d);
    assert_eq!(found.len(), 1);
    let f = &found[0];
    let back = f.voice.as_ref().unwrap();
    assert_eq!((f.audio_id, back.tune, back.octave, &back.frames), (Some(1234), 70, -1, &v.frames));
    assert_eq!(f.notes.len(), 3);
    found[0].discard();
    t.discard();
    crate::core::session::clear(&d);
}

#[test]
fn a_take_keeps_the_voice_options_it_was_made_with_and_an_old_one_has_none() {
    use super::sung::{VoiceOpts, VoiceSrc};
    let d = crate::core::session::tests::dir("voiceopts");
    let opts = VoiceOpts { gaps: true, bright: true, ..Default::default() };
    let t = super::take::NoteTake::begin_voice(&d, 7, 48_000, RATE, VoiceSrc { frames: Vec::new(), tune: 70, octave: 0, opts, scale: 5 }, 77).unwrap();
    let mut found = super::take::leftovers(&d);
    assert_eq!(found[0].voice.as_ref().map(|v| (v.opts, v.scale)), Some((opts, 5)));
    // A recovery file from before 0.2.14 has no "opts" word: all off.
    let path = d.join(format!("rec-{}.notes", t.id));
    let text = std::fs::read_to_string(&path).unwrap();
    // One from 0.2.40 to 0.2.49 ends with a Steady and maybe a Volume (both ignored); its first number was Snap, it is the Tune now.
    std::fs::write(&path, text.replace(" opts 5", " opts 5 steady 35 volume 150")).unwrap();
    let v = &super::take::leftovers(&d)[0].voice.clone().unwrap();
    assert_eq!((v.tune, v.opts), (70, opts), "an old Steady and Volume are ignored");
    std::fs::write(&path, text.replace(" opts 5 scale 5", "")).unwrap();
    found = super::take::leftovers(&d);
    assert_eq!(found[0].voice.as_ref().map(|v| (v.opts, v.scale)), Some((VoiceOpts::default(), 0)));
    t.discard();
    crate::core::session::clear(&d);
}

/// A sung-like melody (glides, vibrato) through the detector and the take pipeline, written to
/// `%TEMP%\micus-presets\voice-take.wav` to listen to. `cargo test --lib voice_take_wav -- --ignored`
#[test]
#[ignore = "writes a file to listen to"]
fn voice_take_wav() {
    use super::{pitch::tests::{frames, voice}, sung::VoiceSrc};
    let mut sig = vec![0.0; RATE as usize / 5];
    for (hz, secs, to, vib) in [(196.0f32, 0.6f32, 196.0f32, 0.0f32), (220.0, 0.5, 220.0, 0.0), (246.9, 0.9, 246.9, 25.0), (261.6, 0.4, 261.6, 0.0), (293.7, 0.7, 329.6, 0.0), (261.6, 0.5, 261.6, 0.0), (220.0, 0.8, 220.0, 20.0), (196.0, 1.2, 196.0, 30.0)] {
        sig.extend(voice(secs, 0.2, |t| (hz + (to - hz) * t / secs) * (vib / 1200.0 * (std::f32::consts::TAU * 5.0 * t).sin()).exp2()));
        sig.extend(vec![0.0; RATE as usize / 8]);
    }
    let v = VoiceSrc { frames: frames(&sig), tune: 70, octave: 0, opts: Default::default(), scale: 0 };
    let notes = v.notes(RATE);
    println!("{} notes: {:?}", notes.len(), notes.iter().map(|n| (n.key, n.start * 1000 / RATE as u64, n.len * 1000 / RATE as u64, n.bend.points().len())).collect::<Vec<_>>());
    let sound = bright(0.5);
    let out = render::notes(&sound, &notes, RATE, RATE as u64 * 2);
    let dir = std::env::temp_dir().join("micus-presets");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("voice-take.wav");
    let mut w = hound::WavWriter::create(&path, hound::WavSpec { channels: 2, sample_rate: RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }).unwrap();
    for (a, b) in out[0].iter().zip(&out[1]) {
        for s in [a, b] {
            w.write_sample((s * 32767.0).round() as i16).unwrap();
        }
    }
    w.finalize().unwrap();
    println!("{}", path.display());
}

/// A sung phrase with consonants between its vowels, a note that makes the detector hesitate between octaves and a soft-to-loud
/// swell, made into notes with the voice options on and off and rendered to `%TEMP%micus-presetsoice-nice.wav` (on) and
/// `voice-nice-before.wav` (off) to listen to. `cargo test --lib voice_nice_wav -- --ignored --nocapture`
#[test]
#[ignore = "writes files to listen to"]
fn voice_nice_wav() {
    use super::{pitch::{tests::{noise, voice}, Detector}, sung::{VoiceOpts, VoiceSrc}};
    let hole = |ms: usize| noise(ms as f32 / 1000.0, 0.01); // a "t" or "k": breath, no pitch
    let mut sig = vec![0.0; RATE as usize / 5];
    // "la-ta-ka-la": four vowels of one pitch family with 40-50 ms consonants, the second one hesitates between octaves, the last swells.
    for (hz, secs, amp, gap, sub) in [(220.0f32, 0.45f32, 0.12f32, 45usize, 0.0f32), (247.0, 0.45, 0.15, 40, 0.2), (262.0, 0.45, 0.2, 50, 0.0), (294.0, 0.9, 0.3, 120, 0.0)] {
        let v = voice(secs, amp, |t| hz * (20.0 / 1200.0 * (std::f32::consts::TAU * 5.0 * t).sin()).exp2());
        let n = v.len();
        let swell = |i: usize| if amp > 0.25 { 0.15 + 0.85 * i as f32 / n as f32 } else { 1.0 };
        sig.extend(v.iter().enumerate().map(|(i, x)| {
            let t = i as f32 / RATE as f32;
            let sub = if sub > 0.0 && (t / 0.12) as u32 % 2 == 1 { sub * amp * (std::f32::consts::TAU * hz / 2.0 * t).sin() } else { 0.0 };
            (x + sub) * swell(i)
        }));
        sig.extend(hole(gap));
    }
    sig.extend(vec![0.0; RATE as usize / 4]);
    let make = |opts: VoiceOpts| {
        let mut d = Detector::new(RATE);
        d.range = opts.range;
        let mut fr = Vec::new();
        for c in sig.chunks(512) {
            d.push(c, |f| fr.push(f));
        }
        VoiceSrc { frames: fr, tune: 70, octave: 0, opts, scale: 0 }
    };
    let dir = std::env::temp_dir().join("micus-presets");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, opts) in [("voice-nice", VoiceOpts::ON), ("voice-nice-before", VoiceOpts::default())] {
        let v = make(opts);
        let notes = v.notes(RATE);
        println!("{name}: {} notes {:?}", notes.len(), notes.iter().map(|n| (n.key, n.start * 1000 / RATE as u64, n.len * 1000 / RATE as u64)).collect::<Vec<_>>());
        let out = render::notes_to(&bright(0.5), &notes, &[], RATE, RATE as u64 * 5, 70, opts.bright, &Default::default()).unwrap();
        let mut w = hound::WavWriter::create(dir.join(format!("{name}.wav")), hound::WavSpec { channels: 2, sample_rate: RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }).unwrap();
        for (a, b) in out[0].iter().zip(&out[1]) {
            for s in [a, b] {
                w.write_sample((s * 32767.0).round() as i16).unwrap();
            }
        }
        w.finalize().unwrap();
    }
    println!("{}", dir.display());
}

/// S3: what is rendered while a take is played is the beginning of the whole rendering, to the bit; what changed after all is rendered again.
#[test]
fn a_take_rendered_as_it_is_played_is_the_same() {
    use super::{render::Ahead, take::Notes, NoteEvent};
    let mut played = Notes::default();
    let sound = bright(0.6);
    // Overlapping notes, one held through the stop, and a level that moves.
    let events: Vec<(u64, NoteEvent)> = (0..40u64)
        .flat_map(|i| {
            let (t, key) = (i * 9_137, 50 + (i * 7 % 24) as u8);
            [(t, NoteEvent::NoteOn { key, velocity: 60 + i as u8 }), (t + 500, NoteEvent::Expression(0.5 + (i % 5) as f32 * 0.1)), (t + 8_000, NoteEvent::NoteOff { key })]
        })
        .chain([(370_000, NoteEvent::NoteOn { key: 40, velocity: 100 })])
        .collect();
    let end = 420_000;
    let ahead = Ahead::default();
    let mut seen = 0;
    for (i, (t, e)) in events.iter().enumerate() {
        played.event(*e, *t);
        if i % 30 == 29 {
            ahead.follow(sound, 2, played.clone().close(*t), RATE, *t);
            while ahead.frames() <= seen {
                std::thread::sleep(Duration::from_millis(1));
            }
            seen = ahead.frames();
            assert!((*t as usize - 60_000..=*t as usize - 48_000).contains(&seen), "{seen} at {t}");
        }
    }
    let (notes, moves) = played.close(end);
    let whole = render::render_on(&Source::note(RATE, 2, end, SourceInfo::default(), NoteSrc { notes: notes.clone(), moves: moves.clone().into(), sound, voice: None, stand_in: false, frozen: None }), &ahead, &TaskCtl::default()).unwrap();
    assert_eq!(ahead.frames(), 0, "used, not rendered again");
    let source = |sound: Sound, notes: Vec<Note>| Source::note(RATE, 2, end + RATE as u64 * TAIL_SECS, SourceInfo::default(), NoteSrc { notes, moves: moves.clone().into(), sound, voice: None, stand_in: false, frozen: None });
    let ctl = TaskCtl::default();
    let again = source(sound, notes.clone());
    let again = render::render_source(&again, &ctl).unwrap();
    let same = end as usize - RATE as usize / 20; // the last 50 ms fade
    assert!((0..2).all(|c| whole.data[c][..same] == again.data[c][..same]), "in four goes as in one");
    let mut other = notes.clone();
    other[3].velocity = 1;
    for (what, s) in [("the same", source(sound, notes.clone())), ("another sound", source(bright(0.2), notes.clone())), ("another note", source(sound, other))] {
        let on = Ahead::default();
        on.follow(sound, 2, (notes.clone(), moves.clone()), RATE, 300_000);
        while on.frames() == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(render::render_on(&s, &on, &ctl).unwrap().data == render::render_source(&s, &ctl).unwrap().data, "{what}");
    }
}

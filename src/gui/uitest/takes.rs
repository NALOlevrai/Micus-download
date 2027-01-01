//! Takes of notes as GUI tests: select an instrument track, R, play keys, stop → one block with the right
//! notes (shifted by the output latency, held notes closed), one undo step, a changed sound renders in the
//! background and changes the audio, a block cut in two, notes refused on an audio track, an effect freezes
//! a take, an export has sound, and a take survives a relaunch.

use super::{test_dir, tone_file, Setup, T};
use crate::core::{
    decode, effects,
    instrument::{
        params::index,
        take::{self, NoteTake},
        Note, NoteEvent,
    },
    model::{Project, Track},
    render::render_track_into,
    Error,
};
use crate::gui::wave::ADD_ROW;
use eframe::egui::{Event, Key, Modifiers};
use std::time::Duration;

fn key_event(t: &mut T, key: Key, pressed: bool) {
    t.push(Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers: Modifiers::NONE });
    t.frame();
}

/// Sets the song position the next events are stamped with (the tests have no clock).
fn at(t: &mut T, frame: u64) {
    t.app().note_rec.as_mut().expect("a take is recording").clock = Some(frame);
}

fn peak_rms(p: &Project, track: usize) -> (f32, f32) {
    let mut out = vec![vec![0.0; p.len() as usize]; p.channels as usize];
    render_track_into(&p.tracks[track], p.sample_rate, 0, &mut out);
    let all: Vec<f32> = out.concat();
    (all.iter().fold(0.0, |m, x| m.max(x.abs())), (all.iter().map(|x| x * x).sum::<f32>() / all.len().max(1) as f32).sqrt())
}

fn notes_files(t: &T) -> usize {
    std::fs::read_dir(t.session()).map_or(0, |d| d.flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".notes")).count())
}

/// S3: while notes are recorded what is played is rendered, and the block at the stop is what a whole rendering gives.
#[test]
fn drive_a_take_is_rendered_while_it_is_recorded() {
    let dir = test_dir("ahead");
    let tone = tone_file(&dir, "tone.wav", 1.0, 44_100, false);
    let mut t = T::new(Setup { name: "ahead", file: Some(tone), strip: true, ..Default::default() });
    let rate = t.project().sample_rate as u64;
    let mut p = t.project().clone();
    p.tracks.push(Track::new_instrument("Keys", "", Default::default()));
    let id = p.tracks[1].id;
    t.app().apply(crate::core::edit::Edit { project: p, changes: vec![] });
    t.app().doc.as_mut().unwrap().wave.track = id;
    t.settle();
    t.tap(Key::R, Modifiers::NONE);
    for (n, key) in [Key::A, Key::S, Key::D].into_iter().enumerate() {
        at(&mut t, rate * (2 * n as u64 + 1));
        key_event(&mut t, key, true);
        at(&mut t, rate * (2 * n as u64 + 2));
        key_event(&mut t, key, false);
    }
    let r = t.app().note_rec.as_mut().unwrap();
    let (ahead, before) = (r.ahead.0.clone(), r.ahead.0.frames());
    r.ahead.1 -= Duration::from_secs(4);
    t.frame();
    let done = t.until(5000, |_| ahead.frames() as u64 >= rate * 4);
    t.check(before == 0 && done, format!("{} frames of it are rendered", ahead.frames()));
    t.app().stop_note_recording();
    t.settle();
    let s = t.project().tracks[1].blocks[0].source.clone();
    let whole = crate::core::instrument::render::render_source(&s.with_data(Vec::new()), &Default::default()).unwrap();
    t.check(ahead.frames() == 0 && s.data == whole.data && peak_rms(t.project(), 1).0 > 0.05, "the block is the whole rendering");
    t.finish();
}

#[test]
fn drive_instrument_takes() {
    let dir = test_dir("takes");
    let tone = tone_file(&dir, "tone.wav", 4.0, 44_100, false);
    let _ = std::fs::remove_dir_all(dir.join("sounds"));
    let mut t = T::new(Setup { name: "takes", file: Some(tone), strip: true, ..Default::default() });
    let rate = t.project().sample_rate as u64;
    // 1: "+ Track" makes track 2, selected, with the first sound.
    let p = t.project().clone();
    let (x, y) = (t.doc().wave.area.left() + 88.0, t.doc().wave.lane_top(&p, p.tracks.len()) + ADD_ROW / 2.0);
    t.click(x, y);
    t.settle();
    t.check(t.a().selected_track().is_some_and(|(i, _)| i == 1), "the new track is selected");

    // 2: R starts a take of notes (no microphone, no audio take); the keys are written to the recovery file as they are played.
    t.app().live.fake_latency_ns = 20_000_000;
    let lat = (Duration::from_nanos(20_000_000).as_secs_f64() * rate as f64) as u64;
    t.tap(Key::R, Modifiers::NONE);
    t.check(t.a().note_rec.as_ref().is_some_and(|r| !r.take.is_voice()), "R on an instrument track records notes, not the microphone");
    at(&mut t, rate / 2);
    key_event(&mut t, Key::A, true);
    at(&mut t, rate);
    key_event(&mut t, Key::A, false);
    at(&mut t, rate * 5 / 4);
    key_event(&mut t, Key::S, true);
    at(&mut t, rate * 3 / 2);
    key_event(&mut t, Key::S, false);
    at(&mut t, rate * 7 / 4);
    key_event(&mut t, Key::D, true); // held until the stop
    t.check(notes_files(&t) == 1, "the notes are in a recovery file while recording");
    let sent = t.a().live.sent.len();
    t.check(sent >= 5, format!("the notes also sounded live ({sent} events)"));
    t.check(t.a().note_secs().is_some_and(|s| s > 1.0), "the transport shows the take's time");
    at(&mut t, rate * 2);
    t.tap(Key::R, Modifiers::NONE);
    t.settle();
    t.check(t.a().note_rec.is_none() && !t.a().recording(), "R again stopped it");
    key_event(&mut t, Key::D, false); // still down at the next R it would be in that take
    let p = t.project();
    let blocks = &p.tracks[1].blocks;
    t.check(blocks.len() == 1 && p.tracks[0].blocks.len() == 1, format!("one block on the instrument track ({} blocks), the audio track untouched", blocks.len()));
    let b = &blocks[0];
    let want = vec![
        Note { start: rate / 2 - lat, len: rate / 2, key: 60, velocity: 100, bend: Default::default() },
        Note { start: rate * 5 / 4 - lat, len: rate / 4, key: 62, velocity: 100, bend: Default::default() },
        Note { start: rate * 7 / 4 - lat, len: rate / 4, key: 64, velocity: 100, bend: Default::default() },
    ];
    let got = b.source.notes.as_ref().map(|n| n.notes.clone()).unwrap_or_default();
    t.check(got == want, format!("the notes, shifted {lat} frames earlier by the output latency, the held one closed at the stop: {got:?}"));
    t.check(b.offset == 0 && b.len >= rate * 2 - lat && b.source.len() == rate * 2 - lat + rate * 4 && b.source.info.name == "take 1", format!("the block: offset {}, {} frames, source {}, '{}'", b.offset, b.len, b.source.len(), b.source.info.name));
    t.check(b.source.is_loaded() && peak_rms(p, 1).0 > 0.01, format!("it has audio ({:.3} peak)", peak_rms(p, 1).0));
    t.check(notes_files(&t) == 0, "the recovery file went once the song had the notes");

    // 3: one undo step.
    let rendered = peak_rms(t.project(), 1);
    t.ctrl(Key::Z);
    t.check(t.project().tracks[1].blocks.is_empty() && t.project().tracks[0].blocks.len() == 1, "Ctrl+Z removed the take, nothing else");
    t.ctrl(Key::Y);
    t.settle();
    t.check(t.project().tracks[1].blocks.len() == 1, "Ctrl+Y brought it back");

    // 4: a take with no notes leaves nothing.
    t.tap(Key::R, Modifiers::NONE);
    let before = t.project().tracks[1].blocks.len();
    t.tap(Key::R, Modifiers::NONE);
    t.settle();
    t.check(t.project().tracks[1].blocks.len() == before && notes_files(&t) == 0 && t.a().note_takes.is_empty(), "a take with no notes left no block and no file");

    // 5: a new sound renders again in the background; the block's audio changes, its place does not.
    let place = (t.project().tracks[1].blocks[0].offset, t.project().tracks[1].blocks[0].len, t.project().tracks[1].blocks[0].source.len());
    t.app().edit_instrument(true, |i| {
        i.sound.set(index("shape"), 1.0);
        i.sound.set(index("brightness"), 0.15);
    });
    t.frames(2);
    t.check(t.doc().ed.is_rendering(), "a sound change started a render task");
    t.settle();
    let after = peak_rms(t.project(), 1);
    let b = &t.project().tracks[1].blocks[0];
    t.check((b.offset, b.len, b.source.len()) == place, "the block kept its place");
    t.check((after.0 - rendered.0).abs() > 1e-3 || (after.1 - rendered.1).abs() > 1e-4, format!("and sounds different: peak {:.4} → {:.4}, rms {:.4} → {:.4}", rendered.0, after.0, rendered.1, after.1));

    // 6: a cut makes two blocks of the same take.
    let block_end = t.project().tracks[1].blocks[0].offset + place.1;
    t.app().doc.as_mut().unwrap().wave.select(rate * 3 / 2..rate * 3 / 2 + rate / 4);
    t.ctrl(Key::X);
    let bl = &t.project().tracks[1].blocks;
    t.check(bl.len() == 2 && std::sync::Arc::ptr_eq(&bl[0].source, &bl[1].source) && bl[0].len + bl[1].len + rate / 4 == place.1, format!("Ctrl+X cut the take in two ({} blocks)", bl.len()));
    t.ctrl(Key::Z);
    t.check(t.project().tracks[1].blocks.len() == 1 && t.project().tracks[1].blocks[0].end() == block_end, "and Ctrl+Z joined it again");

    // 6b: C splits the audio block under the playhead into two touching blocks (drawn with a seam), one undo step.
    {
        let d = t.app().doc.as_mut().unwrap();
        d.wave.sel.clear();
        d.wave.playhead = block_end - place.1 / 2;
    }
    t.tap(Key::C, Modifiers::NONE);
    t.settle();
    let bl = &t.project().tracks[1].blocks;
    t.check(bl.len() == 2 && bl[0].end() == bl[1].offset, format!("C split the audio block in two touching blocks ({} blocks)", bl.len()));
    t.frames(2);
    t.ctrl(Key::Z);
    t.check(t.project().tracks[1].blocks.len() == 1, "and Ctrl+Z joined it again (6b)");

    // 7: one kind of track: a copied take pasted onto the audio track sits beside the audio, C splits the block under
    // the playhead (undone in one step), and a take is dragged there when the place is free.
    t.app().doc.as_mut().unwrap().wave.select(rate / 4..rate);
    t.ctrl(Key::C);
    let p = t.project().clone();
    {
        let d = t.app().doc.as_mut().unwrap();
        d.wave.pick(&p, 0);
        d.wave.sel.clear();
        d.wave.playhead = rate * 6;
    }
    t.frames(2);
    t.ctrl(Key::V);
    t.settle();
    let kinds = |t: &T| t.project().tracks[0].blocks.iter().map(|b| b.source.notes.is_some()).collect::<Vec<_>>();
    t.check(kinds(&t) == [false, true], format!("a take pasted onto the audio track sits after its audio ({:?})", kinds(&t)));
    let (pasted, other) = (t.project().tracks[0].blocks[1].clone(), t.project().tracks[1].blocks.len());
    t.app().doc.as_mut().unwrap().wave.playhead = pasted.offset + pasted.len / 2;
    t.tap(Key::C, Modifiers::NONE);
    t.settle();
    let b = &t.project().tracks[0].blocks;
    t.check(b.len() == 3 && b[1].end() == b[2].offset && b[1].len + b[2].len == pasted.len, format!("C split the note block under the playhead ({} blocks)", b.len()));
    t.check(t.project().tracks[1].blocks.len() == other, "(the other track had nothing under the playhead)");
    t.ctrl(Key::Z);
    t.check(t.project().tracks[0].blocks.len() == 2, "one Ctrl+Z joined it");
    // With a part of the track selected, C cuts only the selected track.
    {
        let d = t.app().doc.as_mut().unwrap();
        d.wave.select(pasted.offset..pasted.offset + 10);
        d.wave.playhead = pasted.offset + pasted.len / 2;
    }
    let (n0, n1) = (t.project().tracks[0].blocks.len(), t.project().tracks[1].blocks.len());
    t.tap(Key::C, Modifiers::NONE);
    t.settle();
    t.check(t.project().tracks[0].blocks.len() == n0 + 1 && t.project().tracks[1].blocks.len() == n1, "with a selection C cut the selected track only");
    t.ctrl(Key::Z);
    t.app().doc.as_mut().unwrap().wave.sel.clear();
    t.ctrl(Key::Z);
    t.check(t.project().tracks[0].blocks.len() == 1, "and the next took the paste away");
    t.app().doc.as_mut().unwrap().wave.pick(&p, 1);
    t.frames(2);

    // 8: an Effects-menu effect goes on the take's block and keeps its notes, in one undo step.
    let steps = |t: &T| t.project().tracks[1].blocks.iter().filter(|b| b.notes().is_some()).count();
    let whole = {
        let b = &t.project().tracks[1].blocks[0];
        b.offset..b.end()
    };
    t.app().doc.as_mut().unwrap().wave.select(whole);
    t.app().run_effect(effects::find("normalize").unwrap(), vec![-3.0]);
    t.settle();
    let b = &t.project().tracks[1].blocks[0];
    t.check(steps(&t) == 1 && t.project().tracks[1].blocks.len() == 1 && b.fx.is_some() && b.source.fx_key.is_some(), "the block has the effect and is still a take");
    t.ctrl(Key::Z);
    let b = &t.project().tracks[1].blocks[0];
    t.check(steps(&t) == 1 && b.fx.is_none(), "one Ctrl+Z took the effect off");

    // 9: export: the song's WAV has the notes in it.
    let out = t.dir.join("take song.wav");
    let _ = std::fs::remove_file(&out);
    {
        let doc = t.app().doc.as_mut().unwrap();
        doc.wave.sel.clear();
        doc.export.folder = out.parent().unwrap().to_path_buf();
        doc.export.name = "take song".into();
        doc.export.format = "wav";
        doc.export.picked = true;
    }
    t.ctrl(Key::S);
    t.settle();
    let loud = decode::decode(&out, &Default::default()).map(|s| s.data.iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()))).unwrap_or(0.0);
    t.check(out.is_file() && loud > 0.05, format!("the exported WAV has sound ({loud:.3} peak): {}", out.display()));
    // To listen to it by hand: MICUS_TAKE_WAV=<path> keeps a copy.
    if let Some(keep) = std::env::var_os("MICUS_TAKE_WAV") {
        let _ = std::fs::copy(&out, keep);
    }

    // 9b: a take that could not be added stays on disk: it comes back at the next launch.
    let track = t.project().tracks[1].id;
    let mut nt = NoteTake::begin(&t.session(), track, 0, rate as u32).unwrap();
    nt.event(NoteEvent::NoteOn { key: 60, velocity: 100 }, 100);
    nt.event(NoteEvent::NoteOff { key: 60 }, 5000);
    let fin = nt.finish(6000);
    t.check(notes_files(&t) == 1, "a finished take waits with its recovery file");
    t.app().run_task("Adding the recording", crate::gui::TaskKind::Notes(fin), |_, _| Err(Error::Cancelled));
    t.settle();
    t.check(t.project().tracks[1].blocks.len() == 1 && take::leftovers(&t.session()).len() == 1, "a failed add leaves no block, and its file");

    // 10: the take is its notes in the song: a relaunch brings it back and renders it again. A take being
    // played when the window closes (a crash) is found in its recovery file and added.
    t.app().autosave(true);
    let song = t.session().file_name().unwrap().to_string_lossy().into_owned();
    let want = t.project().tracks[1].blocks[0].source.notes.as_ref().unwrap().notes.clone();
    t.app().doc.as_mut().unwrap().wave.playhead = rate * 3;
    t.tap(Key::R, Modifiers::NONE);
    at(&mut t, rate * 3 + rate / 2);
    key_event(&mut t, Key::G, true);
    at(&mut t, rate * 3 + rate);
    key_event(&mut t, Key::G, false);
    t.check(notes_files(&t) == 2, "a take is being played when the window closes");
    t.close();
    t.finish();
    let mut t = T::new(Setup { name: "takes", restore: true, last_song: Some(song), strip: true, ..Default::default() });
    t.settle();
    let takes: Vec<_> = t.project().tracks[1].blocks.iter().filter_map(|b| b.source.notes.clone()).collect();
    t.check(takes.iter().any(|n| n.notes == want), "after a relaunch the first take is back with its notes");
    t.check(takes.iter().any(|n| n.notes.len() == 1 && n.notes[0].key == 67), "and the take that was cut short was recovered");
    t.check(t.project().tracks[1].blocks.iter().all(|b| b.source.is_loaded()) && peak_rms(t.project(), 1).0 > 0.01 && notes_files(&t) == 0, "everything renders again and the recovery file is gone");
    t.finish();
}

/// A take of notes never lands on a block: started inside one, or grown into the next one, it goes whole on a new track right
/// under its own, at the time it was played (nothing cut), in one undo step.
#[test]
fn drive_take_never_lands_on_a_block() {
    let dir = test_dir("take-lane");
    let tone = tone_file(&dir, "tone.wav", 4.0, 44_100, false);
    let _ = std::fs::remove_dir_all(dir.join("sounds"));
    let mut t = T::new(Setup { name: "take-lane", file: Some(tone), strip: true, ..Default::default() });
    let rate = t.project().sample_rate as u64;
    let p = t.project().clone();
    let (x, y) = (t.doc().wave.area.left() + 88.0, t.doc().wave.lane_top(&p, p.tracks.len()) + ADD_ROW / 2.0);
    t.click(x, y);
    t.settle();
    // A short take at `from`, played at its start, stopped `secs` later.
    let record = |t: &mut T, from: u64, secs: u64| {
        t.app().doc.as_mut().unwrap().wave.playhead = from;
        t.tap(Key::R, Modifiers::NONE);
        let started = t.a().note_rec.as_ref().map(|r| r.at());
        at(t, from + rate / 4);
        key_event(t, Key::A, true);
        at(t, from + rate / 2);
        key_event(t, Key::A, false);
        at(t, from + rate * secs);
        t.tap(Key::R, Modifiers::NONE);
        t.settle();
        started
    };
    // Two blocks on the instrument track, far apart.
    record(&mut t, 0, 1);
    let (a_end, far) = (t.project().tracks[1].blocks[0].end(), 12 * rate);
    record(&mut t, far, 1);
    let kept = t.project().clone();
    t.check(kept.tracks.len() == 2 && kept.tracks[1].blocks.len() == 2, "two takes in the gap-separated track");

    // A take in the free gap (it ends before the second block): same track, as before.
    record(&mut t, a_end + rate, 1);
    t.check(t.project().tracks.len() == 2, "a take that overlaps nothing stays on its track");
    t.ctrl(Key::Z);
    t.settle();

    // E6: a click on another track during a take left the held note stuck and dropped what came after.
    t.app().doc.as_mut().unwrap().wave.playhead = a_end + rate;
    t.tap(Key::R, Modifiers::NONE);
    at(&mut t, a_end + rate);
    key_event(&mut t, Key::A, true);
    at(&mut t, a_end + rate + rate / 4);
    let track = t.doc().wave.track;
    let p = t.project().clone();
    let (x, y) = (t.doc().wave.area.left() + 20.0, t.doc().wave.lane_top(&p, 0) + 60.0);
    t.click(x, y);
    t.check(t.doc().wave.track == track, "a click on another track during a take does not leave it");
    at(&mut t, a_end + rate + rate / 2);
    key_event(&mut t, Key::A, false);
    key_event(&mut t, Key::S, true);
    at(&mut t, a_end + rate * 2);
    key_event(&mut t, Key::S, false);
    t.tap(Key::R, Modifiers::NONE);
    t.settle();
    let notes = t.project().tracks[1].blocks.iter().filter_map(|b| b.notes()).find(|n| n.notes.len() == 2).map(|n| n.notes.iter().map(|n| (n.start, n.len)).collect::<Vec<_>>());
    t.check(notes == Some(vec![(0, rate / 2), (rate / 2, rate / 2)]), format!("both notes are in the take, each as long as it was held: {notes:?}"));
    t.ctrl(Key::Z);
    t.settle();

    // R with the playhead inside the first block: the take starts there, on a new track.
    let started = record(&mut t, rate / 4, 1).unwrap_or(0);
    let p = t.project();
    t.check(started == rate / 4 && p.tracks.len() == 3 && p.tracks[2].blocks[0].offset == started, format!("R inside a block records there, on a new track ({started}, {} tracks)", p.tracks.len()));
    t.ctrl(Key::Z);
    t.settle();

    // Grown into the second block: the whole take is on a new track below, the others untouched.
    t.app().doc.as_mut().unwrap().wave.playhead = a_end;
    t.tap(Key::R, Modifiers::NONE);
    at(&mut t, a_end + rate / 4);
    key_event(&mut t, Key::A, true);
    at(&mut t, far + rate); // the key is still down past the second block's start
    key_event(&mut t, Key::A, false);
    t.tap(Key::R, Modifiers::NONE);
    t.settle();
    let p = t.project();
    t.check(p.tracks.len() == 3 && p.tracks[2].blocks.len() == 1, format!("one new track with the take ({} tracks)", p.tracks.len()));
    t.check(p.tracks[2].blocks[0].offset == a_end && p.tracks[2].instrument == kept.tracks[1].instrument, format!("where it was played, with the same instrument ({} of {a_end})", p.tracks[2].blocks[0].offset));
    let (old, new) = (&p.tracks[1].blocks, &kept.tracks[1].blocks);
    t.check(old.len() == 2 && old.iter().zip(new).all(|(a, b)| (a.offset, a.len) == (b.offset, b.len)), "the track it grew on is untouched: nothing cut, nothing pushed");
    t.check(p.tracks[0].blocks.len() == kept.tracks[0].blocks.len() && p.tracks[2].name != p.tracks[1].name, "the audio track is untouched and the new track has its own name");

    // One undo step takes the take and its track away.
    t.ctrl(Key::Z);
    t.check(t.project().tracks.len() == 2 && t.project().tracks[1].blocks.len() == 2, "one Ctrl+Z removed the take and its track");
    t.finish();
}

/// Another sound picked under a held note: the synth is told so (a knob, a rename or a save is none), and the take that runs has the one note
/// that was played.
#[test]
fn drive_a_sound_picked_under_a_held_note() {
    use crate::core::instrument::bank::{Bank, TEST_BANK};
    use crate::gui::live::Turn;
    TEST_BANK.with(|b| *b.borrow_mut() = Some(Bank::raw("Z:/no such folder/bank.sf3".into())));
    let dir = test_dir("held-pick");
    let tone = tone_file(&dir, "tone.wav", 4.0, 44_100, false);
    let mut t = T::new(Setup { name: "held-pick", file: Some(tone), strip: true, ..Default::default() });
    let rate = t.project().sample_rate as u64;
    let p = t.project().clone();
    let (x, y) = (t.doc().wave.area.left() + 88.0, t.doc().wave.lane_top(&p, p.tracks.len()) + ADD_ROW / 2.0);
    t.click(x, y);
    t.settle();
    t.check(t.a().live.turns.last() == Some(&Turn::Track), "another track: its sound at once");
    let turns = |t: &mut T| {
        t.frames(2);
        std::mem::take(&mut t.app().live.turns)
    };
    turns(&mut t);
    t.tap(Key::R, Modifiers::NONE);
    at(&mut t, rate / 2);
    key_event(&mut t, Key::A, true);
    at(&mut t, rate);
    t.app().pick_instrument(1);
    let got = turns(&mut t);
    t.check(got == [Turn::Pick], format!("an instrument picked ({got:?})"));
    at(&mut t, rate * 3 / 2);
    key_event(&mut t, Key::A, false);
    t.tap(Key::R, Modifiers::NONE);
    t.settle();
    let notes = t.project().tracks[1].blocks[0].notes().map(|n| n.notes.len());
    t.check(notes == Some(1), format!("one note in the take ({notes:?})"));

    for x in [0.3, 0.5] {
        t.app().edit_instrument(false, |i| i.sound.set(index("shape"), x));
        let got = turns(&mut t);
        t.check(got == [Turn::Knob], format!("a knob ({got:?})"));
    }
    t.app().edit_instrument(true, |i| i.sound.set(index("shape"), 0.123_456));
    turns(&mut t);
    t.app().save_sound("Held");
    let got = turns(&mut t);
    t.check(!got.contains(&Turn::Pick), format!("saved under a name ({got:?})"));
    t.app().rename_sound("Held", "Held again");
    let got = turns(&mut t);
    t.check(got.is_empty(), format!("renamed ({got:?})"));
    let first = crate::core::instrument::Instrument::default();
    t.app().edit_instrument(true, |i| *i = first);
    let got = turns(&mut t);
    t.check(got == [Turn::Pick], format!("a ready-made sound picked ({got:?})"));
    TEST_BANK.with(|b| *b.borrow_mut() = None);
    t.finish();
}

/// The sound of a take changes while the song plays: that track is silent until the new audio is there, the others go on.
#[test]
fn drive_a_track_is_silent_while_it_is_made_again() {
    let dir = test_dir("hush");
    let tone = tone_file(&dir, "tone.wav", 8.0, 44_100, false);
    let mut t = T::new(Setup { name: "hush", file: Some(tone), strip: true, ..Default::default() });
    let rate = t.project().sample_rate as u64;
    let block = crate::core::instrument::render::test_block(rate as u32, t.project().channels, 0, rate * 4, vec![Note { start: 0, len: rate * 3, key: 60, velocity: 100, bend: Default::default() }], Default::default());
    let mut p = t.project().clone();
    p.tracks.push(Track { blocks: vec![block], ..Track::new_instrument("Keys", "", Default::default()) });
    let id = p.tracks[1].id;
    t.app().apply(crate::core::edit::Edit { project: p, changes: vec![] });
    t.app().doc.as_mut().unwrap().wave.track = id;
    t.settle();
    let heard = |t: &T| t.a().player.snapshot().tracks.iter().map(|t| t.blocks.iter().all(|b| b.source.is_loaded())).collect::<Vec<_>>();
    let shape = |t: &T| t.a().player.snapshot().tracks[1].blocks[0].notes().unwrap().sound.0[index("shape")];
    t.app().play_from(0);
    t.frames(2);
    t.check(t.a().player.is_playing() && heard(&t) == [true, true], "both play");

    // The knob is held for a while: nothing is cut.
    for i in 0..30 {
        t.app().edit_instrument(false, |s| s.sound.set(index("shape"), 0.5 + i as f32 * 0.01));
        t.until(8, |_| false);
        assert_eq!(heard(&t), [true, true], "the old audio goes on under the knob");
    }
    t.app().edit_instrument(true, |s| s.sound.set(index("shape"), 1.0));
    t.doc().ed.hold_task(f32::MIN_POSITIVE);
    t.frame();
    t.check(heard(&t) == [true, true], "no hole at once: it may be ready in a moment");
    let on = t.until(2000, |a| a.hush == crate::gui::hush::Hush::On);
    t.check(on, "the render takes long");
    t.check(heard(&t) == [true, false] && t.a().player.is_playing() && t.project().is_loaded(), "that track is silent, the other goes on, the song itself keeps its audio");
    // The other track's volume turns meanwhile: it starts the render again, the old sound does not come back.
    t.app().track_event(crate::gui::tracks::TrackEvent::Volume(0, -6.0));
    t.frames(3);
    t.check(heard(&t) == [true, false], "still silent under another track's slider");
    t.app().track_event(crate::gui::tracks::TrackEvent::EndTweak);
    t.check(heard(&t) == [true, false], "and when it is let go");
    t.doc().ed.hold_task(f32::INFINITY);
    t.settle();
    t.check(heard(&t) == [true, true] && shape(&t) == 1.0 && t.a().hush == crate::gui::hush::Hush::No, "back, with the new sound");
    t.check(t.a().player.is_playing(), "it never stopped");
    t.finish();
}

/// A song with a tone and a selected instrument track (index 1), the strip open.
fn keys_song(name: &'static str) -> T {
    let tone = tone_file(&test_dir(name), "tone.wav", 1.0, 44_100, false);
    let mut t = T::new(Setup { name, file: Some(tone), strip: true, ..Default::default() });
    let mut p = t.project().clone();
    p.tracks.push(Track::new_instrument("Keys", "", Default::default()));
    let id = p.tracks[1].id;
    t.app().apply(crate::core::edit::Edit { project: p, changes: vec![] });
    t.app().doc.as_mut().unwrap().wave.track = id;
    t.settle();
    t
}

/// A key already down when R is pressed is in the take, from its start.
#[test]
fn drive_a_key_held_at_record_is_in_the_take() {
    let mut t = keys_song("held-key");
    let rate = t.project().sample_rate as u64;
    key_event(&mut t, Key::A, true);
    t.tap(Key::R, Modifiers::NONE);
    at(&mut t, rate);
    key_event(&mut t, Key::A, false);
    at(&mut t, 2 * rate);
    t.app().stop_note_recording();
    t.settle();
    let notes = t.project().tracks[1].blocks.first().and_then(|b| b.notes().map(|n| n.notes.clone())).unwrap_or_default();
    t.check(notes.len() == 1 && notes[0].start < rate / 10 && notes[0].len > rate / 2, format!("one note from the start ({})", notes.len()));
    t.finish();
}

/// The index can't be written when a take ends: its recovery file stays, and the next launch gives the take back, once.
#[cfg(windows)]
#[test]
fn drive_a_take_survives_a_failed_autosave() {
    use std::os::windows::fs::OpenOptionsExt;
    let mut t = keys_song("take-kept");
    let rate = t.project().sample_rate as u64;
    t.app().autosave(true);
    let index = t.session().join("index.toml");
    let hold = std::fs::OpenOptions::new().read(true).share_mode(1).open(&index).unwrap(); // others may read it, not replace it
    t.tap(Key::R, Modifiers::NONE);
    at(&mut t, rate);
    key_event(&mut t, Key::A, true);
    at(&mut t, 2 * rate);
    key_event(&mut t, Key::A, false);
    t.app().stop_note_recording();
    t.settle();
    t.check(t.project().tracks[1].blocks.len() == 1 && t.a().save_failed && notes_files(&t) == 1, "the save failed, the recovery file is kept");
    t.close();
    t.check(matches!(t.a().dialog, Some(super::super::Dialog::AutosaveFailed)), "closing now asks: Retry or Close anyway");
    drop(t); // as a crash: nothing is saved
    drop(hold);
    for launch in 1..=2 {
        let mut t = T::new(Setup { name: "take-kept", restore: true, strip: true, ..Default::default() });
        t.settle();
        t.check(t.project().tracks[1].blocks.len() == 1 && notes_files(&t) == 0, format!("launch {launch}: the take is there once, its file is gone"));
        t.close();
        t.finish();
    }
}

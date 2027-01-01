//! Where things land and what is never lost: takes in a gap, a take being added, a take found after a crash, a sound renamed
//! while a task runs, and the one place R, paste and a file go to.

use super::{test_dir, tone_file, Setup, T};
use crate::core::instrument::NoteEvent;
use crate::gui::{tracks::TrackEvent, Action, TaskKind};
use eframe::egui::{Event, Key, Modifiers};
use std::time::Duration;

const S: u64 = 48_000;

fn blank(name: &'static str) -> T {
    let _ = std::fs::remove_dir_all(test_dir(name).join("sounds"));
    T::new(Setup { name, strip: true, ..Default::default() })
}

fn key(t: &mut T, pressed: bool) {
    t.push(Event::Key { key: Key::A, physical_key: Some(Key::A), pressed, repeat: false, modifiers: Modifiers::NONE });
    t.frame();
}

fn clock(t: &mut T, at: u64) {
    t.app().note_rec.as_mut().expect("a take records").clock = Some(at);
}

fn playhead(t: &mut T, at: u64) {
    let w = &mut t.app().doc.as_mut().unwrap().wave;
    w.playhead = at;
    w.sel.clear();
}

/// A take of `n` notes from the playhead, one every half second, the last key up at the stop.
fn take(t: &mut T, n: u64) {
    t.tap(Key::R, Modifiers::NONE);
    let from = t.a().note_rec.as_ref().expect("records").at();
    for i in 0..n {
        clock(t, from + i * S / 2);
        key(t, true);
        clock(t, from + i * S / 2 + 20_000);
        key(t, false);
    }
    t.tap(Key::R, Modifiers::NONE);
    t.settle();
}

fn starts(t: &T) -> Vec<Vec<u64>> {
    t.project().tracks.iter().map(|t| t.blocks.iter().map(|b| b.offset).collect()).collect()
}

/// B1: the middle one of three takes is played again: the third stays in time. C9: the playhead is where the keys ended.
#[test]
fn the_middle_take_played_again_moves_nothing() {
    let mut t = blank("landing-middle");
    for at in [0, 5 * S, 10 * S] {
        playhead(&mut t, at);
        take(&mut t, 4);
    }
    let b = t.project().tracks[0].blocks[1].clone();
    t.app().doc.as_mut().unwrap().wave.select(b.offset..b.end());
    t.press(Key::Delete);
    playhead(&mut t, 5 * S);
    take(&mut t, 4);
    t.check(starts(&t) == [[0, 5 * S, 10 * S]], format!("the third take is still at 10 s: {:?}", starts(&t)));
    let keys = 5 * S + 3 * S / 2 + 20_000;
    t.check(t.doc().wave.playhead == keys, format!("the playhead is where the keys ended ({} of {keys})", t.doc().wave.playhead));
    // The next take goes on from there: the ring-out of the last one gives way.
    take(&mut t, 1);
    t.check(starts(&t) == [[0, 5 * S, keys, 10 * S]], format!("the next one follows on: {:?}", starts(&t)));
    t.ctrl(Key::Z);
    t.check(t.doc().wave.playhead == keys, "undo puts the playhead back where that take began");
    t.finish();
}

/// B5: while the song plays, R, a paste, a file and C all go where it is, not where Play began.
#[test]
fn everything_goes_where_the_song_is() {
    let tone = tone_file(&test_dir("landing-here"), "tone.wav", 20.0, 48_000, false);
    let mut t = T::new(Setup { name: "landing-here", file: Some(tone.clone()), strip: true, ..Default::default() });
    t.app().doc.as_mut().unwrap().wave.select(0..20 * S);
    t.ctrl(Key::C);
    t.app().track_event(TrackEvent::Add(1));
    playhead(&mut t, 0);
    t.tap(Key::Space, Modifiers::NONE);
    let went = t.until(5000, |a| a.player.pos() > S);
    t.check(went, "the song plays past 1 s");
    let near = |t: &T, at: u64, from: u64| (from..=t.pos()).contains(&at);
    let from = t.pos();
    t.act(Action::Paste);
    let at = t.project().tracks[1].blocks.first().map_or(0, |b| b.offset);
    t.check(near(&t, at, from) && t.playing() && t.pos() < 10 * S, format!("the paste is where the song was ({at} from {from}), and it plays on at {}", t.pos()));
    let from = t.pos();
    t.app().insert_file(tone, None);
    t.settle();
    let at = t.project().tracks.last().unwrap().blocks[0].offset;
    t.check(near(&t, at, from), format!("so is the file ({at} from {from})"));
    let from = t.pos();
    t.act(Action::Split);
    let at = t.project().tracks[0].blocks[1].offset;
    t.check(near(&t, at, from), format!("so is the cut ({at} from {from})"));
    let from = t.pos();
    t.tap(Key::R, Modifiers::NONE);
    let at = t.a().note_rec.as_ref().unwrap().at();
    t.check(near(&t, at, from) && t.playing(), format!("so is the take ({at} from {from})"));
    t.finish();
}

/// C6: Space stops a take as R does. C5: R opens the strip.
#[test]
fn space_stops_a_take_and_r_opens_the_strip() {
    let mut t = blank("landing-space");
    t.app().settings.strip_open = false;
    t.tap(Key::R, Modifiers::NONE);
    t.check(t.a().recording() && t.a().settings.strip_open, "R opened the strip and records");
    clock(&mut t, 0);
    key(&mut t, true);
    clock(&mut t, S);
    key(&mut t, false);
    t.tap(Key::Space, Modifiers::NONE);
    t.settle();
    t.check(!t.a().recording() && starts(&t) == [[0]] && !t.playing(), "Space stopped it, the take is there, nothing plays");
    t.finish();
}

/// B6: quick presses of X on the pad are one undo step.
#[test]
fn quick_presses_of_x_are_one_undo_step() {
    use crate::core::instrument::pad::{self, Pad};
    const PAD: usize = 2;
    let mut t = blank("landing-x");
    let r = t.a().instr.buttons[PAD];
    take(&mut t, 1);
    t.app().instr.inputs[PAD].fake_pad(Some(Pad::default()), true);
    t.click(r.center().x, r.center().y);
    t.frames(3);
    t.wait(100);
    let before = t.project().arp;
    for _ in 0..4 {
        t.app().instr.inputs[PAD].fake_tap(pad::X, 3);
        t.wait(150);
    }
    t.check(t.project().arp != before, "X changed the cascade");
    t.ctrl(Key::Z);
    t.check(t.project().arp == before && starts(&t) == [[0]], "one Ctrl+Z puts it back");
    t.ctrl(Key::Z);
    t.check(starts(&t) == [Vec::<u64>::new()], "the next one takes the take");
    t.finish();
}

/// B7: while a song opens R says so, and Space plays as soon as its sound is ready. C7: Loop is the song's.
#[test]
fn a_song_that_opens_says_so_and_plays_when_it_is_ready() {
    let mut t = blank("landing-open");
    take(&mut t, 90);
    t.act(Action::Loop);
    t.app().autosave(true);
    let first = t.session();
    t.act(Action::NewSong);
    t.check(!t.doc().looping, "a new song does not loop");
    t.app().queue.push(Action::SwitchSong(first));
    t.frame();
    t.check(t.a().song_opens(), "its takes are being made");
    t.check(t.doc().looping, "Loop is on again in the first song");
    t.app().queue.push(Action::Record);
    t.app().queue.push(Action::PlayPause);
    t.frame();
    t.check(!t.a().recording() && !t.playing() && t.a().status.as_ref().is_some_and(|s| s.0.starts_with("Opening")), "R and Space say the song opens");
    t.settle();
    let on = t.until(1000, |a| a.player.is_playing());
    t.check(on, "it plays by itself once it is ready");
    t.finish();
}

/// B3: a take being added has no Cancel, and one that could not be added stays on disk.
#[test]
fn a_take_being_added_can_not_be_cancelled_away() {
    let mut t = blank("landing-cancel");
    t.tap(Key::R, Modifiers::NONE);
    for i in 0..200u64 {
        clock(&mut t, i * S / 2);
        t.app().send_note(NoteEvent::NoteOn { key: 60 + (i % 12) as u8, velocity: 100 });
        clock(&mut t, i * S / 2 + 20_000);
        t.app().send_note(NoteEvent::NoteOff { key: 60 + (i % 12) as u8 });
    }
    t.tap(Key::R, Modifiers::NONE);
    let adding = t.until(3000, |a| a.doc.as_ref().is_some_and(|d| matches!(d.task, Some((TaskKind::Notes(_), _)))));
    t.check(adding, "the take is being added");
    t.check(!t.a().task_cancellable(), "no Cancel is shown");
    t.app().doc.as_ref().unwrap().ed.cancel_task();
    t.settle();
    let kept = std::fs::read_dir(t.session()).unwrap().flatten().any(|e| e.file_name().to_string_lossy().ends_with(".notes"));
    t.check(kept || !t.project().tracks[0].blocks.is_empty(), "stopped all the same, its notes are still on disk");
    t.finish();
}

/// B8: while a task has the song, a sound is not renamed nor saved: its tracks could not follow.
#[test]
fn a_sound_is_not_renamed_while_a_task_runs() {
    let mut t = blank("landing-sound");
    take(&mut t, 1);
    t.app().save_sound("Mine one");
    t.settle();
    let mine = |t: &T| (t.project().tracks[0].instrument.preset.clone(), ["Mine one", "Mine two", "Star"].map(|n| t.a().instr.lib.find(n).is_some()));
    for star in [false, true] {
        t.app().run_task("Saving", TaskKind::Edit, |_, _| {
            std::thread::sleep(Duration::from_millis(200));
            Ok(None)
        });
        if star { t.app().save_sound("Star") } else { t.app().rename_sound("Mine one", "Mine two") }
        t.check(t.a().status.as_ref().is_some_and(|s| s.0.starts_with("Wait")), "it says to wait");
        t.settle();
        t.check(mine(&t) == ("Mine one".into(), [true, false, false]), format!("the track and the list still agree: {:?}", mine(&t)));
    }
    t.app().rename_sound("Mine one", "Mine two");
    t.check(mine(&t) == ("Mine two".into(), [false, true, false]), "then it is renamed, on the track too");
    t.finish();
}

/// B9: a take left by a crash whose track was not saved yet comes back on a new one.
#[test]
fn a_take_whose_track_was_not_saved_comes_back() {
    let mut t = blank("landing-crash");
    take(&mut t, 2);
    t.app().autosave(true);
    let saved = std::fs::read(t.session().join("index.toml")).unwrap();
    t.app().track_event(TrackEvent::Add(1));
    t.settle();
    t.tap(Key::R, Modifiers::NONE);
    let from = t.a().note_rec.as_ref().unwrap().at();
    clock(&mut t, from + S / 2);
    key(&mut t, true);
    clock(&mut t, from + S);
    key(&mut t, false);
    let dir = t.session();
    let rec = std::fs::read_dir(&dir).unwrap().flatten().find(|e| e.file_name().to_string_lossy().ends_with(".notes")).unwrap().path();
    let notes = std::fs::read(&rec).unwrap();
    drop(t);
    std::fs::write(dir.join("index.toml"), saved).unwrap();
    std::fs::write(&rec, notes).unwrap();
    let song = dir.file_name().unwrap().to_string_lossy().into_owned();
    let mut t = T::new(Setup { name: "landing-crash", restore: true, last_song: Some(song), strip: true, ..Default::default() });
    t.settle();
    t.check(starts(&t) == [vec![0], vec![from]], format!("the take is back on a track of its own: {:?}", starts(&t)));
    t.check(!rec.exists(), "and its recovery file is gone");
    t.finish();
}

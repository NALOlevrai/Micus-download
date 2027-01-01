//! v1.19: the songs one recognises (last work first, a listen), the one search, the empty song and what is dropped on it.

use super::{test_dir, tone_file, Setup, T};
use crate::core::{session, songs};
use crate::gui::{dropzone::Dropped, sfx::Heard, Action, Insert};
use eframe::egui::{Key, Modifiers};
use egui_kittest::kittest::Queryable;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

fn root(t: &T) -> PathBuf {
    t.a().songs_root.clone().expect("a songs folder")
}

fn fresh(name: &str) -> PathBuf {
    let dir = test_dir(name);
    let _ = std::fs::remove_dir_all(dir.join("songs"));
    let _ = std::fs::remove_dir_all(dir.join("listen"));
    dir
}

fn heard_dir(t: &T) -> Option<PathBuf> {
    match &t.a().sfx.playing {
        Some(Heard::Song(dir, _)) => Some(dir.clone()),
        _ => None,
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        if e.path().is_dir() {
            copy_dir(&e.path(), &to.join(e.file_name()));
        } else {
            std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

/// A song with a sound in it, then a new blank one: the first is in the list, closed.
fn two_songs(name: &'static str) -> (T, PathBuf) {
    let dir = fresh(name);
    let tone = tone_file(&dir, "tone.wav", 8.0, 44_100, false);
    let mut t = T::new(Setup { name, file: Some(tone), panel: true, ..Default::default() });
    let first = t.session();
    t.app().autosave(true);
    t.app().queue.push(Action::NewSong);
    t.settle();
    (t, first)
}

#[test]
fn the_list_goes_by_last_work_and_a_song_is_heard_one_at_a_time_without_opening_it() {
    let (mut t, first) = two_songs("v119-listen");
    let second = root(&t).join("Copy");
    copy_dir(&first, &second);
    let index = std::fs::File::options().write(true).open(second.join(session::INDEX)).unwrap();
    index.set_modified(SystemTime::now() - Duration::from_secs(3 * 86_400)).unwrap();
    t.app().songs_dirty = true;
    t.frames(3);
    let open = t.session();
    let order: Vec<PathBuf> = t.a().songs.iter().map(|s| s.dir.clone()).collect();
    t.check(order == [open.clone(), first.clone(), second.clone()], format!("last worked first, not last created: {order:?}"));
    t.check(songs::day_label(SystemTime::now()) == "Today" && songs::day_label(SystemTime::now() - Duration::from_secs(86_400)) == "Yesterday", "dates in words");
    let before = std::fs::read(first.join(session::INDEX)).unwrap();

    // A click on the picture of the second row listens.
    t.click(100.0, 48.0 + 28.0 + 8.0 + 76.0 + 39.0);
    let ok = t.until(20_000, |a| a.sfx.playing.is_some());
    t.check(ok && heard_dir(&t) == Some(first.clone()) && t.session() == open, format!("the song plays, the open one stays: {:?}", heard_dir(&t)));
    t.app().listen_song(second.clone(), 1, 0.0);
    let ok = t.until(20_000, |a| matches!(&a.sfx.playing, Some(Heard::Song(_, 1))));
    t.check(ok && heard_dir(&t) == Some(second.clone()), "another one takes its place: one sound at a time");
    t.app().sfx.stop();
    t.frames(2);
    t.check(t.a().sfx.playing.is_none(), "stopped");
    t.check(std::fs::read(first.join(session::INDEX)).unwrap() == before, "listening writes nothing in the song");
    t.finish();
}

#[test]
fn one_search_finds_commands_effects_sounds_and_songs_in_french() {
    let (mut t, first) = two_songs("v119-search");
    let found = |t: &mut T, q: &str| -> Vec<(&'static str, String)> {
        t.app().search.text = q.into();
        t.a().found().into_iter().map(|f| (f.group, f.label)).collect()
    };
    let has = |f: &[(&str, String)], group: &str, part: &str| f.iter().any(|(g, l)| *g == group && l.to_lowercase().contains(part));
    let f = found(&mut t, "réglages");
    t.check(has(&f, "Do", "settings"), format!("a command of the gear: {f:?}"));
    let f = found(&mut t, "BATTERIE");
    t.check(has(&f, "Sounds", "drum"), format!("batterie finds drums: {f:?}"));
    let name = first.file_name().unwrap().to_string_lossy().into_owned();
    let f = found(&mut t, &name);
    t.check(has(&f, "Songs", &name.to_lowercase()), format!("a song by its name: {f:?}"));
    t.app().search.text.clear();

    // Back in the first song (it has a track): an effect on it, by keyboard only.
    t.app().queue.push(Action::SwitchSong(first));
    t.settle();
    let f = found(&mut t, "écho");
    t.check(has(&f, "Effects", "echo"), format!("écho finds Echo: {f:?}"));
    t.app().search.text.clear();
    t.ctrl(Key::F);
    t.frames(2);
    t.type_text("boucle");
    t.frames(2);
    let looping = t.doc().looping;
    t.key(Key::Enter, Modifiers::NONE);
    t.frames(2);
    t.check(t.doc().looping != looping && t.a().search.text.is_empty(), "Ctrl+F, boucle, Enter: looping, and the search closes");
    t.ctrl(Key::F);
    t.type_text("zzzz");
    t.press(Key::Escape);
    t.check(t.a().search.text.is_empty(), "Escape leaves");
    t.finish();
}

#[test]
fn files_dropped_on_an_empty_song_go_with_one_undo_and_the_buttons_come_back() {
    let dir = fresh("v119-empty");
    let files = [("b.wav", 2.0), ("a.wav", 1.0)].map(|(n, s)| tone_file(&dir, n, s, 44_100, false));
    let mut t = T::new(Setup { name: "v119-empty", ..Default::default() });
    let buttons = |t: &T| ["Record", "Play an instrument", "Open a sound"].iter().all(|l| t.h.query_by_label(l).is_some());
    t.check(buttons(&t), "an empty song: its three buttons");
    for f in &files {
        t.h.input_mut().dropped_files.push(Arc::new(Dropped(f.clone())));
    }
    t.frame();
    t.settle();
    let blocks: usize = t.project().tracks.iter().map(|l| l.blocks.len()).sum();
    t.check(t.project().tracks.len() == 1 && blocks == 2 && t.project().sample_rate == 44_100 && !t.doc().temp && !buttons(&t), "one track with both, no button left");
    t.ctrl(Key::Z);
    t.check(t.project().tracks.is_empty() && buttons(&t), "ONE undo: empty again");

    // What runs once ffmpeg is downloaded: every file, in order.
    t.app().insert_at(Insert { paths: vec![files[1].clone(), files[0].clone()], into: None, at: 0, name: None, level: false });
    t.settle();
    t.check(t.project().tracks.len() == 1 && t.project().tracks[0].blocks.len() == 2, "the whole list goes in");
    t.app().doc.as_mut().unwrap().wave.zone = None;
    t.ctrl(Key::Z);

    // The instrument button gives the song a track to play on.
    let r = t.h.get_by_label("Play an instrument").rect();
    t.click(r.center().x, r.center().y);
    t.settle();
    t.check(t.project().tracks.len() == 1 && !buttons(&t), "a track to play on");
    t.finish();
}

#[test]
fn files_dropped_on_a_taken_place_stay_on_one_track() {
    let dir = fresh("v119-taken");
    let first = tone_file(&dir, "start.wav", 6.0, 44_100, false);
    let files = [("a.wav", 1.0), ("b.wav", 2.0)].map(|(n, s)| tone_file(&dir, n, s, 44_100, false));
    let mut t = T::new(Setup { name: "v119-taken", file: Some(first), ..Default::default() });
    let id = t.project().tracks[0].id;
    t.app().insert_at(Insert { paths: files.to_vec(), into: Some(id), at: 44_100, name: None, level: false });
    t.settle();
    let p = t.project();
    let counts: Vec<usize> = p.tracks.iter().map(|l| l.blocks.len()).collect();
    t.check(counts == [1, 2] && p.tracks[1].blocks[0].offset == 44_100 && p.tracks[1].blocks[0].end() == p.tracks[1].blocks[1].offset, format!("both on the new lane, one after the other: {counts:?}"));
    t.finish();
}

#[test]
fn three_hundred_songs_list_fast() {
    let (mut t, first) = two_songs("v119-300");
    for i in 0..300 {
        copy_dir(&first, &root(&t).join(format!("Song {i:03}")));
    }
    let r = root(&t);
    let started = Instant::now();
    let list = songs::list(&r, None, &Default::default());
    let cold = started.elapsed();
    let known = list.iter().map(|s| (s.dir.as_path(), s)).collect();
    let started = Instant::now();
    let again = songs::list(&r, None, &known);
    let warm = started.elapsed();
    t.app().songs_dirty = true;
    t.frames(5);
    let started = Instant::now();
    t.frames(30);
    let frame = started.elapsed() / 30;
    println!("300 songs: first list {cold:?}, again {warm:?}, a frame {frame:?}");
    t.check(again.len() >= 300 && warm < Duration::from_millis(500) && frame < Duration::from_millis(50), format!("first list {cold:?}, again {warm:?}, a frame {frame:?}"));
    t.finish();
}

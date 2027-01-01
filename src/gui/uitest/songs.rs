//! The songs library as GUI tests: launch, Ctrl+N and the panel buttons, switching, rename, delete (the
//! Recycle Bin call is faked: the folder goes to `recycled` next to the songs), a missing source shown and
//! relinked, `.micus` out and in, the fold. Numbered like the other drives.

use super::{drive::fingerprint, test_dir, tone_file, Setup, T};
use crate::core::{instrument::pad::ArpStyle, render::render, songs};
use crate::gui::Action;
use eframe::egui::Key;
use std::path::PathBuf;

fn root(t: &T) -> PathBuf {
    t.a().songs_root.clone().expect("a songs folder")
}

fn name_of(dir: &std::path::Path) -> String {
    dir.file_name().unwrap().to_string_lossy().into_owned()
}

/// Folders in the songs folder (a blank song has one too, with no index yet).
fn folders(t: &T) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(root(t)).map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    v.sort();
    v
}

/// The autosave, now (what a pause of a second does).
fn flush(t: &mut T) {
    t.app().autosave(true);
}

/// The biggest difference between two projects' renders.
fn worst(a: &crate::core::model::Project, b: &crate::core::model::Project) -> f32 {
    let (x, y) = (render(a, 0..a.len()), render(b, 0..b.len()));
    x.iter().zip(&y).flat_map(|(p, q)| p.iter().zip(q)).map(|(p, q)| (p - q).abs()).fold(0.0, f32::max)
}

/// Launch, new, switch and back, rename, delete, fold.
#[test]
fn drive_songs() {
    let dir = test_dir("songs");
    let (one, two) = (tone_file(&dir, "one.wav", 6.0, 44_100, false), tone_file(&dir, "two.wav", 5.0, 48_000, false));
    let mut t = T::new(Setup { name: "songs", panel: true, ..Default::default() });
    // 1: no song at launch: a blank one, in its own folder, named by date and time.
    let first = t.session();
    let name = name_of(&first);
    t.check(t.a().doc.as_ref().is_some_and(|d| d.temp) && first.is_dir() && name.contains('h') && !name.contains(':'), format!("launch with no song opens a blank one: {name}"));
    t.check(t.a().songs.len() == 1 && t.a().songs[0].dir == first, "the panel lists it");
    // 2: a sound goes into it: the song keeps its name, which is also the file name to save under.
    t.app().open_now(one.clone());
    t.settle();
    let d = t.doc();
    t.check(!d.temp && d.name == name && d.export.name == name && t.session() == first, format!("a sound opened in the blank song; saves as '{}'", d.export.name));
    let rate = t.project().sample_rate as u64;
    t.app().doc.as_mut().unwrap().wave.select(rate..rate * 2);
    t.ctrl(Key::X);
    let (len, print) = (t.len(), fingerprint(t.project()));
    flush(&mut t);
    t.check(first.join("index.toml").is_file() && first.join("meta.toml").is_file(), "its autosave wrote the index and the panel's meta file");
    // 3: Ctrl+N: a new blank song, the first one stays as it was. Ctrl+N on a blank song does nothing.
    t.ctrl(Key::N);
    let second = t.session();
    t.check(second != first && t.doc().temp && first.join("index.toml").is_file(), format!("Ctrl+N opened a blank song: {}", name_of(&second)));
    t.ctrl(Key::N);
    t.check(folders(&t).len() == 2, format!("Ctrl+N on a blank song adds none ({:?})", folders(&t)));
    // 4: back to the first: the same audio, and undo still works.
    t.act(Action::SwitchSong(first.clone()));
    t.check(t.session() == first && !second.exists(), "switching back removed the empty blank folder");
    t.check(t.len() == len && fingerprint(t.project()) == print, "the same samples came back");
    t.ctrl(Key::Z);
    t.check(t.len() == len && t.project().tracks[0].blocks.len() == 1, format!("undo still works after a switch ({} frames)", t.len()));
    t.ctrl(Key::Y);
    t.check(t.len() == len, "and so does redo");
    // 5: the + New button on the SONGS row (top right of the 240 wide panel, under the menu bar).
    t.click(197.0, 71.0);
    t.settle();
    t.check(t.doc().temp && t.session() != first, "+ New on the SONGS row opened a blank song");
    t.app().open_now(two.clone());
    t.settle();
    let second = t.session();
    flush(&mut t);
    // 6: rename the open song: the folder, the content and the undo come along; the save name follows.
    let renamed = root(&t).join("Night drive é");
    t.act(Action::RenameSong(second.clone(), "Night drive é".into()));
    t.check(t.session() == renamed && renamed.join("index.toml").is_file() && !second.exists(), "the open song was renamed (folder and index moved)");
    t.check(t.doc().export.name == "Night drive é" && t.a().settings.last_song.as_deref() == Some("Night drive é"), "the name to save under and the last song follow");
    t.check(t.len() == 5 * 48_000 && !t.a().busy(), "its audio was read back from the new folder");
    for bad in ["a:b", "", "  ", "CON", &name] {
        t.act(Action::RenameSong(renamed.clone(), bad.to_string()));
    }
    let status = t.a().status.as_ref().map(|s| s.0.clone()).unwrap_or_default();
    t.check(t.session() == renamed && status.contains("exists"), format!("a name Windows forbids, or one in use, is refused: '{status}'"));
    // 7: delete: a song that is not open, then the open one (the next one opens), then the last one (a blank one opens).
    t.act(Action::DeleteSong(first.clone()));
    let bin = root(&t).with_file_name("recycled");
    t.check(!first.exists() && bin.join(&name).join("index.toml").is_file(), "delete sent the folder to the (faked) Recycle Bin");
    t.act(Action::DeleteSong(renamed.clone()));
    t.check(t.doc().temp && t.session() != renamed && !renamed.exists() && bin.join("Night drive é").is_dir(), "deleting the last song opens a new blank one");
    let blank = t.session();
    t.app().open_now(one.clone());
    t.settle();
    flush(&mut t);
    t.ctrl(Key::N);
    t.app().open_now(two.clone());
    t.settle();
    flush(&mut t);
    let (a, b) = (blank, t.session());
    t.act(Action::DeleteSong(b.clone()));
    t.check(t.session() == a && t.len() == 6 * 44_100 && !b.exists(), "deleting the open song opened the next one, with its audio");
    // 8: fold and unfold the panel with its button.
    t.click(24.0, 71.0);
    t.check(t.a().settings.songs_folded, "the fold button folds the panel");
    t.click(24.0, 71.0);
    t.check(!t.a().settings.songs_folded, "and unfolds it");
    t.finish();
}

/// A relaunch opens the song that was open, else the newest.
#[test]
fn drive_songs_launch() {
    let dir = test_dir("songs-launch");
    let (one, two) = (tone_file(&dir, "one.wav", 4.0, 44_100, false), tone_file(&dir, "two.wav", 3.0, 44_100, false));
    let mut t = T::new(Setup { name: "songs-launch", file: Some(one), ..Default::default() });
    let a = t.session();
    // Each song has its own arpeggio, key and tempo; a new one starts from the last ones used.
    let own = |t: &T| (t.project().arp.map_or(0, |a| a.length), t.project().key.unwrap_or_default(), t.project().tempo.unwrap_or_default());
    let turn = |t: &mut T, (length, key, tempo): (i32, (u8, u8), f32)| {
        t.app().edit_arp(true, ArpStyle { length, ..Default::default() });
        t.app().edit_key(true, key);
        t.app().edit_tempo(true, Some(tempo));
        t.frames(3);
    };
    t.check(own(&t) == (100, (0, 0), 120.0), "the first song has the defaults");
    let (first, second) = ((30, (2, 9), 92.5), (70, (4, 7), 171.0));
    turn(&mut t, first);
    flush(&mut t);
    t.ctrl(Key::N);
    t.app().open_now(two);
    t.settle();
    t.check(own(&t) == first, format!("a new song: {:?}", own(&t)));
    turn(&mut t, second);
    let b = t.session();
    flush(&mut t);
    t.close(); // the window closes
    drop(t);
    let t = T::new(Setup { name: "songs-launch", restore: true, last_song: Some(name_of(&a)), ..Default::default() });
    t.check(t.session() == a && t.len() == 4 * 44_100, "a relaunch opens the song that was open, with its audio");
    t.check(own(&t) == first, format!("and its own arpeggio, key and tempo: {:?}", own(&t)));
    drop(t);
    let t = T::new(Setup { name: "songs-launch", restore: true, ..Default::default() });
    t.check(t.session() == b, "with no last song it opens the newest one");
    t.check(own(&t) == second, format!("with its own: {:?}", own(&t)));
    t.finish();
}

/// A source whose file moved: the song still opens, its blocks are missing, locate fixes them.
#[test]
fn drive_songs_missing() {
    let dir = test_dir("songs-missing");
    let (a, b) = (tone_file(&dir, "voice a.wav", 4.0, 44_100, false), tone_file(&dir, "voice b.wav", 3.0, 44_100, true));
    let other = tone_file(&dir, "not it.wav", 2.0, 44_100, false);
    let moved = dir.join("moved away.wav");
    let _ = std::fs::remove_file(&moved);
    let mut t = T::new(Setup { name: "songs-missing", file: Some(a.clone()), ..Default::default() });
    t.app().insert_file(b.clone(), None);
    t.settle();
    let (before, print) = (t.project().clone(), fingerprint(t.project()));
    flush(&mut t);
    t.close();
    drop(t);
    std::fs::rename(&b, &moved).unwrap();

    // 1: relaunch: no failure, the song opens with its audio, the second sound is flagged.
    let mut t = T::new(Setup { name: "songs-missing", restore: true, ..Default::default() });
    let broken = folders(&t).iter().filter(|n| n.starts_with("session-broken")).count();
    let missing = t.project().missing();
    t.check(broken == 0 && t.a().doc.as_ref().is_some_and(|d| !d.temp) && missing.len() == 1 && missing[0].info.name == "voice b", format!("the song opened with {} source missing, nothing set aside", missing.len()));
    // 2: it plays and exports as silence; the other track is untouched.
    let mut p = t.project().clone();
    p.tracks[0].mute = true;
    let loud = render(&p, 0..p.len()).iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()));
    t.check(loud == 0.0, "a missing block plays as silence");
    t.check(t.a().blocked(&Action::Split).is_none(), "the song can still be edited");
    // 3: the panel and the status bar say so.
    t.frames(3);
    let row = t.a().songs.iter().find(|s| s.dir == t.session()).map(|s| s.missing);
    t.check(row == Some(1), format!("the panel flags the song ({row:?} file missing)"));
    // 4: the file picker's rules: a file of another length is refused, nothing changes.
    let id = missing[0].id;
    t.app().relink(id, other.clone());
    t.settle();
    t.check(matches!(t.a().dialog, Some(crate::gui::Dialog::Error { .. })) && t.project().missing().len() == 1, "a file of another length is refused");
    t.app().dialog = None;
    // 5: the right file relinks every block of the source, as one undo step.
    let steps = t.doc().ed.can_undo();
    t.app().relink(id, moved.clone());
    t.settle();
    t.check(t.project().missing().is_empty() && t.project().is_loaded() && worst(t.project(), &before) < 1e-6 && fingerprint(t.project()) == print, "Locate file relinked the block: same audio as before");
    t.ctrl(Key::Z);
    t.check(t.project().missing().len() == 1 && steps == t.doc().ed.can_undo(), "one undo step takes it back to missing");
    t.ctrl(Key::Y);
    t.check(t.project().missing().is_empty(), "redo relinks again");
    // 6: Remove block (the context menu's other entry): the block goes, the rest stays.
    t.ctrl(Key::Z);
    let n = t.project().tracks[1].blocks.len();
    let (track, idx) = (1, 0);
    let b0 = t.project().tracks[track].blocks[idx].clone();
    let e = crate::core::edit::delete(t.project(), track, b0.offset..b0.end());
    t.app().apply(e);
    t.settle();
    t.check(t.project().tracks[1].blocks.len() < n && t.project().missing().is_empty(), "Remove block took the missing block out");
    t.finish();
}

/// Another file took the name of one the song plays: the song opens, that block is missing, the folder keeps its name.
#[test]
fn a_replaced_original_does_not_hide_the_song() {
    let dir = test_dir("songs-replaced");
    let _ = std::fs::remove_file(dir.join("voice b.wav")); // the last run left the other one
    let (a, b) = (tone_file(&dir, "voice a.wav", 4.0, 44_100, false), tone_file(&dir, "voice b.wav", 3.0, 44_100, true));
    let other = tone_file(&dir, "longer.wav", 5.0, 44_100, false);
    let mut t = T::new(Setup { name: "songs-replaced", file: Some(a), ..Default::default() });
    t.app().insert_file(b.clone(), None);
    t.settle();
    flush(&mut t);
    let song = t.session();
    t.close();
    drop(t);
    std::fs::copy(&other, &b).unwrap();
    let t = T::new(Setup { name: "songs-replaced", restore: true, ..Default::default() });
    t.check(t.session() == song && song.is_dir() && !folders(&t).iter().any(|n| n.starts_with("session-broken")), "the song opened from its own folder");
    let missing = t.project().missing();
    t.check(missing.len() == 1 && missing[0].info.name == "voice b" && t.project().is_loaded(), format!("only the replaced sound is missing ({})", missing.len()));
    t.check(t.a().dialog.is_none(), "no error window");
    t.finish();
}

/// `.micus` out and in.
#[test]
fn drive_songs_pack() {
    let dir = test_dir("songs-pack");
    let one = tone_file(&dir, "one.wav", 5.0, 44_100, false);
    let mut t = T::new(Setup { name: "songs-pack", file: Some(one.clone()), ..Default::default() });
    let rate = t.project().sample_rate as u64;
    t.app().doc.as_mut().unwrap().wave.select(rate..rate * 2);
    t.ctrl(Key::X);
    let song = t.session();
    flush(&mut t);
    let before = t.project().clone();
    let out = dir.join("out dossier é");
    std::fs::create_dir_all(&out).unwrap();
    let dest = out.join("Night drive.micus");
    // 1: the open song: a task, listed among its exports.
    t.app().export_pack_to(song.clone(), dest.clone());
    t.settle();
    flush(&mut t);
    t.frames(3);
    let listed = t.a().songs.iter().find(|s| s.dir == song).map(|s| s.exports.clone()).unwrap_or_default();
    t.check(dest.is_file() && listed == [dest.clone()], format!("exported as .micus and listed under the song ({listed:?})"));
    // 2: opening it makes a new song with its own audio and the same project.
    let original_gone = std::fs::rename(&one, dir.join("one moved.wav")).is_ok();
    t.app().import_pack(dest.clone());
    t.settle();
    let opened = t.session();
    t.check(name_of(&opened) == "Night drive" && opened != song, format!("the .micus opened as a new song: {}", name_of(&opened)));
    t.check(t.project().missing().is_empty() && t.len() == before.len() && worst(t.project(), &before) < 1e-4, "same project and audio (24 bit), with the original file moved away");
    t.check(!t.doc().ed.can_undo() && t.doc().export.name == "Night drive", "no history; it saves under its name");
    let _ = original_gone;
    // 3: another song's .micus, written from its folder; opened again the name is numbered.
    let dest2 = out.join("Night drive again.micus");
    t.app().export_pack_to(song.clone(), dest2.clone());
    t.settle();
    t.check(dest2.is_file() && t.a().status.as_ref().is_some_and(|s| s.0.starts_with("Saved to")), "a song that is not open exports from its folder");
    t.app().import_pack(dest.clone());
    t.settle();
    t.check(name_of(&t.session()) == "Night drive (2)", format!("opening it again numbers the song: {}", name_of(&t.session())));
    t.check(songs::list(&root(&t), None).len() >= 3, "three songs in the library");
    t.finish();
}

/// The left panel in two parts: the open song's files sit under it, and the divider moves and is remembered.
#[test]
fn drive_songs_panel_split() {
    let mut t = T::new(Setup { name: "songs-split", panel: true, ..Default::default() });
    t.app().settings.freesound_key = "test-key".into();
    let root = root(&t);
    let open = t.session();
    let mut list = crate::gui::uitest::fixtures::songs_list(&root, false);
    list[0].dir = open;
    t.app().songs_pinned = true;
    t.app().songs = list;
    t.frames(3);
    let before = t.a().settings.songs_split;
    t.check((before - 0.4).abs() < 1e-6, "the divider starts at 40 %");
    // Drag the divider (a line about 40 % down the panel) 100 px down.
    let h = t.h.ctx.content_rect();
    let y = h.top() + 45.0 + (h.height() - 45.0) * 0.4;
    t.drag(&[(120.0, y), (120.0, y + 50.0), (120.0, y + 100.0)]);
    let after = t.a().settings.songs_split;
    t.check(after > before + 0.05, format!("dragging the divider changes the split ({before:.2} -> {after:.2})"));
    t.finish();
}

/// C4: a song that is only locked, or from a newer Micus, stays where it is; a really broken one is set aside, and the older ones
/// set aside go to the Recycle Bin instead of being erased.
#[test]
fn a_song_that_cannot_be_read_now_is_not_set_aside() {
    use std::os::windows::fs::OpenOptionsExt;
    let mut t = T::new(Setup { name: "songs-unreadable", ..Default::default() });
    let _ = std::fs::remove_dir_all(root(&t).with_file_name("recycled"));
    let base = root(&t);
    let song = |name: &str, index: &str| {
        let d = base.join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("index.toml"), index).unwrap();
        d
    };
    let (newer, locked, broken) = (song("newer", "version = 99\nwhat = 1\n"), song("locked", "version = 3\n"), song("broken", "not toml {"));
    for i in 1..=3 {
        song(&format!("session-broken-100000000{i}"), "old");
    }
    let hold = std::fs::OpenOptions::new().read(true).share_mode(0).open(locked.join("index.toml")).unwrap();
    for d in [&newer, &locked, &broken] {
        t.act(Action::SwitchSong(d.clone()));
        t.app().dialog = None;
    }
    drop(hold);
    t.check(newer.is_dir() && locked.is_dir(), "a newer or locked song keeps its folder");
    t.check(!broken.exists(), "a broken one is set aside");
    let bin = root(&t).with_file_name("recycled");
    t.check(bin.join("session-broken-1000000001").join("index.toml").is_file(), "the oldest one set aside went to the Recycle Bin");
    t.check(folders(&t).iter().filter(|n| n.starts_with("session-broken-")).count() == 3, "the 3 newest stay");
    t.finish();
}

/// A songs folder that refuses writes: the songs go to Micus' own folder and the message says where; when that
/// one refuses too, the autosave fails, so closing asks.
#[test]
fn a_refused_songs_folder_loses_nothing() {
    let dir = test_dir("refused");
    let spare = dir.join("fallback-songs"); // a file at the end of the last run
    let _ = std::fs::remove_file(&spare);
    let _ = std::fs::remove_dir_all(&spare);
    let mut t = T::new(Setup { name: "refused", ..Default::default() });
    // A file where the folder should be: nothing can be made in it.
    let shut = dir.join("shut");
    std::fs::write(&shut, b"").unwrap();
    t.app().songs_root = Some(shut.clone());
    t.app().create_blank();
    t.check(root(&t) == spare && t.session().starts_with(&spare) && t.session().is_dir(), "the new song is in the spare folder");
    t.check(matches!(&t.a().dialog, Some(crate::gui::Dialog::Error { .. })), "a message");
    t.app().dialog = None;
    t.app().add_first_track();
    flush(&mut t);
    t.check(!t.a().save_failed && t.session().join(crate::core::session::INDEX).is_file(), "and is saved there");
    // One list with both folders: an older song of the other one stays in it, both ways round.
    let old = dir.join("music").join("Old one");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::copy(t.session().join(crate::core::session::INDEX), old.join(crate::core::session::INDEX)).unwrap();
    let new = t.session();
    for (root, other) in [(spare.clone(), dir.join("music")), (dir.join("music"), spare.clone())] {
        (t.app().songs_root, t.app().songs_other) = (Some(root), Some(other));
        t.app().refresh_songs();
        t.check([&old, &new].iter().all(|d| t.a().songs.iter().any(|s| &s.dir == *d)), "the songs of both folders");
    }
    (t.app().songs_root, t.app().songs_other) = (Some(spare.clone()), None);
    // The spare folder refuses too.
    std::fs::remove_dir_all(&spare).unwrap();
    std::fs::write(&spare, b"").unwrap();
    t.app().songs_root = Some(shut);
    t.app().drop_doc();
    t.app().create_blank();
    t.app().dialog = None;
    t.app().add_first_track();
    flush(&mut t);
    t.check(t.a().save_failed && t.project().tracks.len() == 1, "work with no folder: the autosave counts as failed");
}

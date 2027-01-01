//! v1.19: no menu bar (right clicks and the gear), SAVE / SAVE SELECTION, several files dropped, the drag handle.

use super::{test_dir, tone_file, Setup, T};
use crate::core::{decode, model::Project, task::TaskCtl};
use crate::gui::{bubble, dropzone::Dropped, menus, tracks::HEADER_W, Action};
use eframe::egui::{Key, Modifiers};
use egui_kittest::kittest::Queryable;
use std::{path::Path, sync::Arc};

fn secs(file: &Path) -> f64 {
    let src = decode::open(file, None, &TaskCtl::default()).expect("the saved file");
    let p = Project::from_source(Arc::new(src));
    p.len() as f64 / p.sample_rate as f64
}

fn texts_has(t: &T, text: &str) -> bool {
    super::audit::shows(t, text)
}

/// Clicks the drawn row `label` of the open menu.
fn pick(t: &mut T, label: &str) {
    let r = menus::spot(&t.a().ctx, label).unwrap_or_else(|| panic!("no menu row {label}"));
    t.click(r.center().x, r.center().y);
    t.settle();
}

#[test]
fn save_writes_the_song_and_save_selection_the_selection() {
    let dir = test_dir("v119-save");
    let tone = tone_file(&dir, "tone.wav", 6.0, 44_100, false);
    let out = dir.join("out");
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let mut t = T::new(Setup { name: "v119-save", file: Some(tone), ..Default::default() });
    let rate = t.project().sample_rate as u64;
    t.check(texts_has(&t, "SAVE") && !texts_has(&t, "SAVE SELECTION"), "nothing selected: SAVE alone");
    let doc = t.app().doc.as_mut().unwrap();
    doc.wave.zone = Some(rate..3 * rate);
    (doc.export.folder, doc.export.format, doc.export.picked) = (out.clone(), "wav", true);
    doc.export.name = "whole".into();
    t.frames(3);
    t.check(texts_has(&t, "SAVE") && texts_has(&t, "SAVE SELECTION"), "a selection: both buttons");
    t.ctrl(Key::S);
    t.settle();
    t.app().doc.as_mut().unwrap().export.name = "part".into();
    t.key(Key::S, Modifiers::CTRL | Modifiers::SHIFT);
    t.settle();
    let (whole, part) = (secs(&out.join("whole.wav")), secs(&out.join("part.wav")));
    t.check((whole - 6.0).abs() < 0.01 && (part - 2.0).abs() < 0.01, format!("Ctrl+S wrote {whole} s, Ctrl+Shift+S {part} s"));
    t.finish();
}

#[test]
fn several_files_dropped_make_one_track_in_name_order() {
    let dir = test_dir("v119-drop");
    let first = tone_file(&dir, "start.wav", 2.0, 44_100, false);
    let files = [("c.wav", 3.0), ("a.wav", 1.0), ("b.wav", 2.0)].map(|(n, s)| tone_file(&dir, n, s, 44_100, false));
    let mut t = T::new(Setup { name: "v119-drop", file: Some(first), ..Default::default() });
    for f in &files {
        t.h.input_mut().dropped_files.push(Arc::new(Dropped(f.clone())));
    }
    t.frame();
    t.settle();
    let p = t.project();
    let rate = p.sample_rate as f64;
    let added: Vec<Vec<f64>> = p.tracks.iter().skip(1).map(|l| l.blocks.iter().map(|b| b.len as f64 / rate).collect()).collect();
    let joined = p.tracks.len() == 2 && p.tracks[1].blocks.windows(2).all(|w| w[0].end() == w[1].offset);
    t.check(joined && added.len() == 1 && added[0].iter().map(|s| s.round()).eq([1.0, 2.0, 3.0]), format!("one new track, a then b then c: {added:?}"));
    t.ctrl(Key::Z);
    t.check(t.project().tracks.len() == 1, "one undo takes them all back");
    t.finish();
}

#[test]
fn the_right_clicks_and_the_gear_hold_what_the_menu_bar_held() {
    let dir = test_dir("v119-menus");
    let tone = tone_file(&dir, "tone.wav", 6.0, 44_100, false);
    let mut t = T::new(Setup { name: "v119-menus", file: Some(tone), panel: true, ..Default::default() });
    let has = |t: &T, rows: &[&str]| rows.iter().all(|r| menus::spot(&t.a().ctx, r).is_some());
    let (area, lane) = (t.doc().wave.area, t.doc().wave.lane_top(t.project(), 0));
    let x = area.left() + HEADER_W + 100.0;

    t.right_click(x, lane + 40.0);
    let rows = ["cut", "copy", "duplicate", "split", "reverse", "sound", "find_silences", "find_clicks", "cleanup", "delete"];
    t.check(rows.iter().all(|r| bubble::ctl(&t.a().ctx, &format!("act:{r}")).is_some()), "a block: its menu");
    let r = bubble::ctl(&t.a().ctx, "act:cleanup").unwrap();
    t.click(r.center().x, r.center().y);
    t.check(["denoise", "remove-dc", "normalize", "mono"].iter().all(|k| bubble::ctl(&t.a().ctx, &format!("act:effect.{k}")).is_some()), "Clean up opens the old Effects menu's four");
    t.press(Key::Escape);

    t.right_click(area.left() + 40.0, lane + 40.0);
    t.check(has(&t, &["New empty track", "Duplicate", "Paste", "Delete"]), "a track header: its menu");
    pick(&mut t, "Duplicate");
    t.check(t.project().tracks.len() == 2, "Duplicate on the header copied the track");

    t.right_click(x, lane - 10.0);
    t.check(has(&t, &["Loop", "Select all"]), "the ruler: its menu");
    pick(&mut t, "Select all");
    t.check(t.a().doc.as_ref().is_some_and(|d| d.wave.play_range().is_some()), "Select all selected");

    t.right_click(x, area.bottom() - 10.0);
    t.check(has(&t, &["Paste", "Undo", "Redo", "Select all", "New track", "New song", "Open…"]), "the empty timeline: its menu");
    pick(&mut t, "Undo");
    t.check(t.project().tracks.len() == 1, "Undo from the timeline");

    let gear = t.h.get_by_label("Settings and help").rect();
    t.click(gear.center().x, gear.center().y);
    t.check(has(&t, &["Settings", "About Micus", "Open log folder"]), "the gear: settings, about, log");
    pick(&mut t, "Settings");
    t.check(t.a().settings_win.is_some(), "Settings opened");
    t.finish();
}

#[test]
fn the_wave_icon_drags_the_rendered_song_out() {
    let dir = test_dir("v119-drag");
    let tone = tone_file(&dir, "tone.wav", 6.0, 44_100, false);
    let mut t = T::new(Setup { name: "v119-drag", file: Some(tone), ..Default::default() });
    t.app().doc.as_mut().unwrap().export.name = "dragged song".into();
    t.frames(3);
    let h = t.h.get_by_label("Drag the song out").rect().center();
    // Held while it renders: the button stays down.
    t.pointer(h.x, h.y, Some(true));
    t.pointer(h.x + 20.0, h.y, None);
    t.pointer(h.x + 40.0, h.y - 20.0, None);
    t.frames(2);
    t.settle();
    let file = t.a().drag_out.dragged.clone();
    t.pointer(h.x + 40.0, h.y - 20.0, Some(false));
    t.check(file.as_ref().is_some_and(|f| f.is_file() && f.file_stem().is_some_and(|s| s == "dragged song")), format!("dragged {file:?}"));
    t.finish();
}

#[test]
fn renaming_another_song_of_the_same_name_keeps_the_last_song() {
    let mut t = T::new(Setup { name: "v119-rename", ..Default::default() });
    let other = test_dir("v119-rename").join("other");
    let _ = std::fs::remove_dir_all(&other);
    let name = t.a().session.as_ref().and_then(|s| s.file_name()).unwrap().to_string_lossy().into_owned();
    let twin = other.join(&name);
    std::fs::create_dir_all(&twin).unwrap();
    t.app().settings.last_song = Some(name.clone());
    t.act(Action::RenameSong(twin.clone(), "Renamed".into()));
    t.check(other.join("Renamed").is_dir() && t.a().settings.last_song.as_deref() == Some(name.as_str()), "the other song was renamed, the last song kept");
    t.finish();
}

#[test]
fn a_right_click_inside_the_selection_keeps_it() {
    let dir = test_dir("v119-part");
    let tone = tone_file(&dir, "tone.wav", 6.0, 44_100, false);
    let mut t = T::new(Setup { name: "v119-part", file: Some(tone), ..Default::default() });
    let (len, rate) = (t.len(), t.project().sample_rate as u64);
    t.app().doc.as_mut().unwrap().wave.select(rate..3 * rate);
    t.frames(2);
    let w = &t.doc().wave;
    let (x, y) = (w.area.left() + HEADER_W + ((2.0 * rate as f64 - w.view.start) / w.view.fpp) as f32, w.lane_top(t.project(), 0) + 40.0);
    t.right_click(x, y);
    t.check(t.doc().wave.range() == Some(rate..3 * rate), "the 2 s stay selected");
    let r = bubble::ctl(&t.a().ctx, "act:delete").expect("the block's menu");
    t.click(r.center().x, r.center().y);
    t.settle();
    t.check(t.len() >= len - 2 * rate && t.project().tracks[0].blocks.iter().map(|b| b.len).sum::<u64>() == len - 2 * rate, format!("Delete took the selection alone: {} of {len}", t.len()));
    t.finish();
}

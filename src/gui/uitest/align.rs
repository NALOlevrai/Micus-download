//! The shared margins and heights of `theme.rs`, measured in what the main screens paint, at the three sizes of the shots.

use super::{audit::texts, Setup, T};
use crate::gui::{sound_panel::ctl, theme::*, Dialog};
use eframe::egui::{self, vec2, Rect};

const SIZES: [(f32, f32); 3] = [(1280.0, 760.0), (1920.0, 1080.0), (760.0, 440.0)];

/// Every filled box painted in the last frame that shows.
fn boxes(t: &T) -> Vec<Rect> {
    fn walk(s: &egui::Shape, clip: Rect, out: &mut Vec<Rect>) {
        match s {
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, clip, out)),
            egui::Shape::Rect(r) if clip.intersects(r.rect) && r.fill.a() > 0 => out.push(r.rect),
            _ => {}
        }
    }
    let mut out = Vec::new();
    t.h.output().shapes.iter().for_each(|s| walk(&s.shape, s.clip_rect, &mut out));
    out
}

/// Where `text` is painted (the first one in `within`).
fn text(t: &T, text: &str, within: Rect) -> Rect {
    texts(t).into_iter().find(|x| x.0 == text && within.contains(x.1.center())).unwrap_or_else(|| panic!("no '{text}' in {within}")).1
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1.0
}

fn shot(name: &'static str, state: &str, songs: bool) -> T {
    let mut t = T::new(Setup { name, strip: true, panel: songs, ..Default::default() });
    t.app().setup_shot(state.into());
    t.app().settings.songs_folded = !songs;
    t.frames(4);
    t
}

/// Both side panels: one head, one place for the fold icon, folded or not, one margin.
#[test]
fn the_side_panels_share_their_margins() {
    let mut t = shot("align-sides", "instr-piano", true);
    t.app().instr.panel_asked = true;
    for (w, h) in SIZES {
        t.h.set_size(vec2(w, h));
        for (songs, sound) in [(false, false), (true, false), (false, true), (true, true)] {
            (t.app().settings.songs_folded, t.app().settings.sound_panel_folded) = (songs, sound);
            t.frames(4);
            let panel = t.a().instr.panel;
            let fold = ctl(&t.a().ctx, "fold").expect("the fold icon").center();
            t.check(near(panel.right() - fold.x, SIDE_FOLDED / 2.0) && near(fold.y - panel.top(), SIDE_HEAD_H / 2.0), format!("{w}: the fold icon keeps its place, {fold} in {panel}"));
            if !sound {
                let at = |id: &str| ctl(&t.a().ctx, id).unwrap_or_else(|| panic!("no {id}"));
                let (name, star) = (at("name"), at("star"));
                t.check(near(name.left(), panel.left() + PAD) && near(name.height(), CONTROL_H) && near(star.center().x, fold.x) && near(star.center().y, name.center().y), format!("{w}: the sound's button {name}, the star {star}"));
                let main = text(&t, "Main", panel);
                t.check(near(main.left(), panel.left() + PAD), format!("{w}: a section's title at the margin, {main}"));
                let head = text(&t, "Soft piano", Rect::from_min_size(panel.min, vec2(panel.width(), SIDE_HEAD_H)));
                t.check(near(head.center().y, fold.y), format!("{w}: the track's name level with the icon, {head}"));
            }
            if !t.a().songs_hidden() {
                let left = Rect::from_min_size(egui::pos2(0.0, panel.top()), vec2(crate::gui::songs_panel::WIDTH, h));
                let (songs, song, lib, new) = (text(&t, "Songs", left), text(&t, "Night drive", left), text(&t, "Library", left), text(&t, "+  New", left));
                t.check(near(song.left(), PAD) && near(lib.left(), PAD) && near(songs.center().y, fold.y) && near(new.center().y, fold.y), format!("{w}: Songs {songs}, a song {song}, Library {lib}, New {new}"));
            }
        }
    }
    t.finish();
}

/// The strip: the inputs in the middle of its height, every control one height, and nothing over something else down to the smallest window.
#[test]
fn the_strip_is_symmetric_and_nothing_overlaps() {
    let mut t = shot("align-strip", "instr-piano", true);
    t.app().instr.inputs[1].fake_source(std::sync::Arc::new(vec![0.0; 4800]));
    t.app().settings.voice_notes = true;
    t.app().instr.inputs[1].set_feel(crate::gui::inputs::Feel { notes: true, tune: 75, gate: 0.0, monitor: false });
    for (w, h) in SIZES {
        t.h.set_size(vec2(w, h));
        for i in 0..4 {
            t.app().instr.input = i;
            t.frames(4);
            let handle = t.a().instr.handle;
            let strip = Rect::from_min_max(handle.left_bottom(), handle.right_bottom() + vec2(0.0, crate::gui::instruments::STRIP_H));
            let (first, last) = (t.a().instr.buttons[0], t.a().instr.buttons[3]);
            t.check(near(first.top() - strip.top(), strip.bottom() - last.bottom()) && near(first.left() - strip.left(), PAD), format!("{w}, input {i}: the list in the middle ({first}, {last} in {strip})"));
            let (octave, scale, key) = (text(&t, "Octave", strip), text(&t, "Scale", strip), text(&t, "Key", strip));
            t.check(near(octave.left(), scale.left()) && near(scale.left(), key.left()) && near(scale.center().y - octave.center().y, key.center().y - scale.center().y), format!("{w}, input {i}: the rows are even"));
            // The boxes right of the labels: three rows, one height, one left edge, centred on their label.
            let right: Vec<Rect> = boxes(&t).into_iter().filter(|b| strip.contains_rect(*b) && b.left() > scale.right() && b.height() > 20.0).collect();
            for (label, n) in [(octave, 2), (scale, 1), (key, 1)] {
                let row: Vec<&Rect> = right.iter().filter(|b| near(b.center().y, label.center().y)).collect();
                t.check(row.len() == n && row.iter().all(|b| near(b.height(), CONTROL_H)) && near(row.iter().map(|b| b.right()).fold(0.0, f32::max), strip.right() - PAD), format!("{w}, input {i}: {row:?} on the row of {label}"));
            }
            let drawn = t.a().instr.pad_rects.iter().find(|r| r.0 == "drawing").expect("a drawing").1;
            t.check(drawn.left() >= first.right() && drawn.right() <= octave.left(), format!("{w}, input {i}: the drawing between the list and the column ({:.0} wide)", drawn.width()));
            let cut: Vec<String> = texts(&t).into_iter().filter(|x| strip.contains(x.1.center()) && x.0.contains('…')).map(|x| x.0).collect();
            t.check(cut.is_empty(), format!("{w}, input {i}: no text cut {cut:?}"));
        }
    }
    t.finish();
}

/// K3, K4: in a narrow window the sound panel folds by itself, so the gamepad's drawing gets the room; its icon opens it all the same.
#[test]
fn the_sound_panel_folds_by_itself_in_a_narrow_window() {
    let mut t = shot("align-fold", "instr-pad", true);
    let drawing = |t: &T| t.a().instr.pad_rects.iter().find(|r| r.0 == "drawing").expect("a drawing").1;
    let open = |t: &T| near(t.a().instr.panel.width(), crate::gui::sound_panel::WIDTH);
    for (w, h, songs, fits, least) in [(760.0, 440.0, false, false, 340.0), (760.0, 440.0, true, false, 340.0), (1000.0, 600.0, true, false, 380.0), (1000.0, 600.0, false, true, 320.0), (1280.0, 760.0, true, true, 410.0), (1920.0, 1080.0, true, true, 670.0)] {
        t.h.set_size(vec2(w, h));
        t.app().settings.songs_folded = !songs;
        (t.app().settings.sound_panel_folded, t.app().instr.panel_asked) = (false, false);
        t.frames(4);
        let wide = drawing(&t).width();
        t.check(open(&t) == fits && !t.a().settings.sound_panel_folded && wide >= least, format!("{w}, songs {songs}: open {}, the drawing {wide} wide", open(&t)));
        // The icon: the other way, and back.
        for now in [!fits, fits] {
            let icon = ctl(&t.a().ctx, "fold").expect("the fold icon").center();
            t.click(icon.x, icon.y);
            t.frames(3);
            t.check(open(&t) == now, format!("{w}, songs {songs}: a click on the icon, open {}", open(&t)));
        }
        t.check(!t.a().settings.sound_panel_folded && drawing(&t).width() == wide, format!("{w}, songs {songs}: as it was, the choice is kept"));
    }
    t.finish();
}

/// C10: with no Freesound key the Library is one line, and its button opens API keys. C12: beside REPLACE the name is read whole.
#[test]
fn the_library_without_a_key_is_one_line_and_the_name_beside_replace_is_whole() {
    let all = Rect::EVERYTHING;
    let mut t = shot("align-nokey", "sounds-nokey", true);
    let (library, key, bottom) = (text(&t, "Library", all), text(&t, "Freesound key", all), t.a().ctx.content_rect().bottom());
    t.check(near(library.center().y, key.center().y) && library.top() > bottom - 48.0 && library.bottom() < bottom, format!("one line at the bottom: {library}, {key}, the panel ends at {bottom}"));
    t.click(key.center().x, key.center().y);
    t.check(t.a().settings_win.as_ref().is_some_and(|w| w.tab == crate::gui::settings_win::Tab::Keys), "the button opens API keys");
    t.app().settings_win = None;
    t.app().settings.freesound_key = "key".into();
    t.frames(4);
    t.check(text(&t, "Library", all).top() < bottom - 150.0, "with a key it is open");

    let mut t2 = shot("align-replace", "save-replace", false);
    t2.h.set_size(vec2(760.0, 440.0));
    t2.frames(4);
    let (name, save) = (text(&t2, &t2.doc().export.name, Rect::from_min_max(egui::pos2(200.0, 340.0), egui::pos2(760.0, 440.0))), text(&t2, "WAV", all));
    let field = boxes(&t2).into_iter().find(|b| b.contains_rect(name) && b.height() < 40.0);
    t2.check(field.is_some() && name.right() < save.left(), format!("the name {name} in its field {field:?}, WAV {save}"));
    t.finish();
    t2.finish();
}

/// The transport at the smallest window: the time, the name's field and the buttons side by side.
#[test]
fn the_transport_has_room_at_the_smallest_window() {
    let mut t = shot("align-transport", "instr-piano", true);
    t.h.set_size(vec2(760.0, 440.0));
    t.frames(4);
    t.check(t.a().songs_hidden() && !t.a().settings.songs_folded, "the songs are folded for lack of room, the choice is kept");
    let all = Rect::from_min_size(egui::Pos2::ZERO, vec2(760.0, 440.0));
    let (file, name) = (text(&t, "FILE", all), texts(&t).into_iter().rfind(|x| x.0 == "Night drive").expect("the file's name").1);
    // The time is painted digit by digit: the last one left of the name.
    let time = texts(&t).into_iter().filter(|x| x.0.len() == 1 && (x.1.center().y - file.center().y).abs() < 4.0 && x.1.height() > 20.0).map(|x| x.1.right()).fold(0.0, f32::max);
    t.check(time > 0.0 && time < name.left() - 4.0 && name.right() < file.left(), format!("the time ends at {time}, the name is {name}, FILE {file}"));
    // The button shows the songs, and the sound panel gives its place.
    let icon = egui::pos2(SIDE_FOLDED / 2.0, t.a().instr.panel.top() + SIDE_HEAD_H / 2.0);
    t.click(icon.x, icon.y);
    t.check(!t.a().songs_hidden() && t.a().settings.sound_panel_folded, "the fold icon shows the songs, the sound panel folds");
    // Less room still: nothing covers the time.
    t.frames(4);
    let file = text(&t, "FILE", all);
    let line: Vec<Rect> = texts(&t).into_iter().filter(|x| (x.1.center().y - file.center().y).abs() < 4.0 && x.1.left() < file.left()).map(|x| x.1).collect();
    let time = line.iter().filter(|r| r.height() > 20.0).map(|r| r.right()).fold(0.0, f32::max);
    let name = line.iter().filter(|r| r.height() <= 20.0).map(|r| r.left()).fold(f32::MAX, f32::min);
    t.check(time > 0.0 && time < file.left() - 4.0 && time < name, format!("with the songs shown the time ends at {time}, the name starts at {name}, FILE {file}"));
    t.finish();
}

/// The windows: a title starts where what is under it does, and a setting's box right after the names.
#[test]
fn the_windows_share_their_margins() {
    let all = Rect::EVERYTHING;
    let mut t = shot("align-windows", "effect-dialog", false);
    let (title, label) = (text(&t, "Noise reduction", all), text(&t, "Amount", all));
    t.check(near(title.left(), label.left()), format!("the title {title}, the setting {label}"));
    t.app().dialog = Some(Dialog::Error { title: "Can't".into(), msg: "One line".into() });
    t.frames(4);
    let (title, msg, more, mark) = (text(&t, "Can't", all), text(&t, "One line", all), text(&t, "Details are in the log.", all), text(&t, "!", all));
    t.check(near(mark.center().y, msg.center().y) && near(msg.left(), more.left()) && near(mark.center().x - 10.0, title.left()), format!("the mark {mark} is on the first line {msg}"));
    t.app().dialog = None;
    let s = t.a().settings.clone();
    t.app().settings_win = Some(crate::gui::settings_win::SettingsWin::new(crate::gui::settings_win::Tab::Audio, &s));
    t.frames(4);
    let (out, inp) = (text(&t, "Output device", all), text(&t, "Input device", all));
    let row = |y: f32| boxes(&t).into_iter().find(|b| near(b.center().y, y) && near(b.height(), BUTTON_H) && b.left() > out.right()).expect("a device box");
    let (a, b) = (row(out.center().y), row(inp.center().y));
    let title = text(&t, "Settings", Rect::from_min_max(egui::pos2(300.0, 100.0), all.max));
    t.check(near(a.width(), 420.0) && near(b.width(), 420.0) && near(a.right(), title.left() + 568.0), format!("the two device boxes, to the edge of the window: {a}, {b}"));
    t.finish();
}

/// The batch window at the smallest size: the names of a series can be told apart, before and during a run, and no text leaves the table.
#[test]
fn the_batch_table_holds_its_texts() {
    for (name, state, whole) in [("align-batch", "batch-setup", true), ("align-batch-run", "batch-running", false)] {
        let mut t = shot(name, state, false);
        t.h.set_size(vec2(760.0, 440.0));
        t.frames(4);
        let table = boxes(&t).into_iter().find(|b| near(b.width(), 330.0) && b.height() > 200.0).expect("the table");
        let inside: Vec<(String, Rect)> = texts(&t).into_iter().skip_while(|x| x.0 != "Batch").filter(|x| table.contains(x.1.left_center())).collect();
        t.check(inside.len() > 8 && inside.iter().all(|x| x.1.right() <= table.right() - 4.0), format!("{state}: every text inside {table}: {inside:?}"));
        let mut names: Vec<&String> = inside.iter().map(|x| &x.0).filter(|n| n.contains("ep1")).collect();
        let n = names.len();
        names.dedup();
        t.check(n == 5 && names.len() == 5 && (!whole || names.iter().all(|n| !n.contains('…'))), format!("{state}: five different names {names:?}"));
        t.finish();
    }
}

/// The part above a pinned section ends after a whole row of knobs.
#[test]
fn a_pinned_section_cuts_no_title() {
    let mut t = shot("align-pinned", "instr-voice-live", true);
    t.frames(4);
    let (panel, voice) = (t.a().instr.panel, ctl(&t.a().ctx, "voice").expect("the Voice section"));
    let last = texts(&t).into_iter().filter(|x| panel.contains(x.1.center()) && x.1.center().y < voice.top()).map(|x| x.1.bottom()).fold(0.0, f32::max);
    let cut = texts(&t).into_iter().filter(|x| x.0 == "Character").count();
    t.check(cut == 0 && last < voice.top(), format!("no title over the pinned section at {} ({last})", voice.top()));
    t.finish();
}

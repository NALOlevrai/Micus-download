//! The window losing the focus in a drag, what a scroll writes to the disk, and which track a dropped sound goes into.

use super::{super::tracks::HEADER_W, drive::fingerprint, *};
use crate::core::{
    instrument::{render::test_block, Note, Sound},
    model::Track,
    session,
};

fn song(name: &'static str) -> T {
    let file = tone_file(&test_dir(name), "tone.wav", 5.0, 48_000, false);
    let mut t = T::new(Setup { name, file: Some(file), ..Default::default() });
    t.settle();
    t
}

/// Where the middle of the first block is on the screen.
fn on_block(t: &T) -> (f32, f32) {
    let d = t.doc();
    let b = &d.ed.project().tracks[0].blocks[0];
    let mid = (b.offset + b.len / 2) as f64;
    (d.wave.area.left() + HEADER_W + ((mid - d.wave.view.start) / d.wave.view.fpp) as f32, d.wave.lane_top(d.ed.project(), 0) + 8.0)
}

/// X5: Alt+Tab in a drag, the button let go over the other window (Micus is not told): the block goes back and the next click moves nothing.
#[test]
fn a_drag_ends_when_the_window_loses_the_focus() {
    let mut t = song("focus-drag");
    let before = fingerprint(t.project());
    let offset = t.project().tracks[0].blocks[0].offset;
    let (x, y) = on_block(&t);
    t.pointer(x, y, Some(true));
    t.pointer(x + 60.0, y, None);
    t.pointer(x + 120.0, y, None);
    t.check(t.doc().wave.dragging(), "the block is held");
    t.push(Event::WindowFocused(false));
    t.push(Event::PointerGone);
    t.frames(2);
    t.check(!t.doc().wave.dragging(), "the window lost the focus: nothing is held");
    t.push(Event::WindowFocused(true));
    t.pointer(x + 200.0, y, None);
    t.click(x + 200.0, y);
    t.settle();
    t.check(t.project().tracks[0].blocks[0].offset == offset && fingerprint(t.project()) == before, "the next click did not drop the block");
    t.finish();
}

/// G15: a scroll or a click in the ruler writes the small view file, not the song's history; the song opens where it was looked at.
#[test]
fn a_scroll_does_not_write_the_history_again() {
    let mut t = song("view-save");
    t.app().autosave(true);
    let dir = t.session();
    let index = || std::fs::read_to_string(dir.join(session::INDEX)).unwrap();
    let first = index();
    let d = t.app().doc.as_mut().unwrap();
    d.wave.playhead = 100_000;
    d.wave.view.start = 4_800.0;
    t.app().autosave(true);
    t.check(index() == first, "the index is as it was");
    let ui = session::restore(&dir).unwrap().unwrap().ui;
    t.check(ui.playhead == 100_000 && ui.view_start == 4_800.0, format!("the view comes back ({} {})", ui.playhead, ui.view_start));
    // Anything else goes in the index, and the view with it.
    t.app().doc.as_mut().unwrap().wave.playhead = 50_000;
    t.app().doc.as_mut().unwrap().export.name = "other".into();
    t.app().autosave(true);
    let ui = session::restore(&dir).unwrap().unwrap().ui;
    t.check(index() != first && ui.playhead == 50_000 && ui.export_name == "other", "a real change is in the index, with the newer view");
    t.finish();
}

/// G14: a dropped sound goes into any track that holds no notes, whatever its sound panel says; not into one that holds notes.
#[test]
fn a_dropped_sound_goes_by_what_the_track_holds() {
    let mut t = song("drop-rule");
    let mut p = t.project().clone();
    p.tracks[0].instrument.preset = "Changed".into();
    let note = Note { start: 0, len: 4_000, key: 60, velocity: 100, bend: Default::default() };
    p.tracks.push(Track::new("Notes", vec![test_block(p.sample_rate, p.channels, 0, 8_000, vec![note], Sound::default())]));
    let (audio, notes) = (p.tracks[0].id, p.tracks[1].id);
    t.app().apply(crate::core::edit::Edit { project: p, changes: vec![] });
    t.check(t.a().audio_track(Some(audio)) == Some(audio), "the audio track takes it though its sound was changed");
    t.check(t.a().audio_track(Some(notes)).is_none(), "the track with notes does not, though its sound is the default one");
    t.finish();
}

/// G5: a double-click on the pan rail is one undo step, back to the value before the first click; one click still sets the value.
#[test]
fn a_double_click_on_a_rail_is_one_undo_step() {
    let mut t = song("rail-double");
    let mut p = t.project().clone();
    (p.tracks[0].volume_db, p.tracks[0].pan) = (-6.0, 0.5);
    t.app().apply(crate::core::edit::Edit { project: p, changes: vec![] });
    t.frames(2);
    let get = |t: &T| (t.project().tracks[0].volume_db, t.project().tracks[0].pan);
    let (x, top) = (t.doc().wave.area.left() + 60.0, t.doc().wave.lane_top(t.project(), 0));
    // The middle of the balance row.
    let (y, after) = (top + 57.0, (-6.0, 0.0));
    t.forget_clicks();
    t.click(x, y);
    t.click(x, y);
    t.frames(30);
    t.check(get(&t) == after, format!("the double-click reset it ({:?})", get(&t)));
    t.ctrl(Key::Z);
    t.check(get(&t) == (-6.0, 0.5), format!("one Ctrl+Z gave the value before back ({:?})", get(&t)));
    t.forget_clicks();
    t.click(x, y);
    t.frames(30);
    t.check(get(&t) != (-6.0, 0.5) && get(&t) != after, format!("one click sets the value under it ({:?})", get(&t)));
    t.ctrl(Key::Z);
    t.check(get(&t) == (-6.0, 0.5), "and is one undo step");
    // On the name bar it renames (the volume stays).
    t.forget_clicks();
    t.click(x, top + 24.0);
    t.click(x, top + 24.0);
    t.frames(2);
    t.type_text("Lead");
    t.press(Key::Enter);
    t.frames(30);
    t.check(t.project().tracks[0].name.ends_with("Lead") && get(&t) == (-6.0, 0.5), format!("a double-click on the name bar renamed: '{}' {:?}", t.project().tracks[0].name, get(&t)));
    t.finish();
}

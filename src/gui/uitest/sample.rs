//! Sample sounds in the window: a block dragged onto the sound panel, a file dropped on it, the markers, one undo step each,
//! and the zoom-out that shows a whole long song.

use super::{drive::fingerprint, test_dir, tone_file, Setup, T};
use crate::core::instrument::{params::{index, PARAMS}, sample::{Samples, State}};
use crate::gui::{dropzone::Dropped, sound_panel::ctl, theme::BLOCK_STRIP_H, tracks::HEADER_W, Action};
use eframe::egui::{self, Key, Modifiers};

/// The first block's strip, a little in from its left edge.
fn strip(t: &T) -> (f32, f32) {
    let d = t.doc();
    let p = d.ed.project();
    let b = &p.tracks[0].blocks[0];
    let x = d.wave.area.left() + HEADER_W + (((b.offset + b.len / 4) as f64 - d.wave.view.start) / d.wave.view.fpp) as f32;
    (x, d.wave.lane_top(p, 0) + BLOCK_STRIP_H / 2.0)
}

fn sample_id(t: &T) -> u32 {
    t.a().selected_track().map_or(0, |(_, tr)| tr.instrument.sound.sample())
}

#[test]
fn drive_sample_by_block_and_file() {
    let dir = test_dir("sample");
    let tone = tone_file(&dir, "tone.wav", 4.0, 44_100, false);
    let mut t = T::new(Setup { name: "sample", file: Some(tone.clone()), strip: true, ..Default::default() });
    t.frames(3);
    let before = fingerprint(t.project());
    let block = t.project().tracks[0].blocks[0].clone();
    t.check(sample_id(&t) == 0 && t.a().instr.panel.width() > 100.0, "the track plays the synth, the panel is there");

    // 1: a block dragged onto the panel: the track becomes a sample, the block stays.
    let (x, y) = strip(&t);
    let panel = t.a().instr.panel;
    t.check(t.a().instr.list.is_none(), "the list of sounds is closed");
    t.drag(&[(x, y), (x + 40.0, y + 30.0), (panel.center().x, panel.center().y), (panel.center().x + 2.0, panel.center().y)]);
    t.settle();
    let id = sample_id(&t);
    let after = &t.project().tracks[0].blocks[0];
    t.check(id > 0, format!("the track plays a sample (id {id})"));
    t.check(after.offset == block.offset && after.start == block.start && after.len == block.len, "the block did not move");
    let r = Samples::global().reference(id).expect("the sample has a reference");
    t.check(r.path == tone && r.end - r.start == block.len && r.rate == 44_100, format!("it references the original file {:?}, {}..{}", r.path.file_name(), r.start, r.end));
    t.check(Samples::global().state(id) == State::Ready, "its audio is ready");
    t.check(Samples::global().title(id) == block.label() && block.label() == "tone.wav", format!("the sound is named like its block: {}", Samples::global().title(id)));
    t.frames(2);
    let ctx = t.a().ctx.clone();
    t.check(ctl(&ctx, "wave").is_some() && ctl(&ctx, "root").is_some() && ctl(&ctx, "noise").is_some() && ctl(&ctx, "volume").is_some(), "the panel shows the sample's waveform and root key");
    t.check(t.a().instr.title(&t.project().tracks[0].instrument) == "tone.wav" && ctl(&ctx, "raw-tag").is_none(), "the button has the sample's name");
    let s = t.project().tracks[0].instrument.sound;
    t.check(s.idle(&PARAMS[index("shape")]) && s.idle(&PARAMS[index("decay")]) && !s.idle(&PARAMS[index("noise")]), "Shape and Decay are dim on a sample, Noise is not");

    // 2: markers and root key are plain sound settings; one undo goes back to the synth.
    let sound = t.project().tracks[0].instrument.sound;
    t.check(sound.0[index("root")] == 60.0 && sound.0[index("send")] == 1.0 && sound.0[index("brightness")] == 1.0, "root C4, whole sample, filter open");
    t.act(Action::Undo);
    t.settle();
    t.check(sample_id(&t) == 0 && fingerprint(t.project()) == before, "one undo gives the synth back");
    t.ctrl(Key::Y);
    t.settle();
    t.check(sample_id(&t) == id, "redo brings the sample back");

    // 3: a sound file dropped on the panel does the same, as one step. The list of sounds, open here, closes on it.
    t.act(Action::Undo);
    t.settle();
    let name = ctl(&ctx, "name").unwrap().center();
    t.click(name.x, name.y);
    t.check(t.a().instr.list.is_some(), "the list is open");
    let file2 = tone_file(&dir, "other.wav", 1.0, 44_100, false);
    let panel = t.a().instr.panel;
    t.h.input_mut().hovered_files.push(egui::HoveredFile { path: Some(file2.clone()), ..Default::default() });
    t.pointer(panel.center().x, panel.center().y, None);
    t.frames(2);
    t.check(t.a().instr.drop_on_panel, "a file over the panel is a target for it");
    t.h.input_mut().hovered_files.clear();
    t.h.input_mut().dropped_files.push(std::sync::Arc::new(Dropped(file2.clone())));
    t.frames(2);
    let ok = t.until(10_000, |a| a.selected_track().is_some_and(|(_, tr)| tr.instrument.sound.sample() > 0));
    t.settle();
    t.check(ok && t.a().instr.list.is_none(), "the dropped file became the sound");
    let id2 = sample_id(&t);
    t.check(Samples::global().reference(id2).is_some_and(|r| r.path == file2 && r.end == 44_100), "it references the dropped file, whole");
    t.check(t.project().tracks.len() == 1 && t.project().tracks[0].blocks.len() == 1, "no block was added");
    t.act(Action::Undo);
    t.settle();
    t.check(sample_id(&t) == 0, "one undo gives the synth back");
    t.finish();
}

/// The waveform's drag (a new selection, then an edge), the loop button, a preset that drops the sample, one undo each.
#[test]
fn drive_sample_panel_edits() {
    use crate::core::instrument::sample::SampleRef;
    let dir = test_dir("sample-edits");
    let tone = tone_file(&dir, "tone.wav", 4.0, 44_100, false);
    let mut t = T::new(Setup { name: "sample-edits", file: Some(tone.clone()), strip: true, ..Default::default() });
    t.frames(3);
    let b = t.project().tracks[0].blocks[0].clone();
    let id = Samples::global().intern(&SampleRef { path: tone.clone(), rate: 44_100, channels: 2, start: b.start, end: b.start + b.len });
    t.app().edit_instrument(true, |i| i.sound.pick_sample(id));
    t.settle();
    t.until(10_000, |_| Samples::global().state(id) == State::Ready);
    t.frames(3);
    let ctx = t.a().ctx.clone();
    let sound = |t: &T| t.project().tracks[0].instrument.sound;
    let (sstart, send) = (index("sstart"), index("send"));
    t.check(sound(&t).0[sstart] == 0.0 && sound(&t).0[send] == 1.0, "the whole sound is selected by default");
    let wave = ctl(&ctx, "wave").unwrap();
    let (y, x) = (wave.center().y, |f: f32| wave.left() + f * wave.width());

    // A drag on the curve is a new selection.
    t.drag(&[(x(0.25), y), (x(0.4), y), (x(0.75), y), (x(0.75), y)]);
    let s = sound(&t);
    t.check((s.0[sstart] - 0.25).abs() < 0.03 && (s.0[send] - 0.75).abs() < 0.03, format!("dragging made the selection {:.2}..{:.2}", s.0[sstart], s.0[send]));
    // A drag from near an edge moves that edge only.
    t.drag(&[(x(0.25) + 2.0, y), (x(0.4), y), (x(0.5), y), (x(0.5), y)]);
    let s = sound(&t);
    t.check((s.0[sstart] - 0.5).abs() < 0.03 && (s.0[send] - 0.75).abs() < 0.03, format!("dragging the start edge gave {:.2}..{:.2}", s.0[sstart], s.0[send]));
    t.act(Action::Undo);
    t.settle();
    t.check((sound(&t).0[sstart] - 0.25).abs() < 0.03, "one undo took the edge drag back");
    // A double-click selects it all again.
    t.click(x(0.5), y);
    t.click(x(0.5), y);
    t.check(sound(&t).0[sstart] == 0.0 && sound(&t).0[send] == 1.0, "a double-click on the curve selects the whole sound");

    // The loop button.
    let lp = ctl(&ctx, "loop").unwrap().center();
    t.click(lp.x, lp.y);
    t.check(sound(&t).0[index("loop")] == 1.0, "Loop is on");

    // Reset puts the knobs back and keeps the sample, its root key and the loop.
    t.app().edit_instrument(true, |i| {
        i.sound.set(index("echo"), 0.5);
        i.sound.set(index("root"), 50.0);
    });
    t.settle();
    // The pill is under the fold of a sample's panel: scroll to it.
    let pc = t.a().instr.panel.center();
    t.wheel(pc.x, pc.y, -400.0, Modifiers::NONE);
    t.frames(3);
    let r = ctl(&ctx, "reset").unwrap().center();
    t.click(r.x, r.y);
    t.settle();
    let s = sound(&t);
    t.check(s.0[index("echo")] == PARAMS[index("echo")].default && s.sample() == id && s.0[index("root")] == 50.0 && s.0[index("loop")] == 1.0, format!("Reset gave the knobs back and kept the sample, root key and loop (echo {}, root {}, loop {}, sample {})", s.0[index("echo")], s.0[index("root")], s.0[index("loop")], s.sample()));

    // A preset takes the sound whole: the sample goes (one undo brings it back).
    let l = t.a().instr.panel.left();
    // The sound's name scrolls with the panel now: back to the top, over the margin (no knob under the wheel).
    t.wheel(l + 4.0, pc.y, 400.0, Modifiers::NONE);
    t.frames(30);
    let name = ctl(&ctx, "name").unwrap().center();
    t.click(name.x, name.y);
    let row = ctl(&ctx, "sound:Soft piano").unwrap().center();
    t.click(row.x, row.y);
    t.settle();
    let close = ctl(&ctx, "name").unwrap().center();
    t.click(close.x, close.y); // the list stays open: its button closes it
    t.frames(3);
    t.settle();
    t.check(sound(&t).sample() == 0 && ctl(&ctx, "volume").is_some(), format!("picking a preset dropped the sample; name {name:?} then {close:?}, list {}", t.a().instr.list.is_some()));
    t.act(Action::Undo);
    t.settle();
    t.check(sound(&t).sample() == id, "one undo gave the sample back");
    t.finish();
}

#[test]
fn drive_sample_survives_a_reopen() {
    use crate::core::{instrument::sample::SampleRef, session};
    let dir = test_dir("sample-saved");
    let tone = tone_file(&dir, "gone.wav", 2.0, 44_100, false);
    let mut t = T::new(Setup { name: "sample-saved", file: Some(tone.clone()), strip: true, ..Default::default() });
    t.frames(3);
    let b = t.project().tracks[0].blocks[0].clone();
    let r = SampleRef { path: tone.clone(), rate: 44_100, channels: 2, start: b.start, end: b.start + b.len };
    let id = Samples::global().intern(&r);
    t.app().edit_instrument(true, |i| i.sound.pick_sample(id));
    t.settle();
    // The index keeps the reference, and restoring it gives a sound with the same sample.
    let saved = t.session();
    let p = t.project().clone();
    session::save(&saved, &Default::default(), &p, std::iter::empty(), std::iter::empty()).unwrap();
    let text = std::fs::read_to_string(saved.join(session::INDEX)).unwrap();
    t.check(text.contains("[current.tracks.instrument.sample]") && text.contains("gone.wav"), "the song file names the sample's source");
    let back = session::restore(&saved).unwrap().unwrap();
    t.check(back.project.tracks[0].instrument.sound.sample() == id, "the sample is the same after a reopen");
    t.finish();
}

#[test]
fn drive_zoom_out_goes_to_an_hour() {
    let dir = test_dir("sample-zoom");
    let long = tone_file(&dir, "long.wav", 300.0, 8_000, false);
    let mut t = T::new(Setup { name: "sample-zoom", file: Some(long), ..Default::default() });
    t.frames(3);
    let (rate, len) = (t.project().sample_rate as f64, t.len() as f64);
    for _ in 0..40 {
        let (x, y) = (t.doc().wave.area.center().x, t.doc().wave.area.center().y);
        t.wheel(x, y, -400.0, Modifiers::CTRL);
        t.frame();
    }
    let d = t.doc();
    let visible = d.wave.visible_frames();
    t.check(d.wave.view.start == 0.0 && (visible / rate - 3600.0).abs() < 2.0, format!("the furthest zoom-out shows {:.0} s across for a {:.0} s song", visible / rate, len / rate));
    t.finish();
}

//! v1.19, the bottom strip: the block of scales, piano, Octave and Tempo; the wheel and middle click on numbers; drums; Keep.

use super::{Setup, T};
use crate::core::instrument::gm;
use eframe::egui::{vec2, Event, Key, Modifiers, PointerButton};
use egui_kittest::kittest::Queryable;

const KEYBOARD: usize = 0;
const PAD: usize = 2;

fn blank(name: &'static str) -> T {
    let _ = std::fs::remove_dir_all(super::test_dir(name).join("sounds"));
    let mut t = T::new(Setup { name, strip: true, ..Default::default() });
    t.app().add_first_track();
    t.frames(3);
    t
}

fn click(t: &mut T, label: &str) {
    t.h.get_by_label(label).click();
    t.frames(3);
}

fn middle(t: &mut T, x: f32, y: f32) {
    let pos = eframe::egui::pos2(x, y);
    for pressed in [true, false] {
        t.h.event(Event::PointerMoved(pos));
        t.h.event(Event::PointerButton { pos, button: PointerButton::Middle, pressed, modifiers: Modifiers::NONE });
        t.frames(1);
    }
    t.frames(2);
}

fn play(t: &mut T, key: Key) {
    for pressed in [true, false] {
        t.h.event(Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers: Modifiers::NONE });
        t.frames(3);
    }
}

fn blocks(t: &T) -> usize {
    t.project().tracks[0].blocks.len()
}

#[test]
fn a_scale_button_and_a_piano_key_change_the_song_and_old_settings_show() {
    let mut t = blank("strip-s1");
    let key = |t: &T| t.project().key;
    click(&mut t, "Scale: Minor");
    click(&mut t, "Key: F#");
    t.check(key(&t) == Some((2, 6)) && (t.a().settings.scale, t.a().settings.key) == (2, 6), format!("{:?}", key(&t)));
    // The keyboard plays in it: the first white key is F#4.
    play(&mut t, Key::A);
    t.check(t.a().phrase_keys() == [66], format!("{:?}", t.a().phrase_keys()));
    t.ctrl(Key::Z);
    t.check(key(&t) == Some((2, 0)), "one undo step each");
    // A song and settings written before: their scale and key are lit.
    for name in ["Octave", "Scale: All", "Key: G#"] {
        t.check(t.h.query_by_label(name).is_some(), name);
    }
    t.check(t.h.query_by_label("Tempo").is_none(), "the keyboard has no use for the tempo");
    click(&mut t, "Scale: All");
    let before = key(&t);
    click(&mut t, "Key: D");
    t.check(key(&t) == before, "All notes has no key on the keyboard");
    t.finish();
}

#[test]
fn the_wheel_steps_a_number_and_a_middle_click_resets_it() {
    let mut t = blank("strip-wheel");
    let c = t.h.get_by_label("Octave").rect().center();
    let octave = |t: &mut T| t.app().instr.inputs[KEYBOARD].octave_now().0;
    t.wheel(c.x, c.y, 1.0, Modifiers::NONE);
    t.frames(3);
    let up = octave(&mut t);
    t.check(up == 5 && t.a().settings.octave == 5, "a notch up");
    middle(&mut t, c.x, c.y);
    let rest = octave(&mut t);
    t.check(rest == 4, "middle click: the octave at rest");
    let r = t.a().instr.buttons[PAD].center();
    t.click(r.x, r.y);
    t.frames(4);
    let c = t.h.get_by_label("Tempo").rect().center();
    let tempo = |t: &T| t.project().tempo.unwrap_or_default();
    t.wheel(c.x, c.y, 3.0, Modifiers::NONE);
    t.frames(40);
    t.check(tempo(&t) == 123.0, format!("{}", tempo(&t)));
    middle(&mut t, c.x, c.y);
    t.check(tempo(&t) == 120.0, format!("middle click: {}", tempo(&t)));
    t.finish();
}

#[test]
fn a_drum_kit_lies_on_the_keys_from_the_kick_with_no_scale() {
    let mut t = blank("strip-drums");
    click(&mut t, "Scale: Minor");
    click(&mut t, "Key: F#");
    t.app().edit_instrument(true, |i| i.sound.set(crate::core::instrument::params::index("instrument"), gm::KIT as f32));
    t.frames(5);
    t.check(t.h.query_by_label("Octave").is_none() && t.h.query_by_label("Scale: Minor").is_none(), "no block for drums");
    for key in [Key::A, Key::S, Key::D, Key::F, Key::G] {
        play(&mut t, key);
    }
    play(&mut t, Key::X); // the octave keys do nothing
    play(&mut t, Key::A);
    t.check(t.a().phrase_keys() == [36, 38, 42, 46, 39, 36], format!("{:?}", t.a().phrase_keys()));
    t.finish();
}

#[test]
fn what_was_played_waits_to_be_kept() {
    let mut t = blank("strip-keep");
    let shown = |t: &T| t.h.query_by_label("Keep").is_some();
    play(&mut t, Key::A);
    t.check(!shown(&t) && blocks(&t) == 0, "not before the silence");
    t.press(Key::Enter);
    t.frames(2);
    t.check(blocks(&t) == 0, "Enter keeps its meaning without a ghost");
    t.app().pass_silence();
    t.frames(3);
    t.check(shown(&t) && blocks(&t) == 0, "shown, not written");
    // Something new takes its place.
    play(&mut t, Key::S);
    t.check(!shown(&t) && t.a().phrase_keys() == [62], format!("{:?}", t.a().phrase_keys()));
    t.app().pass_silence();
    t.frames(3);
    t.press(Key::Escape);
    t.frames(3);
    t.check(!shown(&t) && t.a().phrase_keys().is_empty(), "Esc drops it");
    // An edit leaves it: another scale, another sound.
    play(&mut t, Key::D);
    t.app().pass_silence();
    t.frames(3);
    click(&mut t, "Scale: Major");
    t.app().edit_instrument(true, |i| i.sound.set(crate::core::instrument::params::index("instrument"), 4.0));
    t.frames(3);
    t.check(shown(&t) && t.a().phrase_keys() == [64], format!("an edit leaves it: {:?}", t.a().phrase_keys()));
    // Enter keeps it: one block, one undo step.
    play(&mut t, Key::A);
    play(&mut t, Key::S);
    t.app().pass_silence();
    t.frames(3);
    t.press(Key::Enter);
    t.frames(3);
    t.settle();
    t.check(blocks(&t) == 1 && !shown(&t), format!("kept: {}", blocks(&t)));
    t.ctrl(Key::Z);
    t.frames(3);
    t.check(blocks(&t) == 0, "one undo");
    // The button does the same.
    play(&mut t, Key::A);
    t.app().pass_silence();
    t.frames(3);
    click(&mut t, "Keep");
    t.settle();
    t.check(blocks(&t) == 1, "by its button");
    // Nothing while a take records.
    t.tap(Key::R, Modifiers::NONE);
    play(&mut t, Key::A);
    t.app().pass_silence();
    t.frames(3);
    t.check(!shown(&t), "recording");
    t.tap(Key::R, Modifiers::NONE);
    t.settle();
    t.finish();
}

/// `cargo test strip_shots -- --ignored`: the strip of each input, drums and Keep, in `%TEMP%\micus-v119\4`.
#[test]
#[ignore = "needs a GPU adapter"]
fn strip_shots() {
    let dir = std::env::temp_dir().join("micus-v119").join("4");
    std::fs::create_dir_all(&dir).unwrap();
    let mut t = T::new(Setup { name: "strip-shots", strip: true, wgpu: true, ..Default::default() });
    t.app().setup_shot("instr-piano".into());
    t.frames(6);
    for (w, h) in [(1280.0, 720.0), (1440.0, 860.0)] {
        t.h.set_size(vec2(w, h));
        let save = |t: &mut T, name: &str| {
            t.frames(5);
            let img = t.h.render().unwrap();
            let file = std::fs::File::create(dir.join(format!("{name}-{w}x{h}.png"))).unwrap();
            let mut enc = png::Encoder::new(std::io::BufWriter::new(file), img.width(), img.height());
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().unwrap().write_image_data(img.as_raw()).unwrap();
        };
        t.app().instr.input = KEYBOARD;
        t.frames(5);
        click(&mut t, "Scale: Minor");
        click(&mut t, "Key: F#");
        save(&mut t, "keyboard");
        for (i, name) in [(PAD, "gamepad"), (3, "mouse")] {
            t.app().instr.input = i;
            save(&mut t, name);
        }
        t.app().instr.inputs[1].fake_source(std::sync::Arc::new(vec![0.0; 4800]));
        t.app().settings.voice_notes = true;
        t.app().instr.inputs[1].set_feel(crate::gui::inputs::Feel { notes: true, tune: 75, gate: 0.0, monitor: false });
        t.app().instr.input = 1;
        save(&mut t, "voice");
        t.app().instr.input = KEYBOARD;
        t.frames(5);
        for key in [Key::A, Key::D, Key::G, Key::S, Key::H] {
            play(&mut t, key);
            t.wait(120);
        }
        t.app().pass_silence();
        save(&mut t, "keep");
        t.app().edit_instrument(true, |i| i.sound.set(crate::core::instrument::params::index("instrument"), gm::KIT as f32));
        save(&mut t, "drums");
        t.ctrl(Key::Z);
    }
}

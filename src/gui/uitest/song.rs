//! What belongs to the song whatever plays it: its scale and key, its tempo.

use super::{gamepad::tap, test_dir, Setup, T};
use crate::core::instrument::{mouse, pad::{self, Pad}, NoteEvent};
use crate::gui::fx_rows;
use eframe::egui::{pos2, Event, Id, Key, Modifiers, PointerButton, Rect};
use egui_kittest::kittest::Queryable;
use std::collections::BTreeSet;

const KEYBOARD: usize = 0;
const PAD: usize = 2;
const MOUSE: usize = 3;

pub fn tempo_box(t: &T) -> Option<Rect> {
    t.h.ctx.data(|d| d.get_temp(Id::unique("tempo-box")))
}

fn blank(name: &'static str) -> T {
    let _ = std::fs::remove_dir_all(test_dir(name).join("sounds"));
    let mut t = T::new(Setup { name, strip: true, ..Default::default() });
    // A song with a track: something to play on.
    t.app().add_first_track();
    t.frames(3);
    t
}

fn input(t: &mut T, i: usize) {
    // The strings hold the pointer until the mouse's thread has seen the button up: on a loaded machine that takes a while.
    let chosen = (0..50).any(|_| {
        let c = t.a().instr.buttons[i].center();
        t.click(c.x, c.y);
        t.wait(20);
        t.a().instr.input == i
    });
    assert!(chosen, "input {i} can't be chosen");
    t.frames(3);
}

/// Picks `name` on the scale buttons (0) or on the piano of the keys (1).
fn pick(t: &mut T, list: usize, name: &str) {
    let what = if list == 0 { format!("Scale: {}", if name == "All notes" { "All" } else { name }) } else { format!("Key: {name}") };
    t.h.get_by_label(&what).click();
    t.frames(3);
}

fn classes(e: &[NoteEvent]) -> BTreeSet<u8> {
    e.iter().filter_map(|e| if let NoteEvent::NoteOn { key, .. } = e { Some(key % 12) } else { None }).collect()
}

/// The notes each input can play, as pitch classes: ten white keys, the chords and the melody of the pad, the strings of the mouse.
fn notes_of(t: &mut T, i: usize) -> BTreeSet<u8> {
    let mut all = BTreeSet::new();
    match i {
        KEYBOARD => {
            for key in [Key::A, Key::S, Key::D, Key::F, Key::G, Key::H, Key::J, Key::K, Key::L] {
                let ctx = t.h.ctx.clone();
                let raw = |pressed| Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers: Modifiers::NONE };
                ctx.input_mut(|i| i.events = vec![raw(true)]);
                all.extend(classes(&t.app().instr.inputs[KEYBOARD].events(&ctx, true)));
                t.app().instr.inputs[KEYBOARD].release_all();
            }
        }
        PAD => {
            for place in 0..8 {
                let a = pad::place_angle(place).to_radians();
                let at = (a.cos(), a.sin());
                t.app().instr.inputs[PAD].fake_pad(Some(Pad::default()), true);
                t.wait(60);
                t.app().instr.inputs[PAD].fake_pad(Some(Pad { left: at, right: at, ..Default::default() }), true);
                t.wait(120);
                all.extend(classes(&t.app().instr.inputs[PAD].held()));
            }
            t.app().instr.inputs[PAD].fake_pad(Some(Pad::default()), true);
            t.wait(100);
        }
        _ => {
            let r = t.a().instr.pad_rects.iter().find(|r| r.0 == "drawing").expect("the strings").1;
            // The melody held in each of its places: the chord follows it.
            for n in 0..mouse::NOTES {
                let at = pos2(r.left() + (n as f32 + 0.5) / mouse::NOTES as f32 * r.width(), r.center().y);
                for (pressed, buttons) in [(true, mouse::SING), (false, 0)] {
                    t.push(Event::PointerMoved(at));
                    t.push(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
                    t.app().instr.inputs[MOUSE].fake_mouse(Some((at, buttons)));
                    t.wait(60);
                    all.extend(classes(&t.app().instr.inputs[MOUSE].held()));
                }
            }
        }
    }
    all
}

/// I1: one scale and key, whatever plays: the notes are the same, one Ctrl+Z takes a change back, and quick presses of the D-pad are one.
#[test]
fn every_input_plays_in_the_key_of_the_song() {
    let mut t = blank("song-key");
    t.app().instr.inputs[PAD].fake_pad(Some(Pad::default()), true);
    let key = |t: &T| t.project().key;
    t.check(key(&t) == Some((0, 0)), format!("a first song: {:?}", key(&t)));
    // Each list is changed from another input.
    input(&mut t, MOUSE);
    pick(&mut t, 0, "Minor");
    input(&mut t, PAD);
    pick(&mut t, 1, "F");
    t.check(key(&t) == Some((2, 5)), format!("F minor: {:?}", key(&t)));
    let scale: BTreeSet<u8> = (0..12).filter(|n| pad::scale_bits(2, 5) >> n & 1 == 1).collect();
    for i in [KEYBOARD, PAD, MOUSE] {
        input(&mut t, i);
        let notes = notes_of(&mut t, i);
        t.check(notes.is_subset(&scale) && notes.len() >= 5 && (i != KEYBOARD || notes == scale), format!("input {i} in F minor: {notes:?}"));
    }
    input(&mut t, PAD);
    for button in [pad::RIGHT, pad::RIGHT, pad::RIGHT] {
        tap(&mut t, button);
    }
    t.check(key(&t) == Some((2, 8)), format!("the D-pad: {:?}", key(&t)));
    t.ctrl(Key::Z);
    t.check(key(&t) == Some((2, 5)), format!("one Ctrl+Z for the three presses: {:?}", key(&t)));
    t.frames(5);
    t.check(key(&t) == Some((2, 5)), "and the pad follows it");
    t.ctrl(Key::Z);
    t.check(key(&t) == Some((2, 0)), "then the key chosen in the list");
    t.ctrl(Key::Y);
    t.check(key(&t) == Some((2, 5)), "Ctrl+Y");
    // A new song starts with it, and the settings file has one key.
    t.check((t.a().settings.scale, t.a().settings.key) == (2, 5), "kept for the next song");
    t.finish();
}

/// I2: the tempo is typed, turned and dragged, one undo step each; the Pumps go with it and have no tempo of their own; it comes back with the song.
#[test]
fn the_tempo_of_the_song_leads_its_pumps() {
    let mut t = blank("song-tempo");
    input(&mut t, PAD);
    let tempo = |t: &T| t.project().tempo.unwrap_or_default();
    let c = tempo_box(&t).expect("the tempo").center();
    t.check(tempo(&t) == 120.0, "a first song");
    // What is typed counts once it is whole.
    t.click(c.x, c.y);
    t.ctrl(Key::A);
    t.type_text("9");
    t.frames(2);
    t.check(tempo(&t) == 120.0, "typing");
    t.type_text("2.5");
    t.press(Key::Enter);
    t.frames(3);
    t.check(tempo(&t) == 92.5 && t.a().settings.tempo == 92.5, format!("typed: {}", tempo(&t)));
    t.wheel(c.x, c.y, 3.0, Modifiers::NONE);
    t.frames(40);
    t.check(tempo(&t) == 96.0, format!("three notches: {}", tempo(&t)));
    t.drag(&[(c.x, c.y), (c.x + 10.0, c.y), (c.x + 40.0, c.y), (c.x + 60.0, c.y), (c.x + 60.0, c.y)]);
    t.frames(3);
    let dragged = tempo(&t);
    t.check(dragged > 110.0 && dragged.fract() == 0.0, format!("dragged: {dragged}"));
    t.ctrl(Key::Z);
    t.check(tempo(&t) == 96.0, "one step for the drag");
    // A slow drag does not stick on a whole number, either way.
    for by in [-1.0, 1.0] {
        let slow: Vec<(f32, f32)> = (0..42).map(|i| (c.x + by * i.min(40) as f32, c.y)).collect();
        t.drag(&slow);
        t.frames(3);
        let moved = (tempo(&t) - 96.0) * by;
        t.check((12.0..=20.0).contains(&moved), format!("a pixel at a time, {by}: {}", tempo(&t)));
        t.ctrl(Key::Z);
    }
    t.ctrl(Key::Z);
    t.check(tempo(&t) == 92.5, "one for the wheel");
    t.ctrl(Key::Z);
    t.check(tempo(&t) == 120.0, "one for the number");
    // A Pump starts at the song's tempo, has no bar for it and follows it.
    t.app().edit_tempo(true, Some(100.0));
    t.app().track_fx_act(crate::gui::bubble::Act::Add("pump"));
    t.frames(3);
    let pump = |t: &T| t.project().tracks[0].fx.get("pump").map(|s| s.values.clone());
    t.check(pump(&t) == Some(vec![60.0, 100.0]), format!("{:?}", pump(&t)));
    let bar = |t: &T, i: usize| fx_rows::ctl(&t.a().ctx, &format!("bar:pump:{i}"));
    t.check(bar(&t, 1).is_none(), "no tempo of its own");
    let c = tempo_box(&t).unwrap().center();
    t.wheel(c.x, c.y, -10.0, Modifiers::NONE);
    t.frames(40);
    t.check(pump(&t) == Some(vec![60.0, 90.0]), format!("with the song: {:?}", pump(&t)));
    t.ctrl(Key::Z);
    t.check(pump(&t) == Some(vec![60.0, 100.0]) && tempo(&t) == 100.0, "and back in one step");
    t.finish();
}

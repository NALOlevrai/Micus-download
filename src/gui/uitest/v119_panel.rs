//! v1.19, the sound panel: the square, what "More" holds, the list that stays open.

use super::{Setup, T};
use crate::core::instrument::params::{index, Sound, PARAMS};
use crate::gui::sound_panel::ctl;
use eframe::egui::{Key, Modifiers, Rect};

fn at(t: &T, id: &str) -> Rect {
    ctl(&t.a().ctx, id).unwrap_or_else(|| panic!("no control {id}"))
}

fn press(t: &mut T, id: &str) {
    let c = at(t, id).center();
    t.click(c.x, c.y);
    t.settle();
}

fn sound(t: &T) -> Sound {
    t.a().selected_track().expect("a track").1.instrument.sound
}

fn value(t: &T, id: &str) -> f32 {
    sound(t).0[index(id)]
}

fn one_track(name: &'static str) -> T {
    let mut t = T::new(Setup { name, strip: true, ..Default::default() });
    t.app().add_first_track();
    t.app().settings.more_open = false;
    t.settle();
    t
}

#[test]
fn the_square_and_its_knobs_are_one_setting() {
    let mut t = one_track("v119-square");
    let start = sound(&t);
    t.check(sound(&t) == start && ctl(&t.a().ctx, "brightness").is_none(), "opening the panel changes nothing; Brightness is under More");
    let r = at(&t, "square").shrink(10.0);
    t.drag(&[(r.center().x, r.center().y), (r.center().x, r.center().y), (r.right(), r.top()), (r.right(), r.top())]);
    t.check(value(&t, "brightness") > 0.99 && value(&t, "release") > value_of(&start, "release") && value(&t, "decay") > value_of(&start, "decay"), "dragged to bright and long");
    t.ctrl(Key::Z);
    t.check(sound(&t) == start, "one undo step");
    t.drag(&[(r.center().x, r.center().y), (r.left(), r.bottom()), (r.left(), r.bottom()), (r.left(), r.bottom())]);
    let (b, rel) = (value(&t, "brightness"), value(&t, "release"));
    t.check(b < 0.01 && rel <= PARAMS[index("release")].min + 0.1, format!("dark and short: {b} {rel}"));
    t.middle_click(r.center().x, r.center().y);
    t.settle();
    t.check(!sound(&t).differs(&start), "a middle click goes back to where the sound started");
    press(&mut t, "more");
    t.check(ctl(&t.a().ctx, "brightness").is_some() && t.a().settings.more_open, "More holds the rest, and it is remembered");
    t.finish();
}

fn value_of(s: &Sound, id: &str) -> f32 {
    s.0[index(id)]
}

#[test]
fn a_recording_moves_on_both_axes_and_more_hides_what_does_nothing() {
    let mut t = one_track("v119-hidden");
    t.app().pick_instrument(25);
    t.settle();
    t.app().settings.more_open = true;
    t.frames(3);
    let shown = |t: &T, id: &str| ctl(&t.a().ctx, id).is_some();
    t.check(!shown(&t, "shape") && !shown(&t, "decay") && shown(&t, "release") && shown(&t, "octave"), "no Shape, no Decay on a recording");
    let (release, r) = (value(&t, "release"), at(&t, "square").shrink(10.0));
    t.drag(&[(r.center().x, r.center().y), (r.left(), r.top()), (r.left(), r.top())]);
    t.check(value(&t, "brightness") < 0.01 && value(&t, "release") > release, "dark and long act on it");
    t.app().pick_instrument(crate::core::instrument::gm::KIT);
    t.frames(3);
    t.check(!shown(&t, "octave"), "a drum kit has no Pitch");
    t.finish();
}

#[test]
fn the_list_stays_open_the_keyboard_plays_and_the_tries_are_one_undo() {
    let mut t = one_track("v119-list");
    let first = t.a().selected_track().unwrap().1.instrument.clone();
    press(&mut t, "name");
    for _ in 0..2 {
        t.press(Key::ArrowDown);
        t.frames(3);
    }
    let second = t.a().selected_track().unwrap().1.instrument.clone();
    t.check(t.a().instr.list.is_some() && second.preset != first.preset, format!("the arrows change the sound: {} then {}", first.preset, second.preset));
    t.check(!t.a().ctx.egui_wants_keyboard_input(), "no text field takes the keys: the keyboard plays");
    t.key(Key::Escape, Modifiers::NONE);
    t.frames(2);
    t.check(t.a().instr.list.is_none(), "Escape closes it");
    t.ctrl(Key::Z);
    t.check(t.a().selected_track().unwrap().1.instrument.preset == first.preset, "one undo step for all the tries");
    t.finish();
}

#[test]
fn the_wheel_over_a_knob_does_not_scroll_the_panel() {
    let mut t = one_track("v119-wheel");
    t.app().settings.more_open = true;
    t.frames(3);
    let (square, knob) = (at(&t, "square"), at(&t, "volume"));
    let volume = value(&t, "volume");
    t.wheel(knob.center().x, knob.center().y, -2.0, Modifiers::NONE);
    t.frames(30);
    t.check(value(&t, "volume") < volume && at(&t, "square") == square, "the value moved, not the panel");
    t.finish();
}

#[test]
fn the_one_search_finds_the_buttons() {
    let mut t = one_track("v119-search");
    for (typed, label) in [("record", "Record"), ("enregistrer", "Save"), ("sauvegarder", "Save"), ("réglages", "Settings")] {
        t.app().search.text = typed.into();
        t.check(t.a().found().iter().any(|f| f.label == label), format!("{typed} finds {label}"));
    }
    t.finish();
}


#[test]
fn a_drag_in_the_square_and_back_gives_the_sound_back() {
    let mut t = one_track("v119-square-back");
    let (d, rel) = (index("decay"), index("release"));
    t.app().edit_instrument(true, |i| {
        i.sound.set(d, PARAMS[d].from_pos(0.1));
        i.sound.set(rel, PARAMS[rel].from_pos(0.9));
    });
    t.frames(3);
    let start = sound(&t);
    let inner = at(&t, "square").shrink2(eframe::egui::vec2(54.0, 19.0));
    let x = inner.left() + PARAMS[index("brightness")].to_pos(value(&t, "brightness")) * inner.width();
    let y = inner.bottom() - (PARAMS[d].to_pos(value(&t, "decay")) + PARAMS[rel].to_pos(value(&t, "release"))) / 2.0 * inner.height();
    t.drag(&[(x, y), (x, inner.top()), (x, y), (x, y)]);
    t.settle();
    t.check(sound(&t) == start, format!("{} {}", value(&t, "decay"), value(&t, "release")));
    t.finish();
}

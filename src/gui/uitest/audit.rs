//! The interface audit of 2026-12-24: what stayed open or held when what it was about went away, and the keys of the dialogs.

use super::{test_dir, tone_file, Setup, T};
use crate::core::instrument::params::index;
use crate::gui::{settings_win::Tab, sound_panel::ctl, Action, Dialog};
use eframe::egui::{self, Key, Modifiers, Rect};

fn at(t: &T, id: &str) -> Rect {
    ctl(&t.a().ctx, id).unwrap_or_else(|| panic!("the panel did not draw {id}"))
}

fn press(t: &mut T, id: &str) {
    let c = at(t, id).center();
    t.click(c.x, c.y);
}

/// Every text painted in the last frame, with its place.
pub fn texts(t: &T) -> Vec<(String, Rect)> {
    fn walk(s: &egui::Shape, clip: Rect, out: &mut Vec<(String, Rect)>) {
        match s {
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, clip, out)),
            egui::Shape::Text(x) if clip.intersects(x.visual_bounding_rect()) => out.push((x.galley.text().to_string(), Rect::from_min_size(x.pos, x.galley.size()))),
            _ => {}
        }
    }
    let mut out = Vec::new();
    t.h.output().shapes.iter().for_each(|s| walk(&s.shape, s.clip_rect, &mut out));
    out
}

pub fn shows(t: &T, text: &str) -> bool {
    texts(t).iter().any(|x| x.0 == text)
}

fn select(t: &mut T, i: usize) {
    let p = t.project().clone();
    t.app().doc.as_mut().unwrap().wave.pick(&p, i);
    t.frames(2);
}

/// The songs of the shots: three tracks that play, the last one selected, the strip open.
fn piano(name: &'static str) -> T {
    let mut t = T::new(Setup { name, strip: true, ..Default::default() });
    t.app().setup_shot("instr-piano".into());
    t.app().settings.songs_folded = true;
    t.settle();
    t
}

/// U3, U5: the sound list, the star's name and "+ Effect" are the selected track's: another track, another song or an undo ends them.
#[test]
fn drive_what_is_open_goes_with_its_track() {
    let mut t = piano("audit-open");
    press(&mut t, "name");
    t.check(t.a().instr.list.is_some(), "the list is open");
    t.tap(Key::Escape, Modifiers::NONE);
    t.frames(2);
    t.check(t.a().instr.list.is_none(), "one Escape closed it");
    press(&mut t, "name");
    t.app().instr.fx_adding = true;
    select(&mut t, 1);
    t.check(t.a().instr.list.is_none() && !t.a().instr.fx_adding, "another track: the list and + Effect are closed");
    press(&mut t, "name");
    t.act(Action::NewSong);
    t.check(t.a().instr.list.is_none(), "another song: the list is closed");
    t.finish();
}

/// U4: the star's name is saved by Enter or the star, a click anywhere else gives up.
#[test]
fn drive_the_star_saves_only_when_asked() {
    let mut t = piano("audit-star");
    let _ = std::fs::remove_dir_all(t.a().instr.dir.join("mine"));
    t.app().instr.rescan();
    let mine = |t: &T| t.a().instr.lib.presets.iter().filter(|p| p.mine).count();
    press(&mut t, "star");
    t.check(t.a().instr.save.is_some(), "the star asks for a name");
    let p = t.project().clone();
    let (x, y) = (t.doc().wave.area.left() + 60.0, t.doc().wave.lane_top(&p, 1) + 14.0);
    t.click(x, y);
    t.settle();
    t.check(t.a().instr.save.is_none() && mine(&t) == 0, format!("a click on another track saved nothing ({} sounds)", mine(&t)));
    press(&mut t, "star");
    press(&mut t, "volume");
    t.settle();
    t.check(t.a().instr.save.is_none() && mine(&t) == 0, "nor a click in the panel");
    press(&mut t, "star");
    press(&mut t, "star");
    t.settle();
    t.check(t.a().instr.save.is_none() && mine(&t) == 1, "a second click on the star saved it");
    t.finish();
}

/// U32: an undo, another track or another song lets go of the knob or the rail that is held.
#[test]
fn drive_a_held_knob_lets_go() {
    let mut t = piano("audit-held");
    let reverb = index("reverb");
    let get = |t: &T, i: usize| t.project().tracks[i].instrument.sound.0[reverb];
    let grab = |t: &mut T| {
        let c = at(t, "reverb").center();
        t.pointer(c.x, c.y, Some(true));
        for k in 1..=4 {
            t.pointer(c.x, c.y - 10.0 * k as f32, None);
        }
        c
    };
    let before = get(&t, 2);
    let c = grab(&mut t);
    t.check(get(&t, 2) > before + 0.1, "the knob turns");
    t.app().queue.push(Action::Undo);
    t.frames(4);
    t.pointer(c.x, c.y - 41.0, None);
    t.check(get(&t, 2) == before, format!("undone, the button still down: {before:.2} → {:.2}", get(&t, 2)));
    t.pointer(c.x, c.y - 41.0, Some(false));
    t.settle();

    // The track goes away under the hand: the next one keeps its own value.
    let next = get(&t, 1);
    let c = grab(&mut t);
    t.app().queue.push(Action::Delete);
    t.frames(4);
    t.pointer(c.x, c.y - 60.0, None);
    t.check(t.project().tracks.len() == 2 && get(&t, 1) == next, format!("the next track kept {next:.2} ({:.2})", get(&t, 1)));
    t.pointer(c.x, c.y - 60.0, Some(false));
    t.settle();

    // A rail of a header, the same.
    let p = t.project().clone();
    let (x, y) = (t.doc().wave.area.left() + 40.0, t.doc().wave.lane_top(&p, 0) + 6.0 + 18.0 + 12.0);
    let was = p.tracks[0].volume_db;
    t.pointer(x, y, Some(true));
    t.pointer(x + 5.0, y, None);
    t.check(t.project().tracks[0].volume_db != was, "the volume rail moves");
    t.app().queue.push(Action::Undo);
    t.frames(4);
    t.check(t.project().tracks[0].volume_db == was, format!("undone, the button still down: {was} → {}", t.project().tracks[0].volume_db));
    t.pointer(x + 5.0, y, Some(false));

    // But a press that selects another track goes on with its own gesture: a header is dragged to another place.
    let names = |t: &T| t.project().tracks.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
    let (first, top) = (names(&t), |t: &T, i: usize| t.doc().wave.lane_top(t.project(), i));
    t.settle();
    select(&mut t, 1);
    let (x, y0, y1) = (t.doc().wave.area.left() + 60.0, top(&t, 0) + 66.0, top(&t, 2) - 5.0);
    t.drag(&[(x, y0), (x, y0 + 10.0), (x, y0 + 40.0), (x, y1), (x, y1)]);
    t.check(names(&t) != first, format!("the header moved: {first:?} → {:?}", names(&t)));
    t.finish();
}

/// U2, U6: Escape leaves the open list before the window; Enter is the main button.
#[test]
fn drive_dialog_keys() {
    let dir = test_dir("audit-keys");
    let tone = tone_file(&dir, "tone.wav", 2.0, 44_100, false);
    let mut t = T::new(Setup { name: "audit-keys", file: Some(tone.clone()), ..Default::default() });
    let s = t.a().settings.clone();
    t.app().settings_win = Some(crate::gui::settings_win::SettingsWin::new(Tab::Audio, &s));
    t.frames(3);
    let rate = texts(&t).into_iter().find(|x| x.0 == "48 000 Hz").expect("the recording rate").1.center();
    t.click(rate.x, rate.y);
    t.check(egui::Popup::is_any_open(&t.a().ctx), "the list of rates is open");
    t.tap(Key::Escape, Modifiers::NONE);
    t.frames(2);
    t.check(t.a().settings_win.is_some() && !egui::Popup::is_any_open(&t.a().ctx), "Escape closed the list and kept the window");
    t.tap(Key::Escape, Modifiers::NONE);
    t.frames(2);
    t.check(t.a().settings_win.is_none(), "the next one closed the window");

    t.check(t.a().blocked(&Action::Effect("denoise")).is_some() && t.a().blocked(&Action::FindSilences).is_some(), "nothing selected: the Effects menu has nothing to act on");
    t.act(Action::SelectAll);
    t.act(Action::Effect("denoise"));
    t.check(matches!(t.a().dialog, Some(Dialog::Effect { .. })), "the Denoise dialog is open");
    t.tap(Key::Enter, Modifiers::NONE);
    t.settle();
    t.check(t.a().dialog.is_none() && t.project().tracks[0].blocks[0].fx.is_some(), "Enter applied it");
    t.app().dialog = Some(Dialog::StopSaving);
    t.frames(2);
    t.tap(Key::Enter, Modifiers::NONE);
    t.frames(2);
    t.check(t.a().dialog.is_some(), "Enter does not answer Stop saving?");
    t.app().dialog = Some(Dialog::Notice { title: "N".into(), msg: "m".into() });
    t.frames(2);
    t.tap(Key::Enter, Modifiers::NONE);
    t.frames(2);
    t.check(t.a().dialog.is_none(), "Enter is OK");
    // Batch: nothing to run, then a file.
    let out = dir.join("out");
    let _ = std::fs::remove_dir_all(&out);
    (t.app().settings.batch.folder, t.app().settings.batch.steps) = (Some(out.clone()), vec!["normalize".into()]);
    for files in [vec![], vec![tone]] {
        let some = !files.is_empty();
        t.act(Action::Batch(files));
        t.frames(3);
        t.tap(Key::Enter, Modifiers::NONE);
        t.frames(2);
        let states = |a: &crate::gui::App| a.batch.as_ref().and_then(|w| w.states()).map_or(0, |s| s.len());
        t.check(states(t.a()) == some as usize, format!("Batch, Enter with a file {some}: runs {}", states(t.a())));
        let over = t.until(30_000, |a| a.batch.as_ref().is_none_or(|w| !w.running()));
        t.check(over && out.exists() == some, "it is over");
        t.app().batch = None;
        t.frames(2);
    }
    t.finish();
}

/// U27: the wheel turns the rails of a header as it does a knob, one undo step a burst, and the tracks stay; beside a rail they scroll.
#[test]
fn drive_the_wheel_turns_the_rails() {
    let mut t = piano("audit-rails");
    let p = t.project().clone();
    let (x, y) = (t.doc().wave.area.left() + 40.0, t.doc().wave.lane_top(&p, 0) + 36.0);
    let (volume, pan) = (p.tracks[0].volume_db, p.tracks[0].pan);
    for _ in 0..3 {
        t.wheel(x, y, 1.0, Modifiers::NONE);
    }
    t.check(t.project().tracks[0].volume_db == volume + 1.5, format!("three notches on the volume: {volume} → {}", t.project().tracks[0].volume_db));
    t.wheel(x, y + 20.0, -2.0, Modifiers::NONE);
    t.check((t.project().tracks[0].pan - (pan - 0.1)).abs() < 1e-4, format!("two on the pan: {pan} → {}", t.project().tracks[0].pan));
    t.pointer(x + 400.0, y, None);
    t.frames(2);
    t.ctrl(Key::Z);
    t.check(t.project().tracks[0].pan == pan && t.project().tracks[0].volume_db == volume + 1.5, "one undo takes the pan back");
    t.ctrl(Key::Z);
    t.check(t.project().tracks[0].volume_db == volume, "one more the volume");
    t.finish();
}

/// U8: a track of audio alone shows a sound only when something plays it.
#[test]
fn drive_audio_alone_shows_no_sound() {
    let mut t = T::new(Setup { name: "audit-audio", ..Default::default() });
    t.app().setup_shot("multitrack".into());
    t.app().settings.strip_open = false;
    t.settle();
    t.check(ctl(&t.a().ctx, "name").is_none() && ctl(&t.a().ctx, "star").is_none() && shows(&t, "Effects"), "the effects alone");
    t.app().settings.strip_open = true;
    t.frames(3);
    t.check(ctl(&t.a().ctx, "name").is_some(), "the keyboard plays it: its sound is there");
    t.finish();
}

/// Play answers every press let go on it: quick as a frame, held long, the mouse sliding on it. One let go beside it does nothing.
#[test]
fn drive_play_never_loses_a_click() {
    let dir = test_dir("audit-play");
    let tone = tone_file(&dir, "tone.wav", 20.0, 44_100, false);
    let mut t = T::new(Setup { name: "audit-play", file: Some(tone), ..Default::default() });
    // On the line of FILE: Play is the second of the four buttons left of the time.
    let y = texts(&t).iter().rfind(|x| x.0 == "FILE").expect("FILE").1.center().y;
    let time = texts(&t).iter().filter(|x| x.0.len() == 1 && (x.1.center().y - y).abs() < 4.0 && x.1.height() > 20.0).map(|x| x.1.left()).fold(f32::MAX, f32::min);
    let x = time - 18.0 - crate::gui::ICON_BUTTON * 2.5 - 16.0;
    t.note(format!("Play at {x} {y}, the time at {time}"));
    let mut playing = false;
    for (what, slide, frames, counts) in [("a plain click", 0.0, 1, true), ("a slide of 12 px", 12.0, 1, true), ("held for a second", 0.0, 60, true), ("let go beside it", 60.0, 1, false)] {
        for _ in 0..2 {
            t.forget_clicks();
            t.pointer(x - 6.0, y, Some(true));
            t.frames(frames);
            t.pointer(x - 6.0 + slide, y, None);
            t.pointer(x - 6.0 + slide, y, Some(false));
            t.frames(3);
            playing ^= counts;
            t.check(t.playing() == playing, format!("{what}: playing {playing}"));
        }
    }
    t.h.input_mut().events.extend([true, false].map(|pressed| egui::Event::PointerButton { pos: egui::pos2(x, y), button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE }));
    t.frames(3);
    t.check(t.playing(), "down and up within one frame");
    t.finish();
}

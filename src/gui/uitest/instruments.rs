//! Sounds as GUI tests: "+ Track" (every track has a sound), the keys to notes (into the fake output of `Live::silent`),
//! shortcuts that stay shortcuts, the sound panel (sliders, sections, star, Mine rename and delete with the
//! Recycle Bin faked, fold) and a restore. Numbered like the other drives.

use super::{test_dir, tone_file, Setup, T};
use crate::core::instrument::{params::{index, Fmt, PARAMS}, preset, NoteEvent};
use crate::gui::{sound_panel::ctl, wave::ADD_ROW};
use eframe::egui::{pos2, Event, Key, Modifiers, PointerButton, Pos2, Rect};

fn key_event(t: &mut T, key: Key, pressed: bool, modifiers: Modifiers) {
    t.push(Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers });
    t.frame();
}

/// Where things are in the sound panel (it is 300 wide at the right, from `Instr::panel`).
fn left(t: &T) -> f32 {
    t.a().instr.panel.left()
}

fn top(t: &T) -> f32 {
    t.a().instr.panel.top()
}

/// Where the panel drew the control `id` (a setting's id, or "name", "star", "fold", "wave") last frame.
fn at(t: &T, id: &str) -> Rect {
    ctl(&t.a().ctx, id).unwrap_or_else(|| panic!("the panel did not draw {id}"))
}

fn centre(t: &T, id: &str) -> Pos2 {
    at(t, id).center()
}

/// Clicks the control `id` of the panel.
fn press(t: &mut T, id: &str) {
    let c = centre(t, id);
    t.click(c.x, c.y);
}

/// Opens the list of sounds, brings the line `id` ("sound:Violin", "raw:Violin") in sight by its family and the wheel, clicks it and
/// closes the list.
fn pick(t: &mut T, family: &str, id: &str) {
    press(t, "name");
    let seen = |t: &T, id: &str| {
        let panel = t.a().instr.panel;
        ctl(&t.a().ctx, id).is_some_and(|r| r.top() > panel.top() + 80.0 && r.bottom() < panel.bottom() - 70.0)
    };
    let scroll_to = |t: &mut T, id: &str| {
        for _ in 0..200 {
            if seen(t, id) {
                break;
            }
            let p = t.a().instr.panel.center();
            let up = ctl(&t.a().ctx, id).is_some_and(|r| r.top() < p.y);
            t.wheel(p.x, p.y, if up { 2.0 } else { -2.0 }, Modifiers::NONE);
            t.frames(8);
        }
    };
    if !family.is_empty() {
        let fam = format!("family:{family}");
        scroll_to(t, &fam);
        if ctl(&t.a().ctx, id).is_none() {
            press(t, &fam);
        }
    }
    scroll_to(t, id);
    press(t, id);
    press(t, "name");
    t.settle();
}

/// Knobs drawn last frame.
fn dials(t: &T) -> usize {
    PARAMS.iter().filter(|p| matches!(p.fmt, Fmt::Percent | Fmt::Ms) && ctl(&t.a().ctx, p.id).is_some()).count()
}

fn right_click(t: &mut T, x: f32, y: f32) {
    let pos = pos2(x, y);
    t.push(Event::PointerMoved(pos));
    for pressed in [true, false] {
        t.push(Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        t.frame();
    }
    t.frames(2);
}

fn type_text(t: &mut T, s: &str) {
    t.push(Event::Text(s.into()));
    t.frames(2);
}

fn track_count(t: &T) -> usize {
    t.project().tracks.len()
}

fn preset_of(t: &T) -> String {
    t.a().selected_track().map(|(_, tr)| tr.instrument.preset.clone()).unwrap_or_default()
}

/// Clicks "+ Track".
fn add_track(t: &mut T) {
    let p = t.project().clone();
    let (x, y) = (t.doc().wave.area.left() + 88.0, t.doc().wave.lane_top(&p, p.tracks.len()) + ADD_ROW / 2.0);
    t.click(x, y);
}

#[test]
fn drive_instruments() {
    let dir = test_dir("instr");
    let tone = tone_file(&dir, "tone.wav", 4.0, 44_100, false);
    let sounds = dir.join("sounds");
    let _ = std::fs::remove_dir_all(&sounds); // sounds saved by an earlier run
    let mut t = T::new(Setup { name: "instr", file: Some(tone), strip: true, ..Default::default() });
    t.h.set_size(eframe::egui::vec2(1280.0, 1100.0)); // "More" whole on screen
    t.frames(3);
    // 1: one kind of track: the audio track has a sound and the panel shows it.
    let first = t.a().instr.lib.presets[0].name.clone();
    t.check(track_count(&t) == 1 && preset_of(&t) == first && dials(&t) > 0 && ctl(&t.a().ctx, "name").is_some(), format!("the audio track has the first sound '{first}' and its knobs: the keyboard plays it"));

    // 2: "+ Track" makes track 2 (no preset to pick), selects it, and it plays the first sound.
    add_track(&mut t);
    t.settle();
    t.check(track_count(&t) == 2 && t.a().selected_track().is_some_and(|(i, _)| i == 1), format!("+ Track made track 2 and selected it ({} tracks)", track_count(&t)));
    t.check(preset_of(&t) == first && t.project().tracks[1].name == "Track 1", format!("the track plays '{first}' and is named Track 1 (the audio track is 'tone')"));
    t.check(t.a().live.current_sound() == Some(t.project().tracks[1].instrument.sound), "the strip plays the selected track's sound");
    t.check((t.a().instr.panel.width() - 300.0).abs() <= 1.0, format!("the sound panel is 300 px ({})", t.a().instr.panel));
    t.check(dials(&t) == 24, format!("the panel shows 24 percent and time knobs (+ Octave, Bend and Metal pitch, not counted; {} drawn)", dials(&t)));
    t.check((0..6).all(|k| { let r = at(&t, ["volume", "brightness", "resonance", "attack", "release", "reverb"][k]); r.width() > 30.0 }), "the six knobs are there");

    // 3: physical keys play: A is the first white key of octave 4 (MIDI 60); the piano hides nothing else.
    key_event(&mut t, Key::A, true, Modifiers::NONE);
    key_event(&mut t, Key::A, false, Modifiers::NONE);
    let sent = t.app().live.sent.clone();
    t.check(sent == [NoteEvent::NoteOn { key: 60, velocity: 100 }, NoteEvent::NoteOff { key: 60 }], format!("a key press and release sent {sent:?}"));
    t.app().live.sent.clear();
    // Z / X move the octave: the next A is one octave lower / back.
    key_event(&mut t, Key::Z, true, Modifiers::NONE);
    key_event(&mut t, Key::Z, false, Modifiers::NONE);
    key_event(&mut t, Key::A, true, Modifiers::NONE);
    key_event(&mut t, Key::A, false, Modifiers::NONE);
    let sent = t.app().live.sent.clone();
    t.check(sent.first() == Some(&NoteEvent::NoteOn { key: 48, velocity: 100 }), format!("Z lowered the octave: {sent:?}"));
    key_event(&mut t, Key::X, true, Modifiers::NONE);
    key_event(&mut t, Key::X, false, Modifiers::NONE);
    t.app().live.sent.clear();

    // 4: Ctrl+Z on the piano's Z key is still undo (the add of the track), Ctrl+Y brings it back.
    key_event(&mut t, Key::Z, true, Modifiers::CTRL);
    key_event(&mut t, Key::Z, false, Modifiers::CTRL);
    t.settle();
    t.check(track_count(&t) == 1 && t.a().live.sent.iter().all(|e| !matches!(e, NoteEvent::NoteOn { .. })), format!("Ctrl+Z undid the track ({} tracks), no note", track_count(&t)));
    t.ctrl(Key::Y);
    t.check(track_count(&t) == 2, "Ctrl+Y brought it back");
    let p = t.project().clone();
    t.app().doc.as_mut().unwrap().wave.pick(&p, 1);
    t.frames(2);
    t.check(t.a().selected_track().is_some(), "and it can be selected again");

    // 5: a small knob drag is one undo step (Shape, first knob of the Sound group).
    let before = t.project().tracks[1].instrument.sound;
    let (l, tp) = (left(&t), top(&t));
    let c = centre(&t, "shape");
    t.drag(&[(c.x, c.y), (c.x, c.y - 10.0), (c.x, c.y - 30.0), (c.x, c.y - 50.0)]);
    let after = t.project().tracks[1].instrument.sound;
    let shape = index("shape");
    t.check(after.0[shape] != before.0[shape], format!("dragging Shape moved it ({:.2} → {:.2})", before.0[shape], after.0[shape]));
    t.ctrl(Key::Z);
    t.check(t.project().tracks[1].instrument.sound == before && track_count(&t) == 2, "one Ctrl+Z undid the whole drag");
    t.ctrl(Key::Y);

    // 6: a knob: dragging up raises it (one undo step), a double-click puts the default back.
    let before = t.project().tracks[1].instrument.sound;
    let reverb = index("reverb");
    let c = centre(&t, "reverb");
    t.drag(&[(c.x, c.y), (c.x, c.y - 10.0), (c.x, c.y - 30.0), (c.x, c.y - 50.0)]);
    let after = t.project().tracks[1].instrument.sound;
    t.check(after.0[reverb] > before.0[reverb] + 0.1, format!("dragging the Reverb knob up raised it ({:.2} → {:.2})", before.0[reverb], after.0[reverb]));
    t.ctrl(Key::Z);
    t.check(t.project().tracks[1].instrument.sound == before, "one Ctrl+Z undid the whole drag");
    t.ctrl(Key::Y);
    t.click(c.x, c.y);
    t.click(c.x, c.y);
    t.check(t.project().tracks[1].instrument.sound.0[reverb] == PARAMS[reverb].default, "a double-click on the knob put the default back");
    t.ctrl(Key::Z);
    t.check(t.project().tracks[1].instrument.sound == after, "and it was one step");
    t.ctrl(Key::Y);

    // 7: the star saves the sound to Mine under an inline name.
    let star = centre(&t, "star");
    t.click(star.x, star.y);
    let name = t.a().instr.save.as_ref().map(|s| s.text.clone()).unwrap_or_default();
    t.check(name == format!("{first} 2"), format!("the star offers '{name}'"));
    t.tap(Key::Enter, Modifiers::NONE);
    t.settle();
    let file = preset::mine_path(&sounds, &name);
    t.check(file.is_file() && t.a().instr.save.is_none() && preset_of(&t) == name, format!("saved {} and the track is that sound", file.display()));
    t.check(t.a().instr.lib.find(&name).is_some_and(|p| p.mine), "the list has it under Mine");

    // 8: Mine: right-click → Rename, then Delete (the Recycle Bin is faked).
    let name_btn = centre(&t, "name");
    t.click(name_btn.x, name_btn.y);
    t.check(t.a().instr.list.is_some(), "the name opened the list of sounds");
    let row_y = centre(&t, &format!("sound:{name}")).y;
    right_click(&mut t, l + 80.0, row_y);
    t.click(l + 100.0, row_y + 16.0);
    t.check(t.a().instr.list.as_ref().is_some_and(|l| l.rename.is_some()), "right-click → Rename opened the name field");
    type_text(&mut t, "Dubbed"); // the old name is selected: typing replaces it
    t.tap(Key::Enter, Modifiers::NONE);
    t.settle();
    let renamed = "Dubbed".to_string();
    t.check(preset::mine_path(&sounds, &renamed).is_file() && !file.exists() && preset_of(&t) == renamed, format!("renamed to {renamed}: files {:?}, track {}", std::fs::read_dir(sounds.join("mine")).map(|r| r.flatten().map(|e| e.file_name()).collect::<Vec<_>>()), preset_of(&t)));
    t.frames(2);
    right_click(&mut t, l + 80.0, row_y);
    t.click(l + 100.0, row_y + 40.0);
    t.settle();
    t.check(!preset::mine_path(&sounds, &renamed).exists() && t.a().instr.lib.find(&renamed).is_none(), "right-click → Delete took it out of Mine");

    // 9: the fold: 36 px, the strip stays, and it comes back.
    t.tap(Key::Escape, Modifiers::NONE);
    let fold = centre(&t, "fold");
    t.click(fold.x, fold.y);
    t.check(t.a().settings.sound_panel_folded && (t.a().instr.panel.width() - crate::gui::theme::SIDE_FOLDED).abs() <= 1.0, "» folded the panel to its strip");
    t.click(t.a().instr.panel.left() + 18.0, tp + 26.0);
    t.check(!t.a().settings.sound_panel_folded && (t.a().instr.panel.width() - 300.0).abs() <= 1.0, "and it unfolded");

    // 10: the track and its sound survive a relaunch.
    t.app().autosave(true);
    let keep = preset_of(&t);
    let song = t.session().file_name().unwrap().to_string_lossy().into_owned();
    t.close();
    t.finish();
    let t = T::new(Setup { name: "instr", restore: true, last_song: Some(song), strip: true, ..Default::default() });
    t.check(t.project().tracks.len() == 2 && t.project().tracks[1].instrument.preset == keep, "the track and its sound came back after a relaunch");
    t.finish();
}

/// A raw instrument of the list of sounds: found by the search though its family is folded, one undo step per pick, the download that starts by
/// itself (faked here: it fails at once and the next pick tries again), the sliders that do nothing on a recording hidden.
#[test]
fn drive_recorded_instruments() {
    use crate::core::instrument::{bank::{Bank, TEST_BANK}, gm, params::index};
    TEST_BANK.with(|b| *b.borrow_mut() = Some(Bank::raw(std::path::PathBuf::from("Z:/no such folder/bank.sf3"))));
    let mut t = T::new(Setup { name: "recorded", strip: true, ..Default::default() });
    t.h.set_size(eframe::egui::vec2(1280.0, 1100.0)); // "More" whole on screen
    t.frames(3);
    add_track(&mut t);
    t.settle();
    let instrument = |t: &T| t.project().tracks[0].instrument.sound.instrument();
    t.check(instrument(&t) == 0 && dials(&t) == 24, format!("the synth: {} knobs and sliders", dials(&t)));

    // The button opens the list; a search finds the raw Classical guitar in its folded family and a click picks it.
    let volume = t.project().tracks[0].instrument.sound.0[index("volume")];
    press(&mut t, "name");
    t.check(ctl(&t.a().ctx, "raw:Classical guitar").is_none() && ctl(&t.a().ctx, "family:Guitar").is_some(), "the raw instruments are folded");
    press(&mut t, "name");
    pick(&mut t, "Guitar", "raw:Classical guitar");
    let s = t.project().tracks[0].instrument.sound;
    t.check(instrument(&t) == 25 && t.a().instr.list.is_none(), format!("picked Classical guitar: instrument {}", instrument(&t)));
    let get = |name: &str| s.0[index(name)];
    t.check(get("brightness") == 1.0 && get("movement") == 0.0 && get("noise") == 0.0 && get("sustain") == 1.0 && get("attack") == 1.0, "Source, Filter and Envelope went neutral");
    t.check(get("release") == gm::release_ms(25) && get("volume") == volume, format!("Release is the instrument's ({} ms), Volume stayed", get("release")));
    t.check(dials(&t) == 15 && ctl(&t.a().ctx, "shape").is_none() && ctl(&t.a().ctx, "metal").is_none(), format!("Shape and Metal do nothing on a recording: not there ({} knobs)", dials(&t)));
    t.check(t.a().live.current_sound().is_some_and(|s| s.instrument() == 25), "the strip plays it");
    t.check(t.a().dialog.is_none() && t.a().bank.downloads == 1, "no bank: the download started by itself, no dialog");
    let ended = t.until(10_000, |a| a.bank.task.is_none());
    t.check(ended, "the (faked) download failed");
    t.check(t.a().status.as_ref().is_some_and(|s| s.0.contains("Can't download")), "and said so in the status bar");

    // One pick is one undo step.
    t.ctrl(Key::Z);
    t.check(instrument(&t) == 0 && dials(&t) == 24, "one Ctrl+Z took the pick back");
    t.ctrl(Key::Y);
    t.check(instrument(&t) == 25, "and Ctrl+Y gave it again");

    // The next pick tries the download again; the synth restores the table's defaults for its sections.
    pick(&mut t, "Oscillator", "raw:Synth");
    let s = t.project().tracks[0].instrument.sound;
    t.check(s.instrument() == 0 && s.0[index("brightness")] == crate::core::instrument::params::PARAMS[index("brightness")].default && dials(&t) == 24, "back to the synth: defaults, Shape and Metal are back");
    pick(&mut t, "Drums", "raw:Drum kit");
    t.check(t.project().tracks[0].instrument.sound.instrument() == gm::KIT && t.a().bank.downloads == 2, format!("a pick after a failure tries again ({} downloads)", t.a().bank.downloads));
    TEST_BANK.with(|b| *b.borrow_mut() = None);
    t.finish();
}

/// The one list: a raw instrument that has the name of a Micus sound, a family unfolded by hand, a song of an older Micus.
#[test]
fn drive_one_sound_list() {
    use crate::core::{instrument::bank::{Bank, TEST_BANK}, session};
    TEST_BANK.with(|b| *b.borrow_mut() = Some(Bank::raw(std::path::PathBuf::from("Z:/no such folder/bank.sf3"))));
    let mut t = T::new(Setup { name: "one-list", strip: true, ..Default::default() });
    add_track(&mut t);
    t.settle();
    let ins = |t: &T| t.project().tracks[0].instrument.clone();
    let shown = |t: &T| (t.a().instr.title(&ins(t)), ctl(&t.a().ctx, "raw-tag").is_some());
    let guitar = ("Classical guitar".to_string(), false);

    // The same name twice in the list: the button tells them apart, each pick is one undo step.
    pick(&mut t, "", "sound:Classical guitar");
    t.check(shown(&t) == guitar && ins(&t).sound.instrument() == 25 && ins(&t).preset == guitar.0, "the Micus sound: its name, no tag");
    let micus = ins(&t);
    pick(&mut t, "Guitar", "raw:Classical guitar");
    t.check(shown(&t) == (guitar.0.clone(), true) && ins(&t).sound.instrument() == 25 && t.a().instr.list.is_none(), format!("the raw one: the same name with its tag ({:?})", shown(&t)));
    let raw = ins(&t);
    let dir = t.session();
    session::save(&dir, &Default::default(), &t.project().clone(), std::iter::empty(), std::iter::empty()).unwrap();
    t.check(session::restore(&dir).unwrap().unwrap().project.tracks[0].instrument == raw, "a saved song opens with it, still raw");
    t.ctrl(Key::Z);
    t.check(ins(&t) == micus && shown(&t) == guitar, "one Ctrl+Z gave the Micus sound back");
    t.ctrl(Key::Y);
    t.check(ins(&t) == raw && shown(&t).1, "Ctrl+Y the raw one");

    // Open again: the family of the one that plays is unfolded, that line is in sight.
    press(&mut t, "name");
    t.frames(3);
    let panel = t.a().instr.panel;
    t.check(panel.contains(centre(&t, "raw:Classical guitar")), "the list opens on the sound that plays");
    // The raw instruments' title is a line of the list: from the top it is under it, and nothing covers the sounds.
    let c = panel.center();
    t.wheel(c.x, c.y, 4000.0, Modifiers::NONE);
    t.frames(30);
    t.check(centre(&t, "raw-title").y > panel.bottom(), "the raw instruments' title scrolls with the list");
    t.wheel(c.x, c.y, -4000.0, Modifiers::NONE);
    t.frames(30);
    t.check(centre(&t, "raw-title").y < centre(&t, "family:Piano").y, "it is above its families");
    press(&mut t, "family:Guitar");
    t.frames(2);
    t.check(ctl(&t.a().ctx, "raw:Classical guitar").is_none(), "a click folded Guitar");
    press(&mut t, "family:Piano");
    t.frames(2);
    press(&mut t, "raw:Harpsichord");
    t.settle();
    t.check(shown(&t) == ("Harpsichord".into(), true), "a raw instrument from its unfolded family");
    t.ctrl(Key::Z);
    t.check(ins(&t) == raw, "one Ctrl+Z took it back");

    // An older Micus kept the name of the preset it replaced.
    t.app().edit_instrument(true, |i| {
        i.preset = "Soft piano".into();
        i.sound.pick_instrument(41);
    });
    t.frames(2);
    t.check(shown(&t) == ("Violin".into(), true), format!("a song of an older Micus shows the instrument it plays ({:?})", shown(&t)));
    TEST_BANK.with(|b| *b.borrow_mut() = None);
    t.finish();
}

/// The list and the knobs each have their own scroll: a sound picked low in the list, its settings are seen from the top.
#[test]
fn drive_a_sound_picked_low_in_the_list_shows_its_knobs_from_the_top() {
    for size in [eframe::egui::vec2(1280.0, 760.0), eframe::egui::vec2(760.0, 440.0)] {
        let mut t = T::new(Setup { name: "low-pick", strip: true, ..Default::default() });
        add_track(&mut t);
        t.settle();
        t.h.set_size(size);
        t.app().instr.panel_asked = true;
        t.frames(3);
        let seen = |t: &T| ["name", "volume"].map(|id| at(t, id).top());
        let first = seen(&t);
        press(&mut t, "name");
        t.frames(3);
        let c = t.a().instr.panel.center();
        t.wheel(c.x, c.y, -40.0, Modifiers::NONE);
        t.frames(60);
        let bottom = t.a().instr.panel.bottom();
        let low = t.a().instr.lib.presets.iter().rev().map(|p| format!("sound:{}", p.name)).find(|id| ctl(&t.a().ctx, id).is_some_and(|r| (first[0] + 80.0..bottom - 90.0).contains(&r.center().y)));
        let low = low.expect("a sound in sight");
        press(&mut t, &low);
        t.check(t.a().instr.list.is_some(), "a pick leaves the list open");
        press(&mut t, "name");
        t.settle();
        t.check(t.a().instr.list.is_none() && low.ends_with(&preset_of(&t)) && seen(&t) == first, format!("{size}, {low} picked: its name and its first knobs at {:?}, were at {first:?}", seen(&t)));
        t.finish();
    }
}

/// A new song has no track: "+ Track" makes the first one (the strip then plays its sound), the keys light
/// and play nothing before that, the handle shuts and opens the strip, and R with the strip open starts notes
/// on a track it makes itself.
#[test]
fn drive_empty_song_and_shutter() {
    let mut t = T::new(Setup { name: "empty", strip: true, ..Default::default() });
    t.check(t.project().tracks.is_empty() && t.doc().temp, "a new song has 0 tracks");
    let rate = t.project().sample_rate as f64;
    let secs = t.doc().wave.visible_frames() / rate;
    t.check((25.0..32.0).contains(&secs), format!("and shows about 30 s, not milliseconds ({secs:.1} s)"));
    let first = t.a().instr.lib.presets[0].name.clone();
    key_event(&mut t, Key::A, true, Modifiers::NONE);
    key_event(&mut t, Key::A, false, Modifiers::NONE);
    t.check(track_count(&t) == 1 && !t.doc().temp && t.a().selected_track().is_some_and(|(i, tr)| i == 0 && tr.name == "Track 1"), "the first note made Track 1, selected");
    t.check(t.a().live.sent == [NoteEvent::NoteOn { key: 60, velocity: 100 }, NoteEvent::NoteOff { key: 60 }], format!("and that note is heard ({:?})", t.a().live.sent));
    t.ctrl(Key::Z);
    t.check(track_count(&t) == 0, "one undo step");
    t.app().live.sent.clear();
    add_track(&mut t);
    t.settle();
    t.check(track_count(&t) == 1 && !t.doc().temp && t.a().selected_track().is_some_and(|(i, tr)| i == 0 && tr.name == "Track 1"), "+ Track made Track 1, selected");
    t.check(preset_of(&t) == first && t.a().live.current_sound() == Some(t.project().tracks[0].instrument.sound), "and the strip plays its sound");
    key_event(&mut t, Key::A, true, Modifiers::NONE);
    key_event(&mut t, Key::A, false, Modifiers::NONE);
    t.check(t.a().live.sent == [NoteEvent::NoteOn { key: 60, velocity: 100 }, NoteEvent::NoteOff { key: 60 }], format!("a key now plays it ({:?})", t.a().live.sent));

    // The shutter: the handle row over the strip.
    let handle = t.a().instr.handle.center();
    t.click(handle.x, handle.y);
    t.check(!t.a().settings.strip_open && t.a().instr.buttons.is_empty(), "the handle closed the strip");
    let sent = t.a().live.sent.len();
    key_event(&mut t, Key::A, true, Modifiers::NONE);
    key_event(&mut t, Key::A, false, Modifiers::NONE);
    t.check(t.a().live.sent.len() == sent, "closed: the keys are not the piano's");
    let handle = t.a().instr.handle.center();
    t.click(handle.x, handle.y);
    t.check(t.a().settings.strip_open && !t.a().instr.buttons.is_empty(), "the handle opened it again");
    t.finish();

    // R with the strip open and no track: a track is made, and notes are recorded on it.
    let mut t = T::new(Setup { name: "empty-r", strip: true, ..Default::default() });
    t.tap(Key::R, Modifiers::NONE);
    t.check(t.a().note_rec.is_some() && track_count(&t) == 1, "R with the strip open and no track: a track and a take of notes");
    t.tap(Key::R, Modifiers::NONE);
    t.settle();
    t.finish();
}

/// The drawing of every input is right under the arrow that folds the strip; with too little room it goes as near as the list and the column allow.
#[test]
fn drive_the_drawings_are_under_the_arrow() {
    let mut t = T::new(Setup { name: "arrow", strip: true, ..Default::default() });
    t.app().instr.inputs[1].fake_source(std::sync::Arc::new(vec![0.0; 4800]));
    add_track(&mut t);
    t.settle();
    for (w, h, folded) in [(1280.0, 760.0, true), (1700.0, 900.0, false), (1280.0, 760.0, false), (760.0, 440.0, false)] {
        t.app().settings.sound_panel_folded = folded;
        t.h.set_size(eframe::egui::vec2(w, h));
        t.frames(3);
        for i in 0..4 {
            let r = t.a().instr.buttons[i].center();
            t.click(r.x, r.y);
            t.frames(3);
            let strip = t.a().instr.handle;
            let list = t.a().instr.buttons[i].right() + 15.0;
            let column = strip.right() - 240f32.min(((strip.right() - list) * 0.45).max(176.0));
            let drawn = t.a().instr.pad_rects.iter().find(|r| r.0 == "drawing").expect("a drawing").1;
            let off = drawn.center().x - strip.center().x;
            // The smallest piano keeps its 2 px gaps: it is a few px wider than its place, as it always was.
            let over = if i == 0 && w < 1000.0 { 3.0 } else { 0.1 };
            t.check(t.a().instr.input == i && drawn.left() >= list - over && drawn.right() <= column + over, format!("input {i}, {w} wide: between the list and the column, {drawn:?}"));
            t.check(off.abs() < 0.1 || !(folded || w > 1500.0) && off < 0.0 && drawn.right() > column - 12.1, format!("input {i}, {w} wide: {off:.1} px from the arrow"));
        }
    }
    t.finish();
}

/// The wheel over a knob turns it (1% a notch, one undo step for a burst) and does not scroll the panel; a middle-click gives the default.
#[test]
fn drive_knob_gestures() {
    let mut t = T::new(Setup { name: "knobs", ..Default::default() });
    add_track(&mut t);
    t.settle();
    let (volume, drive) = (index("volume"), index("drive"));
    let get = |t: &T, i: usize| t.project().tracks[0].instrument.sound.0[i];
    let before = t.project().tracks[0].instrument.sound;

    // The panel scrolls over what is not a knob (the group title), then a knob under the wheel keeps it still.
    let panel = t.a().instr.panel;
    let (c, d) = (centre(&t, "volume"), centre(&t, "drive"));
    let overflow = at(&t, "reset").bottom() > panel.bottom();
    t.wheel(panel.left() + 4.0, panel.center().y, -3.0, Modifiers::NONE);
    t.settle();
    t.frames(40); // the scroll is smooth
    let scrolled = centre(&t, "volume") != c;
    t.note(format!("panel overflows: {overflow}, scrolled by the wheel on a title: {scrolled}"));
    t.check(scrolled == overflow, "the wheel scrolls the panel where there is no knob");
    let d = if scrolled { centre(&t, "drive") } else { d };
    let top_before = centre(&t, "volume");
    for _ in 0..3 {
        t.wheel(d.x, d.y, 1.0, Modifiers::NONE);
    }
    t.check(centre(&t, "volume") == top_before, "the wheel on a knob did not scroll the panel");
    t.check((PARAMS[drive].to_pos(get(&t, drive)) - 0.03).abs() < 1e-4, format!("3 notches turned Drive by 1% each, to {:.4}", get(&t, drive)));
    t.pointer(panel.left() + 5.0, panel.top() + 5.0, None); // the pointer leaves: the burst ends
    t.frames(2);
    t.ctrl(Key::Z);
    t.check(t.project().tracks[0].instrument.sound == before, "one Ctrl+Z took the whole burst back");
    t.ctrl(Key::Y);

    // Down: lower, never below the minimum; a notch on a stepped setting would still move it (Root has its own test in sample.rs).
    let v = centre(&t, "volume");
    let start = get(&t, volume);
    t.wheel(v.x, v.y, -2.0, Modifiers::NONE);
    t.check((get(&t, volume) - (start - 0.02)).abs() < 1e-4, format!("2 notches down gave Volume {start:.3} → {:.3}", get(&t, volume)));
    t.pointer(panel.left() + 5.0, panel.top() + 5.0, None);
    t.frames(2);

    // Middle-click: the default, one undo step.
    let was = get(&t, volume);
    t.middle_click(v.x, v.y);
    t.check(get(&t, volume) == PARAMS[volume].default, "a middle-click gave Volume its default");
    t.ctrl(Key::Z);
    t.check(get(&t, volume) == was, "and was one undo step");
    // The double-click still works.
    t.click(v.x, v.y);
    t.click(v.x, v.y);
    t.check(get(&t, volume) == PARAMS[volume].default, "the double-click still gives the default");
    t.finish();
}

/// The new settings are in the panel (Octave, Chorus, Unison, Snap, Tremolo, Bend, Metal pitch, and those of the huge sounds), and Reset puts every setting back to the preset's: one undo step.
#[test]
fn drive_sound_panel_new_settings_and_reset() {
    let mut t = T::new(Setup { name: "instr-reset", strip: true, ..Default::default() });
    t.h.set_size(eframe::egui::vec2(1280.0, 1100.0)); // "More" whole on screen
    t.frames(3);
    add_track(&mut t);
    t.settle();
    t.frames(2);
    for id in ["octave", "chorus", "unison", "fenv", "clarity", "sub", "vowel", "bloom", "tremolo", "bend", "ratio", "reset"] {
        t.check(ctl(&t.a().ctx, id).is_some(), format!("the panel draws {id}"));
    }
    let preset = preset_of(&t);
    let original = t.project().tracks[0].instrument.sound;
    // Chorus up by a drag, the Octave knob up by a wheel notch, Volume down: the sound is modified.
    for id in ["chorus", "fenv"] {
        let c = centre(&t, id);
        t.drag(&[(c.x, c.y), (c.x, c.y - 10.0), (c.x, c.y - 30.0), (c.x, c.y - 50.0)]);
    }
    let c = centre(&t, "octave");
    t.wheel(c.x, c.y, 1.0, Modifiers::NONE);
    t.pointer(c.x - 120.0, c.y - 90.0, None);
    t.frames(2);
    let changed = t.project().tracks[0].instrument.sound;
    t.check(changed.0[index("chorus")] > 0.0 && changed.0[index("fenv")] > 0.0 && changed.0[index("octave")] == 1.0, format!("chorus {:.2}, filter env {:.2}, octave {}", changed.0[index("chorus")], changed.0[index("fenv")], changed.0[index("octave")]));
    let r = centre(&t, "reset");
    t.click(r.x, r.y);
    t.settle();
    let now = t.project().tracks[0].instrument.sound;
    t.check(now == original && preset_of(&t) == preset, "Reset gave the preset's settings back");
    t.ctrl(Key::Z);
    t.check(t.project().tracks[0].instrument.sound == changed, "one Ctrl+Z took the reset back");
    // Another instrument picked after the preset: Reset gives that instrument's own settings, not the old preset's knobs.
    let organ = 20;
    t.app().pick_instrument(organ);
    t.settle();
    let picked = t.project().tracks[0].instrument.sound;
    t.check(picked.instrument() == organ &&picked != original, "Church organ picked");
    let r = centre(&t, "reset");
    t.click(r.x, r.y);
    t.settle();
    let mut own = picked;
    own.reset();
    t.check(t.project().tracks[0].instrument.sound == own, "Reset after picking Church organ gave the organ's own settings");
    t.finish();
}

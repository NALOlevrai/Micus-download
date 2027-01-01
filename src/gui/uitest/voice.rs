//! Singing into an instrument as GUI tests, with a fake microphone that plays a generated melody (no device):
//! the selector, the mic turning on, the lane and the level, a voice take (notes on the instrument track,
//! no sung audio), a Voice take (the real voice, Denoise on), Tune on a selected take with one undo step, a mic that fails
//! giving way to the keyboard, and the time from a sung onset to the note reaching the live output.

use super::{song::tempo_box, test_dir, tone_file, Setup, T};
use crate::core::instrument::{
    pitch::tests::{voice, RATE},
    NoteEvent,
};
use crate::gui::{inputs::Feel, wave::ADD_ROW};
use eframe::egui::{Key, Modifiers};
use std::{sync::Arc, time::Instant};

/// A silence, then C4, E4 (with a 40-cent vibrato) and G4, 0.45 s each with 0.1 s between: 1.85 s.
fn melody() -> Arc<Vec<f32>> {
    let mut sig = vec![0.0; RATE as usize / 5];
    for (hz, vib) in [(261.63f32, 0.0f32), (329.63, 40.0), (392.0, 0.0)] {
        sig.extend(voice(0.45, 0.2, |t| hz * (vib / 1200.0 * (std::f32::consts::TAU * 5.0 * t).sin()).exp2()));
        sig.extend(vec![0.0; RATE as usize / 10]);
    }
    Arc::new(sig)
}

/// A song with a 4 s audio track and a selected instrument track (index 1).
fn song(name: &'static str) -> T {
    let dir = test_dir(name);
    let tone = tone_file(&dir, "tone.wav", 4.0, 44_100, false);
    let _ = std::fs::remove_dir_all(dir.join("sounds"));
    let mut t = T::new(Setup { name, file: Some(tone), strip: true, ..Default::default() });
    let p = t.project().clone();
    let (x, y) = (t.doc().wave.area.left() + 88.0, t.doc().wave.lane_top(&p, p.tracks.len()) + ADD_ROW / 2.0);
    t.click(x, y);
    t.settle();
    t.frames(2);
    t
}

/// The switch on Notes (the hum plays the instrument), as the older tests expect.
fn to_notes(t: &mut T) {
    t.app().settings.voice_notes = true;
    t.app().instr.inputs[1].set_feel(Feel { notes: true, tune: 50, gate: 0.0, monitor: true });
}

/// Frames until the microphone has heard `ms` more, however late its threads are.
fn sing(t: &mut T, ms: usize) {
    let from = t.a().instr.inputs[1].heard();
    assert!(t.until(20_000, |a| a.instr.inputs[1].heard() >= from + ms / 10), "the mic's thread is stuck");
}

fn pick_mic(t: &mut T) {
    let r = t.a().instr.buttons[1];
    t.click(r.center().x, r.center().y);
    t.frames(3);
}

fn status(t: &T) -> String {
    t.a().status.as_ref().map(|s| s.0.clone()).unwrap_or_default()
}

fn keys(t: &T, track: usize) -> Vec<u8> {
    t.project().tracks[track].blocks.iter().flat_map(|b| b.source.notes.iter().flat_map(|n| n.notes.iter().map(|n| n.key))).collect()
}

#[test]
fn drive_voice_takes() {
    let mut t = song("voice");
    to_notes(&mut t);
    t.check(t.a().selected_track().is_some_and(|(i, _)| i == 1), "the instrument track is selected");
    t.check(t.a().instr.buttons.len() == 4, format!("the list shows the four inputs ({} buttons)", t.a().instr.buttons.len()));

    // 1: no microphone: a short message, and the keyboard again.
    pick_mic(&mut t);
    t.check(t.a().instr.input == 0 && t.a().settings.instrument_input.as_deref() == Some("Microphone") && status(&t).contains("microphone"), format!("a mic that can't open gives way to the keyboard, the choice is kept ('{}')", status(&t)));

    // 2: the mic with the fake voice: on at once, the level and the lane move, the voice plays the synth.
    t.app().instr.inputs[1].fake_source(melody());
    t.app().live.sent.clear();
    pick_mic(&mut t);
    t.check(t.a().instr.input == 1 && t.a().instr.on == Some(1) && t.a().settings.instrument_input.as_deref() == Some("Microphone"), "choosing the mic turned it on and kept the choice");
    let level = std::cell::Cell::new(0.0f32);
    t.until(20_000, |a| {
        level.set(level.get().max(a.instr.inputs[1].level().unwrap_or(0.0)));
        level.get() > 0.0 && a.live.sent.iter().any(|e| matches!(e, NoteEvent::NoteOn { .. }))
    });
    sing(&mut t, 600);
    t.check(level.get() > 0.0, format!("the level ring moves ({})", level.get()));
    t.check(t.a().instr.inputs[1].lane_len() > 20, format!("the pitch lane fills ({} points)", t.a().instr.inputs[1].lane_len()));
    let on = t.a().live.sent.iter().filter(|e| matches!(e, NoteEvent::NoteOn { .. })).count();
    let (bends, loud) = (t.a().live.sent.iter().any(|e| matches!(e, NoteEvent::Pitch(_))), t.a().live.sent.iter().any(|e| matches!(e, NoteEvent::Expression(_))));
    t.check(on >= 1 && bends && loud, format!("the voice sent notes, pitch bends and loudness to the synth ({on} NoteOn)"));
    t.until(4000, |a| a.live.sent.iter().filter(|e| matches!(e, NoteEvent::NoteOff { .. })).count() >= 3);
    let heard: Vec<u8> = t.a().live.sent.iter().filter_map(|e| if let NoteEvent::NoteOn { key, .. } = e { Some(*key) } else { None }).collect();
    t.check(heard == [60, 64, 67], format!("the notes heard live are the ones sung: {heard:?}"));

    // 3: R records a voice take; the melody plays again from the start of the take.
    t.app().instr.inputs[1].set_feel(Feel { notes: true, tune: 70, gate: 0.0, monitor: true });
    t.tap(Key::R, Modifiers::NONE);
    t.check(t.a().note_rec.as_ref().is_some_and(|r| r.take.is_voice()), "R with the mic records a voice take, not an audio one");
    sing(&mut t, 2300);
    t.tap(Key::R, Modifiers::NONE);
    t.settle();
    t.check(t.a().note_rec.is_none() && !t.a().recording(), "R again stopped it");
    let got = keys(&t, 1);
    t.check(got == [60, 64, 67], format!("three notes on the instrument track: {got:?}"));
    let p = t.project();
    t.check(p.tracks.len() == 2 && p.tracks[1].blocks.iter().all(|b| b.notes().is_some()), "a Notes take keeps no sung audio");
    let n = p.tracks[1].blocks[0].source.notes.clone().unwrap();
    t.check(n.voice.as_ref().is_some_and(|v| v.tune == 70 && v.frames.len() > 150), "the take keeps its readings and the Tune it was made with");
    t.check(t.a().instr.on == Some(1), format!("the mic is still listening after the take (on {:?}, input {}, '{}')", t.a().instr.on, t.a().instr.input, status(&t)));
    let bent = n.notes.iter().filter(|n| n.bend.points().len() > 1).count();
    t.check(bent >= 1, format!("the vibrato note keeps a bend at Tune 70 ({bent} bent notes)"));
    let one_step = t.project().tracks.len();
    t.ctrl(Key::Z);
    t.check(t.project().tracks.len() == one_step && t.project().tracks[1].blocks.is_empty(), "one Ctrl+Z took the notes away");
    t.ctrl(Key::Y);
    t.settle();

    // 4: Tune with the take selected: its notes are derived again (the bends go at 100), one undo step.
    let (offset, len) = (t.project().tracks[1].blocks[0].offset, t.project().tracks[1].blocks[0].len);
    t.app().doc.as_mut().unwrap().wave.select(offset..offset + len);
    let feel = Feel { notes: true, tune: 100, gate: 0.0, monitor: true };
    t.app().instr.inputs[1].set_feel(feel);
    t.app().feel_changed(feel, true);
    t.settle();
    let flat = t.project().tracks[1].blocks[0].source.notes.clone().unwrap();
    t.check(flat.voice.as_ref().unwrap().tune == 100 && flat.notes.iter().all(|n| n.bend.points().is_empty()) && flat.notes.len() == 3, "Tune 100: three flat notes");
    t.check(t.a().settings.tune == 100, "Tune is kept in the settings");
    t.ctrl(Key::Z);
    let back = t.project().tracks[1].blocks[0].source.notes.clone().unwrap();
    t.check(back.voice.as_ref().unwrap().tune == 70 && back.notes.iter().any(|n| !n.bend.points().is_empty()), "Ctrl+Z gave the bends back");

    // 5: the mic stays on while a text field has the keys (the sound list's search box): a steady note
    // goes on sounding, nothing ends it. It is off with the strip closed, on again when it opens.
    t.app().instr.inputs[1].fake_source(Arc::new(voice(4.0, 0.2, |_| 220.0)));
    t.app().settings.strip_open = false;
    t.frames(3);
    t.check(t.a().instr.on.is_none() && t.a().instr.inputs[1].level().is_none(), "strip closed: the mic is off");
    t.app().settings.strip_open = true;
    t.app().live.sent.clear();
    t.until(20_000, |a| a.live.sent.iter().any(|e| matches!(e, NoteEvent::NoteOn { .. })));
    t.check(t.a().instr.on == Some(1) && t.a().live.sent.iter().any(|e| matches!(e, NoteEvent::NoteOn { .. })), "strip open: the mic listens and plays a steady note");
    let panel = t.a().instr.panel;
    t.app().live.sent.clear();
    let name = crate::gui::sound_panel::ctl(&t.a().ctx, "name").expect("the sound's name").center();
    t.check(panel.contains(name), "the sound's name is on screen");
    t.click(name.x, name.y);
    t.check(t.a().instr.list.is_some() && t.a().ctx.egui_wants_keyboard_input(), "the list of sounds is open and its search box has the keyboard");
    sing(&mut t, 400);
    let sent = t.a().live.sent.clone();
    t.check(t.a().instr.on == Some(1) && t.a().instr.inputs[1].level().is_some(), "the search box has the keys and the mic still listens");
    t.check(!sent.iter().any(|e| matches!(e, NoteEvent::NoteOff { .. })), format!("and the steady note was not ended by the focus ({sent:?})"));
    t.tap(Key::Escape, Modifiers::NONE);
    // Another track (audio, but any track has a sound): the mic goes on listening.
    let p = t.project().clone();
    t.app().doc.as_mut().unwrap().wave.pick(&p, 0);
    t.frames(3);
    t.check(t.a().instr.on == Some(1), "another track selected: the mic listens on");
    // Keyboard chosen: the mic is off.
    let r = t.a().instr.buttons[0];
    t.click(r.center().x, r.center().y);
    t.frames(3);
    t.check(t.a().instr.on == Some(0) && t.a().instr.inputs[1].level().is_none(), "the keyboard chosen: the mic is off");
    t.finish();
}

/// From a sung onset to the note reaching the live output (the point `send_note` hands it to the synth).
/// `cargo test --lib voice_latency -- --ignored --nocapture`, with nothing else running.
#[test]
#[ignore = "a timing: other tests running at the same time slow it"]
fn voice_latency_from_onset_to_note_on() {
    let mut t = song("voice-latency");
    to_notes(&mut t);
    // 0.5 s of silence, then a steady 220 Hz.
    let mut sig = vec![0.0; RATE as usize / 2];
    sig.extend(voice(1.0, 0.2, |_| 220.0));
    t.app().instr.inputs[1].fake_source(Arc::new(sig));
    t.app().live.sent.clear();
    let r = t.a().instr.buttons[1];
    // The feeder starts when the mic opens, somewhere inside the click's frames: timed from after the click (a
    // lower bound) and from before it (an upper bound).
    let before = Instant::now();
    t.click(r.center().x, r.center().y);
    let opened = Instant::now();
    let mut heard = None;
    while opened.elapsed().as_millis() < 3000 {
        t.frame();
        if heard.is_none() && t.a().live.sent.iter().any(|e| matches!(e, NoteEvent::NoteOn { .. })) {
            heard = Some((opened.elapsed(), before.elapsed()));
        }
        if heard.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let ms = heard.map(|(lo, hi)| (lo.as_secs_f64() * 1000.0 - 500.0, hi.as_secs_f64() * 1000.0 - 500.0));
    println!("voice latency: onset -> NoteOn at the live output = between {ms:?} ms (lower, upper bound)");
    t.check(ms.is_some_and(|(lo, hi)| hi < 80.0 && lo > -10.0), format!("the note starts {ms:?} ms after the onset"));
    t.finish();
}

/// The Voice | Notes switch is kept in the settings (Voice first); Voice shows only the switch and Level, Notes the switch, Octave, Tune and
/// Level. Keep my voice and the Mic test are gone from Settings > Audio; a settings file from before (hear, keep_voice) still loads.
#[test]
fn drive_voice_settings() {
    use crate::{core::settings::Settings, gui::settings_win::{SettingsWin, Tab}};
    use egui_kittest::kittest::Queryable;
    let mut t = song("voice-settings");
    t.app().instr.inputs[1].fake_source(melody());
    pick_mic(&mut t);
    t.frames(3);
    t.check(!t.a().settings.voice_notes, "the switch starts on Voice");
    t.check(["Voice", "Notes", "Level threshold"].iter().filter(|l| t.h.query_by_label(l).is_some()).count() == 2 && t.h.query_by_label("Level threshold").is_none(), "Voice: the switch is there, the Level marker is not");
    t.check(t.h.query_by_label("Octave").is_none() && t.h.query_by_label("Harmony").is_some(), "Voice hides Octave and has the VOICE section before the first take");
    t.h.get_by_label("Notes").click();
    t.frames(3);
    t.check(t.a().settings.voice_notes, "a click on Notes switched and kept it");
    t.check(["Tune", "Level threshold"].iter().all(|l| t.h.query_by_label(l).is_some()), "Notes: Tune and the Level marker are back");
    let path = t.dir.join("settings.toml");
    t.a().settings.save_to(&path).unwrap();
    t.check(Settings::load_from(&path).voice_notes, "kept after a restart");
    t.h.get_by_label("Voice").click();
    t.frames(3);
    t.check(!t.a().settings.voice_notes, "and back to Voice");
    // Settings > Audio: no Keep my voice, no Mic test.
    let s = t.a().settings.clone();
    t.app().settings_win = Some(SettingsWin::new(Tab::Audio, &s));
    t.frames(3);
    t.check(["Keep my voice", "Mic test", "Voice takes"].iter().all(|l| t.h.query_by_label(l).is_none()), "Keep my voice and Mic test are gone");
    t.check(["Recording rate", "Output device", "Input device"].iter().all(|l| t.h.query_by_label(l).is_some()), "the devices and the record rate stay");
    // A settings file of 0.2.56 (Keep my voice, Hear the song) still loads: unknown keys are ignored.
    std::fs::write(&path, "hear = 2\nvoice_bright = false\nkeep_voice = true\ntune = 33\n").unwrap();
    t.check(Settings::load_from(&path).tune == 33, "an old settings file loads");
    t.finish();
}

/// The Monitor button (both modes): kept in the settings (off by default: speakers would loop back), Voice off feeds nothing to the output,
/// Notes off keeps the live notes silent while the take still gets its notes.
#[test]
fn drive_voice_monitor_button() {
    use crate::core::settings::Settings;
    use egui_kittest::kittest::Queryable;
    let mut t = song("voice-monitor");
    t.app().instr.inputs[1].fake_source(melody());
    pick_mic(&mut t);
    sing(&mut t, 800);
    t.check(!t.a().settings.voice_monitor && !t.a().live.monitor().on() && t.h.query_by_label("Monitor").is_some(), "Monitor starts off and is shown in Voice");
    t.h.get_by_label("Monitor").click();
    t.frames(3);
    t.check(t.a().settings.voice_monitor && t.a().live.monitor().on(), "a click turned it on");
    t.h.get_by_label("Monitor").click();
    t.frames(3);
    t.check(!t.a().settings.voice_monitor && !t.a().live.monitor().ear() && !t.a().live.monitor().on(), "a click turned it off and kept it");
    let path = t.dir.join("settings.toml");
    t.a().settings.save_to(&path).unwrap();
    let on = Settings { voice_monitor: true, ..Settings::load_from(&path) };
    on.save_to(&path).unwrap();
    t.check(!t.a().settings.voice_monitor && Settings::load_from(&path).voice_monitor && !Settings::default().voice_monitor, "a choice is kept after a restart; the default is off");
    t.frames(2);
    let before = t.a().live.monitor().pushed();
    sing(&mut t, 600);
    t.check(t.a().live.monitor().pushed() == before, "Voice off: the mic is not sent to the output");
    // Notes: still off, the take gets its notes, the synth is told to stay silent.
    t.h.get_by_label("Notes").click();
    t.frames(3);
    t.check(t.a().settings.voice_notes && !t.a().settings.voice_monitor && t.h.query_by_label("Monitor").is_some() && !t.a().live.monitor().ear(), "the button is in Notes too, still off");
    t.tap(Key::R, Modifiers::NONE);
    sing(&mut t, 2300);
    t.tap(Key::R, Modifiers::NONE);
    t.settle();
    let got = keys(&t, 1);
    t.check(got == [60, 64, 67], format!("Notes with Monitor off: the take still has its notes: {got:?}"));
    t.finish();
}

/// Voice: the mic is heard in the output, plays no note, and R records the real voice as an audio block with Denoise on, on the selected
/// track (a new one right under when it would land on a block), one undo step; Notes takes leave no Voice track.
#[test]
fn drive_voice_audio_take() {
    let mut t = song("voice-audio");
    t.app().instr.inputs[1].fake_source(melody());
    t.app().live.sent.clear();
    pick_mic(&mut t);
    egui_kittest::kittest::Queryable::get_by_label(&t.h, "Monitor").click();
    sing(&mut t, 1500);
    t.check(t.a().live.monitor().on() && t.a().live.monitor().pushed() > 1000, format!("Voice: the mic goes to the output ({} samples)", t.a().live.monitor().pushed()));
    t.check(!t.a().live.sent.iter().any(|e| matches!(e, NoteEvent::NoteOn { .. })), "Voice plays no note");
    let tracks = t.project().tracks.len();
    t.tap(Key::R, Modifiers::NONE);
    t.check(t.a().note_rec.as_ref().is_some_and(|r| !r.take.is_voice()), "R in Voice records a voice take, not notes");
    sing(&mut t, 2300);
    t.tap(Key::R, Modifiers::NONE);
    t.settle();
    t.until(3000, |a| a.doc.as_ref().is_some_and(|d| d.ed.project().tracks[1].blocks.len() == 1));
    t.settle();
    let p = t.project().clone();
    t.check(p.tracks.len() == tracks, "no extra track");
    let b = &p.tracks[1].blocks[0];
    t.check(b.source.notes.is_none() && b.fx.as_ref().is_some_and(|f| f.chain.get("denoise").is_some_and(|s| s.on)), "an audio block with Denoise in its chain");
    t.check(p.tracks[1].voice == Some(crate::core::effects::VoiceSet::natural()), format!("its track got the VOICE setting at Natural, Amount 100 ({:?})", p.tracks[1].voice));
    t.check(b.len > 44_100, format!("it holds the take ({} frames)", b.len));
    t.ctrl(Key::Z);
    t.check(t.project().tracks[1].blocks.is_empty() && t.project().tracks.len() == tracks, "one Ctrl+Z took it away");
    t.ctrl(Key::Y);
    t.settle();
    // A second take with the playhead on the block goes on a new track, at that time.
    let end = t.project().tracks[1].blocks[0].end();
    t.app().doc.as_mut().unwrap().wave.playhead = end / 2;
    t.tap(Key::R, Modifiers::NONE);
    sing(&mut t, 800);
    t.tap(Key::R, Modifiers::NONE);
    t.settle();
    t.until(3000, |a| a.doc.as_ref().is_some_and(|d| d.ed.project().tracks.len() == tracks + 1));
    let p = t.project();
    t.check(p.tracks[1].blocks.len() == 1 && p.tracks[2].blocks.len() == 1 && p.tracks[2].blocks[0].offset.abs_diff(end / 2) < 4_800 && p.tracks[2].blocks[0].fx.is_some(), format!("the next take is on a new track, where it was sung ({} tracks)", p.tracks.len()));
    // Notes: a take is notes only, no Voice track.
    to_notes(&mut t);
    t.until(3000, |a| a.live.sent.iter().any(|e| matches!(e, NoteEvent::NoteOn { .. })));
    let before = t.project().tracks.len();
    let at = t.project().tracks[1].blocks.iter().map(|b| b.end()).max().unwrap();
    t.app().doc.as_mut().unwrap().wave.playhead = at;
    t.tap(Key::R, Modifiers::NONE);
    t.check(t.a().note_rec.as_ref().is_some_and(|r| r.take.is_voice()), "R in Notes records a sung take");
    sing(&mut t, 2300);
    t.tap(Key::R, Modifiers::NONE);
    t.settle();
    t.check(t.project().tracks.len() == before, "a Notes take adds no track");
    t.finish();
}

/// The Level marker is a threshold: dragging it moves it (kept in the settings), a double-click gives it back to the room.
#[test]
fn drive_voice_level_marker() {
    use egui_kittest::kittest::Queryable;
    let mut t = song("voice-level");
    to_notes(&mut t);
    t.app().instr.inputs[1].fake_source(melody());
    pick_mic(&mut t);
    t.frames(3);
    t.check(t.a().settings.voice_gate == 0.0, "the marker starts with the room's level");
    let r = t.h.get_by_label("Level threshold").rect();
    let y = r.center().y;
    t.drag(&[(r.left() + 20.0, y), (r.left() + 40.0, y), (r.right() - 8.0, y)]);
    let high = t.a().settings.voice_gate;
    t.check(high > 0.1, format!("dragged to the right end: a loud threshold is kept ({high})"));
    t.drag(&[(r.right() - 8.0, y), (r.left() + 80.0, y), (r.left() + 60.0, y)]);
    let low = t.a().settings.voice_gate;
    t.check(low > 0.0 && low < high / 3.0, format!("dragged back left: lower ({low})"));
    t.click(r.left() + 60.0, y);
    t.click(r.left() + 60.0, y);
    t.check(t.a().settings.voice_gate == 0.0, "a double-click gives it back to the room");
    t.finish();
}

/// The voice view's right column: the Tune knob (drag, double-click, wheel; kept in the settings when let go),
/// and a Notes take is only notes.
#[test]
fn drive_voice_view() {
    use egui_kittest::kittest::Queryable;
    let mut t = song("voice-view");
    to_notes(&mut t);
    t.app().instr.inputs[1].fake_source(melody());
    pick_mic(&mut t);
    t.frames(3);
    let s = &t.a().settings;
    t.check(s.tune == 50, "Tune 50");

    // The knob: dragging up raises it (kept when let go), a double-click gives the default, the wheel moves it a little.
    let centre = |t: &T, name: &str| t.h.get_by_label(name).rect().center();
    let c = centre(&t, "Tune");
    t.drag(&[(c.x, c.y), (c.x, c.y - 10.0), (c.x, c.y - 25.0), (c.x, c.y - 40.0)]);
    let up = t.a().settings.tune;
    t.check(up > 60, format!("dragging Tune up raised it ({up})"));
    t.click(c.x, c.y);
    t.click(c.x, c.y);
    t.check(t.a().settings.tune == 50, format!("a double-click on Tune gave 50 ({})", t.a().settings.tune));
    t.middle_click(c.x, c.y);
    t.check(t.a().settings.tune == 50, "a middle-click gave Tune 50");
    t.wheel(c.x, c.y, 3.0, Modifiers::NONE);
    t.pointer(c.x - 80.0, c.y - 60.0, None);
    t.frames(2);
    t.check(t.a().settings.tune == 53, format!("3 wheel notches gave +3 on a 0..100 knob ({})", t.a().settings.tune));
    t.middle_click(c.x, c.y);

    // A Notes take is only notes, no Voice track.
    t.until(3000, |a| a.live.sent.iter().any(|e| matches!(e, NoteEvent::NoteOn { .. })));
    t.tap(Key::R, Modifiers::NONE);
    sing(&mut t, 2300);
    t.tap(Key::R, Modifiers::NONE);
    t.settle();
    let got = keys(&t, 1);
    t.check(got == [60, 64, 67], format!("the notes are on the instrument track: {got:?}"));
    t.check(t.project().tracks.len() == 2, "no extra track");
    let take = t.project().tracks[1].blocks[0].source.notes.clone().unwrap();
    t.check(take.voice.as_ref().is_some_and(|v| v.frames.len() > 150 && v.tune == 50), "the take still keeps its readings and Tune");

    // Tune with the take selected: derived again, the bends of the 40-cent vibrato go at 100, one undo step.
    let (offset, len) = (t.project().tracks[1].blocks[0].offset, t.project().tracks[1].blocks[0].len);
    t.app().doc.as_mut().unwrap().wave.select(offset..offset + len);
    let tune_bend = |t: &T| t.project().tracks[1].blocks[0].source.notes.as_ref().unwrap().notes.iter().any(|n| !n.bend.points().is_empty());
    let c = centre(&t, "Tune");
    t.drag(&[(c.x, c.y), (c.x, c.y - 40.0), (c.x, c.y - 80.0), (c.x, c.y - 120.0)]);
    t.settle();
    let after = t.project().tracks[1].blocks[0].source.notes.clone().unwrap();
    t.check(t.a().settings.tune == 100 && after.voice.as_ref().unwrap().tune == 100 && !tune_bend(&t), "Tune 100: the take is flat inside its notes");
    t.ctrl(Key::Z);
    t.check(t.project().tracks[1].blocks[0].source.notes.as_ref().unwrap().voice.as_ref().unwrap().tune == 50, "one Ctrl+Z gave Tune 50 back");
    // The level marker leaves a selected take alone, even one made with another Tune.
    t.app().instr.inputs[1].set_feel(Feel { notes: true, tune: 50, gate: 0.01, monitor: true });
    let r = t.h.get_by_label("Level threshold").rect();
    t.drag(&[(r.left() + 20.0, r.center().y), (r.left() + 40.0, r.center().y), (r.left() + 60.0, r.center().y)]);
    t.frames(3);
    t.check(t.project().tracks[1].blocks[0].source.notes.as_ref().unwrap().voice.as_ref().unwrap().tune == 50, "moving the level marker did not derive the selected take again");
    t.finish();
}

/// Notes has Octave, Scale, Key and Tempo where the three other inputs have them, and the voice sings on the scale.
#[test]
fn notes_has_the_column_of_the_other_inputs_and_its_scale_acts() {
    use eframe::egui::{accesskit::Role, Rect};
    use egui_kittest::kittest::Queryable;
    let mut t = song("voice-scale");
    to_notes(&mut t);
    t.app().instr.inputs[1].fake_source(melody());
    // Scale, Key, Tempo.
    let boxes = |t: &T| t.h.get_all_by_role(Role::ComboBox).map(|n| n.rect()).chain(tempo_box(t)).collect::<Vec<Rect>>();
    let of = |t: &mut T, i: usize| {
        let r = t.a().instr.buttons[i];
        t.click(r.center().x, r.center().y);
        t.frames(3);
        boxes(t)
    };
    let size = t.h.ctx.content_rect().size();
    for size in [eframe::egui::vec2(760.0, 440.0), size] {
        t.h.set_size(size);
        t.frames(3);
        let all: Vec<_> = (0..4).map(|i| of(&mut t, i)).collect();
        t.check(all[0].len() == 3 && all.iter().all(|b| *b == all[0]) && all[0].iter().all(|r| r.height() == 34.0) && all[0].windows(2).all(|r| r[1].top() - r[0].bottom() == 6.0 && r[1].x_range() == r[0].x_range()), format!("{size}: the same boxes: {all:?}"));
    }
    of(&mut t, 1);
    t.h.set_size(eframe::egui::vec2(760.0, 440.0));
    t.frames(3);
    let switch = |t: &T| ["Voice", "Notes"].map(|l| t.h.get_by_role_and_label(Role::RadioButton, l).rect());
    let at = switch(&t);
    for side in [0, 1] {
        let c = at[side].center();
        t.click(c.x, c.y);
        t.frames(3);
        t.check(t.a().settings.voice_notes == (side == 1) && switch(&t) == at, format!("the switch stays where it is clicked: {at:?}"));
    }
    t.h.set_size(size);
    t.frames(3);
    for (i, name) in [(0, "Pentatonic"), (1, "F")] {
        let c = boxes(&t)[i].center();
        t.click(c.x, c.y);
        t.frames(3);
        t.h.get_by_label(name).click();
        t.frames(3);
    }
    let s = &t.a().settings;
    t.check(t.project().key == Some((3, 5)) && (s.scale, s.key) == (3, 5), format!("the song's, and the next new one's: {:?}", t.project().key));
    t.tap(Key::R, Modifiers::NONE);
    sing(&mut t, 2300);
    t.tap(Key::R, Modifiers::NONE);
    t.settle();
    let got = keys(&t, 1);
    t.check(got == [60, 65, 67], format!("C E G sung in F pentatonic: {got:?}"));
    t.finish();
}

/// V5: the Voice | Notes switch does nothing during a take: the voice that is being recorded is kept.
#[test]
fn the_voice_notes_switch_is_locked_during_a_take() {
    use egui_kittest::kittest::Queryable;
    let mut t = song("voice-switch");
    t.app().instr.inputs[1].fake_source(melody());
    pick_mic(&mut t);
    sing(&mut t, 500);
    t.tap(Key::R, Modifiers::NONE);
    sing(&mut t, 600);
    t.h.get_by_label("Notes").click();
    t.frames(3);
    t.check(!t.a().settings.voice_notes, "a click on Notes during a Voice take changes nothing");
    sing(&mut t, 1700);
    t.tap(Key::R, Modifiers::NONE);
    t.settle();
    t.until(3000, |a| a.doc.as_ref().is_some_and(|d| d.ed.project().tracks[1].blocks.len() == 1));
    let b = &t.project().tracks[1].blocks[0];
    t.check(b.notes().is_none() && b.len > 44_100, "the take is the recorded voice");
    t.h.get_by_label("Notes").click();
    t.frames(3);
    t.check(t.a().settings.voice_notes, "after the take the switch works again");
    t.finish();
}

/// R records from the selected input and opens the strip: the microphone on Voice makes a voice take on the selected
/// track (its waveform grows on the timeline), the keyboard makes notes.
#[test]
fn r_records_from_the_selected_input_and_opens_the_strip() {
    let mut t = song("voice-shut");
    t.app().instr.inputs[1].fake_source(melody());
    pick_mic(&mut t);
    t.check(t.a().instr.input == 1 && !t.a().settings.voice_notes, "the microphone is on Voice");
    let id = t.a().selected_track().map(|(_, t)| t.id);
    t.app().settings.strip_open = false;
    t.frames(3);
    t.app().doc.as_mut().unwrap().wave.playhead = 0;
    t.tap(Key::R, Modifiers::NONE);
    t.check(t.a().note_rec.is_some(), "R records a voice take, not a raw one");
    sing(&mut t, 900);
    let bins = t.app().sung_live().map_or(0, |(l, _)| l.bins.lock().unwrap().len());
    t.check(bins > 20, format!("the take's waveform grows while singing ({bins} bins)"));
    t.tap(Key::R, Modifiers::NONE);
    t.settle();
    let p = t.project();
    t.check(p.tracks.len() == 2 && Some(p.tracks[1].id) == id && p.tracks[1].voice.is_some(), "the take is on the selected track, with its style");
    t.check(p.tracks[1].blocks.iter().any(|b| b.fx.as_ref().is_some_and(|f| f.chain.get("denoise").is_some())), "with Denoise on");
    t.frames(3);
    t.check(t.a().settings.strip_open && t.a().instr.on == Some(1), "the strip is open and the microphone listens");

    // Another device chosen while it listens: opened again on the new one.
    t.app().sync_input(false);
    t.check(t.a().instr.on.is_none(), "closed");
    t.frames(3);
    t.check(t.a().instr.on == Some(1), "and open again");
    t.app().settings.strip_open = false;
    t.frames(3);

    // The keyboard: notes, and the keys play while the take runs.
    t.app().instr.input = 0;
    t.app().doc.as_mut().unwrap().wave.playhead = 0;
    t.tap(Key::R, Modifiers::NONE);
    t.check(t.a().note_rec.as_ref().is_some_and(|r| !r.take.is_voice()), "R records notes from the keyboard");
    t.tap(Key::R, Modifiers::NONE);
    t.settle();
    t.finish();
}

/// A Voice take over a short song: the view opens and stays still, the song plays along once even with the loop on, the take goes
/// in at the playhead as one undo step, and its recovery files are gone once the song has it.
#[test]
fn a_voice_take_plays_the_song_along_and_goes_in_at_the_playhead() {
    let mut t = song("voice-overdub");
    let rate = t.project().sample_rate as u64;
    t.app().instr.inputs[1].fake_source(melody());
    pick_mic(&mut t);
    t.app().doc.as_mut().unwrap().looping = true;
    t.app().doc.as_mut().unwrap().wave.playhead = rate;
    let before = t.doc().wave.visible_frames() / rate as f64;
    t.tap(Key::R, Modifiers::NONE);
    t.frames(2);
    let view = |t: &T| (t.doc().wave.view.start, t.doc().wave.view.fpp);
    let (first, vis) = (view(&t), t.doc().wave.visible_frames() / rate as f64);
    t.check(before < 10.0 && (27.0..33.0).contains(&vis), format!("R opened the view from {before:.1} s to {vis:.1} s"));
    sing(&mut t, 900);
    t.until(20_000, |a| a.player.pos() > rate);
    t.check(t.playing() && t.pos() > rate && t.a().player.bounds().1.is_none(), "the song plays during the take, and does not loop");
    t.check(view(&t) == first, "the view did not move while the take ran");
    t.tap(Key::R, Modifiers::NONE);
    t.settle();
    // No capture stamps from a test voice: no latency shift, the take starts at the playhead.
    // (The song took the take's rate.)
    let (b, rate) = (&t.project().tracks[1].blocks, t.project().sample_rate as u64);
    t.check(b.len() == 1 && b[0].offset == rate && b[0].len > rate / 2 && !t.playing(), format!("the take is at 1 s ({:?})", b.iter().map(|b| (b.offset, b.len)).collect::<Vec<_>>()));
    let left = std::fs::read_dir(t.session()).map_or(0, |r| r.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("rec-")).count());
    t.check(left == 0, format!("its stream files are gone ({left} left)"));
    t.ctrl(Key::Z);
    t.check(t.project().tracks[1].blocks.is_empty(), "one Ctrl+Z took it out");
    t.finish();
}

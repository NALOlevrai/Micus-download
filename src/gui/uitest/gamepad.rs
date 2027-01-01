//! The gamepad as a GUI test: a fake pad (read by the real thread) plays into the synth's ring, records one block with Menu, plays with
//! View, changes octave and key with the D-pad; unplugged or behind another window it is silent. The mouse plays the drawn pad.

use super::{test_dir, tone_file, Setup, T};
use crate::core::instrument::{
    pad::{self, ArpStyle, Pad},
    take, NoteEvent, NoteSrc, Synth,
};
use crate::gui::{instruments::NO_SWELL, sound_panel::ctl, wave::ADD_ROW, App};
use rtrb::{Consumer, RingBuffer};
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const PAD: usize = 2;

fn looks(t: &T) -> f32 {
    t.a().instr.inputs[PAD].level().unwrap_or(0.0)
}

/// The pad held like this for `ms`, and longer on a loaded machine: until the thread has looked at it enough.
fn hold(t: &mut T, pad: Pad, ms: u64) {
    t.app().instr.inputs[PAD].fake_pad(Some(pad), true);
    let from = looks(t);
    t.wait(ms);
    assert!(t.until(10_000, |a| a.instr.inputs[PAD].level().unwrap_or(0.0) - from >= ms as f32 / 8.0), "the pad's thread is stuck");
}

/// Frames until the keys left on are none (`silent`) or some, 5 s at most. Says whether they are.
fn becomes(t: &mut T, ring: &mut Consumer<NoteEvent>, on: &mut BTreeSet<u8>, silent: bool) -> bool {
    for _ in 0..250 {
        t.wait(20);
        heard(ring, on);
        if on.is_empty() == silent {
            return true;
        }
    }
    false
}

/// The pad's thread lets go itself: a slow frame here does not make the press a long one.
pub fn tap(t: &mut T, button: u16) {
    let from = looks(t);
    t.app().instr.inputs[PAD].fake_tap(button, 3);
    assert!(t.until(10_000, |a| a.instr.inputs[PAD].level().unwrap_or(0.0) - from >= 6.0), "the pad's thread is stuck");
    t.wait(20);
}

/// Ring place `p` pushed all the way.
fn place(p: f32) -> (f32, f32) {
    let a = (90.0 + 45.0 * p).to_radians();
    (a.cos(), a.sin())
}

/// The events since the last look, and the keys left on.
fn heard(ring: &mut Consumer<NoteEvent>, on: &mut BTreeSet<u8>) -> Vec<NoteEvent> {
    let out: Vec<NoteEvent> = std::iter::from_fn(|| ring.pop().ok()).collect();
    for e in &out {
        match *e {
            NoteEvent::NoteOn { key, .. } => assert!(on.insert(key), "double on {key}"),
            NoteEvent::NoteOff { key } => assert!(on.remove(&key), "off without on {key}"),
            NoteEvent::Slide { from, to, .. } => assert!(on.remove(&from) && on.insert(to), "slide {from} {to}"),
            _ => {}
        }
    }
    out
}

fn block(t: &T) -> NoteSrc {
    t.project().tracks[1].blocks[0].source.notes.as_deref().expect("notes").clone()
}

#[test]
fn drive_gamepad() {
    let dir = test_dir("gamepad");
    let tone = tone_file(&dir, "tone.wav", 4.0, 44_100, false);
    let _ = std::fs::remove_dir_all(dir.join("sounds"));
    let mut t = T::new(Setup { name: "gamepad", file: Some(tone), strip: true, ..Default::default() });
    let p = t.project().clone();
    let (x, y) = (t.doc().wave.area.left() + 88.0, t.doc().wave.lane_top(&p, p.tracks.len()) + ADD_ROW / 2.0);
    t.click(x, y);
    t.settle();
    let (tx, mut ring) = RingBuffer::new(1 << 14);
    let mut on = BTreeSet::new();
    t.app().instr.inputs[PAD].connect(Arc::new(Mutex::new(Some(tx))));

    // 1: chosen in the list; its thread runs. The first push of each stick is heard without a screen frame.
    let r = t.a().instr.buttons[PAD];
    t.app().instr.inputs[PAD].fake_pad(Some(Pad::default()), true);
    t.click(r.center().x, r.center().y);
    t.frames(3);
    t.check(t.a().instr.on == Some(PAD) && t.a().instr.inputs[PAD].level().is_some(), "the gamepad is on");
    hold(&mut t, Pad::default(), 50);
    t.app().instr.inputs[PAD].fake_pad(Some(Pad { left: place(0.0), right: place(2.0), ..Pad::default() }), true);
    let from = looks(&t);
    (0..500).take_while(|_| looks(&t) - from < 10.0).for_each(|_| std::thread::sleep(Duration::from_millis(10))); // no frame
    heard(&mut ring, &mut on);
    t.check(on.len() == 5, format!("a chord, its bass and a melody note: {on:?}"));

    // Another output device: its new synth is told what is held. The track's mute and volume are heard live, as in the take.
    t.app().live.reopened();
    t.app().live.sent.clear();
    t.frames(2);
    let told: BTreeSet<u8> = t.a().live.sent.iter().filter_map(|e| if let NoteEvent::NoteOn { key, .. } = e { Some(*key) } else { None }).collect();
    t.check(told == on, format!("the new synth holds {told:?}"));
    for (mute, gains) in [(true, [0.0; 2]), (false, [1.0; 2])] {
        t.app().doc.as_mut().unwrap().ed.tweak(|p| p.tracks[1].mute = mute).unwrap();
        t.frames(2);
        t.check(t.a().live.current_gain() == Some(gains), format!("mute {mute}: {gains:?}"));
    }
    t.app().doc.as_mut().unwrap().ed.end_tweak();

    // 2: unplugged, then behind another window (nothing is locked): silence, and nothing until the sticks have been at the centre.
    for (pad, front, what) in [(None, true, "unplugged"), (Some(Pad { left: place(0.0), ..Pad::default() }), false, "behind another window")] {
        t.app().instr.inputs[PAD].fake_pad(pad, front);
        let silent = becomes(&mut t, &mut ring, &mut on, true);
        t.check(silent, format!("{what}: every note ended"));
        // It has seen the pad go before it comes back.
        hold(&mut t, Pad { left: place(0.0), ..Pad::default() }, 120);
        heard(&mut ring, &mut on);
        t.check(on.is_empty(), "back with the thumb out: silent");
        hold(&mut t, Pad::default(), 40);
        hold(&mut t, Pad { left: place(0.0), ..Pad::default() }, 60);
        heard(&mut ring, &mut on);
        t.check(!on.is_empty(), "and it plays again from the centre");
    }
    hold(&mut t, Pad::default(), 60);

    // 3: the app's buttons: View plays from the start of the block and stops, the same block each time. The tone is cut in two at 2 s.
    t.app().doc.as_mut().unwrap().wave.playhead = 88_200;
    t.app().split_here();
    t.settle();
    t.app().doc.as_mut().unwrap().wave.playhead = 120_000;
    for i in 0..3 {
        tap(&mut t, pad::VIEW);
        t.check(t.playing() && t.doc().play_origin == 88_200, format!("View, time {i}: plays the second block from {}", t.doc().play_origin));
        t.wait(if i == 1 { 0 } else { 150 });
        tap(&mut t, pad::VIEW);
        let at = t.doc().wave.playhead;
        t.check(!t.playing() && (88_200..176_400).contains(&at), format!("View stops, at {at}"));
    }
    t.app().doc.as_mut().unwrap().wave.playhead = 88_200;
    tap(&mut t, pad::VIEW);
    t.check(t.playing() && t.doc().play_origin == 88_200, "from its very start it is still this block");
    tap(&mut t, pad::VIEW);
    t.ctrl(eframe::egui::Key::Z);
    let preset = |t: &T| t.a().selected_track().map(|(_, tr)| tr.instrument.preset.clone()).unwrap_or_default();
    let first = t.a().instr.lib.presets[0].name.clone();
    let tuning = |t: &T| (t.project().key.map(|k| k.1), t.a().settings.pad_octave, t.a().settings.octave);
    for (button, now) in [(pad::RIGHT, (1, 4, 4)), (pad::UP, (1, 5, 4)), (pad::LEFT, (0, 5, 4)), (pad::DOWN, (0, 4, 4))] {
        tap(&mut t, button);
        t.frames(3);
        t.check(tuning(&t) == (Some(now.0), now.1, now.2) && preset(&t) == first, format!("the D-pad: the song's Key and the gamepad's own Octave, not the sound: {:?}", tuning(&t)));
    }
    // Two quick presses on X: the next preset, kept for the next launch. Again if the machine was too slow for them to be quick.
    let changed = (0..10).any(|_| {
        tap(&mut t, pad::X);
        tap(&mut t, pad::X);
        t.wait(400);
        t.a().settings.pad_preset != "Up and down"
    });
    let kept = t.a().settings.pad_preset.clone();
    t.check(changed, format!("the settings have the preset: {kept}"));
    let off = |t: &mut T| {
        tap(t, pad::Y);
        hold(t, Pad::default(), 200);
        t.frames(3);
    };
    off(&mut t);
    let silent = becomes(&mut t, &mut ring, &mut on, true);
    t.check(silent, "Y turns the cascade off");

    // The cascade's settings are at the bottom of the panel, X on or off, and nothing moves with it: not the drawing, not the knobs,
    // scrolled to their end or not; in a small window too.
    let arp = |t: &T| ctl(&t.a().ctx, "arp");
    let rest = |t: &T| {
        let knobs = ["fold", "name", "volume", "vibrato", "vowel"].map(|id| ctl(&t.a().ctx, id).expect("a control of the panel"));
        (t.a().instr.pad_rects.clone(), knobs, t.a().instr.panel, t.a().instr.handle)
    };
    let size = t.h.ctx.content_rect().size();
    for size in [eframe::egui::vec2(760.0, 440.0), eframe::egui::vec2(1920.0, 1080.0), size] {
        let mut top = 0.0;
        t.h.set_size(size);
        t.app().instr.panel_asked = true;
        t.frames(3);
        for down in [false, true] {
            let knobs = t.a().instr.panel.left_top() + eframe::egui::vec2(150.0, 60.0);
            t.wheel(knobs.x, knobs.y, if down { -200.0 } else { 200.0 }, Default::default());
            t.frames(40);
            let (panel, with) = (t.a().instr.panel, rest(&t));
            let volume = with.1[2].top();
            t.check(!down || size.y > 1000.0 || volume < top, format!("{size}, scrolled to the end {down}: Volume from {top} to {volume}"));
            top = volume;
            let at = arp(&t).expect("the section");
            // Too tall for a short window: after the knobs, whole, in the one scroll of the panel.
            let (short, vowel) = (size.y < 500.0, with.1[4]);
            let place = if short { at.top() > vowel.bottom() && (!down || at.bottom() <= panel.bottom() + 0.5) } else { at.bottom() == panel.bottom() };
            t.check(place && at.right() == panel.right() && (if short { at.height() == 264.0 } else { (244.0..330.0).contains(&at.height()) }), format!("{size}, scrolled to the end {down}: its place, {at:?} in {panel:?}"));
            tap(&mut t, pad::X);
            t.frames(3);
            t.check(arp(&t) == Some(at) && rest(&t) == with, format!("{size}, scrolled to the end {down}: X on, nothing moves"));
            off(&mut t);
            t.check(arp(&t) == Some(at) && rest(&t) == with, format!("{size}, scrolled to the end {down}: X off, nothing moves"));
        }
    }
    // Folded: it stays so.
    t.app().settings.sound_panel_folded = true;
    tap(&mut t, pad::X);
    t.frames(3);
    t.check(arp(&t).is_none() && t.a().settings.sound_panel_folded, "a folded panel stays folded");
    t.app().settings.sound_panel_folded = false;
    t.frames(3);
    let find = |t: &T, what: &str| ctl(&t.a().ctx, what).expect("a setting of the cascade");
    let song = |t: &T| t.doc().ed.project().arp.expect("the song has its cascade");
    let style = |t: &T| (song(t).name().to_string(), song(t).mine.map_or(String::new(), |g| g.text()), song(t).length);
    // Its four knobs, each back to its default with a double-click. Swing is the drawing's own.
    let shape = |t: &T| {
        let s = song(t);
        (s.length, s.balance, style(t).1, s.bass)
    };
    let (rest, drawing) = (shape(&t), style(&t).0);
    for (id, by) in [("arp-length", -20.0), ("arp-swing", 50.0), ("arp-balance", -30.0), ("arp-bass", -30.0)] {
        let c = find(&t, id).center();
        t.wheel(c.x, c.y, by, Default::default());
        t.frames(30);
        let now = shape(&t);
        t.check(now != rest && now.2.is_empty() == (id != "arp-swing"), format!("{id} turned: {now:?}"));
        t.forget_clicks();
        t.click(c.x, c.y);
        t.click(c.x, c.y);
        t.frames(30);
        t.check(shape(&t) == rest && style(&t).0 == drawing, format!("{id} back: {:?}", shape(&t)));
    }
    // One drag, or one drawing, is one undo step; the pad plays what the song has.
    let c = find(&t, "arp-balance").center();
    t.drag(&[(c.x, c.y), (c.x, c.y - 10.0), (c.x, c.y - 20.0), (c.x, c.y - 30.0), (c.x, c.y - 30.0)]);
    t.frames(3);
    let turned = shape(&t);
    t.check(turned.1 > 10 && t.a().settings.pad_balance == turned.1, format!("one drag, kept for the next song too: {turned:?}"));
    t.ctrl(eframe::egui::Key::Z);
    t.frames(3);
    t.check(shape(&t) == rest, format!("Ctrl+Z, the whole drag: {:?}", shape(&t)));
    t.key(eframe::egui::Key::Y, eframe::egui::Modifiers::CTRL);
    t.frames(3);
    t.check(shape(&t) == turned, format!("Ctrl+Y: {:?}", shape(&t)));
    let short = ArpStyle { length: 90, ..song(&t) };
    t.app().edit_arp(true, short);
    // In the middle of a run: a preset picked in the list, then drawn over.
    hold(&mut t, Pad { left: place(0.0), ..Pad::default() }, 300);
    let pick = |t: &mut T, i: usize| {
        for what in ["arp-preset".to_string(), format!("arp-preset:{i}")] {
            let at = find(t, &what).center();
            t.click(at.x, at.y);
            t.frames(3);
        }
    };
    // Column (from its left, 0..8), height.
    let cell = |t: &T, c: f32, h: f32| {
        let r = find(t, "arp-grid");
        (r.left() + c * r.width() / 8.0, r.bottom() - (h + 0.5) * r.height() / 6.0)
    };
    let is = |t: &mut T, preset: &str, mine: &str, what: &str| {
        t.frames(3);
        t.check(style(t) == (preset.into(), mine.into(), 90), format!("{what}: {:?}", style(t)));
    };
    pick(&mut t, 4);
    is(&mut t, "Gallop", "", "picked");
    let click = |t: &mut T, c: f32, h: f32| {
        let at = cell(t, c, h);
        t.click(at.0, at.1);
    };
    click(&mut t, 1.5, 5.0);
    is(&mut t, "Mine", "05123-45", "a click in a long note: it ends there, one more starts; Mine");
    click(&mut t, 6.5, 4.0);
    is(&mut t, "Mine", "05123-.5", "a click on a note: silence");
    let at = cell(&t, 7.5, 5.0);
    t.pointer(at.0, at.1, None);
    for pressed in [true, false] {
        t.h.input_mut().events.push(eframe::egui::Event::PointerButton { pos: at.into(), button: eframe::egui::PointerButton::Primary, pressed, modifiers: Default::default() });
    }
    t.frames(3);
    is(&mut t, "Mine", "05123-..", "one as quick as a frame");
    let drag = |t: &mut T, points: &[(f32, f32)]| {
        let points: Vec<(f32, f32)> = points.iter().map(|p| cell(t, p.0, p.1)).collect();
        t.drag(&points);
    };
    drag(&mut t, &[(4.5, 3.0), (4.5, 0.0), (4.5, 0.0)]);
    is(&mut t, "Mine", "05120-..", "a note dragged down, as long as it was");
    drag(&mut t, &[(5.9, 0.0), (6.4, 2.0), (6.9, 2.0), (6.9, 2.0)]);
    is(&mut t, "Mine", "05120--.", "its end dragged");
    drag(&mut t, &[(0.9, 0.0), (5.0, 0.0), (5.0, 0.0)]);
    is(&mut t, "Mine", "05120--.", "not over the next note");
    drag(&mut t, &[(0.5, 5.0), (7.5, 0.0), (7.5, 0.0)]);
    is(&mut t, "Mine", "54432110", "one drag across the columns draws, however fast");
    // Swing drawn over, its pace kept; Mine is still in the list from any preset.
    pick(&mut t, 0);
    is(&mut t, "Up and down", "54432110", "a preset again: Mine is kept");
    pick(&mut t, 11);
    is(&mut t, "Mine", "54432110", "and back");
    pick(&mut t, 6);
    let short = 1.0 + 1.0 / 3.0 + 1.0 / 3.0;
    click(&mut t, short, 1.0);
    is(&mut t, "Mine", "0.234321 swing", "the short column of Swing");
    click(&mut t, short, 1.0);
    is(&mut t, "Swing", "54432110", "put back: Swing, and the drawing it had taken the place of");
    click(&mut t, short, 1.0);
    // The list of the pad: Mine is its end, the first preset comes after it.
    let next = |t: &mut T, from: &str| (0..10).any(|_| {
        off(t);
        t.wait(400);
        tap(t, pad::X);
        tap(t, pad::X);
        t.wait(100);
        t.a().settings.pad_preset != from
    });
    let changed = next(&mut t, "Mine");
    t.check(changed, "two quick presses");
    is(&mut t, "Up and down", "0.234321 swing", "from Mine to the first");
    pick(&mut t, 10);
    let changed = next(&mut t, "Heartbeat");
    t.check(changed, "two quick presses");
    is(&mut t, "Mine", "0.234321 swing", "from the last preset to Mine");
    // In a short window the panel scrolls to the whole section with the wheel, never with a drag in the grid.
    t.h.set_size(eframe::egui::vec2(760.0, 440.0));
    t.frames(3);
    let panel = t.a().instr.panel;
    t.wheel(panel.center().x, panel.top() + 60.0, -200.0, Default::default());
    t.frames(40);
    let (top, bottom) = (find(&t, "arp-preset").top(), find(&t, "arp-length").bottom());
    t.check(top > panel.top() + 44.0 && bottom < panel.bottom(), format!("all of it is in sight: {top} to {bottom} in {panel:?}"));
    pick(&mut t, 0);
    let before = find(&t, "arp-grid");
    drag(&mut t, &[(5.5, 5.0), (5.5, 4.0), (5.5, 2.0), (2.5, 2.0), (2.5, 5.0), (2.5, 5.0)]);
    t.frames(20);
    t.check(find(&t, "arp-grid") == before, "a drag draws, the section stays where it is");
    is(&mut t, "Mine", "01522221", "drawn in a short window");
    t.h.set_size(size);
    t.frames(3);
    heard(&mut ring, &mut on);
    let kept = ArpStyle::of(&t.a().settings);
    t.check(kept.names().last() == Some(pad::MINE) && kept.preset == 11 && kept.grid().text() == "01522221" && kept.length == 90, "a new song starts from them");
    hold(&mut t, Pad::default(), 100);
    let silent = becomes(&mut t, &mut ring, &mut on, true);
    t.check(silent && arp(&t).is_some(), "the stick let go: silence, X is still on");
    off(&mut t);
    t.check(arp(&t).is_some(), "X off again: the section stays");
    t.app().doc.as_mut().unwrap().wave.playhead = 0;
    heard(&mut ring, &mut on);

    // 4: Menu records what is played: chord, melody turning and bending, the bass line, the drop, sharp, the cascade, soft, a lock. The loudness an input (a voice) sent before is in it too.
    let voice = [NoteEvent::Expression(1.13), NoteEvent::Brightness(0.67)];
    voice.into_iter().for_each(|e| t.app().send_note(e));
    hold(&mut t, Pad { buttons: pad::MENU, ..Pad::default() }, 60);
    let recording = t.until(5000, App::recording);
    t.check(recording, "Menu records");
    heard(&mut ring, &mut on);
    let play = |l: f32, r: f32, rt: f32, buttons: u16| Pad { left: place(l), right: place(r), rt, buttons, ..Pad::default() };
    for (pad, ms) in [
        (play(0.0, 0.0, 0.0, 0), 150),
        (play(0.0, 1.0, 0.0, 0), 120),
        (play(3.0, 2.0, 1.0, 0), 150),
        (play(3.0, 2.0, 0.0, pad::B), 100),
        (play(4.0, 5.0, 0.5, pad::B | pad::A), 600),
        (play(4.0, 5.0, 0.0, pad::Y), 200),
        (Pad::default(), 60),
        (play(3.0, 2.0, 0.0, 0), 100),
        (play(3.0, 2.0, 0.0, pad::LB), 60),
        (play(4.0, 1.0, 0.0, 0), 100),
        (play(4.0, 1.0, 0.0, pad::LB), 60),
        (play(3.0, 2.0, 0.0, pad::X), 400),
        (Pad::default(), 150),
        (play(5.0, 4.0, 0.0, pad::L3 | pad::RB), 150),
        (Pad::default(), 60),
        (Pad { buttons: pad::L3 | pad::RB, ..Pad::default() }, 60),
    ] {
        hold(&mut t, pad, ms);
    }
    let file = std::fs::read_dir(t.session()).unwrap().flatten().find(|e| e.file_name().to_string_lossy().ends_with(".notes")).expect("a recovery file").path();
    let saved = take::leftovers(&t.session()).remove(0);
    hold(&mut t, Pad::default(), 100);
    let lines: Vec<(u64, NoteEvent)> = std::fs::read_to_string(&file).unwrap().lines().skip(1).map(|l| take::read(l).expect("a line")).collect();
    let live = heard(&mut ring, &mut on);

    t.check(lines[..2].iter().map(|l| l.1).eq(voice) && lines[..2].iter().all(|l| l.0 == 0) && lines[2..7].iter().all(|l| l.0 == lines[2].0) && lines[2..].iter().map(|l| l.1).eq(live.iter().copied()), format!("the take has the {} events heard, after the loudness it started with", lines.len()));
    t.check(saved.notes.len() > 5 && saved.moves.len() > 5, "a crash now would give them back");
    tap(&mut t, pad::MENU);
    // Ended before anything else is sent: it would be in the take and not in `lines`.
    let ended = t.until(5000, |a| !a.recording());
    t.check(ended, "Menu ends the take");
    NO_SWELL.into_iter().for_each(|e| t.app().send_note(e));
    t.settle();
    t.check(!t.a().recording() && t.project().tracks[1].blocks.len() == 1, "Menu again: one block");
    let src = block(&t);
    t.check(src.moves.iter().filter(|m| matches!(m.1, NoteEvent::Hold(_))).eq([&(lines[2].0, NoteEvent::Hold(true))]), "the block's notes hold, said once");
    let slides = src.moves.iter().filter(|m| matches!(m.1, NoteEvent::Slide { .. })).count();
    let has = |f: fn(&NoteEvent) -> bool| src.moves.iter().any(|m| f(&m.1));
    let whole = has(|e| matches!(e, NoteEvent::Bend { cents: 100..=300, .. })) && has(|e| matches!(e, NoteEvent::Fade { .. })) && has(|e| *e == NoteEvent::Drop(true)) && has(|e| *e == NoteEvent::Drop(false)) && has(|e| *e == NoteEvent::Stop) && has(|e| matches!(e, NoteEvent::Ease { .. }));
    t.check(whole && slides >= 4 && src.notes.len() > 12, format!("{} notes, {slides} slides, {} moves, with bends, the bass line and the drop", src.notes.len(), src.moves.len()));

    // 5: the block sounds as the events did live.
    let b = t.project().tracks[1].blocks[0].clone();
    let mut synth = Synth::new(b.source.rate);
    synth.jump_to(src.sound);
    let n = b.source.len() as usize;
    let (mut l, mut r, mut at) = (vec![0.0; n], vec![0.0; n], 0);
    for (pos, e) in lines.iter().copied().chain([(n as u64, NoteEvent::Pitch(0.0))]) {
        synth.render(&mut l[at..pos as usize], &mut r[at..pos as usize]);
        at = pos as usize;
        synth.event(e);
    }
    let body = n - b.source.rate as usize / 20; // the source fades out over its last 50 ms
    let off = l[..body].iter().zip(&b.source.data[0]).chain(r[..body].iter().zip(&b.source.data[1])).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    let peak = l.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    let parts = l[..body].iter().zip(&b.source.data[0]).position(|(a, b)| (a - b).abs() >= 0.002).map_or(String::new(), |i| {
        let near = |v: &[(u64, NoteEvent)]| v.iter().filter(|e| e.0.abs_diff(i as u64) < 2000).map(|e| format!("{e:?}")).collect::<Vec<_>>().join(" ");
        format!(", from {i} of {n}\nheard: {}\nkept: {}\n{:?}\n{:?}", near(&lines), near(&src.moves), src.notes, src.sound)
    });
    t.check(off < 0.002 && peak > 0.1, format!("the block is what was heard: {off:.5} apart at most, peak {peak:.2}{parts}"));

    // 6: one undo step; a new sound renders the block again with its slides.
    t.ctrl(eframe::egui::Key::Z);
    t.check(t.project().tracks[1].blocks.is_empty() && preset(&t) == first, "Ctrl+Z takes the block away, nothing else");
    t.ctrl(eframe::egui::Key::Y);
    t.settle();
    let mut sound = src.sound;
    sound.set(crate::core::instrument::params::index("brightness"), 0.9);
    t.app().edit_instrument(true, |ins| ins.sound = sound);
    t.settle();
    let after = block(&t);
    t.check(after.notes == src.notes && after.moves == src.moves && after.sound != src.sound && t.project().tracks[1].blocks[0].source.data != b.source.data, "the block follows the sound");

    // 7: the mouse on the drawn rings, with no pad: a held press at the edge of the melody ring plays, letting go stops it.
    t.app().instr.inputs[PAD].fake_pad(None, true);
    t.wait(60);
    becomes(&mut t, &mut ring, &mut on, true);
    let id = |t: &T, what: &str| {
        let ids = &t.a().instr.pad_rects;
        ids.iter().find(|i| i.0 == what).map(|i| i.1).unwrap_or_else(|| panic!("{what} was not drawn"))
    };
    let ring_at = id(&t, "melody");
    t.pointer(ring_at.center().x, ring_at.bottom() - 6.0, Some(true));
    becomes(&mut t, &mut ring, &mut on, false);
    t.check(on.len() == 1, format!("the mouse plays the melody ring: {on:?}"));
    t.pointer(ring_at.center().x, ring_at.bottom() - 6.0, Some(false));
    let silent = becomes(&mut t, &mut ring, &mut on, true);
    t.check(silent, "and stops it");
    // The middle of the ring clicks the stick: locked, the note stays. A bar bends it by the height of the press; a second click ends it.
    let mut press = |t: &mut T, x: f32, y: f32, enough: &dyn Fn(&[NoteEvent]) -> bool| {
        let (mut all, end) = (Vec::new(), Instant::now() + Duration::from_secs(5));
        for down in [true, false] {
            t.pointer(x, y, Some(down));
            t.wait(60);
            all.extend(heard(&mut ring, &mut on));
        }
        while !enough(&all) && Instant::now() < end {
            t.wait(20);
            all.extend(heard(&mut ring, &mut on));
        }
        (all, on.len())
    };
    let (stick, bar) = (ring_at.center(), id(&t, "rt"));
    press(&mut t, stick.x, stick.y, &|_| true);
    let (_, held) = press(&mut t, ring_at.center().x, ring_at.bottom() - 6.0, &|e| !e.is_empty());
    t.check(held == 1, "the lock keeps the mouse's note");
    let bends = |e: &[NoteEvent]| e.iter().filter_map(|e| if let NoteEvent::Bend { cents, .. } = e { Some(*cents) } else { None }).collect::<Vec<_>>();
    let (all, _) = press(&mut t, bar.center().x, bar.center().y, &|e| bends(e).last() == Some(&0));
    let most = bends(&all).into_iter().max().unwrap_or(0);
    t.check((80..=120).contains(&most) && bends(&all).last() == Some(&0), format!("half way up the bar is half of a tone: {:?}", bends(&all)));
    let (_, held) = press(&mut t, stick.x, stick.y, &|e| e.iter().any(|e| matches!(e, NoteEvent::NoteOff { .. })));
    t.check(held == 0, "clicked again: silence");
    let at = id(&t, "right").center();
    press(&mut t, at.x, at.y, &|_| true);
    t.frames(3); // the song takes the key on the frame after the pad's thread has it
    t.check(tuning(&t) == (Some(1), 4, 4), "the drawn cross moves the Key");
    let to = id(&t, "left").center();
    t.pointer(to.x, to.y, Some(true));
    let far = (0..500).any(|_| {
        t.wait(20);
        tuning(&t).0 == Some(9)
    });
    t.pointer(to.x, to.y, Some(false));
    t.check(far, format!("held with the mouse it goes on: {:?}", tuning(&t)));
    let at = id(&t, "view").center();
    press(&mut t, at.x, at.y, &|_| true);
    t.check(t.playing(), "the drawn play button plays");
    press(&mut t, at.x, at.y, &|_| true);
    t.check(!t.playing(), "and stops");
    // Down and up within one frame (a slow one, a tap on a touchpad), with no time for the pad's thread: each click counts.
    for playing in [true, false, true, false] {
        t.h.input_mut().events.extend([true, false].map(|pressed| eframe::egui::Event::PointerButton { pos: at, button: eframe::egui::PointerButton::Primary, pressed, modifiers: Default::default() }));
        t.frames(3);
        t.check(t.playing() == playing, format!("a click as short as a frame: playing {playing}"));
    }

    // 8: another input: the thread ends.
    let r = t.a().instr.buttons[0];
    t.click(r.center().x, r.center().y);
    t.frames(3);
    t.check(t.a().instr.inputs[PAD].level().is_none(), "the keyboard is chosen: the gamepad's thread is gone");
    t.check(t.a().live.sent.contains(&NoteEvent::Hold(false)), "the keyboard's notes die away as the sound does");

    // 9: the song opened again has the same notes and moves.
    t.app().autosave(true);
    let song = t.session().file_name().unwrap().to_string_lossy().into_owned();
    t.close();
    t.finish();
    let mut t = T::new(Setup { name: "gamepad", restore: true, last_song: Some(song), strip: true, ..Default::default() });
    t.settle();
    let back = block(&t);
    t.check(back.notes == after.notes && back.moves == after.moves, "after a relaunch: the same notes and moves");
    t.finish();
}

/// `MICUS_SONG=<a copy of a song's folder> MICUS_SHOT_SIZE=1920x1080 cargo test pad_fluid -- --ignored --nocapture`: a thumb turns the left stick
/// under a 60 Hz screen. How many frames are asked for and drawn, and what one costs (without the graphics card's part).
#[test]
#[ignore = "a measure, on a copy of a big song"]
fn pad_fluid() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    let songs = test_dir("pad-fluid").join("songs").join("big");
    std::fs::create_dir_all(&songs).unwrap();
    for f in std::fs::read_dir(std::env::var("MICUS_SONG").expect("MICUS_SONG")).unwrap().flatten() {
        std::fs::copy(f.path(), songs.join(f.file_name())).unwrap();
    }
    let mut t = T::new(Setup { name: "pad-fluid", restore: true, strip: true, ..Default::default() });
    t.app().instr.inputs[PAD].fake_pad(Some(Pad::default()), true);
    let r = t.a().instr.buttons[PAD];
    t.click(r.center().x, r.center().y);
    t.settle();
    println!("{:.0} s of song, window {:?}", t.len() as f64 / t.project().sample_rate as f64, t.a().ctx.content_rect().size());
    let asked = Arc::new(AtomicUsize::new(0));
    let n = asked.clone();
    t.a().ctx.set_request_repaint_callback(move |_| _ = n.fetch_add(1, Relaxed));
    let tick = Duration::from_secs(1) / 60;
    for (what, places) in [("at rest", 0.0), ("held still", 0.0), ("20 degrees a second", 20.0 / 45.0), ("one place in 600 ms", 1.0 / 0.6), ("one place in 250 ms", 4.0), ("one place in 100 ms", 10.0)] {
        t.app().instr.inputs[PAD].fake_pad(Some(Pad::default()), true);
        t.wait(1500); // the autosave and the meters are over
        asked.store(0, Relaxed);
        let (start, mut asks, mut costs) = (Instant::now(), 0, Vec::new());
        for i in 1..=240 {
            let left = if what == "at rest" { (0.0, 0.0) } else { place(i as f32 / 60.0 * places) };
            t.app().instr.inputs[PAD].fake_pad(Some(Pad { left, ..Pad::default() }), true);
            std::thread::sleep((start + tick * i).saturating_duration_since(Instant::now()));
            let n = asked.swap(0, Relaxed);
            if n > 0 {
                asks += n;
                let from = Instant::now();
                t.frame();
                t.a().ctx.tessellate(t.h.output().shapes.clone(), 1.0);
                costs.push(from.elapsed().as_secs_f64() * 1000.0);
            }
        }
        costs.sort_by(f64::total_cmp);
        let at = |p: usize| costs.get(costs.len() * p / 100).copied().unwrap_or(0.0);
        println!("{what}: {} asked, {} drawn a second; a frame takes {:.1} ms (median), {:.1} (95 %)", asks / 4, costs.len() / 4, at(50), at(95));
    }
}

/// A frame for each one of the screen while a stick is out of the centre, held still or not; none once the petals have faded.
#[test]
fn the_drawing_moves_at_the_screens_rate_and_rests_with_the_pad() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    let dir = test_dir("pad-rate");
    let mut t = T::new(Setup { name: "pad-rate", file: Some(tone_file(&dir, "tone.wav", 1.0, 44_100, false)), strip: true, ..Default::default() });
    t.app().instr.inputs[PAD].fake_pad(Some(Pad::default()), true);
    let r = t.a().instr.buttons[PAD];
    t.click(r.center().x, r.center().y);
    t.wait(1500); // the autosave is over
    let asked = Arc::new(AtomicUsize::new(0));
    let n = asked.clone();
    t.a().ctx.set_request_repaint_callback(move |i| _ = n.fetch_add(i.delay.is_zero() as usize, Relaxed));
    let rate = |t: &mut T, pad: Pad| {
        hold(t, pad, 300);
        (0..20).filter(|_| {
            asked.store(0, Relaxed);
            t.frame();
            asked.load(Relaxed) > 0
        }).count()
    };
    let out = [Pad { left: place(1.0), ..Pad::default() }, Pad { right: (0.0, 0.3), ..Pad::default() }].map(|p| rate(&mut t, p));
    // At rest, a worn stick too.
    let rest = rate(&mut t, Pad::default()) + rate(&mut t, Pad { left: (0.2, 0.0), ..Pad::default() });
    t.check(out == [20, 20] && rest == 0, format!("of 20 frames, {out:?} ask for the next one with a stick out, {rest} at rest"));
    t.finish();
}

/// A song with no track: a pad at rest makes nothing; its first note makes the track and is heard.
#[test]
fn the_pads_first_note_makes_the_track() {
    let _ = std::fs::remove_dir_all(test_dir("pad-first").join("sounds"));
    let mut t = T::new(Setup { name: "pad-first", strip: true, ..Default::default() });
    let r = t.a().instr.buttons[PAD];
    t.app().instr.inputs[PAD].fake_pad(Some(Pad::default()), true);
    t.click(r.center().x, r.center().y);
    t.frames(3);
    hold(&mut t, Pad::default(), 80);
    t.frames(3);
    t.check(t.project().tracks.is_empty() && t.doc().temp && t.a().live.sent.is_empty(), "at rest: nothing is made");
    hold(&mut t, Pad { left: place(0.0), ..Pad::default() }, 60);
    t.frames(3);
    t.check(t.project().tracks.len() == 1 && t.a().live.sent.iter().any(|e| matches!(e, NoteEvent::NoteOn { .. })), "a track, and the note is said to its synth");
    hold(&mut t, Pad::default(), 60);
}

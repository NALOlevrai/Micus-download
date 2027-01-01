//! The mouse as a GUI test: a fake mouse (read by the real thread, and told to egui) strums, plays the strings with the wheel, sings and pins a note into the
//! synth's ring; it records one block with R; outside the strings its buttons and its wheel keep their usual meaning.

use super::{test_dir, tone_file, Setup, T};
use crate::core::instrument::{
    mouse::{PIN, SING, STRUM},
    take, NoteEvent, NoteSrc, Synth,
};
use crate::gui::{instruments::NO_SWELL, wave::ADD_ROW, Action, App};
use eframe::egui::{pos2, vec2, Event, Key, Modifiers, PointerButton, Rect};
use rtrb::{Consumer, RingBuffer};
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};

const MOUSE: usize = 3;

struct Hand {
    t: T,
    ring: Consumer<NoteEvent>,
    on: BTreeSet<u8>,
    /// All events since the last `clear`.
    log: Vec<NoteEvent>,
    buttons: u8,
}

impl Hand {
    fn hear(&mut self) {
        while let Ok(e) = self.ring.pop() {
            match e {
                NoteEvent::NoteOn { key, .. } => assert!(self.on.insert(key), "double on {key}"),
                NoteEvent::NoteOff { key } => assert!(self.on.remove(&key), "off without on {key}"),
                NoteEvent::Slide { from, to, .. } => assert!(self.on.remove(&from) && self.on.insert(to), "slide {from} {to}"),
                _ => {}
            }
            self.log.push(e);
        }
    }

    fn looks(&self) -> f32 {
        self.t.a().instr.inputs[MOUSE].level().unwrap_or(0.0)
    }

    /// The mouse at a place of the window with these buttons, until the thread has looked at it `n` times and a frame has seen it.
    fn at(&mut self, (x, y): (f32, f32), buttons: u8, n: usize) {
        let pos = pos2(x, y);
        self.t.push(Event::PointerMoved(pos));
        for (bit, button) in [(SING, PointerButton::Primary), (STRUM, PointerButton::Secondary), (PIN, PointerButton::Middle)] {
            if (self.buttons ^ buttons) & bit != 0 {
                self.t.push(Event::PointerButton { pos, button, pressed: buttons & bit != 0, modifiers: Modifiers::NONE });
            }
        }
        self.buttons = buttons;
        self.t.app().instr.inputs[MOUSE].fake_mouse(Some((pos, buttons)));
        let from = self.looks();
        self.t.frame();
        assert!(self.t.until(10_000, |a| a.instr.inputs[MOUSE].level().is_none_or(|l| l - from >= n as f32)), "the mouse's thread is stuck");
        self.hear();
    }

    /// From one place to another in `n` moves.
    fn sweep(&mut self, a: (f32, f32), b: (f32, f32), buttons: u8, n: usize) {
        for i in 0..=n {
            let f = i as f32 / n as f32;
            self.at((a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f), buttons, 3);
        }
        self.at(b, buttons, 30); // the strings still to come
    }

    fn click(&mut self, at: (f32, f32), button: u8) {
        self.at(at, 0, 3);
        self.at(at, button, 6);
        self.at(at, 0, 6);
    }

    /// Frames until `n` notes sound, 5 s at most.
    fn sounding(&mut self, n: usize) -> bool {
        for _ in 0..250 {
            if self.on.len() == n {
                break;
            }
            self.t.wait(20);
            self.hear();
        }
        self.on.len() == n
    }

    fn silent(&mut self) -> bool {
        self.sounding(0)
    }

    fn ons(&mut self) -> Vec<u8> {
        self.log.drain(..).filter_map(|e| if let NoteEvent::NoteOn { key, .. } = e { Some(key) } else { None }).collect()
    }
}

fn block(t: &T) -> NoteSrc {
    t.project().tracks[1].blocks[0].source.notes.as_deref().expect("notes").clone()
}

#[test]
fn drive_mouse() {
    let dir = test_dir("mouse");
    let tone = tone_file(&dir, "tone.wav", 4.0, 44_100, false);
    let mut t = T::new(Setup { name: "mouse", file: Some(tone), strip: true, ..Default::default() });
    let p = t.project().clone();
    let (x, y) = (t.doc().wave.area.left() + 88.0, t.doc().wave.lane_top(&p, p.tracks.len()) + ADD_ROW / 2.0);
    t.click(x, y);
    t.settle();
    let (tx, ring) = RingBuffer::new(1 << 14);
    t.app().instr.inputs[MOUSE].connect(Arc::new(Mutex::new(Some(tx))));
    let r = t.a().instr.buttons[MOUSE];
    t.click(r.center().x, r.center().y);
    t.frames(3);
    t.check(t.a().instr.on == Some(MOUSE) && t.a().instr.inputs[MOUSE].level().is_some(), "the mouse is on");
    let all: Rect = t.a().instr.pad_rects.iter().find(|r| r.0 == "strings").expect("the strings were drawn").1;
    let field = Rect::from_center_size(pos2(t.a().instr.handle.center().x, all.center().y), vec2((all.width() - 48.0).min(490.0), 60.0));
    let second = (field.left() + field.width() / 8.0, field.top());
    let (left, right, mid) = ((field.left() + 2.0, field.top()), (field.right() - 2.0, field.top()), (field.center().x + 4.0, field.top()));
    // The middle of the melody place under `mid`: a pin put there is drawn here.
    let on_pin = (field.left() + field.width() * 6.5 / 12.0, field.top());
    let lane = (t.doc().wave.area.center().x, t.doc().wave.lane_top(&p, 0) + 30.0);
    let mut h = Hand { t, ring, on: BTreeSet::new(), log: Vec::new(), buttons: 0 };

    // 1: a strum plays every string, low to high.
    h.at(left, 0, 3);
    h.at(left, STRUM, 40);
    let click = h.ons();
    h.sweep(left, right, STRUM, 14);
    h.at(right, 0, 3);
    let keys = h.ons();
    h.t.check(click.len() == 1 && keys.len() == 12 && keys.windows(2).all(|w| w[1] > w[0]), format!("a strum: {keys:?}"));
    h.t.check(h.on.len() <= 10, "ten keys at most");

    // 2: the wheel over the strings plays them, up is higher, and the song does not scroll; over a lane it scrolls and no string plays.
    h.silent();
    h.log.clear();
    let start = h.t.doc().wave.view.start;
    h.at(second, 0, 6);
    let turn = |h: &mut Hand, up: f32| {
        h.t.wheel(second.0, second.1, up, Modifiers::NONE);
        h.at(second, 0, 40);
        h.ons()
    };
    let heard = [1.0, 1.0, -1.0, -1.0].map(|up| turn(&mut h, up));
    h.t.check(heard == [1, 2, 1, 0].map(|i| vec![keys[i]]) && h.t.doc().wave.view.start == start, format!("two notches up, two down: {heard:?} of {keys:?}"));
    h.at(lane, 0, 6);
    let zoom = h.t.doc().wave.view.fpp;
    h.t.wheel(lane.0, lane.1, -1.0, Modifiers::CTRL);
    h.at(lane, 0, 40);
    let lane_heard = h.ons();
    h.t.check(h.t.doc().wave.view.fpp != zoom && lane_heard.is_empty(), "the wheel over a lane is the song's");

    // 3: a right click on a lane opens its menu and plays nothing; so does a press begun there that comes over the strings.
    h.silent();
    h.log.clear();
    h.click(lane, STRUM);
    h.t.check(h.t.doc().wave.bubble.is_some(), "the block's bubble is open");
    h.t.app().doc.as_mut().unwrap().wave.bubble = None;
    h.t.frames(3);
    h.sweep(lane, mid, STRUM, 6);
    h.at(mid, 0, 6);
    let track = h.t.project().tracks[1].id;
    let w = &mut h.t.app().doc.as_mut().unwrap().wave;
    (w.bubble, w.track, w.playhead) = (None, track, 0);
    w.sel.clear();
    h.t.frames(3);
    h.at(mid, 0, 6);
    let outside = h.ons();
    h.t.check(outside.is_empty(), format!("silent outside the strings: {outside:?}"));

    // 4: the melody goes on over the lanes and out of the window, and right clicks there pluck a string without a menu.
    h.at(mid, SING, 6);
    h.t.check(h.on.len() == 1, format!("one melody note: {:?}", h.on));
    h.sweep(mid, lane, SING, 6);
    h.log.clear();
    for _ in 0..2 {
        h.at(lane, SING | STRUM, 40);
        h.at(lane, SING, 6);
    }
    let struck = h.ons().len();
    h.t.check(struck == 2 && h.t.doc().wave.bubble.is_none(), format!("two right clicks over a lane pluck two strings, no menu: {struck}"));
    h.at((-300.0, 2000.0), SING, 10);
    h.t.check(!h.on.is_empty(), "out of the window it still sings");
    h.at((-300.0, 2000.0), 0, 6);
    let silent = h.silent();
    h.t.check(silent, "let go: silent once the strings have died away");
    let (sel, head) = (h.t.doc().wave.sel.len(), h.t.doc().wave.playhead);
    h.t.check(sel == 0 && head == 0, "nothing was selected or moved in the song");

    // 5: a middle click pins a note that stays, one beside it moves it, one on it takes it away.
    h.click(mid, PIN);
    let pinned = h.sounding(1);
    h.at(second, 0, 3);
    h.t.wait(3000);
    h.hear();
    h.t.check(pinned && h.on.len() == 1, format!("the pin sings on by itself: {:?}", h.on));
    let first = h.on.clone();
    h.click(second, PIN);
    h.t.check(h.on.len() == 1 && h.on != first, format!("it moved: {:?}, then {:?}", first, h.on));
    h.click(mid, PIN);
    h.click(on_pin, PIN);
    h.t.check(h.on.is_empty(), "a click on it: silent");

    // A dialog, another window, another track and another input each end it.
    for what in ["a dialog", "another window", "another track", "another input"] {
        h.click(mid, PIN);
        h.t.check(h.on.len() == 1, format!("the pin: {:?}", h.on));
        let was = h.t.doc().wave.track;
        match what {
            "a dialog" => {
                h.t.app().queue.push(Action::About);
                h.t.frames(3);
            }
            "another window" => h.t.app().instr.inputs[MOUSE].fake_mouse(None),
            "another track" => {
                let id = h.t.project().tracks[0].id;
                h.t.app().doc.as_mut().unwrap().wave.track = id;
            }
            _ => {
                let r = h.t.a().instr.buttons[0];
                h.at((r.center().x, r.center().y), SING, 3);
                h.at((r.center().x, r.center().y), 0, 0);
            }
        }
        let silent = h.silent();
        h.t.check(silent, format!("{what}: the pin's note ends"));
        if what == "a dialog" {
            h.log.clear();
            h.click(mid, PIN);
            h.click(mid, STRUM);
            let under = h.ons();
            h.t.check(under.is_empty(), "under a dialog the strings are silent");
            h.t.app().dialog = None;
            h.t.frames(3);
        }
        h.t.app().doc.as_mut().unwrap().wave.track = was;
        h.at(mid, 0, 0);
        h.t.wait(120);
    }
    h.t.check(h.t.a().instr.inputs[MOUSE].level().is_none(), "the keyboard is chosen: the mouse's thread is gone");
    let r = h.t.a().instr.buttons[MOUSE];
    h.t.click(r.center().x, r.center().y);
    h.t.frames(3);

    // 6: R records what is played, with the pin and the melody that sounded before.
    h.t.app().doc.as_mut().unwrap().wave.playhead = 0;
    h.click(second, PIN);
    h.at(mid, SING, 6);
    let both = h.sounding(2);
    h.log.clear();
    let held = h.on.clone();
    h.t.tap(Key::R, Modifiers::NONE);
    let recording = h.t.until(5000, App::recording);
    h.t.check(recording && both, "R records");
    h.at(left, 0, 3);
    h.at(left, STRUM, 10);
    h.sweep(left, right, STRUM, 14);
    h.at(right, 0, 6);
    h.t.wheel(right.0, right.1, -1.0, Modifiers::NONE);
    h.at(right, 0, 40);
    h.at(right, SING, 10);
    h.sweep(right, (left.0, field.bottom()), SING, 24);
    h.at((left.0, field.bottom()), SING | STRUM, 40);
    h.at(left, 0, 100);
    h.click(mid, PIN);
    h.click(on_pin, PIN);
    h.silent();
    h.t.wait(100); // the app writes them down once a frame
    h.hear();
    let live = std::mem::take(&mut h.log);
    let file = std::fs::read_dir(h.t.session()).unwrap().flatten().find(|e| e.file_name().to_string_lossy().ends_with(".notes")).expect("a recovery file").path();
    let lines: Vec<(u64, NoteEvent)> = std::fs::read_to_string(&file).unwrap().lines().skip(1).map(|l| take::read(l).expect("a line")).collect();
    let first: BTreeSet<u8> = lines[3..5].iter().filter_map(|l| if let NoteEvent::NoteOn { key, .. } = l.1 { Some(key) } else { None }).collect();
    // The swells are kept by steps.
    let mut swell = [f32::NAN; 2];
    let mut told = |e: &NoteEvent| {
        let (NoteEvent::Expression(x) | NoteEvent::Brightness(x)) = *e else { return true };
        let kept = &mut swell[matches!(e, NoteEvent::Brightness(_)) as usize];
        let far = kept.is_nan() || (x - *kept).abs() >= take::STILL;
        if far {
            *kept = x;
        }
        far
    };
    lines[..2].iter().for_each(|l| _ = told(&l.1));
    h.t.check(lines[2].1 == NoteEvent::Hold(true) && lines[3].0 <= 1 && first == held && lines[5..].iter().map(|l| l.1).eq(live.iter().copied().filter(&mut told)), format!("the take has the pin and the melody, then the {} events heard", live.len()));
    h.t.tap(Key::R, Modifiers::NONE);
    h.t.settle();
    h.t.check(!h.t.a().recording() && h.t.project().tracks[1].blocks.len() == 1, "R again: one block");
    let src = block(&h.t);
    let has = |f: fn(&NoteEvent) -> bool| src.moves.iter().filter(|m| f(&m.1)).count();
    let (slides, loud, bright) = (has(|e| matches!(e, NoteEvent::Slide { .. })), has(|e| matches!(e, NoteEvent::Expression(_))), has(|e| matches!(e, NoteEvent::Brightness(_))));
    h.t.check(slides >= 5 && loud > 3 && bright > 3 && src.notes.len() > 20, format!("{} notes, {slides} slides, {loud} loudness and {bright} brightness moves", src.notes.len()));

    // 7: the block sounds as the events did live.
    let mut t = h.t;
    let b = t.project().tracks[1].blocks[0].clone();
    let mut synth = Synth::new(b.source.rate);
    synth.jump_to(src.sound);
    let n = b.source.len() as usize;
    let (mut l, mut r, mut at) = (vec![0.0; n], vec![0.0; n], 0);
    for (pos, e) in lines.iter().copied().chain(NO_SWELL.map(|e| (n as u64, e))) {
        synth.render(&mut l[at..pos as usize], &mut r[at..pos as usize]);
        at = pos as usize;
        synth.event(e);
    }
    let body = n - b.source.rate as usize / 20; // the source fades out over its last 50 ms
    let off = l[..body].iter().zip(&b.source.data[0]).chain(r[..body].iter().zip(&b.source.data[1])).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    let peak = l.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    t.check(off < 0.001 && peak > 0.1, format!("the block is what was heard: {off:.5} apart at most, peak {peak:.2}"));

    // 8: one undo step, and the song opened again has the same take.
    t.ctrl(Key::Z);
    t.check(t.project().tracks[1].blocks.is_empty(), "Ctrl+Z takes the block away");
    t.ctrl(Key::Y);
    t.settle();
    t.app().autosave(true);
    let song = t.session().file_name().unwrap().to_string_lossy().into_owned();
    t.close();
    t.finish();
    let mut t = T::new(Setup { name: "mouse", restore: true, last_song: Some(song), strip: true, ..Default::default() });
    t.settle();
    let back = block(&t);
    t.check(back.notes == src.notes && back.moves == src.moves, "after a relaunch: the same notes and moves");
    t.finish();
}

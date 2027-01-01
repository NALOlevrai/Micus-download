//! The gamepad: chords on the left stick, the melody on the right one (`core::instrument::pad` has the play logic).
//! Its own thread reads the pads (all of them play as one) about every 4 ms and puts the notes straight into the synth's ring; the app only records
//! them and draws. The drawn pad can be played with the mouse too, with or without a real one.

use super::{Env, Input};
use crate::{
    core::instrument::{
        bank::Bank,
        pad::{self, place_angle, place_of, ArpStyle, Pad, Player, OCTAVES, OFF, PLACES, TOUCH},
        NoteEvent, Sound,
    },
    gui::{lat, live::VoiceTx, monitor::Monitor, theme::*},
};
use eframe::egui::{self, vec2, Color32, Painter, Pos2, Rect, Sense, Shape, Stroke, Ui};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        Arc, Mutex, MutexGuard,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

pub(super) const TICK: Duration = Duration::from_millis(4);
/// With no pad (an empty XInput slot is slow to ask) or the window behind another one: how often it is looked at again.
/// With a pad in hand, one empty slot is asked each quarter of it (about 0.35 ms), so another one is seen within it.
const LOOK: Duration = Duration::from_secs(1);
pub(super) const AWAY: Duration = Duration::from_millis(50);
/// Events kept for a take when the window draws no frame for long.
pub(super) const PLAYED_MAX: usize = 1 << 14;
/// The Octave shown for the pad's own middle one.
pub(super) const MID_OCTAVE: i32 = 4;
/// A stick or trigger that moves less than this is not drawn again: a pad at rest never stands quite still.
const STILL: f32 = 0.012;
/// Buttons that are the app's: record, play.
const APP: u16 = pad::MENU | pad::VIEW;

/// What a look at the pad gives.
enum Seen {
    /// No pad.
    Gone,
    /// Micus is not the window in front: the pad is not for it.
    Away,
    Pad(Pad),
}

trait Source: Send {
    fn read(&mut self) -> Seen;
    /// A buzz this strong (0..1) for `ms`; the next `read` past its end stops it.
    fn buzz(&mut self, strength: f32, ms: u64);
}

/// Looks (about 50 ms) during which a stick let go is not another pad's: a virtual pad that mirrors the real one may lag behind it.
const MIRROR: u8 = 12;

/// Whose one stick of the merged pad is.
#[derive(Clone, Copy, Default)]
struct Hold {
    /// The last pad that pushed it.
    by: usize,
    /// Looks left before another one may.
    wait: u8,
}

impl Hold {
    /// The stick of the pads together: it is of the pad that pushed it first until that one is back in the middle.
    fn stick(&mut self, at: [(f32, f32); 4]) -> (f32, f32) {
        let far = |i: usize| at[i].0.hypot(at[i].1);
        if far(self.by) >= pad::OFF {
            self.wait = MIRROR;
        } else if self.wait > 0 {
            self.wait -= 1;
        } else if let Some(i) = (0..4).find(|&i| far(i) >= pad::OFF) {
            *self = Hold { by: i, wait: MIRROR };
        } else {
            // Nobody's: the one furthest out shows, so that the speed of a push is measured from its start.
            return at[(0..4).fold(self.by, |a, b| if far(b) > far(a) { b } else { a })];
        }
        at[self.by]
    }
}

/// All the pads as one (a slot with none is a pad at rest). Left stick, right stick.
#[derive(Default)]
struct Merge([Hold; 2]);

impl Merge {
    fn pad(&mut self, pads: [Pad; 4]) -> Pad {
        let all = pads.iter().fold(Pad::default(), |a, p| Pad { lt: a.lt.max(p.lt), rt: a.rt.max(p.rt), buttons: a.buttons | p.buttons, ..a });
        Pad { left: self.0[0].stick(pads.map(|p| p.left)), right: self.0[1].stick(pads.map(|p| p.right)), ..all }
    }
}

/// Every Xbox (or compatible) pad Windows has.
#[cfg(windows)]
#[derive(Default)]
#[cfg_attr(test, allow(dead_code))]
struct XInput {
    /// The slots that have a pad, and the empty one asked last.
    there: [bool; 4],
    asked: usize,
    merge: Merge,
    looked: Option<Instant>,
    buzz_end: Option<Instant>,
}

#[cfg(windows)]
mod xinput {
    use super::*;
    use windows_sys::Win32::{
        System::Threading::GetCurrentProcessId,
        UI::{
            Input::XboxController::{XInputGetState, XInputSetState, XINPUT_STATE, XINPUT_VIBRATION},
            WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
        },
    };

    pub(super) fn state(slot: usize) -> Option<Pad> {
        let mut s = XINPUT_STATE::default();
        // SAFETY: `s` is a valid state to fill; 0 is success.
        if unsafe { XInputGetState(slot as u32, &mut s) } != 0 {
            return None;
        }
        let (g, axis) = (s.Gamepad, |v: i16| (v as f32 / 32767.0).max(-1.0));
        Some(Pad { left: (axis(g.sThumbLX), -axis(g.sThumbLY)), right: (axis(g.sThumbRX), -axis(g.sThumbRY)), lt: g.bLeftTrigger as f32 / 255.0, rt: g.bRightTrigger as f32 / 255.0, buttons: g.wButtons })
    }

    fn in_front() -> bool {
        let mut pid = 0;
        // SAFETY: plain lookups; no window in front leaves `pid` 0.
        unsafe {
            GetWindowThreadProcessId(GetForegroundWindow(), &mut pid);
            pid == GetCurrentProcessId()
        }
    }

    impl XInput {
        fn motors(&self, strength: f32) {
            for slot in (0..4).filter(|&s| self.there[s]) {
                let v = |x: f32| (x.clamp(0.0, 1.0) * 65535.0) as u16;
                let v = XINPUT_VIBRATION { wLeftMotorSpeed: v(strength * 0.4), wRightMotorSpeed: v(strength) };
                // SAFETY: `v` lives through the call. A pad that is gone only returns an error.
                unsafe { XInputSetState(slot as u32, &v) };
            }
        }

        fn quiet(&mut self) {
            if self.buzz_end.take().is_some() {
                self.motors(0.0);
            }
        }
    }

    impl Source for XInput {
        fn read(&mut self) -> Seen {
            // With no pad all slots are asked at once; else one empty one at a time, which hardly delays those in hand.
            let none = self.there == [false; 4];
            if self.looked.is_none_or(|t| t.elapsed() >= if none { LOOK } else { LOOK / 4 }) {
                self.looked = Some(Instant::now());
                if none {
                    self.there = [0, 1, 2, 3].map(|s| state(s).is_some());
                } else if let Some(s) = (1..=4).map(|i| (self.asked + i) % 4).find(|&s| !self.there[s]) {
                    (self.asked, self.there[s]) = (s, state(s).is_some());
                }
            }
            let mut pads = [Pad::default(); 4];
            for (s, pad) in pads.iter_mut().enumerate() {
                if self.there[s] {
                    match state(s) {
                        Some(p) => *pad = p,
                        None => self.there[s] = false,
                    }
                }
            }
            if self.there == [false; 4] {
                self.buzz_end = None;
                return Seen::Gone;
            }
            let pad = self.merge.pad(pads);
            let front = in_front();
            if !front || self.buzz_end.is_some_and(|t| Instant::now() >= t) {
                self.quiet();
            }
            if front { Seen::Pad(pad) } else { Seen::Away }
        }

        fn buzz(&mut self, strength: f32, ms: u64) {
            self.motors(strength);
            self.buzz_end = Some(Instant::now() + Duration::from_millis(ms));
        }
    }

    impl Drop for XInput {
        fn drop(&mut self) {
            self.quiet();
        }
    }
}

/// What the view draws; the thread asks for a frame when it moves.
#[derive(Clone, Copy, Default, PartialEq)]
struct Look {
    connected: bool,
    /// Its buttons are those that count (`Player::buttons`).
    pad: Pad,
    /// The chord place and the melody places (one bit each) that sound.
    lit: (Option<u8>, u8),
    /// Chord, melody: 0..1.
    loud: (f32, f32),
    /// Chord, melody: only its lock keeps it, and the lock is on.
    kept: [bool; 2],
    locked: [bool; 2],
    soft: bool,
    /// How far LT and RT bend the melody (-1..1).
    bent: f32,
    /// How high the cascade is (0..6).
    run: Option<u8>,
    /// Its settings and the column it is in, which the sound panel draws.
    style: ArpStyle,
    column: Option<u8>,
    /// Sharp is on: the place each stick is on.
    sharp: Option<[Option<u8>; 2]>,
    tuning: (u8, u8, i32),
}

impl Look {
    fn moved(&self, new: &Look) -> bool {
        let analog = |l: &Look| [l.pad.left.0, l.pad.left.1, l.pad.right.0, l.pad.right.1, l.pad.lt, l.pad.rt];
        let rest = |l: &Look| Look { pad: Pad { buttons: l.pad.buttons, ..Default::default() }, bent: 0.0, ..*l };
        rest(self) != rest(new) || analog(self).iter().zip(analog(new)).any(|(a, b)| (a - b).abs() > STILL)
    }
}

/// What the thread and the window share.
#[derive(Default)]
struct Desk {
    player: Player,
    /// What the mouse presses on the drawn pad, and the buttons it pressed since the thread's last look, let go or not.
    mouse: Pad,
    tapped: u16,
    /// The pad as last read, the mouse on top.
    pad: Pad,
    connected: bool,
    sink: Option<VoiceTx>,
    /// Events already in the synth's ring, with their time: the app records them in a take.
    played: Vec<(Instant, NoteEvent)>,
    /// The app's buttons pressed since it last looked, and the buttons that were down (`None`: none counts as pressed yet).
    presses: u16,
    was: Option<u16>,
    drawn: Look,
    /// The sound whose `walk_levels` are asked; `Some` while a thread works them out.
    weigh: Option<Option<Sound>>,
    /// Another window is in front: the fingers are off the pad, what is switched on or locked goes on.
    away: bool,
    /// The buttons and the sticks that were down when Micus came back in front: they count again once let go.
    stale: (u16, [bool; 2]),
}

impl Desk {
    /// The sound to work out now, if one was asked since the last.
    fn next_sound(&mut self) -> Option<Sound> {
        let next = self.weigh.take().flatten();
        self.weigh = next.map(|_| None);
        next
    }

    fn deliver(&mut self, mut events: Vec<NoteEvent>) {
        if events.is_empty() {
            return;
        }
        // Whatever the sound, a note held on the pad keeps its level. Said each time: the synth, or the take, may be a new one.
        if events.iter().any(|e| matches!(e, NoteEvent::NoteOn { .. } | NoteEvent::Slide { .. })) {
            events.insert(0, NoteEvent::Hold(true));
        }
        let now = Instant::now();
        if let Some(slot) = &self.sink
            && let Some(ring) = slot.lock().unwrap_or_else(|e| e.into_inner()).as_mut()
        {
            for e in &events {
                let _ = ring.push(*e); // full only when the stream has stalled
            }
            if events.iter().any(|e| matches!(e, NoteEvent::NoteOn { .. })) {
                lat::stamp(lat::Mark::Sent);
            }
        }
        if self.played.len() < PLAYED_MAX {
            self.played.extend(events.into_iter().map(|e| (now, e)));
        }
    }

    fn release(&mut self) {
        (self.pad, self.mouse, self.tapped, self.was) = (Pad::default(), Pad::default(), 0, None);
        let mut events = self.player.release_all();
        // Said last in the ring of the notes: the window's own ring is read first, a note still waiting here would leave the hold on.
        events.push(NoteEvent::Hold(false));
        self.deliver(events);
    }

    /// What the mouse holds on the drawn pad now, and says whether that is new. A press on play or record is the app's at once: it needs no look of
    /// the thread, which may be asleep (another window was in front) or late.
    fn point(&mut self, mouse: Pad) -> bool {
        let new = mouse.buttons & !self.mouse.buttons;
        self.presses |= new & APP;
        self.tapped |= new;
        std::mem::replace(&mut self.mouse, mouse) != mouse
    }

    /// What the pad says while another window is in front: nothing is held.
    fn leave(&mut self) -> Pad {
        if !std::mem::replace(&mut self.away, true) {
            (self.mouse, self.tapped) = (Pad::default(), 0);
        }
        Pad::default()
    }

    /// The pad as read, without what is held since before Micus came back in front.
    fn fresh(&mut self, real: Pad) -> Pad {
        if std::mem::take(&mut self.away) {
            self.stale = (real.buttons, [true; 2]);
        }
        self.stale.0 &= real.buttons;
        let mut stick = |i: usize, at: (f32, f32)| {
            self.stale.1[i] &= at.0.hypot(at.1) >= pad::OFF;
            if self.stale.1[i] { (0.0, 0.0) } else { at }
        };
        Pad { left: stick(0, real.left), right: stick(1, real.right), buttons: real.buttons & !self.stale.0, ..real }
    }

    /// One look at the pad (`None`: there is none, the mouse alone plays) at `t` ms.
    fn step(&mut self, real: Option<Pad>, t: f64) {
        let real = real.unwrap_or_default();
        self.presses |= real.buttons & !self.was.unwrap_or(real.buttons) & APP;
        self.was = Some(real.buttons);
        self.pad = real.with(self.mouse).with(Pad { buttons: std::mem::take(&mut self.tapped), ..Pad::default() });
        let events = self.player.step(&self.pad, t);
        self.deliver(events);
    }

    fn look(&self) -> Look {
        Look { connected: self.connected, pad: Pad { buttons: self.player.buttons(), ..self.pad }, lit: self.player.lit(), loud: self.player.loudness(), kept: self.player.kept(), locked: self.player.locked(), soft: self.player.soft(), bent: self.player.bent(), run: self.player.cascade(), style: self.player.arp_style(), column: self.player.column(), sharp: self.player.sharp(), tuning: self.player.tuning() }
    }
}

fn lock(desk: &Mutex<Desk>) -> MutexGuard<'_, Desk> {
    desk.lock().unwrap_or_else(|e| e.into_inner())
}

/// The thread: reads the pad until `stop`.
fn play(desk: Arc<Mutex<Desk>>, mut source: impl Source, stop: Arc<AtomicBool>, ctx: egui::Context) {
    let (mut last, mut t) = (Instant::now(), Duration::ZERO);
    while !stop.load(Relaxed) {
        let seen = source.read();
        let mut d = lock(&desk);
        let connected = !matches!(seen, Seen::Gone);
        // In tests a look the machine held up is no time the pad was held.
        let gone = last.elapsed();
        last += gone;
        t += if cfg!(test) { gone.min(4 * TICK) } else { gone };
        // Unplugged or plugged in: every note ends.
        if d.connected != connected {
            d.release();
        }
        d.connected = connected;
        let real = match seen {
            Seen::Gone => None,
            Seen::Away => Some(d.leave()),
            Seen::Pad(p) => Some(d.fresh(p)),
        };
        d.step(real, t.as_secs_f64() * 1000.0);
        let buzz = d.player.buzz().filter(|_| matches!(seen, Seen::Pad(_)));
        let look = d.look();
        let repaint = d.presses != 0 || d.drawn.moved(&look);
        if repaint {
            d.drawn = look;
        }
        let rest = d.mouse == Pad::default() && d.tapped == 0 && d.player.at_rest();
        let (idle, away) = (rest && !connected, rest && matches!(seen, Seen::Away));
        drop(d);
        if repaint {
            ctx.request_repaint();
        }
        if let Some((strength, ms)) = buzz {
            source.buzz(strength, ms);
        }
        if idle {
            std::thread::park_timeout(LOOK); // the mouse, or the end, wakes it
        } else {
            std::thread::sleep(if away { AWAY } else { TICK });
        }
    }
}

pub(super) struct Run {
    pub(super) stop: Arc<AtomicBool>,
    pub(super) thread: Option<JoinHandle<()>>,
}

impl Run {
    fn wake(&self) {
        self.thread.iter().for_each(|t| t.thread().unpark());
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        self.wake();
        self.thread.take().map(JoinHandle::join);
    }
}

pub struct Gamepad {
    desk: Arc<Mutex<Desk>>,
    run: Option<Run>,
    monitor: Option<Arc<Monitor>>,
    /// The scale and key of the song and the octave as last told, or as the app was last told (`None`: not yet).
    kept: Option<(u8, u8, i32)>,
    kept_style: Option<(ArpStyle, f32)>,
    /// The sound as last told, and whether its recordings were there.
    kept_sound: Option<(Sound, bool)>,
    recording: bool,
    glow: Glow,
    #[cfg(test)]
    fake: Arc<Mutex<Fake>>,
}

impl Gamepad {
    pub fn new() -> Self {
        Gamepad { desk: Arc::default(), run: None, monitor: None, kept: None, kept_style: None, kept_sound: None, recording: false, glow: Default::default(), #[cfg(test)] fake: Arc::default() }
    }

    fn tuning(&self) -> (u8, i32) {
        let (_, key, octave) = lock(&self.desk).player.tuning();
        (key, octave + MID_OCTAVE)
    }
}

impl Input for Gamepad {
    fn name(&self) -> &'static str {
        super::GAMEPAD
    }

    fn label(&self) -> &'static str {
        "Gamepad"
    }

    fn owns(&self, _key: egui::Key, _mods: egui::Modifiers) -> bool {
        false
    }

    fn uses_keys(&self) -> bool {
        false
    }

    fn events(&mut self, _ctx: &egui::Context, _active: bool) -> Vec<NoteEvent> {
        Vec::new()
    }

    fn played(&mut self) -> Vec<(Instant, NoteEvent)> {
        std::mem::take(&mut lock(&self.desk).played)
    }

    fn presses(&mut self) -> u16 {
        std::mem::take(&mut lock(&self.desk).presses)
    }

    fn held(&mut self) -> Vec<NoteEvent> {
        let mut d = lock(&self.desk);
        d.played.clear(); // from before the take
        d.player.held()
    }

    fn set_recording(&mut self, on: bool) {
        self.recording = on;
    }

    fn connect(&mut self, tx: VoiceTx) {
        lock(&self.desk).sink = Some(tx);
    }

    fn monitor(&mut self, m: Arc<Monitor>) {
        self.monitor = Some(m);
    }

    /// Through the same ring as the notes, so that none of them comes after its end.
    fn release_all(&mut self) -> Vec<NoteEvent> {
        lock(&self.desk).release();
        Vec::new()
    }

    fn activate(&mut self, on: bool, env: &Env) -> Result<(), String> {
        if on {
            self.monitor.iter().for_each(|m| m.set_pad(true));
        }
        if !on {
            self.run = None;
            let mut d = lock(&self.desk);
            (d.connected, d.presses) = (false, 0);
        } else if self.run.is_none() {
            #[cfg(test)]
            let source = self.fake.clone();
            #[cfg(all(windows, not(test)))]
            let source = XInput::default();
            let (desk, stop, ctx) = (self.desk.clone(), Arc::new(AtomicBool::new(false)), env.ctx.clone());
            let s = stop.clone();
            let thread = std::thread::Builder::new().name("micus-pad".into()).spawn(move || play(desk, source, s, ctx)).map_err(|e| e.to_string())?;
            self.run = Some(Run { stop, thread: Some(thread) });
        }
        Ok(())
    }

    fn set_scale(&mut self, scale: u8, key: u8, octave: i32) {
        // Only what the app changes: the pad may have moved its key since it was last told.
        if self.kept != Some((scale, key, octave)) {
            self.kept = Some((scale, key, octave));
            let mut d = lock(&self.desk);
            // In All notes its chords are the Major ones: the white keys of the keyboard.
            let events = d.player.set(scale.saturating_sub(1), key, octave - MID_OCTAVE);
            d.deliver(events);
        }
    }

    fn scale_changed(&mut self) -> Option<(u8, i32)> {
        let (now, (scale, key, octave)) = (self.tuning(), self.kept?);
        self.kept = Some((scale, now.0, now.1));
        (now != (key, octave)).then_some(now)
    }

    fn set_arp_style(&mut self, style: ArpStyle, tempo: f32) {
        if self.kept_style != Some((style, tempo)) {
            self.kept_style = Some((style, tempo));
            lock(&self.desk).player.set_arp_style(style, tempo);
        }
    }

    fn set_sound(&mut self, sound: &Sound) {
        let now = Some((*sound, Bank::global().get(sound.instrument()).is_some()));
        if self.kept_sound != now {
            self.kept_sound = now;
            // Too long for a frame, and a knob that turns asks at each: one thread, the last sound asked wins.
            if lock(&self.desk).weigh.replace(Some(*sound)).is_none() {
                let desk = self.desk.clone();
                std::thread::spawn(move || {
                    let next = || lock(&desk).next_sound();
                    while let Some(sound) = next() {
                        let levels = pad::walk_levels(&sound); // not while the pad waits
                        lock(&desk).player.set_walk_levels(levels);
                    }
                });
            }
        }
    }

    fn arp_changed(&mut self) -> Option<ArpStyle> {
        let (now, kept) = (lock(&self.desk).player.arp_style(), self.kept_style.as_mut()?);
        (std::mem::replace(&mut kept.0, now) != now).then_some(now)
    }


    fn arp_column(&self) -> Option<u8> {
        lock(&self.desk).player.column()
    }

    /// How many times the thread has looked at the pad.
    #[cfg(test)]
    fn level(&self) -> Option<f32> {
        self.run.as_ref().map(|_| self.fake.lock().unwrap().looks as f32)
    }

    #[cfg(test)]
    fn fake_pad(&mut self, pad: Option<Pad>, front: bool) {
        let mut f = self.fake.lock().unwrap();
        (f.pad, f.away, f.tap) = (pad, !front, None);
    }

    #[cfg(test)]
    fn fake_tap(&mut self, buttons: u16, looks: usize) {
        let mut f = self.fake.lock().unwrap();
        (f.pad, f.tap) = (Some(Pad { buttons, ..Pad::default() }), Some(looks));
    }

    /// The controller (a 24 px SVG path, scaled to 20 px) with two dots.
    fn icon(&self, p: &Painter, c: Pos2, color: Color32) {
        let (k, o) = (20.0 / 24.0, vec2(12.0, 12.75));
        let at = |x: f32, y: f32| c + (vec2(x, y) - o) * k;
        // An SVG arc "A r r 0 0 1" from `a` to `b` (clockwise on screen), as points; the dot-free end `b` is added by the caller.
        let arc = |out: &mut Vec<Pos2>, a: (f32, f32), b: (f32, f32), r: f32| {
            let (mid, d) = (((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0), ((b.0 - a.0).hypot(b.1 - a.1)));
            let h = (r * r - d * d / 4.0).max(0.0).sqrt();
            let n = ((b.1 - a.1) / d, -(b.0 - a.0) / d);
            for sign in [1.0f32, -1.0] {
                let m = (mid.0 + n.0 * h * sign, mid.1 + n.1 * h * sign);
                let (a0, a1) = ((a.1 - m.1).atan2(a.0 - m.0), (b.1 - m.1).atan2(b.0 - m.0));
                let delta = (a1 - a0).rem_euclid(std::f32::consts::TAU);
                if delta < std::f32::consts::PI {
                    out.extend((0..=8).map(|i| at(m.0 + r * (a0 + delta * i as f32 / 8.0).cos(), m.1 + r * (a0 + delta * i as f32 / 8.0).sin())));
                    return;
                }
            }
        };
        let mut pts = Vec::new();
        arc(&mut pts, (17.0, 7.0), (21.9, 13.0), 5.0);
        arc(&mut pts, (21.3, 16.0), (16.0, 17.3), 3.0);
        pts.extend([at(14.5, 15.0), at(9.5, 15.0)]);
        arc(&mut pts, (8.0, 17.3), (2.7, 16.0), 3.0);
        arc(&mut pts, (2.1, 13.0), (7.0, 7.0), 5.0);
        p.add(Shape::closed_line(pts, Stroke::new(1.4, color)));
        for x in [7.5, 16.5] {
            p.circle_filled(at(x, 11.5), 1.2, color);
        }
    }

    fn view(&mut self, ui: &mut Ui, rect: Rect) -> Vec<NoteEvent> {
        let (centre, col) = super::columns(ui, rect);
        let octave = self.tuning().1;
        let can = |by: i32| (octave - MID_OCTAVE + by).abs() <= OCTAVES;
        let by = super::octave_group(ui, col, octave, (can(-1), can(1)));
        // Only when chosen here: the pad's own thread may have moved it since it was read.
        if by != 0 {
            let mut d = lock(&self.desk);
            let (scale, key, octave) = d.player.tuning();
            let events = d.player.set(scale, key, octave + by);
            d.deliver(events);
        }

        let look = lock(&self.desk).look();
        let mouse = draw(ui, centre, &look, self.recording, &mut self.glow);
        let mut d = lock(&self.desk);
        // The panel, drawn before this view, has the settings of X: one more frame when they changed in between.
        if (d.drawn.pad.buttons, d.drawn.style) != (look.pad.buttons, look.style) {
            ui.ctx().request_repaint();
        }
        d.drawn = look;
        if d.point(mouse) {
            drop(d);
            self.run.iter().for_each(Run::wake);
            // The app reads its presses before it draws; and a click as short as a frame is let go in the next one.
            ui.ctx().request_repaint();
        }
        Vec::new()
    }
}

/// Sizes at full scale: a ring's petals from IN to OUT (one that sounds is longer) and half their angles there (even gaps), the stick's
/// way around the ring's middle, the way from the middle of the view to a ring, to the cross and the face circles and to a trigger bar.
const IN: f32 = 27.0;
const OUT: f32 = 68.0;
const LONGER: f32 = 6.0;
const HALF: [f32; 2] = [17.25, 19.7];
const WAY: f32 = 18.0;
/// The cap of a locked stick; pressed with the mouse in the middle of the ring, a stick is clicked.
const CAP: f32 = 9.0;
const RING_X: f32 = 222.0;
const PADS_X: f32 = 84.0;
const FACE: f32 = 35.0;
const FACE_R: f32 = 15.0;
const BAR_X: f32 = 320.0;
const BAR: egui::Vec2 = vec2(9.0, 104.0);
const PILL: egui::Vec2 = vec2(36.0, 20.0);
/// The middle of a pill, of a bar, and of the play and record buttons, from the middle of the view.
const PILL_Y: f32 = -72.0;
const BAR_Y: f32 = 2.0;
const APP_AT: egui::Vec2 = vec2(15.0, -60.0);
const APP_R: f32 = 11.0;
/// How far (degrees) the melody's petals lean at full press.
const LEAN: f32 = 10.0;

/// Of each petal of the two rings: when it was last lit or aimed at (s), its colour and its length then. It fades from there.
type Glow = [[(f64, Color32, f32); PLACES as usize]; 2];
const FADE: f64 = 0.1;

/// The outline of petal `i` turned by `lean` degrees.
fn petal(o: Pos2, i: u8, lean: f32, out: f32, k: f32) -> Vec<Pos2> {
    let mid = place_angle(i) + lean;
    let arc = |r: f32, half: f32| (0..=8).map(move |n| o + r * k * egui::Vec2::angled((mid + half * (n as f32 / 4.0 - 1.0)).to_radians()));
    arc(IN, HALF[0]).rev().chain(arc(out, HALF[1])).collect()
}

/// LB over its trigger bar, chords, D-pad, face circles, melody, RB over its bar, play and record in the middle: a mirror around the middle of
/// `area`. Returns what the mouse presses.
fn draw(ui: &Ui, area: Rect, look: &Look, recording: bool, glow: &mut Glow) -> Pad {
    // Everything shrinks with the width; the group never spreads out.
    let k = ((area.width() * 0.5 - (area.width() * 0.04).min(12.0)) / (BAR_X + PILL.x / 2.0)).min((area.height() * 0.5 - 4.0) / (PILL.y / 2.0 - PILL_Y)).clamp(0.1, 1.0);
    let c = Pos2::new(super::under_arrow(ui, area, (2.0 * BAR_X + PILL.x) * k), area.center().y);
    let (p, lit) = (ui.painter(), accent(ui));
    // Opaque, for shapes that lie on each other.
    let dim = |c: Color32| if look.connected { c } else { HEADER_BG.lerp_to_gamma(c, 0.5) };
    let down = |button: u16| look.pad.buttons & button != 0;
    let line = |o: Pos2, points: &[(f32, f32)], ink: Color32| {
        p.add(Shape::line(points.iter().map(|at| o + vec2(at.0, at.1) * k).collect(), Stroke::new(2.0 * k, ink)));
    };
    let curve = |o: Pos2, points: [(f32, f32); 4], ink: Color32| {
        p.add(egui::epaint::CubicBezierShape::from_points_stroke(points.map(|at| o + vec2(at.0, at.1) * k), false, Color32::TRANSPARENT, Stroke::new(2.0 * k, ink)));
    };
    let mut mouse = Pad::default();
    let pressed = |id: &str, r: Rect| {
        let resp = ui.interact(r, ui.make_persistent_id(("pad", id)), Sense::click_and_drag());
        // Down, or down and up again since the last frame.
        resp.interact_pointer_pos().filter(|_| resp.is_pointer_button_down_on() || resp.clicked() && ui.input(|i| i.pointer.any_pressed()))
    };

    for (side, id, value, pill, button, on) in [(-1.0, "lt", look.pad.lt, "lb", pad::LB, look.sharp.is_some()), (1.0, "rt", look.pad.rt, "rb", pad::RB, look.soft)] {
        let o = c + vec2(side * BAR_X * k, 0.0);
        let r = Rect::from_center_size(o + vec2(0.0, BAR_Y * k), BAR * k);
        p.rect_filled(r, 4.0 * k, dim(BUTTON));
        if value > 0.01 {
            p.rect_filled(r.with_min_y(r.bottom() - r.height() * value.min(1.0)), 4.0 * k, lit);
        }
        let bend = if side < 0.0 { [(-8.0, 66.0), (0.0, 66.0), (2.0, 70.0), (8.0, 78.0)] } else { [(-8.0, 78.0), (-2.0, 70.0), (0.0, 66.0), (8.0, 66.0)] };
        curve(o, bend, dim(TEXT));
        if let Some(pos) = pressed(id, r.expand2(vec2(10.0, 4.0) * k)) {
            // The height of the press is the pressure.
            *(if side < 0.0 { &mut mouse.lt } else { &mut mouse.rt }) = ((r.bottom() - pos.y) / r.height()).clamp(0.0, 1.0);
        }
        let (o, ink) = (o + vec2(0.0, PILL_Y * k), if on { PAGE } else { dim(TEXT) });
        let r = Rect::from_center_size(o, PILL * k);
        p.rect_filled(r, PILL.y / 2.0 * k, if on { lit } else { dim(BUTTON) });
        // Sharp is a step up and down, soft the same way as one round hill.
        if side < 0.0 {
            line(o, &[(-9.0, 4.0), (-3.0, 4.0), (-3.0, -4.0), (3.0, -4.0), (3.0, 4.0), (9.0, 4.0)], ink);
        } else {
            curve(o, [(-10.0, 4.0), (-4.0, 4.0), (-5.0, -4.0), (0.0, -4.0)], ink);
            curve(o, [(0.0, -4.0), (5.0, -4.0), (4.0, 4.0), (10.0, 4.0)], ink);
        }
        if pressed(pill, r).is_some() {
            mouse.buttons |= button;
        }
    }

    // The cross: octave up and down, Key left and right.
    let o = c - vec2(PADS_X * k, 0.0);
    for size in [vec2(28.0, 100.0), vec2(100.0, 28.0)] {
        p.rect_filled(Rect::from_center_size(o, size * k), 4.0 * k, dim(BUTTON));
    }
    for (id, button, dir) in [("up", pad::UP, vec2(0.0, -1.0)), ("down", pad::DOWN, vec2(0.0, 1.0)), ("left", pad::LEFT, vec2(-1.0, 0.0)), ("right", pad::RIGHT, vec2(1.0, 0.0))] {
        let o = o + dir * 32.0 * k;
        let ink = if down(button) { PAGE } else { dim(TEXT) };
        let r = Rect::from_center_size(o, egui::Vec2::splat(28.0 * k));
        if down(button) {
            p.rect_filled(r, 4.0 * k, lit);
        }
        match button {
            // A flat and a sharp.
            pad::LEFT => {
                line(o, &[(-3.0, -8.0), (-3.0, 6.0)], ink);
                curve(o, [(-3.0, -0.5), (5.0, -4.0), (5.0, 2.0), (-3.0, 6.0)], ink);
            }
            pad::RIGHT => {
                for x in [-2.0, 2.0] {
                    line(o, &[(x, 7.5 - x / 2.0), (x, -7.5 - x / 2.0)], ink);
                    line(o, &[(-5.0, x * 1.4 + 1.2), (5.0, x * 1.4 - 1.2)], ink);
                }
            }
            _ => {
                line(o, &[(-5.0, 0.0), (5.0, 0.0)], ink);
                if button == pad::UP {
                    line(o, &[(0.0, -5.0), (0.0, 5.0)], ink);
                }
            }
        }
        if pressed(id, r).is_some() {
            mouse.buttons |= button;
        }
    }

    for (id, button, side) in [("view", pad::VIEW, -1.0), ("menu", pad::MENU, 1.0)] {
        let o = c + vec2(side * APP_AT.x, APP_AT.y) * k;
        let on = if button == pad::MENU { recording } else { down(button) };
        let disc = if !on { dim(BUTTON) } else if button == pad::MENU { REC } else { lit };
        p.circle_filled(o, APP_R * k, disc);
        if button == pad::MENU {
            p.circle_filled(o, 4.0 * k, if on { PAGE } else { dim(REC) });
        } else {
            let ink = if on { PAGE } else { dim(TEXT) };
            line(o, &[(-4.0, -4.5), (-4.0, 4.5)], ink);
            p.add(Shape::convex_polygon([(-1.0, -4.5), (5.0, 0.0), (-1.0, 4.5)].map(|at| o + vec2(at.0, at.1) * k).into(), ink, Stroke::NONE));
        }
        if pressed(id, Rect::from_center_size(o, egui::Vec2::splat(2.0 * APP_R * k))).is_some() {
            mouse.buttons |= button;
        }
    }

    let (now, mut moving) = (ui.input(|i| i.time), false);
    let ((chord, melody), [left, right]) = (look.loud, look.sharp.unwrap_or_default());
    for (side, id, at, snap, on, kept, locked, loud, click) in [
        (-1.0, "chords", look.pad.left, left, look.lit.0.map_or(0, |i| 1 << i), look.kept[0], look.locked[0], chord, pad::L3),
        (1.0, "melody", look.pad.right, right, look.lit.1, look.kept[1], look.locked[1], melody, pad::R3),
    ] {
        let o = c + vec2(side * RING_X * k, 0.0);
        let r = at.0.hypot(at.1);
        // Where a slow push is going.
        let aim = (r > TOUCH).then(|| place_of(at));
        let has = |m: u8, i: u8| m & 1 << i != 0;
        let fill = |points: Vec<Pos2>, color: Color32| p.add(Shape::convex_polygon(points, color, Stroke::NONE));
        // The dot is drawn at the screen's rate as long as the stick is out.
        moving |= r >= OFF;
        let (ink, long) = if kept { (PAGE.lerp_to_gamma(lit, 0.17), OUT) } else { (lit, OUT + 1.0 + (LONGER - 1.0) * loud) };
        for (i, was) in (0..PLACES).zip(&mut glow[(side > 0.0) as usize]) {
            if has(on, i) {
                *was = (now, ink, long); // drawn below, over the others
                continue;
            }
            if aim == Some(i) {
                *was = (now, RAIL_FILL, OUT);
            }
            let left = (1.0 - (now - was.0) / FADE).clamp(0.0, 1.0) as f32;
            moving |= left > 0.0 && aim != Some(i);
            fill(petal(o, i, 0.0, OUT + (was.2 - OUT) * left, k), dim(BUTTON).lerp_to_gamma(was.1, left));
        }
        // LT and RT: the note leans toward the place below or above.
        let lean = if side > 0.0 { look.bent * LEAN } else { 0.0 };
        let sounding: Vec<_> = (0..PLACES).filter(|i| has(on, *i)).map(|i| petal(o, i, lean, long, k)).collect();
        for points in &sounding {
            fill(points.clone(), ink);
        }
        // The petals are filled as if their inner side was straight: this rounds it.
        p.circle_filled(o, IN * k, HEADER_BG);
        if kept {
            sounding.into_iter().for_each(|points| { p.add(Shape::closed_line(points, Stroke::new(1.5, lit))); });
        }
        let point = snap.map_or(vec2(at.0, at.1) / r.max(1.0), |i| egui::Vec2::angled(place_angle(i).to_radians()));
        let cap = o + point * WAY * k;
        if locked {
            // A closed ring, and a padlock on the stick.
            p.circle_stroke(o, (IN - 1.0) * k, Stroke::new(2.0 * k, lit));
            p.circle_filled(cap, CAP * k, lit);
            p.rect_filled(Rect::from_center_size(cap + vec2(0.0, 2.0) * k, vec2(8.0, 5.5) * k), 1.0 * k, PAGE);
            p.add(egui::epaint::CubicBezierShape::from_points_stroke([(-2.5, 0.0), (-2.5, -6.0), (2.5, -6.0), (2.5, 0.0)].map(|at| cap + vec2(at.0, at.1) * k), false, Color32::TRANSPARENT, Stroke::new(1.5 * k, PAGE)));
        } else {
            p.circle_filled(cap, 5.0 * k, dim(TEXT));
        }
        if let Some(pos) = pressed(id, Rect::from_center_size(o, egui::Vec2::splat(2.0 * (OUT + LONGER) * k))) {
            if ui.input(|i| i.pointer.press_origin()).is_some_and(|from| from.distance(o) < CAP * k) {
                mouse.buttons |= click;
                continue;
            }
            // Anywhere on a petal is a full push.
            let v = (pos - o) / (IN * 2.0 * k);
            let v = v / v.length().max(1.0);
            *(if side < 0.0 { &mut mouse.left } else { &mut mouse.right }) = (v.x, v.y);
        }
    }

    for (id, button, dir) in [("a", pad::A, vec2(0.0, 1.0)), ("b", pad::B, vec2(1.0, 0.0)), ("x", pad::X, vec2(-1.0, 0.0)), ("y", pad::Y, vec2(0.0, -1.0))] {
        let (o, on) = (c + (vec2(PADS_X, 0.0) + dir * FACE) * k, down(button));
        let ink = if on { PAGE } else { dim(TEXT) };
        p.circle_filled(o, FACE_R * k, if on { lit } else { dim(BUTTON) });
        match button {
            pad::A => {
                // The bass: one slow, wide wave, a period and a half, with round ends.
                let wave: Vec<_> = (0..=36).map(|i| i as f32 / 36.0).map(|x| o + vec2(-9.0 + 18.0 * x, -6.5 * (x * 1.5 * std::f32::consts::TAU).sin()) * k).collect();
                [wave[0], wave[36]].iter().for_each(|at| _ = p.circle_filled(*at, 1.25 * k, ink));
                p.add(Shape::line(wave, Stroke::new(2.5 * k, ink)));
            }
            pad::B => {
                // An answer: it turns around and comes back.
                line(o, &[(-2.0, -7.0), (-7.0, -2.0), (-2.0, 3.0)], ink);
                curve(o, [(-7.0, -2.0), (3.0, -2.0), (7.0, 0.0), (7.0, 6.5)], ink);
            }
            pad::X => {
                // The dot the cascade is at stands out.
                let now = look.run.map(|i| (i as usize * 3 + 2) / 5);
                for i in 0..4 {
                    p.circle_filled(o + vec2(-6.0 + 4.0 * i as f32, 5.0 - 3.5 * i as f32) * k, if now == Some(i) { 2.9 } else { 1.9 } * k, ink);
                }
            }
            _ => {
                line(o, &[(-7.0, -5.0), (-3.0, -5.0)], ink);
                curve(o, [(-3.0, -5.0), (2.0, -5.0), (3.0, 0.0), (4.0, 6.0)], ink);
                line(o, &[(0.5, 3.0), (4.0, 6.5), (7.0, 2.5)], ink);
            }
        }
        if pressed(id, Rect::from_center_size(o, egui::Vec2::splat(2.0 * FACE_R * k + 4.0))).is_some() {
            mouse.buttons |= button;
        }
    }
    if moving {
        ui.ctx().request_repaint();
    }
    mouse
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        core::instrument::{params::index, Sound},
        gui::live::Live,
    };

    #[test]
    fn the_last_sound_asked_is_the_one_worked_out() {
        let mut d = Desk::default();
        let first = |v: f32| {
            let mut s = Sound::default();
            s.0[0] = v;
            s
        };
        d.weigh = Some(Some(first(0.1)));
        assert_eq!(d.next_sound(), Some(first(0.1)));
        assert_eq!(d.weigh.replace(Some(first(0.2))), Some(None), "one is at work: no other thread");
        d.weigh = Some(Some(first(0.3)));
        assert_eq!((d.next_sound(), d.next_sound(), d.weigh), (Some(first(0.3)), None, None), "then it stops");
    }

    #[test]
    fn a_pad_at_rest_is_not_drawn_again_and_a_move_is() {
        let a = Look { connected: true, ..Default::default() };
        let with = |f: fn(&mut Look)| {
            let mut b = a;
            f(&mut b);
            a.moved(&b)
        };
        assert!(!with(|l| l.pad.left = (0.008, -0.01)), "the noise of a stick at rest");
        assert!(with(|l| l.pad.left.0 = 0.05) && with(|l| l.pad.rt = 0.05) && with(|l| l.soft = true) && with(|l| l.locked[1] = true) && with(|l| l.sharp = Some([None, Some(2)])) && with(|l| l.pad.buttons = pad::A) && with(|l| l.lit.1 = 4) && with(|l| l.connected = false) && with(|l| l.tuning.1 = 3) && with(|l| l.style.length = 90));
    }

    /// The drawn buttons with the mouse, in the two cases where the pad's thread sees nothing of the click: it is asleep behind another window
    /// (the click brings Micus in front), or the click starts and ends between two of its looks.
    #[test]
    fn a_click_on_the_drawn_pad_is_never_lost() {
        let click = |buttons: u16| Pad { buttons, ..Pad::default() };
        for real in [None, Some(Pad::default())] {
            let mut d = Desk::default();
            d.release(); // another track was selected: the next look counts no button as pressed
            assert!(d.point(click(pad::VIEW)));
            d.step(real, 0.0);
            assert_eq!(std::mem::take(&mut d.presses), pad::VIEW, "held at the first look");
            assert!(!d.point(click(pad::VIEW)) && d.point(Pad::default()));
            d.step(real, 4.0);
            assert_eq!(std::mem::take(&mut d.presses), 0, "once a click");
            for button in [pad::MENU, pad::VIEW] {
                d.point(click(button));
                d.point(Pad::default());
                assert_eq!(std::mem::take(&mut d.presses), button, "no look at all");
            }
            d.point(click(pad::X));
            d.point(Pad::default());
            d.step(real, 8.0);
            assert!(d.look().pad.buttons & pad::X != 0, "a button of the player: X is on");
        }
    }

    /// Behind another window a lock goes on and the fingers are off; back in front, what is still down counts once it was let go.
    #[test]
    fn another_window_takes_the_fingers_off_and_leaves_what_is_locked() {
        let (mut d, mut t) = (Desk::default(), 0.0);
        let mut look = |d: &mut Desk, seen: Option<Pad>, ms: u32| (0..ms / 4).for_each(|_| {
            t += 4.0;
            let real = match seen {
                Some(p) => d.fresh(p),
                None => d.leave(),
            };
            d.step(Some(real), t);
        });
        let up = Pad { left: (0.0, -1.0), ..Pad::default() };
        look(&mut d, Some(Pad::default()), 40);
        look(&mut d, Some(up), 100);
        assert!(!d.player.at_rest(), "a chord");
        look(&mut d, None, 400);
        assert!(d.player.at_rest(), "the thumb is off");
        look(&mut d, Some(up), 100);
        assert!(d.player.at_rest(), "back with the thumb out: silent");
        look(&mut d, Some(Pad::default()), 40);
        look(&mut d, Some(up), 100);
        look(&mut d, Some(Pad { buttons: pad::L3, ..up }), 40);
        assert!(d.player.locked()[0]);
        let on = d.player.held();
        look(&mut d, None, 1000);
        assert!(d.player.locked()[0] && !on.is_empty() && d.player.held() == on, "locked, it goes on");
        d.presses = 0;
        look(&mut d, Some(Pad { buttons: pad::L3 | pad::VIEW, ..up }), 100);
        assert!(d.player.locked()[0] && d.player.held() == on && d.presses == 0, "a button still down is no new press");
        look(&mut d, Some(Pad::default()), 40);
        look(&mut d, Some(Pad { buttons: pad::L3 | pad::VIEW, ..Pad::default() }), 40);
        look(&mut d, Some(Pad::default()), 400);
        assert!(d.player.at_rest() && d.presses == pad::VIEW, "let go and pressed again they count");
    }

    #[test]
    fn a_pad_at_rest_asks_for_no_frame_and_a_note_buzzes() {
        let ctx = egui::Context::default();
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = asked.clone();
        ctx.set_request_repaint_callback(move |_| { n.fetch_add(1, Relaxed); });
        let mut g = Gamepad::new();
        g.fake_pad(Some(Pad::default()), true);
        g.activate(true, &Env { ctx: &ctx, device: None }).unwrap();
        // egui passes one request on per frame: a few frames answer those of the start.
        let frames = |ms| (0..ms / 20).for_each(|_| {
            std::thread::sleep(Duration::from_millis(20));
            ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
        });
        // Until the pad's thread has looked at it `n` times more.
        let looks = |g: &Gamepad, n: f32| {
            let from = g.level().unwrap_or(0.0);
            (0..3000).take_while(|_| g.level().unwrap_or(0.0) - from < n).for_each(|_| frames(20));
            assert!(g.level().unwrap_or(0.0) - from >= n, "the pad's thread is stuck");
        };
        looks(&g, 40.0);
        frames(100);
        let before = asked.load(Relaxed);
        looks(&g, 40.0);
        assert_eq!((asked.load(Relaxed) - before, g.fake.lock().unwrap().buzzes), (0, 0));
        g.fake_pad(Some(Pad { left: (0.0, 1.0), ..Pad::default() }), true);
        let end = Instant::now() + Duration::from_secs(5);
        while g.fake.lock().unwrap().buzzes == 0 && Instant::now() < end {
            frames(20);
        }
        frames(100);
        assert!(asked.load(Relaxed) > before);
        assert_eq!(g.fake.lock().unwrap().buzzes, 1);
        g.activate(false, &Env { ctx: &ctx, device: None }).unwrap();
    }

    #[test]
    fn several_pads_play_as_one() {
        let (rest, up, side) = ((0.0, 0.0), (0.0, -1.0), (1.0, 0.0));
        let left = |at| Pad { left: at, ..Pad::default() };
        let pads = |a, b| [a, b, Pad::default(), Pad::default()];
        // One stick each, buttons and triggers together.
        let both = Merge::default().pad(pads(Pad { left: up, lt: 0.3, buttons: pad::A, ..Pad::default() }, Pad { right: side, lt: 0.8, buttons: pad::B, ..Pad::default() }));
        assert_eq!(both, Pad { left: up, right: side, lt: 0.8, rt: 0.0, buttons: pad::A | pad::B });
        // The same stick: the first keeps it, the other takes it once the first is back, a moment later.
        let mut m = Merge::default();
        assert_eq!(m.pad(pads(left(rest), left(side))).left, side);
        assert_eq!(m.pad(pads(left(up), left(side))).left, side);
        let back: Vec<_> = (0..=MIRROR).map(|_| m.pad(pads(left(up), left(rest))).left).collect();
        assert!(back[..MIRROR as usize].iter().all(|at| *at == rest), "the other one waits");
        assert_eq!(back[MIRROR as usize], up);
        // Unplugged while pushed (its slot reads as at rest): stick and buttons are free.
        let mut m = Merge::default();
        m.pad(pads(Pad { left: up, buttons: pad::A, ..Pad::default() }, left(side)));
        assert_eq!(m.pad(pads(Pad::default(), left(side))), left(rest));
        (1..MIRROR).for_each(|_| _ = m.pad(pads(Pad::default(), left(side))));
        assert_eq!(m.pad(pads(Pad::default(), left(side))), left(side));
        // A mirror in the slot before, one look late: what comes out is what the real one does, one push and one release a time.
        let mut m = Merge::default();
        let real = [rest, up, up, rest, rest, up, rest, rest];
        let out: Vec<_> = (1..real.len()).map(|i| m.pad(pads(left(real[i - 1]), left(real[i]))).left).collect();
        assert_eq!(out, real[1..]);
        // A stick that rests off centre shows, as alone, and does not hold.
        let (mut m, drift) = (Merge::default(), (0.2, 0.0));
        assert_eq!(m.pad(pads(left(drift), left(rest))).left, drift);
        assert_eq!(m.pad(pads(left(drift), left(up))).left, up);
    }

    /// `cargo test real_pad -- --ignored --nocapture`: what Windows says of each slot, what asking it costs, and the pads together.
    #[cfg(windows)]
    #[test]
    #[ignore = "reads the real gamepad"]
    fn real_pad() {
        for slot in 0..4 {
            let t = Instant::now();
            let pad = (0..100).map(|_| xinput::state(slot)).fold(None, |_, p| p);
            println!("slot {slot}: {pad:?}, {:?} a look", t.elapsed() / 100);
        }
        let mut x = XInput::default();
        for _ in 0..3 {
            let t = Instant::now();
            let seen = x.read();
            println!("{} in {:?}", match seen { Seen::Gone => "no pad", Seen::Away => "a pad, Micus not in front", Seen::Pad(_) => "a pad" }, t.elapsed());
            x.looked = None;
        }
    }

    /// `cargo test pad_delay -- --ignored --nocapture`: from the stick (a fake pad) to the synth on the real output, silent.
    #[test]
    #[ignore = "opens the real output device"]
    fn pad_delay() {
        let ctx = egui::Context::default();
        let mut live = Live::new(ctx.clone(), None);
        live.tick(true);
        let mut mute = Sound::default();
        mute.set(index("volume"), 0.0);
        live.set_sound(mute, crate::gui::live::Turn::Track);
        let mut g = Gamepad::new();
        g.connect(live.voice_tx());
        g.fake_pad(Some(Pad::default()), true);
        g.activate(true, &Env { ctx: &ctx, device: None }).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let (mut sent, mut heard) = (Vec::new(), Vec::new());
        for i in 0..60 {
            lat::stamp(lat::Mark::Opened);
            g.fake_pad(Some(Pad { right: (0.0, 1.0), ..Pad::default() }), true);
            std::thread::sleep(Duration::from_millis(80));
            let ms = |m| (lat::read(m) as f64 - lat::read(lat::Mark::Opened) as f64) / 1e6;
            sent.push(ms(lat::Mark::Sent));
            heard.push(ms(lat::Mark::Heard));
            g.fake_pad(Some(Pad::default()), true);
            std::thread::sleep(Duration::from_millis(80 + i % 7));
        }
        for (what, v) in [("stick to the synth's ring", &mut sent), ("stick to the synth", &mut heard)] {
            v.sort_by(f64::total_cmp);
            println!("{what}: median {:.1} ms (min {:.1}, max {:.1})", v[30], v[0], v[59]);
            assert!(v[0] >= 0.0);
        }
        println!("output device buffer: {:.1} ms", lat::read(lat::Mark::DeviceOut) as f64 / 1e6);
        g.activate(false, &Env { ctx: &ctx, device: None }).unwrap();
    }
}

/// The pad of the tests, and the buzzes it was given.
#[cfg(test)]
#[derive(Default)]
struct Fake {
    pad: Option<Pad>,
    away: bool,
    /// Looks left before the buttons are let go.
    tap: Option<usize>,
    looks: usize,
    buzzes: usize,
}

#[cfg(test)]
impl Source for Arc<Mutex<Fake>> {
    fn read(&mut self) -> Seen {
        let mut f = self.lock().unwrap();
        f.looks += 1;
        f.tap = f.tap.and_then(|n| n.checked_sub(1));
        if f.tap == Some(0) {
            f.pad = Some(Pad::default());
        }
        if f.away { Seen::Away } else { f.pad.map_or(Seen::Gone, Seen::Pad) }
    }

    fn buzz(&mut self, _strength: f32, _ms: u64) {
        self.lock().unwrap().buzzes += 1;
    }
}

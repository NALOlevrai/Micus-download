//! The mouse: twelve strings to strum with the right button or run through with the wheel, a melody on the left one, one of its notes pinned with the middle one
//! (`core::instrument::mouse` has the play logic). egui hands a move over once a frame, too coarse for a strum: a thread reads the
//! mouse about every 4 ms and puts the notes straight into the synth's ring, for the presses egui says began on the strings.

use super::{
    gamepad::{Run, AWAY, MID_OCTAVE, PLAYED_MAX, TICK},
    Env, Input,
};
use crate::{
    core::instrument::{
        mouse::{self, nearest, Player, NOTES, OCTAVES, PIN, SING, STRINGS, STRUM},
        NoteEvent,
    },
    gui::{lat, live::VoiceTx, monitor::Monitor, theme::*},
};
use eframe::egui::{self, epaint::QuadraticBezierShape, pos2, vec2, Color32, Painter, PointerButton, Pos2, Rect, Sense, Stroke, StrokeKind, Ui};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        Arc, Mutex, MutexGuard,
    },
    time::Instant,
};

/// The strings: as wide as this at most, as tall as this.
const FIELD_W: f32 = 490.0;
const FIELD_H: f32 = 108.0;
/// The pin is easier to hit than its ball by this much.
const PIN_GRAB: f32 = 6.0;
/// A plucked string is still after this (ms).
const STILL: f32 = 1600.0;

/// Where the mouse is, in pixels of the window's client area, and the buttons held. `None`: Micus is not the window in front (a file
/// dialog of its own counts as another window).
trait Source: Send {
    fn read(&mut self) -> Option<(Pos2, u8)>;
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
struct Win;

#[cfg(windows)]
impl Source for Win {
    fn read(&mut self) -> Option<(Pos2, u8)> {
        use windows_sys::Win32::{
            Foundation::POINT,
            Graphics::Gdi::ScreenToClient,
            System::Threading::GetCurrentProcessId,
            UI::{
                Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON},
                WindowsAndMessaging::{GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindow, GetWindowThreadProcessId, GW_OWNER, SM_SWAPBUTTON},
            },
        };
        let (mut pid, mut p) = (0, POINT::default());
        // SAFETY: plain lookups into locals; every one of them only fails on a window that is gone.
        unsafe {
            let w = GetForegroundWindow();
            GetWindowThreadProcessId(w, &mut pid);
            if pid != GetCurrentProcessId() || !GetWindow(w, GW_OWNER).is_null() || GetCursorPos(&mut p) == 0 || ScreenToClient(w, &mut p) == 0 {
                return None;
            }
            // The keys are the hardware's buttons: a left-handed mouse has them the other way round.
            let (left, right) = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { (VK_RBUTTON, VK_LBUTTON) } else { (VK_LBUTTON, VK_RBUTTON) };
            // The low bit: pressed since the last look. A tap shorter than a tick (touchpad, remote desktop) is up again by now.
            let down = |key: u16| { let s = GetAsyncKeyState(key as i32); s < 0 || s & 1 != 0 };
            let buttons = [(left, SING), (right, STRUM), (VK_MBUTTON, PIN)].into_iter().filter(|b| down(b.0)).fold(0, |m, b| m | b.1);
            Some((pos2(p.x as f32, p.y as f32), buttons))
        }
    }
}

/// The melody's ball and the pin's at this height, 0..1: their radius.
fn ball(y: f32) -> f32 {
    7.0 + 5.0 * (1.0 - y)
}

/// The middle of a melody place.
fn place(i: usize) -> f32 {
    (i as f32 + 0.5) / NOTES as f32
}

/// What the view draws; the thread asks for a frame when it changes.
#[derive(Clone, Copy, PartialEq)]
struct Look {
    /// The pin's place and height, and whether a middle click now takes it away.
    pin: Option<(usize, f32, bool)>,
    /// While the melody sounds: its place, and the mouse over the strings.
    note: Option<(usize, f32, f32)>,
    /// When each string was plucked (ms of the desk's clock) and how hard.
    struck: [(f64, f32); STRINGS],
    playing: u8,
}

/// What the thread and the window share.
struct Desk {
    player: Player,
    start: Instant,
    /// Pixels in a point; the strings, and all around them where a press plays, in points.
    scale: f32,
    field: Rect,
    area: Rect,
    /// Nothing is over the strings, and the pointer is there: a press can play before egui's next frame has it.
    open: bool,
    /// The buttons that play: they went down on the strings.
    mine: u8,
    /// The buttons egui saw go down on the strings, for the next look.
    asked: u8,
    /// The buttons at the last look (`None`: none counts as pressed yet).
    was: Option<u8>,
    at: (f32, f32),
    wheel: f32,
    sink: Option<VoiceTx>,
    /// Events already in the synth's ring, with their time: the app records them in a take.
    played: Vec<(Instant, NoteEvent)>,
    drawn: Option<Look>,
}

impl Desk {
    fn deliver(&mut self, events: Vec<NoteEvent>) {
        if events.is_empty() {
            return;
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
        (self.mine, self.asked, self.was, self.wheel) = (0, 0, None, 0.0);
        let mut events = self.player.release_all();
        // Said last in the ring of the notes: the window's own ring is read first, a note still waiting here would leave the hold on.
        events.push(NoteEvent::Hold(false));
        self.deliver(events);
    }

    /// Anywhere across its place: the ball stands in the middle, a second click without a move has to take it away.
    fn on_pin(&self) -> bool {
        self.player.pin().is_some_and(|(n, y)| {
            let aside = if nearest(self.at.0.clamp(0.0, 1.0), NOTES) == n { 0.0 } else { self.at.0 - place(n) };
            (vec2(aside, self.at.1 - y) * self.field.size()).length() <= ball(y) + PIN_GRAB
        })
    }

    /// One look at the mouse.
    fn step(&mut self, at: Pos2, buttons: u8) {
        if !self.field.is_positive() {
            return; // not drawn yet: a place on it would be NaN, and the player's speed for good
        }
        let p = at / self.scale;
        let fresh = buttons & !self.was.unwrap_or(buttons);
        // With a button already playing, the others are for the strings too, wherever the pointer went.
        if self.mine != 0 || self.open && self.area.contains(p) {
            self.mine |= fresh;
        }
        self.mine = (self.mine | std::mem::take(&mut self.asked)) & buttons;
        self.was = Some(buttons);
        self.at = ((p.x - self.field.left()) / self.field.width(), (p.y - self.field.top()) / self.field.height());
        let m = mouse::Mouse { x: self.at.0, y: self.at.1, buttons: self.mine, wheel: std::mem::take(&mut self.wheel), on_pin: self.on_pin() };
        let events = self.player.step(&m, self.start.elapsed().as_secs_f64() * 1000.0);
        self.deliver(events);
    }

    fn look(&self) -> Look {
        let pin = self.player.pin().map(|(n, y)| (n, y, (self.open || self.mine != 0) && self.on_pin()));
        Look { pin, note: self.player.note().map(|n| (n, self.at.0.clamp(0.0, 1.0), self.at.1.clamp(0.0, 1.0))), struck: self.player.struck(), playing: self.mine }
    }
}

fn lock(desk: &Mutex<Desk>) -> MutexGuard<'_, Desk> {
    desk.lock().unwrap_or_else(|e| e.into_inner())
}

/// The thread: reads the mouse until `stop`.
fn play(desk: Arc<Mutex<Desk>>, mut source: impl Source, stop: Arc<AtomicBool>, ctx: egui::Context) {
    while !stop.load(Relaxed) {
        let seen = source.read();
        let mut d = lock(&desk);
        match seen {
            Some((at, buttons)) => d.step(at, buttons),
            // Another window came in front: every note ends.
            None if d.was.is_some() => d.release(),
            None => {}
        }
        let look = Some(d.look());
        let repaint = d.drawn != look;
        d.drawn = look;
        drop(d);
        if repaint {
            ctx.request_repaint();
        }
        std::thread::sleep(if seen.is_some() { TICK } else { AWAY });
    }
}

pub struct Mouse {
    desk: Arc<Mutex<Desk>>,
    run: Option<Run>,
    monitor: Option<Arc<Monitor>>,
    /// The scale and key of the song and the octave as last told, or as the app was last told (`None`: not yet).
    kept: Option<(u8, u8, i32)>,
    /// The melody's ball as drawn: it follows the hand a little late.
    ball: f32,
    /// The whole window was covered last frame (see `cover`).
    covered: bool,
    #[cfg(test)]
    fake: Arc<Mutex<Fake>>,
}

impl Mouse {
    pub fn new() -> Self {
        let desk = Desk { player: Player::default(), start: Instant::now(), scale: 1.0, field: Rect::NOTHING, area: Rect::NOTHING, open: false, mine: 0, asked: 0, was: None, at: (0.5, 0.5), wheel: 0.0, sink: None, played: Vec::new(), drawn: None };
        Mouse { desk: Arc::new(Mutex::new(desk)), run: None, monitor: None, kept: None, ball: 0.5, covered: false, #[cfg(test)] fake: Arc::default() }
    }

    fn octave(&self) -> i32 {
        lock(&self.desk).player.tuning().2 + MID_OCTAVE
    }

    fn tune(&self, scale: u8, key: u8, octave: i32) {
        let mut d = lock(&self.desk);
        let events = d.player.set(scale, key, octave - MID_OCTAVE);
        d.deliver(events);
    }

    /// What egui knows of the mouse: which presses began on the strings, and the wheel. `area`: where they do.
    fn listen(&mut self, ui: &Ui, area: Rect, field: Rect) {
        let ctx = ui.ctx();
        let over = ui.interact(area, ui.make_persistent_id(("pad", "strings")), Sense::click_and_drag()).contains_pointer();
        let menu = egui::Popup::is_any_open(ctx);
        let mut d = lock(&self.desk);
        (d.scale, d.field, d.area) = (ctx.pixels_per_point(), field, area);
        ui.input(|i| {
            for e in &i.events {
                match e {
                    egui::Event::PointerButton { pos, button, pressed: true, .. } => {
                        let bit = match button {
                            PointerButton::Primary => SING,
                            PointerButton::Secondary => STRUM,
                            PointerButton::Middle => PIN,
                            _ => continue,
                        };
                        if over || self.covered && area.contains(*pos) {
                            d.asked |= bit;
                        } else if d.mine & !bit == 0 {
                            d.mine = 0; // it was for what lies over the strings
                        }
                    }
                    egui::Event::MouseWheel { unit, delta, .. } if over || d.mine != 0 => {
                        d.wheel += delta.y / match unit {
                            egui::MouseWheelUnit::Line => 1.0,
                            egui::MouseWheelUnit::Point => 50.0,
                            egui::MouseWheelUnit::Page => 0.125,
                        };
                    }
                    _ => {}
                }
            }
        });
        // Under the cover the strings do not see the pointer: what was true when it went up stays.
        if !self.covered {
            d.open = over && !menu;
        }
        self.covered = d.mine != 0;
        drop(d);
        if self.covered {
            cover(ctx);
        }
    }
}

/// While the hand plays, the pointer may go anywhere in the window: nothing else gets its clicks and its wheel.
fn cover(ctx: &egui::Context) {
    let all = ctx.content_rect();
    egui::Area::new(egui::Id::unique("mouse-hand")).order(egui::Order::Foreground).fixed_pos(all.min).show(ctx, |ui| ui.allocate_exact_size(all.size(), Sense::click_and_drag()));
}

impl Input for Mouse {
    fn name(&self) -> &'static str {
        super::MOUSE
    }

    fn label(&self) -> &'static str {
        "Mouse"
    }

    fn octave_now(&mut self) -> (i32, (bool, bool)) {
        let octave = self.octave();
        let can = |by: i32| (octave - MID_OCTAVE + by).abs() <= OCTAVES;
        (octave, (can(-1), can(1)))
    }

    fn step_octave(&mut self, by: i32) {
        let octave = (self.octave() + by).clamp(MID_OCTAVE - OCTAVES, MID_OCTAVE + OCTAVES);
        let (scale, key, _) = lock(&self.desk).player.tuning();
        self.tune(scale, key, octave);
    }

    fn icon(&self, p: &Painter, c: Pos2, color: Color32) {
        let s = Stroke::new(1.4, color);
        p.rect_stroke(Rect::from_center_size(c, vec2(10.0, 16.0)), 5.0, s, StrokeKind::Inside);
        p.line_segment([c + vec2(0.0, -7.0), c + vec2(0.0, -2.0)], s);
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

    fn held(&mut self) -> Vec<NoteEvent> {
        let mut d = lock(&self.desk);
        d.played.clear(); // from before the take
        d.player.held()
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
        if !on {
            self.run = None;
            lock(&self.desk).open = false;
            self.covered = false;
        } else if self.run.is_none() {
            self.monitor.iter().for_each(|m| m.set_pad(true));
            #[cfg(test)]
            let source = self.fake.clone();
            #[cfg(all(windows, not(test)))]
            let source = Win;
            let (desk, stop, ctx) = (self.desk.clone(), Arc::new(AtomicBool::new(false)), env.ctx.clone());
            let s = stop.clone();
            let thread = std::thread::Builder::new().name("micus-mouse".into()).spawn(move || play(desk, source, s, ctx)).map_err(|e| e.to_string())?;
            self.run = Some(Run { stop, thread: Some(thread) });
        }
        Ok(())
    }

    fn set_scale(&mut self, scale: u8, key: u8, octave: i32) {
        if self.kept != Some((scale, key, octave)) {
            self.kept = Some((scale, key, octave));
            self.tune(minor(scale) as u8, key, octave);
        }
    }

    fn scale_changed(&mut self) -> Option<(u8, i32)> {
        let (now, kept) = (self.octave(), self.kept.as_mut()?);
        (std::mem::replace(&mut kept.2, now) != now).then_some((kept.1, now))
    }

    /// How many times the thread has looked at the mouse.
    #[cfg(test)]
    fn level(&self) -> Option<f32> {
        self.run.as_ref().map(|_| self.fake.lock().unwrap().looks as f32)
    }

    #[cfg(test)]
    fn fake_mouse(&mut self, at: Option<(Pos2, u8)>) {
        self.fake.lock().unwrap().at = at;
    }

    fn view(&mut self, ui: &mut Ui, rect: Rect) -> Vec<NoteEvent> {
        let centre = super::columns(ui, rect).0;
        let cy = rect.center().y;

        // Strings and marks together stand in the middle of the column.
        let top = cy - FIELD_H / 2.0;
        let w = (centre.width() - (centre.width() * 0.2).min(48.0)).min(FIELD_W);
        let field = Rect::from_min_size(pos2(super::under_arrow(ui, centre, w) - w / 2.0, top), vec2(w, FIELD_H));
        self.listen(ui, centre, field);
        let (look, now) = {
            let mut d = lock(&self.desk);
            let look = d.look();
            d.drawn = Some(look);
            (look, d.start.elapsed().as_secs_f64() * 1000.0)
        };
        self.draw(ui, centre, field, &look, now);
        Vec::new()
    }
}

/// Its chords and its melody are those of a Major or a Minor scale, whatever else the song's `scale` leaves out.
pub fn minor(scale: u8) -> bool {
    matches!(scale, 2 | 4)
}

/// A string at `x`, its middle `off` to the side. The tolerance is said: egui's own comes from the width between the two ends, none here,
/// and draws a straight line.
fn bowed(x: f32, field: Rect, off: f32) -> Vec<Pos2> {
    QuadraticBezierShape::from_points_stroke([pos2(x, field.top()), pos2(x + 2.0 * off, field.center().y), pos2(x, field.bottom())], false, Color32::TRANSPARENT, Stroke::NONE).flatten(Some(0.1))
}

impl Mouse {
    fn draw(&mut self, ui: &Ui, area: Rect, field: Rect, look: &Look, now: f64) {
        let (p, lit, sings) = (ui.painter(), accent(ui), look.note.is_some());
        let x_of = |v: f32| field.left() + v * field.width();
        let hand = ui.ctx().pointer_latest_pos().filter(|at| !sings && (look.playing != 0 || lock(&self.desk).open && area.contains(*at)));
        let near = hand.map(|at| nearest(((at.x - field.left()) / field.width()).max(0.0), STRINGS));
        let mut moves = false;
        for (i, &(t, loud)) in look.struck.iter().enumerate() {
            let (x, age) = (x_of((i as f32 + 0.5) / STRINGS as f32), (now - t) as f32);
            let (heat, swing) = if age < STILL { ((-age / 450.0).exp(), 11.0 * loud * (-age / 380.0).exp()) } else { (0.0, 0.0) };
            moves |= age < STILL;
            let string = |off: f32, color: Color32, width: f32| {
                p.line(bowed(x, field, off), Stroke::new(width, color));
            };
            let off = swing * (age.min(STILL) * (0.09 + 0.006 * i as f32)).sin();
            // Under the melody alone the strings at rest go dark.
            string(off, if near == Some(i) { TEXT } else if sings && look.playing & STRUM == 0 { RAIL_FILL.gamma_multiply(0.4) } else { RAIL_FILL }, 2.4);
            if heat > 0.0 {
                string(off, lit.gamma_multiply(heat), 3.4);
                if swing > 1.0 {
                    string(-swing * 0.8, lit.gamma_multiply(heat), 0.7);
                }
            }
        }
        // A ring: it is held, the hand's ball is full.
        if let Some((note, y, hover)) = look.pin {
            let (at, r) = (pos2(x_of(place(note)), field.top() + y * field.height()), ball(y) + if hover { 2.0 } else { 0.0 });
            p.line_segment([pos2(at.x, field.bottom()), at], Stroke::new(2.0, lit));
            p.circle(at, r - 1.0, if hover { PANEL.lerp_to_gamma(lit, 0.35) } else { PANEL }, Stroke::new(2.0, lit));
        }
        if let Some((note, x, y)) = look.note {
            // The ball leans towards the hand before it leaves its note.
            let to = place(note) + (x - place(note)) * 0.25;
            self.ball += (to - self.ball) * 0.4;
            moves |= (to - self.ball).abs() > 0.001;
            (0..NOTES).for_each(|i| { p.circle_filled(pos2(x_of(place(i)), field.bottom()), 3.0, FAINT); });
            let at = pos2(x_of(self.ball), field.top() + y * field.height());
            p.line_segment([pos2(at.x, field.bottom()), at], Stroke::new(2.0, lit));
            p.circle_filled(at, ball(y), lit);
            ui.ctx().set_cursor_icon(egui::CursorIcon::None); // for this frame only: the next one without a melody shows it again
        } else {
            self.ball = hand.map_or(self.ball, |at| ((at.x - field.left()) / field.width()).clamp(0.0, 1.0));
        }
        if moves {
            ui.ctx().request_repaint();
        }
    }
}

/// The mouse of the tests.
#[cfg(test)]
struct Fake {
    at: Option<(Pos2, u8)>,
    looks: usize,
}

#[cfg(test)]
impl Default for Fake {
    fn default() -> Self {
        Fake { at: Some((Pos2::ZERO, 0)), looks: 0 }
    }
}

#[cfg(test)]
impl Source for Arc<Mutex<Fake>> {
    fn read(&mut self) -> Option<(Pos2, u8)> {
        let mut f = self.lock().unwrap();
        f.looks += 1;
        f.at
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        core::instrument::{params::index, Sound},
        gui::live::Live,
    };
    use std::time::Duration;

    fn on(ctx: &egui::Context) -> Mouse {
        let mut m = Mouse::new();
        m.activate(true, &Env { ctx, device: None }).unwrap();
        let mut d = lock(&m.desk);
        (d.field, d.area, d.open) = (Rect::from_min_size(Pos2::ZERO, vec2(480.0, 108.0)), Rect::from_min_size(Pos2::ZERO, vec2(480.0, 176.0)), true);
        drop(d);
        m
    }

    #[test]
    fn a_plucked_string_bends() {
        let far = |off| bowed(100.0, Rect::from_min_size(Pos2::ZERO, vec2(490.0, FIELD_H)), off).iter().map(|p| p.x - 100.0).fold(0.0, |a: f32, b| if b.abs() > a.abs() { b } else { a });
        assert!(far(8.0) > 7.0 && far(-8.0) < -7.0 && far(0.0) == 0.0);
    }

    /// The thread looks before the view has placed the strings: the hand's speed, so how hard a strum is, must not suffer.
    #[test]
    fn a_strum_is_loud_whatever_was_looked_at_before_the_strings_were_drawn() {
        let m = Mouse::new();
        let mut d = lock(&m.desk);
        d.step(pos2(10.0, 50.0), 0);
        (d.field, d.area, d.open) = (Rect::from_min_size(Pos2::ZERO, vec2(480.0, 108.0)), Rect::from_min_size(Pos2::ZERO, vec2(480.0, 176.0)), true);
        d.step(pos2(10.0, 50.0), 0);
        d.step(pos2(10.0, 50.0), STRUM);
        d.step(pos2(470.0, 50.0), STRUM);
        std::thread::sleep(Duration::from_millis(100));
        d.step(pos2(470.0, 50.0), STRUM);
        let hard = d.player.struck()[6].1;
        assert!(hard > 0.9, "a flick strikes at {hard}");
    }

    /// The strings at 150 %: the thread reads pixels, the view draws points.
    #[test]
    fn display_scaling_and_a_press_that_began_elsewhere() {
        let m = Mouse::new();
        let mut d = lock(&m.desk);
        (d.scale, d.field, d.area, d.open) = (1.5, Rect::from_min_size(pos2(100.0, 0.0), vec2(480.0, 108.0)), Rect::from_min_size(pos2(50.0, 0.0), vec2(580.0, 176.0)), true);
        d.step(pos2(510.0, 81.0), 0);
        assert_eq!(d.at, (0.5, 0.5));
        d.step(pos2(30.0, 81.0), STRUM);
        d.step(pos2(510.0, 81.0), STRUM);
        assert!(d.mine == 0 && d.player.held().is_empty() && d.player.struck() == Player::default().struck(), "pressed beside the strings, then moved onto them");
        d.step(pos2(510.0, 81.0), 0);
        d.step(pos2(510.0, 81.0), STRUM);
        d.step(pos2(30.0, 900.0), STRUM | SING);
        assert!(d.mine == STRUM | SING && d.player.note() == Some(0), "a second button plays wherever the pointer went");
    }

    #[test]
    fn a_middle_click_on_the_ball_takes_the_pin_away_beside_it_moves_it() {
        let m = on(&egui::Context::default());
        let mut d = lock(&m.desk);
        let mut click = |x: f32, y: f32| {
            [0, PIN, 0].into_iter().for_each(|b| d.step(pos2(x, y), b));
            (d.player.pin(), d.look().pin.is_some_and(|p| p.2))
        };
        // Places are 40 wide; the ball at mid height is 9.5.
        assert_eq!(click(100.0, 54.0), (Some((2, 0.5)), true));
        assert_eq!(click(117.0, 54.0), (None, false), "the edge of its place");
        assert_eq!(click(117.0, 54.0), (Some((2, 0.5)), true), "clicked again without a move, it would go");
        assert_eq!(click(100.0, 81.0), (Some((2, 0.75)), true), "too far below: it moves");
        assert_eq!(click(300.0, 0.0), (Some((7, 0.0)), true));
        assert_eq!(click(317.0, 0.0), (None, false), "the ball is larger up there");
    }

    #[test]
    fn a_mouse_at_rest_asks_for_no_frame_and_a_string_does() {
        let ctx = egui::Context::default();
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = asked.clone();
        ctx.set_request_repaint_callback(move |_| { n.fetch_add(1, Relaxed); });
        let mut m = on(&ctx);
        let look = |m: &mut Mouse, buttons| {
            m.fake_mouse(Some((pos2(240.0, 50.0), buttons)));
            // egui passes one request on per frame: a few frames answer those of the start.
            for _ in 0..15 {
                std::thread::sleep(Duration::from_millis(20));
                ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
            }
            asked.load(Relaxed)
        };
        let before = look(&mut m, 0);
        assert_eq!(look(&mut m, 0), before);
        assert!(look(&mut m, STRUM) > before);
    }

    /// `cargo test real_mouse -- --ignored --nocapture`: what Windows says of the real mouse, and what a look costs.
    #[cfg(windows)]
    #[test]
    #[ignore = "reads the real mouse"]
    fn real_mouse() {
        let t = Instant::now();
        let seen = (0..1000).map(|_| Win.read()).fold(None, |_, s| s);
        println!("{seen:?}, {:?} a look", t.elapsed() / 1000);
    }

    /// `cargo test mouse_delay -- --ignored --nocapture`: from the hand (a fake mouse) to the synth on the real output, silent.
    #[test]
    #[ignore = "opens the real output device"]
    fn mouse_delay() {
        let ctx = egui::Context::default();
        let mut live = Live::new(ctx.clone(), None);
        live.tick(true);
        let mut mute = Sound::default();
        mute.set(index("volume"), 0.0);
        live.set_sound(mute, crate::gui::live::Turn::Track);
        let mut m = on(&ctx);
        m.connect(live.voice_tx());
        m.fake_mouse(Some((pos2(240.0, 50.0), 0)));
        std::thread::sleep(Duration::from_millis(300));
        let (mut sent, mut heard) = (Vec::new(), Vec::new());
        for i in 0..60 {
            lat::stamp(lat::Mark::Opened);
            m.fake_mouse(Some((pos2(240.0, 50.0), STRUM)));
            std::thread::sleep(Duration::from_millis(80));
            let ms = |k| (lat::read(k) as f64 - lat::read(lat::Mark::Opened) as f64) / 1e6;
            sent.push(ms(lat::Mark::Sent));
            heard.push(ms(lat::Mark::Heard));
            m.fake_mouse(Some((pos2(240.0, 50.0), 0)));
            std::thread::sleep(Duration::from_millis(80 + i % 7));
        }
        for (what, v) in [("hand to the synth's ring", &mut sent), ("hand to the synth", &mut heard)] {
            v.sort_by(f64::total_cmp);
            println!("{what}: median {:.1} ms (min {:.1}, max {:.1})", v[30], v[0], v[59]);
            assert!(v[0] >= 0.0);
        }
        println!("output device buffer: {:.1} ms", lat::read(lat::Mark::DeviceOut) as f64 / 1e6);
    }
}

//! GUI tests with no window. egui_kittest runs the real `App` (the same `logic` and `ui` the window
//! calls) in memory: no OS window, no focus, no sound card (the player is a silent clock, see
//! `player::null`). Input is injected as egui events, one frame at a time, the way the old
//! `--dev-drive*` checks did it; the step numbers in the comments are theirs.
//!
//! - `drive`: the checks (`cargo test`).
//! - `shots`: every GUI state rendered offscreen to `%TEMP%\micus-shots\<state>.png`
//!   (`outils/dev-shots.sh`; needs a GPU adapter, so it is `#[ignore]`d in a plain `cargo test`).
//!
//! Not here (they need the OS or the network): the real OLE drop (`outils/drop-test.ps1`), Settings →
//! Tools (downloads, a native file dialog) and the link window (yt-dlp): see `gui/drive.rs`.

mod drive;
mod bubble;
mod fx;
mod fixtures;
mod gamepad;
mod mouse;
mod shots;
mod instruments;
mod takes;
mod landing;
mod voice;
mod voice_panel;
mod song;
mod strip;
mod songs;
mod sample;
mod sounds;
mod longadd;
mod windows;
mod align;
mod audit;
mod v119;
mod v119_songs;
mod v119_panel;

use super::{window, App, Mode, Action};
use crate::core::{model::Project, settings::Settings};
use eframe::egui::{self, pos2, vec2, Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, TouchPhase};
use egui_kittest::Harness;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// One test's window-less app, plus its folder and check log.
pub struct T {
    pub h: Harness<'static, App>,
    pub dir: PathBuf,
    log: RefCell<Vec<String>>,
}

#[derive(Default)]
pub struct Setup {
    /// Where the session is autosaved; each test has its own.
    pub name: &'static str,
    /// Bring the saved session back instead of starting fresh.
    pub restore: bool,
    pub file: Option<PathBuf>,
    /// The songs panel unfolded (the other tests fold it: their clicks are placed for the editor alone).
    pub panel: bool,
    /// The song that was open at the last run (a relaunch opens it).
    pub last_song: Option<String>,
    /// Render with wgpu (shots only).
    pub wgpu: bool,
    /// The bottom strip open (the other tests have it shut: their clicks are placed for the editor alone).
    pub strip: bool,
}

/// The window size: `MICUS_SHOT_SIZE=760x440` renders a shot at another size (the narrowest window).
fn shot_size() -> egui::Vec2 {
    let env = std::env::var("MICUS_SHOT_SIZE").ok();
    env.as_deref().and_then(|v| v.split_once('x')).and_then(|(w, h)| Some(vec2(w.parse().ok()?, h.parse().ok()?))).unwrap_or(window::SIZE)
}

/// A test's own folder in `%TEMP%\micus-ui\` (a space and an accent, like NALO's paths).
pub fn test_dir(name: &str) -> PathBuf {
    let dir = crate::core::sys::test_root().join("micus-ui dossier é").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A 20 s stereo tone with a slow swell (the old drive's `take one.wav`), made once per folder.
pub fn tone_file(dir: &Path, name: &str, secs: f64, rate: u32, pauses: bool) -> PathBuf {
    let path = dir.join(name);
    if path.exists() {
        return path;
    }
    let spec = hound::WavSpec { channels: 2, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    for i in 0..(secs * rate as f64) as u64 {
        let t = i as f64 / rate as f64;
        let silent = pauses && t % 4.0 >= 3.0;
        let v = if silent { 0.0 } else { (t * 440.0 * std::f64::consts::TAU).sin() * (0.2 + 0.2 * (t * 0.01).sin().abs()) };
        w.write_sample((v * 32767.0) as i16).unwrap();
        w.write_sample((v * 16000.0) as i16).unwrap();
    }
    w.finalize().unwrap();
    path
}

impl App {
    /// Starts a test run: empty songs folder and a new blank song (and the file given), or the last song back.
    pub(super) fn start_test(&mut self, file: Option<PathBuf>) {
        let Mode::Test { restore, .. } = self.mode else { return };
        if restore {
            self.open_last_song();
            return;
        }
        if let Some(root) = &self.songs_root {
            let _ = std::fs::remove_dir_all(root); // this test's own temp folder
        }
        self.create_blank();
        if let Some(f) = file {
            self.open_now(f);
        }
    }

    pub(super) fn is_test(&self) -> bool {
        matches!(self.mode, Mode::Test { .. })
    }
}

impl T {
    pub fn new(s: Setup) -> T {
        let dir = test_dir(s.name);
        let mode = Mode::Test { songs: dir.join("songs"), restore: s.restore };
        let mut b = Harness::builder()
            .with_size(shot_size())
            .with_pixels_per_point(1.0)
            // 60 frames a second of egui time: a double click (< 0.3 s) is four frames, as in a window.
            .with_step_dt(1.0 / 60.0)
            .with_accessibility_check(false);
        if s.wgpu {
            b = b.wgpu();
        }
        let file = s.file;
        let settings = Settings { last_song: s.last_song, songs_folded: !s.panel, strip_open: s.strip, more_open: true, ..Settings::default() };
        let h = b.build_eframe(move |cc| {
            super::theme::apply(&cc.egui_ctx);
            cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
            App::new(cc.egui_ctx.clone(), settings, mode, file)
        });
        let mut t = T { h, dir, log: RefCell::default() };
        t.settle();
        t
    }

    pub fn app(&mut self) -> &mut App {
        self.h.state_mut()
    }

    pub fn a(&self) -> &App {
        self.h.state()
    }

    pub fn doc(&self) -> &super::Doc {
        self.a().doc.as_ref().expect("a project is open")
    }

    pub fn project(&self) -> &Project {
        self.doc().ed.project()
    }

    pub fn len(&self) -> u64 {
        self.doc().len()
    }

    /// The folder of the open song.
    pub fn session(&self) -> PathBuf {
        self.a().session.clone().expect("a song is open")
    }

    pub fn playing(&self) -> bool {
        self.a().player.is_playing()
    }

    pub fn pos(&self) -> u64 {
        self.a().player.pos()
    }

    pub fn frame(&mut self) {
        self.h.step();
    }

    pub fn frames(&mut self, n: u32) {
        (0..n).for_each(|_| self.frame());
    }

    /// Frames for `ms` of real time (the engine, the autosave and the tasks keep real time), counted as `until` does.
    pub fn wait(&mut self, ms: u64) {
        self.turns(ms, 16, |_| false);
    }

    /// Idle frames until egui time has moved 0.4 s past the last click, so the next clicks cannot chain
    /// with it into a double or triple click (`wait` is real time: slow frames would cover less egui time).
    pub fn forget_clicks(&mut self) {
        while self.h.ctx.input(|i| i.pointer.time_since_last_click()) < 0.4 {
            self.frame();
        }
    }

    /// Frames until `done` holds, `ms` at most; says whether it did.
    pub fn until(&mut self, ms: u64, done: impl Fn(&App) -> bool) -> bool {
        self.turns(ms, 4, done)
    }

    /// A frame then a nap, until `done` holds or `ms` are over. A turn counts `TURN` at most: when the machine is
    /// taken by something else the app's threads wait as this one does, and a slow turn is no time they had to work.
    fn turns(&mut self, ms: u64, nap: u64, done: impl Fn(&App) -> bool) -> bool {
        const TURN: Duration = Duration::from_millis(20);
        let mut left = Duration::from_millis(ms);
        loop {
            let turn = Instant::now();
            self.frame();
            if done(self.a()) {
                return true;
            }
            if left.is_zero() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(nap));
            left = left.saturating_sub(turn.elapsed().min(TURN));
        }
    }

    /// Two frames, then as many more as a task, a take or a project load keeps the app busy (30 s at most).
    pub fn settle(&mut self) {
        self.frames(2);
        assert!(self.until(30_000, |a| !a.busy() && !a.recording() && a.doc.as_ref().is_none_or(|d| !d.ed.is_rendering())), "still busy after 30 s");
        self.frames(2);
    }

    fn push(&mut self, e: Event) {
        self.h.input_mut().events.push(e);
    }

    /// A key press and release in one frame.
    pub fn tap(&mut self, key: Key, modifiers: Modifiers) {
        for pressed in [true, false] {
            self.push(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
        }
        self.frame();
    }

    /// A key, then the app settles (the edit it asked for is done).
    pub fn key(&mut self, key: Key, modifiers: Modifiers) {
        self.tap(key, modifiers);
        self.settle();
    }

    pub fn ctrl(&mut self, key: Key) {
        self.key(key, Modifiers::CTRL);
    }

    pub fn press(&mut self, key: Key) {
        self.key(key, Modifiers::NONE);
    }

    /// Mouse at (x, y) for one frame, optionally pressing or releasing the left button there.
    pub fn pointer(&mut self, x: f32, y: f32, pressed: Option<bool>) {
        let pos = pos2(x, y);
        self.push(Event::PointerMoved(pos));
        if let Some(pressed) = pressed {
            self.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        }
        self.frame();
    }

    /// Modifier keys held from now on (until set again).
    pub fn hold(&mut self, m: Modifiers) {
        self.push(Event::ModifiersChanged(m));
    }

    /// Press, then release on the next frame.
    pub fn click(&mut self, x: f32, y: f32) {
        self.pointer(x, y, Some(true));
        self.pointer(x, y, Some(false));
        self.frames(2);
    }

    /// Press and release of the right button.
    pub fn right_click(&mut self, x: f32, y: f32) {
        self.click_with(x, y, PointerButton::Secondary);
    }

    /// Press and release of the middle button (the wheel).
    pub fn middle_click(&mut self, x: f32, y: f32) {
        self.click_with(x, y, PointerButton::Middle);
    }

    fn click_with(&mut self, x: f32, y: f32, button: PointerButton) {
        let pos = pos2(x, y);
        self.push(Event::PointerMoved(pos));
        self.frame();
        for pressed in [true, false] {
            self.push(Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE });
            self.frame();
        }
        self.frames(2);
    }

    /// Typed text, in one frame.
    pub fn type_text(&mut self, text: &str) {
        self.push(Event::Text(text.into()));
        self.frame();
    }

    /// A button drag: press at the first point, one frame at each following point, release on the last.
    pub fn drag(&mut self, points: &[(f32, f32)]) {
        let (first, rest) = points.split_first().unwrap();
        self.pointer(first.0, first.1, Some(true));
        for p in &rest[..rest.len() - 1] {
            self.pointer(p.0, p.1, None);
        }
        let last = rest.last().unwrap();
        self.pointer(last.0, last.1, Some(false));
        self.settle();
    }

    pub fn wheel(&mut self, x: f32, y: f32, delta_y: f32, modifiers: Modifiers) {
        self.pointer(x, y, None);
        self.push(Event::MouseWheel { unit: MouseWheelUnit::Line, delta: vec2(0.0, delta_y), phase: TouchPhase::Move, source: MouseWheelSource::Wheel, modifiers });
        self.frame();
    }

    /// The window's close button: eframe tells the app a close was requested.
    pub fn close(&mut self) {
        self.h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
        self.frames(2);
    }

    pub fn act(&mut self, a: Action) {
        self.app().queue.push(a);
        self.frames(2);
        self.settle();
    }

    /// A line of the report (checks borrow nothing of the app, so they can sit next to a read of it).
    pub fn note(&self, text: impl Into<String>) {
        let text = text.into();
        println!("{text}"); // shown when the test fails, even if it then panics
        self.log.borrow_mut().push(text);
    }

    pub fn check(&self, ok: bool, what: impl Into<String>) {
        self.note(format!("{} {}", if ok { "ok  " } else { "FAIL" }, what.into()));
    }

    /// Prints what ran and fails when any check did.
    pub fn finish(self) {
        let log = self.log.borrow();
        let failed: Vec<_> = log.iter().filter(|l| l.starts_with("FAIL")).collect();
        assert!(failed.is_empty(), "{} check(s) failed:\n{}", failed.len(), failed.iter().map(|l| l.as_str()).collect::<Vec<_>>().join("\n"));
    }
}

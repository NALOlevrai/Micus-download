//! The microphone as an instrument: it listens through the recorder's device code (a tap on the same
//! samples, which wakes the analysis thread), a thread finds the pitch every 10 ms (`core::instrument::pitch`), turns it
//! into note events (`sung::Singer`, with Tune) and puts them straight in the synth's ring (`live::VoiceTx`); the app only
//! records them in a take. With no output stream they wait in a queue for the app to play. R records a voice take: the audio goes to a take
//! file and, in Notes, the readings are kept, so the notes can be derived again with another Tune.
//! Two modes (the Voice | Notes switch): Notes plays the hum with the track's instrument; Voice plays no note, the raw voice goes
//! straight to the output (`Monitor`) and R records it as audio.

use super::{columns, control_rect, row_label, segmented, split, Ended, Env, Feel, Hears, Input};
use crate::{
    core::{
        instrument::{
            pitch::{Detector, CLARITY, GATE_MAX, GATE_MIN, GATE_ON, HOP_MS, LEVEL_MAX, LEVEL_MIN},
            gm,
            pad::scale_bits,
            sung::{loudness, midi, voice_gain, Ev, Singer, VoiceOpts, VoiceSrc},
            Frame, NoteEvent, Sound, BEND_RANGE,
        },
        log, record,
    },
    gui::{
        lat,
        live::VoiceTx,
        monitor::Monitor,
        recorder::{self, Tap},
        theme::*,
    },
};
use eframe::egui::{self, pos2, vec2, Color32, Key, Pos2, Rect, Sense, Stroke, Ui};
use rtrb::{Consumer, RingBuffer};
use std::{
    cell::Cell,
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, AtomicI8, AtomicU16, AtomicU32, AtomicU64, AtomicU8, Ordering::*},
        Arc, Mutex, OnceLock,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

pub const MIN_OCTAVE: i32 = 1;
pub const MAX_OCTAVE: i32 = 7;
pub const START_OCTAVE: i32 = 4;
/// The lane shows this many readings: 6 s.
const LANE_LEN: usize = 600;
/// What a device is asked for while only listening.
const LISTEN_RATE: u32 = 48_000;
/// Readings (10 ms each) the room is listened to when the mic turns on, and how many of them must be free of pitch to trust the floor.
const CALIBRATE: usize = 100;
const CALIBRATE_MIN: usize = 30;
/// How far above the room's noise (the quiet quarter of its readings) the level gate goes.
const GATE_MARGIN: f32 = 3.0;
/// How long the analysis thread sleeps at most when nothing wakes it (it is woken by the input callback).
const NAP: Duration = Duration::from_millis(5);
/// The longest the end of a take waits for its last readings.
const LATE: Duration = Duration::from_millis(if cfg!(test) { 20_000 } else { 500 });
/// Events kept for the app when it does not come for them (a note off is never worth losing: nothing is kept past this).
const QUEUE_MAX: usize = 4096;

/// How far (semitones) the line may move between two readings before it is drawn as two pieces.
const BREAK: f32 = 7.0;
/// The part of the way the lane's range moves to what it wants, each frame.
const EASE: f32 = 0.08;

/// What the lane looks at: (middle, height in semitones). Wants the 5th to 95th percentile of what was heard (one
/// stray reading does not squash the line) with a little room, at least an octave, and moves a part of the way
/// there from `now` so the line never jumps. Nothing heard: it stays.
fn follow_range(heard: &mut [f32], now: Option<(f32, f32)>) -> (f32, f32) {
    if heard.is_empty() {
        return now.unwrap_or((62.0, 12.0));
    }
    heard.sort_by(f32::total_cmp);
    let at = |q: f32| heard[((heard.len() - 1) as f32 * q).round() as usize];
    let (lo, hi) = (at(0.05), at(0.95));
    let want = ((lo + hi) / 2.0, (hi - lo + 6.0).max(12.0));
    now.map_or(want, |(m, s)| (m + (want.0 - m) * EASE, s + (want.1 - s) * EASE))
}

/// One 10 ms step of the lane: the raw pitch and the note played, in MIDI semitones (NaN = none).
#[derive(Clone, Copy)]
struct Point {
    raw: f32,
    note: f32,
    /// The reading's level (what the Level bar shows): the Voice lane draws it.
    level: f32,
}

#[derive(Default)]
struct Shared {
    /// For the synth, filled by the analysis thread.
    queue: Mutex<Vec<NoteEvent>>,
    /// Events already in the synth's ring (the straight way): the app only records them in a take.
    played: Mutex<Vec<(Instant, NoteEvent)>>,
    /// The synth's ring, once the app has an output stream.
    sink: Mutex<Option<VoiceTx>>,
    /// The four voice options (`VoiceOpts::bits`).
    opts: AtomicU8,
    /// The level gate the last calibration made (f32 bits; 0 = none), and a new calibration is asked for.
    gate: AtomicU32,
    /// The gate the user dragged the Level marker to (f32 bits; 0 = the room's): the voice under it is ignored.
    manual_gate: AtomicU32,
    calibrate: AtomicBool,
    lane: Mutex<VecDeque<Point>>,
    /// The readings of a take being recorded, not yet taken by the app.
    frames: Mutex<Vec<Frame>>,
    recording: AtomicBool,
    /// The first reading of the take (10 ms steps since the mic opened).
    first: AtomicU64,
    /// Readings made since the mic opened.
    made: AtomicU64,
    level: AtomicU32,
    /// Tune (0..100): how much the sung notes are corrected.
    tune: AtomicU8,
    /// Octave of the strip ("Oct 4" plays the voice as sung).
    octave: AtomicI8,
    /// The notes the voice may land on (`VoiceSrc::scale`).
    scale: AtomicU16,
    /// The switch is on Notes (the hum plays the instrument); off = Voice.
    notes: AtomicBool,
    /// The Monitor button is on (default): the voice or the sung notes are heard while singing.
    ear: AtomicBool,
    /// Where the raw voice goes to be heard (set once by the app).
    monitor: OnceLock<Arc<Monitor>>,
}

/// The dB range the Level bar shows (the quiet range stays readable).
const BAR_DB: (f32, f32) = (-70.0, -10.0);
/// What a double-click gives Tune back.
pub const TUNE: u8 = 50;

/// The Monitor toggle: headphones, lit when the voice is heard. True when clicked.
pub fn monitor_button(ui: &mut Ui, r: Rect, on: bool) -> bool {
    let resp = ui.interact(r, ui.make_persistent_id("mic-monitor"), Sense::click()).on_hover_text("Monitor");
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, "Monitor"));
    let (p, lit) = (ui.painter(), accent(ui));
    let col = if on { lit } else { MUTED };
    p.rect(r, 6, if on { lit.gamma_multiply(0.22) } else if resp.hovered() { BUTTON_HOVER } else { BUTTON }, Stroke::new(1.0, BORDER_STRONG), egui::StrokeKind::Inside);
    let c = r.center() + vec2(0.0, 1.0);
    let band: Vec<Pos2> = (0..=12).map(|i| { let a = std::f32::consts::PI * (1.0 + i as f32 / 12.0); c + vec2(a.cos() * 6.5, a.sin() * 6.5) }).collect();
    p.add(egui::Shape::line(band, Stroke::new(1.7, col)));
    for s in [-1.0, 1.0] {
        p.rect_filled(Rect::from_center_size(c + vec2(s * 6.5, 3.0), vec2(3.5, 6.0)), 1.5, col);
    }
    resp.clicked()
}

/// Place 0..1 of a level (rms) on the bar, in dB.
fn bar_pos(level: f32) -> f32 {
    ((20.0 * level.max(1e-6).log10() - BAR_DB.0) / (BAR_DB.1 - BAR_DB.0)).clamp(0.0, 1.0)
}

/// The level (rms) at place 0..1 of the bar: the inverse of `bar_pos`.
fn bar_level(pos: f32) -> f32 {
    10f32.powf((BAR_DB.0 + pos.clamp(0.0, 1.0) * (BAR_DB.1 - BAR_DB.0)) / 20.0).clamp(LEVEL_MIN, LEVEL_MAX)
}

/// An open input and the thread that analyses what it hears.
struct Run {
    input: Option<recorder::Input>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Run {
    fn start(sh: Arc<Shared>, env: &Env, fake: Option<&Arc<Vec<f32>>>) -> Result<Run, String> {
        let (tx, rx) = RingBuffer::<f32>::new(1 << 16);
        let wake = Arc::new(OnceLock::new());
        let tap = Tap { tx, wake: wake.clone(), monitor: sh.monitor.get().cloned() };
        #[cfg(test)]
        let input = match fake {
            Some(sig) => recorder::Input::fake_signal(sig.clone(), LISTEN_RATE, 1, None, Some(tap)),
            None => Err("No microphone found.".to_string()),
        };
        #[cfg(not(test))]
        let _ = fake;
        #[cfg(not(test))]
        let input = recorder::Input::open(env.device, LISTEN_RATE, 1, None, Some(tap), env.ctx.clone());
        let input = input?;
        let stop = Arc::new(AtomicBool::new(false));
        let (s, ctx, in_rate) = (stop.clone(), env.ctx.clone(), input.in_rate);
        let thread = std::thread::Builder::new().name("micus-voice".into()).spawn(move || analyse(rx, in_rate, sh, s, ctx, wake)).map_err(|e| e.to_string())?;
        Ok(Run { input: Some(input), stop, thread: Some(thread) })
    }

    fn ended(&self) -> bool {
        self.input.as_ref().is_some_and(recorder::Input::ended)
    }

    /// Stops the device, lets the thread finish what it was given. The file's result.
    fn stop(mut self) -> Result<(), String> {
        let res = self.input.take().map_or(Ok(()), |i| i.stop().map_err(|e| e.to_string()));
        self.finish();
        res
    }

    fn finish(&mut self) {
        self.stop.store(true, Release);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.input.take();
        self.finish();
    }
}

/// The gate the room's noise asks for from the levels of the readings that had no pitch: a little above its quiet
/// quarter, between `GATE_MIN` and `GATE_MAX` (a voice in those readings cannot make a crazy gate). `None`: too few readings without a pitch.
fn room_gate(levels: &mut [f32]) -> Option<f32> {
    if levels.len() < CALIBRATE_MIN {
        return None;
    }
    levels.sort_by(f32::total_cmp);
    Some((levels[levels.len() / 4] * GATE_MARGIN).clamp(GATE_MIN, GATE_MAX))
}

/// Hands `evs` to the synth's ring (the app records them in a take later), or, with no ring or a full one, to the queue the app plays.
/// `ago`: how many readings old each event is, the same length as `evs`.
fn deliver(sh: &Shared, sink: &Option<VoiceTx>, evs: Vec<NoteEvent>, ago: &[u64]) {
    let now = Instant::now();
    let mut left = &evs[..];
    if let Some(slot) = sink
        && let Some(p) = slot.lock().unwrap_or_else(|e| e.into_inner()).as_mut()
    {
        let n = left.iter().take_while(|e| p.push(**e).is_ok()).count();
        if left[..n].iter().any(|e| matches!(e, NoteEvent::NoteOn { .. })) {
            lat::stamp(lat::Mark::Sent);
        }
        let mut played = sh.played.lock().unwrap_or_else(|e| e.into_inner());
        if played.len() < QUEUE_MAX {
            played.extend(left[..n].iter().zip(ago).map(|(e, &k)| (now.checked_sub(Duration::from_millis(k * HOP_MS as u64)).unwrap_or(now), *e)));
        }
        left = &left[n..];
    }
    if !left.is_empty() {
        let mut q = sh.queue.lock().unwrap_or_else(|e| e.into_inner());
        if q.len() < QUEUE_MAX {
            q.extend_from_slice(left);
        }
    }
}

/// The analysis thread: samples in, pitch readings, notes for the synth, lane points, readings for a take.
/// The input callback wakes it (`wake`); it sleeps at most `NAP` otherwise.
fn analyse(mut rx: Consumer<f32>, rate: u32, sh: Arc<Shared>, stop: Arc<AtomicBool>, ctx: egui::Context, wake: Arc<OnceLock<std::thread::Thread>>) {
    let _ = wake.set(std::thread::current());
    let sink = sh.sink.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let (mut det, mut singer) = (Detector::new(rate), Singer::default());
    let (mut i, mut playing, mut last_expr, mut last_bright) = (0u64, None::<u8>, -1.0f32, 0.5f32);
    let mut buf: Vec<f32> = Vec::with_capacity(8192);
    // The room being listened to: the levels of the readings with no pitch.
    let mut room: Option<Vec<f32>> = None;
    let mut readings = 0usize;
    loop {
        let done = stop.load(Acquire) || rx.is_abandoned();
        let n = rx.slots();
        if n == 0 {
            if done {
                break;
            }
            std::thread::park_timeout(NAP);
            continue;
        }
        lat::taken();
        buf.clear();
        if let Ok(chunk) = rx.read_chunk(n) {
            let (a, b) = chunk.as_slices();
            buf.extend_from_slice(a);
            buf.extend_from_slice(b);
            chunk.commit_all();
        }
        let (tune, shift) = (sh.tune.load(Relaxed), (sh.octave.load(Relaxed) as i32 - START_OCTAVE) * 12);
        let (first, opts, notes) = (if sh.recording.load(Acquire) { sh.first.load(Relaxed) } else { u64::MAX }, VoiceOpts::from_bits(sh.opts.load(Relaxed)), sh.notes.load(Relaxed));
        (singer.opts, singer.scale, det.range) = (opts, sh.scale.load(Relaxed), opts.range);
        let (auto, manual) = (f32::from_bits(sh.gate.load(Relaxed)), f32::from_bits(sh.manual_gate.load(Relaxed)));
        let gate = if manual > 0.0 { manual } else { auto };
        det.set_gate((opts.threshold && gate > 0.0).then_some(gate));
        if opts.threshold && sh.calibrate.swap(false, Relaxed) {
            (room, readings) = (Some(Vec::with_capacity(CALIBRATE)), 0);
        }
        // Voice plays no note: only the level is needed, once the room has been heard.
        det.level_only = !notes && room.is_none();
        let mut new_gate = None;
        let mut evs: Vec<NoteEvent> = Vec::new();
        // The reading that made each event of `evs`.
        let mut when: Vec<u64> = Vec::new();
        let (mut points, mut frames) = (Vec::new(), Vec::new());
        let wheel = |cents: i16| NoteEvent::Pitch((cents as f32 / (BEND_RANGE * 100.0)).clamp(-1.0, 1.0));
        det.push(&buf, |f| {
            sh.level.store(f.level().to_bits(), Relaxed);
            if let Some(levels) = &mut room {
                readings += 1;
                if f.hz10 == 0 {
                    levels.push(f.level());
                }
                if readings >= CALIBRATE {
                    new_gate = Some(room_gate(levels));
                    room = None;
                }
            }
            let loud = loudness(f.level());
            // What the voice sends the filter: its loudness, or "neutral" with the option off.
            let bright = if opts.bright { loud } else { 0.5 };
            singer.step(i, f, tune, |e| match e {
                Ev::On { key, velocity, cents, .. } => {
                    let k = (key + shift).clamp(0, 127) as u8;
                    evs.extend([NoteEvent::Expression(voice_gain(loud)), NoteEvent::Brightness(bright), wheel(cents), NoteEvent::NoteOn { key: k, velocity }]);
                    playing = Some(k);
                    (last_expr, last_bright) = (voice_gain(loud), bright);
                }
                Ev::Bend { cents, .. } => evs.push(wheel(cents)),
                Ev::Move { key, cents, ms, .. } => {
                    let k = (key + shift).clamp(0, 127) as u8;
                    if let Some(from) = playing.replace(k) {
                        evs.extend([wheel(cents), NoteEvent::Slide { from, to: k, ms }]);
                    }
                }
                Ev::Off { .. } => evs.extend(playing.take().map(|key| NoteEvent::NoteOff { key })),
            });
            if singer.playing() && playing.is_some() {
                let expr = voice_gain(loud);
                if (expr - last_expr).abs() > 0.02 {
                    evs.push(NoteEvent::Expression(expr));
                    last_expr = expr;
                }
                if (bright - last_bright).abs() > 0.02 {
                    evs.push(NoteEvent::Brightness(bright));
                    last_bright = bright;
                }
            }
            let voiced = f.hz10 > 0 && f.clarity() >= CLARITY;
            points.push(Point { raw: if voiced { midi(f.hz()) } else { f32::NAN }, note: singer.heard().unwrap_or(f32::NAN), level: f.level() });
            when.resize(evs.len(), i);
            if i >= first {
                frames.push(f);
            }
            i += 1;
        });
        if let Some(g) = new_gate {
            sh.gate.store(g.unwrap_or(0.0).to_bits(), Relaxed);
        }
        if !notes {
            // Voice: no note plays (the raw voice is heard instead); one ending is still let through.
            let mut keep = evs.iter().map(|e| matches!(e, NoteEvent::NoteOff { .. }));
            when.retain(|_| keep.next() == Some(true));
            evs.retain(|e| matches!(e, NoteEvent::NoteOff { .. }));
        }
        if done {
            // The stream is over: a note still sounding ends, and the filter is neutral again for the keyboard.
            singer.end(|_| evs.extend(playing.take().map(|key| NoteEvent::NoteOff { key })));
            evs.push(NoteEvent::Brightness(0.5));
        }
        if !evs.is_empty() {
            if evs.iter().any(|e| matches!(e, NoteEvent::NoteOn { .. })) {
                lat::decided();
            }
            when.resize(evs.len(), i);
            let ago: Vec<u64> = when.iter().map(|w| i.saturating_sub(w + 1)).collect();
            deliver(&sh, &sink, evs, &ago);
        }
        if !points.is_empty() {
            let mut lane = sh.lane.lock().unwrap_or_else(|e| e.into_inner());
            lane.extend(points);
            let extra = lane.len().saturating_sub(LANE_LEN);
            lane.drain(..extra);
        }
        if !frames.is_empty() {
            sh.frames.lock().unwrap_or_else(|e| e.into_inner()).extend(frames);
        }
        sh.made.store(i, Release);
        ctx.request_repaint();
    }
}

const STOPPED: &str = "The microphone stopped. Back to the keyboard.";

pub struct Mic {
    sh: Arc<Shared>,
    run: Option<Run>,
    problem: Option<String>,
    /// The note started by the voice, for `release_all`.
    sounding: Option<u8>,
    /// The switch was clicked or the Level marker let go: the settings (the app reads them once).
    changed: Option<Feel>,
    /// Scale and Key, and the three choices once one was changed on screen (the app reads them once).
    key: u8,
    /// The track plays a drum kit: no scale, no block on the right.
    kit: bool,
    /// The octave was changed here, the app does not know it yet.
    stepped: bool,
    /// What the lane looked at last frame (`follow_range`).
    view: Cell<Option<(f32, f32)>>,
    #[cfg(test)]
    fake: Option<Arc<Vec<f32>>>,
    /// The fake voice sings from its start again at each take.
    #[cfg(test)]
    again: bool,
}

impl Mic {
    pub fn new() -> Mic {
        let sh = Arc::new(Shared::default());
        sh.tune.store(TUNE, Relaxed);
        sh.octave.store(START_OCTAVE as i8, Relaxed);
        sh.opts.store(VoiceOpts::ON.bits(), Relaxed);
        sh.ear.store(true, Relaxed);
        Mic { sh, run: None, problem: None, sounding: None, changed: None, key: 0, kit: false, stepped: false, view: Cell::new(None), #[cfg(test)] fake: None, #[cfg(test)] again: true }
    }

    fn fake(&self) -> Option<&Arc<Vec<f32>>> {
        #[cfg(test)]
        return self.fake.as_ref();
        #[cfg(not(test))]
        None
    }

    fn open(&mut self, env: &Env) -> Result<(), String> {
        self.run = None;
        self.clear();
        self.sh.made.store(0, Relaxed);
        self.run = Some(Run::start(self.sh.clone(), env, self.fake())?);
        Ok(())
    }

    fn clear(&self) {
        self.sh.lane.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.sh.frames.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    fn octave(&self) -> i32 {
        self.sh.octave.load(Relaxed) as i32
    }

    /// Notes or Voice: in Voice the input is heard in the output (while it listens).
    fn set_notes(&self, notes: bool) {
        self.sh.notes.store(notes, Relaxed);
        self.sync_monitor();
    }

    /// The monitor follows the switch (the raw voice only in Voice) and the Monitor button (also gates the live notes).
    fn sync_monitor(&self) {
        if let Some(m) = self.sh.monitor.get() {
            m.set_on(!self.sh.notes.load(Relaxed));
            m.set_ear(self.sh.ear.load(Relaxed));
        }
    }

    /// The note the voice holds, from the events that went to the synth.
    fn follow(&mut self, evs: &[NoteEvent]) {
        for e in evs {
            match e {
                NoteEvent::NoteOn { key, .. } => self.sounding = Some(*key),
                NoteEvent::NoteOff { .. } => self.sounding = None,
                NoteEvent::Slide { to, .. } => self.sounding = Some(*to),
                _ => {}
            }
        }
    }
}

impl Hears for Mic {
    fn begin_take(&mut self, take: &record::Take, env: &Env) -> Result<(), String> {
        // It listens already (or stopped a moment ago, or lost samples: opened again). The stream goes on: only the file and the readings start.
        let r = if self.run.as_ref().is_none_or(|r| r.ended() || r.input.as_ref().is_some_and(recorder::Input::has_holes)) { self.open(env) } else { Ok(()) };
        r.and_then(|()| {
            self.clear();
            let input = self.run.as_mut().and_then(|r| r.input.as_mut()).ok_or("No microphone found.")?;
            let first = input.begin_take(take).map_err(|e| e.to_string())? / input.step();
            #[cfg(test)]
            if self.again {
                input.sing_again();
            }
            self.sh.first.store(first, Relaxed);
            self.sh.recording.store(true, Release);
            Ok(())
        })
        .inspect_err(|e: &String| self.problem = Some(e.clone())) // the app falls back to the keyboard
    }

    fn setup(&self) -> VoiceSrc {
        VoiceSrc { frames: Vec::new(), tune: self.sh.tune.load(Relaxed), octave: (self.octave() - START_OCTAVE) as i8, opts: VoiceOpts::from_bits(self.sh.opts.load(Relaxed)), scale: self.sh.scale.load(Relaxed) }
    }

    fn take_frames(&mut self) -> Vec<Frame> {
        std::mem::take(&mut *self.sh.frames.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn live(&self) -> Option<Arc<record::Live>> {
        Some(self.run.as_ref()?.input.as_ref()?.live())
    }

    fn lost(&self) -> bool {
        self.run.as_ref().is_some_and(Run::ended)
    }

    fn end_take(&mut self, env: &Env) -> Ended {
        let (mut captured, mut steps, lost) = (None, usize::MAX, self.lost());
        let mut res = Ok(());
        if let Some(input) = self.run.as_mut().and_then(|r| r.input.as_mut()) {
            // The file ends first: writing it can take a while, so only then is it known which readings are its own.
            let mut want = input.seen() / input.step();
            if !input.ended() {
                match input.end_take() {
                    Ok(n) => {
                        steps = n as usize;
                        want = self.sh.first.load(Relaxed) + n;
                    }
                    Err(e) => res = Err(e.to_string()),
                }
            }
            // They are waited for a moment at most (an analysis that is late is not waited for longer).
            let start = Instant::now();
            while self.sh.made.load(Acquire) < want && !input.ended() && start.elapsed() < LATE {
                std::thread::sleep(Duration::from_millis(1));
            }
            captured = input.captured();
        }
        // The device went away, or the file could not be written: the stream is over, its result says why, and the mic is opened again.
        if res.is_err() || self.run.as_ref().is_none_or(Run::ended) {
            res = self.run.take().map_or(Ok(()), Run::stop).and(res);
            if let Err(e) = self.open(env) {
                log::line(&format!("mic: {e}"));
                self.problem = Some(if lost { STOPPED.into() } else { e });
            }
        }
        self.sh.recording.store(false, Relaxed);
        let mut frames = self.take_frames();
        frames.truncate(steps);
        self.sh.lane.lock().unwrap_or_else(|e| e.into_inner()).clear();
        Ended { frames, captured, error: res.err() }
    }
}

impl Input for Mic {
    fn name(&self) -> &'static str {
        super::MIC
    }

    fn label(&self) -> &'static str {
        "Voice"
    }

    fn icon(&self, p: &egui::Painter, c: Pos2, color: Color32) {
        let s = Stroke::new(1.4, color);
        p.rect_stroke(Rect::from_center_size(c - vec2(0.0, 2.5), vec2(7.0, 11.0)), 3.5, s, egui::StrokeKind::Inside);
        let arc: Vec<Pos2> = (0..=10).map(|k| {
            let a = std::f32::consts::PI * k as f32 / 10.0;
            c + vec2(-a.cos() * 6.5, 1.0 + a.sin() * 5.5)
        }).collect();
        p.add(egui::Shape::line(arc, s));
        p.line_segment([c + vec2(0.0, 6.5), c + vec2(0.0, 9.0)], s);
    }

    fn owns(&self, _key: Key, _mods: egui::Modifiers) -> bool {
        false
    }

    fn uses_keys(&self) -> bool {
        false
    }

    fn events(&mut self, _ctx: &egui::Context, _active: bool) -> Vec<NoteEvent> {
        let out = std::mem::take(&mut *self.sh.queue.lock().unwrap_or_else(|e| e.into_inner()));
        self.follow(&out);
        out
    }

    fn played(&mut self) -> Vec<(Instant, NoteEvent)> {
        let out = std::mem::take(&mut *self.sh.played.lock().unwrap_or_else(|e| e.into_inner()));
        self.follow(&out.iter().map(|e| e.1).collect::<Vec<_>>());
        out
    }

    fn connect(&mut self, tx: VoiceTx) {
        *self.sh.sink.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    }

    fn set_voice(&mut self, opts: VoiceOpts) {
        self.sh.opts.store(opts.bits(), Relaxed);
    }

    fn monitor(&mut self, m: Arc<Monitor>) {
        let _ = self.sh.monitor.set(m);
        self.sync_monitor();
    }

    fn release_all(&mut self) -> Vec<NoteEvent> {
        self.played();
        self.sounding.take().map(|key| NoteEvent::NoteOff { key }).into_iter().collect()
    }

    fn activate(&mut self, on: bool, env: &Env) -> Result<(), String> {
        if on && self.run.is_none() {
            self.sh.monitor.get().into_iter().for_each(|m| m.set_pad(false));
            // The room is listened to again: the gate of the last start is forgotten until this one has heard it.
            self.sh.gate.store(0, Relaxed);
            self.sh.calibrate.store(true, Relaxed);
            self.open(env).inspect_err(|e| log::line(&format!("mic: {e}")))?;
        } else if !on {
            self.run = None;
            self.sh.queue.lock().unwrap_or_else(|e| e.into_inner()).clear();
            self.sh.played.lock().unwrap_or_else(|e| e.into_inner()).clear();
            self.sh.level.store(0, Relaxed);
        }
        Ok(())
    }

    fn problem(&mut self) -> Option<String> {
        if self.run.as_ref().is_some_and(Run::ended) && !self.sh.recording.load(Relaxed) {
            self.run = None;
            return Some(STOPPED.into());
        }
        self.problem.take()
    }


    #[cfg(test)]
    fn level(&self) -> Option<f32> {
        self.run.as_ref().map(|_| (f32::from_bits(self.sh.level.load(Relaxed)).sqrt() * 2.0).min(1.0))
    }

    fn set_feel(&mut self, f: Feel) {
        self.sh.ear.store(f.monitor, Relaxed);
        self.set_notes(f.notes);
        self.sh.tune.store(f.tune.min(100), Relaxed);
        self.sh.manual_gate.store(f.gate.to_bits(), Relaxed);
    }

    fn feel(&self) -> Option<Feel> {
        let sh = &self.sh;
        Some(Feel { notes: sh.notes.load(Relaxed), tune: sh.tune.load(Relaxed), gate: f32::from_bits(sh.manual_gate.load(Relaxed)), monitor: sh.ear.load(Relaxed) })
    }

    fn octave_now(&mut self) -> (i32, (bool, bool)) {
        let octave = self.octave();
        // Locked during a take: it is made at the octave it began with.
        let recording = self.sh.recording.load(Relaxed);
        let can = |by: i32| !recording && (MIN_OCTAVE..=MAX_OCTAVE).contains(&(octave + by));
        (octave, (can(-1), can(1)))
    }

    fn step_octave(&mut self, by: i32) {
        self.sh.octave.store((self.octave() + by).clamp(MIN_OCTAVE, MAX_OCTAVE) as i8, Relaxed);
        self.stepped = true;
    }

    fn set_sound(&mut self, sound: &Sound) {
        self.kit = sound.instrument() == gm::KIT;
    }

    fn set_scale(&mut self, scale: u8, key: u8, octave: i32) {
        self.key = key;
        // A drum kit has no scale.
        self.sh.scale.store(scale_bits(if self.kit { 0 } else { scale }, key), Relaxed);
        if !self.stepped {
            self.sh.octave.store(octave as i8, Relaxed);
        }
    }

    fn scale_changed(&mut self) -> Option<(u8, i32)> {
        std::mem::take(&mut self.stepped).then(|| (self.key, self.octave()))
    }

    fn has_column(&self) -> bool {
        self.sh.notes.load(Relaxed) && !self.kit
    }

    fn feel_changed(&mut self) -> Option<Feel> {
        self.changed.take()
    }

    fn hears(&mut self) -> Option<&mut dyn Hears> {
        Some(self)
    }

    fn view(&mut self, ui: &mut Ui, rect: Rect) -> Vec<NoteEvent> {
        // The column of the other inputs is there in Notes; the switch does not move when it is clicked.
        let mut notes = self.sh.notes.load(Relaxed);
        let centre = if notes && !self.kit { columns(ui, rect).0 } else if notes { rect } else { split(rect).0 };
        // From the top: the switch, the lane, the level. The last two take all the width there is.
        let side = (centre.width() - 2.0 * PAD).min(200.0);
        let mid = super::under_arrow(ui, centre, side);
        let inner = if notes { centre } else { rect }.shrink(PAD);
        let mut done = false;
        let switch = Rect::from_center_size(pos2(mid, inner.top() + CONTROL_H / 2.0), vec2(side, CONTROL_H));
        // Locked during a take, like the input buttons: the take would turn into notes and lose its voice.
        if let Some(side) = segmented(ui, switch, "mic-mode", ["Voice", "Notes"], notes as usize).filter(|_| !self.sh.recording.load(Relaxed)) {
            notes = side == 1;
            self.set_notes(notes);
            done = true;
        }
        let foot = Rect::from_min_max(pos2(inner.left(), inner.bottom() - 16.0), inner.max);
        let lane = Rect::from_min_max(pos2(inner.left(), switch.bottom() + 8.0), pos2(inner.right(), foot.top() - 8.0));
        if notes {
            self.draw_lane(ui.painter(), lane, accent(ui));
        } else {
            self.draw_voice(ui.painter(), lane);
        }

        // Level: the voice's level on a dB bar, and the marker: the voice under it is ignored (drag it; double-click gives it back to the room).
        let (level, room) = (f32::from_bits(self.sh.level.load(Relaxed)), f32::from_bits(self.sh.gate.load(Relaxed)));
        let gate_now = |sh: &Shared| match f32::from_bits(sh.manual_gate.load(Relaxed)) {
            m if m > 0.0 => m,
            _ if room > 0.0 => room,
            _ => GATE_ON,
        };
        let listening = self.run.is_some();
        let y = foot.center().y;
        row_label(ui, foot, y, "Level");
        let bar = Rect::from_x_y_ranges(control_rect(foot, y).x_range(), y - 3.0..=y + 3.0);
        rail(ui.painter(), bar.left()..=bar.right(), y, listening.then(|| (bar.left()..=bar.left() + bar_pos(level) * bar.width(), RAIL_FILL)), |c| c);
        if notes {
            let grab = ui.interact(Rect::from_x_y_ranges(bar.x_range().expand(5.0), bar.top() - 8.0..=bar.bottom() + 8.0), ui.make_persistent_id("mic-gate"), if listening { Sense::click_and_drag() } else { Sense::hover() }).on_hover_text("Quieter than the white mark is ignored. Double-click or middle click: automatic.");
            grab.widget_info(|| egui::WidgetInfo::slider(true, bar_pos(gate_now(&self.sh)) as f64, "Level threshold"));
            if grab.hovered() || grab.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            if let (true, Some(at)) = (grab.dragged() || grab.drag_stopped(), grab.interact_pointer_pos()) {
                self.sh.manual_gate.store(bar_level((at.x - bar.left()) / bar.width()).to_bits(), Relaxed);
            }
            if grab.double_clicked() || grab.middle_clicked() {
                self.sh.manual_gate.store(0, Relaxed);
            }
            let (notches, over) = if listening { knob_wheel(ui, &grab) } else { (0.0, false) };
            if notches != 0.0 {
                self.sh.manual_gate.store(bar_level((bar_pos(gate_now(&self.sh)) + 0.01 * notches).clamp(0.0, 1.0)).to_bits(), Relaxed);
            }
            done |= over || grab.drag_stopped() || grab.double_clicked() || grab.middle_clicked();
            let lit = grab.hovered() || grab.dragged();
            if listening {
                let x = bar.left() + bar_pos(gate_now(&self.sh)) * bar.width();
                thumb(ui.painter(), x, y, if lit { TEXT } else { TEXT_QUIET });
            }
        }
        if done {
            self.changed = self.feel();
        }
        Vec::new()
    }

    #[cfg(test)]
    fn fake_source(&mut self, signal: Arc<Vec<f32>>) {
        self.fake = Some(signal);
    }

    #[cfg(test)]
    fn heard(&self) -> usize {
        self.sh.made.load(Acquire) as usize
    }

    #[cfg(test)]
    fn lane_len(&self) -> usize {
        self.sh.lane.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

impl Mic {
    /// Voice: the last ~6 s of what the mic hears, one bar per reading (its level), centred; red while a take records.
    fn draw_voice(&self, p: &egui::Painter, lane: Rect) {
        p.rect_filled(lane, RADIUS, INPUT_BG);
        let levels: Vec<f32> = self.sh.lane.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|q| q.level).collect();
        let (mid, half) = (lane.center().y, lane.height() / 2.0 - 4.0);
        p.hline(lane.x_range(), mid, Stroke::new(1.0, BORDER));
        // One solid shape: a strip of quads between neighbouring readings, so no gaps at any zoom.
        let color = if self.sh.recording.load(Relaxed) { REC } else { Color32::WHITE };
        let mut mesh = egui::Mesh::default();
        for (k, l) in levels.iter().enumerate() {
            let x = lane.right() - (levels.len() - k) as f32 / LANE_LEN as f32 * lane.width();
            let h = (bar_pos(*l) * half).max(0.5);
            mesh.colored_vertex(pos2(x, mid - h), color);
            mesh.colored_vertex(pos2(x, mid + h), color);
            if k > 0 {
                let i = 2 * k as u32;
                mesh.add_triangle(i - 2, i - 1, i);
                mesh.add_triangle(i - 1, i, i + 1);
            }
        }
        p.add(egui::Shape::mesh(mesh));
    }

    /// The last ~6 s: faint semitone lines, the raw voice as a thin line, the notes played as dashes in the track's colour.
    fn draw_lane(&self, p: &egui::Painter, lane: Rect, lit: Color32) {
        p.rect_filled(lane, RADIUS, INPUT_BG);
        let pts: Vec<Point> = self.sh.lane.lock().unwrap_or_else(|e| e.into_inner()).iter().copied().collect();
        // The range follows the voice smoothly, a whistle too.
        let mut heard: Vec<f32> = pts.iter().flat_map(|q| [q.raw, q.note]).filter(|v| v.is_finite()).collect();
        let (mid, span) = follow_range(&mut heard, self.view.get());
        self.view.set(Some((mid, span)));
        let y_of = |m: f32| lane.center().y - (m - mid) / span * (lane.height() - 8.0);
        let line = p.with_clip_rect(lane);
        let first = (mid - span / 2.0).floor() as i32;
        for s in first..=first + span.ceil() as i32 + 1 {
            let y = y_of(s as f32);
            if y > lane.top() && y < lane.bottom() {
                line.hline(lane.x_range(), y, Stroke::new(1.0, BORDER));
            }
        }
        let x_of = |k: usize| lane.right() - (pts.len() - k) as f32 / LANE_LEN as f32 * lane.width();
        // One polyline piece per voiced stretch (drawn under the dashes); one dash per held stretch of the corrected note.
        let mut run: Vec<Pos2> = Vec::new();
        let mut pieces: Vec<Vec<Pos2>> = Vec::new();
        let mut dashes: Vec<Rect> = Vec::new();
        let mut dash: Option<(usize, f32)> = None;
        let mut flush_line = |run: &mut Vec<Pos2>| {
            if run.len() > 1 {
                pieces.push(std::mem::take(run));
            }
            run.clear();
        };
        let mut prev = f32::NAN;
        for (k, q) in pts.iter().enumerate() {
            if q.raw.is_finite() {
                // A jump makes two pieces, not a vertical bar.
                if (q.raw - prev).abs() > BREAK {
                    flush_line(&mut run);
                }
                run.push(pos2(x_of(k), y_of(q.raw)));
            } else {
                flush_line(&mut run);
            }
            prev = q.raw;
            // A dash goes on while the note stays within a quarter semitone of where it started.
            match (dash, q.note.is_finite()) {
                (Some((s, y)), true) if (q.note - y).abs() < 0.25 => dash = Some((s, y)),
                (cur, now) => {
                    if let Some((s, y)) = cur {
                        dashes.push(Rect::from_min_max(pos2(x_of(s), y_of(y) - 1.5), pos2(x_of(k).max(x_of(s) + 2.0), y_of(y) + 1.5)));
                    }
                    dash = now.then_some((k, q.note));
                }
            }
        }
        flush_line(&mut run);
        if let Some((s, y)) = dash {
            dashes.push(Rect::from_min_max(pos2(x_of(s), y_of(y) - 1.5), pos2(lane.right(), y_of(y) + 1.5)));
        }
        for piece in pieces {
            line.add(egui::Shape::line(piece, Stroke::new(1.0, MUTED)));
        }
        for d in dashes {
            line.rect_filled(d, 1, lit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{core::instrument::pitch::tests::{voice, RATE}, gui::live::Live};

    /// 1.2 s of generated room noise of rms `room`, then a sung 220 Hz, through the real analysis thread with a fake mic.
    fn room_and_voice(room: f32) -> Arc<Vec<f32>> {
        let mut sig = crate::core::instrument::pitch::tests::noise(1.2, room * 1.7);
        sig.extend(voice(0.8, 0.2, |_| 220.0));
        Arc::new(sig)
    }

    /// Waits until the analysis has made `n` readings (one per 10 ms of sound).
    fn hear(mic: &Mic, n: usize) {
        let late = Instant::now() + Duration::from_secs(60);
        while mic.heard() < n {
            assert!(Instant::now() < late, "the mic's thread is stuck");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Runs a fake mic on `sig` for `secs`; the gate it ended with, and the notes it played (no output stream: they come as events).
    fn listen(sig: Arc<Vec<f32>>, opts: VoiceOpts, secs: f32) -> (f32, Vec<NoteEvent>) {
        let ctx = egui::Context::default();
        let mut mic = Mic::new();
        mic.fake_source(sig);
        mic.set_notes(true);
        mic.set_voice(opts);
        mic.activate(true, &Env { ctx: &ctx, device: None }).unwrap();
        let mut evs = Vec::new();
        for k in 1..=(secs * 10.0) as usize {
            hear(&mic, k * 10);
            evs.extend(mic.events(&ctx, true));
        }
        let gate = f32::from_bits(mic.sh.gate.load(Relaxed));
        mic.activate(false, &Env { ctx: &ctx, device: None }).unwrap();
        (gate, evs)
    }

    #[test]
    fn the_gate_is_set_from_the_room_in_the_first_second_and_a_voice_in_it_does_not_make_it_crazy() {
        let on = |room: f32| listen(room_and_voice(room), VoiceOpts::ON, 1.8);
        // A quiet room (rms 0.0004) and a noisy one (0.005): the gate sits above each, inside its limits.
        let (quiet, evs) = on(0.0004);
        assert!((GATE_MIN..=0.006).contains(&quiet) && quiet >= GATE_MIN, "quiet room gate {quiet}");
        assert!(evs.iter().any(|e| matches!(e, NoteEvent::NoteOn { key: 57, .. })), "the voice after it still plays");
        let (noisy, evs) = on(0.005);
        assert!(noisy > 0.012 * 0.9 && noisy <= GATE_MAX, "noisy room gate {noisy}");
        assert!(evs.iter().any(|e| matches!(e, NoteEvent::NoteOn { .. })));
        // Singing from the very start: too few readings without a pitch, so no gate is made.
        let (sung, _) = listen(Arc::new(voice(2.0, 0.3, |_| 220.0)), VoiceOpts::ON, 1.6);
        assert_eq!(sung, 0.0, "a voice in the first second leaves the built-in gate");
        // The option off: no listening to the room.
        let (off, _) = listen(room_and_voice(0.005), VoiceOpts { threshold: false, ..VoiceOpts::ON }, 1.8);
        assert_eq!(off, 0.0);
    }

    #[test]
    fn a_level_marker_above_the_voice_ignores_it_and_below_it_plays() {
        let sig = Arc::new(voice(1.5, 0.05, |_| 220.0)); // rms about 0.027
        let notes = |gate: f32| {
            let ctx = egui::Context::default();
            let mut mic = Mic::new();
            mic.fake_source(sig.clone());
            mic.set_feel(Feel { notes: true, tune: 75, gate, monitor: true });
            mic.activate(true, &Env { ctx: &ctx, device: None }).unwrap();
            hear(&mic, 140);
            let n = mic.events(&ctx, true).iter().filter(|e| matches!(e, NoteEvent::NoteOn { .. })).count();
            mic.activate(false, &Env { ctx: &ctx, device: None }).unwrap();
            n
        };
        assert_eq!(notes(0.1), 0, "a marker above the voice: no note");
        assert!(notes(0.002) >= 1, "a marker under it: the voice plays");
    }

    #[test]
    fn voice_mode_plays_no_note_and_feeds_the_monitor_and_notes_mode_does_not() {
        let sig = Arc::new(voice(1.0, 0.1, |_| 220.0));
        let run = |notes: bool| {
            let ctx = egui::Context::default();
            let mut mic = Mic::new();
            let m = Monitor::new();
            mic.monitor(m.clone());
            mic.fake_source(sig.clone());
            mic.set_notes(notes);
            mic.activate(true, &Env { ctx: &ctx, device: None }).unwrap();
            hear(&mic, 110);
            let n = mic.events(&ctx, true).iter().filter(|e| matches!(e, NoteEvent::NoteOn { .. })).count();
            mic.activate(false, &Env { ctx: &ctx, device: None }).unwrap();
            (n, m.pushed())
        };
        let (n, heard) = run(false);
        assert!(n == 0 && heard > 20_000, "Voice: no note, the voice is heard ({n} notes, {heard} samples)");
        let (n, heard) = run(true);
        assert!(n >= 1 && heard == 0, "Notes: notes play, nothing is monitored ({n} notes, {heard} samples)");
    }

    /// V14: a take starts and ends while the mic goes on: the ear gets every sample in order, no hole at R nor at Stop, and the take's
    /// file and its readings start on the same sample.
    #[test]
    fn events_read_in_one_batch_keep_their_own_times() {
        let (tx, _rx) = rtrb::RingBuffer::new(8);
        let sink: VoiceTx = Arc::new(Mutex::new(Some(tx)));
        let mut mic = Mic::new();
        let on = |key| NoteEvent::NoteOn { key, velocity: 100 };
        deliver(&mic.sh, &Some(sink), vec![on(60), NoteEvent::NoteOff { key: 60 }, on(62)], &[30, 12, 0]);
        let at: Vec<Instant> = mic.played().into_iter().map(|e| e.0).collect();
        let gap = |a: usize, b: usize| at[b].duration_since(at[a]);
        assert_eq!((gap(0, 1), gap(1, 2)), (Duration::from_millis(180), Duration::from_millis(120)));
    }

    #[test]
    fn a_take_does_not_interrupt_what_is_heard() {
        // Every sample says its place, with a tone loud enough to be read.
        let sig: Arc<Vec<f32>> = Arc::new((0..RATE as usize * 3).map(|i| (i + 1) as f32 / 1e6).collect());
        let ctx = egui::Context::default();
        let env = Env { ctx: &ctx, device: None };
        let mut mic = Mic::new();
        let m = Monitor::new();
        mic.monitor(m.clone());
        mic.fake_source(sig);
        mic.again = false;
        mic.set_notes(false);
        mic.activate(true, &env).unwrap();
        let d = crate::core::sys::test_root().join("micus-test-mic-in-place");
        hear(&mic, 20);
        let take = record::Take::begin(&d, RATE, 1, 0, true).unwrap();
        mic.begin_take(&take, &env).unwrap();
        hear(&mic, mic.heard() + 50);
        let ended = mic.end_take(&env);
        assert_eq!(ended.error, None);
        hear(&mic, mic.heard() + 20);
        mic.activate(false, &env).unwrap();
        let heard = m.newest();
        assert!(heard.len() > RATE as usize / 2 && heard.windows(2).all(|w| w[1] > w[0] && w[1] - w[0] < 1.5e-6), "every sample came, once, in order ({}), jumps (from, to): {:?}", heard.len(), heard.windows(2).filter(|w| w[1] <= w[0] || w[1] - w[0] >= 1.5e-6).map(|w| ((w[0] * 1e6).round() as i64, (w[1] * 1e6).round() as i64)).collect::<Vec<_>>());
        let got = take.load(&crate::core::task::TaskCtl::default()).unwrap();
        let first = (got.data[0][0] * 1e6).round() as u64 - 1;
        assert!(first.is_multiple_of(RATE as u64 / 100) && first > 0, "the take starts on a step of the readings ({first})");
        let steps = got.len() / (RATE as u64 / 100);
        assert!((steps..=steps + 1).contains(&(ended.frames.len() as u64)), "one reading per 10 ms of the take: {} for {steps}", ended.frames.len());
        take.discard();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_marker_and_the_bar_agree_in_db() {
        for l in [0.001, 0.006, 0.05] {
            assert!((bar_level(bar_pos(l)) / l - 1.0).abs() < 0.01, "{l}");
        }
        assert!((bar_level(0.0) / LEVEL_MIN - 1.0).abs() < 0.01 && (bar_level(1.0) / LEVEL_MAX - 1.0).abs() < 0.01, "the ends are the limits");
    }

    #[test]
    fn the_level_bar_is_in_db_so_a_quiet_room_is_readable() {
        assert_eq!(bar_pos(0.0), 0.0);
        assert_eq!(bar_pos(1.0), 1.0, "full scale is off the top");
        assert!(bar_pos(0.001) > 0.1 && bar_pos(0.001) < bar_pos(0.01) && bar_pos(0.01) < bar_pos(0.1), "each decade has room");
    }

    #[test]
    fn room_gate_is_a_little_above_the_quiet_quarter_and_needs_enough_silent_readings() {
        assert_eq!(room_gate(&mut [0.001; 10]), None);
        let mut levels: Vec<f32> = (0..80).map(|i| 0.002 + 0.00001 * i as f32).collect();
        let g = room_gate(&mut levels).unwrap();
        assert!((g - 0.0021 * 3.0).abs() < 0.0005, "{g}");
        assert_eq!(room_gate(&mut vec![0.5; 80]), Some(GATE_MAX));
        assert_eq!(room_gate(&mut vec![0.0; 80]), Some(GATE_MIN));
    }

    #[test]
    fn the_voice_opens_the_filter_with_its_loudness_and_the_option_off_keeps_it_neutral() {
        let mut sig = vec![0.0; 4800];
        sig.extend(voice(0.5, 0.05, |_| 220.0));
        sig.extend(voice(0.6, 0.4, |_| 220.0));
        let sig = Arc::new(sig);
        let bright = |opts| listen(sig.clone(), opts, 1.6).1.into_iter().filter_map(|e| if let NoteEvent::Brightness(b) = e { Some(b) } else { None }).collect::<Vec<f32>>();
        let on = bright(VoiceOpts { threshold: false, bright: true, ..VoiceOpts::ON });
        assert!(on.iter().cloned().fold(f32::MAX, f32::min) < 0.45 && on.iter().cloned().fold(0.0, f32::max) > 0.8, "soft then loud: {on:?}");
        let off = bright(VoiceOpts::default());
        assert!(off.iter().all(|b| *b == 0.5), "off: neutral {off:?}");
    }

    /// Needs the default output (the sound is silent: a quiet 220 Hz onset): `cargo test --lib -- --ignored voice_breakdown --nocapture`.
    /// A generated onset 0.5 s after the mic opens goes through the real analysis thread and the real output stream; the
    /// stages (see `lat`) are printed for the straight way and for the way through a 60 Hz screen frame, median of 7 onsets.
    #[test]
    #[ignore = "needs the real output device"]
    fn voice_breakdown_on_the_real_output() {
        let ctx = egui::Context::default();
        let mut live = Live::new(ctx.clone(), None);
        live.tick(true);
        // The onset is 500 ms after the mic opens, plus 0..10 ms: the hop of the analysis is met at every phase.
        let sigs: Vec<(f64, Arc<Vec<f32>>)> = (0..7)
            .map(|k| {
                let ms = 500.0 + k as f64 * 10.0 / 7.0;
                let mut sig = vec![0.0; (ms * RATE as f64 / 1000.0) as usize];
                sig.extend(voice(0.6, 0.2, |_| 220.0));
                (ms, Arc::new(sig))
            })
            .collect();
        for (name, straight) in [("straight into the synth ring", true), ("through a 60 Hz screen frame", false)] {
            let mut runs: Vec<Vec<f64>> = Vec::new();
            for (onset, sig) in &sigs {
                let mut mic = Mic::new();
                mic.fake_source(sig.clone());
                mic.set_notes(true);
                if straight {
                    mic.connect(live.voice_tx());
                }
                mic.set_voice(VoiceOpts::ON);
                let env = Env { ctx: &ctx, device: None };
                mic.activate(true, &env).unwrap();
                let opened = Instant::now();
                let mut next = opened;
                loop {
                    next += Duration::from_micros(16_667);
                    std::thread::sleep(next.saturating_duration_since(Instant::now()));
                    live.tick(true);
                    mic.events(&ctx, true).into_iter().for_each(|e| live.send(e));
                    mic.played();
                    if lat::read(lat::Mark::Heard) > lat::read(lat::Mark::Opened) && lat::read(lat::Mark::Opened) > 0 || opened.elapsed() > Duration::from_secs(3) {
                        break;
                    }
                }
                let stages = lat::stages(*onset);
                mic.activate(false, &env).unwrap();
                live.send(NoteEvent::NoteOff { key: 57 });
                std::thread::sleep(Duration::from_millis(400));
                runs.push(stages.iter().map(|s| s.1).collect());
                lat::value(lat::Mark::Heard, 0);
            }
            eprintln!("-- {name}");
            for (k, (label, _)) in lat::stages(500.0).iter().enumerate() {
                let mut col: Vec<f64> = runs.iter().map(|r| r[k]).collect();
                col.sort_by(f64::total_cmp);
                eprintln!("  {label:<50} {:6.1} ms  (min {:.1}, max {:.1})", col[col.len() / 2], col[0], col[col.len() - 1]);
            }
        }
    }

    #[test]
    fn the_lane_range_ignores_a_stray_reading_and_moves_smoothly_to_a_whistle() {
        let voice: Vec<f32> = (0..300).map(|i| 57.0 + (i % 12) as f32).collect();
        let (mid, span) = follow_range(&mut voice.clone(), None);
        assert!((mid - 62.5).abs() < 1.0 && (12.0..20.0).contains(&span), "a voice: {mid} {span}");
        // One octave error far above does not stretch it (it is under the 95th percentile).
        let mut with_spike = voice.clone();
        with_spike.push(110.0);
        let (m2, s2) = follow_range(&mut with_spike, Some((mid, span)));
        assert!((m2 - mid).abs() < 0.5 && (s2 - span).abs() < 0.5, "a spike moved it: {m2} {s2}");
        // A whistle three octaves up: the range travels there in small steps, never backwards, never in one jump.
        let whistle: Vec<f32> = (0..300).map(|i| 96.0 + (i % 12) as f32).collect();
        let mut at = (mid, span);
        let mut path = vec![at.0];
        for _ in 0..60 {
            at = follow_range(&mut whistle.clone(), Some(at));
            path.push(at.0);
        }
        assert!(path.windows(2).all(|w| w[1] >= w[0] && w[1] - w[0] < 4.0), "steady steps {path:?}");
        assert!((at.0 - 101.5).abs() < 2.0, "it arrived: {}", at.0);
        // Silence: it stays where it was.
        assert_eq!(follow_range(&mut [], Some(at)), at);
    }
}

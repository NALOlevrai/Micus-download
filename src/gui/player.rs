//! Playback through cpal (WASAPI). The audio callback renders straight from an immutable,
//! reference-counted project snapshot; the UI swaps in a new snapshot after each edit through a
//! lock-free ring, and the old one travels back to the UI thread to be freed there. The callback
//! never allocates, frees or locks.
//!
//! The stream runs at the project's sample rate: WASAPI shared mode converts to the device rate
//! itself (cpal opens output streams with AUTOCONVERTPCM), so no resampler runs here.

use super::audio;
use crate::core::{
    edit::{map_position, Change},
    instrument::fx::Limiter,
    log,
    model::{Project, Source, Track},
    record::Zero,
    effects::rack::TAIL_SECS,
    render::{render_track_into, Mixer},
};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use eframe::egui;
use rtrb::{Consumer, Producer, PushError, RingBuffer};
use std::{
    collections::HashSet,
    ops::Range,
    sync::{
        atomic::{
            AtomicBool, AtomicU64,
            Ordering::{Acquire, Relaxed, Release},
        },
        Arc,
    },
};

/// Frames rendered per step inside the callback (buffers are allocated once at this size).
const CHUNK: usize = 4096;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlayState {
    pub pos: u64,
    /// Stop (or wrap, when looping) here.
    pub to: u64,
    /// Wraps back to `looping.start` at `to`.
    pub looping: Option<Range<u64>>,
    pub playing: bool,
}

impl PlayState {
    /// Keeps the place in the audio across an edit (see `map_position`).
    pub fn remap(&mut self, changes: &[Change]) {
        if changes.is_empty() {
            return;
        }
        self.pos = map_position(self.pos, changes);
        self.to = map_position(self.to, changes);
        if let Some(l) = &mut self.looping {
            *l = map_position(l.start, changes)..map_position(l.end, changes);
        }
    }
}

enum Msg {
    /// The new state and its number (see `Shared::seq`).
    Start(PlayState, u64),
    Loop(Option<Range<u64>>, u64),
    /// With a mixer when a track that had no effects has some.
    Project(Arc<Project>, Vec<Change>, Option<Box<Mixer>>),
}

#[derive(Default)]
struct Shared {
    pos: AtomicU64,
    playing: AtomicBool,
    rebuild: AtomicBool,
    /// The last `Start` the callback applied: until it is the last one sent, `pos`/`playing`
    /// are from an older state (a callback running while the UI paused would undo the pause).
    seq: AtomicU64,
    /// When project frame 0 is heard in the current play (overdub latency compensation).
    heard: Zero,
    /// Nothing has been heard for a while: the stream can be paused (a pause lets its fade-out reach the speaker first).
    quiet: AtomicBool,
}

/// Lives inside the audio callback.
struct Engine {
    rx: Consumer<Msg>,
    trash: Producer<Msg>,
    shared: Arc<Shared>,
    project: Arc<Project>,
    st: PlayState,
    buf: Vec<Vec<f32>>,
    out_ch: usize,
    seq: u64,
    /// Frames of a seek/start fade (5 ms).
    fade: usize,
    /// Frames of the new position faded in so far (`fade` = done).
    ramp: usize,
    /// The old position's next `tail_len` frames, already faded out: mixed in while `ramp` runs.
    tail: Vec<Vec<f32>>,
    /// The fade is made before the tracks' effects, which go on through it (a loop, an edit). Else after them, and they start anew (a jump, a start).
    before: bool,
    mixer: Mixer,
    tail_len: usize,
    /// Scratch for `dip`: the `fade` frames past the loop end.
    probe: Vec<Vec<f32>>,
    /// Silent frames given since the last sound.
    silent: usize,
    /// The one of the export (see `render::Chunks`).
    limiter: Limiter,
}

impl Engine {
    fn new(rx: Consumer<Msg>, trash: Producer<Msg>, shared: Arc<Shared>, project: Arc<Project>, st: PlayState, out_ch: usize, seq: u64) -> Self {
        let buf = (0..project.channels).map(|_| Vec::with_capacity(CHUNK)).collect();
        let fade = (project.sample_rate as usize / 200).clamp(1, CHUNK);
        let tail = (0..project.channels).map(|_| Vec::with_capacity(fade)).collect();
        let probe = (0..project.channels).map(|_| Vec::with_capacity(fade)).collect();
        let limiter = Limiter::master(project.sample_rate as f32);
        let mixer = Mixer::new(&project, project.channels as usize, CHUNK);
        Engine { mixer, before: false, limiter, rx, trash, shared, project, st, buf, out_ch, seq, fade, ramp: fade, tail, tail_len: 0, probe, silent: 0 }
    }

    /// Applies a new state. A jump while playing crossfades from the old position (it keeps playing
    /// for `fade` frames, fading out) to the new one, or to silence for a pause; a start from silence just fades in.
    fn begin(&mut self, st: PlayState) {
        let jump = self.st.playing && (!st.playing || st.pos != self.st.pos);
        if !jump {
            (self.tail_len, self.before) = (0, false);
        } else {
            self.fade_out(if st.playing { self.fade.min(self.st.to.saturating_sub(self.st.pos) as usize) } else { self.fade });
        }
        self.ramp = if jump || st.playing && !self.st.playing { 0 } else { self.fade };
        if !self.st.playing && self.tail_len <= self.ramp {
            self.limiter = Limiter::master(self.project.sample_rate as f32); // from silence: as the export starts
        }
        self.st = st;
    }

    /// Keeps the old place playing: what would be heard in its next `n` frames (a fade that was still running included), fading out, gets mixed over the
    /// fade-in of the new place. The effects start anew there.
    fn fade_out(&mut self, n: usize) {
        self.mix(n);
        for (t, b) in self.tail.iter_mut().zip(&self.buf) {
            t.clear(); // within capacity: no allocation
            t.extend(b.iter().enumerate().map(|(i, x)| x * (1.0 - i as f32 / self.fade as f32)));
        }
        self.mixer.reset();
        (self.tail_len, self.before, self.ramp) = (n, false, 0);
    }

    /// The same for a place or an edit the effects go on through: what they would get fades out before them.
    fn fade_out_before(&mut self) {
        // If a fade-in was still running, the old audio is only at `ramp / fade` of full level.
        let (level, fade) = (self.ramp as f32 / self.fade as f32, self.fade as f32);
        self.mixer.keep(&self.project, self.st.pos, self.fade, &mut self.tail, |i| level * (1.0 - i as f32 / fade));
        (self.tail_len, self.before, self.ramp) = (self.fade, true, 0);
    }

    /// Renders the next `n` frames into `buf`, through the fades and the tracks' effects.
    fn mix(&mut self, n: usize) {
        for b in &mut self.buf {
            b.resize(n, 0.0); // within capacity: no allocation
        }
        let wraps = self.wrap().is_some();
        let Engine { mixer, project, st, buf, probe, tail, tail_len, fade, ramp, before, .. } = self;
        let p: &Project = project;
        mixer.render_with(p, st.pos, buf, &mut |track, b| {
            if wraps {
                dip(p, track.map(|t| t.0), st, probe, *fade, b);
            }
            if *before {
                crossfade(b, track.map_or(&tail[..], |t| t.1), *tail_len, *ramp, *fade);
            }
        });
        self.fade_after();
    }

    /// The fade that comes after the effects.
    fn fade_after(&mut self) {
        if !self.before {
            crossfade(&mut self.buf, &self.tail, self.tail_len, self.ramp, self.fade);
        }
        self.ramp = (self.ramp + self.buf.first().map_or(0, Vec::len)).min(self.fade);
    }

    /// The loop, when playback wraps at `to`.
    fn wrap(&self) -> Option<Range<u64>> {
        self.st.looping.clone().filter(|l| l.start < l.end && l.start < self.st.to)
    }

    /// `playback_ns`: when the first frame of `data` reaches the speaker (audio clock).
    fn fill(&mut self, data: &mut [f32], playback_ns: u128) {
        while let Ok(msg) = self.rx.pop() {
            let back = match msg {
                Msg::Start(st, seq) => {
                    self.begin(st);
                    self.seq = seq;
                    self.shared.heard.clear();
                    continue;
                }
                Msg::Loop(l, to) => {
                    self.st.looping = l;
                    self.st.to = to;
                    continue;
                }
                Msg::Project(p, changes, mut mixer) => {
                    // A mute, a volume, a deleted block: the old mix fades out under the new one.
                    if self.st.playing && self.ramp == self.fade {
                        self.fade_out_before();
                    }
                    self.st.remap(&changes);
                    if let Some(m) = &mut mixer {
                        m.take_over(&mut self.mixer);
                        std::mem::swap(&mut **m, &mut self.mixer);
                    }
                    Msg::Project(std::mem::replace(&mut self.project, p), changes, mixer)
                }
            };
            // The UI frees it. A full ring (the UI stopped draining) leaks rather than freeing here.
            if let Err(PushError::Full(m)) = self.trash.push(back) {
                std::mem::forget(m);
            }
        }
        if self.st.playing && self.st.pos < self.st.to {
            self.shared.heard.set(playback_ns, self.st.pos, self.project.sample_rate);
        }
        let frames = data.len() / self.out_ch.max(1);
        let mut done = 0;
        while done < frames && self.st.playing {
            // At the end of the song the echoes and the rooms of the tracks ring on, as in the export.
            let over = self.st.pos >= self.st.to;
            let rings = over && self.st.to >= self.project.len() && self.mixer.rings() && self.st.pos < self.st.to + TAIL_SECS * self.project.sample_rate as u64;
            if over && !(rings && self.wrap().is_none()) {
                match self.wrap() {
                    Some(l) => {
                        // The audio past the loop end fades out under the start fading in; the tracks' effects go on.
                        self.fade_out_before();
                        self.st.pos = l.start;
                    }
                    None => {
                        self.fade_out(self.fade);
                        self.st.playing = false;
                        break;
                    }
                }
            }
            let left = if self.st.pos < self.st.to { (self.st.to - self.st.pos) as usize } else { CHUNK };
            let n = (frames - done).min(left).min(CHUNK);
            self.mix(n);
            self.limiter.run(&mut self.buf);
            let out = &mut data[done * self.out_ch..(done + n) * self.out_ch];
            write_interleaved(&self.buf, out, self.out_ch);
            self.st.pos += n as u64;
            done += n;
        }
        // Stopped: what was heard fades out.
        let n = if self.st.playing { 0 } else { self.tail_len.saturating_sub(self.ramp).min(frames - done) };
        if n > 0 {
            for b in &mut self.buf {
                b.clear();
                b.resize(n, 0.0); // within capacity: no allocation
            }
            self.fade_after();
            self.limiter.run(&mut self.buf);
            write_interleaved(&self.buf, &mut data[done * self.out_ch..(done + n) * self.out_ch], self.out_ch);
            done += n;
        }
        data[done * self.out_ch..].fill(0.0);
        self.silent = if done > 0 { 0 } else { self.silent + frames };
        // 100 ms: more than a device holds between the callback and the speaker.
        self.shared.quiet.store(self.silent > self.project.sample_rate as usize / 10, Relaxed);
        // (While the end rings on the playhead waits there.)
        self.shared.pos.store(if self.st.playing { self.st.pos.min(self.st.to) } else { self.st.pos }, Relaxed);
        self.shared.playing.store(self.st.playing, Relaxed);
        self.shared.seq.store(self.seq, Release);
    }
}

/// Fades `buf` in, and `tail` (`len` frames of the old place) out, from `ramp` frames of a fade of `fade` on.
fn crossfade(buf: &mut [Vec<f32>], tail: &[Vec<f32>], len: usize, ramp: usize, fade: usize) {
    for (b, t) in buf.iter_mut().zip(tail) {
        for (i, x) in b.iter_mut().enumerate().take(fade - ramp) {
            *x *= (ramp + i) as f32 / fade as f32;
            if let Some(old) = t.get(ramp + i).filter(|_| ramp + i < len) {
                *x += old;
            }
        }
    }
}

/// The last `fade` frames before the loop end fade out when only silence follows it (the end of the sound, a gap): the wrap crossfade has nothing to
/// blend with there, so the audio would drop to 0. `track`: `buf` is that one's, else that of the tracks without effects.
fn dip(p: &Project, track: Option<&Track>, st: &PlayState, probe: &mut [Vec<f32>], fade: usize, buf: &mut [Vec<f32>]) {
    let from = st.to.saturating_sub(fade as u64);
    let n = buf.first().map_or(0, Vec::len);
    if st.pos + n as u64 <= from {
        return;
    }
    let mut heard = |t: &Track| {
        probe.iter_mut().for_each(|p| p.resize(fade, 0.0)); // within capacity: no allocation
        render_track_into(t, p.sample_rate, st.to, probe);
        probe.iter().flatten().any(|&x| x != 0.0)
    };
    if match track {
        Some(t) => heard(t),
        None => p.tracks.iter().enumerate().any(|(i, t)| p.audible(i) && t.fx.0.is_empty() && heard(t)),
    } {
        return;
    }
    for i in (from.saturating_sub(st.pos) as usize)..n {
        let g = st.to.saturating_sub(st.pos + i as u64) as f32 / fade as f32;
        for b in buf.iter_mut() {
            b[i] *= g;
        }
    }
}

/// Project channels to device channels: mono goes to every speaker, stereo to the first two,
/// stereo on a mono device is averaged.
fn write_interleaved(buf: &[Vec<f32>], out: &mut [f32], out_ch: usize) {
    let n = buf.first().map_or(0, Vec::len);
    for f in 0..n {
        let frame = &mut out[f * out_ch..(f + 1) * out_ch];
        match (buf.len(), out_ch) {
            (1, _) => frame.fill(buf[0][f]),
            (_, 1) => frame[0] = (buf[0][f] + buf[1][f]) * 0.5,
            _ => {
                for (c, s) in frame.iter_mut().enumerate() {
                    *s = buf.get(c).map_or(0.0, |ch| ch[f]);
                }
            }
        }
    }
}

/// The output: a cpal stream, or in the GUI tests a silent clock that runs the same engine.
enum Stream {
    Cpal(cpal::Stream),
    #[cfg(test)]
    Null(null::Clock),
}

impl Stream {
    fn play(&self) -> Result<(), String> {
        match self {
            Stream::Cpal(s) => s.play().map_err(|e| e.to_string()),
            #[cfg(test)]
            Stream::Null(c) => {
                c.run(true);
                Ok(())
            }
        }
    }

    fn pause(&self) {
        match self {
            Stream::Cpal(s) => drop(s.pause()),
            #[cfg(test)]
            Stream::Null(c) => c.run(false),
        }
    }
}

struct Out {
    stream: Stream,
    tx: Producer<Msg>,
    trash: Consumer<Msg>,
    rate: u32,
    channels: u16,
    /// `Some` when built on the Windows default device: rebuilt if the default changes.
    default_id: Option<cpal::DeviceId>,
    running: bool,
    /// The tracks its engine runs effects for.
    racks: Vec<u64>,
}

pub struct Player {
    ctx: egui::Context,
    shared: Arc<Shared>,
    out: Option<Out>,
    project: Option<Arc<Project>>,
    /// UI copy of the engine state (pos/playing refreshed from the callback).
    st: PlayState,
    /// Output device name; `None` = Windows default.
    device: Option<String>,
    /// Number of the last `Msg::Start` sent.
    sent: u64,
    /// GUI tests: no sound card, a silent clock plays instead.
    #[cfg(test)]
    silent: bool,
}

impl Player {
    pub fn new(ctx: egui::Context, device: Option<String>) -> Self {
        Player { ctx, shared: Arc::default(), out: None, project: None, st: PlayState::default(), device, sent: 0, #[cfg(test)] silent: false }
    }

    #[cfg(test)]
    pub fn silent(ctx: egui::Context) -> Self {
        Player { silent: true, ..Player::new(ctx, None) }
    }

    /// GUI tests: the song as it is played.
    #[cfg(test)]
    pub fn snapshot(&self) -> &Project {
        self.project.as_ref().expect("a song")
    }

    pub fn is_playing(&self) -> bool {
        self.st.playing
    }

    pub fn pos(&self) -> u64 {
        self.st.pos
    }

    /// When project frame 0 is (or was) heard in the current play, on the audio clock (see `Zero`);
    /// `None` until the callback has played the last `start`, or when it had nothing to play.
    pub fn heard(&self) -> Option<i64> {
        (self.out.is_some() && self.shared.seq.load(Acquire) == self.sent).then(|| self.shared.heard.get()).flatten()
    }

    /// New snapshot after an edit (or a new file). Playback keeps going at the mapped place.
    pub fn set_project(&mut self, p: Option<Arc<Project>>, changes: &[Change]) {
        self.sync();
        self.st.remap(changes);
        // A paused stream never runs its callback, so its engine would keep the old snapshot (and
        // audio only it still holds, e.g. a source an effect is reusing) alive: reopen it instead.
        let frees = !self.st.playing
            && matches!((&self.project, &p), (Some(old), Some(new)) if {
                let kept: HashSet<*const Source> = new.uses().map(Arc::as_ptr).collect();
                old.uses().any(|s| s.is_loaded() && !kept.contains(&Arc::as_ptr(s)))
            });
        let same_format = !frees && matches!((&self.out, &p), (Some(o), Some(p)) if o.rate == p.sample_rate && o.channels == p.channels);
        self.project = p;
        if self.project.is_none() {
            self.out = None;
            self.st = PlayState::default();
            self.shared.playing.store(false, Relaxed);
            return;
        }
        // A paused stream never drains its queue: keep a slot for the next Start, else open a fresh engine.
        let queued = same_format
            && self.out.as_mut().zip(self.project.clone()).is_some_and(|(o, p)| {
                let mixer = Mixer::grown(&o.racks, &p, o.channels as usize, CHUNK).map(Box::new);
                let racks = mixer.as_ref().map(|m| m.tracks());
                let sent = o.tx.slots() > 1 && o.tx.push(Msg::Project(p, changes.to_vec(), mixer)).is_ok();
                if let Some(r) = racks.filter(|_| sent) {
                    o.racks = r;
                }
                sent
            });
        if !queued {
            self.out = None;
            let r = if self.st.playing { self.start(self.st.clone()) } else { self.ensure_out() }; // opened now: Space plays at once
            if let Err(e) = r {
                log::line(&format!("playback: {e}"));
            }
        }
    }

    /// Starts (or restarts) playback with `st` (`playing` is forced on).
    pub fn start(&mut self, mut st: PlayState) -> Result<(), String> {
        st.playing = true;
        self.ensure_out()?;
        self.send(st.clone());
        let o = self.out.as_mut().unwrap();
        if !o.running {
            o.stream.play().map_err(|e| format!("Can't start playback: {e}"))?;
            o.running = true;
        }
        self.st = st;
        Ok(())
    }

    pub fn pause(&mut self) {
        self.sync();
        self.st.playing = false;
        self.send(self.st.clone()); // the engine fades out, then `tick` pauses the stream
        self.ctx.request_repaint();
    }

    fn send(&mut self, st: PlayState) {
        if let Some(o) = &mut self.out
            && o.tx.push(Msg::Start(st, self.sent + 1)).is_ok()
        {
            self.sent += 1;
        }
    }

    /// The stop point and loop range the player has (what `set_loop` last set).
    pub fn bounds(&self) -> (u64, Option<Range<u64>>) {
        (self.st.to, self.st.looping.clone())
    }

    pub fn set_loop(&mut self, looping: Option<Range<u64>>, to: u64) {
        if let Some(o) = &mut self.out
            && o.tx.slots() > 1
            && o.tx.push(Msg::Loop(looping.clone(), to)).is_ok()
        {
            // Only when sent: `bounds` then differs and the caller retries on a full ring.
            self.st.looping = looping;
            self.st.to = to;
        }
    }

    /// Tests: the flag a Windows default-device change raises (see `tick`).
    #[cfg(test)]
    pub fn simulate_device_change(&self) {
        self.shared.rebuild.store(true, Relaxed);
    }

    pub fn set_device(&mut self, device: Option<String>) {
        self.device = device;
        self.restart_output();
    }

    /// Call every frame. Returns true when playback reached its end by itself.
    pub fn tick(&mut self) -> bool {
        if let Some(o) = &mut self.out {
            while o.trash.pop().is_ok() {}
        }
        if self.shared.rebuild.swap(false, Relaxed) {
            log::line("playback: output device changed, reopening");
            self.restart_output();
        }
        let was = self.st.playing;
        self.sync();
        if self.st.playing {
            self.ctx.request_repaint();
        } else if let Some(o) = self.out.as_mut().filter(|o| o.running) {
            if self.shared.seq.load(Acquire) == self.sent && self.shared.quiet.load(Relaxed) {
                o.stream.pause();
                o.running = false;
            } else {
                self.ctx.request_repaint();
            }
        }
        was && !self.st.playing
    }

    fn sync(&mut self) {
        if self.out.is_some() && self.shared.seq.load(Acquire) == self.sent {
            self.st.pos = self.shared.pos.load(Relaxed);
            self.st.playing = self.shared.playing.load(Relaxed);
        }
    }

    fn restart_output(&mut self) {
        self.sync();
        self.out = None;
        if self.st.playing {
            let st = self.st.clone();
            if let Err(e) = self.start(st) {
                log::line(&format!("playback: {e}"));
                self.st.playing = false;
            }
        }
    }

    fn ensure_out(&mut self) -> Result<(), String> {
        // The default device may have changed while the stream was paused.
        if let Some(id) = self.out.as_ref().and_then(|o| o.default_id.clone())
            && audio::run(|| cpal::default_host().default_output_device()?.id().ok()).ok().flatten() != Some(id)
        {
            self.out = None;
        }
        if self.out.is_some() {
            return Ok(());
        }
        let project = self.project.clone().ok_or("Nothing to play")?;
        let (device, st, sent, shared, ctx) = (self.device.clone(), self.st.clone(), self.sent, self.shared.clone(), self.ctx.clone());
        #[cfg(test)]
        if self.silent {
            self.out = Some(null::open(project, st, sent, shared, ctx));
            return Ok(());
        }
        self.out = Some(audio::run_retry(move || open_out(device.clone(), project.clone(), st.clone(), sent, shared.clone(), ctx.clone()))?);
        Ok(())
    }
}

/// Opens the output stream (paused) on the audio thread.
fn open_out(device: Option<String>, project: Arc<Project>, st: PlayState, sent: u64, shared: Arc<Shared>, ctx: egui::Context) -> Result<Out, String> {
    let host = cpal::default_host();
    let chosen = device.and_then(|name| host.output_devices().ok()?.find(|d| d.to_string() == name));
    let is_default = chosen.is_none();
    let dev = chosen.or_else(|| host.default_output_device()).ok_or("No audio output device found")?;
    let def = dev.default_output_config().map_err(|e| format!("{dev}: {e}"))?;
    let out_ch = def.channels().max(1);
    let config = cpal::StreamConfig { channels: out_ch, sample_rate: project.sample_rate, buffer_size: cpal::BufferSize::Default };
    let (tx, rx) = RingBuffer::new(64);
    let (trash_tx, trash) = RingBuffer::new(256);
    let mut engine = Engine::new(rx, trash_tx, shared.clone(), project.clone(), st, out_ch as usize, sent);
    let racks = engine.mixer.tracks();
    let stream = dev
        .build_output_stream::<f32, _, _>(
            config,
            move |data: &mut [f32], info: &cpal::OutputCallbackInfo| engine.fill(data, info.timestamp().playback.as_nanos()),
            move |e: cpal::Error| {
                log::line(&format!("playback stream: {e}"));
                if matches!(e.kind(), cpal::ErrorKind::StreamInvalidated | cpal::ErrorKind::DeviceNotAvailable) {
                    shared.rebuild.store(true, Relaxed);
                    ctx.request_repaint();
                }
            },
            None,
        )
        .map_err(|e| format!("Can't open {dev} at {} Hz: {e}", project.sample_rate))?;
    let stream = Stream::Cpal(stream);
    let default_id = if is_default { dev.id().ok() } else { None };
    Ok(Out { stream, tx, trash, rate: project.sample_rate, channels: project.channels, default_id, running: false, racks })
}

/// (Windows default device name, every output device name).
pub fn output_devices() -> (Option<String>, Vec<String>) {
    audio::run(|| {
        let host = cpal::default_host();
        let default = host.default_output_device().map(|d| d.to_string());
        let all = host.output_devices().map(|it| it.map(|d| d.to_string()).collect()).unwrap_or_default();
        (default, all)
    })
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{edit, effects::allocations, model::{Source, SourceInfo}};

    fn project() -> Arc<Project> {
        let data = vec![(0..10_000).map(|i| i as f32 / 10_000.0).collect()];
        Arc::new(Project::from_source(Arc::new(Source::new(8000, data, SourceInfo::default()))))
    }

    fn engine(p: Arc<Project>, st: PlayState) -> (Engine, Producer<Msg>, Consumer<Msg>) {
        let (tx, rx) = RingBuffer::new(8);
        let (ttx, trx) = RingBuffer::new(8);
        (Engine::new(rx, ttx, Arc::default(), p, st, 2, 0), tx, trx)
    }

    #[test]
    fn the_callback_says_which_start_it_applied() {
        let (mut e, mut tx, _t) = engine(project(), PlayState { pos: 0, to: 10_000, looping: None, playing: true });
        assert!(tx.push(Msg::Start(PlayState { pos: 500, to: 10_000, looping: None, playing: false }, 3)).is_ok());
        e.fill(&mut [0.0; 64], 0);
        assert_eq!((e.shared.seq.load(Acquire), e.shared.playing.load(Relaxed), e.shared.pos.load(Relaxed)), (3, false, 500));
    }

    /// E10: what is played is what is exported, a mix past full scale included.
    #[test]
    fn a_mix_past_full_scale_plays_as_it_is_exported() {
        let x: Vec<f32> = (0..20_000).map(|i| (i as f32 * 0.05).sin() * if i < 9000 { 0.4 } else { 0.9 }).collect();
        let mut p = Project::from_source(Arc::new(Source::new(8000, vec![x], SourceInfo::default())));
        p.tracks.push(p.tracks[0].clone());
        let p = Arc::new(p);
        let mut chunks = crate::core::render::Chunks::new(&p, 0..20_000, 700);
        let mut file = Vec::new();
        while let Some(c) = chunks.next_chunk() {
            file.extend_from_slice(&c[0]);
        }
        let (mut e, mut tx, _t) = engine(p.clone(), PlayState { pos: 0, to: 20_000, looping: None, playing: false });
        tx.push(Msg::Start(PlayState { pos: 0, to: 20_000, looping: None, playing: true }, 1)).unwrap();
        let mut out = vec![0.0f32; 40_000];
        out.chunks_mut(960).for_each(|c| e.fill(c, 0));
        let heard: Vec<f32> = out.chunks(2).map(|f| f[0]).collect();
        assert!(file.iter().all(|x| x.abs() <= 1.000_001) && file[9000..].iter().any(|x| x.abs() > 0.99));
        assert!(heard[100..19_900] == file[100..19_900], "after the 5 ms the start fades in");
    }

    /// A tone that stops half a second before the end of the song, with `fx` on its track (and a second track without any).
    fn with_fx(rate: u32, secs: f32, fx: &[(&str, f32)]) -> Project {
        let n = (secs * rate as f32) as usize;
        let tone = |hz: f32, to: usize| vec![(0..n).map(|i| if i < to { (i as f32 * hz * std::f32::consts::TAU / rate as f32).sin() * 0.4 } else { 0.0 }).collect::<Vec<f32>>(); 2];
        let mut p = Project::from_source(Arc::new(Source::new(rate, tone(200.0, n), SourceInfo::default())));
        p.tracks.push(Project::from_source(Arc::new(Source::new(rate, tone(90.0, n / 2), SourceInfo::default()))).tracks.remove(0));
        fx.iter().for_each(|(k, v)| p.tracks[0].fx.set(k, vec![*v]));
        [("eq", vec![6.0, -4.0, 3.0]), ("compressor", vec![60.0]), ("pump", vec![50.0, 130.0])].into_iter().filter(|_| fx.len() > 2).for_each(|(k, v)| p.tracks[0].fx.set(k, v));
        p
    }

    fn exported(p: &Project) -> Vec<[f32; 2]> {
        let mut chunks = crate::core::render::Chunks::new(p, 0..p.len(), 700);
        let mut out = Vec::new();
        while let Some(c) = chunks.next_chunk() {
            out.extend(c[0].iter().zip(&c[1]).map(|(l, r)| [*l, *r]));
        }
        out
    }

    fn played(e: &mut Engine, frames: usize) -> Vec<[f32; 2]> {
        let mut out = vec![0.0f32; frames * 2];
        out.chunks_mut(960).for_each(|c| e.fill(c, 0));
        out.chunks(2).map(|f| [f[0], f[1]]).collect()
    }

    const ALL: [(&str, f32); 3] = [("drive", 30.0), ("echo", 60.0), ("reverb", 40.0)];

    /// The tracks' effects are heard as they are exported, sample for sample, down to the end of their echoes.
    #[test]
    fn a_track_with_effects_plays_as_it_is_exported() {
        let mut p = with_fx(8000, 2.0, &ALL);
        (p.tracks[0].volume_db, p.tracks[0].pan) = (-3.0, 0.4);
        let file = exported(&p);
        assert!(file.len() > 17_000 && file.len() < 8000 * 7, "the echoes ring on past the end: {}", file.len());
        assert!(file.last().unwrap().iter().any(|x| x.abs() > 0.001) && file[17_000..].iter().flatten().any(|x| x.abs() > 0.01));
        let st = PlayState { pos: 0, to: 16_000, looping: None, playing: true };
        let (mut e, mut tx, _t) = engine(Arc::new(p), PlayState { playing: false, ..st.clone() });
        tx.push(Msg::Start(st, 1)).unwrap();
        let heard = played(&mut e, file.len() + 8000);
        assert!(heard[40..file.len()] == file[40..], "after the 5 ms the start fades in");
        assert!(heard[file.len()..].iter().flatten().all(|x| x.abs() <= 0.001) && !e.st.playing, "then it is over");
        assert_eq!(e.shared.pos.load(Relaxed), e.st.pos);
    }

    /// An edit and a pause (or two jumps) in one callback: no click, and the next start is as an export, with nothing left of the old sound.
    #[test]
    fn an_edit_and_a_stop_at_once_leave_nothing_behind() {
        let mut p = with_fx(8000, 2.0, &ALL);
        p.tracks.iter_mut().for_each(|t| t.volume_db = -9.0);
        let file = exported(&p);
        let st = |pos: u64, playing: bool| PlayState { pos, to: 16_000, looping: (pos > 15_000).then_some(0..16_000), playing };
        for stops in [vec![st(9000, false)], vec![st(3000, true), st(5000, true), st(9000, false)], vec![st(15_990, true), st(15_990, false)]] {
            let (mut e, mut tx, _t) = engine(Arc::new(p.clone()), st(0, false));
            tx.push(Msg::Start(st(0, true), 1)).unwrap();
            played(&mut e, 9000);
            let mut edited = p.clone();
            edited.tracks[0].fx.toggle("drive");
            assert!(tx.push(Msg::Project(Arc::new(edited), Vec::new(), None)).is_ok());
            assert!(tx.push(Msg::Project(Arc::new(p.clone()), Vec::new(), None)).is_ok());
            stops.into_iter().for_each(|s| tx.push(Msg::Start(s, 2)).unwrap());
            let end = played(&mut e, 960);
            assert!(end.windows(2).all(|w| (w[0][0] - w[1][0]).abs() < 0.12) && end[480..].iter().flatten().all(|x| *x == 0.0), "it fades out");
            tx.push(Msg::Start(st(0, true), 3)).unwrap();
            assert!(played(&mut e, 8000)[40..] == file[40..8000], "nothing of before");
        }
    }

    /// Nothing done to the effects while they play makes a step in the sound.
    #[test]
    fn a_knob_a_bypass_an_order_a_loop_and_a_seek_do_not_click() {
        let rate = 48_000u32;
        // How sharply the wave turns: a step of the sound stands far out of it, however loud the sound.
        let turn = |x: &[[f32; 2]]| x.windows(3).flat_map(|w| [0, 1].map(|c| (w[0][c] - 2.0 * w[1][c] + w[2][c]).abs())).fold(0.0, f32::max);
        let honest = |p: &Project| turn(&exported(p));
        let mut base = with_fx(rate, 1.6, &ALL);
        base.tracks.iter_mut().for_each(|t| t.volume_db = -9.0); // under the limiter
        let base = base;
        let change = |f: &dyn Fn(&mut Project)| {
            let mut p = base.clone();
            f(&mut p);
            p
        };
        let on = |p: &mut Project, k: &str, on: bool| p.tracks[0].fx.0.iter_mut().filter(|s| s.key == k).for_each(|s| s.on = on);
        let cases: Vec<(&str, Vec<Project>)> = vec![
            ("knob", (0..=10).map(|i| change(&|p| p.tracks[0].fx.set("drive", vec![30.0 + 7.0 * i as f32]))).collect()),
            ("knob to 0", vec![change(&|p| p.tracks[0].fx.set("drive", vec![0.0])), base.clone()]),
            ("bypass", vec![change(&|p| on(p, "drive", false)), base.clone(), change(&|p| on(p, "echo", false)), base.clone()]),
            ("eq", (0..=10).map(|i| change(&|p| p.tracks[0].fx.set("eq", vec![6.0 - 2.4 * i as f32, 1.8 * i as f32, -1.8 * i as f32]))).collect()),
            ("pump", (0..=10).map(|i| change(&|p| p.tracks[0].fx.set("pump", vec![100.0 - 5.0 * i as f32, 60.0 + 17.0 * i as f32]))).collect()),
            ("compressor", (0..=10).map(|i| change(&|p| p.tracks[0].fx.set("compressor", vec![10.0 * i as f32]))).collect()),
            ("order", vec![change(&|p| p.tracks[0].fx.arrange(&["reverb", "echo", "drive"])), base.clone()]),
            ("one off", vec![change(&|p| p.tracks[0].fx.remove("echo")), base.clone()]),
            ("all off", vec![change(&|p| p.tracks[0].fx = Default::default()), base.clone()]),
            ("track gone", vec![change(&|p| drop(p.tracks.remove(0)))]),
            ("mute", vec![change(&|p| p.tracks[0].mute = true), base.clone()]),
            ("first one", vec![change(&|p| p.tracks[1].fx.set("reverb", vec![80.0]))]),
        ];
        let (base, honest) = (&base, &honest);
        std::thread::scope(|s| cases.into_iter().for_each(|(name, steps)| drop(s.spawn(move || {
            let limit = steps.iter().chain([base]).map(honest).fold(0.0, f32::max) * 2.0;
            let st = PlayState { pos: 0, to: base.len(), looping: None, playing: true };
            let (mut e, mut tx, _t) = engine(Arc::new(base.clone()), PlayState { playing: false, ..st.clone() });
            tx.push(Msg::Start(st, 1)).unwrap();
            let mut heard = played(&mut e, 30_720);
            let mut have = e.mixer.tracks();
            for p in steps {
                let mixer = Mixer::grown(&have, &p, 2, CHUNK).map(Box::new);
                have = mixer.as_ref().map_or(have, |m| m.tracks());
                assert!(tx.push(Msg::Project(Arc::new(p), Vec::new(), mixer)).is_ok());
                let mut more = vec![0.0f32; 3840];
                assert_eq!(allocations(|| more.chunks_mut(960).for_each(|c| e.fill(c, 0))), 0, "{name}: the callback takes no memory");
                heard.extend(more.chunks(2).map(|f| [f[0], f[1]]));
            }
            heard.extend(played(&mut e, 19_200));
            let step = turn(&heard);
            println!("{name}: {step} against {limit}");
            assert!(step < limit, "{name}: {step} against {limit}");
        }))));
        // The loop goes back with the echo still there; a seek starts anew. Neither clicks.
        let limit = honest(base) * 2.0;
        for (looping, jump) in [(Some(0..30_000), None), (None, Some(50_000))] {
            let to = looping.as_ref().map_or(base.len(), |l: &Range<u64>| l.end);
            let st = PlayState { pos: 0, to, looping, playing: true };
            let (mut e, mut tx, _t) = engine(Arc::new(base.clone()), PlayState { playing: false, ..st.clone() });
            tx.push(Msg::Start(st, 1)).unwrap();
            let mut heard = played(&mut e, 29_760);
            if let Some(pos) = jump {
                tx.push(Msg::Start(PlayState { pos, to, looping: None, playing: true }, 2)).unwrap();
            }
            heard.extend(played(&mut e, 14_400));
            let step = turn(&heard);
            assert!(step < limit, "{jump:?}: {step} against {limit}");
            if let Some(pos) = jump {
                let anew = {
                    let mut chunks = crate::core::render::Chunks::new(base, pos..base.len(), 960);
                    chunks.next_chunk().unwrap()[0].clone()
                };
                let off = heard[29_760 + 240..][..700].iter().zip(&anew[240..]).map(|(h, a)| (h[0] - a).abs()).fold(0.0, f32::max);
                assert!(off < 1e-4, "after a jump, what an export from there gives: {off}");
            }
        }
    }

    #[test]
    fn seeking_and_starting_do_not_click() {
        let rate = 48_000;
        let sine: Vec<f32> = (0..rate).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin()).collect();
        let p = Arc::new(Project::from_source(Arc::new(Source::new(rate as u32, vec![sine], SourceInfo::default()))));
        let (mut e, mut tx, _t) = engine(p, PlayState { pos: 0, to: rate as u64, looping: None, playing: false });
        let step = 440.0 * std::f32::consts::TAU / rate as f32; // largest honest sample-to-sample change
        let mut out = Vec::new();
        let mut run = |e: &mut Engine, pos: u64| {
            tx.push(Msg::Start(PlayState { pos, to: rate as u64, looping: None, playing: true }, 1)).unwrap();
            let mut buf = [0.0f32; 240 * 2];
            e.fill(&mut buf, 0);
            out.extend(buf.chunks(2).map(|f| f[0]));
        };
        run(&mut e, 0);
        // Fast scrub: a seek to a different phase every 240 frames (5 ms), i.e. a seek per fade.
        for k in 0..6u64 {
            run(&mut e, 10_007 + k * 3_331);
        }
        assert!(out[0].abs() < step, "starts from silence");
        let jump = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(jump < step * 2.0, "largest sample step {jump}, a plain sine moves {step}");
        assert!(out.iter().any(|x| x.abs() > 0.5), "the scrub does not stutter into silence");
    }

    #[test]
    fn a_pause_a_stop_and_a_mute_do_not_click() {
        let rate = 48_000;
        let step = 440.0 * std::f32::consts::TAU / rate as f32;
        let sine: Vec<f32> = (0..rate).map(|i| (i as f32 * step).sin() * 0.8).collect();
        let p = Arc::new(Project::from_source(Arc::new(Source::new(rate as u32, vec![sine], SourceInfo::default()))));
        let mut muted = (*p).clone();
        muted.tracks[0].mute = true;
        // 1 118 frames in: a peak of the sine.
        let playing = PlayState { pos: 0, to: rate as u64, looping: None, playing: true };
        for (name, to, msg) in [
            ("pause", rate as u64, Some(Msg::Start(PlayState { pos: 1118, playing: false, ..playing.clone() }, 1))),
            ("stop point", 1118, None),
            ("mute", rate as u64, Some(Msg::Project(Arc::new(muted), Vec::new(), None))),
        ] {
            let (mut e, mut tx, _t) = engine(p.clone(), PlayState { to, ..playing.clone() });
            let mut out = vec![0.0f32; 1118 * 2];
            e.fill(&mut out, 0);
            if let Some(m) = msg {
                assert!(tx.push(m).is_ok());
            }
            let mut after = vec![9.0f32; 480 * 2];
            e.fill(&mut after, 0);
            assert!(out[2234].abs() > 0.3, "{name}: the sound is loud there");
            out.extend(after);
            let jump = out.chunks(2).map(|f| f[0]).collect::<Vec<_>>().windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
            assert!(jump < step * 1.5, "{name}: largest sample step {jump}, a plain sine moves {step}");
            assert_eq!(out[out.len() - 1], 0.0, "{name}: silent after the fade");
        }
    }

    #[test]
    fn plays_stops_at_end_and_loops() {
        let (mut e, _tx, _t) = engine(project(), PlayState { pos: 100, to: 150, looping: None, playing: true });
        let mut out = vec![1.0; 200];
        e.fill(&mut out, 0);
        assert_eq!(out[0], out[1]); // mono to both speakers
        assert_eq!(out[0], 100.0 / 10_000.0);
        assert_eq!(out[99], 149.0 / 10_000.0);
        assert_eq!((out[100], out[180]), (150.0 / 10_000.0, 0.0)); // 5 ms of fade-out, then silence
        assert!(!e.st.playing);
        assert!(!e.shared.playing.load(Relaxed));
        let (mut e, _tx, _t) = engine(project(), PlayState { pos: 140, to: 150, looping: Some(100..150), playing: true });
        e.fill(&mut out, 0);
        assert_eq!(out[120], 150.0 / 10_000.0); // wrapped after 10 frames, faded in over the next 40
        assert!(e.st.playing);
    }

    #[test]
    fn loop_wraps_do_not_click() {
        let rate = 48_000;
        let sine: Vec<f32> = (0..rate).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin()).collect();
        let p = Arc::new(Project::from_source(Arc::new(Source::new(rate as u32, vec![sine], SourceInfo::default()))));
        // Edges at different phases of the sine: a plain jump would be a big step.
        let (mut e, _tx, _t) = engine(p, PlayState { pos: 1_000, to: 13_337, looping: Some(1_000..13_337), playing: true });
        let step = 440.0 * std::f32::consts::TAU / rate as f32;
        let mut out = Vec::new();
        for _ in 0..30 {
            let mut buf = [0.0f32; 1_000 * 2]; // 30 000 frames: two wraps and more
            e.fill(&mut buf, 0);
            out.extend(buf.chunks(2).map(|f| f[0]));
        }
        let jump = out.windows(2).skip(1).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(jump < step * 2.0, "largest sample step {jump}, a plain sine moves {step}");
        assert!(out.iter().any(|x| x.abs() > 0.9), "the loop keeps playing at full level");
    }

    /// A loop that ends where the sound ends (no selection: the whole sound) or before a gap would drop
    /// to 0 at the wrap: the last 5 ms of the loop fade out instead.
    #[test]
    fn loop_ending_before_silence_does_not_click() {
        use crate::core::model::Block;
        let rate = 48_000;
        let step = 440.0 * std::f32::consts::TAU / rate as f32;
        // 47 000 frames: the sine ends near its peak, far from 0.
        let sine: Vec<f32> = (0..47_000).map(|i| (i as f32 * step + 2.6757).sin()).collect();
        let src = Arc::new(Source::new(rate as u32, vec![sine], SourceInfo::default()));
        let whole = Project::from_source(src.clone());
        let mut gap = whole.clone();
        gap.tracks[0].blocks.push(Block { offset: 100_000, source: src, start: 0, len: 1_000, fx: None, name: None });
        for p in [whole, gap] {
            let to = 47_000u64;
            let (mut e, _tx, _t) = engine(Arc::new(p), PlayState { pos: 0, to, looping: Some(0..to), playing: true });
            let mut out = Vec::new();
            for _ in 0..(to * 3 / 1_000) {
                let mut buf = [0.0f32; 1_000 * 2];
                e.fill(&mut buf, 0);
                out.extend(buf.chunks(2).map(|f| f[0]));
            }
            let jump = out.windows(2).skip(1).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
            assert!(jump < step * 2.0, "loop 0..{to}: largest sample step {jump}, a plain sine moves {step}");
            assert!(out.iter().any(|x| x.abs() > 0.8), "the loop keeps playing at full level");
        }
    }

    #[test]
    fn edit_during_playback_keeps_place() {
        let p = project();
        let (mut e, mut tx, mut trash) = engine(p.clone(), PlayState { pos: 5000, to: 10_000, looping: None, playing: true });
        let cut = edit::delete(&p, 0, 1000..2000);
        tx.push(Msg::Project(Arc::new(cut.project), cut.changes, None)).unwrap();
        let mut out = vec![0.0; 2];
        e.fill(&mut out, 0);
        // Same sample as before the edit, now 1000 frames earlier on the timeline.
        assert!((out[0] - 0.5).abs() < 1e-6);
        assert_eq!(e.st.pos, 4001);
        assert_eq!(e.st.to, 9000);
        assert!(matches!(trash.pop(), Ok(Msg::Project(..)))); // old snapshot freed by the UI
        // Audio under the playhead deleted: jumps to the cut point.
        let mut st = PlayState { pos: 1500, to: 3000, looping: Some(1000..3000), playing: true };
        st.remap(&[Change::Remove(1000..2000)]);
        assert_eq!(st, PlayState { pos: 1000, to: 2000, looping: Some(1000..2000), playing: true });
    }

    /// Overdub with a fake device pair on one clock: the engine plays the other tracks from `at`
    /// (a muted one stays silent) while a fake mic, opened 20 ms before playback starts, hears the
    /// speaker 15 ms after each frame is rendered. Placed at the playhead the click would be 35 ms
    /// late; compensated, it lands where it was played.
    #[test]
    fn overdub_plays_the_other_tracks_and_the_take_lines_up_with_them() {
        use crate::core::{
            model::{Block, Track},
            record::{self, tests::feed, Format, Take, Zero},
            session,
            task::TaskCtl,
        };
        let rate = 48_000u32;
        let (n, at, t) = (96_000u64, 48_000u64, 62_400u64); // 2 s of tracks, playhead at 1 s, click at 1.3 s
        let block = |data: Vec<f32>| vec![Block { offset: 0, source: Arc::new(Source::new(rate, vec![data], SourceInfo::default())), start: 0, len: n, fx: None, name: None }];
        let mut click = vec![0.0; n as usize];
        click[t as usize] = 1.0;
        let mut noise = Track::new("noise", block(vec![0.5; n as usize]));
        noise.mute = true;
        let p = Arc::new(Project { sample_rate: rate, channels: 1, tracks: vec![Track::new("click", block(click)), noise], ..Default::default() });
        let (mut e, _tx, _t) = engine(p, PlayState { pos: at, to: n, looping: None, playing: true });
        // Ns on the shared clock; `jit`: up to 0.5 ms of stamp noise per callback.
        let (w0, out_lat, mic_start) = (5_000_000_000i64, 15_000_000i64, -20_000_000i64);
        let frame_ns = |i: i64| i * 1_000_000_000 / rate as i64;
        let jit = |k: i64| (k * 7919 % 11 - 5) * 100_000;
        let mut out = Vec::new();
        for k in 0..100 {
            let mut buf = [0.0f32; 480 * 2];
            e.fill(&mut buf, (w0 + out_lat + frame_ns(k * 480) + jit(k)) as u128);
            out.extend(buf.chunks(2).map(|f| f[0]));
        }
        let heard_at = out.iter().position(|&x| x != 0.0).unwrap() as u64;
        assert_eq!((heard_at, out.iter().filter(|&&x| x != 0.0).count()), (t - at, 1), "only the click plays, from the playhead");
        // The mic hears output frame i at w0 + out_lat + i; its frame j is captured at w0 + mic_start + j.
        let shift = ((out_lat - mic_start) / 1_000_000 * rate as i64 / 1000) as usize;
        let mut mic = vec![0.0; shift];
        mic.extend(&out);
        let captured = Zero::default();
        for (k, _) in mic.chunks(480).enumerate() {
            captured.set((w0 + mic_start + frame_ns(k as i64 * 480) + jit(k as i64 + 3)) as u128, k as u64 * 480, rate);
        }
        let d = record::tests::dir("overdub");
        let mut take = Take::begin(&d, rate, 1, at, false).unwrap();
        feed(&take, Format { in_rate: rate, in_channels: 1, rate, channels: 1 }, &mic);
        let (start, skip, ms) = record::line_up(at, rate, e.shared.heard.get(), captured.get(), 0.0, rate);
        assert!((ms + 35.0).abs() < 2.0, "shift {ms} ms, latency 35 ms");
        take.place(start, skip).unwrap();
        let src = take.load(&TaskCtl::default()).unwrap();
        let landed = start + src.data[0].iter().position(|&x| x != 0.0).unwrap() as u64;
        assert!(landed.abs_diff(t) < 96, "the click lands at {landed}, played at {t}");
        take.discard();
        session::clear(&d);
    }
}

#[cfg(test)]
mod device_tests {
    use super::*;

    /// Needs a sound card: `cargo test -- --ignored plays_on_the_real_device`. Also with the calling
    /// thread in STA mode, as winit leaves the GUI thread, and through a device rebuild.
    #[test]
    #[ignore]
    fn plays_on_the_real_device() {
        #[cfg(windows)]
        // SAFETY: the test thread is fresh; OleInitialize makes it STA like winit does.
        unsafe {
            windows_sys::Win32::System::Ole::OleInitialize(std::ptr::null());
        }
        let p = Arc::new(Project::from_source(Arc::new(crate::core::model::Source::new(44_100, vec![vec![0.0; 441_000]; 2], Default::default()))));
        let mut pl = Player::new(egui::Context::default(), None);
        pl.set_project(Some(p), &[]);
        pl.start(PlayState { pos: 1000, to: 441_000, looping: None, playing: true }).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        pl.tick();
        assert!(pl.is_playing() && pl.pos() > 10_000, "pos {}", pl.pos());
        pl.simulate_device_change();
        pl.tick();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let at = pl.pos();
        pl.tick();
        assert!(pl.is_playing() && pl.pos() > at, "no playback after the rebuild (pos {at} -> {})", pl.pos());
    }
}

/// GUI tests: the engine of `open_out` driven by a thread instead of a sound card. Like a paused
/// cpal stream it renders nothing until played, and like a real one it keeps time (10 ms blocks).
#[cfg(test)]
mod null {
    use super::*;
    use std::{
        sync::atomic::AtomicBool,
        time::{Duration, Instant},
    };

    pub struct Clock {
        running: Arc<AtomicBool>,
        quit: Arc<AtomicBool>,
    }

    impl Clock {
        pub fn run(&self, on: bool) {
            self.running.store(on, Relaxed);
        }
    }

    impl Drop for Clock {
        fn drop(&mut self) {
            self.quit.store(true, Relaxed);
        }
    }

    pub fn open(project: Arc<Project>, st: PlayState, sent: u64, shared: Arc<Shared>, ctx: egui::Context) -> Out {
        const OUT_CH: usize = 2;
        let (tx, rx) = RingBuffer::new(64);
        let (trash_tx, trash) = RingBuffer::new(256);
        let (rate, channels) = (project.sample_rate, project.channels);
        let mut engine = Engine::new(rx, trash_tx, shared, project, st, OUT_CH, sent);
        let racks = engine.mixer.tracks();
        let (running, quit) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (r, q) = (running.clone(), quit.clone());
        std::thread::spawn(move || {
            let (t0, block) = (Instant::now(), Duration::from_millis(10));
            // Real time and the time of the frames drawn: the sound follows the slower one, so it never runs on while the test waits
            // for the CPU. Neither is kept further ahead of the other than `AHEAD`.
            const AHEAD: Duration = Duration::from_millis(100);
            let drawn = || Duration::from_secs_f64(ctx.input(|i| i.time));
            let (mut last, mut seen) = (t0, drawn());
            let (mut real, mut frames) = (Duration::ZERO, Duration::ZERO);
            let mut data = vec![0.0f32; rate as usize / 100 * OUT_CH];
            while !q.load(Relaxed) {
                // A sleep can overshoot: the blocks it owes are rendered together, so time stays real.
                let (now, time) = (Instant::now(), drawn());
                (real, frames) = if r.load(Relaxed) { (real + (now - last), frames + time.saturating_sub(seen)) } else { Default::default() };
                (real, frames) = (real.min(frames + AHEAD), frames.min(real + AHEAD));
                (last, seen) = (now, time);
                while real.min(frames) >= block {
                    engine.fill(&mut data, t0.elapsed().as_nanos());
                    real -= block;
                    frames -= block;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        Out { stream: Stream::Null(Clock { running, quit }), tx, trash, rate, channels, default_id: None, running: false, racks }
    }
}

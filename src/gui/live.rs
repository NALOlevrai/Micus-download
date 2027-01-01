//! Live notes: the synth plays through its own cpal output stream, so `player.rs` (the editor's
//! snapshot engine) stays as it is. Notes and sound changes reach the stream's callback through an
//! `rtrb` ring (no lock, no allocation in the callback); the stream is built on the MTA `audio` thread.
//! It exists while the song has an instrument track, and is rebuilt after a device change.

use super::{audio, lat, monitor::Monitor};
use crate::core::{
    effects::{rack::{Plan, Rack}, LiveVoice, VoiceSet},
    instrument::{fx::Limiter, swap_gain, NoteEvent, Sound, Synth},
    log,
};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use eframe::egui;
use rtrb::{Producer, RingBuffer};
use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

/// Frames the callback renders at a time.
const BLOCK: usize = 512;
/// After a failed open, wait this long before trying again.
const RETRY: Duration = Duration::from_secs(3);
/// How often the default output device is compared with the one the stream was built on.
const CHECK: Duration = Duration::from_secs(1);

/// Where the voice's analysis thread puts its notes: straight into the synth's ring, so they reach the next callback without
/// waiting for a screen frame. `None` while there is no output stream.
pub type VoiceTx = Arc<Mutex<Option<Producer<NoteEvent>>>>;

enum Msg {
    Event(NoteEvent),
    /// The synth moves toward this sound.
    Sound(Sound),
    /// Another sound was picked for the same notes (see `Synth::swap_to`).
    Swap(Sound),
    /// The synth takes this sound at once (another track).
    Jump(Sound),
    /// The voice style the ear hears the microphone with (the armed track's VOICE setting and instrument); `None`: the raw voice.
    Voice(Option<(VoiceSet, Sound)>),
    /// What the armed track does to each side (its volume and pan; nothing when it is not heard).
    Gain([f32; 2]),
    /// Its effects.
    Fx(Plan),
    /// Where the song is (s).
    At(f64),
}

/// What makes the sound change.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Turn {
    /// A knob.
    Knob,
    /// Another instrument, sample or ready-made sound was picked: what is held starts again in it.
    Pick,
    /// Another track: its sound is taken at once.
    Track,
}

/// How long the gain takes to get most of the way to a new one (s).
const GLIDE_SECS: f32 = 0.01;

/// The armed track's place in the mix: what is played live goes through its effects, its volume and pan, and the master's limiter, as its take will.
struct Strip {
    rack: Rack,
    fx: Plan,
    /// The frame of the song it is at, at its own rate: the beat of the Pump.
    at: f64,
    rate: f64,
    /// `None`: not told yet, the first one is taken at once.
    now: Option<[f32; 2]>,
    to: [f32; 2],
    glide: f32,
    limiter: Limiter,
    /// Another sound was picked: frames until the old one is gone from the effects too, and of how many.
    cut: Option<(usize, usize)>,
}

impl Strip {
    fn new(rate: u32) -> Self {
        Strip { rack: Rack::new(rate), fx: Plan::default(), at: 0.0, rate: rate as f64, now: None, to: [1.0; 2], glide: 1.0 - (-1.0 / (GLIDE_SECS * rate as f32)).exp(), limiter: Limiter::master(rate as f32), cut: None }
    }

    /// The first `n` frames of the two sides `buf`.
    fn run(&mut self, buf: &mut [Vec<f32>; 2], n: usize) {
        self.rack.run(&self.fx, buf, n, self.at as u64);
        self.at += n as f64;
        let [l, r] = buf;
        l.iter_mut().zip(r).take(n).for_each(|(l, r)| (*l, *r) = self.tick(*l, *r));
        if let Some((left, of)) = self.cut {
            for i in 0..n {
                let g = swap_gain(left.saturating_sub(i), of);
                buf.iter_mut().for_each(|b| b[i] *= g);
            }
            self.cut = Some((left.saturating_sub(n), of)).filter(|c| c.0 > 0);
            if self.cut.is_none() {
                self.rack.reset();
            }
        }
    }

    /// The song is `secs` in. The window says so at its own pace: a small difference is made up bit by bit, a jump at once.
    fn sync(&mut self, secs: f64) {
        let off = secs * self.rate - self.at;
        self.at = (self.at + if off.abs() > 0.1 * self.rate { off } else { off * 0.1 }).max(0.0);
    }

    fn tick(&mut self, l: f32, r: f32) -> (f32, f32) {
        let now = self.now.get_or_insert(self.to);
        for (g, to) in now.iter_mut().zip(self.to) {
            *g = if (to - *g).abs() < 1e-5 { to } else { *g + (to - *g) * self.glide };
        }
        self.limiter.tick(l * now[0], r * now[1])
    }
}

struct Out {
    /// `Some` until dropped.
    stream: Option<cpal::Stream>,
    tx: Producer<Msg>,
    /// `Some` when built on the Windows default device: rebuilt if the default changes.
    default_id: Option<cpal::DeviceId>,
    voice: VoiceTx,
}

impl Drop for Out {
    fn drop(&mut self) {
        self.voice.lock().unwrap_or_else(|e| e.into_inner()).take();
        self.stream.take();
    }
}

pub struct Live {
    ctx: egui::Context,
    out: Option<Out>,
    /// Output device name; `None` = Windows default.
    device: Option<String>,
    /// Raised by the stream (device lost or unplugged) or a panic in the callback: build it again.
    rebuild: Arc<AtomicBool>,
    voice: VoiceTx,
    /// The microphone heard in the output (see `monitor`).
    monitor: Arc<Monitor>,
    /// Nanoseconds from the stream's callback to the moment its audio is heard (cpal's output timestamps),
    /// refreshed by every callback: how late the player hears a note, so a recorded take is moved earlier by it.
    latency_ns: Arc<AtomicU64>,
    /// GUI tests: what `latency_ns` reads, since there is no stream.
    #[cfg(test)]
    pub fake_latency_ns: u64,
    /// The sound last sent to the stream.
    sound: Option<Sound>,
    /// The voice style last sent to the stream.
    style: Option<(VoiceSet, Sound)>,
    /// The track's gains last sent to the stream.
    gain: Option<[f32; 2]>,
    /// The track's effects last sent to the stream.
    fx: Option<Plan>,
    /// The synth is a new one: it does not know what is held (see `take_fresh`).
    fresh: bool,
    failed_at: Option<Instant>,
    /// When the default device was last compared with the stream's.
    checked_at: Instant,
    /// GUI tests: no sound card, the events are kept here.
    #[cfg(test)]
    pub silent: bool,
    #[cfg(test)]
    pub sent: Vec<NoteEvent>,
    /// Why the sound changed, each time.
    #[cfg(test)]
    pub turns: Vec<Turn>,
}

impl Live {
    pub fn new(ctx: egui::Context, device: Option<String>) -> Self {
        Live {
            ctx,
            out: None,
            device,
            rebuild: Arc::default(),
            voice: Arc::default(),
            monitor: Monitor::new(),
            latency_ns: Arc::default(),
            #[cfg(test)]
            fake_latency_ns: 0,
            sound: None,
            style: None,
            gain: None,
            fx: None,
            fresh: false,
            failed_at: None,
            checked_at: Instant::now(),
            #[cfg(test)]
            silent: false,
            #[cfg(test)]
            sent: Vec::new(),
            #[cfg(test)]
            turns: Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn silent(ctx: egui::Context) -> Self {
        Live { silent: true, ..Live::new(ctx, None) }
    }

    /// The voice's way to the synth (see `VoiceTx`).
    pub fn voice_tx(&self) -> VoiceTx {
        self.voice.clone()
    }

    /// The way the microphone's samples reach the output.
    pub fn monitor(&self) -> Arc<Monitor> {
        self.monitor.clone()
    }

    /// How late a note is heard after it was sent (0 until the stream has run once).
    pub fn latency(&self) -> Duration {
        #[cfg(test)]
        if self.silent {
            return Duration::from_nanos(self.fake_latency_ns);
        }
        Duration::from_nanos(self.latency_ns.load(Relaxed))
    }

    pub fn set_device(&mut self, device: Option<String>) {
        self.device = device;
        self.out = None;
    }

    /// Call every frame: `wanted` is true while the song has an instrument track. Opens or drops the
    /// stream, and opens it again after a device change.
    pub fn tick(&mut self, wanted: bool) {
        #[cfg(test)]
        if self.silent {
            return;
        }
        if self.rebuild.swap(false, Relaxed) {
            log::line("live: output device changed, reopening");
            self.out = None;
        }
        if !wanted {
            self.out = None;
            self.sound = None;
            return;
        }
        // The default device may have changed while nothing was playing (asked once a second: it is a round trip to the audio thread).
        if self.checked_at.elapsed() > CHECK {
            self.checked_at = Instant::now();
            if let Some(id) = self.out.as_ref().and_then(|o| o.default_id.clone())
                && audio::run(|| cpal::default_host().default_output_device()?.id().ok()).ok().flatten() != Some(id)
            {
                self.out = None;
            }
        }
        if self.out.is_none() && self.failed_at.is_none_or(|t| t.elapsed() > RETRY) {
            let (device, rebuild, ctx, latency, voice, monitor) = (self.device.clone(), self.rebuild.clone(), self.ctx.clone(), self.latency_ns.clone(), self.voice.clone(), self.monitor.clone());
            match audio::run_retry(move || open(device.clone(), rebuild.clone(), ctx.clone(), latency.clone(), voice.clone(), monitor.clone())) {
                Ok(o) => {
                    self.out = Some(o);
                    self.failed_at = None;
                    self.sound = None; // the new synth knows no sound yet
                    self.style = None;
                    self.gain = None;
                    self.fx = None;
                    self.fresh = true;
                }
                Err(e) => {
                    log::line(&format!("live: {e}"));
                    self.failed_at = Some(Instant::now());
                }
            }
        }
    }

    /// GUI tests: the sound the strip last played with.
    #[cfg(test)]
    pub fn current_sound(&self) -> Option<Sound> {
        self.sound
    }

    /// The style the ear hears the voice with while it sings (Voice mode); `None`: the raw voice.
    pub fn set_voice(&mut self, style: Option<(VoiceSet, Sound)>) {
        if self.style == style {
            return;
        }
        #[cfg(test)]
        if self.silent {
            return self.style = style;
        }
        if let Some(o) = &mut self.out
            && o.tx.push(Msg::Voice(style)).is_ok()
        {
            self.style = style;
        }
    }

    /// GUI tests: the voice style the ear was last given.
    #[cfg(test)]
    pub fn current_voice(&self) -> Option<(VoiceSet, Sound)> {
        self.style
    }

    /// How the selected track is heard in the mix, left and right.
    pub fn set_gain(&mut self, gain: [f32; 2]) {
        if self.gain == Some(gain) {
            return;
        }
        #[cfg(test)]
        if self.silent {
            return self.gain = Some(gain);
        }
        if let Some(o) = &mut self.out
            && o.tx.push(Msg::Gain(gain)).is_ok()
        {
            self.gain = Some(gain);
        }
    }

    /// GUI tests: the gains the ear was last given.
    #[cfg(test)]
    pub fn current_gain(&self) -> Option<[f32; 2]> {
        self.gain
    }

    /// The effects of the selected track.
    pub fn set_fx(&mut self, fx: Plan) {
        if self.fx == Some(fx) {
            return;
        }
        #[cfg(test)]
        if self.silent {
            return self.fx = Some(fx);
        }
        if let Some(o) = &mut self.out
            && o.tx.push(Msg::Fx(fx)).is_ok()
        {
            self.fx = Some(fx);
        }
    }

    /// GUI tests: the effects the ear was last given.
    #[cfg(test)]
    pub fn current_fx(&self) -> Option<Plan> {
        self.fx
    }

    /// Where the song is while it plays or records (s): the Pump keeps its beat.
    pub fn set_at(&mut self, secs: f64) {
        if let Some(o) = &mut self.out {
            let _ = o.tx.push(Msg::At(secs)); // a full ring: the next frame says it
        }
    }

    /// True once after the stream was opened (another output device): the notes that are held have to be told to it again.
    pub fn take_fresh(&mut self) -> bool {
        std::mem::take(&mut self.fresh)
    }

    /// GUI tests: another output device.
    #[cfg(test)]
    pub fn reopened(&mut self) {
        (self.sound, self.style, self.gain, self.fx, self.fresh) = (None, None, None, None, true);
    }

    pub fn send(&mut self, e: NoteEvent) {
        #[cfg(test)]
        if self.silent {
            return self.sent.push(e);
        }
        if let Some(o) = &mut self.out {
            if matches!(e, NoteEvent::NoteOn { .. }) {
                lat::stamp(lat::Mark::Sent);
            }
            let _ = o.tx.push(Msg::Event(e)); // a full ring only drops a note of a stalled stream
        }
    }

    /// The sound the notes play with.
    pub fn set_sound(&mut self, s: Sound, by: Turn) {
        if self.sound == Some(s) {
            return;
        }
        #[cfg(test)]
        if self.silent {
            self.turns.push(by);
            return self.sound = Some(s);
        }
        if let Some(o) = &mut self.out
            && o.tx.push(match by {
                Turn::Knob if self.sound.is_some() => Msg::Sound(s),
                Turn::Pick if self.sound.is_some() => Msg::Swap(s),
                _ => Msg::Jump(s),
            }).is_ok()
        {
            self.sound = Some(s);
        }
    }
}

fn open(device: Option<String>, rebuild: Arc<AtomicBool>, ctx: egui::Context, latency: Arc<AtomicU64>, voice: VoiceTx, monitor: Arc<Monitor>) -> Result<Out, String> {
    let host = cpal::default_host();
    let chosen = device.and_then(|name| host.output_devices().ok()?.find(|d| d.to_string() == name));
    let is_default = chosen.is_none();
    let dev = chosen.or_else(|| host.default_output_device()).ok_or("No audio output device found")?;
    let def = dev.default_output_config().map_err(|e| format!("{dev}: {e}"))?;
    let (channels, rate) = (def.channels().max(1), def.sample_rate());
    let config = cpal::StreamConfig { channels, sample_rate: rate, buffer_size: cpal::BufferSize::Default };
    let (tx, mut rx) = RingBuffer::<Msg>::new(256);
    let (vtx, mut vrx) = RingBuffer::<NoteEvent>::new(512);
    let (mut synth, mut strip) = (Synth::live(rate), Strip::new(rate));
    let (mut both, mut mine) = ([vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]], vec![0.0f32; BLOCK]);
    // The voice, styled (see `LiveVoice`): its two sides, made in this callback from what the microphone's callback put in the monitor.
    let (mut voice_l, mut voice_r, mut styled) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK], LiveVoice::new(rate));
    monitor.set_rate(rate);
    let (lost, lost_ctx) = (rebuild.clone(), ctx.clone());
    let ch = channels as usize;
    let stream = dev
        .build_output_stream::<f32, _, _>(
            config,
            move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
                let t = info.timestamp();
                let ahead = t.playback.as_nanos().saturating_sub(t.callback.as_nanos()) as u64;
                latency.store(ahead, Relaxed);
                lat::value(lat::Mark::DeviceOut, ahead);
                let done = catch_unwind(AssertUnwindSafe(|| {
                    while let Ok(m) = rx.pop() {
                        match m {
                            Msg::Event(e) => {
                                if matches!(e, NoteEvent::NoteOn { .. }) {
                                    lat::stamp(lat::Mark::Heard);
                                }
                                synth.event(e)
                            }
                            Msg::Sound(s) => synth.set_sound(s),
                            Msg::Swap(s) => synth.swap_to(s),
                            Msg::Jump(s) => synth.jump_to(s),
                            Msg::Voice(v) => styled.configure(v),
                            Msg::Gain(g) => strip.to = g,
                            Msg::Fx(p) => strip.fx = p,
                            Msg::At(s) => strip.sync(s),
                        }
                    }
                    while let Ok(e) = vrx.pop() {
                        if !monitor.lets(&e) {
                            continue;
                        }
                        if matches!(e, NoteEvent::NoteOn { .. }) {
                            lat::stamp(lat::Mark::Heard);
                        }
                        synth.event(e);
                    }
                    let mut rest = &mut data[..];
                    while rest.len() >= ch {
                        // The effects are emptied with the synth. Not under the microphone, which goes through them too.
                        let fading = synth.fading();
                        if fading > 0 && !monitor.on() {
                            strip.cut.get_or_insert((fading, fading));
                        }
                        let n = (rest.len() / ch).min(BLOCK).min(strip.cut.map_or(BLOCK, |c| c.0));
                        let (chunk, after) = std::mem::take(&mut rest).split_at_mut(n * ch);
                        rest = after;
                        let [left, right] = &mut both;
                        synth.render(&mut left[..n], &mut right[..n]);
                        monitor.read(&mut mine[..n]);
                        if monitor.on() {
                            styled.process(&mine[..n], &mut voice_l[..n], &mut voice_r[..n]);
                        } else {
                            styled.idle();
                            voice_l[..n].fill(0.0);
                            voice_r[..n].fill(0.0);
                        }
                        left.iter_mut().zip(&voice_l).take(n).for_each(|(x, v)| *x += v);
                        right.iter_mut().zip(&voice_r).take(n).for_each(|(x, v)| *x += v);
                        strip.run(&mut both, n);
                        for (i, frame) in chunk.chunks_mut(ch).enumerate() {
                            let (a, b) = (both[0][i], both[1][i]);
                            match frame {
                                [only] => *only = (a + b) * 0.5,
                                [l, r, rest @ ..] => {
                                    (*l, *r) = (a, b);
                                    rest.fill(0.0);
                                }
                                [] => {}
                            }
                        }
                    }
                }));
                if done.is_err() {
                    data.fill(0.0);
                    lost.store(true, Relaxed); // a panic in the synth: start over with a new one
                    lost_ctx.request_repaint();
                }
            },
            move |e: cpal::Error| {
                log::line(&format!("live stream: {e}"));
                if matches!(e.kind(), cpal::ErrorKind::StreamInvalidated | cpal::ErrorKind::DeviceNotAvailable) {
                    rebuild.store(true, Relaxed);
                    ctx.request_repaint();
                }
            },
            None,
        )
        .map_err(|e| format!("Can't open {dev} at {rate} Hz: {e}"))?;
    stream.play().map_err(|e| format!("Can't start the keys' sound: {e}"))?;
    *voice.lock().unwrap_or_else(|e| e.into_inner()) = Some(vtx);
    Ok(Out { stream: Some(stream), tx, default_id: if is_default { dev.id().ok() } else { None }, voice })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{
        effects::{defaults, find, rack::KINDS},
        instrument::{render, Note},
        model::{Project, Track},
        render::Chunks,
    };

    /// E5: with the track at -12 dB he played loud and the take came back quieter.
    #[test]
    fn what_is_played_live_is_what_the_take_gives() {
        let (rate, len) = (48_000u32, 24_000usize);
        let sound = Sound::default();
        for (volume_db, pan, mute, fx) in [(0.0, 0.0, false, false), (-12.0, 0.5, false, true), (12.0, -1.0, false, false), (0.0, 0.0, true, false)] {
            let note = Note { start: 0, len: len as u64 / 2, key: 60, velocity: 110, bend: Default::default() };
            let mut track = Track { volume_db, pan, mute, ..Track::new_instrument("t", "", sound) };
            if fx {
                KINDS.iter().for_each(|k| track.fx.set(k, defaults(find(k).unwrap())));
            }
            let mut p = Project { sample_rate: rate, channels: 2, tracks: vec![track], ..Default::default() };
            p.tracks[0].blocks = vec![render::test_block(rate, 2, 0, len as u64, vec![note], sound)];
            let mut chunks = Chunks::new(&p, 0..20_000, 1000);
            let mut take = Vec::new();
            while let Some(c) = chunks.next_chunk() {
                take.extend(c[0].iter().copied().zip(c[1].iter().copied()));
            }
            let mut synth = Synth::new(rate);
            synth.jump_to(sound);
            synth.event(NoteEvent::NoteOn { key: 60, velocity: 110 });
            let mut strip = Strip::new(rate);
            strip.to = p.gains(0);
            strip.fx = Plan::of(&p.tracks[0].fx);
            let mut both = [vec![0.0; len], vec![0.0; len]];
            let [l, r] = &mut both;
            synth.render(&mut l[..12_000], &mut r[..12_000]);
            synth.event(NoteEvent::NoteOff { key: 60 });
            synth.render(&mut l[12_000..], &mut r[12_000..]);
            strip.run(&mut both, len);
            let worst = both[0].iter().zip(&both[1]).zip(&take).map(|(a, b)| (a.0 - b.0).abs().max((a.1 - b.1).abs())).fold(0.0, f32::max);
            assert!(worst < 1e-4, "{volume_db} dB, pan {pan}, mute {mute}: {worst}");
            assert_eq!(take.iter().any(|t| t.0.abs() > 0.01), !mute);
        }
    }

    /// Another sound picked: the track's own echo of the old one stops with it, and the next note goes through as from silence.
    #[test]
    fn the_effects_of_the_track_forget_the_sound_that_was_replaced() {
        let mut p = crate::core::effects::chain::Chain::default();
        p.set("echo", defaults(find("echo").unwrap()));
        let mut strip = Strip::new(48_000);
        strip.fx = Plan::of(&p);
        let run = |strip: &mut Strip, x: f32, n: usize| {
            let mut both = [vec![x; n], vec![x; n]];
            strip.run(&mut both, n);
            both[0].clone()
        };
        let before = run(&mut strip, 0.3, 48_000);
        strip.cut = Some((960, 960));
        let gone = run(&mut strip, 0.3, 960);
        assert!((gone[0] - before[47_999]).abs() < 0.01 && gone.windows(2).all(|w| (w[1] - w[0]).abs() < 0.01) && gone[959].abs() < 0.01);
        assert!(strip.cut.is_none() && run(&mut strip, 0.0, 48_000).iter().all(|v| *v == 0.0), "no tail");
    }

    /// The beat of what is played live is the song's: the window says where it is now and then, a little early or late.
    #[test]
    fn the_pump_keeps_the_beat_of_the_song() {
        let mut p = crate::core::effects::chain::Chain::default();
        p.set("pump", vec![100.0, 120.0]);
        let mut strip = Strip::new(48_000);
        strip.fx = Plan::of(&p);
        // The song is 10.25 s in: half a beat after one.
        let mut heard = Vec::new();
        for i in 0..200 {
            let late = [0.0, 0.004, -0.006, 0.003][i % 4];
            strip.sync(10.25 + i as f64 * 0.01 + late);
            let mut both = [vec![0.5; 480], vec![0.5; 480]];
            strip.run(&mut both, 480);
            heard.extend_from_slice(&both[0]);
        }
        let lows: Vec<usize> = (1..95_999).filter(|&i| heard[i] < 0.02 && heard[i] < heard[i - 1] && heard[i] <= heard[i + 1]).collect();
        assert!([12_000, 36_000, 60_000, 84_000].iter().all(|b| lows.iter().any(|l| l.abs_diff(*b) < 600)), "{lows:?}");
        assert!(heard.windows(2).all(|w| (w[1] - w[0]).abs() < 0.01));
    }

    #[test]
    fn a_volume_moved_while_a_note_sounds_does_not_click() {
        let mut s = Strip::new(48_000);
        assert_eq!(s.tick(0.5, 0.5), (0.5, 0.5));
        s.to = [0.0, 0.25];
        let x: Vec<(f32, f32)> = (0..48_000).map(|_| s.tick(0.5, 0.5)).collect();
        assert!(x.windows(2).all(|w| (w[0].0 - w[1].0).abs() < 0.002) && x[47_999] == (0.0, 0.125));
    }
}

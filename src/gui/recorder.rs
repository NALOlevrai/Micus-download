//! Microphone input through cpal (WASAPI shared mode). The callback only converts the device's
//! samples to f32 and pushes them into a lock-free ring; `core::record::Writer` does the rest on
//! its own thread. Shared mode captures only at the device's own rate: when it differs from the
//! chosen rate the writer resamples (rubato), so the take always has the rate the user picked.

use super::{audio, lat, monitor::Monitor};
use crate::core::{
    log,
    record::{Format, Live, Take, Writer, Zero},
    Error,
};
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    FromSample,
};
use eframe::egui;
use rtrb::{Producer, RingBuffer};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::*},
        Arc, OnceLock,
    },
    thread::Thread,
};
#[cfg(test)]
use std::time::{Duration, Instant};

/// A second copy of every sample (mono, at the device rate) for the voice analysis, and the thread to wake when some arrive.
pub struct Tap {
    pub tx: Producer<f32>,
    pub wake: Arc<OnceLock<Thread>>,
    /// The ear: while it is on, every sample also goes to the live output (`monitor`).
    pub monitor: Option<Arc<Monitor>>,
}

pub struct Input {
    /// `None` for a dev feed (generated samples, no device).
    stream: Option<cpal::Stream>,
    writer: Writer,
    lost: Arc<AtomicBool>,
    /// Samples the writer or the voice's analysis could not take in time (its ring was full).
    dropped: Arc<AtomicU64>,
    /// When the stream's frame 0 was captured (latency compensation); never set by a dev feed.
    captured: Arc<Zero>,
    /// Frames the device gave so far, and the one the take starts at.
    seen: Arc<AtomicU64>,
    from: u64,
    /// The sample rate of the take's file.
    rate: u32,
    /// GUI tests: stops the feed thread.
    #[cfg(test)]
    stop: Option<Arc<AtomicBool>>,
    /// GUI tests: the frame the fake signal starts (again) at.
    #[cfg(test)]
    replay: Arc<AtomicU64>,
    /// The rate of the device's samples (what a `tap` receives).
    pub in_rate: u32,
}

impl Input {
    /// Starts capturing from `device` (`None`, or a saved device that is gone: the Windows default)
    /// at `rate` / `channels` into `out` (`None`: mic test, nothing is kept). `tap`: also gets every sample
    /// at the device's own rate, mixed to mono (the voice's pitch analysis); what does not fit is dropped.
    pub fn open(device: Option<&str>, rate: u32, channels: u16, out: Option<&Path>, tap: Option<Tap>, ctx: egui::Context) -> Result<Input, String> {
        let (device, out, mut tap) = (device.map(String::from), out.map(Path::to_path_buf), tap);
        let wanted = tap.is_some();
        audio::run_retry(move || {
            // A first try that got as far as building the stream has used the tap up.
            if wanted && tap.is_none() {
                return Err("Can't open the microphone".to_string());
            }
            Input::open_here(device.as_deref(), rate, channels, out.as_deref(), &mut tap, ctx.clone())
        })
    }

    /// `open`, on the audio thread.
    fn open_here(device: Option<&str>, rate: u32, channels: u16, out: Option<&Path>, tap: &mut Option<Tap>, ctx: egui::Context) -> Result<Input, String> {
        let host = cpal::default_host();
        let chosen = device.and_then(|name| host.input_devices().ok()?.find(|d| d.to_string() == name));
        let dev = chosen.or_else(|| host.default_input_device()).ok_or("No microphone found. Plug one in, or check Windows sound settings.")?;
        let name = dev.to_string();
        let def = dev.default_input_config().map_err(|e| format!("Can't use {name}: {e}"))?;
        let can = |r: u32| dev.supported_input_configs().is_ok_and(|mut it| it.any(|c| c.channels() == def.channels() && c.sample_format() == def.sample_format() && (c.min_sample_rate()..=c.max_sample_rate()).contains(&r)));
        let in_rate = if can(rate) { rate } else { def.sample_rate() };
        let in_ch = def.channels().max(1);
        let format = Format { in_rate, in_channels: in_ch, rate, channels };
        // 2 s of slack for the writer thread.
        let (tx, rx) = RingBuffer::<f32>::new(in_rate as usize * in_ch as usize * 2);
        let writer = Writer::start(rx, format, out).map_err(|e| e.to_string())?;
        // The ring carries the samples at the input's rate: the output's reader resamples.
        if let Some(m) = tap.as_ref().and_then(|t| t.monitor.as_ref()) {
            m.set_in_rate(in_rate);
        }
        let config = cpal::StreamConfig { channels: in_ch, sample_rate: in_rate, buffer_size: cpal::BufferSize::Default };
        let (lost, dropped, captured, seen) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)), Arc::new(Zero::default()), Arc::new(AtomicU64::new(0)));
        let l = lost.clone();
        let on_error = move |e: cpal::Error| {
            log::line(&format!("recording stream: {e}"));
            // Unplugged, or the Windows default moved to another device: the stream is over.
            if matches!(e.kind(), cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated) {
                l.store(true, Relaxed);
                ctx.request_repaint();
            }
        };
        let stream = match def.sample_format() {
            cpal::SampleFormat::F32 => build::<f32>(&dev, config, tx, tap.take(), dropped.clone(), captured.clone(), seen.clone(), on_error),
            cpal::SampleFormat::I16 => build::<i16>(&dev, config, tx, tap.take(), dropped.clone(), captured.clone(), seen.clone(), on_error),
            cpal::SampleFormat::I32 => build::<i32>(&dev, config, tx, tap.take(), dropped.clone(), captured.clone(), seen.clone(), on_error),
            f => return Err(format!("{name} sends {f} samples, which Micus can't read.")),
        }
        .map_err(|e| format!("Can't open {name}: {e}"))?;
        stream.play().map_err(|e| format!("Can't start {name}: {e}"))?;
        log::line(&format!("recording from {name}: {in_ch} ch at {in_rate} Hz -> {channels} ch at {rate} Hz"));
        Ok(Input { stream: Some(stream), writer, lost, dropped, captured, seen, from: 0, rate, in_rate, #[cfg(test)] stop: None, #[cfg(test)] replay: Arc::default() })
    }

    /// GUI tests: `signal` (mono, at `rate`) played in real time as a microphone would hear it, then silence, until stopped.
    /// `out`: the take file (`None`: only listening); `tap` gets the samples as with a device.
    #[cfg(test)]
    pub fn fake_signal(signal: Arc<Vec<f32>>, rate: u32, channels: u16, out: Option<&Path>, mut tap: Option<Tap>) -> Result<Input, String> {
        let format = Format { in_rate: rate, in_channels: 1, rate, channels };
        let (mut tx, rx) = RingBuffer::<f32>::new(1 << 16);
        let writer = Writer::start(rx, format, out).map_err(|e| e.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let (s, seen) = (stop.clone(), Arc::new(AtomicU64::new(0)));
        let (count, replay) = (seen.clone(), Arc::new(AtomicU64::new(0)));
        let first = replay.clone();
        std::thread::spawn(move || {
            let (mut i, t0) = (0u64, Instant::now());
            lat::stamp(lat::Mark::Opened);
            while !s.load(Relaxed) && !tx.is_abandoned() {
                let due = (t0.elapsed().as_secs_f64() * rate as f64) as u64;
                // A late listener gets everything, later: only a real device loses sound.
                let room = tap.as_ref().map_or(usize::MAX, |t| t.tx.slots()).min(tx.slots()).min(rate as usize / 100);
                let n = due.saturating_sub(i).min(room as u64) as usize;
                if n == 0 {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                let chunk: Vec<f32> = (i..i + n as u64).map(|k| signal.get(k.checked_sub(first.load(Relaxed)).unwrap_or(k) as usize).copied().unwrap_or(0.0)).collect();
                if let Ok(c) = tx.write_chunk_uninit(n) {
                    c.fill_from_iter(chunk.iter().copied());
                }
                if let Some(m) = tap.as_ref().and_then(|t| t.monitor.as_ref()).filter(|m| m.on()) {
                    m.push(chunk.iter().copied());
                }
                if let Some(t) = &mut tap
                    && let Ok(c) = t.tx.write_chunk_uninit(n.min(t.tx.slots()))
                {
                    let k = n.min(c.len());
                    c.fill_from_iter(chunk[..k].iter().copied());
                    lat::stamp(lat::Mark::Pushed);
                    t.wake.get().inspect(|th| th.unpark());
                }
                i += n as u64;
                count.store(i, Release);
            }
        });
        Ok(Input { stream: None, writer, lost: Arc::default(), dropped: Arc::default(), captured: Arc::default(), seen, from: 0, rate, in_rate: rate, stop: Some(stop), replay })
    }

    pub fn live(&self) -> Arc<Live> {
        self.writer.live.clone()
    }

    /// The device is gone, or the writer stopped (write error, or a dev feed that ended).
    pub fn ended(&self) -> bool {
        self.lost.load(Relaxed) || self.writer.ended()
    }

    /// The samples from the next 10 ms step on go to `take` too: the stream goes on, what listens hears no hole. Returns the take's first
    /// frame, a whole number of steps, so the voice's readings (one per step) start with it.
    pub fn begin_take(&mut self, take: &Take) -> Result<u64, Error> {
        let (seen, step) = (self.seen.clone(), self.step());
        // One step more than the next: the writer is told before the frame comes.
        self.from = self.writer.begin(&take.audio(), take.rate, take.channels, || (seen.load(Acquire) / step + 2) * step)?;
        self.rate = take.rate;
        Ok(self.from)
    }

    /// The frames of 10 ms, one reading of the voice.
    pub fn step(&self) -> u64 {
        (self.in_rate as u64 / 100).max(1)
    }

    /// GUI tests: the fake voice sings again from the first frame of the take.
    #[cfg(test)]
    pub fn sing_again(&self) {
        self.replay.store(self.from, Relaxed);
    }

    /// Ends the take (its file is complete when this returns); the stream goes on. Returns the steps the file holds, a begun one included.
    pub fn end_take(&mut self) -> Result<u64, Error> {
        let live = self.live();
        self.writer.end()?;
        Ok((live.frames.load(Relaxed) * 100).div_ceil(self.rate as u64))
    }

    /// Samples were lost: the frames counted here and there no longer agree, the next take needs a new stream.
    pub fn has_holes(&self) -> bool {
        self.dropped.load(Relaxed) > 0
    }

    /// When the take's first frame was captured.
    pub fn captured(&self) -> Option<i64> {
        Some(self.captured.get()? + (self.from as i128 * 1_000_000_000 / self.in_rate.max(1) as i128) as i64)
    }

    /// Frames given so far.
    pub fn seen(&self) -> u64 {
        self.seen.load(Acquire)
    }

    /// Stops the device first, then the writer, which writes what is left and syncs the file.
    pub fn stop(mut self) -> Result<(), Error> {
        drop(self.stream.take());
        #[cfg(test)]
        if let Some(s) = &self.stop {
            s.store(true, Relaxed);
        }
        let dropped = self.dropped.load(Relaxed);
        if dropped > 0 {
            log::line(&format!("recording: {dropped} samples dropped (the writer fell behind)"));
        }
        self.writer.finish()
    }
}

#[allow(clippy::too_many_arguments)] // all of them go to the callback
fn build<T>(dev: &cpal::Device, config: cpal::StreamConfig, mut tx: Producer<f32>, mut tap: Option<Tap>, dropped: Arc<AtomicU64>, captured: Arc<Zero>, count: Arc<AtomicU64>, on_error: impl FnMut(cpal::Error) + Send + 'static) -> Result<cpal::Stream, cpal::Error>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    let (ch, rate) = (config.channels as usize, config.sample_rate);
    let mut seen = 0u64;
    dev.build_input_stream::<T, _, _>(
        config,
        // No allocation or lock here: whole frames go into the ring, what does not fit is counted.
        move |data: &[T], info: &cpal::InputCallbackInfo| {
            let t = info.timestamp();
            captured.set(t.capture.as_nanos(), seen, rate);
            lat::value(lat::Mark::DeviceIn, t.callback.as_nanos().saturating_sub(t.capture.as_nanos()) as u64);
            let after = seen + (data.len() / ch) as u64;
            let n = data.len().min(tx.slots() / ch * ch);
            if let Ok(chunk) = tx.write_chunk_uninit(n) {
                chunk.fill_from_iter(data[..n].iter().map(|s| f32::from_sample_(*s)));
            }
            if n < data.len() {
                dropped.fetch_add((data.len() - n) as u64, Relaxed);
            }
            if let Some(m) = tap.as_ref().and_then(|t| t.monitor.as_ref()).filter(|m| m.on()) {
                m.push(data.chunks_exact(ch).map(|f| f.iter().map(|s| f32::from_sample_(*s)).sum::<f32>() / ch as f32));
            }
            if let Some(t) = &mut tap
                && let Ok(chunk) = t.tx.write_chunk_uninit((data.len() / ch).min(t.tx.slots()))
            {
                let frames = chunk.len();
                dropped.fetch_add((data.len() / ch - frames) as u64, Relaxed);
                chunk.fill_from_iter(data.chunks_exact(ch).take(frames).map(|f| f.iter().map(|s| f32::from_sample_(*s)).sum::<f32>() / ch as f32));
                lat::stamp(lat::Mark::Pushed);
                t.wake.get().inspect(|th| th.unpark()); // no allocation, no lock: the analysis thread starts at once
            }
            seen = after;
            count.store(seen, Release); // last: a take that starts later than this finds none of these samples
        },
        on_error,
        None,
    )
}

/// (Windows default device name, every input device name).
pub fn input_devices() -> (Option<String>, Vec<String>) {
    audio::run(|| {
        let host = cpal::default_host();
        let default = host.default_input_device().map(|d| d.to_string());
        let all = host.input_devices().map(|it| it.map(|d| d.to_string()).collect()).unwrap_or_default();
        (default, all)
    })
    .unwrap_or_default()
}

#[cfg(test)]
mod device_tests {
    use super::*;
    use crate::core::task::TaskCtl;

    /// Needs a microphone: `cargo test -- --ignored records_from_the_real_mic`. Records 3 s from
    /// the Windows default input at 48 kHz, then 1 s at 44.1 kHz (resampled if the device can't),
    /// and checks the takes are not silent and have the chosen rate.
    #[test]
    #[ignore]
    fn records_from_the_real_mic() {
        let d = crate::core::sys::test_root().join("micus-test-mic");
        let mut silent = Vec::new();
        for (rate, secs) in [(48_000, 3), (44_100, 1)] {
            let take = Take::begin(&d, rate, 1, 0, true).unwrap();
            let input = Input::open(None, rate, 1, Some(&take.audio()), None, egui::Context::default()).unwrap();
            std::thread::sleep(Duration::from_secs(secs));
            assert!(!input.ended(), "the device stopped");
            input.stop().unwrap();
            let src = take.load(&TaskCtl::default()).unwrap();
            take.discard();
            let x = &src.data[0];
            let rms = (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
            let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            eprintln!("{rate} Hz: {} frames, rms {rms:.5}, peak {peak:.4}", x.len());
            let want = rate as u64 * secs;
            assert!((want - want / 30..=want).contains(&(x.len() as u64)), "about {secs} s");
            if rms <= 1e-5 {
                silent.push(rate);
            }
        }
        let _ = std::fs::remove_dir(&d);
        assert!(silent.is_empty(), "silent takes at {silent:?} Hz (is the mic muted?)");
    }

    /// Needs a microphone: `cargo test -- --ignored opens_every_input_after_ole`. The GUI thread is STA
    /// (winit calls OleInitialize): the Windows default input and every input device by name must still open.
    #[test]
    #[ignore]
    fn opens_every_input_after_ole() {
        #[cfg(windows)]
        // SAFETY: the test thread is fresh; OleInitialize makes it STA like winit does.
        unsafe {
            windows_sys::Win32::System::Ole::OleInitialize(std::ptr::null());
        }
        let (_, names) = input_devices();
        let mut failed = Vec::new();
        for name in std::iter::once(None).chain(names.iter().map(Some)) {
            match Input::open(name.map(String::as_str), 48_000, 1, None, None, egui::Context::default()) {
                Ok(i) => i.stop().map(drop).unwrap_or(()),
                Err(e) => failed.push(format!("{name:?}: {e}")),
            }
        }
        assert!(failed.is_empty(), "{} of {} inputs failed: {failed:#?}", failed.len(), names.len() + 1);
    }

    /// Needs a microphone: the fallback of a device that wants the other COM mode. The first try (MTA thread) is
    /// made to fail with RPC_E_CHANGED_MODE, the default and every named input must then open on the STA thread.
    #[test]
    #[ignore]
    fn opens_every_input_on_the_sta_thread() {
        let (_, names) = input_devices();
        for name in std::iter::once(None).chain(names.iter().map(Some)) {
            let name = name.cloned();
            let opened = audio::run_retry(move || {
                if std::thread::current().name() == Some("audio") {
                    return Err("Failed to get audio client (os error -2147417850)".to_string());
                }
                Input::open_here(name.as_deref(), 48_000, 1, None, &mut None, egui::Context::default()).map(drop)
            });
            assert!(opened.is_ok(), "{opened:?}");
        }
    }

    /// Needs the real devices: `cargo test --lib -- --ignored prints_device_buffers --nocapture`. For the default input and
    /// output: the buffer sizes the device offers, and what each stream reports for 1 s with the default buffer and with
    /// fixed ones (input: callback minus capture; output: playback minus callback; the callback's size in frames).
    #[test]
    #[ignore]
    fn prints_device_buffers() {
        let host = cpal::default_host();
        let (o, i) = (host.default_output_device().unwrap(), host.default_input_device().unwrap());
        for (name, ranges) in [(format!("{i}"), i.supported_input_configs().unwrap().map(|c| format!("{:?}", c.buffer_size())).collect::<Vec<_>>()), (format!("{o}"), o.supported_output_configs().unwrap().map(|c| format!("{:?}", c.buffer_size())).collect::<Vec<_>>())] {
            eprintln!("{name}: buffer sizes {ranges:?}");
        }
        let sizes = [cpal::BufferSize::Default, cpal::BufferSize::Fixed(480), cpal::BufferSize::Fixed(240), cpal::BufferSize::Fixed(128), cpal::BufferSize::Fixed(64)];
        for size in sizes {
            let mut ic = i.default_input_config().unwrap().config();
            ic.buffer_size = size;
            let stats = Arc::new((AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)));
            let st = stats.clone();
            let is = i.build_input_stream::<f32, _, _>(ic, move |d: &[f32], info: &cpal::InputCallbackInfo| {
                let t = info.timestamp();
                st.0.store(t.callback.saturating_duration_since(t.capture).as_nanos() as u64, Relaxed);
                st.1.store(d.len() as u64, Relaxed);
            }, |_| {}, None);
            let mut oc = o.default_output_config().unwrap().config();
            oc.buffer_size = size;
            let ost = stats.clone();
            let os = o.build_output_stream::<f32, _, _>(oc, move |d: &mut [f32], info: &cpal::OutputCallbackInfo| {
                d.fill(0.0);
                let t = info.timestamp();
                ost.2.store(t.playback.saturating_duration_since(t.callback).as_nanos() as u64, Relaxed);
            }, |_| {}, None);
            let ok = (is.is_ok(), os.is_ok());
            if let (Ok(is), Ok(os)) = (&is, &os) {
                is.play().unwrap();
                os.play().unwrap();
                std::thread::sleep(Duration::from_secs(1));
            }
            eprintln!("{size:?}: input {} out {} -> input callback-capture {:.1} ms ({} samples per callback), output playback-callback {:.1} ms", ok.0, ok.1, stats.0.load(Relaxed) as f64 / 1e6, stats.1.load(Relaxed), stats.2.load(Relaxed) as f64 / 1e6);
            if let Err(e) = is.map(drop) {
                eprintln!("  input: {e}");
            }
            if let Err(e) = os.map(drop) {
                eprintln!("  output: {e}");
            }
        }
    }

    /// Needs the default output: `cargo test --lib -- --ignored prints_the_shortest_shared_period --nocapture`. What the
    /// device allows for a shared stream (IAudioClient3): the default and the shortest engine period. cpal 0.18 always
    /// uses the default one; a shorter one would be a stream of our own.
    #[test]
    #[ignore]
    fn prints_the_shortest_shared_period() {
        use windows::Win32::{
            Media::Audio::{eConsole, eRender, IAudioClient3, IMMDeviceEnumerator, MMDeviceEnumerator},
            System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED},
        };
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let dev = en.GetDefaultAudioEndpoint(eRender, eConsole).unwrap();
            let client: IAudioClient3 = dev.Activate(CLSCTX_ALL, None).unwrap();
            let fmt = client.GetMixFormat().unwrap();
            let (mut default, mut fundamental, mut min, mut max) = (0u32, 0u32, 0u32, 0u32);
            client.GetSharedModeEnginePeriod(fmt, &mut default, &mut fundamental, &mut min, &mut max).unwrap();
            let rate = (*fmt).nSamplesPerSec as f64;
            eprintln!("shared engine period at {rate} Hz: default {default} frames ({:.2} ms), shortest {min} ({:.2} ms), longest {max}, step {fundamental}", default as f64 * 1000.0 / rate, min as f64 * 1000.0 / rate);
        }
    }

    /// Needs a speaker and a mic: `cargo test -- --ignored prints_the_overdub_latency --nocapture`.
    /// Opens the default output (playing silence, as an overdub would) and input for 2 s and prints
    /// the round-trip latency the streams report and the shift an overdub take would get. No sound check.
    #[test]
    #[ignore]
    fn prints_the_overdub_latency() {
        use super::super::player::{PlayState, Player};
        use crate::core::{model::{Project, Source}, record::line_up};
        use std::sync::Arc;
        let rate = 48_000;
        let p = Arc::new(Project::from_source(Arc::new(Source::new(rate, vec![vec![0.0; rate as usize * 10]], Default::default()))));
        let mut pl = Player::new(egui::Context::default(), None);
        pl.set_project(Some(p), &[]);
        let input = Input::open(None, rate, 1, None, None, egui::Context::default()).unwrap();
        pl.start(PlayState { pos: 0, to: rate as u64 * 10, looping: None, playing: true }).unwrap();
        // The same devices opened bare, for what each direction reports (callback vs device instant).
        let host = cpal::default_host();
        let (o, i) = (host.default_output_device().unwrap(), host.default_input_device().unwrap());
        let (out_ns, in_ns) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let (a, b) = (out_ns.clone(), in_ns.clone());
        let oc = o.default_output_config().unwrap().config();
        let ic = i.default_input_config().unwrap().config();
        let os = o.build_output_stream::<f32, _, _>(oc, move |d: &mut [f32], info: &cpal::OutputCallbackInfo| {
            d.fill(0.0);
            let t = info.timestamp();
            a.store(t.playback.saturating_duration_since(t.callback).as_nanos() as u64, Relaxed);
        }, |_| {}, None).unwrap();
        let is = i.build_input_stream::<f32, _, _>(ic, move |_: &[f32], info: &cpal::InputCallbackInfo| {
            let t = info.timestamp();
            b.store(t.callback.saturating_duration_since(t.capture).as_nanos() as u64, Relaxed);
        }, |_| {}, None).unwrap();
        os.play().unwrap();
        is.play().unwrap();
        std::thread::sleep(Duration::from_secs(2));
        pl.tick();
        let (heard, captured) = (pl.heard(), input.captured.get());
        let (_, _, shift) = line_up(0, rate, heard, captured, 0.0, rate);
        let (out_ms, in_ms) = (out_ns.load(Relaxed) as f64 / 1e6, in_ns.load(Relaxed) as f64 / 1e6);
        eprintln!("{}: output {out_ms:.1} ms + input {in_ms:.1} ms = round trip {:.1} ms", o, out_ms + in_ms);
        eprintln!("an overdub take from frame 0 would move {shift:+.1} ms (stamps: playback {}, capture {})", heard.is_some(), captured.is_some());
        input.stop().unwrap();
    }
}

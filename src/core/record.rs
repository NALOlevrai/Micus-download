//! Recording, minus the device. The audio callback only pushes samples into an `rtrb` ring; the
//! writer thread here converts them to the chosen channels and rate, streams the take to the
//! session folder (`rec-<id>.f32`, interleaved f32 LE, next to `rec-<id>.toml` that says what it
//! is) and keeps a min/max per `BIN` frames for the live waveform. Nothing holds the samples in
//! memory until the take is loaded once, at the end. A take a crash left behind is found by
//! `leftovers` on the next launch and added like a finished one.
//!
//! Overdub: `Zero` and `line_up` place a take where it was heard, from the audio clock stamps of
//! the playback and capture callbacks (round-trip latency compensation).

use super::{
    decode, err, log,
    model::{self, reserve_ids, Source, SourceInfo},
    peaks::{BIN, CLIPPED},
    sys,
    task::TaskCtl,
    Error, Result,
};
use rtrb::Consumer;
use rubato::{audioadapter_buffers::direct::InterleavedSlice, Fft, FixedSync, Indexing, Resampler};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
        mpsc, Arc, Mutex,
    },
    thread::JoinHandle,
    time::Duration,
};

/// What the device delivers (`in_*`, interleaved) and what the take is made of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Format {
    pub in_rate: u32,
    pub in_channels: u16,
    pub rate: u32,
    /// 1 or 2.
    pub channels: u16,
}

/// Written by the writer thread, read by the UI.
#[derive(Default)]
pub struct Live {
    /// Frames of the take so far.
    pub frames: AtomicU64,
    /// Clipped peaks: runs of frames where a channel reaches full scale.
    pub clipped: AtomicU64,
    /// (min, max) over all channels for each `BIN` frames, oldest first.
    pub bins: Mutex<Vec<(f32, f32)>>,
}

/// The mic test keeps only this many recent bins.
const TEST_BINS: usize = 4096;

pub struct Writer {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<Result<()>>,
    pub live: Arc<Live>,
    /// What the thread is told while it runs.
    tell: mpsc::Sender<Tell>,
    format: Format,
}

/// Where the converted samples go: the take's file, or nowhere (listening).
struct Out {
    sink: Sink,
    resampler: Option<Stream>,
    channels: usize,
}

impl Out {
    fn new(f: Format, file: Option<&Path>) -> Result<Out> {
        let file = file.map(File::create).transpose()?.map(|f| BufWriter::with_capacity(1 << 18, f));
        let resampler = if f.in_rate == f.rate { None } else { Some(Stream::new(f.in_rate, f.rate, f.channels as usize)?) };
        let sink = Sink { file, live: Arc::default(), channels: f.channels as usize, bin: EMPTY, in_bin: 0, was_clipped: false, bytes: Vec::new() };
        Ok(Out { sink, resampler, channels: f.channels as usize })
    }

    /// Device samples (`ich` channels, interleaved).
    fn take(&mut self, raw: &[f32], ich: usize, mixed: &mut Vec<f32>) -> Result<()> {
        mixed.clear();
        mix(raw, ich, self.channels, mixed);
        match &mut self.resampler {
            Some(r) => r.push(mixed, &mut self.sink),
            None => self.sink.emit(mixed),
        }
    }

    /// The end of the file: what the resampler still holds, then all of it on the disk.
    fn close(mut self) -> Result<()> {
        if let Some(r) = &mut self.resampler {
            r.finish(&mut self.sink)?;
        }
        if let Some(w) = self.sink.file.take() {
            w.into_inner().map_err(|e| Error::from(e.into_error()))?.sync_all()?;
        }
        Ok(())
    }
}

enum Tell {
    /// From this frame of the stream on, the samples go there (what was before is not kept).
    Begin(u64, Box<Out>),
    /// The take ends with what is in the ring now: the thread goes back to listening with this and answers once the file is on the disk.
    End(Box<Out>, mpsc::Sender<Result<()>>),
}

impl Writer {
    /// Drains `rx` until its producer is dropped (or `finish`). `out`: the take file; `None` (mic
    /// test) writes nothing and keeps only the last few seconds of bins.
    pub fn start(rx: Consumer<f32>, f: Format, out: Option<&Path>) -> Result<Writer> {
        let to = Out::new(f, out)?;
        let stop = Arc::new(AtomicBool::new(false));
        let live = to.sink.live.clone();
        let (s, (tell, told)) = (stop.clone(), mpsc::channel());
        let thread = std::thread::Builder::new().name("micus-record".into()).spawn(move || run(rx, f.in_channels.max(1) as usize, to, &told, &s))?;
        Ok(Writer { stop, thread, live, tell, format: f })
    }

    /// While it listens: a take of `rate` and `channels` starts in `file` with the stream's frame `from()` (asked for once the file is there).
    pub fn begin(&mut self, file: &Path, rate: u32, channels: u16, from: impl FnOnce() -> u64) -> Result<u64> {
        let to = Out::new(Format { rate, channels, ..self.format }, Some(file))?;
        let live = to.sink.live.clone();
        let from = from();
        self.tell.send(Tell::Begin(from, Box::new(to))).map_err(|_| Error::Msg("The recording stopped unexpectedly.".into()))?;
        self.live = live;
        Ok(from)
    }

    /// Ends the take and goes on listening. The file is complete when this returns. An error: the take keeps what was written, and
    /// if the thread is over (`ended`), `finish` says why.
    pub fn end(&mut self) -> Result<()> {
        let to = Out::new(self.format, None)?;
        let live = to.sink.live.clone();
        let (tx, rx) = mpsc::channel();
        let gone = |_| Error::Msg("The recording stopped unexpectedly.".into());
        self.tell.send(Tell::End(Box::new(to), tx)).map_err(|_| gone(()))?;
        let r = rx.recv().map_err(|_| gone(()))?;
        self.live = live;
        r
    }

    /// True once the thread has ended: the producer is gone, or writing failed (`finish` says which).
    pub fn ended(&self) -> bool {
        self.thread.is_finished()
    }

    /// Writes what is still in the ring, flushes the file to disk and returns the writer's result.
    /// Drop the producer (the input stream) first, or the last few milliseconds may be cut.
    pub fn finish(self) -> Result<()> {
        self.stop.store(true, Ordering::Release);
        self.thread.join().unwrap_or_else(|_| err("The recording stopped unexpectedly."))
    }
}

const EMPTY: (f32, f32) = (f32::INFINITY, f32::NEG_INFINITY);

fn run(mut rx: Consumer<f32>, ich: usize, mut to: Out, told: &mpsc::Receiver<Tell>, stop: &AtomicBool) -> Result<()> {
    let (mut raw, mut mixed) = (Vec::new(), Vec::new());
    // Frames taken from the ring so far, and the take that waits for its first one.
    let (mut at, mut next) = (0u64, None::<(u64, Box<Out>)>);
    loop {
        let done = stop.load(Ordering::Acquire) || rx.is_abandoned();
        // Before the ring is looked at: all that was in it when the end was asked for is read below.
        let mut end = None;
        match told.try_recv() {
            Ok(Tell::Begin(from, out)) => next = Some((from, out)),
            Ok(Tell::End(out, answer)) => end = Some((out, answer)),
            Err(_) => {}
        }
        let n = rx.slots() / ich * ich;
        if n == 0 && end.is_none() {
            if done {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        let chunk = rx.read_chunk(n).map_err(|e| Error::Msg(e.to_string()))?;
        let (a, b) = chunk.as_slices();
        raw.clear();
        raw.extend_from_slice(a);
        raw.extend_from_slice(b);
        chunk.commit_all();
        let (start, frames) = (at, (n / ich) as u64);
        at += frames;
        let mut raw = &raw[..];
        if let Some((from, out)) = next.take_if(|(from, _)| *from < at || end.is_some()) {
            // The take's first frame is in here.
            to = *out;
            raw = &raw[(from.saturating_sub(start).min(frames) as usize * ich)..];
        }
        to.take(raw, ich, &mut mixed)?;
        if let Some((out, answer)) = end {
            let _ = answer.send(std::mem::replace(&mut to, *out).close());
        }
    }
    // Stopped before its first frame: an empty take, not a missing one.
    next.map_or(to, |(_, out)| *out).close()
}

/// Device channels to take channels: mono averages every input channel, stereo takes the first
/// two (or doubles a mono input).
fn mix(input: &[f32], ich: usize, och: usize, out: &mut Vec<f32>) {
    for fr in input.chunks_exact(ich) {
        match (och, ich) {
            (1, _) => out.push(fr.iter().sum::<f32>() / ich as f32),
            (_, 1) => out.extend([fr[0], fr[0]]),
            _ => out.extend_from_slice(&fr[..2]),
        }
    }
}

/// Where converted frames go: the file, the live bins and counters.
struct Sink {
    file: Option<BufWriter<File>>,
    live: Arc<Live>,
    channels: usize,
    bin: (f32, f32),
    in_bin: u64,
    was_clipped: bool,
    bytes: Vec<u8>,
}

impl Sink {
    fn emit(&mut self, s: &[f32]) -> Result<()> {
        if let Some(w) = &mut self.file {
            self.bytes.clear();
            self.bytes.extend(s.iter().flat_map(|x| x.to_le_bytes()));
            w.write_all(&self.bytes)?;
        }
        let (mut bins, mut clips) = (Vec::new(), 0);
        for fr in s.chunks_exact(self.channels) {
            let clipped = fr.iter().any(|x| x.abs() >= CLIPPED);
            clips += (clipped && !self.was_clipped) as u64;
            self.was_clipped = clipped;
            for &x in fr {
                self.bin = (self.bin.0.min(x), self.bin.1.max(x));
            }
            self.in_bin += 1;
            if self.in_bin == BIN {
                bins.push(std::mem::replace(&mut self.bin, EMPTY));
                self.in_bin = 0;
            }
        }
        if !bins.is_empty() {
            let mut b = self.live.bins.lock().unwrap();
            b.extend(bins);
            if self.file.is_none() && b.len() > TEST_BINS {
                let extra = b.len() - TEST_BINS / 2;
                b.drain(..extra);
            }
        }
        self.live.clipped.fetch_add(clips, Ordering::Relaxed);
        self.live.frames.fetch_add((s.len() / self.channels) as u64, Ordering::Relaxed);
        Ok(())
    }
}

/// Streaming rate conversion for a device that can't record at the chosen rate (WASAPI shared
/// mode only captures at the device's own rate). The take ends up exactly `ceil(in * to / from)` long.
struct Stream {
    r: Fft<f32>,
    ch: usize,
    acc: Vec<f32>,
    out: Vec<f32>,
    /// Resampler delay still to drop from the start of the output.
    trim: usize,
    fed: u64,
    made: u64,
    from: u32,
    to: u32,
}

fn rs_err(e: impl std::fmt::Display) -> Error {
    Error::Msg(format!("Resampling failed: {e}"))
}

impl Stream {
    fn new(from: u32, to: u32, ch: usize) -> Result<Stream> {
        let r = Fft::<f32>::new(from as usize, to as usize, 1024, ch, FixedSync::Input).map_err(rs_err)?;
        let out = vec![0.0; r.output_frames_max() * ch];
        Ok(Stream { trim: r.output_delay(), r, ch, acc: Vec::new(), out, fed: 0, made: 0, from, to })
    }

    fn push(&mut self, input: &[f32], sink: &mut Sink) -> Result<()> {
        self.acc.extend_from_slice(input);
        self.fed += (input.len() / self.ch) as u64;
        while self.acc.len() >= self.r.input_frames_next() * self.ch {
            self.step(None, u64::MAX, sink)?;
        }
        Ok(())
    }

    fn finish(&mut self, sink: &mut Sink) -> Result<()> {
        let total = (self.fed * self.to as u64).div_ceil(self.from as u64);
        while self.made < total {
            let left = self.acc.len() / self.ch;
            self.step(Some(left), total, sink)?;
        }
        Ok(())
    }

    /// One resampler chunk; `partial`: only that many input frames are real (the rest is silence).
    fn step(&mut self, partial: Option<usize>, cap: u64, sink: &mut Sink) -> Result<()> {
        let (n, ch) = (self.r.input_frames_next(), self.ch);
        if self.acc.len() < n * ch {
            self.acc.resize(n * ch, 0.0);
        }
        let inp = InterleavedSlice::new(&self.acc[..n * ch], ch, n).map_err(rs_err)?;
        let frames_out = self.out.len() / ch;
        let mut outp = InterleavedSlice::new_mut(&mut self.out, ch, frames_out).map_err(rs_err)?;
        let idx = partial.map(|p| Indexing { input_offset: 0, output_offset: 0, partial_len: Some(p), active_channels_mask: None });
        let (used, made) = self.r.process_into_buffer(&inp, &mut outp, idx.as_ref()).map_err(rs_err)?;
        let used = if partial.is_some() { self.acc.len() / ch } else { used };
        self.acc.drain(..used * ch);
        let skip = self.trim.min(made);
        self.trim -= skip;
        let keep = ((made - skip) as u64).min(cap - self.made) as usize;
        self.made += keep as u64;
        sink.emit(&self.out[skip * ch..(skip + keep) * ch])
    }
}

/// When frame 0 of a stream was (or would be) at the device: the speaker for playback, the mic
/// for a take. Nanoseconds on the audio clock (QPC on WASAPI, shared by every stream); 0 = not
/// known. Each audio callback stores it from its own timestamp: one atomic, so it never tears.
#[derive(Default)]
pub struct Zero(AtomicI64);

impl Zero {
    /// `ns`: when `frame` is (or was) at the device, at `rate` frames per second.
    pub fn set(&self, ns: u128, frame: u64, rate: u32) {
        let back = frame as i128 * 1_000_000_000 / rate.max(1) as i128;
        self.0.store((ns as i128 - back) as i64, Ordering::Relaxed);
    }

    pub fn clear(&self) {
        self.0.store(0, Ordering::Relaxed);
    }

    pub fn get(&self) -> Option<i64> {
        Some(self.0.load(Ordering::Relaxed)).filter(|&v| v != 0)
    }
}

/// Where a take recorded from project frame `at` goes so it lines up with what was heard.
/// `heard`: the playback `Zero` (project frames at `rate`), `captured`: the take's. Without both
/// (nothing played, or a dev feed) only `extra_ms` moves it. Returns (project frame it starts
/// at, take frames dropped from its start when that would be before 0, shift in ms).
pub fn line_up(at: u64, rate: u32, heard: Option<i64>, captured: Option<i64>, extra_ms: f64, take_rate: u32) -> (u64, u64, f64) {
    let lag_ns = match (heard, captured) {
        // When the take started minus when `at` was heard: negative = the round-trip latency.
        (Some(h), Some(c)) => (c - h) as f64 - at as f64 * 1e9 / rate as f64,
        _ => 0.0,
    };
    let shift_ms = lag_ns / 1e6 - extra_ms;
    let start = at as f64 + shift_ms * rate as f64 / 1000.0;
    if start >= 0.0 {
        (start.round() as u64, 0, shift_ms)
    } else {
        (0, (-start * take_rate as f64 / rate as f64).round() as u64, shift_ms)
    }
}

/// A take in the session folder: `rec-<id>.toml` (this) and `rec-<id>.f32` (the samples).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Take {
    /// Becomes the source id, so a take already in the session is recognised after a crash.
    pub id: u64,
    pub rate: u32,
    pub channels: u16,
    pub name: String,
    /// Project frame it starts at, in a new track.
    pub at: u64,
    /// Take frames dropped from its start (latency compensation past the timeline's start).
    #[serde(default)]
    pub skip: u64,
    /// Nothing was open: the take becomes a new project.
    pub new_project: bool,
    #[serde(skip)]
    dir: PathBuf,
}

impl Take {
    /// Writes the description of a new take into `dir`. The samples go to `audio()`.
    pub fn begin(dir: &Path, rate: u32, channels: u16, at: u64, new_project: bool) -> Result<Take> {
        std::fs::create_dir_all(dir)?;
        let name = format!("recording_{}", sys::local_stamp());
        let t = Take { id: model::next_id(), rate, channels, name, at, skip: 0, new_project, dir: dir.to_path_buf() };
        t.save()?;
        Ok(t)
    }

    fn save(&self) -> Result<()> {
        let text = toml::to_string(self).map_err(|e| Error::Msg(e.to_string()))?;
        Ok(sys::write_synced(&self.path("toml"), &text)?)
    }

    /// Moves the take (see `line_up`); saved, so a take recovered after a crash keeps it.
    pub fn place(&mut self, at: u64, skip: u64) -> Result<()> {
        (self.at, self.skip) = (at, skip);
        self.save()
    }

    fn path(&self, ext: &str) -> PathBuf {
        self.dir.join(format!("rec-{}.{ext}", self.id))
    }

    pub fn audio(&self) -> PathBuf {
        self.path("f32")
    }

    pub fn info(&self) -> SourceInfo {
        SourceInfo { name: self.name.clone(), codec: "recording".into(), lossless: true, bit_depth: Some(24), ..Default::default() }
    }

    /// Whole frames on disk (a crash can leave half a frame at the end), minus `skip`.
    pub fn frames(&self) -> u64 {
        std::fs::metadata(self.audio()).map_or(0, |m| (m.len() / (4 * self.channels.max(1) as u64)).saturating_sub(self.skip))
    }

    /// The samples as a source (id = the take's id), read once into exactly sized buffers.
    pub fn load(&self, ctl: &TaskCtl) -> Result<Source> {
        let ch = self.channels.max(1) as usize;
        let frames = self.frames() as usize;
        if frames == 0 {
            return err("Nothing was recorded.");
        }
        decode::check_fits(decode::estimate_bytes(frames as u64, ch as u64), sys::free_ram())?;
        let mut r = BufReader::new(File::open(self.audio())?);
        r.seek(SeekFrom::Start(self.skip * 4 * ch as u64))?;
        let mut data: Vec<Vec<f32>> = (0..ch).map(|_| Vec::with_capacity(frames)).collect();
        let mut bytes = vec![0u8; (1 << 20) / (4 * ch) * (4 * ch)];
        let mut done = 0;
        while done < frames {
            ctl.check()?;
            let n = ((frames - done) * 4 * ch).min(bytes.len());
            r.read_exact(&mut bytes[..n])?;
            for (i, b) in bytes[..n].as_chunks::<4>().0.iter().enumerate() {
                data[i % ch].push(f32::from_le_bytes(*b));
            }
            done += n / (4 * ch);
            ctl.set_progress(done as f32 / frames as f32);
        }
        let mut s = Source::new(self.rate, data, self.info());
        s.id = self.id;
        Ok(s)
    }

    /// Deletes both files (once the take is safely in the session, or empty).
    pub fn discard(&self) {
        let _ = std::fs::remove_file(self.audio());
        let _ = std::fs::remove_file(self.path("toml"));
    }
}

/// Takes left in `dir` by a crash (or by closing Micus while recording).
pub fn leftovers(dir: &Path) -> Vec<Take> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !(name.starts_with("rec-") && name.ends_with(".toml")) {
            continue;
        }
        match std::fs::read_to_string(e.path()).map_err(|e| e.to_string()).and_then(|t| toml::from_str::<Take>(&t).map_err(|e| e.to_string())) {
            Ok(mut t) => {
                t.dir = dir.to_path_buf();
                reserve_ids(t.id);
                out.push(t);
            }
            Err(e) => log::line(&format!("recording: can't read {name}: {e}")),
        }
    }
    out.sort_by_key(|t| t.id);
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::core::{
        edit::{self, Clip},
        editor::Editor,
        model::Project,
        session,
    };
    use rtrb::RingBuffer;

    /// Feeds `input` (interleaved, `f.in_channels`) through a writer as a device would, in small
    /// pushes, then drops the producer (like a stopped or unplugged device) and waits for the end.
    pub fn feed(take: &Take, f: Format, input: &[f32]) -> Arc<Live> {
        let (mut tx, rx) = RingBuffer::new(4096);
        let w = Writer::start(rx, f, Some(&take.audio())).unwrap();
        let live = w.live.clone();
        for chunk in input.chunks(480 * f.in_channels as usize) {
            let mut rest = chunk;
            while !rest.is_empty() {
                let n = rest.len().min(tx.slots());
                if let Ok(c) = tx.write_chunk_uninit(n) {
                    c.fill_from_iter(rest[..n].iter().copied());
                }
                rest = &rest[n..];
                if n == 0 {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
        drop(tx);
        while !w.ended() {
            std::thread::sleep(Duration::from_millis(1));
        }
        w.finish().unwrap();
        live
    }

    fn sine(rate: u32, secs: f32, amp: f32) -> Vec<f32> {
        (0..(rate as f32 * secs) as usize).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * amp).collect()
    }

    pub fn dir(name: &str) -> PathBuf {
        session::tests::dir(&format!("rec {name}"))
    }

    #[test]
    fn stereo_device_to_mono_take_with_clips_and_restore_after_crash() {
        let d = dir("crash");
        let take = Take::begin(&d, 48_000, 1, 0, true).unwrap();
        // Stereo device: left is a sine, right is silent, with two clipped bursts on the left.
        let mut left = sine(48_000, 1.0, 0.5);
        left[1000..1010].fill(1.0);
        left[20_000] = -1.0;
        let input: Vec<f32> = left.iter().flat_map(|&l| [l, 0.0]).collect();
        let live = feed(&take, Format { in_rate: 48_000, in_channels: 2, rate: 48_000, channels: 1 }, &input);
        assert_eq!(live.frames.load(Ordering::Relaxed), 48_000);
        assert_eq!(live.clipped.load(Ordering::Relaxed), 0, "averaged with a silent channel, nothing reaches full scale");
        assert_eq!(live.bins.lock().unwrap().len(), 48_000 / BIN as usize);
        // The app died here: half a frame was being written, the take was never added.
        std::fs::OpenOptions::new().append(true).open(take.audio()).unwrap().write_all(&[1, 2]).unwrap();
        let found = leftovers(&d);
        assert_eq!(found, vec![take.clone()]);
        let src = found[0].load(&TaskCtl::default()).unwrap();
        assert_eq!(src.id, take.id);
        assert_eq!(src.data, vec![left.iter().map(|l| l / 2.0).collect::<Vec<_>>()]);
        assert_eq!(src.info.codec, "recording");
        found[0].discard();
        assert!(leftovers(&d).is_empty());
        session::clear(&d);
    }

    /// V14: takes made one after the other on a stream that never stops: each file holds exactly the frames from its start to its end.
    #[test]
    fn takes_start_and_end_on_a_stream_that_goes_on() {
        let d = dir("in place");
        let (mut tx, rx) = rtrb::RingBuffer::<f32>::new(1 << 17);
        let mut w = Writer::start(rx, Format { in_rate: 48_000, in_channels: 2, rate: 48_000, channels: 1 }, None).unwrap();
        let mut sent = 0u64;
        // Left and right hold the frame's number: a take says which frames it got.
        let mut send = |n: u64| {
            for k in sent..sent + n {
                tx.push(k as f32).unwrap();
                tx.push(k as f32).unwrap();
            }
            sent += n;
        };
        send(1000);
        for (first, len) in [(1500u64, 5000u64), (9000, 2000)] {
            let take = Take::begin(&d, 48_000, 1, 0, true).unwrap();
            assert_eq!(w.begin(&take.audio(), 48_000, 1, || first).unwrap(), first);
            let live = w.live.clone();
            send(first + len - [1000, 7000][(first == 9000) as usize]);
            w.end().unwrap();
            assert_eq!(live.frames.load(Ordering::Relaxed), len);
            let got = take.load(&TaskCtl::default()).unwrap();
            assert_eq!(got.data[0], (first..first + len).map(|k| k as f32).collect::<Vec<_>>());
            take.discard();
            send(500);
        }
        assert!(!w.ended(), "it still listens");
        drop(tx);
        w.finish().unwrap();
        session::clear(&d);
    }

    #[test]
    fn mono_device_to_stereo_take_counts_clipped_peaks() {
        let d = dir("stereo");
        let take = Take::begin(&d, 48_000, 2, 0, true).unwrap();
        let mut x = sine(48_000, 0.5, 0.3);
        x[100..105].fill(1.0);
        x[5000] = -1.0;
        x[9000..9002].fill(32767.0 / 32768.0); // a 16-bit device at full scale
        let live = feed(&take, Format { in_rate: 48_000, in_channels: 1, rate: 48_000, channels: 2 }, &x);
        assert_eq!(live.clipped.load(Ordering::Relaxed), 3);
        let src = take.load(&TaskCtl::default()).unwrap();
        assert_eq!(src.data, vec![x.clone(), x]);
        take.discard();
        session::clear(&d);
    }

    #[test]
    fn other_device_rate_is_resampled_to_the_chosen_rate() {
        let d = dir("rate");
        let take = Take::begin(&d, 48_000, 1, 0, true).unwrap();
        let x = sine(44_100, 1.3, 0.5);
        feed(&take, Format { in_rate: 44_100, in_channels: 1, rate: 48_000, channels: 1 }, &x);
        let src = take.load(&TaskCtl::default()).unwrap();
        assert_eq!(src.len(), (x.len() as u64 * 48_000).div_ceil(44_100));
        let y = &src.data[0];
        let peak = y[2000..y.len() - 2000].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((peak - 0.5).abs() < 0.02, "peak {peak}");
        // In time: the resampler delay was trimmed (same phase as a 48 kHz sine).
        let want = sine(48_000, 1.3, 0.5);
        let err = y[2000..50_000].iter().zip(&want[2000..50_000]).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(err < 0.02, "max error {err}");
        take.discard();
        session::clear(&d);
    }

    #[test]
    fn device_lost_keeps_what_was_recorded_and_mic_test_keeps_little() {
        // The producer vanishes mid-take (unplugged): the writer ends by itself with every frame written.
        let d = dir("lost");
        let take = Take::begin(&d, 48_000, 1, 0, true).unwrap();
        let (mut tx, rx) = RingBuffer::new(1 << 16);
        let w = Writer::start(rx, Format { in_rate: 48_000, in_channels: 1, rate: 48_000, channels: 1 }, Some(&take.audio())).unwrap();
        for i in 0..30_000 {
            tx.push(i as f32 / 30_000.0).unwrap();
        }
        drop(tx);
        while !w.ended() {
            std::thread::sleep(Duration::from_millis(1));
        }
        w.finish().unwrap();
        assert_eq!(take.load(&TaskCtl::default()).unwrap().data[0][29_999], 29_999.0 / 30_000.0);
        take.discard();
        session::clear(&d);

        let (mut tx, rx) = RingBuffer::new(1 << 16);
        let w = Writer::start(rx, Format { in_rate: 8000, in_channels: 1, rate: 8000, channels: 1 }, None).unwrap();
        for _ in 0..40 {
            while tx.slots() < 8000 {
                std::thread::sleep(Duration::from_millis(1));
            }
            tx.write_chunk_uninit(8000).unwrap().fill_from_iter(std::iter::repeat(0.1));
        }
        drop(tx);
        let live = w.live.clone();
        w.finish().unwrap();
        assert!(live.bins.lock().unwrap().len() <= TEST_BINS);
        assert_eq!(live.frames.load(Ordering::Relaxed), 320_000);
    }

    #[test]
    fn each_take_is_a_new_track_and_one_undo_step() {
        let d = dir("insert");
        leftovers(&d).iter().for_each(Take::discard); // from a run that failed half-way
        let mut take = Take::begin(&d, 48_000, 2, 0, false).unwrap();
        let mut x = vec![0.9; 100 * 2];
        x.extend(vec![0.25; 4800 * 2]);
        feed(&take, Format { in_rate: 48_000, in_channels: 2, rate: 48_000, channels: 2 }, &x);
        // Latency compensation dropped the first 100 frames; a recovered take keeps that.
        take.place(22_050, 100).unwrap();
        assert_eq!(leftovers(&d), vec![take.clone()]);
        let src = take.load(&TaskCtl::default()).unwrap();
        assert_eq!((src.len(), src.data[0][0]), (4800, 0.25));
        // Two 44.1 kHz mono tracks: the take is better, so the project goes up to 48 kHz stereo.
        let p = Project::from_source(edit::tests::ramp(44_100, 1, 44_100));
        let mut ed = Editor::new(edit::add_track(&p, 1).project, None);
        let clip = Clip::from_source(Arc::new(src));
        let e = edit::insert_as_track(ed.project(), take.at, &clip, "Take 1", &TaskCtl::default()).unwrap();
        ed.apply(e).unwrap();
        let p = ed.project();
        assert_eq!((p.sample_rate, p.channels, p.tracks.len()), (48_000, 2, 3));
        assert_eq!((p.tracks[0].len(), p.tracks[2].blocks[0].offset, p.tracks[2].len()), (48_000, 24_000, 24_000 + 4800), "a 3rd track from the playhead, the others untouched");
        ed.undo().unwrap().unwrap();
        assert_eq!((ed.project().sample_rate, ed.project().tracks.len()), (44_100, 2));
        assert!(!ed.can_undo());
        take.discard();
        session::clear(&d);
    }

    #[test]
    fn line_up_shifts_by_the_measured_latency() {
        // Heard frame 0 at 1 s on the clock; the take started 5 ms after frame 48_000 was heard.
        let (h, c) = (1_000_000_000, 2_005_000_000);
        assert_eq!(line_up(48_000, 48_000, Some(h), Some(c), 0.0, 48_000), (48_240, 0, 5.0));
        // Started 30 ms before: shifted left; the manual offset adds on top.
        let (at, skip, ms) = line_up(48_000, 48_000, Some(h), Some(1_970_000_000), 10.0, 48_000);
        assert_eq!((at, skip), (48_000 - 1920, 0));
        assert!((ms + 40.0).abs() < 1e-6);
        // Past the timeline's start: the take's first frames go (in take frames, here 96 kHz).
        assert_eq!(line_up(480, 48_000, Some(h), Some(h - 20_000_000 + 10_000_000), 0.0, 96_000), (0, 960, -20.0));
        // Nothing played: no shift.
        assert_eq!(line_up(480, 48_000, None, Some(c), 0.0, 48_000), (480, 0, 0.0));
    }
}

//! Sample sounds: a track's sound plays a stretch of audio instead of the oscillator. The audio is not in the `Sound`
//! (it is a fixed row of numbers): the sound holds the sample's *id*, and this registry maps an id to a reference (a file,
//! and the frames of it that count) and to the decoded audio once it is ready. The id comes from the reference alone, so it
//! is the same after a song is saved and opened again, and the audio thread finds the audio by it without a lock held
//! for long. Entries are never removed while the program runs: ten bytes a frame in stereo, half a MB a second.

use super::{
    bank::{Fine, Inst, Pcm, Zone},
    params::{index, Sound},
};
use crate::core::{decode, err, kept, log, task::TaskCtl, Result};
use std::{
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        Arc, Mutex, MutexGuard, OnceLock,
    },
    time::{Duration, Instant},
};

/// Longest sample, in frames (about 35 minutes at 48 kHz).
pub const MAX_FRAMES: u64 = 100_000_000;
/// shortcut: a longer sample (7 minutes, 200 MB) plays in mono 16 bit; read it from disk as it plays if someone needs it.
const FINE_FRAMES: usize = 20_000_000;
/// Crossfade at a loop wrap and fade-out at the end of a one-shot, in seconds.
const XFADE_SECS: f32 = 0.005;

/// The window asks for the selected track's sample every frame: a missing file is looked for this often.
const RETRY: Duration = Duration::from_secs(2);

const ROOT: usize = index("root");
const LOOP: usize = index("loop");
const START: usize = index("sstart");
const END: usize = index("send");

/// Where a sample's audio is: `start..end` frames of a file, at `rate` and with `channels` channels. A `.f32` file is a
/// raw copy in a song folder (planar f32 little endian, see `session`), any other file is decoded.
#[derive(Clone, Debug, PartialEq)]
pub struct SampleRef {
    pub path: PathBuf,
    pub rate: u32,
    pub channels: u16,
    pub start: u64,
    pub end: u64,
}

impl SampleRef {
    /// The id this reference gets: a hash of it folded to 24 bits (an f32 holds that exactly), never 0.
    fn hash(&self) -> u32 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut eat = |b: u8| h = (h ^ b as u64).wrapping_mul(0x0100_0000_01b3);
        self.path.to_string_lossy().bytes().for_each(&mut eat);
        for n in [self.rate as u64, self.channels as u64, self.start, self.end] {
            n.to_le_bytes().into_iter().for_each(&mut eat);
        }
        (((h >> 40) ^ h) as u32 & 0xff_ffff).max(1)
    }

    /// The audio of `start..end`, ready to play. Errors say what is wrong in words for the panel.
    fn load(&self, ctl: &TaskCtl) -> Result<Pcm> {
        let chans = self.channels_data(ctl)?;
        Ok(pcm_of(&chans.iter().map(Vec::as_slice).collect::<Vec<_>>(), self.rate))
    }

    /// The audio of `start..end`, one `Vec` per channel.
    pub fn channels_data(&self, ctl: &TaskCtl) -> Result<Vec<Vec<f32>>> {
        if self.end <= self.start || self.end - self.start > MAX_FRAMES {
            return err("This sample is empty or too long.");
        }
        if !self.path.is_file() {
            return err(format!("{} is missing.", self.path.file_name().map_or_else(|| "The file".into(), |n| n.to_string_lossy())));
        }
        if self.path.extension().is_some_and(|e| e == "f32") {
            return self.load_raw();
        }
        let d = decode::decode(&self.path, ctl)?;
        if (d.rate, d.channels()) != (self.rate, self.channels) || d.len() < self.end {
            return err(format!("{} changed, so this sample can't be brought back.", d.info.name));
        }
        let (a, b) = (self.start as usize, self.end as usize);
        Ok(d.data.iter().map(|c| c[a..b].to_vec()).collect())
    }

    fn load_raw(&self) -> Result<Vec<Vec<f32>>> {
        let mut f = std::fs::File::open(&self.path)?;
        let (len, ch) = (f.metadata()?.len(), self.channels.max(1) as u64);
        let frames = len / 4 / ch;
        if len % (4 * ch) != 0 || self.end > frames {
            return err("The saved copy of this sample is damaged.");
        }
        let n = (self.end - self.start) as usize;
        let mut chans = Vec::new();
        let mut bytes = vec![0u8; n * 4];
        for c in 0..ch {
            f.seek(SeekFrom::Start((c * frames + self.start) * 4))?;
            f.read_exact(&mut bytes)?;
            chans.push(bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect::<Vec<f32>>());
        }
        Ok(chans)
    }
}

/// The channels ready to play: the first two as they are, and all of them mixed to one, 16 bit, to measure and draw.
pub fn pcm_of(chans: &[&[f32]], rate: u32) -> Pcm {
    let n = chans.first().map_or(0, |c| c.len());
    let k = 1.0 / chans.len().max(1) as f32;
    let data = (0..n).map(|i| (chans.iter().map(|c| c[i]).sum::<f32>() * k).clamp(-1.0, 1.0) * 32767.0).map(|v| v.round() as i16).collect();
    let left = chans.first().filter(|_| n <= FINE_FRAMES);
    let fine = left.map(|l| Fine {
        left: l.iter().map(|v| v * 32767.0).collect(),
        more: chans.get(1).filter(|r| *r != l).map(|r| r.iter().zip(*l).map(|(r, l)| (r - l) * 32767.0).collect()),
    });
    Pcm { data, rate, fine }
}

fn inst_of(pcm: Pcm) -> Arc<Inst> {
    let zone = Zone { end: pcm.data.len(), keys: (0, 127), vels: (0, 127), gain: 1.0, ..Zone::NONE };
    Arc::new(Inst::new(vec![zone], vec![pcm], true))
}

/// The zone one note of a sample sound plays: the Start and End markers (shares of the `len` frames), the root key, and
/// whether it loops (while the key is down, and on through the release: the envelope ends it).
pub fn zone(s: &Sound, len: usize, rate: u32) -> Zone {
    let at = |x: f32| (x.clamp(0.0, 1.0) as f64 * len as f64) as usize;
    let (start, end) = (at(s.0[START]).min(len.saturating_sub(1)), at(s.0[END]).min(len));
    let end = end.max(start + 1);
    let xfade = ((XFADE_SECS * rate as f32) as usize).min((end - start) / 4);
    // The loop must stay longer than twice the crossfade.
    let looped = (s.0[LOOP] > 0.5 && end - start > 2 * xfade + 8).then_some((start, end));
    Zone { keys: (0, 127), vels: (0, 127), start, end, looped, root: s.0[ROOT].round(), gain: 1.0, xfade, ..Zone::NONE }
}

/// What the panel and the synth know about a sample.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// No such id (a sound from a song that was never opened here).
    Unknown,
    Loading,
    Ready,
    /// Why it can't play (file missing, changed, damaged).
    Failed(String),
}

struct Entry {
    r: SampleRef,
    audio: OnceLock<Arc<Inst>>,
    /// Why the last read failed and when: the file may be back later.
    failed: Mutex<Option<(String, Instant)>>,
    asked: AtomicBool,
    /// One decode at a time.
    busy: Mutex<()>,
    /// The name the panel shows (the block it came from), empty when unknown. Not saved: after a restart the file's name shows.
    title: Mutex<String>,
    /// The file as it was when it was first looked at (see `kept`).
    stamp: OnceLock<Stamp>,
}

/// See `kept::stamp`.
type Stamp = (PathBuf, u64, std::time::SystemTime);

impl Entry {
    fn load(&self) {
        let _one = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        if self.audio.get().is_some() {
            return;
        }
        self.stamp();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.r.load(&TaskCtl::default()))).unwrap_or_else(|_| err("internal error"));
        let mut failed = self.failed();
        match r {
            Ok(pcm) => {
                let _ = self.audio.set(inst_of(pcm));
                *failed = None;
            }
            Err(e) => {
                let why = e.to_string();
                if failed.as_ref().is_none_or(|f| f.0 != why) {
                    log::line(&format!("sample: {}: {why}", self.r.path.display()));
                }
                *failed = Some((why, Instant::now()));
            }
        }
        self.asked.store(false, Relaxed);
    }

    fn stamp(&self) -> Option<&Stamp> {
        if self.stamp.get().is_none() {
            let _ = self.stamp.set(kept::stamp(&self.r.path)?);
        }
        self.stamp.get()
    }

    fn failed(&self) -> MutexGuard<'_, Option<(String, Instant)>> {
        self.failed.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Node {
    id: u32,
    entry: Entry,
    next: OnceLock<Box<Node>>,
}

/// A chain that only grows: it is read without a lock (the audio thread and the renders must always find a sample that is there).
#[derive(Default)]
pub struct Samples {
    first: OnceLock<Box<Node>>,
    /// One add at a time.
    adding: Mutex<()>,
}

impl Samples {
    pub fn global() -> &'static Samples {
        static G: OnceLock<Samples> = OnceLock::new();
        G.get_or_init(Samples::default)
    }

    fn entry(&self, id: u32) -> Option<&Entry> {
        std::iter::successors(self.first.get(), |n| n.next.get()).find(|n| n.id == id).map(|n| &n.entry)
    }

    /// The id of `r`, added when new. Nothing is read from disk yet.
    pub fn intern(&self, r: &SampleRef) -> u32 {
        self.add(r, None)
    }

    /// Like `intern`, with the audio already in hand (a block dragged onto the panel): it is ready at once.
    pub fn put(&self, r: &SampleRef, pcm: Pcm) -> u32 {
        self.add(r, Some(pcm))
    }

    fn add(&self, r: &SampleRef, pcm: Option<Pcm>) -> u32 {
        let _one = self.adding.lock().unwrap_or_else(|e| e.into_inner());
        let mut id = r.hash();
        // The same reference is the same sample; another one on the same hash takes the next free id.
        while let Some(e) = self.entry(id) {
            if e.r == *r {
                if let Some(p) = pcm {
                    let _ = e.audio.set(inst_of(p)); // an id known from a song, now with its audio in hand
                }
                return id;
            }
            id = id % 0xff_ffff + 1;
        }
        let audio = OnceLock::new();
        if let Some(p) = pcm {
            let _ = audio.set(inst_of(p));
        }
        let entry = Entry { r: r.clone(), audio, failed: Mutex::default(), asked: AtomicBool::new(false), busy: Mutex::new(()), title: Mutex::default(), stamp: OnceLock::new() };
        let mut end = &self.first;
        while let Some(n) = end.get() {
            end = &n.next;
        }
        let _ = end.set(Box::new(Node { id, entry, next: OnceLock::new() }));
        id
    }

    pub fn set_title(&self, id: u32, title: &str) {
        if let Some(e) = self.entry(id) {
            *e.title.lock().unwrap_or_else(|e| e.into_inner()) = title.to_string();
        }
    }

    pub fn title(&self, id: u32) -> String {
        self.entry(id).map(|e| e.title.lock().unwrap_or_else(|e| e.into_inner()).clone()).unwrap_or_default()
    }

    pub fn reference(&self, id: u32) -> Option<SampleRef> {
        self.entry(id).map(|e| e.r.clone())
    }

    /// The file `id` is read from, as it was then.
    pub fn stamp(&self, id: u32) -> Option<&Stamp> {
        self.entry(id)?.stamp()
    }

    /// The decoded sample, when it is ready. Never waits; the audio thread uses it.
    pub fn inst(&self, id: u32) -> Option<Arc<Inst>> {
        self.entry(id)?.audio.get().cloned()
    }

    pub fn state(&self, id: u32) -> State {
        let Some(e) = self.entry(id) else { return State::Unknown };
        if e.audio.get().is_some() {
            return State::Ready;
        }
        e.failed().as_ref().map_or(State::Loading, |f| State::Failed(f.0.clone()))
    }

    /// `id` is neither ready nor known to fail. Never waits.
    pub fn is_loading(&self, id: u32) -> bool {
        self.entry(id).is_some_and(|e| e.audio.get().is_none() && e.failed.try_lock().map_or(true, |f| f.is_none()))
    }

    /// Starts reading `id` on a background thread when nothing has yet; one that failed is tried again every `RETRY`. Never waits.
    pub fn want(&'static self, id: u32) {
        let Some(e) = self.entry(id).filter(|e| e.audio.get().is_none() && e.failed().as_ref().is_none_or(|f| f.1.elapsed() >= RETRY)) else { return };
        if !e.asked.swap(true, Relaxed) && std::thread::Builder::new().name("sample".into()).spawn(move || e.load()).is_err() {
            // no thread: asked again on the next frame
            if let Some(e) = self.entry(id) {
                e.asked.store(false, Relaxed);
            }
        }
    }

    /// Reads `id` on this thread (or waits for the thread that does): a render waits like this. False when it can't be had.
    pub fn load(&self, id: u32) -> bool {
        let Some(e) = self.entry(id) else { return false };
        e.load();
        e.audio.get().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::instrument::{params::Sound, NoteEvent, Synth};

    const RATE: u32 = 48_000;

    fn sine(hz: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (i as f32 * hz / RATE as f32 * std::f32::consts::TAU).sin() * 0.5).collect()
    }

    fn put(name: &str, x: &[f32]) -> (u32, SampleRef) {
        let r = SampleRef { path: PathBuf::from(format!("test-{name}.wav")), rate: RATE, channels: 1, start: 0, end: x.len() as u64 };
        (Samples::global().put(&r, pcm_of(&[x], RATE)), r)
    }

    fn sample_sound(id: u32, f: impl FnOnce(&mut Sound)) -> Sound {
        let mut s = Sound::default();
        s.pick_sample(id);
        s.set(index("brightness"), 1.0);
        s.set(index("release"), 5.0);
        s.set(index("volume"), 1.0);
        f(&mut s);
        s
    }

    fn play(s: Sound, key: u8, n: usize, off_at: Option<usize>) -> Vec<f32> {
        let mut synth = Synth::new(RATE);
        synth.jump_to(s);
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        synth.event(NoteEvent::NoteOn { key, velocity: 127 });
        let cut = off_at.unwrap_or(n);
        synth.render(&mut l[..cut], &mut r[..cut]);
        if cut < n {
            synth.event(NoteEvent::NoteOff { key });
            synth.render(&mut l[cut..], &mut r[cut..]);
        }
        l
    }

    /// Rising zero crossings per second over the middle of `x`.
    fn hz(x: &[f32]) -> f32 {
        let x = &x[x.len() / 4..x.len() * 3 / 4];
        x.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count() as f32 / (x.len() as f32 / RATE as f32)
    }

    fn max_jump(x: &[f32]) -> f32 {
        x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn the_root_key_plays_the_sample_as_it_is_and_twelve_above_plays_it_twice_as_fast() {
        let (id, _) = put("pitch", &sine(220.0, RATE as usize * 2));
        let at = |key| hz(&play(sample_sound(id, |s| s.set(ROOT, 57.0)), key, RATE as usize, None));
        let (same, up, down) = (at(57), at(69), at(45));
        assert!((same - 220.0).abs() < 3.0, "root key: {same} Hz");
        assert!((up - 440.0).abs() < 5.0, "+12: {up} Hz");
        assert!((down - 110.0).abs() < 3.0, "-12: {down} Hz");
    }

    #[test]
    fn start_and_end_cut_the_sample_and_odd_values_are_clamped() {
        let (id, _) = put("cut", &sine(220.0, RATE as usize));
        // Play the middle half once: it sounds for half a second, then stops.
        let x = play(sample_sound(id, |s| {
            s.set(START, 0.25);
            s.set(END, 0.75);
            s.set(ROOT, 60.0);
        }), 60, RATE as usize, None);
        let rms = |a: usize, b: usize| (x[a..b].iter().map(|v| v * v).sum::<f32>() / (b - a) as f32).sqrt();
        assert!(rms(2000, 20_000) > 0.05 && rms(30_000, 47_000) < 0.001, "{} then {}", rms(2000, 20_000), rms(30_000, 47_000));
        // Markers the wrong way round, or outside 0..1, still make a zone inside the sample.
        for (a, b) in [(0.9, 0.1), (-3.0, 7.0), (1.0, 1.0), (0.5, 0.5)] {
            let mut s = Sound::default();
            s.0[START] = a;
            s.0[END] = b;
            let z = zone(&s, 1000, RATE);
            assert!(z.start < z.end && z.end <= 1000, "{a},{b}: {}..{}", z.start, z.end);
        }
    }

    /// The largest step of a sine at `hz` as loud as `x`, and a tenth more.
    fn steepest(x: &[f32], hz: f32) -> f32 {
        1.1 * x.iter().fold(0.0f32, |m, v| m.max(v.abs())) * std::f32::consts::TAU * hz / RATE as f32
    }

    #[test]
    fn a_loop_wraps_without_a_click_and_keeps_sounding() {
        // A sine whose period does not divide the loop: a plain wrap would step by up to 0.5.
        let (id, _) = put("loop", &sine(441.3, RATE as usize / 4));
        let s = sample_sound(id, |s| {
            s.set(LOOP, 1.0);
            s.set(START, 0.1);
            s.set(END, 0.9);
            s.set(ROOT, 60.0);
        });
        let x = play(s, 60, RATE as usize * 2, None);
        assert!(max_jump(&x[2000..]) < steepest(&x, 441.3), "max step {}", max_jump(&x[2000..]));
        assert!(x[RATE as usize..].iter().any(|v| v.abs() > 0.03), "still sounding after 25 loops");
        // Without Loop the same note is over after a quarter of a second.
        let once = play(sample_sound(id, |s| s.set(ROOT, 60.0)), 60, RATE as usize, None);
        assert!(once[20_000..].iter().all(|v| v.abs() < 0.001));
        assert!(max_jump(&once) < steepest(&once, 441.3), "the end of a one-shot fades out: {}", max_jump(&once));
    }

    #[test]
    fn a_released_loop_follows_the_release_and_does_not_click() {
        let (id, _) = put("release", &sine(330.7, RATE as usize / 2));
        let s = sample_sound(id, |s| {
            s.set(LOOP, 1.0);
            s.set(ROOT, 60.0);
            s.set(index("release"), 50.0);
        });
        let x = play(s, 60, RATE as usize, Some(RATE as usize / 4));
        assert!(max_jump(&x[2000..]) < steepest(&x, 330.7), "max step {}", max_jump(&x[2000..]));
        assert!(x[RATE as usize / 4 + 10_000..].iter().all(|v| v.abs() < 0.001), "silent after the release");
    }

    /// A sample was mixed to mono and cut to 16 bit: its two sides and its quiet end are heard as they were recorded.
    #[test]
    fn a_stereo_sample_plays_its_two_sides_and_a_quiet_one_is_not_cut_to_16_bit() {
        let quiet: Vec<f32> = sine(330.0, 9600).iter().map(|x| x * 2e-5).collect(); // under one step of 16 bit
        let r = SampleRef { path: PathBuf::from("two sides.wav"), rate: RATE, channels: 2, start: 0, end: 9600 };
        let id = Samples::global().put(&r, pcm_of(&[&sine(220.0, 9600), &quiet], RATE));
        let mut synth = Synth::new(RATE);
        synth.jump_to(sample_sound(id, |_| {}));
        synth.event(NoteEvent::NoteOn { key: 60, velocity: 100 });
        let (mut l, mut r) = (vec![0.0; 9600], vec![0.0; 9600]);
        synth.render(&mut l, &mut r);
        let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        let turns = |x: &[f32]| x.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        let n = (turns(&l[2400..]), turns(&r[2400..]));
        assert!((32..=33).contains(&n.0) && (49..=50).contains(&n.1), "220 Hz on the left, 330 on the right: {n:?}");
        let share = rms(&r[2400..]) / rms(&l[2400..]) / (rms(&quiet) / rms(&sine(220.0, 9600)));
        assert!((share - 1.0).abs() < 0.05, "{share}");
    }

    /// What ten notes of a sample cost the callback, for 10 ms of sound (run with `--profile fast -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn ten_notes_of_a_stereo_sample() {
        let (a, b) = (sine(220.0, 480_000), sine(330.0, 480_000));
        for (what, chans) in [("mono", vec![&a[..]]), ("stereo", vec![&a[..], &b[..]])] {
            let r = SampleRef { path: PathBuf::from(what), rate: RATE, channels: chans.len() as u16, start: 0, end: 480_000 };
            let id = Samples::global().put(&r, pcm_of(&chans, RATE));
            let mut synth = Synth::new(RATE);
            synth.jump_to(sample_sound(id, |_| {}));
            (50..60).for_each(|key| synth.event(NoteEvent::NoteOn { key, velocity: 100 }));
            let (mut l, mut r) = (vec![0.0; 480], vec![0.0; 480]);
            let mut t: Vec<_> = (0..300).map(|_| { let at = Instant::now(); synth.render(&mut l, &mut r); at.elapsed() }).collect();
            t.sort();
            println!("SAMPLE {what}: {:?} per 10 ms, {} voices", t[150], synth.active_voices());
        }
    }

    #[test]
    fn a_missing_file_is_a_clear_state_and_notes_are_silent() {
        let r = SampleRef { path: PathBuf::from("Z:/no/such/dir/gone.wav"), rate: RATE, channels: 2, start: 0, end: 1000 };
        let id = Samples::global().intern(&r);
        assert_eq!(Samples::global().state(id), State::Loading);
        assert!(!Samples::global().load(id));
        let State::Failed(why) = Samples::global().state(id) else { panic!("failed") };
        assert!(why.contains("gone.wav"), "{why}");
        let x = play(sample_sound(id, |_| {}), 60, 4800, None);
        assert!(x.iter().all(|v| *v == 0.0), "silent, and no oscillator in its place");
        assert_eq!(Samples::global().state(0), State::Unknown);
    }

    #[test]
    fn the_same_reference_is_the_same_id_and_a_raw_copy_reads_back_by_range() {
        let dir = crate::core::session::tests::dir("sample-raw");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("src-7.f32");
        let (l, r) = (sine(220.0, 4800), sine(330.0, 4800));
        crate::core::session::write_planar(&path, &[l.clone(), r.clone()], &TaskCtl::default()).unwrap();
        let rf = SampleRef { path: path.clone(), rate: RATE, channels: 2, start: 1000, end: 3000 };
        let id = Samples::global().intern(&rf);
        assert_eq!(Samples::global().intern(&rf.clone()), id);
        assert_eq!(Samples::global().reference(id), Some(rf.clone()));
        assert!(Samples::global().load(id));
        let inst = Samples::global().inst(id).unwrap();
        assert_eq!(inst.pcm[0].data.len(), 2000);
        let want = ((l[1500] + r[1500]) / 2.0 * 32767.0).round() as i16;
        assert_eq!(inst.pcm[0].data[500], want, "left and right mixed to mono");
        assert!(Samples::global().intern(&SampleRef { end: 2999, ..rf }) != id);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_mine_sound_keeps_its_sample_reference_and_an_old_preset_still_loads() {
        use crate::core::instrument::preset;
        let r = SampleRef { path: PathBuf::from("C:/Mes sons/a #b/é.wav"), rate: 44_100, channels: 2, start: 10, end: 500 };
        let id = Samples::global().intern(&r);
        let mut sound = Sound::default();
        sound.pick_sample(id);
        sound.set(START, 0.25);
        let back = preset::parse(&preset::to_text(&sound, None));
        assert_eq!(back.sound.sample(), id, "the same reference is the same id");
        assert!(!back.sound.differs(&sound) && back.unknown.is_empty(), "{:?}", back.unknown);
        let old = preset::parse("shape = 0.5
");
        assert_eq!(old.sound.sample(), 0);
    }

    /// Writes a take played with a looped sample to `%TEMP%micus-sample-listen.wav` for a listen (`cargo test -- --ignored sample_listen`).
    #[test]
    #[ignore = "writes a file to listen to"]
    fn sample_listen_take() {
        use crate::core::instrument::{render, Note};
        // A bell-like sample: a decaying chord, then a steady part to loop (a slightly out of tune pair, so its loop is not seamless by luck).
        let x: Vec<f32> = (0..RATE as usize * 2).map(|i| { let t = i as f32 / RATE as f32; (t * 261.6 * std::f32::consts::TAU).sin() * 0.4 * (-t * 3.0).exp() + ((t * 220.0 * std::f32::consts::TAU).sin() + (t * 221.7 * std::f32::consts::TAU).sin()) * 0.15 }).collect();
        let (id, _) = put("listen", &x);
        let sound = sample_sound(id, |s| {
            s.set(LOOP, 1.0);
            s.set(START, 0.3);
            s.set(END, 0.9);
            s.set(ROOT, 57.0);
            s.set(index("attack"), 8.0);
            s.set(index("release"), 300.0);
        });
        let n = |start: u64, len: u64, key| Note { start: start * RATE as u64 / 10, len: len * RATE as u64 / 10, key, velocity: 100, bend: Default::default() };
        let notes = [n(0, 20, 57), n(25, 20, 60), n(50, 20, 64), n(75, 5, 57), n(80, 5, 57), n(85, 5, 57), n(95, 30, 69)];
        let [l, _] = render::notes(&sound, &notes, RATE, RATE as u64 * 2);
        let spec = hound::WavSpec { channels: 1, sample_rate: RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(crate::core::sys::test_root().join("micus-sample-listen.wav"), spec).unwrap();
        l.iter().for_each(|v| w.write_sample((v * 32767.0) as i16).unwrap());
        w.finalize().unwrap();
        assert!(max_jump(&l) < 0.05, "max step {}", max_jump(&l));
    }

    /// D22: a sample that failed plays once its file is back, or its audio is in hand.
    #[test]
    fn a_failed_sample_can_come_back() {
        let r = SampleRef { path: PathBuf::from("Z:/no/such/dir/back.wav"), rate: RATE, channels: 1, start: 0, end: 480 };
        let s = Samples::global();
        let id = s.intern(&r);
        assert!(!s.load(id) && matches!(s.state(id), State::Failed(_)));
        assert_eq!(s.put(&r, pcm_of(&[&sine(220.0, 480)], RATE)), id);
        assert_eq!(s.state(id), State::Ready);
        let path = crate::core::sys::test_root().join("micus-test-sample-back.f32");
        let _ = std::fs::remove_file(&path);
        let id = s.intern(&SampleRef { path: path.clone(), ..r });
        assert!(!s.load(id));
        crate::core::session::write_planar(&path, &[sine(220.0, 480)], &TaskCtl::default()).unwrap();
        assert!(s.load(id) && s.state(id) == State::Ready);
        let _ = std::fs::remove_file(path);
    }
}

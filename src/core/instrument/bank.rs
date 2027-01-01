//! The recorded instruments: one SoundFont (MuseScore General, MIT) downloaded once, then decoded an instrument at a time on a
//! background thread and kept. The audio thread reads a ready instrument without a lock, an allocation or a free: each
//! instrument sits in a `OnceLock` that is set once and never emptied while the bank lives.

use super::{even::{self, Heard}, gm, hold::Held, sf::{self, Sf}};
use crate::core::{err, log, sys, task::TaskCtl, tools, Result};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        Arc, Mutex, OnceLock,
    },
};

pub const URL: &str = "https://ftp.osuosl.org/pub/musescore/soundfont/MuseScore_General/MuseScore_General.sf3";
pub const SHA256: &str = "5b85b6c2c61d10b2b91cddd41efcce7b25cd31c8271d511c73afafbef20b6fa3";
pub const BYTES: u64 = 39_900_972;
pub const FILE: &str = "MuseScore_General.sf3";

/// Most zones one note plays at once (a stereo pair counts once: one side is taken).
pub const MAX_LAYERS: usize = 4;
/// All the decoded samples of one instrument, in bytes.
const MAX_INST_BYTES: usize = 512 << 20;

/// One recorded sample, mono.
pub struct Pcm {
    pub data: Box<[i16]>,
    pub rate: u32,
    /// The user's own samples: what is played (`data` is then only what is measured and drawn).
    pub fine: Option<Fine>,
}

/// A sample as it was recorded, at the scale of `Pcm::data`: the left side (or the only one), and what the right has more than it.
pub struct Fine {
    pub left: Box<[f32]>,
    pub more: Option<Box<[f32]>>,
}

/// What one zone of an instrument plays: a stretch of a sample with its tuning, level, loop and volume envelope.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zone {
    pub keys: (u8, u8),
    pub vels: (u8, u8),
    pub pcm: usize,
    /// Frames of the sample played: `start..end`.
    pub start: usize,
    pub end: usize,
    pub looped: Option<(usize, usize)>,
    /// Loop mode 3: the loop ends with the key and the rest of the sample plays out.
    pub until_release: bool,
    /// The key at which the sample sounds as recorded, and the tuning on top (cents), and cents per key.
    pub root: f32,
    pub cents: f32,
    pub scale: f32,
    /// Linear gain from the zone's attenuation.
    pub gain: f32,
    /// Volume envelope: seconds, and the sustain level (linear). Hold and decay shorten by `*_key` timecents per key above C4.
    pub delay: f32,
    pub attack: f32,
    pub hold: f32,
    pub decay: f32,
    pub sustain: f32,
    pub release: f32,
    pub hold_key: f32,
    pub decay_key: f32,
    /// Low-pass of the zone in Hz, 0 when it is open.
    pub cutoff: f32,
    /// A note of an exclusive class cuts the ones sounding in the same class (the hi-hat).
    pub excl: u8,
    /// Frames of crossfade where a loop wraps (the loop is that much shorter) and of fade-out at the end of a sound that does not loop; 0 for none.
    pub xfade: usize,
}

impl Zone {
    /// A zone that plays nothing: what an idle layer holds.
    pub const NONE: Zone = Zone { keys: (0, 0), vels: (0, 0), pcm: 0, start: 0, end: 0, looped: None, until_release: false, root: 60.0, cents: 0.0, scale: 100.0, gain: 0.0, delay: 0.0, attack: 0.0, hold: 0.0, decay: 0.0, sustain: 1.0, release: 0.0, hold_key: 0.0, decay_key: 0.0, cutoff: 0.0, excl: 0, xfade: 0 };
}

/// Which zones a note plays (indexes into `Inst::zones`) and which instrument they come from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Src {
    pub slot: u8,
    pub n: u8,
    pub zones: [u16; MAX_LAYERS],
    /// A sample sound: its one zone is made from the sound's settings for each note (`sample::zone`), not read from the instrument.
    pub over: Option<Zone>,
}

impl Src {
    /// The oscillator.
    pub const OSC: Src = Src { slot: 0, n: 0, zones: [0; MAX_LAYERS], over: None };
}

pub struct Inst {
    pub zones: Vec<Zone>,
    pub pcm: Vec<Pcm>,
    /// What each zone plays when its note must keep its level; zones that play the same stretch share it.
    pub held: Vec<Arc<Held>>,
    /// What each of `pcm` sounds like, to work out how loud a note of it will be.
    pub heard: Vec<Heard>,
    /// The first of `pcm` each is in step with (itself, or the other side of a stereo recording): the two add up as one.
    pub step: Vec<usize>,
}

impl Inst {
    /// `own_loop`: see `Held::new`.
    pub fn new(zones: Vec<Zone>, pcm: Vec<Pcm>, own_loop: bool) -> Inst {
        let mut held: Vec<Arc<Held>> = Vec::new();
        for (i, z) in zones.iter().enumerate() {
            let same = zones[..i].iter().position(|y| (y.pcm, y.start, y.end, y.looped) == (z.pcm, z.start, z.end, z.looped));
            held.push(same.map_or_else(|| Arc::new(Held::new(&pcm[z.pcm], z, own_loop)), |j| held[j].clone()));
        }
        let heard = pcm.iter().map(|p| even::hear(p, own_loop)).collect();
        let step = (0..pcm.len()).map(|i| (0..i).find(|&j| even::in_step(&pcm[i], &pcm[j])).unwrap_or(i)).collect();
        Inst { zones, pcm, held, heard, step }
    }

    /// The zones that play `key` at `velocity`: the ones whose ranges hold both, else the zone nearest in key.
    pub fn pick(&self, slot: u8, key: u8, velocity: u8) -> Src {
        let mut s = Src { slot, n: 0, zones: [0; MAX_LAYERS], over: None };
        let hit = |z: &Zone| (z.keys.0..=z.keys.1).contains(&key) && (z.vels.0..=z.vels.1).contains(&velocity);
        for (i, _) in self.zones.iter().enumerate().filter(|(_, z)| hit(z)).take(MAX_LAYERS) {
            s.zones[s.n as usize] = i as u16;
            s.n += 1;
        }
        if s.n == 0 {
            let dist = |z: &Zone| (z.keys.0 as i32 - key as i32).max(key as i32 - z.keys.1 as i32).max(0);
            if let Some((i, _)) = self.zones.iter().enumerate().filter(|(_, z)| (z.vels.0..=z.vels.1).contains(&velocity)).min_by_key(|(_, z)| dist(z)) {
                s.zones[0] = i as u16;
                s.n = 1;
            }
        }
        s
    }

    /// Most zones any key and velocity plays at once (what `MAX_LAYERS` must cover).
    pub fn layers_needed(&self) -> usize {
        (0..128u8).flat_map(|k| (1..=127u8).step_by(3).map(move |v| (k, v))).map(|(k, v)| self.zones.iter().filter(|z| (z.keys.0..=z.keys.1).contains(&k) && (z.vels.0..=z.vels.1).contains(&v)).count()).max().unwrap_or(0)
    }
}

/// Where `want` finds an instrument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Ready,
    Loading,
    /// No bank file on disk.
    Missing,
    /// The file is there but this instrument can't be read from it.
    Failed,
}

pub struct Bank {
    path: PathBuf,
    sf: Mutex<Option<Arc<Sf>>>,
    slots: Vec<OnceLock<Arc<Inst>>>,
    /// One decode of a slot at a time (the others wait for it).
    busy: Vec<Mutex<()>>,
    asked: Vec<AtomicBool>,
    /// Slots that could not be read: not tried again until `forget_failures`.
    failed: Vec<AtomicBool>,
    /// How many instruments have finished loading: a change means something may be ready that was not.
    done: AtomicU64,
    /// The file could not be opened as a SoundFont.
    damaged: AtomicBool,
    /// Zones get the gain of `gm::level` (off for the tiny banks of the tests, whose slots are not the real instruments).
    leveled: bool,
}

/// `%LOCALAPPDATA%\Micus\sounds\MuseScore_General.sf3`, or `MICUS_BANK`.
pub fn default_path() -> PathBuf {
    std::env::var_os("MICUS_BANK").filter(|p| !p.is_empty()).map(PathBuf::from).unwrap_or_else(|| sys::local_dir().join("sounds").join(FILE))
}

#[cfg(test)]
thread_local! {
    /// Tests: the bank this thread's `global()` gives.
    pub static TEST_BANK: std::cell::RefCell<Option<Arc<Bank>>> = const { std::cell::RefCell::new(None) };
}

impl Bank {
    pub fn at(path: PathBuf) -> Arc<Bank> {
        Self::new(path, true)
    }

    /// A bank whose instruments keep the levels of the file (tests with a made-up file).
    #[cfg(test)]
    pub fn raw(path: PathBuf) -> Arc<Bank> {
        Self::new(path, false)
    }

    fn new(path: PathBuf, leveled: bool) -> Arc<Bank> {
        let n = gm::LAST as usize + 1;
        let flags = || (0..n).map(|_| AtomicBool::new(false)).collect();
        Arc::new(Bank { path, sf: Mutex::new(None), slots: (0..n).map(|_| OnceLock::new()).collect(), busy: (0..n).map(|_| Mutex::new(())).collect(), asked: flags(), failed: flags(), done: AtomicU64::new(0), damaged: AtomicBool::new(false), leveled })
    }

    /// The program's bank: the same one for every synth, so a decoded instrument is shared.
    pub fn global() -> Arc<Bank> {
        #[cfg(test)]
        if let Some(b) = TEST_BANK.with(|b| b.borrow().clone()) {
            return b;
        }
        static GLOBAL: OnceLock<Arc<Bank>> = OnceLock::new();
        GLOBAL.get_or_init(|| Bank::at(default_path())).clone()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn exists(&self) -> bool {
        self.path.is_file()
    }

    /// True when the file is not a usable SoundFont (the app downloads it again).
    pub fn damaged(&self) -> bool {
        self.damaged.load(Relaxed)
    }

    pub fn done(&self) -> u64 {
        self.done.load(Relaxed)
    }

    /// The decoded instrument `slot` when it is ready: no lock, no allocation.
    pub fn get(&self, slot: u8) -> Option<&Inst> {
        self.slots.get(slot as usize)?.get().map(|i| &**i)
    }

    /// After the file was replaced: what could not be read is tried again.
    pub fn forget_failures(&self) {
        self.damaged.store(false, Relaxed);
        *self.sf.lock().unwrap_or_else(|e| e.into_inner()) = None;
        for (f, a) in self.failed.iter().zip(&self.asked) {
            if f.swap(false, Relaxed) {
                a.store(false, Relaxed);
            }
        }
    }

    pub fn is_ready(&self, slot: u8) -> bool {
        slot == 0 || self.get(slot).is_some()
    }

    /// `want` has asked for `slot` and it is not there yet: no lock.
    pub fn is_loading(&self, slot: u8) -> bool {
        let i = slot as usize;
        slot > 0 && self.get(slot).is_none() && self.asked.get(i).is_some_and(|a| a.load(Relaxed)) && !self.failed[i].load(Relaxed)
    }

    /// Starts decoding `slot` in the background when it is not yet, and says where it stands. Never blocks.
    pub fn want(self: &Arc<Self>, slot: u8) -> State {
        let Some(cell) = self.slots.get(slot as usize).filter(|_| slot > 0) else { return State::Ready };
        if cell.get().is_some() {
            return State::Ready;
        }
        if self.failed[slot as usize].load(Relaxed) {
            return State::Failed;
        }
        if !self.exists() {
            return State::Missing;
        }
        if !self.asked[slot as usize].swap(true, Relaxed) {
            let me = self.clone();
            if std::thread::Builder::new().name("bank".into()).spawn(move || {
                me.load(slot);
            }).is_err() {
                self.asked[slot as usize].store(false, Relaxed);
            }
        }
        State::Loading
    }

    /// Decodes `slot` on this thread (or waits for the thread that does): an export waits like this. False when it can't be had.
    pub fn load(&self, slot: u8) -> bool {
        let Some(cell) = self.slots.get(slot as usize).filter(|_| slot > 0) else { return true };
        if cell.get().is_some() {
            return true;
        }
        if self.failed[slot as usize].load(Relaxed) || !self.exists() {
            return false;
        }
        let _one_at_a_time = self.busy[slot as usize].lock().unwrap_or_else(|e| e.into_inner());
        if cell.get().is_some() {
            return true;
        }
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.build(slot))).unwrap_or_else(|_| err("internal error"));
        let ok = match r {
            Ok(i) => cell.set(Arc::new(i)).is_ok(),
            Err(e) => {
                log::line(&format!("bank: instrument {slot}: {e}"));
                self.failed[slot as usize].store(true, Relaxed);
                false
            }
        };
        self.done.fetch_add(1, Relaxed);
        ok
    }

    fn sf(&self) -> Result<Arc<Sf>> {
        let mut g = self.sf.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = &*g {
            return Ok(s.clone());
        }
        let s = Arc::new(Sf::open(&self.path).inspect_err(|_| self.damaged.store(true, Relaxed))?);
        *g = Some(s.clone());
        Ok(s)
    }

    fn build(&self, slot: u8) -> Result<Inst> {
        let sf = self.sf()?;
        let (bank, preset) = gm::address(slot).ok_or_else(|| crate::core::Error::Msg("no such instrument".into()))?;
        let p = sf.find(bank, preset).ok_or_else(|| crate::core::Error::Msg("the file does not have this instrument".into()))?;
        let mut zones = sf.zones(p);
        // One side of a stereo pair: the synth is mono before its effects, and adding the two sides combs.
        zones.retain(|z| sf.shdr[z.sample].kind & sf::RIGHT == 0);
        let (mut pcm, mut ids, mut bytes) = (Vec::<Pcm>::new(), Vec::<(usize, Option<usize>)>::new(), 0usize);
        let mut out = Vec::new();
        for z in zones {
            let slot_of = match ids.iter().find(|(s, _)| *s == z.sample) {
                Some((_, i)) => *i,
                None => {
                    let i = match sf.read_sample(z.sample) {
                        Ok((data, rate)) => {
                            bytes += data.len() * 2;
                            if bytes > MAX_INST_BYTES {
                                return err("this instrument is too big");
                            }
                            pcm.push(Pcm { data: data.into_boxed_slice(), rate, fine: None });
                            Some(pcm.len() - 1)
                        }
                        Err(e) => {
                            log::line(&format!("bank: sample {}: {e}", z.sample));
                            None
                        }
                    };
                    ids.push((z.sample, i));
                    i
                }
            };
            if let Some(i) = slot_of {
                let mut zone = zone_of(&z, &sf.shdr[z.sample], i, &pcm[i]);
                if self.leveled {
                    zone.gain *= gm::level(slot);
                }
                out.push(zone);
            }
        }
        out.retain(|z| z.start < z.end);
        if out.is_empty() {
            return err("this instrument has no sound");
        }
        Ok(Inst::new(out, pcm, false))
    }
}

/// Seconds of `tc` timecents (a very small one is no time at all).
fn secs(tc: i32) -> f32 {
    if tc <= -11_900 { 0.0 } else { (tc.min(8000) as f32 / 1200.0).exp2() }
}

fn zone_of(z: &sf::Zone, sh: &sf::Shdr, pcm_i: usize, pcm: &Pcm) -> Zone {
    let g = &z.g;
    let len = pcm.data.len() as i64;
    let off = |a: usize, coarse: usize| g[a] as i64 + g[coarse] as i64 * 32768;
    // SF2 keeps loop points as offsets into the whole sample chunk, SF3 inside the sample itself.
    let rel = if sh.kind & sf::COMPRESSED != 0 { 0 } else { sh.start as i64 };
    let start = off(sf::START_OFS, sf::START_COARSE).clamp(0, len);
    let end = (len + off(sf::END_OFS, sf::END_COARSE)).clamp(start, len);
    let ls = sh.start_loop as i64 - rel + off(sf::LOOP_START_OFS, sf::LOOP_START_COARSE);
    let le = sh.end_loop as i64 - rel + off(sf::LOOP_END_OFS, sf::LOOP_END_COARSE);
    let mode = g[sf::SAMPLE_MODES] & 3;
    let looped = ((mode == 1 || mode == 3) && ls >= 0 && ls + 8 <= le && le <= end).then_some((ls as usize, le as usize));
    let root = if (0..=127).contains(&g[sf::ROOT_KEY]) { g[sf::ROOT_KEY] } else if sh.pitch <= 127 { sh.pitch as i32 } else { 60 };
    let fc = g[sf::FILTER_FC];
    Zone {
        keys: z.keys,
        vels: z.vels,
        pcm: pcm_i,
        start: start as usize,
        end: end as usize,
        looped,
        until_release: looped.is_some() && mode == 3,
        root: root as f32,
        cents: (g[sf::COARSE_TUNE] * 100 + g[sf::FINE_TUNE] + sh.correction as i32) as f32,
        scale: g[sf::SCALE_TUNING] as f32,
        gain: 10f32.powf(-(g[sf::ATTENUATION].clamp(0, 1440) as f32) / 200.0),
        delay: secs(g[sf::DELAY_VOL]),
        attack: secs(g[sf::ATTACK_VOL]),
        hold: secs(g[sf::HOLD_VOL]),
        decay: secs(g[sf::DECAY_VOL]),
        sustain: 10f32.powf(-(g[sf::SUSTAIN_VOL].clamp(0, 1440) as f32) / 200.0),
        release: secs(g[sf::RELEASE_VOL]),
        hold_key: g[sf::KEYNUM_HOLD].clamp(-1200, 1200) as f32,
        decay_key: g[sf::KEYNUM_DECAY].clamp(-1200, 1200) as f32,
        cutoff: if fc < 13_000 { (8.176 * (fc.max(1500) as f32 / 1200.0).exp2()).min(20_000.0) } else { 0.0 },
        excl: g[sf::EXCLUSIVE].clamp(0, 255) as u8,
        xfade: 0,
    }
}

/// The release of instrument `slot` at C4, in ms, read from the file's tables alone (nothing decoded).
pub fn release_ms(sf: &Sf, slot: u8) -> Option<f32> {
    let (bank, preset) = gm::address(slot)?;
    let zones = sf.zones(sf.find(bank, preset)?);
    let z = zones.iter().find(|z| (z.keys.0..=z.keys.1).contains(&60) && (z.vels.0..=z.vels.1).contains(&100)).or(zones.first())?;
    Some(secs(z.g[sf::RELEASE_VOL]) * 1000.0)
}

/// Downloads the bank to `path()` (a `.part` file renamed when its checksum is right). Cancel leaves nothing behind.
pub fn download(ctl: &TaskCtl) -> Result<()> {
    download_to(&default_path(), URL, SHA256, ctl)
}

fn download_to(dest: &Path, url: &str, sha: &str, ctl: &TaskCtl) -> Result<()> {
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let part = dest.with_extension("sf3.part");
    let r = tools::fetch_to(&tools::agent(), "the instruments", url, sha, &part, ctl, &|p| ctl.set_progress(p)).and_then(|()| Ok(std::fs::rename(&part, dest)?));
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    } else {
        log::line(&format!("bank: downloaded {}", dest.display()));
    }
    r
}

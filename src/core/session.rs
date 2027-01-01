//! The autosaved working state of a song (its folder in `Music\Micus`, see `songs`): one raw file per source that is
//! not a file on disk (`src-<id>.f32`, written once, planar f32 LE), and a small
//! `index.toml` (block lists, undo/redo history, UI state) rewritten atomically on change.
//! Sources decoded from a file are referenced by path instead of being copied.

use super::{
    decode,
    edit::Change,
    err,
    history::Step,
    instrument::{pad::{self, ArpStyle}, params, render, sample::{SampleRef, Samples}, sung::{VoiceOpts, VoiceSrc}, take, Bend, Frame, Instrument, Note, NoteSrc, Sound, BEND_POINTS, TAIL_SECS},
    log,
    effects::{chain::{BlockFx, Chain, FxKey, Mix, CLICKS}, VoiceFx, VoiceSet},
    model::{next_id, reserve_ids, Block, FileRef, Project, Source, SourceInfo, Track, MAX_DB, MIN_DB, TEMPOS, TRACK_COLORS},
    task::TaskCtl,
    Error, Result,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs::File,
    hash::{Hash, Hasher},
    io::{BufReader, BufWriter, Read, Write},
    path::{Component, Path, PathBuf, Prefix},
    sync::{Arc, Mutex},
};

pub const INDEX: &str = "index.toml";
const META: &str = "meta.toml";
/// Where the song is looked at (`UiState::take_view`), when only that changed since the index was written: scrolling does not write the history again.
const VIEW: &str = "view.toml";
/// The index as it was, when lines of it had to be left out: the next save writes the song without them.
const DAMAGED: &str = "index-damaged.toml";
/// 2: several tracks with their settings. A version 1 index (one block list) loads as one track.
/// 3: block effects and names (an older Micus refuses a song that has them instead of playing its caches as silence).
/// 4: what a take moved (`NotesRec::moves`), a take several sources share (`NotesRec::same`), the Convert to mono and Repair clicks steps,
/// the amount of Noise reduction.
/// 5: a chain in an order of its own, effects on a track (`TrackRec::effects`), EQ, Compressor and Pump.
/// 6: blocks of notes made sound (`NotesRec::frozen`).
/// 7: the level of a take's notes (`NoteEvent::Level`: the gamepad's Balance).
/// 8: the song's scale, key and tempo (`ProjectRec::key`, `ProjectRec::tempo`).
/// An older Micus drops what it does not know without a word, and its next save loses it: anything new it could meet (a kind of `take::line`,
/// a chain step, a field that matters) needs a new number here, given by `needs` to the songs that hold it, and only to them.
const VERSION: u32 = 8;

/// The version a song is written with: the oldest Micus that reads all of it.
fn needs(sources: &[SourceRec], projects: &[&ProjectRec]) -> u32 {
    if projects.iter().any(|p| p.key.is_some() || p.tempo.is_some()) {
        return 8;
    }
    if sources.iter().filter_map(|s| s.notes.as_ref()).any(|n| n.moves.iter().any(|l| l.starts_with("level "))) {
        return 7;
    }
    if sources.iter().any(|s| s.notes.as_ref().is_some_and(|n| n.frozen.is_some())) {
        return 6;
    }
    let chains = || sources.iter().filter_map(|s| s.fx.as_ref()).map(|k| &k.chain).chain(projects.iter().flat_map(|p| &p.tracks).flat_map(|t| &t.fx).map(|f| &f.chain));
    let five = |c: &Chain| c.clone().by_kind() != *c || c.0.iter().any(|s| matches!(s.key.as_str(), "eq" | "compressor" | "pump"));
    if chains().any(five) || projects.iter().flat_map(|p| &p.tracks).any(|t| t.effects.is_some()) {
        return 5;
    }
    let new = |c: &Chain| c.0.iter().any(|s| matches!(s.key.as_str(), "mono" | "denoise" | CLICKS));
    let four = sources.iter().any(|s| s.notes.as_ref().is_some_and(|n| !n.moves.is_empty() || n.same.is_some())) || chains().any(new);
    if four { 4 } else { 3 }
}

/// Ids of raw files some source in memory still uses (or is writing): never garbage-collected.
static LIVE: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// Ids of the copies instruments play samples from: never garbage-collected while the program runs, as the sample registry never
/// drops one. An index built before a copy was made, or without the older undo steps, does not list it.
static COPIES: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());

/// A source's copy in the session folder. The file outlives this handle: it is deleted by the
/// next index save once nothing references it, so a crash never leaves the index pointing at nothing.
#[derive(Debug)]
pub struct RawFile {
    id: u64,
    path: PathBuf,
}

impl RawFile {
    fn new(dir: &Path, id: u64) -> Arc<RawFile> {
        LIVE.lock().unwrap().push(id);
        Arc::new(RawFile { id, path: dir.join(format!("src-{id}.f32")) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for RawFile {
    fn drop(&mut self) {
        let mut live = LIVE.lock().unwrap();
        if let Some(i) = live.iter().position(|&x| x == self.id) {
            live.swap_remove(i);
        }
    }
}

/// Writes every in-memory source of `p` that has no copy on disk yet into `dir`.
pub fn persist(p: &Project, dir: &Path, ctl: &TaskCtl) -> Result<()> {
    p.sources().iter().try_for_each(|s| persist_source(s, dir, ctl))
}

/// Writes `s` into `dir` unless its samples are already on disk.
pub fn persist_source(s: &Source, dir: &Path, ctl: &TaskCtl) -> Result<()> {
    if let Some(o) = &s.origin {
        persist_source(o, dir, ctl)?;
    }
    if s.is_loaded() && !s.on_disk() { write_raw(s, dir, ctl) } else { Ok(()) }
}

fn write_raw(s: &Source, dir: &Path, ctl: &TaskCtl) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let raw = s.raw.get().cloned().unwrap_or_else(|| RawFile::new(dir, s.id));
    write_planar(&raw.path, &s.data, ctl)?;
    let _ = s.raw.set(raw);
    Ok(())
}

/// Writes `data` (planar f32 LE) to `path` through a synced temp file.
pub fn write_planar(path: &Path, data: &[Vec<f32>], ctl: &TaskCtl) -> Result<()> {
    let tmp = path.with_extension("f32.tmp");
    let res = (|| -> Result<()> {
        let mut w = BufWriter::new(File::create(&tmp)?);
        let mut buf = Vec::with_capacity(1 << 18);
        let total = (data.iter().map(Vec::len).sum::<usize>()).max(1) as f32;
        let mut done = 0;
        for ch in data {
            for chunk in ch.chunks(1 << 16) {
                ctl.check()?;
                buf.clear();
                buf.extend(chunk.iter().flat_map(|x| x.to_le_bytes()));
                w.write_all(&buf)?;
                done += chunk.len();
                ctl.set_progress(done as f32 / total);
            }
        }
        w.into_inner().map_err(|e| Error::from(e.into_error()))?.sync_all()?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

/// Where the frames `start..end` of `s` can be read back for a sample sound: the original file (audio stays a reference), else the
/// source's copy in the song folder `dir` (a recording: written now if the autosave has not yet). A note block has no file, its audio
/// being a cache the synth renders: the stretch is written as a copy of its own.
pub fn sample_ref(s: &Source, start: u64, end: u64, dir: &Path, ctl: &TaskCtl) -> Result<SampleRef> {
    let mk = |path: PathBuf, start, end| SampleRef { path, rate: s.rate, channels: s.channels(), start, end };
    if s.notes.is_none() && s.fx_key.is_none() {
        if let Some(f) = s.file.as_ref().filter(|f| f.exists()) {
            return Ok(mk(f.path.clone(), start, end));
        }
        persist_source(s, dir, ctl)?;
        return match s.raw.get().filter(|r| r.path.is_file()) {
            Some(r) => {
                COPIES.lock().unwrap().insert(s.id);
                Ok(mk(r.path.clone(), start, end))
            }
            None => err(format!("{} is missing.", s.info.name)),
        };
    }
    let span: Vec<Vec<f32>> = s.data.iter().map(|c| c[start as usize..end as usize].to_vec()).collect();
    std::fs::create_dir_all(dir)?;
    let id = next_id();
    COPIES.lock().unwrap().insert(id);
    let path = dir.join(format!("src-{id}.f32"));
    write_planar(&path, &span, ctl)?;
    Ok(mk(path, 0, end - start))
}

/// The samples of an unloaded source, from its session copy or else its original file (a take: rendered).
pub fn load(s: &Source, ctl: &TaskCtl) -> Result<Source> {
    if s.fx_key.is_some() {
        return err("effects are made again from their audio, not read back");
    }
    if s.notes.is_some() {
        return render::render_source(s, ctl); // a take is made again from its notes
    }
    if s.is_missing() {
        return err(format!("{} is missing.", s.info.name));
    }
    if let Some(raw) = s.raw.get().filter(|r| r.path.is_file()) {
        return read_raw(s, &raw.path, ctl);
    }
    let gone = || err(format!("{} changed or was moved, so this audio can't be brought back.", s.info.name));
    let Some(f) = s.file.as_ref().filter(|f| f.exists()) else { return gone() };
    let d = decode::decode(&f.path, ctl)?;
    if (d.rate, d.channels(), d.len()) != (s.rate, s.channels(), s.len()) {
        return gone();
    }
    let mut out = s.with_data(Vec::new());
    if s.peaks.is_empty() {
        out.peaks = d.peaks.clone();
    }
    out.data = d.data;
    Ok(out)
}

fn read_raw(s: &Source, path: &Path, ctl: &TaskCtl) -> Result<Source> {
    let (frames, channels) = (s.len() as usize, s.channels() as usize);
    let mut r = BufReader::new(File::open(path)?);
    if r.get_ref().metadata()?.len() != (frames * channels * 4) as u64 {
        return err(format!("The saved copy of {} is damaged.", s.info.name));
    }
    let mut bytes = vec![0u8; 1 << 20];
    let mut data = Vec::with_capacity(channels);
    for c in 0..channels {
        let mut ch: Vec<f32> = Vec::with_capacity(frames);
        while ch.len() < frames {
            ctl.check()?;
            let n = ((frames - ch.len()) * 4).min(bytes.len());
            r.read_exact(&mut bytes[..n])?;
            ch.extend(bytes[..n].as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)));
            ctl.set_progress((c * frames + ch.len()) as f32 / (frames * channels).max(1) as f32);
        }
        data.push(ch);
    }
    Ok(s.with_data(data))
}

/// What the window shows besides the audio, saved with it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct UiState {
    /// Name shown in the status bar.
    pub name: String,
    pub view_start: f64,
    pub frames_per_pixel: f64,
    pub playhead: u64,
    /// The loop zone (a drag in the ruler). Sessions up to 0.2.27 kept the time selection under `selection`: it is not read any more.
    pub zone: Option<[u64; 2]>,
    /// The Loop button is on.
    pub looping: bool,
    pub export_name: String,
    pub export_folder: PathBuf,
    pub export_format: String,
    /// The user picked the format: it no longer follows the sources.
    pub format_picked: bool,
    /// Id of the selected track.
    pub track: Option<u64>,
    /// (track id, height) of tracks resized away from the default.
    pub track_heights: Vec<(u64, f32)>,
    /// Files this song was exported to (the songs panel counts them), oldest first.
    pub exports: Vec<PathBuf>,
    /// The last of them that holds the whole song (not a selection): the panel plays it while nothing changed since.
    pub whole_export: Option<PathBuf>,
}

impl UiState {
    /// Takes the scroll, zoom, playhead, Loop, selected track and track heights of `v`.
    fn take_view(&mut self, v: UiState) {
        (self.view_start, self.frames_per_pixel, self.playhead, self.looping, self.track, self.track_heights) = (v.view_start, v.frames_per_pixel, v.playhead, v.looping, v.track, v.track_heights);
    }

    /// True when nothing but the view differs from `other`.
    pub fn same_but_view(&self, other: &UiState) -> bool {
        let mut o = other.clone();
        o.take_view(self.clone());
        o == *self
    }
}

/// Writes only the view, beside the index of the same song (see `VIEW`).
pub fn save_view(dir: &Path, ui: &UiState) -> Result<()> {
    let text = toml::to_string(ui).map_err(|e| Error::Msg(format!("session: {e}")))?;
    Ok(super::sys::write_synced(&dir.join(VIEW), &text)?)
}

/// What the songs panel shows about a song, written next to the index so listing never parses a long history.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Meta {
    pub secs: f64,
    /// Original files the song points at (a missing one gets a warning mark).
    pub files: Vec<PathBuf>,
    pub exports: Vec<PathBuf>,
    /// The song as the panel draws it (`None`: written before this existed, see `lanes_of`).
    pub lanes: Option<Vec<Lane>>,
    pub whole: Option<PathBuf>,
    /// What the song sounds like, as a hash, and since when (ms since 1970): an export as new as that holds this sound.
    pub sound: u64,
    pub since: u64,
}

/// A track of the mini picture: its colour and where its blocks are, as shares of the song's length.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Lane {
    pub color: u8,
    pub blocks: Vec<[f32; 2]>,
}

/// The mini picture of `p`. Blocks closer than a pixel of it are one.
pub fn lanes(p: &Project) -> Vec<Lane> {
    let len = p.len().max(1) as f64;
    let lane = |(i, t): (usize, &Track)| {
        let mut blocks: Vec<[f32; 2]> = Vec::new();
        for b in &t.blocks {
            let (a, z) = ((b.offset as f64 / len) as f32, (b.end() as f64 / len) as f32);
            match blocks.last_mut() {
                Some(last) if a - last[1] < 0.005 => last[1] = z,
                _ => blocks.push([a, z]),
            }
        }
        Lane { color: t.color.unwrap_or((i % TRACK_COLORS) as u8), blocks }
    };
    p.tracks.iter().enumerate().filter(|(_, t)| !t.blocks.is_empty()).map(lane).collect()
}

/// The mini picture of a song whose meta file has none: its index, read once (nothing is written).
pub fn lanes_of(dir: &Path) -> Vec<Lane> {
    restore(dir).ok().flatten().map(|s| lanes(&s.project)).unwrap_or_default()
}

impl Meta {
    pub fn missing(&self) -> usize {
        self.files.iter().filter(|f| !f.is_file()).count()
    }
}

/// The panel's line for the song in `dir`: its meta file, else (a song from before it existed) its index.
pub fn meta(dir: &Path) -> Option<Meta> {
    if let Some(m) = std::fs::read_to_string(dir.join(META)).ok().and_then(|t| toml::from_str(&t).ok()) {
        return Some(m);
    }
    let index: Index = toml::from_str(&std::fs::read_to_string(dir.join(INDEX)).ok()?).ok()?;
    let frames = index.current.tracks.iter().flat_map(|t| &t.blocks).chain(&index.current.blocks).map(|b| b[0] + b[3]).max().unwrap_or(0);
    let files = index.sources.iter().filter(|s| !s.raw).filter_map(|s| s.file.as_ref().map(|f| f.path.clone())).collect();
    Some(Meta { secs: frames as f64 / index.current.rate.max(1) as f64, files, exports: index.ui.exports, whole: index.ui.whole_export, ..Default::default() })
}

#[derive(Serialize, Deserialize)]
struct SourceRec {
    id: u64,
    rate: u32,
    channels: u16,
    frames: u64,
    info: SourceInfo,
    file: Option<FileRef>,
    raw: bool,
    /// A take: its notes and sound are all that is saved, the audio is rendered from them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notes: Option<NotesRec>,
    /// The take `Prepared::fill` writes `notes` from.
    #[serde(skip)]
    take: Option<Arc<NoteSrc>>,
    /// The effects cache of a block: only what it was made from is saved, its audio is made again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fx: Option<FxKeyRec>,
    /// The source it was converted from (`Source::origin`), in the list too. An older Micus goes without: the sound is the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct FxKeyRec {
    dry: u64,
    dry_start: u64,
    dry_len: u64,
    chain: Chain,
    /// The voice setting and instrument of a voice track (v0.2.61), else nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    voice: Option<VoiceFx>,
}

impl FxKeyRec {
    fn of(k: &FxKey) -> Self {
        FxKeyRec { dry: k.dry_id, dry_start: k.dry_start, dry_len: k.dry_len, chain: Chain(k.chain.clone()), voice: k.voice.clone() }
    }

    fn key(self) -> FxKey {
        FxKey { dry_id: self.dry, dry_start: self.dry_start, dry_len: self.dry_len, chain: self.chain.known().active(), voice: self.voice.map(|v| VoiceFx { set: v.set.clamped(), ..v }) }
    }
}

/// The effects of one block of a track.
#[derive(Serialize, Deserialize)]
struct FxRec {
    block: usize,
    dry: u64,
    dry_start: u64,
    dry_len: u64,
    chain: Chain,
    #[serde(default)]
    mix: Mix,
}

#[derive(Serialize, Deserialize)]
struct NameRec {
    block: usize,
    name: String,
}

#[derive(Serialize, Deserialize)]
struct NotesRec {
    sound: BTreeMap<String, f32>,
    /// The source that has the notes, moves and voice of this one: a step before the sound changed plays the same take.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    same: Option<u64>,
    /// [start in the source, len, key, velocity] per note.
    #[serde(default)]
    notes: Vec<[u64; 4]>,
    /// [frame, cents] points of each note's bend, parallel to `notes` (a sung take; absent when no note bends).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    bends: Vec<Vec<[i64; 2]>>,
    /// A gamepad take: its slides, loudness and brightness, as the lines of the recovery file (`take::line`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    moves: Vec<String>,
    /// A sung take: the pitch readings its notes come from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    voice: Option<VoiceRec>,
    /// Its block was made sound (`NoteSrc::frozen`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    frozen: Option<FrozenRec>,
}

/// What a block made sound keeps of its instrument, next to `NotesRec::sound`: its track may play another one now.
#[derive(Serialize, Deserialize)]
struct FrozenRec {
    preset: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sample: Option<SampleRec>,
}

impl FrozenRec {
    fn of(n: &NoteSrc) -> Option<Self> {
        n.frozen.as_ref().map(|preset| FrozenRec { preset: preset.to_string(), sample: SampleRec::played(&n.sound) })
    }
}

#[derive(Serialize, Deserialize)]
struct VoiceRec {
    /// Called `snap` in a song from before Tune: the same number.
    #[serde(alias = "snap")]
    tune: u8,
    octave: i8,
    /// The voice options the take was made with (`VoiceOpts::bits`); absent in a song from before 0.2.14: all off.
    #[serde(default, skip_serializing_if = "is_zero")]
    opts: u8,
    /// The notes of the scale (`VoiceSrc::scale`); absent: all of them.
    #[serde(default, skip_serializing_if = "is_zero")]
    scale: u16,
    /// Twelve hex digits per reading: pitch (0.1 Hz), clarity, level.
    frames: String,
}

fn is_zero<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

fn sound_rec(s: &Sound) -> BTreeMap<String, f32> {
    s.pairs().map(|(k, v)| (k.to_string(), v)).collect()
}

/// The sound as `id = value`: a setting added or removed later does not break old songs.
fn sound_of(rec: &BTreeMap<String, f32>) -> Sound {
    let (sound, unknown) = Sound::from_pairs(rec.iter().map(|(k, v)| (k.as_str(), *v)));
    if !unknown.is_empty() {
        log::line(&format!("session: ignored sound settings {}", unknown.join(", ")));
    }
    sound
}

fn bad_notes() -> Error {
    Error::Msg("session note blocks are inconsistent".into())
}

/// A note of a source of `frames` frames, checked.
fn note_of(&[start, len, key, velocity]: &[u64; 4], frames: u64) -> Option<Note> {
    let ok = start.checked_add(len).is_some_and(|e| e <= frames) && key <= 127 && (1..=127).contains(&velocity);
    ok.then_some(Note { start, len, key: key as u8, velocity: velocity as u8, bend: Bend::NONE })
}

impl NotesRec {
    fn of(n: &NoteSrc) -> Self {
        let bends = if n.notes.iter().any(|n| n.bend != Bend::NONE) {
            n.notes.iter().map(|n| n.bend.points().iter().map(|&(t, c)| [t as i64, c as i64]).collect()).collect()
        } else {
            Vec::new()
        };
        let voice = n.voice.as_ref().map(|v| VoiceRec {
            tune: v.tune,
            octave: v.octave,
            opts: v.opts.bits(),
            scale: v.scale,
            frames: v.frames.iter().map(|f| format!("{:04x}{:04x}{:04x}", f.hz10, f.clar, f.level)).collect(),
        });
        NotesRec { sound: sound_rec(&n.sound), same: None, notes: n.notes.iter().map(|n| [n.start, n.len, n.key as u64, n.velocity as u64]).collect(), bends, moves: n.moves.iter().filter_map(|&(t, e)| take::line(t, e)).collect(), voice, frozen: FrozenRec::of(n) }
    }

    /// The take of `n`, whose events the source `id` has.
    fn same(n: &NoteSrc, id: u64) -> Self {
        NotesRec { sound: sound_rec(&n.sound), same: Some(id), notes: Vec::new(), bends: Vec::new(), moves: Vec::new(), voice: None, frozen: FrozenRec::of(n) }
    }

    /// The take, and how many of its lines could not be read: they are left out, the rest plays. (A line only a newer Micus knows is not
    /// among them: such a song has a higher `VERSION`.)
    fn load(&self, frames: u64, rate: u32) -> Result<(NoteSrc, usize)> {
        let curve = |i: usize| -> Option<Bend> {
            let Some(pts) = self.bends.get(i) else { return self.bends.is_empty().then_some(Bend::NONE) };
            let pts: Option<Vec<(u32, i16)>> = pts.iter().take(BEND_POINTS).map(|&[t, c]| Some((u32::try_from(t).ok()?, i16::try_from(c).ok()?))).collect();
            Some(Bend::from_points(&pts?))
        };
        let (mut notes, mut lost) = (Vec::with_capacity(self.notes.len()), 0);
        for (i, rec) in self.notes.iter().enumerate() {
            let bend = curve(i);
            lost += bend.is_none() as usize;
            match note_of(rec, frames) {
                Some(n) => notes.push(Note { bend: bend.unwrap_or(Bend::NONE), ..n }),
                None => lost += 1,
            }
        }
        let voice = self.voice.as_ref().map(|v| voice_of(v, frames, rate)).transpose()?;
        let moves: Vec<_> = self.moves.iter().filter_map(|l| take::read(l).filter(|m| m.0 <= frames)).collect();
        lost += self.moves.len() - moves.len();
        Ok((NoteSrc { notes, moves: moves.into(), sound: sound_of(&self.sound), voice, stand_in: false, frozen: None }, lost))
    }
}

/// A voice take's readings, checked: no more of them than the take is long.
fn voice_of(v: &VoiceRec, frames: u64, rate: u32) -> Result<Arc<VoiceSrc>> {
    let hex = |s: &str| u16::from_str_radix(s, 16).map_err(|_| bad_notes());
    if !v.frames.len().is_multiple_of(12) || !v.frames.is_ascii() || (v.frames.len() / 12) as u64 > frames * 100 / rate.max(1) as u64 + 200 {
        return Err(bad_notes());
    }
    let frames = v.frames.as_bytes().chunks(12).map(|c| {
        let c = std::str::from_utf8(c).map_err(|_| bad_notes())?;
        Ok(Frame { hz10: hex(&c[..4])?, clar: hex(&c[4..8])?, level: hex(&c[8..])? })
    });
    Ok(Arc::new(VoiceSrc { frames: frames.collect::<Result<_>>()?, tune: v.tune.min(100), octave: v.octave.clamp(-4, 4), opts: VoiceOpts::from_bits(v.opts), scale: v.scale }))
}

#[derive(Serialize, Deserialize)]
struct TrackRec {
    id: u64,
    name: String,
    mute: bool,
    solo: bool,
    volume_db: f32,
    pan: f32,
    /// [offset, source id, start, len] per block.
    blocks: Vec<[u64; 4]>,
    /// The track's sound (a song from before 0.2.12 has one only on its instrument tracks: the others get the default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    instrument: Option<InstrumentRec>,
    /// The voice setting of a voice track's audio blocks (v0.2.61).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    voice: Option<VoiceSet>,
    /// The effects on the whole track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effects: Option<Chain>,
    /// The track's colour (absent in older songs: given at load).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    color: Option<u8>,
    /// Effects and names of some blocks, by their place in `blocks`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    fx: Vec<FxRec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    names: Vec<NameRec>,
}

#[derive(Serialize, Deserialize)]
struct InstrumentRec {
    preset: String,
    sound: BTreeMap<String, f32>,
    /// Songs saved by milestone 1 (before takes) kept notes here, in blocks of their own: they load as note sources.
    #[serde(default, skip_serializing)]
    blocks: Vec<NoteBlockRec>,
    /// What a sample sound plays (its id in `sound` is only good for this run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sample: Option<SampleRec>,
}

#[derive(Serialize, Deserialize)]
struct SampleRec {
    path: PathBuf,
    rate: u32,
    channels: u16,
    start: u64,
    end: u64,
    /// The name the panel shows; a song saved before it existed has none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name: String,
}

/// `N` of a file called `src-N.f32`: a copy in a song folder.
fn raw_id(p: &Path) -> Option<u64> {
    p.file_name()?.to_str()?.strip_prefix("src-")?.strip_suffix(".f32")?.parse().ok()
}

impl SampleRec {
    fn of(r: SampleRef, name: String) -> Self {
        SampleRec { path: r.path, rate: r.rate, channels: r.channels, start: r.start, end: r.end, name }
    }

    /// The sample `sound` plays.
    fn played(sound: &Sound) -> Option<Self> {
        Samples::global().reference(sound.sample()).map(|r| SampleRec::of(r, Samples::global().title(sound.sample())))
    }

    /// Its id in this run.
    fn intern(self, dir: &Path) -> u32 {
        let name = self.name.clone();
        let id = Samples::global().intern(&self.into_ref(dir));
        if !name.is_empty() {
            Samples::global().set_title(id, &name);
        }
        id
    }

    /// A copy in a song folder is found in this song's folder, wherever the folder was when the song was saved (it may have been renamed or copied).
    fn into_ref(self, dir: &Path) -> SampleRef {
        let path = match raw_id(&self.path) {
            Some(id) => {
                COPIES.lock().unwrap().insert(id);
                dir.join(self.path.file_name().unwrap_or_default())
            }
            None => self.path,
        };
        SampleRef { path, rate: self.rate, channels: self.channels, start: self.start, end: self.end }
    }
}

/// The song-folder copies the tracks of `p` still play samples from: the next cleanup keeps them.
fn sample_copies(p: &ProjectRec) -> impl Iterator<Item = u64> + '_ {
    p.tracks.iter().filter_map(|t| raw_id(&t.instrument.as_ref()?.sample.as_ref()?.path))
}

/// The same for the blocks made sound.
fn frozen_copies(sources: &[SourceRec]) -> impl Iterator<Item = u64> + '_ {
    sources.iter().filter_map(|s| raw_id(&s.notes.as_ref()?.frozen.as_ref()?.sample.as_ref()?.path))
}

#[derive(Serialize, Deserialize)]
struct NoteBlockRec {
    offset: u64,
    len: u64,
    notes: Vec<[u64; 4]>,
}

impl InstrumentRec {
    fn of(i: &Instrument) -> Self {
        InstrumentRec { preset: i.preset.clone(), sound: sound_rec(&i.sound), blocks: Vec::new(), sample: SampleRec::played(&i.sound) }
    }

    /// The instrument, and the blocks of an old song's note blocks (each made a note source).
    fn load(self, rate: u32, channels: u16, after: u64, dir: &Path) -> Result<(Instrument, Vec<Block>)> {
        let mut sound = sound_of(&self.sound);
        sound.set(params::index("sample"), self.sample.map_or(0, |r| r.intern(dir)) as f32);
        let mut blocks: Vec<Block> = Vec::with_capacity(self.blocks.len());
        for b in self.blocks {
            b.offset.checked_add(b.len).ok_or_else(bad_notes)?;
            if blocks.last().map_or(after, Block::end) > b.offset {
                return Err(bad_notes());
            }
            let notes = b.notes.iter().map(|n| note_of(n, b.len)).collect::<Option<_>>().ok_or_else(bad_notes)?;
            let tail = rate as u64 * TAIL_SECS;
            let info = SourceInfo { name: "take".into(), ..Default::default() };
            let source = Arc::new(Source::note(rate, channels, b.len.saturating_add(tail), info, NoteSrc { notes, moves: Arc::default(), sound, voice: None, stand_in: false, frozen: None }));
            blocks.push(Block { offset: b.offset, source, start: 0, len: b.len, fx: None, name: None });
        }
        Ok((Instrument { preset: self.preset, sound }, blocks))
    }
}

/// The scale and key of an older song: only a take sung on a scale says them. `None` when another input played last.
fn sung_key(p: &Project) -> Option<(u8, u8)> {
    let last = p.uses().filter(|s| s.notes.is_some()).max_by_key(|s| s.id)?;
    pad::scale_of(last.notes.as_ref()?.voice.as_ref()?.scale)
}

/// The gamepad's cascade (`ArpStyle`), as the settings keep it.
#[derive(Serialize, Deserialize)]
struct ArpRec {
    #[serde(default)]
    preset: String,
    #[serde(default)]
    mine: String,
    /// Up to version 7 it had a speed of its own (%): the tempo of the song now.
    #[serde(default, skip_serializing)]
    speed: Option<i32>,
    #[serde(default = "whole")]
    length: i32,
    #[serde(default)]
    balance: i32,
    #[serde(default = "whole")]
    bass: i32,
}

/// 100 %.
fn whole() -> i32 {
    100
}

#[derive(Serialize, Deserialize)]
struct ProjectRec {
    rate: u32,
    channels: u16,
    /// Version 1 only: the one track's blocks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    blocks: Vec<[u64; 4]>,
    /// Scale and key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<(u8, u8)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tempo: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    arp: Option<ArpRec>,
    #[serde(default)]
    tracks: Vec<TrackRec>,
}

#[derive(Serialize, Deserialize)]
struct StepRec {
    project: ProjectRec,
    changes: Vec<Change>,
}

#[derive(Serialize, Deserialize)]
struct Index {
    version: u32,
    ui: UiState,
    current: ProjectRec,
    undo: Vec<StepRec>,
    redo: Vec<StepRec>,
    sources: Vec<SourceRec>,
    /// `.micus` files only: a sound over full scale is packed turned down by this (sound id, factor).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    gains: BTreeMap<String, f32>,
}

/// The saved project, its history (oldest first) and UI state.
pub struct Saved {
    pub project: Project,
    pub undo: Vec<(Project, Vec<Change>)>,
    pub redo: Vec<(Project, Vec<Change>)>,
    pub ui: UiState,
    /// What had to be left out to open it, for the window to say.
    pub repaired: Option<String>,
}

/// An index ready to write. Building it is quick; `write` (the events of the takes as text, TOML and the disk) is the slow half, so the
/// window hands it to a thread.
pub struct Prepared(Index, Meta);

/// Rewrites the index (temp file + rename), then deletes raw files nothing references.
pub fn save<'a>(dir: &Path, ui: &UiState, current: &Project, undo: impl Iterator<Item = Step<'a>>, redo: impl Iterator<Item = Step<'a>>) -> Result<()> {
    prepare(ui, current, undo, redo)?.write(dir)
}

pub fn prepare<'a>(ui: &UiState, current: &Project, undo: impl Iterator<Item = Step<'a>>, redo: impl Iterator<Item = Step<'a>>) -> Result<Prepared> {
    build(ui, current, undo, redo, false)
}

/// The index of a `.micus` file (see `pack`): the current project only, every sound that has audio
/// listed as a session copy (`src-<id>.f32`, written when the song is opened); a missing one keeps the name of its file, no path.
/// `copies`: the instrument samples packed as sounds of their own (sample id -> sound id, frames).
pub fn pack_index(ui: &UiState, current: &Project, copies: &HashMap<u32, (u64, u64)>, gains: BTreeMap<String, f32>) -> Result<String> {
    let mut prepared = build(ui, current, std::iter::empty(), std::iter::empty(), true)?;
    prepared.fill();
    let mut index = prepared.0;
    index.gains = gains;
    let packed = |s: &mut SampleRec, sound: &Sound| match copies.get(&sound.sample()) {
        Some(&(id, len)) => (s.path, s.start, s.end) = (format!("src-{id}.f32").into(), 0, len),
        None => s.path = name_only(&s.path),
    };
    for (t, rec) in current.tracks.iter().zip(&mut index.current.tracks) {
        if let Some(s) = rec.instrument.as_mut().and_then(|i| i.sample.as_mut()) {
            packed(s, &t.instrument.sound);
        }
    }
    let kept: HashMap<u64, Sound> = current.sources().iter().filter_map(|s| Some((s.id, s.notes.as_ref()?.sound))).collect();
    for rec in &mut index.sources {
        if let (Some(s), Some(sound)) = (rec.notes.as_mut().and_then(|n| n.frozen.as_mut()?.sample.as_mut()), kept.get(&rec.id)) {
            packed(s, sound);
        }
    }
    toml::to_string(&index).map_err(|e| Error::Msg(format!("session: {e}")))
}

fn name_only(p: &Path) -> PathBuf {
    p.file_name().map(PathBuf::from).unwrap_or_default()
}

/// The index of a received `.micus` file, safe to open, and the factor each sound was turned down by. A path on another machine
/// is taken out: only looking whether such a file exists makes Windows log in there.
pub fn unpack_index(text: &str) -> Result<(String, BTreeMap<String, f32>)> {
    let mut index = parse_index(text)?;
    let gains = std::mem::take(&mut index.gains);
    // Micus writes none of these in a `.micus` file.
    (index.ui, index.undo, index.redo) = (UiState::default(), Vec::new(), Vec::new());
    let far = |p: &Path| matches!(p.components().next(), Some(Component::Prefix(x)) if !matches!(x.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)));
    for s in &mut index.sources {
        s.file.take_if(|f| far(&f.path));
        s.info.path.take_if(|p| far(p));
    }
    let kept = index.sources.iter_mut().filter_map(|s| s.notes.as_mut()?.frozen.as_mut()?.sample.as_mut());
    for s in index.current.tracks.iter_mut().filter_map(|t| t.instrument.as_mut()?.sample.as_mut()).chain(kept).filter(|s| far(&s.path)) {
        s.path = name_only(&s.path);
    }
    Ok((toml::to_string(&index).map_err(|e| Error::Msg(format!("session: {e}")))?, gains))
}

fn parse_index(text: &str) -> Result<Index> {
    #[derive(Deserialize)]
    struct Version {
        version: u32,
    }
    // Read first: an index from a newer Micus may not parse at all.
    if toml::from_str::<Version>(text).is_ok_and(|v| v.version > VERSION) {
        return Err(Error::Unavailable("This song was saved by a newer Micus. Update Micus to open it.".into()));
    }
    let index: Index = toml::from_str(text).map_err(|e| Error::Msg(format!("broken session index: {e}")))?;
    if index.version == 0 { err("session version 0 is not supported") } else { Ok(index) }
}

/// Undo steps saved with a song, and redo steps: every autosave rewrites them all. The open song keeps the older ones too.
const SAVED_STEPS: usize = 200;

/// The steps nearest to the current state (the last ones).
fn recent<'a>(steps: impl Iterator<Item = Step<'a>>) -> Vec<Step<'a>> {
    let mut v: Vec<Step> = steps.collect();
    v.split_off(v.len().saturating_sub(SAVED_STEPS))
}

fn build<'a>(ui: &UiState, current: &Project, undo: impl Iterator<Item = Step<'a>>, redo: impl Iterator<Item = Step<'a>>, pack: bool) -> Result<Prepared> {
    let mut sources: BTreeMap<u64, SourceRec> = BTreeMap::new();
    let mut rec = |p: &Project| -> Result<ProjectRec> {
        let mut tracks = Vec::new();
        for t in &p.tracks {
            let (mut blocks, mut fx, mut names) = (Vec::new(), Vec::new(), Vec::new());
            for (n, b) in t.blocks.iter().enumerate() {
                // The audio under the effects is a source of the song even when no block plays it: it needs its copy too.
                let used = std::iter::once(&b.source).chain(b.fx.as_ref().map(|f| &f.dry));
                // (A `.micus` file has the audio as the song plays it.)
                for s in used.flat_map(|s| std::iter::once(s).chain(s.origin.as_ref().filter(|_| !pack))) {
                    if !pack && s.raw.get().is_none() && s.file.is_none() && s.notes.is_none() && s.fx_key.is_none() {
                        return err("a sound has no copy on disk yet");
                    }
                    let packed = pack && !s.is_missing() && s.notes.is_none() && s.fx_key.is_none();
                    sources.entry(s.id).or_insert_with(|| SourceRec {
                        id: s.id,
                        rate: s.rate,
                        channels: s.channels(),
                        frames: s.len(),
                        info: if pack { SourceInfo { path: s.info.path.as_deref().map(name_only), ..s.info.clone() } } else { s.info.clone() },
                        file: match &s.file {
                            _ if packed => None,
                            Some(f) if pack => Some(FileRef { path: name_only(&f.path) }),
                            f => f.clone(),
                        },
                        raw: packed || s.raw.get().is_some(),
                        notes: None,
                        take: s.notes.clone(),
                        fx: s.fx_key.as_ref().map(FxKeyRec::of),
                        origin: s.origin.as_ref().filter(|_| !pack).map(|o| o.id),
                    });
                }
                blocks.push([b.offset, b.source.id, b.start, b.len]);
                if let Some(f) = &b.fx {
                    fx.push(FxRec { block: n, dry: f.dry.id, dry_start: f.dry_start, dry_len: f.dry_len, chain: f.chain.clone(), mix: f.mix.clone() });
                }
                if let Some(name) = &b.name {
                    names.push(NameRec { block: n, name: name.to_string() });
                }
            }
            tracks.push(TrackRec { id: t.id, name: t.name.clone(), mute: t.mute, solo: t.solo, volume_db: t.volume_db, pan: t.pan, blocks, instrument: Some(InstrumentRec::of(&t.instrument)), voice: t.voice, effects: (!t.fx.0.is_empty()).then(|| t.fx.clone()), color: t.color, fx, names });
        }
        let arp = p.arp.map(|a| ArpRec { preset: a.name().into(), mine: a.mine.map_or(String::new(), |g| g.text()), speed: None, length: a.length, balance: a.balance, bass: a.bass });
        Ok(ProjectRec { rate: p.sample_rate, channels: p.channels, blocks: Vec::new(), key: p.key, tempo: p.tempo, arp, tracks })
    };
    let meta = Meta {
        secs: current.len() as f64 / current.sample_rate.max(1) as f64,
        files: current.sources().iter().filter(|s| s.raw.get().is_none()).filter_map(|s| s.file.as_ref().map(|f| f.path.clone())).collect(),
        exports: ui.exports.clone(),
        lanes: Some(lanes(current)),
        whole: ui.whole_export.clone(),
        sound: 0,
        since: 0,
    };
    let current = rec(current)?;
    let undo = recent(undo).into_iter().map(|(p, c)| Ok(StepRec { project: rec(p)?, changes: c.to_vec() })).collect::<Result<Vec<_>>>()?;
    let redo = recent(redo).into_iter().map(|(p, c)| Ok(StepRec { project: rec(p)?, changes: c.to_vec() })).collect::<Result<Vec<_>>>()?;
    Ok(Prepared(Index { version: VERSION, ui: ui.clone(), current, undo, redo, sources: sources.into_values().collect(), gains: BTreeMap::new() }, meta))
}

impl Prepared {
    /// The takes as text, each list of events once: the first source that plays it has it, the others say which one that is.
    fn fill(&mut self) {
        let mut first: Vec<(u64, Arc<NoteSrc>)> = Vec::new();
        for s in &mut self.0.sources {
            let Some(n) = s.take.take() else { continue };
            let same = |o: &NoteSrc| (Arc::ptr_eq(&o.moves, &n.moves) || o.moves == n.moves) && o.notes == n.notes && o.voice == n.voice;
            s.notes = Some(match first.iter().find(|(_, o)| same(o)) {
                Some((id, _)) => NotesRec::same(&n, *id),
                None => {
                    let rec = NotesRec::of(&n);
                    first.push((s.id, n));
                    rec
                }
            });
        }
        let i = &self.0;
        self.0.version = needs(&i.sources, &std::iter::once(&i.current).chain(i.undo.iter().chain(&i.redo).map(|s| &s.project)).collect::<Vec<_>>());
    }

    pub fn write(mut self, dir: &Path) -> Result<()> {
        self.fill();
        let text = toml::to_string(&self.0).map_err(|e| Error::Msg(format!("session: {e}")))?;
        std::fs::create_dir_all(dir)?;
        super::sys::write_synced(&dir.join(INDEX), &text)?;
        let _ = std::fs::remove_file(dir.join(VIEW)); // the index has a newer one
        // The same sound as the last save keeps its date (a rename, an export, a scroll change nothing heard).
        let mut h = std::collections::hash_map::DefaultHasher::new();
        toml::to_string(&self.0.current).map_err(|e| Error::Msg(format!("session: {e}")))?.hash(&mut h);
        self.1.sound = h.finish() >> 1; // TOML integers are signed
        let old = std::fs::read_to_string(dir.join(META)).ok().and_then(|t| toml::from_str::<Meta>(&t).ok());
        self.1.since = match old.filter(|o| o.sound == self.1.sound) {
            Some(o) => o.since,
            None => std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64),
        };
        let meta = toml::to_string(&self.1).map_err(|e| Error::Msg(format!("session: {e}")))?;
        super::sys::write_synced(&dir.join(META), &meta)?;
        let steps = self.0.undo.iter().chain(&self.0.redo).map(|s| &s.project);
        let samples = std::iter::once(&self.0.current).chain(steps).flat_map(sample_copies).chain(frozen_copies(&self.0.sources));
        gc(dir, &self.0.sources.iter().filter(|s| s.raw).map(|s| s.id).chain(samples).collect());
        Ok(())
    }
}

/// Deletes `src-<id>.f32[.tmp]` files that are neither in `keep` nor in use in memory.
fn gc(dir: &Path, keep: &HashSet<u64>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let live = LIVE.lock().unwrap().clone();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let id = name.strip_prefix("src-").and_then(|r| r.split('.').next()).and_then(|n| n.parse::<u64>().ok());
        if let Some(id) = id
            && !keep.contains(&id)
            && !live.contains(&id)
            && !COPIES.lock().unwrap().contains(&id)
        {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Reads the session in `dir`: `Ok(None)` if there is none. Sources come back unloaded.
pub fn restore(dir: &Path) -> Result<Option<Saved>> {
    let text = match std::fs::read_to_string(dir.join(INDEX)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => return err("broken session index: not text"),
        Err(e) => return Err(e.into()),
    };
    let index = parse_index(&text)?;
    let samples: HashSet<u64> = std::iter::once(&index.current).chain(index.undo.iter().chain(&index.redo).map(|s| &s.project)).flat_map(sample_copies).chain(frozen_copies(&index.sources)).collect();
    samples.iter().for_each(|&id| reserve_ids(id)); // a new sound must not be written over one
    let mut map: BTreeMap<u64, Arc<Source>> = BTreeMap::new();
    let mut broken: BTreeMap<u64, Error> = BTreeMap::new();
    let mut lost = 0;
    for r in index.sources {
        let raw = (r.raw && dir.join(format!("src-{}.f32", r.id)).is_file()).then(|| RawFile::new(dir, r.id));
        reserve_ids(r.id);
        // Audio that is gone (an original that moved, a lost copy) does not fail the song: its blocks show as missing.
        let missing = r.notes.is_none() && r.fx.is_none() && raw.is_none() && r.file.as_ref().is_none_or(|f| !f.exists());
        let mut source = match r.fx {
            Some(k) => Source::unloaded_cache(r.id, r.rate, r.channels, r.frames, r.info, k.key()),
            None => Source::unloaded_from(r.id, r.rate, r.channels, r.frames, r.info, r.file, raw),
        };
        let mut notes = r.notes;
        let frozen = notes.as_mut().and_then(|n| n.frozen.take());
        let take = notes.map(|n| match n.same {
            // Sources are written in the order of their ids, the one that has the events first.
            Some(id) => map.get(&id).and_then(|s| s.notes.as_deref()).map(|s| NoteSrc { sound: sound_of(&n.sound), stand_in: false, ..s.clone() }).ok_or_else(|| broken.get(&id).cloned().unwrap_or_else(bad_notes)),
            None => n.load(r.frames, r.rate).map(|(src, bad)| {
                if bad > 0 {
                    log::line(&format!("session: left out {bad} unreadable lines of the take {}", r.id));
                }
                lost += bad;
                src
            }),
        });
        source.origin = r.origin.and_then(|id| map.get(&id)).filter(|o| !o.is_missing()).cloned();
        match take.transpose() {
            Ok(n) => source.notes = n.map(|mut n| {
                n.frozen = frozen.map(|f| {
                    n.sound.set(params::index("sample"), f.sample.map_or(0, |s| s.intern(dir)) as f32);
                    f.preset.into()
                });
                Arc::new(n)
            }),
            // Refused below if the song plays it; one only an undo step uses costs that step.
            Err(e) => {
                broken.insert(r.id, e);
                continue;
            }
        }
        map.insert(r.id, Arc::new(if missing { source.into_missing() } else { source }));
    }
    // Version 1: one track, the same in every step, named after its first sound (as an opened file).
    let v1_id = next_id();
    let v1_name = index.current.blocks.first().and_then(|b| map.get(&b[1])).map_or_else(String::new, |s| s.info.name.clone());
    let project = |r: ProjectRec| -> Result<Project> {
        let mut recs = r.tracks;
        if index.version == 1 {
            recs = vec![TrackRec { id: v1_id, name: v1_name.clone(), mute: false, solo: false, volume_db: 0.0, pan: 0.0, blocks: r.blocks, instrument: None, voice: None, effects: None, color: None, fx: Vec::new(), names: Vec::new() }];
        }
        let mut tracks = Vec::with_capacity(recs.len());
        for t in recs {
            let mut blocks: Vec<Block> = Vec::with_capacity(t.blocks.len());
            let (mut fxs, mut names) = (t.fx.into_iter().peekable(), t.names.into_iter().peekable());
            for (n, [offset, id, start, mut len]) in t.blocks.into_iter().enumerate() {
                let source = map.get(&id).ok_or_else(|| broken.get(&id).cloned().unwrap_or_else(|| Error::Msg(format!("session block uses missing source {id}"))))?.clone();
                let (f, name) = (fxs.next_if(|f| f.block == n), names.next_if(|x| x.block == n).map(|x| Arc::<str>::from(x.name)));
                if (source.rate, source.channels()) != (r.rate, r.channels) || offset.checked_add(len).is_none() {
                    return err("session block list is inconsistent");
                }
                // Up to v0.2.62 a rate change could make touching blocks overlap by a frame, and an effect taken off a tail piece
                // left a block past its audio: such a song is repaired, not refused.
                len = len.min(source.len().saturating_sub(start));
                if len == 0 {
                    log::line(&format!("session: left out a block with no audio at {offset}"));
                    continue;
                }
                if let Some(prev) = blocks.last_mut().filter(|b| b.end() > offset) {
                    if prev.offset >= offset {
                        return err("session block list is inconsistent");
                    }
                    log::line(&format!("session: blocks overlapped by {} at {offset}", prev.end() - offset));
                    prev.len = offset - prev.offset;
                }
                let mut fx = None;
                if let Some(f) = f {
                    let dry = map.get(&f.dry).ok_or_else(|| broken.get(&f.dry).cloned().unwrap_or_else(|| Error::Msg(format!("session effects use missing source {}", f.dry))))?.clone();
                    let in_dry = f.dry_start.checked_add(f.dry_len).is_some_and(|e| e <= dry.len());
                    if !in_dry || (dry.rate, dry.channels()) != (r.rate, r.channels) {
                        return err("session block effects are inconsistent");
                    }
                    fx = Some(Arc::new(BlockFx { chain: if index.version < 5 { f.chain.checked().by_kind() } else { f.chain.checked() }, mix: f.mix, dry, dry_start: f.dry_start, dry_len: f.dry_len }));
                }
                blocks.push(Block { offset, source, start, len, fx, name });
            }
            reserve_ids(t.id);
            let settings_ok = t.volume_db.is_finite() && t.pan.is_finite();
            if !settings_ok {
                return err("session track settings are inconsistent");
            }
            let instrument = match t.instrument {
                Some(i) => {
                    let (instrument, old) = i.load(r.rate, r.channels, blocks.last().map_or(0, Block::end), dir)?;
                    blocks.extend(old);
                    instrument
                }
                None => Instrument::default(),
            };
            // A song from before v0.2.61 kept the voice style on its blocks: it moves to the track (the first block's wins).
            let mut voice = t.voice.map(VoiceSet::clamped);
            for step in blocks.iter_mut().filter_map(|b| b.fx.as_mut()).filter_map(|f| {
                let s = f.chain.get("voice-style").cloned()?;
                Arc::make_mut(f).chain.remove("voice-style");
                Some(s)
            }) {
                voice.get_or_insert_with(|| VoiceSet::of(step.values[0].round() as usize, step.values[1]));
            }
            tracks.push(Track { id: t.id, name: t.name, mute: t.mute, solo: t.solo, volume_db: t.volume_db.clamp(MIN_DB, MAX_DB), pan: t.pan.clamp(-1.0, 1.0), blocks, instrument, voice, fx: t.effects.map_or_else(Chain::default, Chain::live), color: t.color.map(|c| c % TRACK_COLORS as u8) });
        }
        if tracks.is_empty() {
            return err("session project has no track");
        }
        // An older song keeps its pace: the arpeggio's, else its Pump's. A Pump that has another one keeps it until the song's is changed.
        let pace = r.arp.as_ref().and_then(|a| a.speed).map(pad::tempo_of);
        let arp = r.arp.map(|a| ArpStyle::read(&a.preset, &a.mine, a.length, a.balance, a.bass));
        let mut p = Project { sample_rate: r.rate, channels: r.channels, tracks, arp, key: r.key.map(|(scale, key)| (scale.min(pad::SCALES.len() as u8 - 1), key.min(11))), tempo: None };
        p.tempo = r.tempo.or(pace).or(p.pump_tempo()).filter(|t| t.is_finite()).map(|t| t.clamp(TEMPOS.0, TEMPOS.1));
        p.key = p.key.or_else(|| sung_key(&p));
        Ok(p)
    };
    // A step that can't be read costs itself and the ones behind it, not the song.
    let steps = |v: Vec<StepRec>| {
        let mut out = Vec::with_capacity(v.len());
        for s in v.into_iter().rev() {
            match project(s.project) {
                Ok(p) => out.push((p, s.changes)),
                Err(e) => {
                    log::line(&format!("session: dropped broken undo steps: {e}"));
                    break;
                }
            }
        }
        out.reverse();
        out
    };
    let mut ui = index.ui;
    if let Some(v) = std::fs::read_to_string(dir.join(VIEW)).ok().and_then(|t| toml::from_str(&t).ok()) {
        ui.take_view(v);
    }
    let mut saved = Saved { project: project(index.current)?, undo: steps(index.undo), redo: steps(index.redo), ui, repaired: None };
    if lost > 0 {
        // The first damage is the one worth keeping.
        if !dir.join(DAMAGED).exists()
            && let Err(e) = std::fs::write(dir.join(DAMAGED), &text)
        {
            log::line(&format!("session: can't keep {DAMAGED}: {e}"));
        }
        saved.repaired = Some(format!("{lost} unreadable line{} of a take left out. The song as it was: {DAMAGED} in its folder", if lost == 1 { "" } else { "s" }));
    }
    // A song from before colours: the current tracks get theirs by position, an undo step keeps them (same track, same colour).
    let mut known = HashMap::new();
    let older = saved.undo.iter_mut().rev().chain(saved.redo.iter_mut().rev()).map(|(p, _)| p);
    for p in std::iter::once(&mut saved.project).chain(older) {
        for t in &mut p.tracks {
            t.color = t.color.or_else(|| known.get(&t.id).copied());
        }
        p.give_colors();
        known.extend(p.tracks.iter().filter_map(|t| Some((t.id, t.color?))));
    }
    if saved.project.is_empty() {
        return err("session project is empty");
    }
    gc(dir, &map.values().filter(|s| s.raw.get().is_some()).map(|s| s.id).chain(samples).collect());
    Ok(Some(saved))
}

/// Deletes the session (closing the project, or a session that cannot be restored). A copy still used in
/// memory (e.g. by the clipboard) stays until it is dropped and the next save collects it.
pub fn clear(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(INDEX));
    gc(dir, &HashSet::new());
    for f in [DAMAGED, "index.toml.tmp", META, "meta.toml.tmp", VIEW, "view.toml.tmp"] {
        let _ = std::fs::remove_file(dir.join(f));
    }
    let _ = std::fs::remove_dir(dir);
}

/// A session that cannot be restored is renamed to `session-broken-<unix secs>` next to it (the
/// 3 newest are kept, `recycle` gets the older ones) instead of deleted. Returns where it went, `None` if there was nothing or the rename failed.
pub fn set_aside(dir: &Path, recycle: impl Fn(&Path) -> std::io::Result<()>) -> Option<PathBuf> {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let kept = dir.with_file_name(format!("session-broken-{secs}"));
    if !dir.exists() || std::fs::rename(dir, &kept).is_err() {
        return None;
    }
    let mut old: Vec<PathBuf> = std::fs::read_dir(kept.parent()?).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("session-broken-"))).collect();
    old.sort(); // unix secs have the same width for centuries: name order is age order
    for p in old.iter().rev().skip(3) {
        if let Err(e) = recycle(p) {
            log::line(&format!("session: {e}"));
        }
    }
    Some(kept)
}

#[cfg(test)]
pub(crate) mod tests {
    #[test]
    fn a_sample_sounds_name_survives_a_save_and_old_songs_fall_back() {
        let r = SampleRef { path: PathBuf::from("name round trip.wav"), rate: 44_100, channels: 1, start: 0, end: 100 };
        let id = Samples::global().intern(&r);
        Samples::global().set_title(id, "My block #1.wav");
        let mut sound = Sound::default();
        sound.pick_sample(id);
        let text = toml::to_string(&InstrumentRec::of(&Instrument { preset: String::new(), sound })).unwrap();
        let rec: InstrumentRec = toml::from_str(&text).unwrap();
        assert_eq!(rec.sample.as_ref().unwrap().name, "My block #1.wav");
        // Another range is a new registry entry with no title yet: loading must bring the saved name.
        let rec = InstrumentRec { sample: rec.sample.map(|s| SampleRec { end: 200, ..s }), ..rec };
        let (back, _) = rec.load(44_100, 1, 0, Path::new(".")).unwrap();
        assert_eq!(Samples::global().title(back.sound.sample()), "My block #1.wav");
        // An old song has no name: it reads back empty and the panel falls back to the file.
        let old: InstrumentRec = toml::from_str(&text.replace("name = \"My block #1.wav\"\n", "")).unwrap();
        assert!(old.sample.unwrap().name.is_empty());
    }

    #[test]
    fn a_song_from_before_recorded_instruments_loads_with_the_synth() {
        use crate::core::instrument::params::index;
        let old: BTreeMap<String, f32> = [("shape".to_string(), 0.3)].into();
        assert_eq!(sound_of(&old).instrument(), 0);
        let mut new = Sound::default();
        new.set(index("instrument"), 25.0);
        assert_eq!(sound_of(&sound_rec(&new)).instrument(), 25);
    }

    use super::*;
    use crate::core::{edit::tests::ramp, render::render};

    pub fn dir(name: &str) -> PathBuf {
        let d = crate::core::sys::test_root().join(format!("micus-test-session {name} é"));
        clear(&d);
        d
    }

    fn files(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d).map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
        v.sort();
        v
    }

    /// A session written by the v0.1.0 code (one block list per project, no tracks): a cut kept,
    /// a cut undone. Made once from the v0.1.0 tag, see tests/fixtures/session-v0.1.0.
    #[test]
    fn version_1_index_loads_as_one_track() {
        let d = dir("v1");
        std::fs::create_dir_all(&d).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/session-v0.1.0");
        // Its source id 1 is moved out of the way of the ids other tests running now get.
        let text = std::fs::read_to_string(fixture.join(INDEX)).unwrap();
        std::fs::write(d.join(INDEX), text.replace(", 1, ", ", 7000001, ").replace("id = 1
", "id = 7000001
")).unwrap();
        std::fs::copy(fixture.join("src-1.f32"), d.join("src-7000001.f32")).unwrap();
        let s = restore(&d).unwrap().unwrap();
        let (t, before) = (&s.project.tracks, &s.undo[0].0.tracks);
        assert_eq!((t.len(), t[0].name.as_str(), t[0].volume_db, t[0].pan, t[0].mute, t[0].solo), (1, "ramp", 0.0, 0.0, false, false));
        assert_eq!(s.project.len(), 4000);
        assert_eq!(load(&t[0].blocks[0].source, &TaskCtl::default()).unwrap().data, ramp(44_100, 2, 5000).data, "the raw copy reads back");
        assert_eq!((before.len(), before[0].id, before[0].len()), (1, t[0].id, 5000), "one track id in every step");
        assert_eq!((s.ui.export_name.as_str(), s.ui.track, s.ui.zone), ("take one", None, None));
        assert_eq!((s.redo.len(), s.redo[0].0.tracks[0].id, s.redo[0].0.len()), (1, t[0].id, 3500));
        // Saved again, it is version 3 (nothing in it needs a newer one) and reads back the same.
        save(&d, &s.ui, &s.project, s.undo.iter().map(|(p, c)| (p, &c[..])), s.redo.iter().map(|(p, c)| (p, &c[..]))).unwrap();
        assert!(std::fs::read_to_string(d.join(INDEX)).unwrap().starts_with("version = 3"));
        let again = restore(&d).unwrap().unwrap();
        assert_eq!((again.project.tracks[0].id, again.project.len(), again.undo[0].0.len()), (t[0].id, 4000, 5000));
        clear(&d);
    }

    /// A song saved by v0.2.8 (before instrument tracks): audio tracks only, one cut, one undo step.
    /// Made once from that version, see tests/fixtures/song-v0.2.8.
    #[test]
    fn a_v0_2_8_song_loads_unchanged() {
        let d = dir("v028");
        std::fs::create_dir_all(&d).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/song-v0.2.8");
        let text = std::fs::read_to_string(fixture.join(INDEX)).unwrap();
        assert!(!text.contains("instrument"));
        // Its source id 1 is moved out of the way of the ids other tests running now get.
        let text = text.replace(", 1, ", ", 7100001, ").replace("id = 1\n", "id = 7100001\n").replace("id = 1\r\n", "id = 7100001\r\n");
        std::fs::write(d.join(INDEX), text).unwrap();
        std::fs::copy(fixture.join("src-1.f32"), d.join("src-7100001.f32")).unwrap();
        let s = restore(&d).unwrap().unwrap();
        let t = &s.project.tracks;
        assert_eq!((t.len(), t[0].name.as_str(), t[1].name.as_str(), t[1].len()), (2, "ramp", "ramp copy", 2000));
        assert!(t.iter().all(|t| t.instrument == Instrument::default()), "a track from before 0.2.12 gets the default sound");
        assert_eq!((s.undo.len(), s.ui.name.as_str(), s.ui.track), (1, "Night drive", Some(t[1].id)));
        // Saved again it writes the sound and reads back the same.
        save(&d, &s.ui, &s.project, s.undo.iter().map(|(p, c)| (p, &c[..])), s.redo.iter().map(|(p, c)| (p, &c[..]))).unwrap();
        assert!(std::fs::read_to_string(d.join(INDEX)).unwrap().contains("instrument"));
        assert_eq!(restore(&d).unwrap().unwrap().project.len(), s.project.len());
        clear(&d);
    }

    #[test]
    fn the_arpeggio_comes_back_with_the_song_and_an_old_song_has_none() {
        let d = dir("arpeggio-song");
        let old = Project::from_source(ramp(48_000, 2, 3000));
        persist(&old, &d, &TaskCtl::default()).unwrap();
        let arp = ArpStyle::read("Mine", "05123-.5", 40, -70, 60);
        assert_eq!((arp.name(), arp.balance), ("Mine", -70));
        let song = |p: &Project| (p.arp, p.key, p.tempo);
        save(&d, &UiState::default(), &Project { arp: Some(arp), key: Some((3, 9)), tempo: Some(92.5), ..old.clone() }, std::iter::once((&old, &[][..])), std::iter::empty()).unwrap();
        let s = restore(&d).unwrap().unwrap();
        assert_eq!((song(&s.project), song(&s.undo[0].0)), ((Some(arp), Some((3, 9)), Some(92.5)), (None, None, None)));
        let text = std::fs::read_to_string(d.join(INDEX)).unwrap();
        assert!(text.starts_with("version = 8\n"), "v1.15 would lose the key without a word");
        std::fs::write(d.join(INDEX), text.replace("tempo = 92.5", "tempo = nan").replace("length = 40", "double = true\nlength = 40").replace("key = [3, 9]", "key = [30, 90]")).unwrap();
        assert_eq!(restore(&d).unwrap().map(|s| (s.project.key, s.project.tempo)), Some((Some((4, 11)), None)), "values no control gives");
        // Up to v1.12.1 the arpeggio had a Volume: read, and nothing comes of it.
        std::fs::write(d.join(INDEX), text.replace("balance = -70", "volume = 40")).unwrap();
        assert_eq!(restore(&d).unwrap().unwrap().project.arp, Some(ArpStyle { balance: 0, ..arp }));
        std::fs::write(d.join(INDEX), text.replace("bass = 60\n", "")).unwrap();
        assert_eq!(restore(&d).unwrap().unwrap().project.arp, Some(ArpStyle { bass: 100, ..arp }), "a song from before the Bass knob");
        // A damaged one costs itself, not the song.
        std::fs::write(d.join(INDEX), text.replace("length = 40\n", "").replace("\"Mine\"", "\"?\"")).unwrap();
        let arp = restore(&d).unwrap().unwrap().project.arp.unwrap();
        assert_eq!((arp.preset, arp.length), (0, 100));
        clear(&d);
    }

    /// The songs of v1.15 in each format it wrote: they open at their pace, and sound the same once saved in the format of today.
    #[test]
    fn an_old_song_keeps_its_pace_and_its_sound() {
        use crate::core::{instrument::render, render as mix};
        let heard = |p: &Project| {
            let mut p = p.clone();
            for s in p.sources().iter().filter(|s| !s.is_loaded() && s.fx_key.is_none()) {
                p.replace_source(&Arc::new(load(s, &TaskCtl::default()).unwrap()));
            }
            render::refresh(&mut p, &TaskCtl::default()).unwrap();
            mix::render(&p, 0..p.len())
        };
        let d = dir("old formats");
        for (v, tempo, pumps) in [(3, 180.0, None), (4, 180.0, None), (5, 96.0, Some((96.0, 140.0))), (6, 180.0, Some((96.0, 140.0))), (7, 180.0, Some((96.0, 140.0)))] {
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/song-v1.15/{v}.toml"));
            std::fs::copy(fixture, d.join(INDEX)).unwrap();
            let mut p = restore(&d).unwrap().unwrap().project;
            assert_eq!((p.tempo, p.key), (Some(tempo), None), "{v}: an arpeggio at 150 %, else the first Pump");
            let pumps_of = |p: &Project| p.tracks[0].blocks[0].fx.as_ref().and_then(|f| Some((f.chain.get("pump")?.values[1], p.tracks[1].fx.get("pump")?.values[1])));
            assert_eq!(pumps_of(&p), pumps, "{v}: each Pump at its own");
            let before = heard(&p);
            assert!(before[0].iter().any(|x| x.abs() > 0.05), "{v}: something to hear");
            // With `MICUS_OLD_OUT`: what v1.15 itself made of it.
            if let Ok(old) = std::env::var("MICUS_OLD_OUT") {
                let bytes = std::fs::read(Path::new(&old).join(format!("v{v}.f32"))).unwrap();
                assert!(before.iter().flatten().flat_map(|x| x.to_le_bytes()).eq(bytes), "{v}: not the sound of v1.15");
            }
            p.key = Some((2, 9));
            save(&d, &UiState::default(), &p, std::iter::empty(), std::iter::empty()).unwrap();
            assert!(std::fs::read_to_string(d.join(INDEX)).unwrap().starts_with("version = 8\n"));
            let again = restore(&d).unwrap().unwrap().project;
            assert_eq!((again.key, again.tempo, pumps_of(&again)), (Some((2, 9)), Some(tempo), pumps));
            assert!(heard(&again) == before, "{v}: the same once saved");
            // The song's tempo changed: every Pump goes with it.
            p.set_tempo(100.0);
            assert_eq!(pumps_of(&p), pumps.map(|_| (100.0, 100.0)));
            assert_eq!(heard(&p) == before, pumps.is_none(), "{v}: and is heard");
        }
        clear(&d);
    }

    /// Only a take sung on a scale says in what key an old song was, and only if nothing was played after it.
    #[test]
    fn an_old_song_takes_its_key_from_its_last_sung_take() {
        use crate::core::instrument::{NoteSrc, Sound};
        let take = |bits: Option<u16>| {
            let voice = bits.map(|scale| Arc::new(VoiceSrc { frames: Vec::new(), tune: 50, octave: 0, opts: VoiceOpts::default(), scale }));
            let src = Source::note(48_000, 2, 1000, SourceInfo::default(), NoteSrc { notes: Vec::new(), moves: Arc::default(), sound: Sound::default(), voice, stand_in: false, frozen: None });
            Track::new("t", vec![Block { offset: 0, start: 0, len: 1000, source: Arc::new(src), fx: None, name: None }])
        };
        let key = |takes: &[Option<u16>]| sung_key(&Project { tracks: takes.iter().map(|t| take(*t)).collect(), ..Default::default() });
        let bits = pad::scale_bits;
        assert_eq!(key(&[Some(bits(1, 2)), Some(bits(3, 5))]), Some((3, 5)));
        assert_eq!([key(&[Some(bits(3, 5)), None]), key(&[Some(0)]), key(&[])], [None; 3]);
    }

    #[test]
    fn instrument_track_and_notes_round_trip_with_undo_steps() {
        use crate::core::instrument::{params::index, render, Note, Sound};
        let d = dir("instrument");
        let a = Project::from_source(ramp(48_000, 2, 3000));
        persist(&a, &d, &TaskCtl::default()).unwrap();
        let mut sound = Sound::default();
        sound.set(index("shape"), 0.25);
        sound.set(index("movement"), -0.4);
        let mut p = a.clone();
        p.tracks.push(Track::new_instrument("Pad é", "Warm pad", sound));
        let empty_len = p.len();
        let no_notes = p.clone();
        let notes = vec![Note { start: 0, len: 2400, key: 60, velocity: 100, bend: Default::default() }, Note { start: 2400, len: 2400, key: 67, velocity: 1, bend: Default::default() }];
        let (b1, b2) = (render::test_block(48_000, 2, 480, 4800, notes.clone(), sound), render::test_block(48_000, 2, 9600, 480, vec![], sound));
        p.tracks[1].blocks = vec![b1, b2];
        save(&d, &UiState::default(), &p, [(&no_notes, &[][..])].into_iter(), std::iter::empty()).unwrap();
        let text = std::fs::read_to_string(d.join(INDEX)).unwrap();
        assert!(!text.contains("src-") && text.matches("[sources.notes").count() >= 2, "notes are saved, audio is not");
        assert_eq!(files(&d).iter().filter(|f| f.starts_with("src-")).count(), 1, "only the audio track has a copy on disk");
        let s = restore(&d).unwrap().unwrap();
        let t = &s.project.tracks[1];
        assert_eq!(t.instrument, p.tracks[1].instrument);
        assert_eq!((t.len(), t.blocks.len()), (10_080, 2));
        assert_eq!(t.blocks[0].source.notes.as_ref().unwrap().notes, notes);
        assert_eq!(t.blocks[0].source.notes.as_ref().unwrap().sound, sound);
        assert!(!t.blocks[0].source.is_loaded() && !t.blocks[0].source.is_missing(), "audio comes back by rendering");
        let back = load(&t.blocks[0].source, &TaskCtl::default()).unwrap();
        assert_eq!(back.data, p.tracks[1].blocks[0].source.data, "the same notes and sound render the same audio");
        assert_eq!(s.project.tracks[0].instrument, Instrument::default());
        assert!(s.undo[0].0.tracks[1].blocks.is_empty(), "an empty track is kept in history");
        assert_eq!(s.undo[0].0.len(), empty_len);
        // A song of one empty instrument track is not an empty song.
        let only = Project { sample_rate: 48_000, channels: 2, tracks: vec![Track::new_instrument("Keys", "Soft piano", sound)], ..Default::default() };
        save(&d, &UiState::default(), &only, std::iter::empty(), std::iter::empty()).unwrap();
        assert!(restore(&d).unwrap().is_some());
        clear(&d);
    }

    #[test]
    fn a_sung_take_keeps_its_readings_and_its_bends_through_a_save() {
        use crate::core::instrument::{render, sung::VoiceSrc, Frame, NoteSrc, Sound};
        let d = dir("sung");
        let mut p = Project::from_source(ramp(48_000, 2, 3000));
        p.tracks.push(Track::new_instrument("Keys", "Soft piano", Sound::default()));
        // 0.5 s at 300 Hz gliding to 330 Hz, then silence, so the note carries a bend at Tune 0.
        let mut frames: Vec<Frame> = (0..50).map(|i| Frame::new(300.0 + 0.6 * i as f32, 0.95, 0.1)).collect();
        frames.extend(vec![Frame::default(); 10]);
        let voice = std::sync::Arc::new(VoiceSrc { frames, tune: 0, octave: -1, opts: VoiceOpts { gaps: true, range: true, ..Default::default() }, scale: 0b1010_1101_0101 });
        let notes = voice.notes(48_000);
        assert!(notes[0].bend != crate::core::instrument::Bend::NONE);
        let src = Source::note(48_000, 2, 30_000 + 4 * 48_000, SourceInfo::default(), NoteSrc { notes: notes.clone(), moves: Arc::default(), sound: Sound::default(), voice: Some(voice.clone()), stand_in: false, frozen: None });
        let block = Block { offset: 480, len: 30_000, start: 0, source: std::sync::Arc::new(render::render_source(&src, &TaskCtl::default()).unwrap()), fx: None, name: None };
        p.tracks[1].blocks = vec![block];
        persist(&p, &d, &TaskCtl::default()).unwrap();
        save(&d, &UiState::default(), &p, std::iter::empty(), std::iter::empty()).unwrap();
        let s = restore(&d).unwrap().unwrap();
        let n = s.project.tracks[1].blocks[0].source.notes.as_ref().unwrap();
        assert_eq!(n.notes, notes, "notes and bend curves");
        assert_eq!(n.voice.as_deref(), Some(&*voice), "readings, Tune, octave, voice options and scale");
        clear(&d);
    }

    #[test]
    fn a_gamepad_take_keeps_its_slides_and_swell_and_an_unreadable_line_costs_only_itself() {
        use crate::core::instrument::{NoteEvent, NoteSrc, Sound};
        let note = |start, key| Note { start, len: 500, key, velocity: 90, bend: Bend::NONE };
        let moves = vec![(0, NoteEvent::Expression(1.123_456)), (500, NoteEvent::Slide { from: 60, to: 62, ms: 45 }), (600, NoteEvent::Brightness(0.61)), (610, NoteEvent::Bend { key: 62, cents: -200 }), (620, NoteEvent::Cut(62)), (625, NoteEvent::Soft(36)), (627, NoteEvent::Level { key: 62, by: 0.0866 }), (630, NoteEvent::Drop(true))].into();
        let src = NoteSrc { notes: vec![note(0, 60), note(500, 62)], moves, sound: Sound::default(), voice: None, stand_in: false, frozen: None };
        let text = toml::to_string(&NotesRec::of(&src)).unwrap();
        let load = |t: &str| toml::from_str::<NotesRec>(t).unwrap().load(1000, 48_000);
        assert_eq!(load(&text).unwrap(), (src.clone(), 0));
        for (from, to, gone) in [("slide 500", "slide 5000", 1), ("loud 0 1.1", "loud 0 -1.1", 0), ("62 -200", "62 -20000", 3)] {
            let (back, lost) = load(&text.replace(from, to)).unwrap();
            let mut want = src.moves.to_vec();
            want.remove(gone);
            assert_eq!((back.moves.to_vec(), back.notes, lost), (want, src.notes.clone(), 1));
        }
        let (back, lost) = load(&text.replace("[500, 500, 62, 90]", "[500, 5000, 62, 90]")).unwrap();
        assert_eq!((back.notes.len(), back.moves.len(), lost), (1, src.moves.len(), 1), "a note past the take too");
        // A song from before has none, and one without any is written as before.
        let plain = NoteSrc { moves: Arc::default(), ..src };
        let text = toml::to_string(&NotesRec::of(&plain)).unwrap();
        assert!(!text.contains("moves"));
        assert_eq!(load(&text).unwrap(), (plain, 0));
    }

    /// E8: one bad line in 60 000 refused the whole song.
    #[test]
    fn a_song_with_an_unreadable_line_opens_without_it_says_so_and_keeps_the_file() {
        use crate::core::instrument::{NoteEvent, NoteSrc, Sound};
        let d = dir("badline");
        let note = Note { start: 0, len: 500, key: 60, velocity: 90, bend: Bend::NONE };
        let moves = vec![(10, NoteEvent::Brightness(0.7)), (20, NoteEvent::Brightness(0.6))];
        let src = Source::note(48_000, 2, 1000, SourceInfo::default(), NoteSrc { notes: vec![note], moves: moves.into(), sound: Sound::default(), voice: None, stand_in: false, frozen: None });
        let mut p = Project::from_source(Arc::new(src));
        p.tracks.push(Track::new("Other", vec![]));
        save(&d, &UiState::default(), &p, std::iter::empty(), std::iter::empty()).unwrap();
        assert!(restore(&d).unwrap().unwrap().repaired.is_none() && !d.join(DAMAGED).exists());
        let text = std::fs::read_to_string(d.join(INDEX)).unwrap().replace("bright 20 0.6", "bri�ht 20 0.6");
        std::fs::write(d.join(INDEX), &text).unwrap();
        let s = restore(&d).unwrap().unwrap();
        assert_eq!((s.project.tracks.len(), s.project.tracks[0].blocks[0].notes().unwrap().moves.len()), (2, 1));
        assert!(s.repaired.is_some_and(|m| m.starts_with("1 unreadable line")));
        save(&d, &UiState::default(), &s.project, std::iter::empty(), std::iter::empty()).unwrap();
        assert_eq!(std::fs::read_to_string(d.join(DAMAGED)).unwrap(), text, "what was there is kept beside");
        assert!(restore(&d).unwrap().unwrap().repaired.is_none());
        clear(&d);
        assert!(!d.exists());
    }

    /// E4: a song only asks for a newer Micus when it holds what an older one would drop; one from a newer Micus is refused in plain words.
    #[test]
    fn a_song_says_which_micus_it_needs_and_a_newer_one_is_refused_untouched() {
        use crate::core::instrument::{NoteEvent, NoteSrc, Sound};
        let d = dir("needs");
        let note = Note { start: 0, len: 500, key: 60, velocity: 90, bend: Bend::NONE };
        let song = |moves: Vec<(u64, NoteEvent)>, key: &str| {
            let src = Source::note(48_000, 2, 1000, SourceInfo::default(), NoteSrc { notes: vec![note], moves: moves.into(), sound: Sound::default(), voice: None, stand_in: false, frozen: None });
            let p = Project { sample_rate: 48_000, channels: 2, tracks: vec![Track::new("t", vec![Block { offset: 0, start: 0, len: 1000, source: Arc::new(src), fx: None, name: None }])], ..Default::default() };
            crate::core::edit::set_fx(&p, &[(0, 0)], |f| f.chain.set(key, vec![])).unwrap().project
        };
        let version = |p: &Project| {
            save(&d, &UiState::default(), p, std::iter::empty(), std::iter::empty()).unwrap();
            assert!(restore(&d).is_ok());
            std::fs::read_to_string(d.join(INDEX)).unwrap().lines().next().unwrap().to_string()
        };
        assert_eq!(version(&song(vec![], "reverse")), "version = 3", "v1.0.0 opens it");
        assert_eq!(version(&song(vec![], "mono")), "version = 4");
        assert_eq!(version(&song(vec![(10, NoteEvent::Cut(60))], "reverse")), "version = 4", "v1.0.0 dropped the moves without a word");
        assert_eq!(version(&song(vec![(10, NoteEvent::Near(60, 40))], "reverse")), "version = 4");
        assert_eq!(version(&song(vec![(0, NoteEvent::Level { key: 60, by: 0.65 })], "reverse")), "version = 7", "v1.12.1 would play the melody too loud");
        // Echo before Drive: an older Micus would put them back in its own order. Loaded, the order is the song's.
        let dragged = crate::core::edit::set_fx(&song(vec![], "reverse"), &[(0, 0)], |f| {
            f.chain = Chain::default();
            f.chain.set("echo", vec![50.0]);
            f.chain.set("drive", vec![40.0]);
        }).unwrap().project;
        assert_eq!(version(&dragged), "version = 5");
        let keys = |p: &Project| p.tracks[0].blocks[0].fx.as_ref().unwrap().chain.0.iter().map(|s| s.key.clone()).collect::<Vec<_>>();
        assert_eq!(keys(&restore(&d).unwrap().unwrap().project), ["echo", "drive"]);
        // The same list in an older song was rendered Drive first.
        let text = std::fs::read_to_string(d.join(INDEX)).unwrap().replace("version = 5", "version = 4");
        std::fs::write(d.join(INDEX), &text).unwrap();
        assert_eq!(keys(&restore(&d).unwrap().unwrap().project), ["drive", "echo"]);
        // Effects on a track, those of today on a block: an older Micus would drop them.
        assert_eq!(version(&crate::core::edit::set_fx(&song(vec![], "reverse"), &[(0, 0)], |f| f.chain.set("compressor", vec![40.0])).unwrap().project), "version = 5");
        let mut p = song(vec![], "reverse");
        p.tracks[0].fx.set("pump", vec![70.0, 96.0]);
        p.tracks[0].fx.set("eq", vec![3.0, 0.0, -6.0]);
        p.tracks[0].fx.toggle("pump");
        assert_eq!((version(&p), p.pump_tempo()), ("version = 5".into(), Some(96.0)));
        assert_eq!(restore(&d).unwrap().unwrap().project.tracks[0].fx, p.tracks[0].fx);
        // One that cannot run on a track, or has a value no knob gives, is left out.
        let text = std::fs::read_to_string(d.join(INDEX)).unwrap().replace("\"pump\"", "\"speed\"").replace("-6.0", "-600.0");
        std::fs::write(d.join(INDEX), &text).unwrap();
        assert!(restore(&d).unwrap().unwrap().project.tracks[0].fx.0.is_empty());
        // A newer one, with things this Micus does not know.
        assert_eq!(version(&song(vec![], "mono")), "version = 4");
        let text = std::fs::read_to_string(d.join(INDEX)).unwrap().replace("version = 4", &format!("version = {}\nfuture = [1, 2]", VERSION + 1));
        std::fs::write(d.join(INDEX), &text).unwrap();
        let e = restore(&d).err().unwrap();
        assert!(matches!(&e, Error::Unavailable(m) if m.contains("newer Micus") && m.contains("Update")), "{e}");
        assert!(unpack_index(&text).is_err());
        assert_eq!(std::fs::read_to_string(d.join(INDEX)).unwrap(), text, "its file is as it was");
        clear(&d);
    }

    #[test]
    fn a_voice_take_saved_before_tune_keeps_its_snap_as_tune_and_ignores_its_steady() {
        let old: VoiceRec = toml::from_str("snap = 70
steady = 40
octave = -1
opts = 15
frames = \"\"
").unwrap();
        assert_eq!((old.tune, old.octave, old.opts), (70, -1, 15));
        assert!(toml::to_string(&old).unwrap().contains("tune = 70") && !toml::to_string(&old).unwrap().contains("snap"));
    }

    /// A song saved by milestone 1 (note blocks inside the instrument, before takes were note sources).
    /// Made once from that code, see tests/fixtures/song-m1.
    #[test]
    fn a_milestone_1_song_loads_its_note_blocks_as_takes() {
        let d = dir("m1");
        std::fs::create_dir_all(&d).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/song-m1");
        let text = std::fs::read_to_string(fixture.join(INDEX)).unwrap();
        assert!(text.contains("[[current.tracks.instrument.blocks]]"));
        // Its source id 1 is moved out of the way of the ids other tests running now get.
        let text = text.replace(", 1, ", ", 7200001, ").replace("id = 1\n", "id = 7200001\n").replace("id = 1\r\n", "id = 7200001\r\n");
        std::fs::write(d.join(INDEX), text).unwrap();
        std::fs::copy(fixture.join("src-1.f32"), d.join("src-7200001.f32")).unwrap();
        let s = restore(&d).unwrap().unwrap();
        let t = &s.project.tracks[1];
        assert_eq!((t.name.as_str(), t.instrument.preset.as_str(), t.blocks.len()), ("Soft piano", "Soft piano", 2));
        assert_eq!((t.blocks[0].offset, t.blocks[0].len, t.blocks[1].offset, t.blocks[1].len), (480, 4800, 9600, 4800));
        let n = t.blocks[0].source.notes.as_ref().unwrap();
        assert_eq!((n.notes.len(), n.notes[1].key, n.sound, t.blocks[0].source.len()), (2, 67, t.instrument.sound, 4800 + 4 * 48_000));
        assert_eq!(s.project.tracks[0].blocks.len(), 1, "the audio track is as it was");
        // Saved again it is the new format, and reads back the same.
        save(&d, &s.ui, &s.project, std::iter::empty(), std::iter::empty()).unwrap();
        let text = std::fs::read_to_string(d.join(INDEX)).unwrap();
        assert!(!text.contains("instrument.blocks") && text.contains("[sources.notes"));
        let again = restore(&d).unwrap().unwrap();
        assert_eq!(again.project.tracks[1].blocks[1].source.notes.as_ref().unwrap().notes, s.project.tracks[1].blocks[1].source.notes.as_ref().unwrap().notes);
        clear(&d);
    }

    #[test]
    fn a_note_past_the_end_of_its_source_is_left_out() {
        use crate::core::instrument::{render, Note};
        let d = dir("badnotes");
        let mut p = Project::from_source(ramp(48_000, 2, 3000));
        p.tracks.push(Track::new_instrument("Keys", "Soft piano", Default::default()));
        p.tracks[1].blocks = vec![render::test_block(48_000, 2, 0, 10, vec![Note { start: 5, len: 3, key: 60, velocity: 100, bend: Default::default() }], Default::default())];
        persist(&p, &d, &TaskCtl::default()).unwrap();
        save(&d, &UiState::default(), &p, std::iter::empty(), std::iter::empty()).unwrap();
        assert!(restore(&d).unwrap().is_some());
        // The note now runs past the end of its source.
        let text = std::fs::read_to_string(d.join(INDEX)).unwrap();
        let bad = text.replace("[5, 3, 60, 100]", "[5, 999999999, 60, 100]");
        assert_ne!(bad, text);
        std::fs::write(d.join(INDEX), bad).unwrap();
        let s = restore(&d).unwrap().unwrap();
        assert!(s.repaired.is_some() && s.project.tracks[1].blocks[0].notes().unwrap().notes.is_empty() && s.project.tracks[0].len() == 3000);
        clear(&d);
    }

    #[test]
    fn an_older_song_gets_distinct_colours_by_position_and_a_saved_colour_stays() {
        let d = dir("colours");
        let a = Project::from_source(ramp(48_000, 2, 3000));
        persist(&a, &d, &TaskCtl::default()).unwrap();
        // No track has a colour: nothing about it is written, as in an older song.
        let mut p = crate::core::edit::add_track(&crate::core::edit::add_track(&a, 1).project, 2).project;
        let step = crate::core::edit::delete_track(&p, 0).project;
        save(&d, &UiState::default(), &p, [(&step, &[][..])].into_iter(), std::iter::empty()).unwrap();
        assert!(!std::fs::read_to_string(d.join(INDEX)).unwrap().contains("color"));
        let colours = |p: &Project| p.tracks.iter().map(|t| t.color).collect::<Vec<_>>();
        let s = restore(&d).unwrap().unwrap();
        assert_eq!(colours(&s.project), [Some(0), Some(1), Some(2)]);
        assert_eq!(colours(&s.undo[0].0), [Some(1), Some(2)], "an undo step keeps the colour each track has now");
        (p.tracks[0].color, p.tracks[1].color, p.tracks[2].color) = (Some(3), Some(0), Some(3));
        save(&d, &UiState::default(), &p, std::iter::empty(), std::iter::empty()).unwrap();
        assert_eq!(colours(&restore(&d).unwrap().unwrap().project), [Some(3), Some(0), Some(3)]);
        clear(&d);
    }

    #[test]
    fn tracks_and_their_settings_round_trip() {
        let d = dir("tracks");
        let a = Project::from_source(ramp(48_000, 2, 3000));
        persist(&a, &d, &TaskCtl::default()).unwrap();
        let mut p = crate::core::edit::duplicate_track(&a, 0).project;
        p.tracks.push(Track::new("Empty", Vec::new()));
        p.tracks[1] = Track { name: "Voice é".into(), mute: true, solo: true, volume_db: -7.5, pan: 0.25, ..p.tracks[1].clone() };
        let ui = UiState { track: Some(p.tracks[1].id), ..Default::default() };
        save(&d, &ui, &p, std::iter::empty(), std::iter::empty()).unwrap();
        let s = restore(&d).unwrap().unwrap();
        let key = |p: &Project| p.tracks.iter().map(|t| (t.id, t.name.clone(), t.mute, t.solo, t.volume_db, t.pan, t.len())).collect::<Vec<_>>();
        assert_eq!(key(&s.project), key(&p));
        assert_eq!(s.ui.track, ui.track);
        // A new track made after the restore gets an id no saved track has.
        assert!(s.project.tracks.iter().all(|t| t.id < crate::core::model::next_id()));
        clear(&d);
    }

    #[test]
    fn broken_session_is_kept_aside() {
        let d = dir("aside");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(INDEX), "not toml {").unwrap();
        std::fs::write(d.join("src-1.f32"), [1u8, 2, 3]).unwrap();
        assert!(restore(&d).is_err());
        let kept = set_aside(&d, |_| Ok(())).unwrap();
        assert!(!d.exists());
        assert_eq!(std::fs::read(kept.join("src-1.f32")).unwrap(), [1, 2, 3]);
        std::fs::remove_dir_all(kept).unwrap();
    }

    #[test]
    fn raw_roundtrip_and_gc() {
        let d = dir("raw");
        let p = Project::from_source(ramp(48_000, 2, 3000));
        persist(&p, &d, &TaskCtl::default()).unwrap();
        let s = &p.tracks[0].blocks[0].source;
        assert!(s.on_disk());
        let back = load(&s.with_data(Vec::new()), &TaskCtl::default()).unwrap();
        assert_eq!(back.data, s.data);
        assert_eq!(back.id, s.id);
        // Not referenced by an index but still used in memory: kept. Dropped: deleted by the next save.
        std::fs::write(d.join("src-999999.f32.tmp"), b"junk").unwrap();
        save(&d, &UiState::default(), &Project::default(), std::iter::empty(), std::iter::empty()).unwrap();
        assert_eq!(files(&d), vec!["index.toml".to_string(), "meta.toml".to_string(), format!("src-{}.f32", s.id)]);
        drop(back);
        drop(p);
        save(&d, &UiState::default(), &Project::default(), std::iter::empty(), std::iter::empty()).unwrap();
        assert_eq!(files(&d), vec!["index.toml".to_string(), "meta.toml".to_string()]);
        clear(&d);
    }

    #[test]
    fn index_roundtrip_corrupt_and_missing() {
        let d = dir("index");
        assert!(restore(&d).unwrap().is_none());
        let a = Project::from_source(ramp(44_100, 1, 5000));
        persist(&a, &d, &TaskCtl::default()).unwrap();
        let (b, _) = crate::core::edit::cut(&a, 0, 1000..2000);
        let ui = UiState { name: "été.wav".into(), playhead: 1234, zone: Some([10, 20]), looping: true, export_format: "flac".into(), track_heights: vec![(3, 48.0), (9, 212.5)], ..Default::default() };
        let changes = vec![Change::Remove(1000..2000), Change::Insert { at: 5, len: 6 }, Change::Move { from: 1..2, to: 3 }, Change::Rate { from: 1, to: 2 }];
        save(&d, &ui, &b.project, [(&a, &changes[..])].into_iter(), std::iter::empty()).unwrap();
        let s = restore(&d).unwrap().unwrap();
        assert_eq!(s.ui, ui);
        assert_eq!(s.undo.len(), 1);
        assert_eq!(s.undo[0].1, changes);
        assert!(!s.project.is_loaded());
        assert_eq!(crate::core::edit::tests::layout(&s.project), crate::core::edit::tests::layout(&b.project));
        let mut undone = s.undo[0].0.clone();
        let src = Arc::new(load(&undone.tracks[0].blocks[0].source, &TaskCtl::default()).unwrap());
        undone.tracks[0].blocks[0].source = src;
        assert_eq!(render(&undone, 0..5000), render(&a, 0..5000));
        // Partial or corrupt index: an error, never a panic.
        let text = std::fs::read_to_string(d.join(INDEX)).unwrap();
        std::fs::write(d.join(INDEX), &text[..text.len() / 2]).unwrap();
        assert!(restore(&d).is_err());
        std::fs::write(d.join(INDEX), text.replace("blocks = [[0, ", "blocks = [[0, 77777")).unwrap();
        assert!(restore(&d).is_err());
        clear(&d);
    }

    #[test]
    fn touched_source_file_loads_but_other_audio_is_refused() {
        let d = dir("changed");
        std::fs::create_dir_all(&d).unwrap();
        let wav = d.join("prise une.wav");
        let mut w = hound::WavWriter::create(&wav, hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }).unwrap();
        for i in 0..800 {
            w.write_sample((i * 20) as i16).unwrap();
        }
        w.finalize().unwrap();
        let src = decode::decode(&wav, &TaskCtl::default()).unwrap();
        assert!(src.file.is_some() && src.on_disk());
        let unloaded = src.with_data(Vec::new());
        assert_eq!(load(&unloaded, &TaskCtl::default()).unwrap().data, src.data);
        // A 0.2.4 index also stores size and mtime for the file: they are ignored now.
        assert_eq!(toml::from_str::<FileRef>("path = 'a.wav'
size = 5
mtime = 7").unwrap().path, PathBuf::from("a.wav"));
        // Touching the file (a tag rewrite, a cloud sync) changes its mtime, not its audio: undo still works.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&wav, std::fs::read(&wav).unwrap()).unwrap();
        assert!(src.on_disk());
        assert_eq!(load(&unloaded, &TaskCtl::default()).unwrap().data, src.data);
        // Other audio in its place, or no file at all: refused.
        let mut w = hound::WavWriter::create(&wav, hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }).unwrap();
        (0..400).for_each(|_| w.write_sample(1i16).unwrap());
        w.finalize().unwrap();
        assert!(load(&unloaded, &TaskCtl::default()).unwrap_err().to_string().contains("changed or was moved"));
        std::fs::remove_file(&wav).unwrap();
        assert!(!src.on_disk());
        assert!(load(&unloaded, &TaskCtl::default()).unwrap_err().to_string().contains("changed or was moved"));
        clear(&d);
    }

    /// A song whose original file moved, or whose copy was lost, still opens: those blocks are missing, nothing else is.
    #[test]
    fn a_source_with_no_audio_left_restores_as_missing() {
        let d = dir("missing");
        std::fs::create_dir_all(&d).unwrap();
        let wav = d.join("voix é.wav");
        let mut w = hound::WavWriter::create(&wav, hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }).unwrap();
        (0..800).for_each(|i| w.write_sample((i * 20) as i16).unwrap());
        w.finalize().unwrap();
        let from_file = Arc::new(decode::decode(&wav, &TaskCtl::default()).unwrap());
        let copied = Project::from_source(ramp(8000, 1, 500));
        persist(&copied, &d, &TaskCtl::default()).unwrap();
        let both = crate::core::edit::insert_as_track(&copied, 0, &crate::core::edit::Clip::from_source(from_file), "File", &TaskCtl::default()).unwrap().project;
        save(&d, &UiState::default(), &both, std::iter::empty(), std::iter::empty()).unwrap();
        assert_eq!(meta(&d).unwrap().missing(), 0);
        std::fs::remove_file(&wav).unwrap();
        let s = restore(&d).unwrap().unwrap();
        let missing = s.project.missing();
        assert_eq!((missing.len(), missing[0].info.name.as_str()), (1, "voix é"));
        assert_eq!(meta(&d).unwrap().missing(), 1, "the panel's line flags it");
        assert!(!s.project.tracks[0].blocks[0].source.is_missing(), "the copied sound is fine");
        // The copy of the first sound lost as well: it is missing too, and the song still opens.
        let raw = s.project.tracks[0].blocks[0].source.raw.get().unwrap().path().to_path_buf();
        drop(s);
        std::fs::remove_file(raw).unwrap();
        let s = restore(&d).unwrap().unwrap();
        assert_eq!(s.project.missing().len(), 2);
        assert!(s.project.is_loaded(), "nothing is left to read back, so nothing waits");
        clear(&d);
    }

    /// Finding 15 of the 2026-12-12 audit: how long one autosave takes (this runs on the GUI thread)
    /// for a 2 h project cut into hundreds of blocks with a history of `steps` steps.
    /// `cargo test --release autosave_time -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn autosave_time_with_a_long_history() {
        let d = dir("autosave-time");
        let (rate, frames) = (48_000u32, 7200u64 * 48_000);
        let file = FileRef { path: d.join("a.wav") };
        let src = Arc::new(Source::unloaded_from(1, rate, 2, frames, SourceInfo::default(), Some(file), None));
        // Step k holds k cuts: k + 1 blocks, a long podcast edited a cut at a time.
        let project = |k: u64| {
            let piece = frames / (k + 1);
            let blocks = (0..=k).map(|i| Block { offset: i * piece, source: src.clone(), start: i * piece, len: piece - 100, fx: None, name: None }).collect();
            Project { sample_rate: rate, channels: 2, tracks: vec![Track::new("Voice", blocks)], ..Default::default() }
        };
        for steps in [100u64, 300, 500] {
            let history: Vec<Project> = (0..steps).map(project).collect();
            let none: &[Change] = &[];
            let undo = history.iter().map(|p| (p, none));
            let times: Vec<(u128, u128)> = (0..5)
                .map(|_| {
                    let t = std::time::Instant::now();
                    let prepared = prepare(&UiState::default(), &project(steps), undo.clone(), std::iter::empty()).unwrap();
                    let built = t.elapsed().as_micros();
                    prepared.write(&d).unwrap();
                    (built, t.elapsed().as_micros())
                })
                .collect();
            let size = std::fs::metadata(d.join(INDEX)).unwrap().len();
            println!("{steps} steps: index {:.1} MB, (GUI thread, whole) autosave in us: {:?}", size as f64 / 1e6, times);
        }
        clear(&d);
    }

    /// D1: a rate change rounds each block's place once, so touching blocks still touch and never overlap.
    #[test]
    fn a_cut_song_opens_again_after_its_rate_went_up() {
        use crate::core::edit;
        let d = dir("rate-up");
        for seed in 1..=20u64 {
            let mut p = Project::from_source(ramp(44_100, 1, 60_000));
            for k in 0..30u64 {
                let at = (seed * 7919 + k * 1543) % p.len();
                p = edit::delete(&p, 0, at..at + 101 + k).project;
            }
            let up = edit::insert_as_track(&p, 0, &edit::Clip::from_source(ramp(48_000, 1, 100)), "b", &TaskCtl::default()).unwrap().project;
            persist(&up, &d, &TaskCtl::default()).unwrap();
            save(&d, &UiState::default(), &up, std::iter::empty(), std::iter::empty()).unwrap();
            assert!(restore(&d).unwrap().is_some(), "seed {seed}");
            assert!(up.tracks[0].blocks.windows(2).all(|w| w[0].end() == w[1].offset), "touching blocks still touch");
            assert!(up.tracks[0].blocks.iter().all(|b| b.start + b.len <= b.source.len()));
        }
        clear(&d);
    }

    /// Songs hit by D1 (blocks one frame into each other) and D2 (a block past its audio) in v0.2.62 open again, in the current state and in the history.
    #[test]
    fn a_song_with_blocks_that_overlap_or_pass_their_audio_is_repaired() {
        let d = dir("repair");
        let mut p = Project::from_source(ramp(48_000, 1, 1000));
        let b = p.tracks[0].blocks[0].clone();
        let mk = |offset, start, len| Block { offset, start, len, ..b.clone() };
        p.tracks[0].blocks = vec![mk(0, 0, 301), mk(300, 400, 200), mk(500, 1000, 1), mk(600, 900, 101), Block { name: Some("last".into()), ..mk(800, 0, 10) }];
        persist(&p, &d, &TaskCtl::default()).unwrap();
        save(&d, &UiState::default(), &p, [(&p, &[][..])].into_iter(), std::iter::empty()).unwrap();
        let s = restore(&d).unwrap().unwrap();
        for q in [&s.project, &s.undo[0].0] {
            assert_eq!(crate::core::edit::tests::layout(q), [(0, 0, 300), (300, 400, 200), (600, 900, 100), (800, 0, 10)]);
            assert_eq!(q.tracks[0].blocks[3].name.as_deref(), Some("last"), "names stay on their block");
        }
        drop((p, b, s));
        clear(&d);
    }

    /// C12: the autosave thread writes an index built before a sample was dropped on the panel: the sample's copy stays.
    #[test]
    fn an_autosave_in_flight_keeps_a_new_sample_copy() {
        let d = dir("inflight");
        let p = Project::from_source(ramp(48_000, 1, 3000));
        persist(&p, &d, &TaskCtl::default()).unwrap();
        let index = prepare(&UiState::default(), &p, std::iter::empty(), std::iter::empty()).unwrap();
        let mut notes = Source::new(48_000, vec![vec![0.1; 500]], SourceInfo::default());
        notes.notes = Some(Arc::new(NoteSrc { notes: vec![], moves: Arc::default(), sound: Sound::default(), voice: None, stand_in: false, frozen: None }));
        let r = sample_ref(&notes, 0, 500, &d, &TaskCtl::default()).unwrap();
        index.write(&d).unwrap();
        assert!(r.path.is_file(), "the copy the instrument plays is still there");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// C2: the song file holds the 200 nearest steps each way, and what older ones still use stays on disk while the song is open.
    #[test]
    fn the_saved_history_is_capped() {
        let d = dir("cap");
        let p = Project::from_source(ramp(48_000, 1, 1000));
        let old = Project::from_source(ramp(48_000, 1, 1000));
        [&p, &old].iter().for_each(|p| persist(p, &d, &TaskCtl::default()).unwrap());
        let change = |n: u64| [Change::Insert { at: n, len: 1 }];
        let changes: Vec<_> = (0..250).map(change).collect();
        let steps = || changes.iter().enumerate().map(|(n, c)| (if n == 0 { &old } else { &p }, &c[..]));
        save(&d, &UiState::default(), &p, steps(), steps()).unwrap();
        assert!(old.sources()[0].on_disk(), "the oldest step can still be undone in this run");
        let s = restore(&d).unwrap().unwrap();
        assert_eq!((s.undo.len(), s.redo.len()), (200, 200));
        assert_eq!((&s.undo[0].1[..], &s.undo[199].1[..]), (&change(50)[..], &change(249)[..]));
        drop((s, p, old));
        clear(&d);
    }

    /// A step that can't be read is dropped with the ones behind it: the song opens.
    #[test]
    fn a_broken_undo_step_does_not_cost_the_song() {
        let d = dir("bad-step");
        let p = Project::from_source(ramp(48_000, 1, 1000));
        persist(&p, &d, &TaskCtl::default()).unwrap();
        let mut bad = p.clone();
        bad.sample_rate = 44_100; // not its sound's rate
        save(&d, &UiState::default(), &p, [(&p, &[][..]), (&bad, &[][..]), (&p, &[][..])].into_iter(), std::iter::empty()).unwrap();
        let s = restore(&d).unwrap().unwrap();
        assert_eq!(s.undo.len(), 1);
        drop((s, p, bad));
        clear(&d);
    }
}

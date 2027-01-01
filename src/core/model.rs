//! Project / track / block model: tracks of blocks, mixed with each track's mute, solo, volume and pan.
//! Blocks point into shared, immutable sources: edits never copy audio.

use super::{
    effects::{chain::{BlockFx, Chain, Env, FxKey, Geo, Mix}, VoiceSet},
    instrument::{pad::ArpStyle, Instrument, NoteSrc, Sound},
    peaks::Peaks,
    session::RawFile,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, OnceLock,
    },
};

/// What the export rule needs to know about where audio came from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceInfo {
    /// Display name (file stem).
    pub name: String,
    pub path: Option<PathBuf>,
    /// Lowercase codec/format: "wav", "flac", "mp3", "ogg", "aac", "alac", "opus", "pcm", "recording"…
    pub codec: String,
    pub lossless: bool,
    /// Lossy sources: average bitrate.
    pub bitrate_kbps: Option<u32>,
    /// Lossless sources: bits per sample.
    pub bit_depth: Option<u32>,
}

/// The file a source was decoded from. Only its existence is checked later: a tag rewrite or a
/// cloud sync that touches its mtime must not lose the undo (`session::load` compares rate, channels and length).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileRef {
    pub path: PathBuf,
}

impl FileRef {
    pub fn of(path: &Path) -> Option<FileRef> {
        path.is_file().then(|| FileRef { path: path.to_path_buf() })
    }

    pub fn exists(&self) -> bool {
        self.path.is_file()
    }
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// A fresh source id (e.g. for a recording whose source is made later).
pub fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// Makes new source ids start above `id` (after restoring a session).
pub fn reserve_ids(id: u64) {
    NEXT_ID.fetch_max(id + 1, Ordering::Relaxed);
}

/// Decoded audio, held once in memory and shared by every block (and undo step) that uses it.
/// An *unloaded* source has the same id and shape but no samples: they are on disk (`file` or
/// `raw`) and come back with `session::load`. It renders as silence.
pub struct Source {
    /// Same for a source and its unloaded/reloaded versions.
    pub id: u64,
    pub rate: u32,
    /// One `Vec` per channel, all the same length; empty when unloaded.
    pub data: Vec<Vec<f32>>,
    pub info: SourceInfo,
    pub peaks: Arc<Peaks>,
    frames: u64,
    channels: u16,
    /// The file these samples were decoded from: decoding it again gives them back while it is there.
    pub file: Option<FileRef>,
    /// Its copy in the session folder, once written.
    pub raw: OnceLock<Arc<RawFile>>,
    /// Restored from a song whose original file is gone (and no copy of it): no samples, plays as silence.
    missing: bool,
    /// A take's notes: `data` is then a cache the synth renders from them (see `instrument::render::refresh`).
    pub notes: Option<Arc<NoteSrc>>,
    /// A block's effects cache: `data` is the dry range run through this chain (see `effects::chain`). Made again when unloaded.
    pub fx_key: Option<FxKey>,
    /// What it was converted from when the song took a higher rate or more channels: the next change starts from there again
    /// (`resample::convert`). Unloaded when its samples are on disk.
    pub origin: Option<Arc<Source>>,
}

impl std::fmt::Debug for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Source({} Hz, {} ch, {} frames, {:?})", self.rate, self.channels(), self.len(), self.info)
    }
}

impl Source {
    pub fn new(rate: u32, data: Vec<Vec<f32>>, info: SourceInfo) -> Self {
        let peaks = Arc::new(Peaks::build(&data));
        let (frames, channels) = (data.first().map_or(0, |c| c.len() as u64), data.len() as u16);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        Source { id, rate, data, info, peaks, frames, channels, file: None, raw: OnceLock::new(), missing: false, notes: None, fx_key: None, origin: None }
    }

    /// A note source of `frames` frames (`channels` channels) with no audio yet: it renders when it is loaded.
    pub fn note(rate: u32, channels: u16, frames: u64, info: SourceInfo, notes: NoteSrc) -> Self {
        Source { id: NEXT_ID.fetch_add(1, Ordering::Relaxed), notes: Some(Arc::new(notes)), ..Source::unloaded_from(0, rate, channels, frames, info, None, None) }
    }

    /// The same audio as a source of its own, whose take is `notes`.
    pub fn with_notes(&self, notes: NoteSrc) -> Self {
        Source { id: next_id(), notes: Some(Arc::new(notes)), ..self.with_data(self.data.clone()) }
    }

    /// An effects cache with no samples yet: it renders when it is loaded.
    pub fn unloaded_cache(id: u64, rate: u32, channels: u16, frames: u64, info: SourceInfo, key: FxKey) -> Self {
        Source { fx_key: Some(key), ..Source::unloaded_from(id, rate, channels, frames, info, None, None) }
    }

    /// A source without samples (restored from a session): `file` and `raw` say where they are.
    pub fn unloaded_from(id: u64, rate: u32, channels: u16, frames: u64, info: SourceInfo, file: Option<FileRef>, raw: Option<Arc<RawFile>>) -> Self {
        let r = OnceLock::new();
        if let Some(raw) = raw {
            let _ = r.set(raw);
        }
        Source { id, rate, data: Vec::new(), info, peaks: Arc::default(), frames, channels, file, raw: r, missing: false, notes: None, fx_key: None, origin: None }
    }

    /// This source marked as missing (its original file is gone): it counts as loaded, with no samples.
    pub fn into_missing(self) -> Source {
        Source { missing: true, data: Vec::new(), ..self }
    }

    pub fn is_missing(&self) -> bool {
        self.missing
    }

    /// The same source holding `data` (empty = unloaded): keeps id, disk copies and peaks (built if missing).
    pub fn with_data(&self, data: Vec<Vec<f32>>) -> Self {
        let peaks = if self.peaks.is_empty() && !data.is_empty() { Arc::new(Peaks::build(&data)) } else { self.peaks.clone() };
        let raw = OnceLock::new();
        if let Some(r) = self.raw.get() {
            let _ = raw.set(r.clone());
        }
        Source { id: self.id, rate: self.rate, data, info: self.info.clone(), peaks, frames: self.frames, channels: self.channels, file: self.file.clone(), raw, missing: self.missing, notes: self.notes.clone(), fx_key: self.fx_key.clone(), origin: self.origin.clone() }
    }

    pub fn is_loaded(&self) -> bool {
        self.frames == 0 || !self.data.is_empty()
    }

    /// True if the samples can be read back from disk (session copy, or the original file), or made again
    /// (a note source renders from its notes).
    pub fn on_disk(&self) -> bool {
        self.notes.is_some() || self.fx_key.is_some() || self.raw.get().is_some_and(|r| r.path().is_file()) || self.file.as_ref().is_some_and(FileRef::exists)
    }

    pub fn len(&self) -> u64 {
        self.frames
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn bytes(&self) -> u64 {
        self.data.iter().map(|c| c.len() as u64 * 4).sum()
    }
}

/// A range `start..start+len` of `source`, placed at `offset` on the track.
#[derive(Clone)]
pub struct Block {
    pub offset: u64,
    pub source: Arc<Source>,
    pub start: u64,
    pub len: u64,
    /// Effects on this block: `source` is their cache, or the audio before them while it renders.
    pub fx: Option<Arc<BlockFx>>,
    /// A name of its own (Rename); else the source's.
    pub name: Option<Arc<str>>,
}

impl Block {
    /// The name shown on the block in the timeline: its file's name, else the source's.
    pub fn label(&self) -> String {
        if let Some(n) = &self.name {
            return n.to_string();
        }
        self.source.info.path.as_ref().and_then(|p| p.file_name()).map_or_else(|| self.source.info.name.clone(), |n| n.to_string_lossy().into_owned())
    }

    pub fn end(&self) -> u64 {
        self.offset + self.len
    }

    /// Where a block of notes has no key down any more: what is left is its ring-out. For anything else its end.
    pub fn keys_end(&self) -> u64 {
        let Some(n) = self.notes() else { return self.end() };
        let geo = self.source.fx_key.as_ref().map(|k| (Geo::of(k, self.source.len()), k.dry_start));
        // Played backwards the ring-out comes first.
        if geo.is_some_and(|(g, _)| g.reverse) {
            return self.end();
        }
        let at = |f: u64| geo.map_or(f, |(g, from)| g.from_dry(f.saturating_sub(from)));
        let shown = self.start..self.start + self.len;
        let last = n.notes.iter().map(|n| (at(n.start), at(n.start + n.len))).filter(|(a, z)| *a < shown.end && *z > shown.start).map(|x| x.1).max();
        last.map_or(self.end(), |z| self.offset + z.min(shown.end) - self.start)
    }

    /// The audio the block's sound comes from: what its effects run on, else its source.
    pub fn dry(&self) -> &Arc<Source> {
        self.fx.as_ref().map_or(&self.source, |f| &f.dry)
    }

    /// The take a block of notes plays: its own source's, or the one its effects run on. `None` for audio, a block made sound included.
    pub fn notes(&self) -> Option<&Arc<NoteSrc>> {
        self.dry().notes.as_ref().filter(|n| n.frozen.is_none())
    }

    /// The take inside a block made sound (`edit::to_sound`).
    pub fn frozen(&self) -> Option<&Arc<NoteSrc>> {
        self.dry().notes.as_ref().filter(|n| n.frozen.is_some())
    }

    /// The volume and fade envelope of this block (flat without effects).
    pub fn env(&self) -> Env {
        self.fx.as_ref().map_or(Env::new(&Mix::default(), self.len), |f| Env::new(&f.mix, self.len))
    }

    /// Part of this block, `start`/`len` in its source, at `offset`. `keep_in`, `keep_out`: that edge is still the block's own (or a trimmed one, which its fade follows); at a cut the fades go on as
    /// they were (`Mix::within`).
    pub fn piece(&self, offset: u64, start: u64, len: u64, keep_in: bool, keep_out: bool) -> Block {
        let fx = self.fx.as_ref().map(|f| {
            if keep_in && keep_out || f.mix.fade_in.is_none() && f.mix.fade_out.is_none() {
                return f.clone();
            }
            f.with_mix(f.mix.cut(self.len, start.saturating_sub(self.start), len))
        });
        Block { offset, source: self.source.clone(), start, len, fx, name: self.name.clone() }
    }

    /// The part of its source the block may show: with effects still rendering, only the range they run on.
    pub fn window(&self) -> (u64, u64) {
        match &self.fx {
            Some(f) if self.source.fx_key.is_none() => (f.dry_start, f.dry_start + f.dry_len),
            _ => (0, self.source.len()),
        }
    }
}

/// Ordered, non-overlapping blocks of audio or notes. Space between blocks is silence. `instrument` holds the
/// sound the note blocks are rendered with.
#[derive(Clone)]
pub struct Track {
    /// Stable across edits, undo and sessions (the GUI selects tracks by id).
    pub id: u64,
    pub name: String,
    pub mute: bool,
    pub solo: bool,
    pub volume_db: f32,
    /// -1 (left) .. 1 (right).
    pub pan: f32,
    pub blocks: Vec<Block>,
    /// The sound its note blocks play. A voice track's vocoder styles play it too.
    pub instrument: Instrument,
    /// The voice setting of every audio block of this track (the sound panel's VOICE section); `None` = not a voice track.
    pub voice: Option<VoiceSet>,
    /// The effects on everything the track plays, before its volume and pan (see `effects::rack`).
    pub fx: Chain,
    /// Which of the theme's track colours, for life; `None` until `Project::give_colors`.
    pub color: Option<u8>,
}

/// How many track colours there are.
pub const TRACK_COLORS: usize = 5;

impl Default for Track {
    fn default() -> Self {
        Track::new("Track 1", Vec::new())
    }
}

/// Volume slider range.
pub const MIN_DB: f32 = -36.0;
pub const MAX_DB: f32 = 12.0;

impl Track {
    pub fn new(name: impl Into<String>, blocks: Vec<Block>) -> Self {
        Track { id: next_id(), name: name.into(), mute: false, solo: false, volume_db: 0.0, pan: 0.0, blocks, instrument: Instrument::default(), voice: None, fx: Chain::default(), color: None }
    }

    /// A new track playing `sound` (from the preset `preset`).
    #[cfg(test)]
    pub fn new_instrument(name: impl Into<String>, preset: impl Into<String>, sound: crate::core::instrument::Sound) -> Self {
        Track { instrument: Instrument::new(preset, sound), ..Track::new(name, Vec::new()) }
    }

    pub fn len(&self) -> u64 {
        self.blocks.last().map_or(0, Block::end)
    }

    /// Puts `with` in place of the source `id` in this track's blocks and under their effects.
    pub fn swap_source(&mut self, id: u64, with: &Arc<Source>) {
        for b in &mut self.blocks {
            if b.source.id == id {
                b.source = with.clone();
            }
            if let Some(f) = b.fx.as_mut().filter(|f| f.dry.id == id) {
                Arc::make_mut(f).dry = with.clone();
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Linear gain of this track on output `channel` of `channels`. Stereo output gets a
    /// constant-power pan scaled so the center stays at 0 dB (hard left or right: +3 dB on that
    /// side, silence on the other). Mono (or more than 2 channels) ignores the pan.
    pub fn gain(&self, channel: usize, channels: usize) -> f32 {
        let v = if self.volume_db == 0.0 { 1.0 } else { 10f32.powf(self.volume_db / 20.0) };
        if channels != 2 || self.pan == 0.0 {
            return v;
        }
        let a = (self.pan.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
        v * std::f32::consts::SQRT_2 * if channel == 0 { a.cos() } else { a.sin() }
    }
}

/// The tempo of a song that never had one (beats a minute), and the slowest and the fastest.
pub const TEMPO: f32 = 120.0;
pub const TEMPOS: (f32, f32) = (20.0, 240.0);

/// Every source in a project is at the project's rate and channel count ("never lowers quality" rule).
#[derive(Clone)]
pub struct Project {
    /// 0 until the first source is added.
    pub sample_rate: u32,
    pub channels: u16,
    pub tracks: Vec<Track>,
    /// How the gamepad's cascade runs in this song. `None`: a new song, or an older one (see `Editor::arp`).
    pub arp: Option<ArpStyle>,
    /// Its scale and key (`pad::SCALES`, `pad::KEYS`), what every input plays in, and its tempo (`TEMPOS`). `None`: as `arp`.
    pub key: Option<(u8, u8)>,
    pub tempo: Option<f32>,
}

impl Default for Project {
    fn default() -> Self {
        Project { sample_rate: 0, channels: 0, tracks: vec![Track::default()], arp: None, key: None, tempo: None }
    }
}

impl Project {
    pub fn from_source(source: Arc<Source>) -> Self {
        let len = source.len();
        Project {
            sample_rate: source.rate,
            channels: source.channels(),
            tracks: vec![Track::new(source.info.name.clone(), vec![Block { offset: 0, source: source.clone(), start: 0, len, fx: None, name: None }])],
            arp: None,
            key: None,
            tempo: None,
        }
    }

    /// The one rule of track colours, whatever made the track: each one without a colour takes the one the song uses least
    /// (the first on a tie), so the tracks of an old song get theirs by position.
    pub fn give_colors(&mut self) {
        let mut used = [0u32; TRACK_COLORS];
        for c in self.tracks.iter().filter_map(|t| t.color) {
            used[c as usize % TRACK_COLORS] += 1;
        }
        for t in self.tracks.iter_mut().filter(|t| t.color.is_none()) {
            let c = (0..TRACK_COLORS).min_by_key(|&c| used[c]).unwrap_or(0);
            used[c] += 1;
            t.color = Some(c as u8);
        }
    }

    /// True if track `i` is heard: solo wins over mute; with any track soloed only soloed tracks play.
    pub fn audible(&self, i: usize) -> bool {
        let t = &self.tracks[i];
        if self.tracks.iter().any(|t| t.solo) { t.solo } else { !t.mute }
    }

    /// A click on the speaker of track `i`: mute it or hear it again. While tracks are alone: a silenced one joins them,
    /// one of them brings everyone back (the mutes stay as they were).
    pub fn click_speaker(&mut self, i: usize) {
        if !self.tracks.iter().any(|t| t.solo) {
            self.tracks[i].mute = !self.tracks[i].mute;
        } else if self.tracks[i].solo {
            self.tracks.iter_mut().for_each(|t| t.solo = false);
        } else {
            self.tracks[i].solo = true;
        }
    }

    /// The speaker of track `i` held down: this track alone, or everyone back if it already was.
    pub fn hold_speaker(&mut self, i: usize) {
        let was = self.tracks[i].solo && self.tracks.iter().filter(|t| t.solo).count() == 1;
        self.tracks.iter_mut().enumerate().for_each(|(k, t)| t.solo = k == i && !was);
    }

    /// What track `i` does to the left and the right of what it plays: its volume and pan, nothing when it is not heard. (A song in mono has one side.)
    pub fn gains(&self, i: usize) -> [f32; 2] {
        let one = self.channels != 2;
        if self.audible(i) { [0, 1].map(|c| self.tracks[i].gain(if one { 0 } else { c }, self.channels as usize)) } else { [0.0; 2] }
    }

    /// The song at another tempo: every Pump in it goes with it, those that had one of their own too (songs up to v1.15).
    pub fn set_tempo(&mut self, bpm: f32) {
        self.tempo = Some(bpm);
        self.tracks.iter_mut().for_each(|t| t.fx.turn("pump", 1, bpm));
        for f in self.tracks.iter_mut().flat_map(|t| &mut t.blocks).filter_map(|b| b.fx.as_mut()).filter(|f| f.chain.get("pump").is_some()) {
            Arc::make_mut(f).chain.turn("pump", 1, bpm);
        }
    }

    /// The tempo of the first Pump in it.
    pub fn pump_tempo(&self) -> Option<f32> {
        let blocks = |t: &Track| t.blocks.iter().filter_map(|b| b.fx.as_ref()).find_map(|f| f.chain.get("pump").cloned());
        self.tracks.iter().find_map(|t| t.fx.get("pump").cloned().or_else(|| blocks(t))).and_then(|s| s.values.get(1).copied())
    }

    /// Every sound the song plays: its tracks', and those the blocks made sound keep.
    pub fn sounds(&self) -> impl Iterator<Item = &Sound> {
        let kept = self.tracks.iter().flat_map(|t| &t.blocks).filter_map(|b| b.frozen().map(|n| &n.sound));
        self.tracks.iter().map(|t| &t.instrument.sound).chain(kept)
    }

    /// Index of the track with `id`.
    pub fn track_index(&self, id: u64) -> Option<usize> {
        self.tracks.iter().position(|t| t.id == id)
    }

    /// True when every block that is heard is made mono (Convert to mono) and no pan, echo or room moves it: it is exported as one channel.
    pub fn plays_mono(&self) -> bool {
        let wide = |t: &Track| t.pan != 0.0 || t.fx.0.iter().any(|s| s.on && matches!(s.key.as_str(), "echo" | "reverb"));
        let mono = |t: &Track| !wide(t) && t.blocks.iter().all(|b| b.fx.as_ref().is_some_and(|f| f.chain.ends_mono()));
        let mut heard = (0..self.tracks.len()).filter(|&i| self.audible(i)).map(|i| &self.tracks[i]).filter(|t| !t.is_empty()).peekable();
        heard.peek().is_some() && heard.all(mono)
    }

    /// Length in frames (end of the last block of the longest track).
    pub fn len(&self) -> u64 {
        self.tracks.iter().map(Track::len).max().unwrap_or(0)
    }

    /// No track at all (a new song). A track with nothing on it is something to restore: it has a sound.
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    /// True when every block has its samples in memory (or is missing: nothing to read back).
    pub fn is_loaded(&self) -> bool {
        self.tracks.iter().flat_map(|t| &t.blocks).all(|b| b.source.is_loaded() || b.source.is_missing() || b.fx.as_ref().is_some_and(|f| f.dry.is_missing()))
    }

    /// Distinct sources whose original file is gone.
    pub fn missing(&self) -> Vec<Arc<Source>> {
        self.sources().into_iter().filter(|s| s.is_missing()).collect()
    }

    /// Distinct sources in timeline order: each block's, and the audio its effects run on (which may be nowhere else).
    pub fn sources(&self) -> Vec<Arc<Source>> {
        let mut seen = HashSet::new();
        self.uses().filter(|s| seen.insert(Arc::as_ptr(s))).cloned().collect()
    }

    /// The same without a list, a source once per use: for the walks over a long history.
    pub fn uses(&self) -> impl Iterator<Item = &Arc<Source>> {
        self.tracks.iter().flat_map(|t| &t.blocks).flat_map(|b| std::iter::once(&b.source).chain(b.fx.as_ref().map(|f| &f.dry)))
    }

    /// Puts `with` in place of every source with its id, in the blocks and under their effects.
    pub fn replace_source(&mut self, with: &Arc<Source>) {
        for t in &mut self.tracks {
            t.swap_source(with.id, with);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn one_speaker_mutes_on_a_click_and_isolates_on_a_hold() {
        use super::{Project, Track};
        let mut p = Project { tracks: ["a", "b", "c"].map(|n| Track::new(n, Vec::new())).to_vec(), ..Project::default() };
        let heard = |p: &Project| (0..3).filter(|&i| p.audible(i)).collect::<Vec<_>>();
        p.click_speaker(0);
        assert_eq!(heard(&p), [1, 2]);
        p.hold_speaker(1);
        assert_eq!(heard(&p), [1]);
        p.click_speaker(2); // a silenced one joins in
        assert_eq!(heard(&p), [1, 2]);
        p.hold_speaker(2); // one of two held: it alone
        assert_eq!(heard(&p), [2]);
        p.hold_speaker(2); // held again: back, the mute stays
        assert_eq!(heard(&p), [1, 2]);
        p.hold_speaker(0); // a muted track held alone is heard
        assert_eq!(heard(&p), [0]);
        p.click_speaker(0);
        assert_eq!(heard(&p), [1, 2]);
        // An old song's flags (several solos, solo and mute) sound as before.
        (p.tracks[0].solo, p.tracks[2].solo) = (true, true);
        assert_eq!(heard(&p), [0, 2]);
        p.click_speaker(2);
        assert_eq!(heard(&p), [1, 2]);
    }
}

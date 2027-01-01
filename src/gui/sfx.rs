//! What is listened to from the left panel, through one player: Freesound results (a mini waveform each, added to the song by
//! a drag or Enter) and the other songs of the list (the last export, else a render cached outside the song folder). Everything slow (search, previews, the
//! download of the kept sound) runs in a `Task`; the UI only polls them.
//! A preview is fetched only for the rows on screen, kept decoded for the session, and played by a `Player`
//! of its own (same audio-thread rules as the song's).

use super::{player::{PlayState, Player}, theme::*, wave::fmt_time, App};
use crate::core::{
    decode, editor, encode, export,
    freesound::{self, Hit},
    instrument::{bank::Bank, render},
    model::Project,
    session,
    task::{Task, TaskCtl},
    Result,
};
use eframe::egui::{self, pos2, vec2, Align2, Rect, Sense, Stroke, Ui};
use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, UNIX_EPOCH},
};

const ROW_H: f32 = 60.0;
const WAVE_H: f32 = 22.0;
/// Previews fetched at the same time.
const MAX_LOADS: usize = 3;
/// Downloaded files: a test writes a WAV in place of the mp3, so it never needs the network.
const EXT: &str = if cfg!(test) { "wav" } else { "mp3" };

/// A preview, decoded.
struct Loaded {
    peaks: Vec<f32>,
    project: Arc<Project>,
    frames: u64,
}

enum Preview {
    Loading(Task<Loaded>),
    Ready(Loaded),
    /// Too long to load, or it failed: no waveform, no listening.
    Skip,
}

/// What the panel plays: a Freesound result, or a song of the list (its folder, and when it was last worked on: an edited song
/// is prepared again).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Heard {
    Sound(u64),
    Song(PathBuf, u64),
}

/// Where a kept sound goes once it is in the song's folder.
pub struct Add {
    /// The track it goes into (`None`: a new track) and the frame, as asked when the sound was picked.
    into: Option<u64>,
    at: u64,
    name: String,
}

pub struct Sfx {
    /// What `hits` was searched for.
    query: String,
    pub hits: Vec<Hit>,
    pub searched: bool,
    pub search: Option<Task<Vec<Hit>>>,
    previews: HashMap<Heard, Preview>,
    player: Player,
    /// What the player holds, and what it is playing.
    loaded: Option<Heard>,
    pub playing: Option<Heard>,
    /// A song asked for while it is still being prepared, and from where (0..1).
    pub wanted: Option<(Heard, f32)>,
    /// The kept sound being downloaded into the song's folder.
    pub adding: Option<(Task<PathBuf>, Add, Instant)>,
    /// The result being dragged, and where the pointer is.
    pub drag: Option<Option<egui::Pos2>>,
    /// A result released this frame, and where.
    pub dropped: Option<(Hit, egui::Pos2)>,
    /// A failure was already said for this search.
    warned: bool,
    /// Tests: how many searches were started.
    #[cfg(test)]
    pub searches: u32,
    /// Tests: where the rows were drawn (row, its wave).
    #[cfg(test)]
    pub rows: Vec<(u64, Rect, Rect)>,
}

impl Sfx {
    pub fn new(player: Player) -> Self {
        Sfx { query: String::new(), hits: Vec::new(), searched: false, search: None, previews: HashMap::new(), player, loaded: None, playing: None, wanted: None, adding: None, drag: None, dropped: None, warned: false, #[cfg(test)] searches: 0, #[cfg(test)] rows: Vec::new() }
    }

    /// Where a result is being dragged (the editor shows the drop point as it does for a file).
    pub fn drag_pos(&self) -> Option<egui::Pos2> {
        self.drag.flatten()
    }

    pub fn set_device(&mut self, device: Option<String>) {
        self.player.set_device(device);
    }

    pub fn stop(&mut self) {
        self.wanted = None;
        if self.playing.take().is_some() {
            self.player.pause();
        }
    }

    /// Where `what` is being listened to, 0..1 of its length.
    pub fn progress(&self, what: &Heard) -> Option<f32> {
        match self.previews.get(what) {
            Some(Preview::Ready(l)) if self.playing.as_ref() == Some(what) => Some(self.player.pos() as f32 / l.frames.max(1) as f32),
            _ => None,
        }
    }

    /// Tests: results without a search.
    #[cfg(test)]
    pub fn set_results(&mut self, hits: Vec<Hit>) {
        self.hits = hits;
        self.searched = true;
    }

    #[cfg(test)]
    pub fn is_playing(&self) -> Option<u64> {
        match self.playing {
            Some(Heard::Sound(id)) => Some(id),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn hit_count(&self) -> usize {
        self.hits.len()
    }

    #[cfg(test)]
    pub fn searching(&self) -> bool {
        self.search.is_some()
    }

    /// Tests: where the player is, 0..1 of the result's length.
    #[cfg(test)]
    pub fn at(&self, id: u64) -> f32 {
        match self.previews.get(&Heard::Sound(id)) {
            Some(Preview::Ready(l)) => self.player.pos() as f32 / l.frames.max(1) as f32,
            _ => 0.0,
        }
    }

    /// Tests: its preview came, or it has none (too long to listen to).
    #[cfg(test)]
    pub fn settled(&self, id: u64) -> bool {
        self.ready(id) || matches!(self.previews.get(&Heard::Sound(id)), Some(Preview::Skip))
    }

    #[cfg(test)]
    pub fn ready(&self, id: u64) -> bool {
        matches!(self.previews.get(&Heard::Sound(id)), Some(Preview::Ready(_)))
    }
}

// Tests never reach the network: a search fails at once, a preview is a tone, a download writes a WAV.
#[cfg(not(test))]
fn search_job(key: &str, query: &str, ctl: &TaskCtl) -> Result<Vec<Hit>> {
    freesound::search(key, query, ctl)
}

#[cfg(test)]
fn search_job(_: &str, _: &str, _: &TaskCtl) -> Result<Vec<Hit>> {
    crate::core::err("Can't reach Freesound (test).")
}

#[cfg(not(test))]
fn fetch(url: &str, dest: &std::path::Path, ctl: &TaskCtl) -> Result<()> {
    freesound::download(url, dest, ctl)
}

#[cfg(test)]
fn fetch(url: &str, dest: &std::path::Path, _: &TaskCtl) -> Result<()> {
    let mut w = hound::WavWriter::create(dest, hound::WavSpec { channels: 1, sample_rate: 22_050, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }).map_err(|e| crate::core::Error::Msg(e.to_string()))?;
    // A decaying tone whose decay depends on the result, so the waveforms differ.
    let decay = 1.0 + url.bytes().map(u32::from).sum::<u32>() as f32 % 6.0;
    (0..22_050).try_for_each(|i| w.write_sample((((i as f32) * 0.05).sin() * 14_000.0 * (-decay * i as f32 / 22_050.0).exp()) as i16)).map_err(|e| crate::core::Error::Msg(e.to_string()))?;
    w.finalize().map_err(|e| crate::core::Error::Msg(e.to_string()))
}

fn preview_job(h: &Hit, ctl: &TaskCtl) -> Result<Loaded> {
    let tmp = crate::core::sys::TempDir::new("sfx")?;
    let file = tmp.0.join(format!("p.{EXT}"));
    fetch(&h.lq, &file, ctl)?;
    // Listened to at the level it will have in the song.
    let src = freesound::level(decode::decode(&file, ctl)?);
    Ok(Loaded { peaks: freesound::peaks(&src), frames: src.len(), project: Arc::new(Project::from_source(Arc::new(src))) })
}

/// The kept sound: its hq preview in the song's folder (like a take, not a reference), and its credit line.
fn add_job(h: &Hit, dir: &std::path::Path, ctl: &TaskCtl) -> Result<PathBuf> {
    // A song that was never autosaved has no folder yet.
    std::fs::create_dir_all(dir)?;
    let file = dir.join(format!("freesound-{}.{EXT}", h.id));
    if !file.is_file() {
        fetch(&h.hq, &file, ctl)?;
    }
    freesound::add_credit(dir, h)?;
    Ok(file)
}

/// The cheapest true sound of the song in `dir`: its last export while nothing changed since, else a render of it kept in `cache`.
/// The song folder is only read.
fn song_job(dir: &Path, cache: &Path, ctl: &TaskCtl) -> Result<Loaded> {
    let meta = session::meta(dir).unwrap_or_default();
    let since = match meta.since {
        0 => std::fs::metadata(dir.join(session::INDEX))?.modified()?,
        ms => UNIX_EPOCH + Duration::from_millis(ms),
    };
    let fresh = meta.whole.filter(|f| std::fs::metadata(f).and_then(|m| m.modified()).is_ok_and(|t| t >= since));
    let file = match fresh {
        Some(f) => f,
        None => render_song(dir, cache, since.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis()), ctl)?,
    };
    let src = decode::decode(&file, ctl)?;
    Ok(Loaded { peaks: Vec::new(), frames: src.len(), project: Arc::new(Project::from_source(Arc::new(src))) })
}

fn render_song(dir: &Path, cache: &Path, stamp: u128, ctl: &TaskCtl) -> Result<PathBuf> {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    dir.hash(&mut h);
    let song = format!("{:016x}-", h.finish());
    let file = cache.join(format!("{song}{stamp}.wav"));
    if file.is_file() {
        return Ok(file);
    }
    let Some(saved) = session::restore(dir)? else { return crate::core::err("This song has nothing saved yet.") };
    let mut p = saved.project;
    for s in p.sounds() {
        Bank::global().load(s.instrument()); // recorded instruments as they sound, if they are downloaded
    }
    editor::load_all(&mut p, &render::Ready::default(), &[], ctl)?;
    std::fs::create_dir_all(cache)?;
    // The older renders of this song go (ours, made from it: nothing is lost).
    for old in std::fs::read_dir(cache)?.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(&song)) {
        let _ = std::fs::remove_file(old.path());
    }
    encode::export(&p, 0..p.len(), encode::find("wav").expect("wav"), &export::encode_opts(&p), &file, ctl)?;
    trim_cache(cache, CACHE_CAP, &file);
    Ok(file)
}

/// The most the renders kept for listening take on disk.
const CACHE_CAP: u64 = 500 << 20;

/// Removes the oldest files of `cache` until they hold `cap` bytes at most; never `keep`, the one about to be played.
fn trim_cache(cache: &Path, cap: u64, keep: &Path) {
    let Ok(dir) = std::fs::read_dir(cache) else { return };
    let mut files: Vec<_> = dir.flatten().filter_map(|e| e.metadata().ok().filter(|m| m.is_file()).and_then(|m| Some((m.modified().ok()?, m.len(), e.path())))).collect();
    files.sort();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    for (_, len, path) in files {
        if total <= cap {
            break;
        }
        if path != keep && std::fs::remove_file(&path).is_ok() {
            total -= len;
        }
    }
}

/// What a row says on hover.
fn tip(h: &Hit) -> String {
    format!("{}\n{}\n{}", h.name, h.user, freesound::license_label(&h.license))
}

impl App {
    /// Asks Freesound for `query` (nothing without a key). The same query is not asked twice.
    pub(super) fn sfx_search(&mut self, query: &str) {
        let query = query.trim().to_string();
        let key = self.settings.freesound_key.trim().to_string();
        if query == self.sfx.query {
            return;
        }
        // A newer search (or an emptied field) replaces the older one: its answer is never read.
        if let Some(old) = self.sfx.search.take() {
            old.cancel();
        }
        self.sfx.query = query.clone();
        self.sfx.hits.clear();
        self.sfx.searched = false;
        if query.is_empty() || key.is_empty() {
            return;
        }
        #[cfg(test)]
        {
            self.sfx.searches += 1;
        }
        self.sfx.warned = false;
        self.sfx.search = Some(Task::spawn("Searching", move |ctl| search_job(&key, &query, ctl)));
    }

    /// One failure is said once per search.
    fn sfx_fail(&mut self, e: &crate::core::Error) {
        if *e != crate::core::Error::Cancelled && !std::mem::replace(&mut self.sfx.warned, true) {
            self.set_status(super::friendly(e));
        }
    }

    /// Once a frame: the search answer, the previews that arrived, the player's end, the kept sound's download.
    pub(super) fn sfx_poll(&mut self) {
        if self.sfx.player.tick() {
            self.sfx.playing = None;
        }
        // Never two sounds: the song's own playback (or a take) ends the listening.
        if self.player.is_playing() || self.recording() {
            self.sfx.stop();
        }
        if let Some((h, pos)) = self.sfx.dropped.take() {
            self.sfx_dropped(&h, pos);
        }
        if let Some(r) = self.sfx.search.as_ref().and_then(Task::try_result) {
            self.sfx.search = None;
            match r {
                Ok(hits) => {
                    // shortcut: previews are kept for the session; past 60 of them only the new results keep theirs.
                    if self.sfx.previews.len() > 60 {
                        self.sfx.previews.retain(|k, _| matches!(k, Heard::Sound(id) if hits.iter().any(|h| h.id == *id)));
                    }
                    self.sfx.hits = hits;
                    self.sfx.searched = true;
                }
                Err(e) => self.sfx_fail(&e),
            }
        }
        let arrived: Vec<(Heard, Result<Loaded>)> = self.sfx.previews.iter().filter_map(|(id, p)| match p {
            Preview::Loading(t) => t.try_result().map(|r| (id.clone(), r)),
            _ => None,
        }).collect();
        for (id, r) in arrived {
            match r {
                Ok(l) => {
                    self.sfx.previews.insert(id.clone(), Preview::Ready(l));
                    if let Some((_, from)) = self.sfx.wanted.take_if(|w| w.0 == id) {
                        self.sfx_play(id, Some(from));
                    }
                }
                Err(e) => {
                    if self.sfx.wanted.take_if(|w| w.0 == id).is_some() {
                        self.set_status(super::friendly(&e));
                    }
                    if matches!(id, Heard::Song(..)) {
                        self.sfx.previews.remove(&id); // asked again by the next click
                    } else {
                        self.sfx_fail(&e);
                        self.sfx.previews.insert(id, Preview::Skip);
                    }
                }
            };
        }
        if let Some((t, _, _)) = &self.sfx.adding
            && let Some(r) = t.try_result()
        {
            let (_, add, _) = self.sfx.adding.take().unwrap();
            match r {
                Ok(path) if self.has_sound() => self.insert_at(super::Insert { paths: vec![path], into: add.into, at: add.at, name: Some(add.name), level: true }),
                Ok(path) => self.open_leveled(path),
                Err(e) => self.error("Can't add this sound", &e),
            }
        }
        if self.sfx.search.is_some() || self.sfx.adding.is_some() || self.sfx.previews.values().any(|p| matches!(p, Preview::Loading(_))) {
            self.ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    /// Puts a result in the song: its hq preview goes into the song's folder, then in as a block (one undo step).
    pub(super) fn sfx_add(&mut self, h: &Hit, into: Option<u64>, at: u64) {
        let Some(dir) = self.session.clone() else { return self.set_status("Open a song first.") };
        if self.busy() || self.recording() {
            return self.set_status("Wait for the current task to finish.");
        }
        if self.doc.as_ref().is_some_and(|d| d.find.is_some()) {
            return self.set_status("Click Done first.");
        }
        self.sfx.stop();
        let hit = h.clone();
        let task = Task::spawn(format!("Adding {}", h.name), move |ctl| add_job(&hit, &dir, ctl));
        self.sfx.adding = Some((task, Add { into, at, name: sound_name(&h.name) }, Instant::now()));
    }

    /// Listens to the song in `dir` from `from` (0..1), preparing it first if need be.
    pub(super) fn listen_song(&mut self, dir: PathBuf, stamp: u64, from: f32) {
        self.sfx.stop();
        let what = Heard::Song(dir.clone(), stamp);
        if matches!(self.sfx.previews.get(&what), Some(Preview::Ready(_))) {
            return self.sfx_play(what, Some(from));
        }
        self.player.pause();
        if !self.sfx.previews.contains_key(&what) {
            // One song's audio is kept at a time: the disk cache covers the way back.
            self.sfx.previews.retain(|k, _| matches!(k, Heard::Sound(_)));
            let cache = match &self.songs_root {
                Some(r) if self.is_test() => r.with_file_name("listen"),
                _ => crate::core::sys::local_dir().join("listen"),
            };
            self.sfx.previews.insert(what.clone(), Preview::Loading(Task::spawn("Preparing", move |ctl| song_job(&dir, &cache, ctl))));
        }
        self.sfx.wanted = Some((what, from));
    }

    /// Plays `what` from `from` (0..1 of its length); with no `from`, a playing one stops.
    pub(super) fn sfx_play(&mut self, what: Heard, from: Option<f32>) {
        let Some(Preview::Ready(l)) = self.sfx.previews.get(&what) else { return };
        if from.is_none() && self.sfx.playing.as_ref() == Some(&what) {
            return self.sfx.stop();
        }
        let (project, frames) = (l.project.clone(), l.frames);
        self.player.pause();
        self.sfx.wanted = None;
        if self.sfx.loaded.as_ref() != Some(&what) {
            self.sfx.player.set_project(Some(project), &[]);
            self.sfx.loaded = Some(what.clone());
        }
        let pos = (from.unwrap_or(0.0).clamp(0.0, 1.0) as f64 * frames as f64) as u64;
        match self.sfx.player.start(PlayState { pos: pos.min(frames.saturating_sub(1)), to: frames, looping: None, playing: true }) {
            Ok(()) => self.sfx.playing = Some(what),
            Err(e) => {
                self.sfx.playing = None;
                self.set_status(e);
            }
        }
    }

    /// One Freesound result among the search results: a click on its wave listens from there, on its name plays or stops it,
    /// a drag takes it onto the song. `chosen`: Enter would add it.
    pub(super) fn sfx_row(&mut self, ui: &mut Ui, h: &Hit, chosen: bool) {
        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(vec2(w, ROW_H), Sense::click_and_drag());
        if !ui.is_rect_visible(rect) {
            return;
        }
        self.sfx_want(h);
        let what = Heard::Sound(h.id);
        let playing = self.sfx.playing.as_ref() == Some(&what);
        let p = ui.painter();
        if playing || chosen {
            p.rect_filled(rect, 0, SELECTED);
        } else if resp.hovered() {
            p.rect_filled(rect, 0, HOVER_WASH);
        }
        let dur = p.text(pos2(rect.right() - PAD, rect.top() + 9.0), Align2::RIGHT_TOP, fmt_time(h.secs, 1), egui::FontId::proportional(12.0), FAINT);
        let mut job = egui::text::LayoutJob::simple_singleline(h.name.clone(), semibold(13.0), TEXT);
        job.wrap = egui::text::TextWrapping::truncate_at_width((dur.left() - 8.0 - (rect.left() + PAD)).max(20.0));
        let name = p.layout_job(job);
        p.galley(rect.left_top() + vec2(PAD, 9.0), name, TEXT);
        let wave = Rect::from_min_size(rect.left_top() + vec2(PAD, 32.0), vec2(w - 2.0 * PAD, WAVE_H));
        #[cfg(test)]
        self.sfx.rows.push((h.id, rect, wave));
        let progress = playing.then(|| self.sfx.progress(&what).unwrap_or(0.0));
        draw_wave(ui.painter(), wave, self.sfx.previews.get(&what), progress);

        if resp.clicked() {
            match resp.interact_pointer_pos() {
                Some(pos) if wave.expand2(vec2(0.0, 4.0)).contains(pos) => self.sfx_play(what, Some((pos.x - wave.left()) / wave.width())),
                _ => self.sfx_play(what, None),
            }
        }
        // The release frame still shows the drop point: the song reads it on the next one (see `sfx_poll`).
        if resp.dragged() {
            let pos = ui.ctx().pointer_latest_pos();
            self.sfx.drag = Some(pos);
            if let Some(pos) = pos {
                let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("sfx-drag")));
                let g = painter.layout_no_wrap(h.name.clone(), egui::FontId::proportional(12.0), TEXT);
                let r = Rect::from_min_size(pos + vec2(12.0, 8.0), g.size() + vec2(14.0, 8.0));
                painter.rect(r, RADIUS, POPUP, Stroke::new(1.0, MUTED), egui::StrokeKind::Inside);
                painter.galley(r.min + vec2(7.0, 4.0), g, TEXT);
            }
        }
        if resp.drag_stopped() {
            self.sfx.dropped = ui.ctx().pointer_latest_pos().map(|p| (h.clone(), p));
            self.sfx.drag = self.sfx.dropped.as_ref().map(|d| Some(d.1));
        }
        if !resp.dragged() {
            resp.on_hover_text(tip(h));
        }
    }

    /// A result was released at `pos`: over a track (or the ruler, or under the tracks) of the song it goes there.
    fn sfx_dropped(&mut self, h: &Hit, pos: egui::Pos2) {
        match self.doc.as_ref() {
            Some(d) if !d.temp && d.wave.area.contains(pos) => self.sfx_add(h, self.audio_track(d.wave.drop_into), d.wave.playhead),
            Some(d) if d.temp && pos.x > super::songs_panel::WIDTH => self.sfx_add(h, None, 0),
            _ => {}
        }
    }

    /// `id` if that track takes a dropped sound (from the Library or from Explorer): not one that holds notes, nor one that is gone.
    pub(super) fn audio_track(&self, id: Option<u64>) -> Option<u64> {
        let p = self.doc.as_ref()?.ed.project();
        id.filter(|id| p.tracks.iter().any(|t| t.id == *id && t.blocks.iter().all(|b| b.notes().is_none())))
    }

    /// A row is on screen: its preview is fetched (a few at a time), unless the sound is too long.
    fn sfx_want(&mut self, h: &Hit) {
        let what = Heard::Sound(h.id);
        if self.sfx.previews.contains_key(&what) {
            return;
        }
        let loading = self.sfx.previews.values().filter(|p| matches!(p, Preview::Loading(_))).count();
        if h.secs > freesound::MAX_LISTEN_SECS {
            self.sfx.previews.insert(what, Preview::Skip);
        } else if loading < MAX_LOADS {
            let hit = h.clone();
            self.sfx.previews.insert(what, Preview::Loading(Task::spawn("Preview", move |ctl| preview_job(&hit, ctl))));
        }
    }
}

/// The block's name: the sound's name without its file extension.
fn sound_name(name: &str) -> String {
    let stem = name.rsplit_once('.').filter(|(_, e)| e.len() <= 4 && e.chars().all(|c| c.is_ascii_alphanumeric())).map_or(name, |(s, _)| s);
    stem.to_string()
}

/// The mini waveform in Micus' own colours: columns from the peaks, the played part lit, a line at the position.
fn draw_wave(p: &egui::Painter, r: Rect, preview: Option<&Preview>, progress: Option<f32>) {
    match preview {
        Some(Preview::Ready(l)) => {
            let n = l.peaks.len().max(1) as f32;
            let step = r.width() / n;
            for (i, v) in l.peaks.iter().enumerate() {
                let lit = progress.is_some_and(|f| (i as f32 + 0.5) / n <= f);
                let h = (v * r.height()).max(2.0);
                let x = r.left() + i as f32 * step;
                p.rect_filled(Rect::from_center_size(pos2(x + step / 2.0, r.center().y), vec2((step - 1.0).max(1.0), h)), 0, if lit { TEXT } else { WAVEFORM.gamma_multiply(0.5) });
            }
            if let Some(f) = progress {
                p.vline(r.left() + f.clamp(0.0, 1.0) * r.width(), r.y_range(), Stroke::new(1.5, TEXT));
            }
        }
        Some(Preview::Skip) => {
            p.hline(r.x_range(), r.center().y, Stroke::new(1.0, BORDER_STRONG));
        }
        _ => {
            p.rect_filled(Rect::from_center_size(r.center(), vec2(r.width(), 4.0)), 2, BORDER_STRONG);
        }
    }
}

#[cfg(test)]
mod cache_tests {
    #[test]
    fn the_oldest_renders_go_first_and_never_the_one_to_play() {
        let dir = std::env::temp_dir().join(format!("micus-listen-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |n: &str, age: u64| {
            let f = dir.join(n);
            std::fs::write(&f, [0u8; 10]).unwrap();
            let t = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
            std::fs::File::options().write(true).open(&f).unwrap().set_modified(t).unwrap();
            f
        };
        let (keep, old, new) = (file("keep", 300), file("old", 200), file("new", 100));
        super::trim_cache(&dir, 20, &keep);
        assert!(keep.is_file() && !old.is_file() && new.is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

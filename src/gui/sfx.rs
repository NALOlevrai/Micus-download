//! The Library, the body of the left panel: a Freesound search, a mini waveform and a listen for each result, and
//! adding one to the song (drag it onto a track, or onto the blank song). Everything slow (search, previews, the
//! download of the kept sound) runs in a `Task`; the UI only polls them.
//! A preview is fetched only for the rows on screen, kept decoded for the session, and played by a `Player`
//! of its own (same audio-thread rules as the song's).

use super::{player::{PlayState, Player}, theme::*, wave::fmt_time, App};
use crate::core::{
    decode,
    freesound::{self, Hit},
    model::Project,
    task::{Task, TaskCtl},
    Result,
};
use eframe::egui::{self, pos2, vec2, Align2, Key, Rect, Sense, Stroke, Ui};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Instant};

const ROW_H: f32 = 60.0;
/// The row of the search field.
const SEARCH_H: f32 = 44.0;
const WAVE_H: f32 = 22.0;
/// Previews fetched at the same time.
const MAX_LOADS: usize = 3;
/// Typing searches this long after the last key (Freesound is rate limited: no request per letter).
const TYPING_PAUSE: f64 = 0.75;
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

/// Where a kept sound goes once it is in the song's folder.
pub struct Add {
    /// The track it goes into (`None`: a new track) and the frame, as asked when the sound was picked.
    into: Option<u64>,
    at: u64,
    name: String,
}

pub struct Sfx {
    /// Ctrl+F: the search field takes the keyboard on the next frame.
    pub focus: bool,
    query: String,
    /// When the query last changed and has not been searched yet.
    typed: Option<f64>,
    hits: Vec<Hit>,
    searched: bool,
    search: Option<Task<Vec<Hit>>>,
    previews: HashMap<u64, Preview>,
    player: Player,
    /// The result whose audio the player holds, and the one it is playing.
    loaded: Option<u64>,
    playing: Option<u64>,
    /// The kept sound being downloaded into the song's folder.
    pub adding: Option<(Task<PathBuf>, Add, Instant)>,
    /// The result being dragged, and where the pointer is.
    drag: Option<Option<egui::Pos2>>,
    /// A result released this frame, and where.
    dropped: Option<(Hit, egui::Pos2)>,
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
        Sfx { focus: false, query: String::new(), typed: None, hits: Vec::new(), searched: false, search: None, previews: HashMap::new(), player, loaded: None, playing: None, adding: None, drag: None, dropped: None, warned: false, #[cfg(test)] searches: 0, #[cfg(test)] rows: Vec::new() }
    }

    /// Where a result is being dragged (the editor shows the drop point as it does for a file).
    pub fn drag_pos(&self) -> Option<egui::Pos2> {
        self.drag.flatten()
    }

    pub fn set_device(&mut self, device: Option<String>) {
        self.player.set_device(device);
    }

    /// Tests: results without a search.
    #[cfg(test)]
    pub fn set_results(&mut self, hits: Vec<Hit>) {
        self.hits = hits;
        self.searched = true;
    }

    #[cfg(test)]
    pub fn is_playing(&self) -> Option<u64> {
        self.playing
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
        match self.previews.get(&id) {
            Some(Preview::Ready(l)) => self.player.pos() as f32 / l.frames.max(1) as f32,
            _ => 0.0,
        }
    }

    /// Tests: its preview came, or it has none (too long to listen to).
    #[cfg(test)]
    pub fn settled(&self, id: u64) -> bool {
        self.ready(id) || matches!(self.previews.get(&id), Some(Preview::Skip))
    }

    #[cfg(test)]
    pub fn ready(&self, id: u64) -> bool {
        matches!(self.previews.get(&id), Some(Preview::Ready(_)))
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

/// What a row says on hover.
fn tip(h: &Hit) -> String {
    format!("{}\n{}\n{}", h.name, h.user, freesound::license_label(&h.license))
}

impl App {
    /// Ctrl+F: the Library's search field ready (the panel unfolded).
    pub(super) fn show_sounds(&mut self) {
        if self.songs_hidden() {
            self.show_songs();
        }
        self.sfx.focus = true;
    }

    fn sfx_search(&mut self) {
        let query = self.sfx.query.trim().to_string();
        let key = self.settings.freesound_key.trim().to_string();
        self.sfx.typed = None;
        // A newer search (or an emptied field) replaces the older one: its answer is never read.
        if let Some(old) = self.sfx.search.take() {
            old.cancel();
        }
        if query.is_empty() {
            self.sfx.hits.clear();
            self.sfx.searched = false;
            return;
        }
        if key.is_empty() {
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
        if let Some((h, pos)) = self.sfx.dropped.take() {
            self.sfx_dropped(&h, pos);
        }
        if let Some(r) = self.sfx.search.as_ref().and_then(Task::try_result) {
            self.sfx.search = None;
            match r {
                Ok(hits) => {
                    // shortcut: previews are kept for the session; past 60 of them only the new results keep theirs.
                    if self.sfx.previews.len() > 60 {
                        self.sfx.previews.retain(|id, _| hits.iter().any(|h| h.id == *id));
                    }
                    self.sfx.hits = hits;
                    self.sfx.searched = true;
                }
                Err(e) => self.sfx_fail(&e),
            }
        }
        let arrived: Vec<(u64, Result<Loaded>)> = self.sfx.previews.iter().filter_map(|(id, p)| match p {
            Preview::Loading(t) => t.try_result().map(|r| (*id, r)),
            _ => None,
        }).collect();
        for (id, r) in arrived {
            match r {
                Ok(l) => self.sfx.previews.insert(id, Preview::Ready(l)),
                Err(e) => {
                    self.sfx_fail(&e);
                    self.sfx.previews.insert(id, Preview::Skip)
                }
            };
        }
        if let Some((t, _, _)) = &self.sfx.adding
            && let Some(r) = t.try_result()
        {
            let (_, add, _) = self.sfx.adding.take().unwrap();
            match r {
                Ok(path) if self.has_sound() => self.insert_at(path, add.into, add.at, Some(add.name), true),
                Ok(path) => self.open_leveled(path),
                Err(e) => self.error("Can't add this sound", &e),
            }
        }
        if self.sfx.search.is_some() || self.sfx.adding.is_some() || self.sfx.previews.values().any(|p| matches!(p, Preview::Loading(_))) {
            self.ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    /// Puts a result in the song: its hq preview goes into the song's folder, then in as a block (one undo step).
    fn sfx_add(&mut self, h: &Hit, into: Option<u64>, at: u64) {
        let Some(dir) = self.session.clone() else { return self.set_status("Open a song first.") };
        if self.busy() || self.recording() {
            return self.set_status("Wait for the current task to finish.");
        }
        if self.doc.as_ref().is_some_and(|d| d.find.is_some()) {
            return self.set_status("Click Done first.");
        }
        if self.sfx.playing.take().is_some() {
            self.sfx.player.pause();
        }
        let hit = h.clone();
        let task = Task::spawn(format!("Adding {}", h.name), move |ctl| add_job(&hit, &dir, ctl));
        self.sfx.adding = Some((task, Add { into, at, name: sound_name(&h.name) }, Instant::now()));
    }

    /// Plays `id` from `from` (0..1 of its length), or stops it.
    pub(super) fn sfx_play(&mut self, id: u64, from: Option<f32>) {
        let Some(Preview::Ready(l)) = self.sfx.previews.get(&id) else { return };
        if from.is_none() && self.sfx.playing == Some(id) {
            self.sfx.player.pause();
            self.sfx.playing = None;
            return;
        }
        let (project, frames) = (l.project.clone(), l.frames);
        if self.sfx.loaded != Some(id) {
            self.sfx.player.set_project(Some(project), &[]);
            self.sfx.loaded = Some(id);
        }
        let pos = (from.unwrap_or(0.0).clamp(0.0, 1.0) as f64 * frames as f64) as u64;
        match self.sfx.player.start(PlayState { pos: pos.min(frames.saturating_sub(1)), to: frames, looping: None, playing: true }) {
            Ok(()) => self.sfx.playing = Some(id),
            Err(e) => {
                self.sfx.playing = None;
                self.set_status(e);
            }
        }
    }

    /// The Library under its title row (`top`: where the search row starts): the search field, then the results.
    pub(super) fn sfx_body(&mut self, ui: &mut Ui, full: Rect, top: f32) {
        self.sfx.drag = None;
        ui.painter().hline(full.x_range(), top + SEARCH_H - 0.5, Stroke::new(1.0, BORDER));
        let id = ui.make_persistent_id("sfx-query");
        let field = Rect::from_min_size(pos2(full.left() + PAD, top + (SEARCH_H - BUTTON_H) / 2.0), vec2(full.width() - 2.0 * PAD, BUTTON_H));
        let edit = text_field(ui, id, &mut self.sfx.query).hint_text("Search").desired_width(field.width()).min_size(field.size());
        let resp = ui.put(field, edit);
        if std::mem::take(&mut self.sfx.focus) {
            resp.request_focus();
        }
        if resp.changed() {
            self.sfx.typed = Some(ui.input(|i| i.time));
        }
        if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            self.sfx_search();
        } else if let Some(at) = self.sfx.typed {
            let left = at + TYPING_PAUSE - ui.input(|i| i.time);
            if left > 0.0 {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(left));
            } else {
                self.sfx_search();
            }
        }

        let list = Rect::from_min_max(pos2(full.left(), top + SEARCH_H), full.max);
        if self.sfx.hits.is_empty() {
            let text = if self.sfx.search.is_some() { "Searching…" } else if self.sfx.searched { "No result" } else { return };
            ui.painter().text(list.left_top() + vec2(PAD, 16.0), Align2::LEFT_TOP, text, egui::FontId::proportional(12.0), FAINT);
            return;
        }
        let hits = self.sfx.hits.clone();
        #[cfg(test)]
        self.sfx.rows.clear();
        let mut child = ui.new_child(egui::UiBuilder::new().id_salt("sfx-list").max_rect(list));
        child.set_clip_rect(list);
        let mut drag = None;
        let mut dropped: Option<(Hit, egui::Pos2)> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(&mut child, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for h in &hits {
                let w = ui.available_width();
                let (rect, resp) = ui.allocate_exact_size(vec2(w, ROW_H), Sense::click_and_drag());
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                self.sfx_want(h);
                let playing = self.sfx.playing == Some(h.id);
                let p = ui.painter();
                if playing {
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
                let progress = playing.then(|| match self.sfx.previews.get(&h.id) {
                    Some(Preview::Ready(l)) => self.sfx.player.pos() as f32 / l.frames.max(1) as f32,
                    _ => 0.0,
                });
                draw_wave(ui.painter(), wave, self.sfx.previews.get(&h.id), progress);

                if resp.clicked() {
                    match resp.interact_pointer_pos() {
                        Some(pos) if wave.expand2(vec2(0.0, 4.0)).contains(pos) => self.sfx_play(h.id, Some((pos.x - wave.left()) / wave.width())),
                        _ => self.sfx_play(h.id, None),
                    }
                }
                if resp.dragged() {
                    drag = Some((h.name.clone(), ui.ctx().pointer_latest_pos()));
                }
                if resp.drag_stopped() {
                    dropped = ui.ctx().pointer_latest_pos().map(|p| (h.clone(), p));
                }
                if !resp.dragged() {
                    resp.on_hover_text(tip(h));
                }
            }
        });
        // The release frame still shows the drop point: the song reads it on the next one (see `sfx_poll`).
        self.sfx.drag = drag.as_ref().map(|d| d.1).or(dropped.as_ref().map(|d| Some(d.1)));
        if let Some((name, Some(pos))) = drag {
            let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, ui.scope_id().with("sfx-drag")));
            let g = painter.layout_no_wrap(name, egui::FontId::proportional(12.0), TEXT);
            let r = Rect::from_min_size(pos + vec2(12.0, 8.0), g.size() + vec2(14.0, 8.0));
            painter.rect(r, RADIUS, POPUP, Stroke::new(1.0, MUTED), egui::StrokeKind::Inside);
            painter.galley(r.min + vec2(7.0, 4.0), g, TEXT);
        }
        self.sfx.dropped = dropped;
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
        if self.sfx.previews.contains_key(&h.id) {
            return;
        }
        let loading = self.sfx.previews.values().filter(|p| matches!(p, Preview::Loading(_))).count();
        if h.secs > freesound::MAX_LISTEN_SECS {
            self.sfx.previews.insert(h.id, Preview::Skip);
        } else if loading < MAX_LOADS {
            let hit = h.clone();
            self.sfx.previews.insert(h.id, Preview::Loading(Task::spawn("Preview", move |ctl| preview_job(&hit, ctl))));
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

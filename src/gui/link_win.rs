//! The link import window: "Reading link…", then title / uploader / length / thumbnail while the audio downloads
//! (progress and Cancel), then its waveform where a drag picks the part to import (the whole sound by default).
//! A failure offers "Update yt-dlp and retry".

use super::{friendly, main_button, modal, sound_panel::select_wave, theme::*};
use crate::core::{
    link::{self, LinkInfo},
    model::Source,
    session,
    task::Task,
    tools, Error,
};
use eframe::egui::{self, pos2, vec2, Align, FontId, Layout, Rect, RichText, Sense, Stroke};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        Arc, Mutex,
    },
    time::Duration,
};

#[derive(Default)]
struct Progress {
    /// Bytes per second while downloading.
    speed: AtomicU64,
    /// The metadata, once yt-dlp has read the page (before the audio is there).
    info: Mutex<Option<LinkInfo>>,
}

/// Height of the waveform where the part is picked.
const WAVE_H: f32 = 80.0;
/// Columns of the waveform kept (it is drawn stretched to the window).
const COLUMNS: usize = 400;

/// The downloaded audio with its waveform columns (min, max over all channels).
type Loaded = (LinkInfo, Source, Columns);
type Columns = Vec<(f32, f32)>;
/// RGBA thumbnail (width, height, pixels).
type Thumb = (u32, u32, Vec<u8>);

fn columns(s: &Source) -> Columns {
    let per = (s.len() as usize).div_ceil(COLUMNS).max(1);
    (0..COLUMNS.min(s.len() as usize).max(1))
        .map(|k| {
            let range = k * per..((k + 1) * per).min(s.len() as usize);
            s.data.iter().flat_map(|c| c.get(range.clone()).unwrap_or(&[]).iter().copied()).fold((0.0f32, 0.0f32), |(lo, hi), x| (lo.min(x), hi.max(x)))
        })
        .collect()
}

enum Stage {
    /// Reading the page, then downloading the audio (one yt-dlp call).
    Loading(Task<Loaded>),
    /// The audio is there: pick the part.
    Ready,
    /// Writing the picked part to the session.
    Saving(Task<Source>),
    Failed { msg: String, retry: bool },
}

pub struct LinkWin {
    url: String,
    tools: (PathBuf, PathBuf),
    /// Where the imported audio is written before it joins the project (`None` in dev modes).
    session: Option<PathBuf>,
    stage: Stage,
    info: Option<LinkInfo>,
    progress: Arc<Progress>,
    thumb: Option<egui::TextureHandle>,
    thumb_task: Option<Task<Option<Thumb>>>,
    /// The downloaded audio, its waveform and the picked part (0..1) once ready.
    audio: Option<(Arc<Source>, Columns)>,
    range: (f32, f32),
    /// Why the last Import could not write its part.
    not_saved: Option<String>,
}

pub enum Out {
    Open,
    Close,
    Imported(Box<Source>),
}

impl LinkWin {
    /// Starts reading `url` with (yt-dlp, ffmpeg).
    pub fn start(url: String, tools: (PathBuf, PathBuf), session: Option<PathBuf>) -> Self {
        let mut w = LinkWin { tools, session, ..LinkWin::start_idle(&url) };
        w.load(false);
        w
    }

    /// GUI test shots: a window in a given state, nothing running.
    #[cfg(test)]
    pub fn shot(url: &str, info: Option<LinkInfo>, stage: &str) -> Self {
        let mut w = LinkWin::start_idle(url);
        w.info = info;
        let forever = |label: &'static str, done: f32| {
            Task::spawn(label, move |ctl| {
                ctl.set_progress(done);
                loop {
                    ctl.check()?;
                    std::thread::sleep(Duration::from_millis(20));
                }
            })
        };
        match stage {
            "reading" => w.stage = Stage::Loading(forever("Reading link", 0.0)),
            "downloading" => {
                w.progress.speed.store(2_400_000, Relaxed);
                w.stage = Stage::Loading(forever("Downloading", 0.38));
            }
            "ready" | "picked" => {
                // A sound with a few phrases: a 30 s file at 8 kHz, the middle part picked.
                let data = vec![(0..240_000u32).map(|i| ((i as f32 * 0.05).sin() * (((i / 20_000) % 3) as f32 * 0.3 + 0.1) * ((i as f32 * 0.0007).sin().abs())).clamp(-1.0, 1.0)).collect::<Vec<f32>>()];
                let info = crate::core::model::SourceInfo { name: "link".into(), path: None, codec: "link".into(), lossless: false, bitrate_kbps: None, bit_depth: None };
                let s = Source::new(8000, data, info);
                let cols = columns(&s);
                w.audio = Some((Arc::new(s), cols));
                if stage == "picked" {
                    w.range = (0.25, 0.7);
                }
            }
            "error" => w.stage = Stage::Failed { msg: "This video is private.".into(), retry: true },
            _ => {}
        }
        w
    }

    fn start_idle(url: &str) -> Self {
        LinkWin {
            url: url.into(),
            tools: Default::default(),
            session: None,
            stage: Stage::Ready,
            info: None,
            progress: Arc::default(),
            thumb: None,
            thumb_task: None,
            audio: None,
            range: (0.0, 1.0),
            not_saved: None,
        }
    }

    /// Dev drive: the link as read, and whether its thumbnail came.
    #[cfg(feature = "dev")]
    pub fn ready_info(&self) -> Option<(&LinkInfo, bool)> {
        matches!(self.stage, Stage::Ready).then_some(())?;
        self.audio.as_ref()?;
        Some((self.info.as_ref()?, self.thumb.is_some()))
    }

    /// Dev drive: picks the part from `a` to `b` seconds.
    #[cfg(feature = "dev")]
    pub fn pick_secs(&mut self, a: f32, b: f32) {
        if let Some((s, _)) = &self.audio {
            let total = s.len() as f32 / s.rate as f32;
            self.range = ((a / total).clamp(0.0, 1.0), (b / total).clamp(0.0, 1.0));
        }
    }

    #[cfg(feature = "dev")]
    pub fn failed(&self) -> Option<&str> {
        if let Stage::Failed { msg, .. } = &self.stage { Some(msg) } else { None }
    }

    /// Reads the page and downloads the whole audio in one yt-dlp call.
    fn load(&mut self, update_first: bool) {
        let (url, (ytdlp, ffmpeg)) = (self.url.clone(), self.tools.clone());
        // A new one: a retry must not show the title and the speed of the try before.
        self.progress = Arc::default();
        let progress = self.progress.clone();
        self.info = None;
        self.stage = Stage::Loading(Task::spawn("Downloading", move |ctl| {
            if update_first {
                update(ctl)?;
            }
            let (info, src) = link::fetch(&url, None, &ytdlp, &ffmpeg, &progress.speed, ctl, |i| *progress.info.lock().unwrap() = Some(i.clone()))?;
            let cols = columns(&src);
            Ok((info, src, cols))
        }));
    }

    /// Writes the picked part to the session; it joins the project when done.
    /// shortcut: the part is copied out of the downloaded audio (twice the RAM for a whole long video), upgrade if hour-long imports run out of memory.
    pub fn import(&mut self) {
        let Some((src, _)) = self.audio.clone() else { return };
        self.not_saved = None;
        let (range, session) = (self.range, self.session.clone());
        self.stage = Stage::Saving(Task::spawn("Saving", move |ctl| {
            let n = src.len() as usize;
            let a = ((range.0 as f64 * n as f64).round() as usize).min(n.saturating_sub(1));
            let b = ((range.1 as f64 * n as f64).round() as usize).clamp(a + 1, n.max(1));
            let data = src.data.iter().map(|c| c[a..b].to_vec()).collect();
            let s = Source::new(src.rate, data, src.info.clone());
            // Written now so opening it as a new project does not write it on the UI thread.
            if let Some(d) = &session {
                session::persist_source(&s, d, ctl)?;
            }
            Ok(s)
        }));
    }

    fn cancel(&self) {
        match &self.stage {
            Stage::Loading(t) => t.cancel(),
            Stage::Saving(t) => t.cancel(),
            _ => {}
        }
        if let Some(t) = &self.thumb_task {
            t.cancel();
        }
    }

    fn poll(&mut self, ctx: &egui::Context) -> Option<Source> {
        if self.info.is_none()
            && let Some(i) = self.progress.info.lock().unwrap().clone()
        {
            // The thumbnail comes while the audio downloads.
            if let Some(t) = i.thumbnail.clone() {
                let ffmpeg = self.tools.1.clone();
                self.thumb_task = Some(Task::spawn("Thumbnail", move |ctl| Ok(link::thumbnail(&t, &ffmpeg, ctl))));
            }
            self.info = Some(i);
        }
        if let Some(r) = self.thumb_task.as_ref().and_then(|t| t.try_result()) {
            self.thumb_task = None;
            if let Ok(Some((w, h, px))) = r {
                let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &px);
                self.thumb = Some(ctx.load_texture("link_thumb", img, egui::TextureOptions::LINEAR));
            }
        }
        match &self.stage {
            Stage::Loading(t) => match t.try_result()? {
                Ok((info, src, cols)) => {
                    self.info = Some(info);
                    self.audio = Some((Arc::new(src), cols));
                    self.range = (0.0, 1.0);
                    self.stage = Stage::Ready;
                    // yt-dlp's daily self-update runs now, after the import was served; it goes on if the window closes.
                    drop(Task::spawn("Updating yt-dlp", tools::update_if_due));
                }
                Err(e) => self.stage = Stage::Failed { msg: friendly(&e), retry: true },
            },
            Stage::Saving(t) => match t.try_result()? {
                Ok(s) => return Some(s),
                Err(Error::Cancelled) => self.stage = Stage::Ready,
                // The audio is still here: Import can be clicked again.
                Err(e) => (self.stage, self.not_saved) = (Stage::Ready, Some(friendly(&e))),
            },
            _ => {}
        }
        None
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Out {
        if let Some(s) = self.poll(ctx) {
            return Out::Imported(Box::new(s));
        }
        if matches!(self.stage, Stage::Loading(_) | Stage::Saving(_)) || self.thumb_task.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let mut action = None;
        let (_, close) = modal(ctx, "link", "Import from link", 540.0, |ui| {
            ui.label(RichText::new(short_url(&self.url)).size(12.0).color(FAINT));
            ui.add_space(12.0);
            action = match &self.stage {
                Stage::Loading(_) if self.info.is_none() => reading(ui),
                Stage::Loading(task) => {
                    self.header(ui);
                    ui.add_space(14.0);
                    let done = task.progress();
                    let what = if done >= 0.9 { "Decoding" } else { "Downloading" };
                    bar(ui, what, done, (done < 0.9).then(|| self.progress.speed.load(Relaxed)));
                    footer(ui, |ui| ui.button("Cancel").clicked().then_some(Act::Close))
                }
                Stage::Ready => self.ready(ui),
                Stage::Saving(task) => {
                    self.header(ui);
                    ui.add_space(14.0);
                    bar(ui, "Saving", task.progress(), None);
                    footer(ui, |ui| ui.button("Cancel").clicked().then_some(Act::Close))
                }
                Stage::Failed { msg, retry } => failed(ui, msg, *retry),
            };
        });
        match action {
            Some(Act::Import) => self.import(),
            Some(Act::Retry) => self.load(true),
            Some(Act::Close) => {
                self.cancel();
                return Out::Close;
            }
            None if close => {
                self.cancel();
                return Out::Close;
            }
            None => {}
        }
        Out::Open
    }

    /// Thumbnail with the length on it, title and uploader.
    fn header(&self, ui: &mut egui::Ui) {
        let Some(info) = &self.info else { return };
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            let (rect, _) = ui.allocate_exact_size(vec2(176.0, 99.0), Sense::hover());
            let p = ui.painter();
            match &self.thumb {
                Some(t) => {
                    p.add(egui::epaint::RectShape::filled(rect, RADIUS, egui::Color32::WHITE).with_texture(t.id(), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))));
                }
                None => {
                    p.rect_filled(rect, RADIUS, BUTTON_HOVER);
                }
            }
            if let Some(d) = info.duration {
                let text = link::fmt_secs(d);
                let galley = p.layout_no_wrap(text, FontId::proportional(11.0), TEXT);
                let badge = Rect::from_min_size(rect.right_bottom() - galley.size() - vec2(12.0, 8.0), galley.size() + vec2(8.0, 4.0));
                p.rect_filled(badge, 2, BADGE);
                p.galley(badge.min + vec2(4.0, 2.0), galley, TEXT);
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.add(egui::Label::new(RichText::new(&info.title).font(semibold(13.0)).color(TEXT)).wrap());
                if !info.uploader.is_empty() {
                    ui.label(RichText::new(&info.uploader).size(12.0).color(MUTED));
                }
            });
        });
    }

    fn ready(&mut self, ui: &mut egui::Ui) -> Option<Act> {
        self.header(ui);
        ui.add_space(14.0);
        if let Some((src, cols)) = &self.audio {
            let (outer, _) = ui.allocate_exact_size(vec2(ui.available_width(), WAVE_H + 24.0), Sense::hover());
            let r = Rect::from_min_size(outer.min + vec2(0.0, 2.0), vec2(outer.width(), WAVE_H));
            ui.painter().rect_filled(r, RADIUS, CANVAS);
            if let Some((range, _)) = select_wave(ui, r, cols, self.range, src.len() as f32 / src.rate.max(1) as f32, "link-wave") {
                self.range = range;
            }
        }
        if let Some(m) = &self.not_saved {
            ui.add_space(8.0);
            ui.add(egui::Label::new(RichText::new(m).size(12.0).color(CLIP)).wrap());
        }
        footer(ui, |ui| {
            if main_button(ui, "Import") {
                Some(Act::Import)
            } else {
                ui.button("Cancel").clicked().then_some(Act::Close)
            }
        })
    }
}

fn reading(ui: &mut egui::Ui) -> Option<Act> {
    ui.add_space(14.0);
    ui.vertical_centered(|ui| {
        // The spinner draws only its arc: a ring under it, as in the mockup.
        let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
        ui.painter().circle_stroke(r.center(), 9.0, Stroke::new(3.0, BUTTON_HOVER));
        ui.put(r, egui::Spinner::new().size(22.0).color(TEXT));
        ui.add_space(8.0);
        ui.label(RichText::new("Reading link…").size(13.0).color(TEXT));
    });
    ui.add_space(14.0);
    footer(ui, |ui| ui.button("Cancel").clicked().then_some(Act::Close))
}

/// A labelled progress bar with its percent, and the speed when there is one.
fn bar(ui: &mut egui::Ui, what: &str, done: f32, speed: Option<u64>) {
    ui.label(RichText::new(what).size(13.0).color(TEXT));
    ui.add_space(4.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
    ui.painter().rect_filled(rect, 3, BUTTON);
    ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(rect.width() * done, rect.height())), 3, TEXT);
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{:.0} %", done * 100.0)).size(12.0).color(MUTED));
        if let Some(s) = speed.filter(|s| *s > 0) {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(RichText::new(fmt_speed(s)).size(12.0).color(MUTED)));
        }
    });
}

#[derive(Clone, Copy)]
enum Act {
    Import,
    Retry,
    Close,
}

fn failed(ui: &mut egui::Ui, msg: &str, retry: bool) -> Option<Act> {
    fault(ui, msg, "");
    footer(ui, |ui| {
        if retry && main_button(ui, "Update yt-dlp and retry") {
            Some(Act::Retry)
        } else {
            ui.button("Close").clicked().then_some(Act::Close)
        }
    })
}

/// A line across the window, then buttons on the right (primary first in `add`, so it ends up last).
fn footer(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> Option<Act>) -> Option<Act> {
    ui.add_space(14.0);
    let r = ui.max_rect();
    let y = ui.cursor().top();
    ui.painter().hline((r.left() - 16.0)..=(r.right() + 16.0), y, Stroke::new(1.0, BORDER));
    ui.add_space(14.0);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        add(ui)
    })
    .inner
}

/// The forced `yt-dlp -U` of "Update yt-dlp and retry"; a failed update still retries.
fn update(ctl: &crate::core::task::TaskCtl) -> crate::core::Result<()> {
    match tools::update_ytdlp(ctl) {
        Err(Error::Cancelled) => Err(Error::Cancelled),
        _ => Ok(()),
    }
}

fn short_url(url: &str) -> String {
    if url.chars().count() > 64 { format!("{}…", url.chars().take(63).collect::<String>()) } else { url.to_string() }
}

/// "2.4 MB/s", "850 kB/s".
fn fmt_speed(bytes: u64) -> String {
    if bytes >= 1_000_000 { format!("{:.1} MB/s", bytes as f64 / 1e6) } else { format!("{} kB/s", (bytes / 1000).max(1)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_takes_only_the_picked_part_and_everything_by_default() {
        let mut w = LinkWin::shot("https://example.org/v", None, "picked");
        w.import();
        let Stage::Saving(t) = std::mem::replace(&mut w.stage, Stage::Ready) else { panic!("saving") };
        let part = t.wait().unwrap();
        assert!(part.len().abs_diff(108_000) <= 1 && part.rate == 8000, "0.25..0.7 of 30 s is 13.5 s, got {} frames", part.len());
        let mut w = LinkWin::shot("https://example.org/v", None, "ready");
        assert_eq!(w.range, (0.0, 1.0));
        w.import();
        let Stage::Saving(t) = std::mem::replace(&mut w.stage, Stage::Ready) else { panic!("saving") };
        assert_eq!(t.wait().unwrap().len(), 240_000);
    }
}

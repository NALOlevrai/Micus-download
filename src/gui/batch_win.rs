//! The batch window: files or folders, ticked steps with their values (the GUI tools' values,
//! remembered), output folder and format, then one file at a time on the task runner with
//! per-file progress and Cancel, and a summary of what was done and what failed and why.

use super::{bubble::fit, file_name, friendly, main_button, modal, theme::*, wave::fmt_time};
use crate::core::{
    batch::{self, Batch, FileState, Plan, Step},
    decode,
    encode::ENCODERS,
    settings::Settings,
    sys,
    task::Task,
    Error, Result,
};
use eframe::egui::{self, vec2, Align, Frame, Layout, RichText, ScrollArea, Sense, Stroke, Ui};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const ROW_H: f32 = 35.0;
const STEP_H: f32 = 32.0;
const STEPS_W: f32 = 330.0;
/// A file's length, and the gap to its state.
const LEN_W: f32 = 56.0;
const LEN_GAP: f32 = 14.0;

pub struct BatchWin {
    files: Vec<PathBuf>,
    /// Length of each file in seconds, once probed (`None`: unknown).
    lengths: Vec<Option<f64>>,
    probe: Option<Task<Vec<Option<f64>>>>,
    folder: String,
    run: Option<Run>,
    /// Videos without ffmpeg: the tools prompt was shown once; the next Run goes ahead anyway.
    pub asked_tools: bool,
    /// Why Run could not start (bad folder).
    msg: Option<String>,
}

struct Run {
    task: Option<Task<()>>,
    states: Arc<Mutex<Vec<FileState>>>,
    out_dir: PathBuf,
    ffmpeg_missing: bool,
}

pub enum Out {
    Open,
    Close,
    /// Settings changed (steps, values, folder or format): save them.
    Changed,
    /// Run pressed with videos and no ffmpeg: offer the download first.
    NeedsFfmpeg,
}

impl BatchWin {
    pub fn new(paths: &[PathBuf], settings: &Settings) -> Self {
        let folder = settings.batch.folder.clone().unwrap_or_else(sys::music_dir).display().to_string();
        let mut w = BatchWin { files: Vec::new(), lengths: Vec::new(), probe: None, folder, run: None, asked_tools: false, msg: None };
        w.add(paths);
        w
    }

    /// Tests: see `Task::hold`.
    #[cfg(test)]
    pub fn hold(&self, progress: f32) -> bool {
        self.run.as_ref().and_then(|r| r.task.as_ref()).is_some_and(|t| t.hold(progress))
    }

    pub fn running(&self) -> bool {
        self.run.as_ref().is_some_and(|r| r.task.is_some())
    }

    /// Cancels a running batch and waits until `deadline` for it to end (it removes its temp file).
    pub fn stop(&mut self, deadline: Instant) {
        let Some(run) = &mut self.run else { return };
        let Some(t) = &run.task else { return };
        t.cancel();
        while Instant::now() < deadline {
            if t.try_result().is_some() {
                run.task = None;
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Adds files (folders: the sound and video files directly inside). Clears a finished run.
    pub fn add(&mut self, paths: &[PathBuf]) {
        if self.running() {
            return;
        }
        self.run = None;
        let mut all = self.files.clone();
        all.extend_from_slice(paths);
        self.files = batch::list_inputs(&all);
        self.reprobe();
    }

    fn reprobe(&mut self) {
        let files = self.files.clone();
        self.lengths = vec![None; files.len()];
        self.probe = Some(Task::spawn("Reading lengths", move |_| Ok(files.iter().map(|f| decode::probe_duration(f)).collect())));
    }

    /// Starts the run with the current settings.
    pub fn start(&mut self, settings: &Settings, ffmpeg: Option<PathBuf>) -> Result<()> {
        let plan = plan(settings)?;
        let out_dir = PathBuf::from(self.folder.trim());
        if out_dir.as_os_str().is_empty() || out_dir.is_relative() {
            return Err(Error::Msg("Choose a full folder path to save to.".into()));
        }
        self.msg = None;
        let states = Arc::new(Mutex::new(vec![FileState::Waiting; self.files.len()]));
        let format = settings.batch.format.as_deref().and_then(crate::core::encode::find).map(|e| e.key());
        let ffmpeg_missing = ffmpeg.is_none();
        let job = Batch { inputs: self.files.clone(), out_dir: out_dir.clone(), format, plan, ffmpeg };
        let st = states.clone();
        let task = Task::spawn("Batch", move |ctl| job.run(&st, ctl));
        self.run = Some(Run { task: Some(task), states, out_dir, ffmpeg_missing });
        Ok(())
    }

    /// GUI test shots: a run frozen in these states (the running file at `progress`).
    #[cfg(test)]
    pub fn shot(paths: &[PathBuf], lengths: Vec<Option<f64>>, states: Option<Vec<FileState>>, progress: f32, settings: &Settings) -> Self {
        let mut w = BatchWin { files: paths.to_vec(), lengths, probe: None, folder: String::new(), run: None, asked_tools: false, msg: None };
        w.folder = settings.batch.folder.clone().unwrap_or_else(sys::music_dir).display().to_string();
        if let Some(states) = states {
            let running = states.contains(&FileState::Running);
            let task = running.then(|| {
                Task::spawn("Batch", move |ctl| {
                    ctl.set_progress(progress);
                    while !ctl.is_cancelled() {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Ok(())
                })
            });
            w.run = Some(Run { task, states: Arc::new(Mutex::new(states)), out_dir: PathBuf::new(), ffmpeg_missing: false });
        }
        w
    }

    /// Dev drive: the file states of the last run.
    pub fn states(&self) -> Option<Vec<FileState>> {
        Some(self.run.as_ref()?.states.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    pub fn wants_ffmpeg(&self) -> bool {
        self.files.iter().any(|f| decode::wants_ffmpeg(f))
    }

    pub fn show(&mut self, ctx: &egui::Context, settings: &mut Settings, ffmpeg: Option<PathBuf>, frame: &eframe::Frame) -> Out {
        if let Some(r) = self.probe.as_ref().and_then(Task::try_result) {
            self.probe = None;
            self.lengths = r.unwrap_or_default();
        }
        if let Some(run) = &mut self.run
            && let Some(r) = run.task.as_ref().and_then(Task::try_result)
        {
            run.task = None;
            if let Err(e) = r {
                // The output folder could not be made: every file failed for that reason.
                let msg = friendly(&e);
                for s in run.states.lock().unwrap_or_else(|e| e.into_inner()).iter_mut() {
                    *s = FileState::Failed(msg.clone());
                }
            }
        }
        let running = self.running();
        if running || self.probe.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let screen = ctx.content_rect().size();
        let width = (screen.x - 48.0).clamp(560.0, 960.0);
        let height = (screen.y - 48.0).clamp(300.0, 640.0) - 120.0;
        let mut out = Out::Open;
        let (_, close) = modal(ctx, "batch", "Batch", width, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 20.0;
                let files_w = ui.available_width() - STEPS_W - 20.0;
                ui.allocate_ui_with_layout(vec2(files_w, height), Layout::top_down(Align::Min), |ui| self.files_panel(ui, height, frame));
                ui.allocate_ui_with_layout(vec2(STEPS_W, height), Layout::top_down(Align::Min), |ui| {
                    ui.add_enabled_ui(!running, |ui| {
                        if steps_panel(ui, settings) {
                            out = Out::Changed;
                        }
                    });
                });
            });
            if let Some(o) = self.footer(ui, settings, ffmpeg, frame) {
                out = o;
            }
        });
        if close && !running && !matches!(out, Out::NeedsFfmpeg) {
            return Out::Close;
        }
        out
    }

    fn files_panel(&mut self, ui: &mut Ui, height: f32, frame: &eframe::Frame) {
        let running = self.running();
        ui.horizontal(|ui| {
            ui.set_min_height(BUTTON_H);
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(RichText::new("Files").font(semibold(13.0)).color(TEXT));
            if !self.files.is_empty() {
                ui.label(RichText::new(self.files.len().to_string()).size(12.0).color(FAINT));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(!running, |ui| {
                    if ui.button("Add folder…").clicked()
                        && let Some(d) = rfd::FileDialog::new().set_parent(frame).pick_folder()
                    {
                        self.add(&[d]);
                    }
                    if ui.button("Add files…").clicked()
                        && let Some(f) = rfd::FileDialog::new()
                            .add_filter("Sound and video", &decode::sound_and_video())
                            .set_parent(frame)
                            .pick_files()
                    {
                        self.add(&f);
                    }
                });
            });
        });
        ui.add_space(10.0);
        let states = self.states();
        let progress = self.run.as_ref().and_then(|r| r.task.as_ref()).map_or(0.0, Task::progress);
        let ffmpeg_missing = self.run.as_ref().is_some_and(|r| r.ffmpeg_missing);
        let mut remove = None;
        Frame::NONE.fill(CANVAS).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_height(height - BUTTON_H - 12.0);
            if self.files.is_empty() {
                ui.centered_and_justified(|ui| ui.label(RichText::new("Drop sounds or a folder here").size(13.0).color(FAINT)));
                return;
            }
            ScrollArea::vertical().id_salt("batch-files").auto_shrink(false).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (i, f) in self.files.iter().enumerate() {
                    let state = states.as_ref().map(|s| &s[i]);
                    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::hover());
                    if state == Some(&FileState::Running) {
                        ui.painter().rect_filled(rect, 0, POPUP);
                    }
                    if i + 1 < self.files.len() || self.files.len() < 12 {
                        ui.painter().hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, BORDER));
                    }
                    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(10.0, 0.0))).layout(Layout::left_to_right(Align::Center)));
                    row.spacing_mut().item_spacing.x = 0.0; // the widths below are the whole row
                    // Before a run it only holds Remove.
                    let status_w = if state.is_none() { 66.0 } else if rect.width() < 420.0 { 120.0 } else { 190.0 };
                    let name_w = (row.available_width() - status_w - LEN_W - LEN_GAP).max(40.0);
                    row.allocate_ui_with_layout(vec2(name_w, ROW_H), Layout::left_to_right(Align::Center), |ui| {
                        ui.set_width(name_w);
                        ui.label(RichText::new(short_name(ui, &file_name(f), name_w)).size(13.0).color(TEXT)).on_hover_text(f.display().to_string());
                    });
                    let len = self.lengths.get(i).copied().flatten().map(|s| fmt_time(s, 0)).unwrap_or_default();
                    row.allocate_ui_with_layout(vec2(LEN_W, ROW_H), Layout::right_to_left(Align::Center), |ui| ui.label(RichText::new(len).size(12.0).color(MUTED)));
                    row.add_space(LEN_GAP);
                    row.allocate_ui_with_layout(vec2(status_w, ROW_H), Layout::left_to_right(Align::Center), |ui| match state {
                        None => {
                            if !running && resp.hovered() && ui.add(egui::Button::new(RichText::new("Remove").size(12.0).color(MUTED)).frame_when_inactive(false)).clicked() {
                                remove = Some(i);
                            }
                        }
                        Some(FileState::Waiting) => _ = ui.label(RichText::new("Waiting").size(12.0).color(FAINT)),
                        Some(FileState::Running) => progress_bar(ui, progress),
                        Some(FileState::Done(out)) => _ = ui.label(RichText::new("Done").size(12.0).color(TEXT_QUIET)).on_hover_text(out.display().to_string()),
                        Some(FileState::Skipped) => _ = ui.label(RichText::new("Cancelled").size(12.0).color(FAINT)),
                        Some(FileState::Failed(e)) => {
                            let why = reason(e, f, ffmpeg_missing);
                            ui.add(egui::Label::new(RichText::new(format!("Failed: {why}")).size(12.0).color(CLIP)).truncate()).on_hover_text(friendly(&Error::Msg(e.clone())));
                        }
                    });
                }
            });
        });
        if let Some(i) = remove {
            self.files.remove(i);
            // Lengths still being read would come back for the old list: read them again.
            if self.probe.is_some() {
                self.reprobe();
            } else if i < self.lengths.len() {
                self.lengths.remove(i);
            }
        }
    }

    fn footer(&mut self, ui: &mut Ui, settings: &mut Settings, ffmpeg: Option<PathBuf>, frame: &eframe::Frame) -> Option<Out> {
        let running = self.running();
        ui.add_space(16.0);
        let r = ui.max_rect();
        ui.painter().hline((r.left() - 16.0)..=(r.right() + 16.0), ui.cursor().top(), Stroke::new(1.0, BORDER));
        ui.add_space(14.0);
        let mut out = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            // Once a run has started they no longer matter: the result takes their place.
            if self.run.is_none() {
                ui.label(RichText::new("Save to").color(MUTED));
                // The folder's field gives way in a narrow window (the rest of the row takes 400 px).
                let w = (ui.available_width() - 400.0).clamp(120.0, 280.0);
                let id = ui.make_persistent_id("batch-folder");
                let field = ui.add(text_field(ui, id, &mut self.folder).desired_width(w).min_size(vec2(0.0, BUTTON_H)));
                if field.changed() {
                    settings.batch.folder = Some(PathBuf::from(self.folder.trim()));
                    out = Some(Out::Changed);
                }
                if ui.button("Browse…").clicked()
                    && let Some(d) = rfd::FileDialog::new().set_directory(&self.folder).set_parent(frame).pick_folder()
                {
                    self.folder = d.display().to_string();
                    settings.batch.folder = Some(d);
                    out = Some(Out::Changed);
                }
                ui.add_space(10.0);
                ui.label(RichText::new("Format").color(MUTED));
                let name = |k: Option<&str>| k.and_then(crate::core::encode::find).map_or("Same as input", |e| e.name());
                egui::ComboBox::from_id_salt("batch_format").icon(combo_arrow).width(130.0).selected_text(name(settings.batch.format.as_deref())).show_ui(ui, |ui| {
                    for key in std::iter::once(None).chain(ENCODERS.iter().map(|e| Some(e.key()))) {
                        if ui.selectable_label(settings.batch.format.as_deref() == key, name(key)).clicked() {
                            settings.batch.format = key.map(String::from);
                            out = Some(Out::Changed);
                        }
                    }
                });
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let states = self.states();
                let count = |f: fn(&FileState) -> bool| states.as_ref().map_or(0, |s| s.iter().filter(|x| f(x)).count());
                if running {
                    if ui.button("Cancel").clicked()
                        && let Some(t) = self.run.as_ref().and_then(|r| r.task.as_ref())
                    {
                        t.cancel();
                    }
                    let at = states.as_ref().and_then(|s| s.iter().position(|x| *x == FileState::Running)).map_or(0, |i| i + 1);
                    ui.label(RichText::new(format!("File {at} of {}", self.files.len())).size(12.0).color(MUTED));
                } else if let Some(run) = &self.run {
                    if ui.button("Close").clicked() {
                        out = Some(Out::Close);
                    }
                    if ui.button("Open folder").clicked() {
                        let _ = std::process::Command::new("explorer.exe").arg(&run.out_dir).spawn();
                    }
                    let (done, failed, skipped) = (count(|s| matches!(s, FileState::Done(_))), count(|s| matches!(s, FileState::Failed(_))), count(|s| *s == FileState::Skipped));
                    let mut parts = vec![format!("{done} done")];
                    if failed > 0 {
                        parts.push(format!("{failed} failed"));
                    }
                    if skipped > 0 {
                        parts.push(format!("{skipped} cancelled"));
                    }
                    ui.label(RichText::new(parts.join(", ")).size(12.0).color(if failed > 0 { CLIP } else { MUTED }));
                } else if ui.add_enabled_ui(!self.files.is_empty(), |ui| main_button(ui, "Run")).inner {
                    if ffmpeg.is_none() && !self.asked_tools && self.wants_ffmpeg() {
                        self.asked_tools = true;
                        out = Some(Out::NeedsFfmpeg);
                    } else if let Err(e) = self.start(settings, ffmpeg.clone()) {
                        self.msg = Some(friendly(&e));
                    }
                }
                if !running && self.run.is_none()
                    && let Some(m) = &self.msg
                {
                    ui.label(RichText::new(m).size(12.0).color(CLIP));
                }
            });
        });
        out
    }
}

/// The plan the ticked steps make, with their current values.
fn plan(s: &Settings) -> Result<Plan> {
    let on = |k: &str| s.batch.steps.iter().any(|x| x == k);
    let steps = batch::all_steps().into_iter().filter(|st| st.in_batch_window() && on(st.key())).map(|st| (st, values(s, st))).collect();
    let trim = |k: &str, v: f32| if on(k) { v as f64 } else { 0.0 };
    Plan::new(trim("trim-start", s.batch.trim_start), trim("trim-end", s.batch.trim_end), steps)
}

/// A step's values: the ones its GUI tool last used (effect dialog, Find clicks, Find silences).
fn values(s: &Settings, step: Step) -> Vec<f32> {
    match step {
        Step::Effect(e) => s.effect_values.get(e.key()).filter(|v| v.len() == e.params().len()).cloned().unwrap_or_else(|| crate::core::effects::defaults(e)),
        Step::RepairClicks => vec![s.click_sensitivity],
        Step::CutSilences => vec![s.silence.threshold_db, s.silence.min_secs, if s.silence.keep_pause { s.silence.pause_secs } else { 0.0 }],
    }
}

fn store(s: &mut Settings, step: Step, v: &[f32]) {
    match step {
        Step::Effect(e) => _ = s.effect_values.insert(e.key().to_string(), v.to_vec()),
        Step::RepairClicks => s.click_sensitivity = v[0],
        Step::CutSilences => {
            (s.silence.threshold_db, s.silence.min_secs) = (v[0], v[1]);
            s.silence.keep_pause = v[2] > 0.0;
            if v[2] > 0.0 {
                s.silence.pause_secs = v[2];
            }
        }
    }
}

/// The ticks and value boxes. True when something changed.
fn steps_panel(ui: &mut Ui, s: &mut Settings) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.set_min_height(BUTTON_H);
        ui.label(RichText::new("Steps").font(semibold(13.0)).color(TEXT));
    });
    ui.add_space(4.0);
    ScrollArea::vertical().id_salt("batch-steps").auto_shrink([false, true]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (key, name) in [("trim-start", "Trim start"), ("trim-end", "Trim end")] {
            step_row(ui, |ui| {
                changed |= tick(ui, s, key, name);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let v = if key == "trim-start" { &mut s.batch.trim_start } else { &mut s.batch.trim_end };
                    changed |= value(ui, v, 0.0..=3600.0, 0.1, 1, " s").changed();
                });
            });
        }
        for step in batch::all_steps().into_iter().filter(|st| st.in_batch_window()) {
            let mut v = values(s, step);
            let mut edited = false;
            step_row(ui, |ui| {
                changed |= tick(ui, s, step.key(), step.name());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    // Right to left: last parameter first.
                    for (p, x) in step.params().iter().zip(v.iter_mut()).rev() {
                        edited |= param_value(ui, p, x, if p.key == "keep-pause" { "keep " } else { "" });
                    }
                });
            });
            if edited {
                store(s, step, &v);
                changed = true;
            }
        }
    });
    changed
}

/// A step's checkbox; true when toggled.
fn tick(ui: &mut Ui, s: &mut Settings, key: &str, name: &str) -> bool {
    let before = s.batch.steps.iter().any(|x| x == key);
    let mut on = before;
    ui.spacing_mut().item_spacing.x = 10.0;
    checkbox(ui, &mut on, name);
    if on != before {
        s.batch.steps.retain(|x| x != key);
        if on {
            s.batch.steps.push(key.to_string());
        }
    }
    on != before
}

fn step_row(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(vec2(ui.available_width(), STEP_H), Layout::left_to_right(Align::Center), add);
}

fn progress_bar(ui: &mut Ui, p: f32) {
    // Shorter in a narrow window: the % beside it stays in the row.
    let w = (ui.available_width() - 60.0).clamp(40.0, 96.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 6.0), Sense::hover());
    ui.painter().rect_filled(rect, 3, BUTTON_HOVER);
    let mut fill = rect;
    fill.set_width(rect.width() * p.clamp(0.0, 1.0));
    ui.painter().rect_filled(fill, 3, TEXT);
    ui.add_space(4.0);
    ui.label(RichText::new(format!("{:.0} %", p * 100.0)).size(12.0).color(TEXT));
}

/// A file's name in `width`, cut in its middle: the files of a series differ at the end.
fn short_name(ui: &Ui, name: &str, width: f32) -> String {
    let font = egui::FontId::proportional(13.0);
    let w = |s: &str| ui.painter().layout_no_wrap(s.to_owned(), font.clone(), TEXT).size().x;
    let Some((at, _)) = name.char_indices().rev().nth(7).filter(|_| w(name) > width) else { return name.to_owned() };
    let (head, tail) = name.split_at(at);
    fit(ui, head, font.clone(), width - w(tail)) + tail
}

/// A failure in a few words for the row (the full message is in its tooltip).
fn reason(msg: &str, file: &Path, ffmpeg_missing: bool) -> String {
    if ffmpeg_missing && decode::wants_ffmpeg(file) {
        return "needs ffmpeg (Settings, Tools)".into();
    }
    if msg.contains("damaged or in an unsupported format") {
        return "unreadable file".into();
    }
    let m = friendly(&Error::Msg(msg.to_string()));
    let name = file_name(file);
    let m = m.strip_prefix(name.as_str()).map_or(m.as_str(), |r| r.trim_start_matches(':').trim()).trim_end_matches('.');
    let mut c = m.chars();
    c.next().map_or_else(String::new, |f| f.to_lowercase().chain(c).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasons_are_short() {
        let f = Path::new("C:/x/corrupt_take.mp3");
        assert_eq!(reason("corrupt_take.mp3 is damaged or in an unsupported format (probe: none)", f, false), "unreadable file");
        assert_eq!(reason("corrupt_take.mp3: no sound found", f, false), "no sound found");
        assert_eq!(reason("anything", Path::new("film.mkv"), true), "needs ffmpeg (Settings, Tools)");
        assert_eq!(fmt_time(2294.0, 0), "38:14");
        assert_eq!(fmt_time(3734.0, 0), "1:02:14");
    }

    #[test]
    fn values_follow_the_gui_tools() {
        let mut s = Settings::default();
        let cut = Step::CutSilences;
        assert_eq!(values(&s, cut), vec![-45.0, 0.5, 0.2]);
        store(&mut s, cut, &[-50.0, 1.0, 0.0]);
        assert!(!s.silence.keep_pause);
        assert_eq!(values(&s, cut), vec![-50.0, 1.0, 0.0]);
        s.batch.steps = vec!["normalize".into(), "trim-end".into(), "mono".into(), "fade-in".into()];
        s.batch.trim_end = 2.0;
        let p = plan(&s).unwrap();
        assert_eq!(p.steps().map(|s| s.key()).collect::<Vec<_>>(), ["mono", "normalize"], "fades are not batch steps");
        assert_eq!((p.trim_start, p.trim_end), (0.0, 2.0));
    }
}

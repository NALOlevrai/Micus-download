//! The left panel, in two parts with a draggable divider: SONGS on top (the open song as one block with its exported
//! files under it, + New, double-click or right-click > Rename in place) and the LIBRARY under it (sfx.rs); a fold to a thin strip.

use super::{file_name, songs, theme::*, wave::fmt_time, Action, App};
use eframe::egui::{self, pos2, vec2, Align2, Button, Color32, CursorIcon, FontId, Frame, Key, Panel, Rect, Sense, Stroke, Ui};
use std::path::PathBuf;

pub const WIDTH: f32 = 240.0;
/// The least the timeline and the strip need between the two side panels: with less this panel is folded, whatever was chosen.
const MIDDLE_MIN: f32 = 460.0;
/// The Library title row, the song row and a file row under the open song.
const LIB_H: f32 = 30.0;
/// The Library with no Freesound key: one line at the bottom.
const LIB_CLOSED: f32 = 48.0;
const KEY_W: f32 = 112.0;
const ROW_H: f32 = 50.0;
const FILE_H: f32 = 26.0;
/// The Library keeps at least this much under the divider (title, search, a few results), the songs this much.
const LIB_MIN: f32 = 150.0;
const SONGS_MIN: f32 = 70.0;

/// A song name being typed in place of its row.
pub struct Rename {
    pub dir: PathBuf,
    pub text: String,
    /// First frame: take the keyboard and select the whole name.
    pub fresh: bool,
}

/// What the panel shows for one song.
struct Row {
    dir: PathBuf,
    name: String,
    sub: String,
    open: bool,
    blank: bool,
    missing: usize,
    exports: Vec<PathBuf>,
}

/// A small red warning triangle (a song or a status with missing files).
pub fn warning_mark(p: &egui::Painter, c: egui::Pos2) {
    let s = Stroke::new(1.3, CLIP);
    p.add(egui::Shape::closed_line(vec![c + vec2(0.0, -5.0), c + vec2(5.5, 4.5), c + vec2(-5.5, 4.5)], s));
    p.line_segment([c + vec2(0.0, -1.5), c + vec2(0.0, 1.2)], s);
    p.circle_filled(c + vec2(0.0, 3.0), 0.7, CLIP);
}

/// A flat icon button: draws `paint` on hover or not, says whether it was clicked.
pub(super) fn icon_button(ui: &mut Ui, rect: Rect, id: &str, tip: &str, paint: impl FnOnce(&egui::Painter, Rect, Color32)) -> bool {
    let resp = ui.interact(rect, ui.make_persistent_id(id), Sense::click());
    let hot = resp.hovered();
    if hot {
        ui.painter().rect_filled(rect, RADIUS, BUTTON);
    }
    paint(ui.painter(), rect, if hot { TEXT } else { MUTED });
    resp.on_hover_text(tip).clicked()
}

/// The fold icon of both side panels: a window with the column of its own side (`left`: the songs, else the sound panel).
pub(super) fn fold_icon(p: &egui::Painter, r: Rect, c: Color32, left: bool) {
    let b = Rect::from_center_size(r.center(), vec2(16.0, 12.0));
    p.rect_stroke(b, 2, Stroke::new(1.3, c), egui::StrokeKind::Middle);
    p.vline(if left { b.left() + 5.0 } else { b.right() - 5.0 }, b.y_range(), Stroke::new(1.3, c));
}

/// The fold button of the side panel `full`, at its outer edge: folded or not, it is at the same place.
pub(super) fn fold_rect(full: Rect, left: bool) -> Rect {
    let x = if left { full.left() + SIDE_FOLDED / 2.0 } else { full.right() - SIDE_FOLDED / 2.0 };
    Rect::from_center_size(pos2(x, full.top() + SIDE_HEAD_H / 2.0), vec2(ICON_BOX, ICON_BOX))
}

fn plus_icon(p: &egui::Painter, r: Rect, c: Color32) {
    let s = Stroke::new(1.5, c);
    p.hline(r.center().x - 6.0..=r.center().x + 6.0, r.center().y, s);
    p.vline(r.center().x, r.center().y - 6.0..=r.center().y + 6.0, s);
}

/// A section title (Songs, Library), as the sound panel's groups; says where it ended.
fn section_label(p: &egui::Painter, at: egui::Pos2, text: &str) -> Rect {
    let g = p.layout_no_wrap(text.to_owned(), semibold(11.0), SECTION);
    let r = Rect::from_min_size(pos2(at.x, at.y - g.size().y / 2.0), g.size());
    p.galley(r.min, g, SECTION);
    r
}

/// A small wave: the icon of a file under a song.
fn wave_icon(p: &egui::Painter, c: egui::Pos2) {
    for (i, h) in [4.0, 9.0, 12.0, 7.0, 4.0].into_iter().enumerate() {
        p.vline(c.x + (i as f32 - 2.0) * 3.0, c.y - h / 2.0..=c.y + h / 2.0, Stroke::new(1.6, MUTED));
    }
}

/// A menu entry, greyed out with the reason when `why` is set.
fn menu_entry(ui: &mut Ui, label: impl Into<egui::WidgetText>, why: Option<&str>) -> bool {
    let r = ui.add_enabled(why.is_none(), Button::new(label.into()));
    match why {
        Some(w) => r.on_disabled_hover_text(w).clicked(),
        None => r.clicked(),
    }
}

impl App {
    fn song_rows(&self) -> Vec<Row> {
        self.songs
            .iter()
            .map(|s| {
                let open = self.session.as_deref() == Some(s.dir.as_path());
                let doc = self.doc.as_ref().filter(|_| open);
                let blank = doc.is_some_and(|d| d.temp);
                // The open song is read from the editor (its meta file lags the last edit by a second).
                let secs = match doc {
                    Some(d) if !d.temp => Some(d.len() as f64 / d.ed.project().sample_rate.max(1) as f64),
                    _ => s.meta.as_ref().map(|m| m.secs),
                };
                let date = songs::date_label(s.created);
                let mut sub = match (blank, secs) {
                    (true, _) => "Empty".to_string(),
                    (false, Some(x)) => format!("{date} · {}", fmt_time(x, 0)),
                    (false, None) => date,
                };
                let exports = if open { s.exports.clone() } else { Vec::new() };
                match exports.len() {
                    0 => {}
                    1 => sub.push_str(" · 1 file"),
                    n => sub.push_str(&format!(" · {n} files")),
                }
                let missing = doc.filter(|d| !d.temp).map_or(s.missing, |d| d.ed.project().missing().len());
                Row { dir: s.dir.clone(), name: s.name.clone(), sub, open, blank, missing, exports }
            })
            .collect()
    }

    /// The panel is folded: chosen, or for lack of room beside the open sound panel (the choice is kept).
    pub(super) fn songs_hidden(&self) -> bool {
        let sound = if self.selected_track().is_none() { 0.0 } else if self.settings.sound_panel_folded { SIDE_FOLDED } else { super::sound_panel::WIDTH };
        self.settings.songs_folded || self.ctx.content_rect().width() - WIDTH - sound < MIDDLE_MIN
    }

    /// Unfolds the panel. In a window too small for both the sound panel folds.
    pub(super) fn show_songs(&mut self) {
        self.settings.songs_folded = false;
        if self.songs_hidden() {
            self.settings.sound_panel_folded = true;
        }
        self.save_settings();
    }

    pub(super) fn songs_panel(&mut self, ui: &mut Ui) {
        if self.songs_root.is_none() {
            return;
        }
        let folded = self.songs_hidden();
        // One reason covers every song action: recording, a running task, Find mode.
        let block = self.blocked(&Action::NewSong);
        let rows = self.song_rows();
        let mut acts: Vec<Action> = Vec::new();
        let (mut toggle, mut start_rename, mut commit, mut cancel) = (false, None::<PathBuf>, None::<(PathBuf, String)>, false);
        let (mut split_to, mut split_done) = (None::<f32>, false);
        Panel::left("songs").exact_size(if folded { SIDE_FOLDED } else { WIDTH }).frame(Frame::NONE.fill(PANEL)).show(ui, |ui| {
            let full = ui.max_rect();
            ui.painter().vline(full.right() - 0.5, full.y_range(), Stroke::new(1.0, BORDER));
            toggle |= icon_button(ui, fold_rect(full, true), "fold", if folded { "Show the songs" } else { "Hide the songs" }, |p, r, c| fold_icon(p, r, c, true));
            if folded {
                let plus = fold_rect(full, true).translate(vec2(0.0, SIDE_HEAD_H - 8.0));
                let resp = ui.interact(plus, ui.make_persistent_id("new-folded"), if block.is_none() { Sense::click() } else { Sense::hover() });
                ui.painter().rect_filled(plus, RADIUS, if resp.hovered() && block.is_none() { BUTTON_HOVER } else { BUTTON });
                plus_icon(ui.painter(), plus, if block.is_none() { TEXT } else { FAINT });
                let resp = resp.on_hover_text(block.unwrap_or("New song"));
                if resp.clicked() && block.is_none() {
                    acts.push(Action::NewSong);
                }
                return;
            }
            // Top row: fold | SONGS | + New.
            let y = full.top() + SIDE_HEAD_H / 2.0;
            section_label(ui.painter(), pos2(full.left() + SIDE_FOLDED, y), "Songs");
            let new = ui.scope_builder(egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(full.right() - PAD - 66.0, y - BUTTON_H / 2.0), vec2(66.0, BUTTON_H))), |ui| {
                let key = self.shortcut(&Action::NewSong);
                let r = ui.add_enabled(block.is_none(), Button::new("+  New").min_size(vec2(66.0, BUTTON_H)));
                match block {
                    Some(why) => r.on_disabled_hover_text(why),
                    None => r.on_hover_text(format!("New song   {key}")),
                }
                .clicked()
            });
            if new.inner {
                acts.push(Action::NewSong);
            }

            // The divider: where the Library starts, dragged by its line.
            let closed = self.settings.freesound_key.trim().is_empty();
            let split = if closed { full.bottom() - LIB_CLOSED } else { (full.top() + self.settings.songs_split * full.height()).clamp(full.top() + SIDE_HEAD_H + SONGS_MIN, (full.bottom() - LIB_MIN).max(full.top() + SIDE_HEAD_H + SONGS_MIN)) };
            let grip = ui.interact(Rect::from_center_size(pos2(full.center().x, split), vec2(full.width(), 8.0)), ui.make_persistent_id("songs-split"), if closed { Sense::hover() } else { Sense::drag() });
            let held = !closed && (grip.hovered() || grip.dragged());
            ui.painter().hline(full.x_range(), split, Stroke::new(1.0, if held { BORDER_STRONG } else { BORDER }));
            if held {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
            }
            if let Some(pos) = grip.interact_pointer_pos().filter(|_| grip.dragged() || grip.drag_stopped()) {
                split_done = grip.drag_stopped();
                split_to = Some(((pos.y - full.top()) / full.height().max(1.0)).clamp(0.1, 0.9));
            }

            let list_rect = Rect::from_min_max(pos2(full.left(), full.top() + SIDE_HEAD_H), pos2(full.right(), split));
            let mut list = ui.new_child(egui::UiBuilder::new().max_rect(list_rect));
            list.set_clip_rect(list_rect);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(&mut list, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for row in &rows {
                    let w = ui.available_width();
                    let editing = self.rename.as_ref().is_some_and(|r| r.dir == row.dir);
                    // The open song is one block: its row and its files under it, one tint and one bar.
                    let files_h = if row.exports.is_empty() { 0.0 } else { row.exports.len() as f32 * FILE_H + 8.0 };
                    let (rect, _) = ui.allocate_exact_size(vec2(w, ROW_H + files_h), Sense::hover());
                    let head = Rect::from_min_size(rect.min, vec2(w, ROW_H));
                    let resp = ui.interact(head, ui.make_persistent_id(("song", &row.dir)), if editing { Sense::hover() } else { Sense::click() });
                    let p = ui.painter();
                    if row.open {
                        p.rect_filled(rect, 0, SELECTED);
                    } else if resp.hovered() && block.is_none() && !editing {
                        p.rect_filled(head, 0, HOVER_WASH);
                    }
                    let mut cut = false;
                    if editing {
                        let rn = self.rename.as_mut().expect("editing");
                        let id = ui.make_persistent_id("rename-song");
                        let box_ = Rect::from_min_size(rect.min + vec2(PAD, 11.0), vec2(w - 2.0 * PAD, BUTTON_H));
                        let field = ui.put(box_, text_field(ui, id, &mut rn.text).desired_width(box_.width()).min_size(box_.size()));
                        if std::mem::take(&mut rn.fresh) {
                            field.request_focus();
                            select_all(ui.ctx(), id, rn.text.chars().count());
                        } else if ui.input(|i| i.key_pressed(Key::Escape)) {
                            cancel = true;
                        } else if field.lost_focus() {
                            commit = Some((rn.dir.clone(), rn.text.clone()));
                        }
                    } else {
                        let name_color = TEXT;
                        let name_w = w - 2.0 * PAD - if row.missing > 0 { 22.0 } else { 0.0 };
                        let mut job = egui::text::LayoutJob::simple_singleline(row.name.clone(), semibold(13.0), name_color);
                        job.wrap = egui::text::TextWrapping::truncate_at_width(name_w);
                        let name = p.layout_job(job);
                        cut = name.elided;
                        p.galley(rect.left_top() + vec2(PAD, 9.0), name, name_color);
                        p.text(rect.left_top() + vec2(PAD, 29.0), Align2::LEFT_TOP, &row.sub, FontId::proportional(12.0), FAINT);
                        if row.missing > 0 {
                            warning_mark(p, pos2(rect.right() - PAD - 6.0, rect.top() + 17.0));
                        }
                    }
                    let resp = match block {
                        Some(why) if !row.open => resp.on_hover_text(why),
                        _ if cut => resp.on_hover_text(&row.name),
                        _ => resp,
                    };
                    if resp.clicked() && block.is_none() && !row.open {
                        acts.push(Action::SwitchSong(row.dir.clone()));
                    }
                    if resp.double_clicked() && block.is_none() {
                        start_rename = Some(row.dir.clone());
                    }
                    resp.context_menu(|ui| {
                        ui.set_min_width(150.0);
                        if menu_entry(ui, "Rename", block) {
                            start_rename = Some(row.dir.clone());
                            ui.close();
                        }
                        if menu_entry(ui, "Show in folder", None) {
                            acts.push(Action::ShowInFolder(row.dir.clone()));
                            ui.close();
                        }
                        if menu_entry(ui, "Export as .micus", block.or(row.blank.then_some("Nothing to export yet"))) {
                            acts.push(Action::ExportPack(row.dir.clone()));
                            ui.close();
                        }
                        ui.separator();
                        if menu_entry(ui, egui::RichText::new("Delete").color(CLIP), block) {
                            acts.push(Action::DeleteSong(row.dir.clone()));
                            ui.close();
                        }
                    });
                    // What the open song was exported to, behind a thin line (a click shows the file in Explorer).
                    let first = rect.top() + ROW_H;
                    let line_x = rect.left() + PAD + 6.0;
                    if !row.exports.is_empty() {
                        ui.painter().vline(line_x, first..=first + row.exports.len() as f32 * FILE_H - 2.0, Stroke::new(1.0, BORDER_STRONG));
                    }
                    for (i, path) in row.exports.iter().enumerate() {
                        let r = Rect::from_min_size(pos2(rect.left(), first + i as f32 * FILE_H), vec2(w, FILE_H));
                        let resp = ui.interact(r, ui.make_persistent_id(("song-file", path)), Sense::click());
                        let p = ui.painter();
                        if resp.hovered() {
                            p.rect_filled(Rect::from_min_max(pos2(line_x + 1.0, r.top()), r.max), 0, HOVER_WASH);
                        }
                        wave_icon(p, pos2(line_x + 18.0, r.center().y));
                        let mut job = egui::text::LayoutJob::simple_singleline(file_name(path), FontId::proportional(13.0), TEXT_QUIET);
                        job.wrap = egui::text::TextWrapping::truncate_at_width(r.right() - PAD - (line_x + 34.0));
                        let g = p.layout_job(job);
                        p.galley(pos2(line_x + 34.0, r.center().y - g.size().y / 2.0), g, TEXT_QUIET);
                        if resp.on_hover_text(path.display().to_string()).clicked() {
                            acts.push(Action::ShowInFolder(path.clone()));
                        }
                    }
                }
            });

            // The Library under the divider.
            let row = if closed { LIB_CLOSED } else { LIB_H };
            section_label(ui.painter(), pos2(full.left() + PAD, split + row / 2.0 + 1.0), "Library");
            if closed {
                let r = Rect::from_center_size(pos2(full.right() - PAD - KEY_W / 2.0, split + row / 2.0), vec2(KEY_W, BUTTON_H));
                if ui.put(r, Button::new("Freesound key")).clicked() {
                    acts.push(Action::KeysSettings);
                }
                return;
            }
            self.sfx_body(ui, full, split + LIB_H);
        });
        if let Some(r) = split_to {
            self.settings.songs_split = r;
            if split_done {
                self.save_settings();
            }
        }
        if toggle && folded {
            self.show_songs();
        } else if toggle {
            self.settings.songs_folded = true;
            self.save_settings();
        }
        if let Some(dir) = start_rename {
            self.rename = Some(Rename { text: file_name(&dir), dir, fresh: true });
        }
        if cancel {
            self.rename = None;
        }
        if let Some((dir, text)) = commit {
            self.rename = None;
            self.queue.push(Action::RenameSong(dir, text));
        }
        self.queue.extend(acts);
    }
}

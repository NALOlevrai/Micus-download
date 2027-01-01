//! The left panel: one search field for everything (find.rs has what it finds), and under it the songs, each with a picture of
//! itself, the date of its last work and a listen. A fold to a thin strip.

use super::{file_name, menus::{item, Item}, sfx::Heard, songs, theme::*, wave::fmt_time, Action, App};
use crate::core::session;
use eframe::egui::{self, pos2, vec2, Align2, Button, Color32, FontId, Frame, Key, Panel, Rect, Sense, Stroke, Ui};
use std::{path::PathBuf, time::UNIX_EPOCH};

pub const WIDTH: f32 = 240.0;
/// The least the timeline and the strip need between the two side panels: with less this panel is folded, whatever was chosen.
const MIDDLE_MIN: f32 = 460.0;
/// The line at the bottom while there is no Freesound key.
const KEY_H: f32 = 48.0;
const KEY_W: f32 = 112.0;
const ROW_H: f32 = 76.0;
/// The picture of a song in its row.
const PIC_H: f32 = 24.0;

/// A song name being typed in place of its row.
pub struct Rename {
    pub dir: PathBuf,
    pub text: String,
    /// First frame: take the keyboard and select the whole name.
    pub fresh: bool,
}

/// What a row asked for.
enum Ask {
    Do(Action),
    StartRename(PathBuf),
    Commit(PathBuf, String),
    Cancel,
    /// Listen to the song from there, or stop.
    Listen(PathBuf, u64, Option<f32>),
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

fn gear_button(ui: &mut Ui, rect: Rect) -> egui::Response {
    let resp = ui.interact(rect, ui.make_persistent_id("gear"), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Settings and help"));
    if resp.hovered() {
        ui.painter().rect_filled(rect, RADIUS, BUTTON);
    }
    gear_icon(ui.painter(), rect, if resp.hovered() { TEXT } else { MUTED });
    resp
}

/// The panel's title.
fn section_label(p: &egui::Painter, at: egui::Pos2, text: &str) {
    let g = p.layout_no_wrap(text.to_owned(), semibold(11.0), SECTION);
    p.galley(pos2(at.x, at.y - g.size().y / 2.0), g, SECTION);
}

/// The picture of a song: one line of coloured bars per track, where its blocks are.
fn picture(p: &egui::Painter, r: Rect, lanes: &[session::Lane]) {
    let step = (r.height() / lanes.len().max(1) as f32).min(8.0);
    for (i, lane) in lanes.iter().enumerate() {
        let (y, h) = (r.top() + i as f32 * step, (step - 2.0).max(1.0));
        for [a, b] in &lane.blocks {
            let x = r.left() + a * r.width();
            p.rect_filled(Rect::from_min_size(pos2(x, y), vec2(((b - a) * r.width()).max(2.0), h)), 1, track(Some(lane.color)));
        }
    }
}

/// The gear beside "+ New": settings, about, the log.
fn gear_icon(p: &egui::Painter, r: Rect, c: Color32) {
    let s = Stroke::new(1.5, c);
    p.circle_stroke(r.center(), 4.5, s);
    p.circle_stroke(r.center(), 1.5, s);
    for k in 0..8 {
        let d = egui::Vec2::angled(k as f32 * std::f32::consts::TAU / 8.0);
        p.line_segment([r.center() + 5.0 * d, r.center() + 7.5 * d], s);
    }
}

impl App {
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

    /// The menu of the gear (its entries are also found by the search).
    pub(super) fn gear_items() -> Vec<Item> {
        vec![item("Settings", Action::Settings), item("About Micus", Action::About), item("Open log folder", Action::OpenLog)]
    }

    /// The menu of a song (its entries are also found by the search, for the open one).
    pub(super) fn song_items(dir: PathBuf) -> Vec<Item> {
        vec![item("Rename", Action::StartRename(dir.clone())), item("Show in folder", Action::ShowInFolder(dir.clone())), item("Export as .micus", Action::ExportPack(dir.clone())), Item::Sep, item("Delete", Action::DeleteSong(dir))]
    }

    pub(super) fn songs_panel(&mut self, ui: &mut Ui) {
        if self.songs_root.is_none() {
            return;
        }
        let folded = self.songs_hidden();
        // One reason covers every song action: recording, a running task, Find mode.
        let block = self.blocked(&Action::NewSong);
        let mut asks: Vec<Ask> = Vec::new();
        let mut toggle = false;
        let (mut gear, mut menu_of) = (None::<egui::Response>, Vec::<(egui::Response, PathBuf)>::new());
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
                    asks.push(Ask::Do(Action::NewSong));
                }
                gear = Some(gear_button(ui, plus.translate(vec2(0.0, SIDE_HEAD_H - 8.0))));
                return;
            }
            // Top row: fold | SONGS | gear | + New.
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
                asks.push(Ask::Do(Action::NewSong));
            }
            gear = Some(gear_button(ui, Rect::from_center_size(pos2(full.right() - PAD - 66.0 - 8.0 - ICON_BOX / 2.0, y), vec2(ICON_BOX, ICON_BOX))));

            let field = Rect::from_min_size(pos2(full.left() + PAD, full.top() + SIDE_HEAD_H), vec2(full.width() - 2.0 * PAD, BUTTON_H));
            let searching = self.search_field(ui, field);
            let closed = self.settings.freesound_key.trim().is_empty();
            let bottom = if closed { full.bottom() - KEY_H } else { full.bottom() };
            let body = Rect::from_min_max(pos2(full.left(), field.bottom() + 8.0), pos2(full.right(), bottom));
            let mut list = ui.new_child(egui::UiBuilder::new().max_rect(body));
            list.set_clip_rect(body);
            if searching {
                self.search_results(&mut list);
            } else {
                egui::ScrollArea::vertical().id_salt("songs-list").auto_shrink([false, false]).show(&mut list, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for i in 0..self.songs.len() {
                        self.song_row(ui, i, block, &mut asks, &mut menu_of);
                    }
                });
            }
            if closed {
                ui.painter().hline(full.x_range(), bottom, Stroke::new(1.0, BORDER));
                section_label(ui.painter(), pos2(full.left() + PAD, bottom + KEY_H / 2.0), "Online sounds");
                let r = Rect::from_center_size(pos2(full.right() - PAD - KEY_W / 2.0, bottom + KEY_H / 2.0), vec2(KEY_W, BUTTON_H));
                if ui.put(r, Button::new("Freesound key")).clicked() {
                    asks.push(Ask::Do(Action::KeysSettings));
                }
            }
        });
        if let Some(gear) = gear {
            egui::Popup::menu(&gear).show(|ui| self.menu(ui, &Self::gear_items()));
        }
        for (resp, dir) in menu_of {
            self.right_menu(&resp, |_| Self::song_items(dir.clone()));
        }
        if toggle && folded {
            self.show_songs();
        } else if toggle {
            self.settings.songs_folded = true;
            self.save_settings();
        }
        for ask in asks {
            match ask {
                Ask::Do(a) => self.queue.push(a),
                Ask::StartRename(dir) => self.rename = Some(Rename { text: file_name(&dir), dir, fresh: true }),
                Ask::Cancel => self.rename = None,
                Ask::Commit(dir, text) => {
                    self.rename = None;
                    self.queue.push(Action::RenameSong(dir, text));
                }
                Ask::Listen(dir, stamp, Some(from)) => self.listen_song(dir, stamp, from),
                Ask::Listen(..) => self.sfx.stop(),
            }
        }
    }

    /// Song `i` of the list. Only a row on screen is drawn: a song's picture is read from it the first time it shows.
    fn song_row(&mut self, ui: &mut Ui, i: usize, block: Option<&'static str>, asks: &mut Vec<Ask>, menu_of: &mut Vec<(egui::Response, PathBuf)>) {
        let w = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(vec2(w, ROW_H), Sense::hover());
        let dir = self.songs[i].dir.clone();
        let editing = self.rename.as_ref().is_some_and(|r| r.dir == dir);
        if !ui.is_rect_visible(rect) && !editing {
            return;
        }
        let open = self.session.as_deref() == Some(dir.as_path());
        // The open song is read from the editor (its meta file lags the last edit by a second).
        let doc = self.doc.as_ref().filter(|_| open);
        let blank = doc.is_some_and(|d| d.temp);
        let secs = match doc {
            Some(d) if !d.temp => Some(d.len() as f64 / d.ed.project().sample_rate.max(1) as f64),
            _ => self.songs[i].meta.as_ref().map(|m| m.secs),
        };
        let lanes = match doc {
            Some(d) => session::lanes(d.ed.project()),
            None => {
                let s = &mut self.songs[i];
                let known = s.lanes.take().unwrap_or_else(|| session::lanes_of(&s.dir));
                s.lanes.insert(known).clone()
            }
        };
        let s = &self.songs[i];
        let empty = blank || lanes.is_empty() && secs.unwrap_or(0.0) == 0.0;
        let stamp = s.meta.as_ref().map(|m| m.since).filter(|t| *t > 0).unwrap_or_else(|| s.worked.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64));
        let files = s.exports.clone();
        let missing = doc.filter(|d| !d.temp).map_or(s.missing, |d| d.ed.project().missing().len());
        let (name, when) = (s.name.clone(), if open { "Open now".to_string() } else { songs::day_label(s.worked) });

        let resp = ui.interact(rect, ui.make_persistent_id(("song", &dir)), if editing { Sense::hover() } else { Sense::click() });
        let heard = Heard::Song(dir.clone(), stamp);
        let playing = self.sfx.playing.as_ref() == Some(&heard);
        let preparing = self.sfx.wanted.as_ref().is_some_and(|w| w.0 == heard);
        let p = ui.painter();
        if open {
            p.rect_filled(rect, 0, SELECTED);
        } else if resp.hovered() && block.is_none() && !editing {
            p.rect_filled(rect, 0, HOVER_WASH);
        }
        if editing {
            let rn = self.rename.as_mut().expect("editing");
            let id = ui.make_persistent_id("rename-song");
            let box_ = Rect::from_min_size(rect.min + vec2(PAD, 4.0), vec2(w - 2.0 * PAD, BUTTON_H));
            let field = ui.put(box_, text_field(ui, id, &mut rn.text).desired_width(box_.width()).min_size(box_.size()));
            if std::mem::take(&mut rn.fresh) {
                field.request_focus();
                select_all(ui.ctx(), id, rn.text.chars().count());
            } else if ui.input(|i| i.key_pressed(Key::Escape)) {
                asks.push(Ask::Cancel);
            } else if field.lost_focus() {
                asks.push(Ask::Commit(rn.dir.clone(), rn.text.clone()));
            }
            return;
        }
        let length = match (empty, secs) {
            (true, _) => "Empty".to_string(),
            (false, Some(x)) => fmt_time(x, 0),
            (false, None) => String::new(),
        };
        let length = p.text(pos2(rect.right() - PAD, rect.top() + 8.0), Align2::RIGHT_TOP, length, FontId::proportional(12.0), FAINT);
        let mut right = length.left() - 8.0;
        if missing > 0 {
            warning_mark(p, pos2(right - 6.0, rect.top() + 16.0));
            right -= 20.0;
        }
        let mut job = egui::text::LayoutJob::simple_singleline(name.clone(), semibold(13.0), TEXT);
        job.wrap = egui::text::TextWrapping::truncate_at_width((right - rect.left() - PAD).max(20.0));
        let g = p.layout_job(job);
        let cut = g.elided;
        p.galley(rect.left_top() + vec2(PAD, 7.0), g, TEXT);

        let pic = Rect::from_min_size(rect.left_top() + vec2(PAD, 27.0), vec2(w - 2.0 * PAD, PIC_H));
        picture(p, pic, &lanes);
        if let Some(at) = playing.then(|| self.sfx.progress(&heard)).flatten() {
            p.vline(pic.left() + at.clamp(0.0, 1.0) * pic.width(), pic.y_range(), Stroke::new(1.5, TEXT));
        }

        // The bottom line: play or stop (a song that is not open), the date, the exported files.
        let y = rect.bottom() - 13.0;
        let listen = !open && !empty && (playing || preparing || ui.rect_contains_pointer(rect));
        let mut x = rect.left() + PAD;
        let mut on_button = false;
        if listen {
            let r = Rect::from_center_size(pos2(x + 8.0, y), vec2(20.0, 20.0));
            if icon_button(ui, r, &format!("listen {name}"), if playing || preparing { "Stop" } else { "Listen" }, |p, r, c| {
                if playing || preparing {
                    p.rect_filled(Rect::from_center_size(r.center(), vec2(9.0, 9.0)), 1, c);
                } else {
                    let o = r.center();
                    p.add(egui::Shape::convex_polygon(vec![o + vec2(-3.5, -5.0), o + vec2(5.0, 0.0), o + vec2(-3.5, 5.0)], c, Stroke::NONE));
                }
            }) {
                asks.push(Ask::Listen(dir.clone(), stamp, (!playing && !preparing).then_some(0.0)));
            }
            on_button = ui.rect_contains_pointer(r);
            x += 24.0;
        }
        ui.painter().text(pos2(x, y), Align2::LEFT_CENTER, if preparing { "Preparing…".to_string() } else { when }, FontId::proportional(12.0), FAINT);
        if let Some(last) = files.last() {
            let text = if files.len() == 1 { "1 file".to_string() } else { format!("{} files", files.len()) };
            let r = ui.painter().text(pos2(rect.right() - PAD, y), Align2::RIGHT_CENTER, text, FontId::proportional(12.0), TEXT_QUIET);
            let file = ui.interact(r.expand(3.0), ui.make_persistent_id(("song-file", &dir)), Sense::click());
            on_button |= file.hovered();
            if file.on_hover_text(last.display().to_string()).clicked() {
                asks.push(Ask::Do(Action::ShowInFolder(last.clone())));
            }
        }

        let resp = match block {
            Some(why) if !open => resp.on_hover_text(why),
            _ if cut => resp.on_hover_text(&name),
            _ => resp,
        };
        // A click on the picture of another song listens from there (on the playing one: stops).
        let on_picture = !open && !empty && resp.interact_pointer_pos().is_some_and(|at| pic.contains(at));
        if resp.clicked() && on_picture {
            let from = resp.interact_pointer_pos().map(|at| (at.x - pic.left()) / pic.width());
            asks.push(Ask::Listen(dir.clone(), stamp, from.filter(|_| !playing)));
        } else if resp.clicked() && block.is_none() && !open && !on_button {
            asks.push(Ask::Do(Action::SwitchSong(dir.clone())));
        }
        if resp.double_clicked() && block.is_none() && !on_picture {
            asks.push(Ask::StartRename(dir.clone()));
        }
        menu_of.push((resp, dir));
    }
}

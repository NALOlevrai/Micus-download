//! The right-click menus (and the gear's): one row painter, one builder. A menu is a list of `Item`s, each naming the `Action`
//! it asks for, so what greys it out (`App::blocked`) and its shortcut come from one place. The block's bubble draws its rows
//! with the same painter.

use super::{file_name, theme::*, wave::Target, Action, App};
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Sense, Ui};

pub const WIDTH: f32 = 200.0;
const ROW_H: f32 = 26.0;

pub enum Item {
    Do(String, Action),
    Sep,
    Sub(&'static str, Vec<Item>),
}

pub fn item(label: &str, a: Action) -> Item {
    Item::Do(label.to_owned(), a)
}

/// Tests: where the row `label` of a menu was drawn last.
#[cfg(test)]
#[derive(Clone, Copy)]
struct Spot(egui::Rect);

#[cfg(test)]
pub fn spot(ctx: &egui::Context, label: &str) -> Option<egui::Rect> {
    ctx.data(|d| d.get_temp::<Spot>(egui::Id::NULL.with(("menu", label.to_owned())))).map(|s| s.0)
}

/// One line of a menu: the label at the left, its shortcut at the right.
pub fn row(ui: &mut Ui, width: f32, label: &str, keys: &str, enabled: bool, color: Color32) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(width, ROW_H), if enabled { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    #[cfg(test)]
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::NULL.with(("menu", label.to_owned())), Spot(r)));
    let p = ui.painter();
    if enabled && resp.hovered() {
        p.rect_filled(r.shrink2(vec2(4.0, 0.0)), 4, BUTTON_HOVER);
    }
    p.text(pos2(r.left() + PAD, r.center().y), Align2::LEFT_CENTER, label, FontId::proportional(13.0), if enabled { color } else { FAINT });
    p.text(pos2(r.right() - PAD, r.center().y), Align2::RIGHT_CENTER, keys, FontId::proportional(12.0), FAINT);
    resp
}

/// A "Delete" is red.
pub fn ink(label: &str) -> Color32 {
    if label.starts_with("Delete") || label.starts_with("Remove block") { CLIP } else { TEXT }
}

impl App {
    /// The rows of one menu; a click queues the row's action and closes it.
    pub(super) fn menu(&mut self, ui: &mut Ui, items: &[Item]) {
        ui.set_min_width(WIDTH);
        ui.spacing_mut().item_spacing.y = 0.0;
        for i in items {
            match i {
                Item::Sep => {
                    ui.separator();
                }
                Item::Sub(label, inner) => {
                    ui.menu_button(format!("{label}  ›"), |ui| self.menu(ui, inner));
                }
                Item::Do(label, a) => {
                    let enabled = self.blocked(a).is_none();
                    let keys = self.shortcut(a);
                    if row(ui, WIDTH, label, &keys, enabled, ink(label)).clicked() {
                        self.queue.push(a.clone());
                        ui.close();
                    }
                }
            }
        }
    }

    /// The menu of `items` on `resp`'s right click.
    pub(super) fn right_menu(&mut self, resp: &egui::Response, items: impl FnOnce(&App) -> Vec<Item>) {
        resp.context_menu(|ui| {
            let items = items(self);
            self.menu(ui, &items);
        });
    }

    /// The menus of the timeline (ruler, empty space, missing block) and of the track headers.
    pub(super) fn canvas_menus(&mut self) {
        let Some(d) = &mut self.doc else { return };
        let (target, resp) = (d.wave.menu, d.wave.resp.take());
        let heads = std::mem::take(&mut d.wave.heads.menus);
        for (resp, i) in heads {
            self.right_menu(&resp, |_| Self::head_items(i));
        }
        let (Some(target), Some(resp)) = (target, resp) else { return };
        self.right_menu(&resp, |app| match target {
            Target::Missing(track, idx) => {
                let source = app.doc.as_ref().and_then(|d| Some(d.ed.project().tracks.get(track)?.blocks.get(idx)?.source.id));
                source.map(|id| item("Locate file…", Action::Locate(id))).into_iter().chain([item("Remove block", Action::RemoveBlock(track, idx))]).collect()
            }
            Target::Ruler => Self::ruler_items(),
            Target::Timeline => app.timeline_items(),
        });
    }

    /// The menu of track `i`'s header.
    pub(super) fn head_items(i: usize) -> Vec<Item> {
        vec![item("New empty track", Action::AddTrack(i + 1)), item("Duplicate", Action::DuplicateTrack(i)), item("Paste", Action::Paste), Item::Sep, item("Delete", Action::DeleteTrack(i))]
    }

    pub(super) fn ruler_items() -> Vec<Item> {
        vec![item("Loop", Action::Loop), item("Select all", Action::SelectAll)]
    }

    pub(super) fn timeline_items(&self) -> Vec<Item> {
        let tracks = self.doc.as_ref().map_or(0, |d| d.ed.project().tracks.len());
        let recent: Vec<Item> = self.settings.recent_files.iter().filter(|f| f.is_file()).map(|f| Item::Do(file_name(f), Action::OpenPath(f.clone()))).collect();
        let mut v = vec![
            item("Paste", Action::Paste),
            item("Undo", Action::Undo),
            item("Redo", Action::Redo),
            item("Select all", Action::SelectAll),
            Item::Sep,
            item("New track", Action::AddTrack(tracks)),
            item("New song", Action::NewSong),
            item("Open…", Action::Open),
        ];
        if !recent.is_empty() {
            v.push(Item::Sub("Open recent", recent));
        }
        v
    }
}

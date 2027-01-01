//! The right-click bubble of a block: its name (a field) and its quick actions. Its effects are in the right panel, which shows the block
//! that was clicked. It only draws and says what was asked (`Act`): the app applies it (`App::block_act`). It closes on Esc, on a press
//! outside, and as soon as the song changes in a way it did not make (`signature`).

use super::menus::{self, ink};
use super::theme::{accent, select_all, semibold, set_accent, BORDER, BORDER_STRONG, BUBBLE_BG, PAD, TEXT};
use crate::core::{
    effects::{self, chain::BlockFx},
    model::Project,
};
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Margin, Pos2, Rect, Sense, Stroke, Ui};
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
};

pub const WIDTH: f32 = menus::WIDTH;
const HEAD_H: f32 = 32.0;
const ACT_H: f32 = 26.0; // `menus::row`
/// Around the line under the name, and under the last action.
const GAP: f32 = 4.0;
const MARGIN: f32 = 4.0;

/// The bubble's rows. An id that `Action::from_id` knows is that command on the selection (the right click selected the block).
pub const ACTIONS: [(&str, &str); 13] = [
    ("cut", "Cut"), ("copy", "Copy"), ("duplicate", "Duplicate"), ("split", "Split"), ("trim", "Trim to selection"), ("reverse", "Reverse"),
    ("to-sound", "To sound"), ("to-notes", "To notes"), ("sound", "Use as sample"), ("find_silences", "Find silences"), ("find_clicks", "Find clicks"), ("cleanup", "Clean up"), ("delete", "Delete"),
];

/// What the bubble asks for, about the block it is open for, or a row of the effects in the right panel.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// A bar moved (a drag is one undo step: `End` closes it). Fades take seconds.
    Set { key: &'static str, param: usize, value: f32 },
    End,
    Bypass(&'static str),
    Remove(&'static str),
    Add(&'static str),
    /// A row was dragged: every row's key in its new order.
    Order(Vec<&'static str>),
    /// The block's name as typed so far (live; `None`: the source's again). Like a bar drag, `RenameEnd` closes the one undo step.
    Rename(Option<String>),
    RenameEnd,
    Duplicate,
    Reverse,
    ToSound,
    ToNotes,
    UseAsSound,
    /// Cut the block where it was right-clicked.
    SplitAt(u64),
    /// An editor command (`Action` id) on the selected blocks.
    Cmd(String),
    Delete,
}

/// The bubble: which block it is for (track id, block offset) and what it shows.
pub struct Bubble {
    pub track: u64,
    pub offset: u64,
    /// Every block it is for (track id, offset), the one it was opened on first. More than one: the settings of all of them at once.
    blocks: Vec<(u64, u64)>,
    sig: u64,
    /// The name being typed, whether the field still has to take the focus, and the name to give back on Esc.
    rename: Option<(String, bool, Option<String>)>,
    /// Where it was drawn last frame (the timeline's wheel leaves the bubble alone).
    rect: Rect,
    /// Where the block was right-clicked (frames): where Split cuts.
    pub clicked_at: u64,
    /// Opened inside a selection that is not the whole block: Delete is for that part.
    pub part: bool,
    /// "Clean up" is open: its rows show in place of the row.
    cleanup: bool,
}

/// What a frame of the bubble gives back: the requests (track, block, act) and whether it stays open.
pub struct Shown {
    pub acts: Vec<(usize, usize, Act)>,
    pub open: bool,
}

/// What the bubble watches to know the song changed without it: every block's place, sound, effects and name. Not the lengths and the
/// cache sounds (a render that ends changes them). Hashed.
pub fn signature(p: &Project) -> u64 {
    let mut h = DefaultHasher::new();
    for t in &p.tracks {
        t.id.hash(&mut h);
        for b in &t.blocks {
            b.offset.hash(&mut h);
            // A block with no effect left is the same as a plain one (it goes back to its dry sound when the render ends).
            match b.fx.as_deref().filter(|f| !f.is_empty()) {
                Some(f) => (f.dry.id, f.dry_start, format!("{:?}{:?}", f.chain, f.mix)).hash(&mut h),
                None => (b.fx.as_ref().map_or(b.source.id, |f| f.dry.id), b.fx.as_ref().map_or(b.start, |f| f.dry_start), String::new()).hash(&mut h),
            }
            b.name.hash(&mut h);
        }
    }
    h.finish()
}

/// Tests: where a control was drawn (see `ctl`).
#[cfg(test)]
#[derive(Clone, Copy)]
struct Ctl(Rect);

fn mark(ui: &Ui, id: &str, r: Rect) {
    #[cfg(test)]
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::NULL.with(("bubble", id.to_owned())), Ctl(r)));
    #[cfg(not(test))]
    let _ = (ui, id, r);
}

/// Tests: where the control `id` ("act:delete", "name", "box") was drawn last frame.
#[cfg(test)]
pub fn ctl(ctx: &egui::Context, id: &str) -> Option<Rect> {
    ctx.data(|d| d.get_temp::<Ctl>(egui::Id::NULL.with(("bubble", id.to_owned())))).map(|c| c.0)
}

impl Bubble {
    pub fn new(project: &Project, track: u64, offset: u64) -> Bubble {
        Bubble { track, offset, blocks: vec![(track, offset)], sig: signature(project), rename: None, rect: Rect::NOTHING, clicked_at: offset, part: false, cleanup: false }
    }

    /// For several blocks (track id, offset), the first one is where it is drawn. Fewer than two: like `new`.
    pub fn many(project: &Project, blocks: Vec<(u64, u64)>) -> Bubble {
        let mut b = Bubble::new(project, blocks[0].0, blocks[0].1);
        b.blocks = blocks;
        b
    }

    /// Where the blocks are in `project` (track, index); the ones that are gone left out.
    pub fn picks(&self, project: &Project) -> Vec<(usize, usize)> {
        self.blocks.iter().filter_map(|&(t, o)| {
            let t = project.track_index(t)?;
            Some((t, project.tracks[t].blocks.iter().position(|b| b.offset == o)?))
        }).collect()
    }

    /// Tests: more than one block.
    #[cfg(test)]
    pub fn is_many(&self) -> bool {
        self.blocks.len() > 1
    }

    /// Shots: with the name being typed.
    #[cfg(test)]
    pub fn renaming(mut self, on: bool) -> Bubble {
        if on {
            self.rename = Some(("Voice take 2".into(), true, None));
        }
        self
    }

    /// The song as it is now is the bubble's own doing (it asked for the change).
    pub fn sync(&mut self, project: &Project) {
        self.sig = signature(project);
    }

    /// True when the pointer `p` is over the bubble.
    pub fn covers(&self, p: Pos2) -> bool {
        self.rect.contains(p)
    }

    /// Esc while the name is being typed: stops the edit and gives the name to put back (`Some(None)`: the source's name).
    pub fn cancel_rename(&mut self) -> Option<Option<String>> {
        self.rename.take().map(|(_, _, orig)| orig)
    }

    /// Where the block is in `project` (track, index).
    pub fn at(&self, project: &Project) -> Option<(usize, usize)> {
        let t = project.track_index(self.track)?;
        Some((t, project.tracks[t].blocks.iter().position(|b| b.offset == self.offset)?))
    }

    /// Draws the bubble centred under `block` (what is seen of it; above it when there is no room). It is done with `Shown::open == false`.
    pub fn show(&mut self, ctx: &egui::Context, project: &Project, block: Rect, can_edit: bool, shortcuts: &std::collections::BTreeMap<String, Vec<String>>) -> Shown {
        let (Some((t, i)), true) = (self.at(project), can_edit && signature(project) == self.sig) else { return Shown { acts: Vec::new(), open: false } };
        #[cfg(test)]
        ctx.data_mut(|d| d.remove_by_type::<Ctl>());
        let (mut acts, mut open) = (Vec::new(), true);
        let b = &project.tracks[t].blocks[i];
        let picks = self.picks(project);
        let many = picks.len() > 1;
        // Several blocks: what reaches them all, no rename, no per-block actions. To sound and To notes: when a block can.
        let blocks = || picks.iter().map(|&(t, i)| &project.tracks[t].blocks[i]);
        let mut actions: Vec<(String, String)> = Vec::new();
        for (id, label) in ACTIONS {
            match id {
                "to-sound" if !blocks().any(|b| b.notes().is_some()) => {}
                "to-notes" if !blocks().any(|b| b.frozen().is_some()) => {}
                "duplicate" | "split" | "sound" if many => {}
                "cleanup" if self.cleanup => {
                    actions.extend(effects::CLEAN_UP.iter().filter_map(|k| Some((format!("effect.{k}"), effects::find(k)?.name().to_owned()))));
                }
                "cleanup" => actions.push((id.to_owned(), format!("{label}  ›"))),
                id => actions.push((id.to_owned(), label.to_owned())),
            }
        }

        let screen = ctx.content_rect();
        let h = HEAD_H + 1.0 + 2.0 * GAP + actions.len() as f32 * ACT_H;
        // 1: the frame around it.
        let x = (block.center().x - WIDTH / 2.0 - 1.0).clamp(screen.left() + MARGIN, (screen.right() - WIDTH - MARGIN).max(screen.left() + MARGIN));
        let below = block.bottom() + MARGIN;
        let y = if below + h <= screen.bottom() - MARGIN { below } else { (block.top() - MARGIN - h).min(screen.bottom() - MARGIN - h).max(screen.top() + MARGIN) };

        let area = egui::Area::new(egui::Id::NULL.with("block-bubble")).order(egui::Order::Foreground).fixed_pos(pos2(x, y)).show(ctx, |ui| {
            egui::Frame::NONE.fill(BUBBLE_BG).stroke(Stroke::new(1.0, BORDER_STRONG)).corner_radius(8).inner_margin(Margin::ZERO).show(ui, |ui| {
                ui.set_width(WIDTH);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                set_accent(ui, super::theme::track(project.tracks[t].color));
                self.head(ui, b, picks.len(), &mut acts);
                let (line, _) = ui.allocate_exact_size(vec2(WIDTH, 1.0), Sense::hover());
                ui.painter().rect_filled(line.shrink2(vec2(PAD, 0.0)), 0, BORDER);
                ui.add_space(GAP);
                let reverse_on = blocks().all(|b| b.fx.as_deref().is_some_and(|f: &BlockFx| f.chain.get("reverse").is_some()));
                for (id, label) in &actions {
                    let keys = super::keys::first_key(shortcuts, id);
                    let color = if id == "reverse" && reverse_on { accent(ui) } else { ink(label) };
                    let resp = menus::row(ui, WIDTH, label, &keys, true, color);
                    mark(ui, &format!("act:{id}"), resp.rect);
                    if resp.clicked() {
                        self.do_action(id, &mut acts, &mut open);
                    }
                }
                ui.add_space(GAP);
            });
        });
        let rect = area.response.rect;
        self.rect = rect;
        #[cfg(test)]
        ctx.data_mut(|d| d.insert_temp(egui::Id::NULL.with(("bubble", "box".to_owned())), Ctl(rect)));
        // A press outside closes it; the press still does its own work.
        open &= !ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !rect.contains(p)));
        if !open && self.rename.take().is_some() {
            acts.push(Act::RenameEnd);
        }
        Shown { acts: acts.into_iter().map(|a| (t, i, a)).collect(), open }
    }

    /// The name of the block (a click turns it into a field: the name follows the typing, Enter or a click away keeps it, Esc puts the old one back).
    fn head(&mut self, ui: &mut Ui, b: &crate::core::model::Block, count: usize, acts: &mut Vec<Act>) {
        let (r, resp) = ui.allocate_exact_size(vec2(WIDTH, HEAD_H), Sense::click());
        let field = Rect::from_min_max(pos2(r.left() + PAD, r.top() + 4.0), pos2(r.right() - PAD, r.bottom() - 4.0));
        mark(ui, "name", field);
        if count > 1 {
            ui.painter().text(field.center(), Align2::CENTER_CENTER, format!("{count} blocks"), semibold(12.0), TEXT);
            return;
        }
        let Some((text, fresh, _)) = &mut self.rename else {
            let name = b.label();
            let g = ui.painter().with_clip_rect(field);
            g.text(field.center(), Align2::CENTER_CENTER, fit(ui, &name, semibold(12.0), field.width()), semibold(12.0), if resp.hovered() { accent(ui) } else { TEXT });
            if resp.clicked() {
                self.rename = Some((name, true, b.name.as_deref().map(str::to_owned)));
            }
            return;
        };
        let id = egui::Id::NULL.with("block-bubble-rename");
        let edit = ui.put(field, super::theme::text_field(ui, id, text).desired_width(field.width()).align(Align2::CENTER_CENTER));
        if std::mem::take(fresh) {
            edit.request_focus();
            select_all(ui.ctx(), id, text.chars().count());
        }
        if edit.changed() {
            acts.push(Act::Rename(Some(text.clone())));
        }
        if edit.lost_focus() {
            acts.push(Act::RenameEnd);
            self.rename = None;
        }
    }

    /// What an action line asks for; Reverse and "Clean up" keep the bubble open, the others end it.
    fn do_action(&mut self, id: &str, acts: &mut Vec<Act>, open: &mut bool) {
        match id {
            "reverse" => acts.push(Act::Reverse),
            "cleanup" => self.cleanup = true,
            _ => {
                acts.push(match id {
                    "duplicate" => Act::Duplicate,
                    "split" => Act::SplitAt(self.clicked_at),
                    "to-sound" => Act::ToSound,
                    "to-notes" => Act::ToNotes,
                    "sound" => Act::UseAsSound,
                    "delete" if !self.part => Act::Delete,
                    id => Act::Cmd(id.to_owned()),
                });
                *open = false;
            }
        }
    }
}

/// `text` cut with "…" to fit `width`.
pub(super) fn fit(ui: &Ui, text: &str, font: FontId, width: f32) -> String {
    let w = |s: &str| ui.painter().layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE).size().x;
    if w(text) <= width {
        return text.to_owned();
    }
    let mut s = text.to_owned();
    while !s.is_empty() && w(&format!("{s}…")) > width {
        s.pop();
    }
    s + "…"
}

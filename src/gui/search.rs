//! The one search of the app (the left panel's field, Ctrl+F): commands (the entries of the menus), effects, songs, factory
//! instruments, the bank's sounds and, with a key, Freesound. French words find the English names (`core::search`).

use super::{bubble, menus::Item, theme::*, wave, Action, App};
use crate::core::{effects, freesound::Hit, instrument::gm, model::Block, search::Query};
use eframe::egui::{self, pos2, vec2, Align2, FontId, Key, Modifiers, Rect, Sense, Stroke, Ui};
use std::path::PathBuf;

/// Typing searches Freesound this long after the last key (it is rate limited: no request per letter).
const TYPING_PAUSE: f64 = 0.75;
const ROW_H: f32 = 28.0;
/// The most rows of one group.
const CAP: usize = 6;

#[derive(Default)]
pub struct SearchState {
    pub text: String,
    /// The row Enter takes.
    sel: usize,
    /// Ctrl+F: take the keyboard.
    pub focus: bool,
    /// An arrow moved the choice: the list follows it once.
    moved: bool,
    /// The field had the keyboard last frame (egui takes it away on Escape before anything is drawn).
    pub held: bool,
    /// When the last letter was typed, while its Freesound search has not started.
    typed: Option<f64>,
}

#[derive(Clone)]
pub enum Pick {
    Do(Action),
    /// On the selected blocks.
    Blocks(Vec<(usize, usize)>, bubble::Act),
    /// On the selected track.
    Track(bubble::Act),
    Song(PathBuf),
    Preset(String),
    Bank(u8),
    Sound(Box<Hit>),
}

pub struct Found {
    pub group: &'static str,
    pub label: String,
    /// Said at the right, and searched with the label.
    pub context: String,
    pub pick: Pick,
}

/// Scrolls to the row just added.
fn show_row(ui: &mut Ui) {
    let y = ui.cursor().top();
    ui.scroll_to_rect(Rect::from_x_y_ranges(ui.max_rect().x_range(), y - ROW_H..=y), None);
}

/// The menu entries of `items`, submenus included.
fn entries<'a>(items: &'a [Item], context: &str, out: &mut Vec<(&'a str, String, &'a Action)>) {
    for i in items {
        match i {
            Item::Do(label, a) => out.push((label, context.to_string(), a)),
            Item::Sub(name, inner) => entries(inner, name, out),
            Item::Sep => {}
        }
    }
}

impl App {
    /// The field. True while it holds something: the results then take the place of the songs.
    pub(super) fn search_field(&mut self, ui: &mut Ui, rect: Rect) -> bool {
        let id = ui.make_persistent_id("search");
        let focused = ui.memory(|m| m.has_focus(id));
        let (mut enter, mut moved) = (false, 0isize);
        if focused {
            ui.input_mut(|i| {
                enter = i.consume_key(Modifiers::NONE, Key::Enter);
                moved = i.count_and_consume_key(Modifiers::NONE, Key::ArrowDown) as isize - i.count_and_consume_key(Modifiers::NONE, Key::ArrowUp) as isize;
            });
        }
        let edit = text_field(ui, id, &mut self.search.text).hint_text("Search").desired_width(rect.width()).min_size(rect.size()).prefix("      "); // room for the magnifier
        let field = ui.put(rect, edit);
        let c = pos2(rect.left() + 14.0, rect.center().y - 1.0);
        ui.painter().circle_stroke(c, 4.5, Stroke::new(1.4, MUTED));
        ui.painter().line_segment([c + vec2(3.2, 3.2), c + vec2(6.5, 6.5)], Stroke::new(1.4, MUTED));
        if std::mem::take(&mut self.search.focus) {
            field.request_focus();
            select_all(ui.ctx(), id, self.search.text.chars().count());
        }
        self.search.held = field.has_focus();
        let now = ui.input(|i| i.time);
        if field.changed() {
            self.search.sel = 0;
            self.search.typed = Some(now);
        }
        if self.search.text.trim().is_empty() {
            self.search.typed = None;
            self.sfx_search("");
            return false;
        }
        let found = self.found();
        if let Some(at) = self.search.typed {
            // Enter with nothing else to take does not wait.
            let at_once = enter && found.iter().all(|f| matches!(f.pick, Pick::Sound(_)));
            if at_once || now - at >= TYPING_PAUSE {
                self.search.typed = None;
                let text = self.search.text.clone();
                self.sfx_search(&text);
                enter &= !at_once;
            } else {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(TYPING_PAUSE - (now - at)));
            }
        }
        self.search.moved |= moved != 0;
        self.search.sel = (self.search.sel as isize + moved).clamp(0, found.len().saturating_sub(1) as isize) as usize;
        if enter && let Some(f) = found.get(self.search.sel) {
            self.take(f.pick.clone());
        }
        !self.search.text.is_empty()
    }

    /// Tests: Freesound results without a search, on screen.
    #[cfg(test)]
    pub fn set_results(&mut self, hits: Vec<Hit>) {
        self.search.text = "zzz".into();
        self.sfx.set_results(hits);
    }

    /// What the field's text finds, by group.
    pub(super) fn found(&self) -> Vec<Found> {
        let q = Query::new(&self.search.text);
        let mut out = Vec::new();
        if q.is_empty() {
            return out;
        }
        let add = |out: &mut Vec<Found>, group: &'static str, cap: usize, label: &str, context: &str, pick: Pick| {
            if out.iter().filter(|f: &&Found| f.group == group).count() < cap && q.matches(&format!("{label} {context}")) {
                out.push(Found { group, label: label.to_string(), context: context.to_string(), pick });
            }
        };
        let blocks = self.doc.as_ref().filter(|d| !d.temp).map_or_else(Vec::new, |d| wave::selected_blocks(d.ed.project(), &d.wave.sel));
        let block = blocks.first().and_then(|&(t, i)| Some(self.doc.as_ref()?.ed.project().tracks.get(t)?.blocks.get(i)?.label()));

        // The commands: what the menus offer right now, and the selected blocks' bubble.
        let mut menus = vec![(Self::gear_items(), "")];
        if let Some((i, _)) = self.selected_track() {
            menus.push((Self::head_items(i), "track"));
        }
        menus.push((Self::ruler_items(), ""));
        menus.push((self.timeline_items(), ""));
        if let Some(dir) = &self.session {
            menus.push((Self::song_items(dir.clone()), "song"));
        }
        let mut commands = Vec::new();
        for (items, context) in &menus {
            entries(items, context, &mut commands);
        }
        // Buttons and keys that no menu lists.
        let buttons = [("Record", Action::Record), ("Save", Action::Save), ("Save selection", Action::SaveSelection), ("Undo", Action::Undo), ("Redo", Action::Redo), ("Settings", Action::Settings)];
        commands.extend(buttons.iter().map(|(label, a)| (*label, String::new(), a)));
        let mut seen: Vec<&Action> = Vec::new();
        for (label, context, a) in commands {
            if self.blocked(a).is_none() && !seen.contains(&a) {
                seen.push(a);
                add(&mut out, "Do", CAP, label, &context, Pick::Do(a.clone()));
            }
        }
        if !blocks.is_empty() {
            for (id, label) in bubble::ACTIONS {
                let pick = match (id, Action::from_id(id)) {
                    (_, Some(a)) if self.blocked(&a).is_none() && !seen.contains(&&a) => Pick::Do(a),
                    ("duplicate", _) => Pick::Blocks(blocks.clone(), bubble::Act::Duplicate),
                    ("reverse", _) => Pick::Blocks(blocks.clone(), bubble::Act::Reverse),
                    ("to-sound", _) if !self.busy() && self.any_block(&blocks, |b| b.notes().is_some()) => Pick::Blocks(blocks.clone(), bubble::Act::ToSound),
                    ("to-notes", _) if !self.busy() && self.any_block(&blocks, |b| b.frozen().is_some()) => Pick::Blocks(blocks.clone(), bubble::Act::ToNotes),
                    ("sound", _) if blocks.len() == 1 => Pick::Blocks(blocks.clone(), bubble::Act::UseAsSound),
                    _ => continue,
                };
                add(&mut out, "Do", CAP, label, "block", pick);
            }
        }

        // The effects: on the selected block, else on the selected track.
        if let Some(name) = &block {
            for key in effects::LIST.into_iter().chain(effects::CLEAN_UP) {
                if let Some(e) = effects::find(key) {
                    add(&mut out, "Effects", 4, e.name(), &format!("on {name}"), Pick::Blocks(blocks.clone(), bubble::Act::Add(key)));
                }
            }
        } else if let Some((_, t)) = self.selected_track() {
            for key in effects::offered_on(t) {
                if let Some(e) = effects::find(key) {
                    add(&mut out, "Effects", 4, e.name(), &format!("on {}", t.name), Pick::Track(bubble::Act::Add(key)));
                }
            }
        }

        if self.blocked(&Action::NewSong).is_none() {
            for s in self.songs.iter().filter(|s| self.session.as_deref() != Some(s.dir.as_path())) {
                add(&mut out, "Songs", CAP, &s.name, "", Pick::Song(s.dir.clone()));
            }
        }
        for p in &self.instr.lib.presets {
            add(&mut out, "Instruments", CAP, &p.name, &p.group, Pick::Preset(p.name.clone()));
        }
        for &v in gm::list() {
            add(&mut out, "Sounds", CAP, gm::name(v as f32), gm::group(v), Pick::Bank(v));
        }
        for h in &self.sfx.hits {
            out.push(Found { group: "Freesound", label: h.name.clone(), context: String::new(), pick: Pick::Sound(Box::new(h.clone())) });
        }
        out
    }

    fn any_block(&self, picks: &[(usize, usize)], f: impl Fn(&Block) -> bool) -> bool {
        self.doc.as_ref().is_some_and(|d| picks.iter().filter_map(|&(t, i)| d.ed.project().tracks.get(t)?.blocks.get(i)).any(f))
    }

    /// Uses one result. A Freesound sound is added and the results stay; anything else closes the search.
    fn take(&mut self, pick: Pick) {
        if let Pick::Sound(h) = pick {
            let at = self.doc.as_ref().map_or(0, |d| d.wave.playhead);
            let into = self.selected_track().filter(|_| self.has_sound()).map(|(_, t)| t.id);
            return self.sfx_add(&h, into, at);
        }
        self.search.text.clear();
        self.ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        match pick {
            Pick::Do(a) => self.queue.push(a),
            Pick::Blocks(picks, act) => self.block_act(&picks, act),
            Pick::Track(act) => self.track_fx_act(act),
            Pick::Song(dir) => self.queue.push(Action::SwitchSong(dir)),
            Pick::Preset(name) => {
                if self.playable_track() {
                    self.pick_preset(name);
                }
            }
            Pick::Bank(v) => {
                if self.playable_track() {
                    self.pick_instrument(v);
                }
            }
            Pick::Sound(_) => {}
        }
    }

    /// The results, in the place of the songs.
    pub(super) fn search_results(&mut self, ui: &mut Ui) {
        let found = self.found();
        let mut taken = None;
        // Only the arrows scroll to the chosen row: the wheel stays free otherwise.
        let reveal = std::mem::take(&mut self.search.moved);
        #[cfg(test)]
        self.sfx.rows.clear();
        let busy = self.sfx.search.is_some() || self.search.typed.is_some() && !self.settings.freesound_key.trim().is_empty();
        egui::ScrollArea::vertical().id_salt("search-results").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut group = "";
            for (i, f) in found.iter().enumerate() {
                if f.group != group {
                    group = f.group;
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
                    ui.painter().text(pos2(r.left() + PAD, r.bottom() - 4.0), Align2::LEFT_BOTTOM, group, semibold(11.0), SECTION);
                }
                let chosen = i == self.search.sel;
                if let Pick::Sound(h) = &f.pick {
                    self.sfx_row(ui, h, chosen);
                    if chosen && reveal {
                        show_row(ui);
                    }
                    continue;
                }
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &f.label));
                if chosen {
                    ui.painter().rect_filled(r, 0, SELECTED);
                } else if resp.hovered() {
                    ui.painter().rect_filled(r, 0, HOVER_WASH);
                }
                // The label first; its context takes what is left.
                let line = |text: &str, size: f32, color, width: f32| {
                    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), FontId::proportional(size), color);
                    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
                    ui.painter().layout_job(job)
                };
                let label = line(&f.label, 13.0, TEXT, r.width() - 2.0 * PAD);
                let left = r.width() - 2.0 * PAD - label.size().x - 10.0;
                ui.painter().galley(pos2(r.left() + PAD, r.center().y - label.size().y / 2.0), label, TEXT);
                if left > 24.0 && !f.context.is_empty() {
                    let c = line(&f.context, 12.0, FAINT, left);
                    ui.painter().galley(pos2(r.right() - PAD - c.size().x, r.center().y - c.size().y / 2.0), c, FAINT);
                }
                if chosen && reveal {
                    show_row(ui);
                }
                if resp.clicked() {
                    taken = Some(f.pick.clone());
                }
            }
            if found.is_empty() || busy {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::hover());
                ui.painter().text(pos2(r.left() + PAD, r.center().y), Align2::LEFT_CENTER, if busy { "Searching…" } else { "Nothing found" }, FontId::proportional(12.0), FAINT);
            }
        });
        if let Some(pick) = taken {
            self.take(pick);
        }
    }

    /// Ctrl+F: the search field, ready to type (the panel unfolds).
    pub(super) fn show_search(&mut self) {
        self.show_songs();
        self.search.focus = true;
    }

    /// A track an instrument can go on, selected: the selected one unless it holds audio, else a new one. False when nothing may change now.
    fn playable_track(&mut self) -> bool {
        if self.selected_track().is_some_and(|(_, t)| t.blocks.iter().all(|b| b.notes().is_some())) {
            return true;
        }
        let Some(d) = &self.doc else { return false };
        if d.temp || d.ed.project().tracks.is_empty() {
            self.add_first_track();
            return self.selected_track().is_some();
        }
        if d.ed.is_locked() || self.recording() {
            self.set_status("Wait for the current task to finish.");
            return false;
        }
        let n = d.ed.project().tracks.len();
        let add = crate::core::edit::add_track(d.ed.project(), n);
        let id = add.project.tracks[n].id;
        self.apply(add);
        if let Some(d) = &mut self.doc {
            d.wave.track = id;
        }
        true
    }
}

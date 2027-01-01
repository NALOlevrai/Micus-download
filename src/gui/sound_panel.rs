//! The right panel, following the selected track: its colour and name; the sound's button and star (then the sample's waveform when
//! there is one) and the knobs in the groups of `LAYOUT`, all one size; its effects are one line under the sound's button, that opens. A track of audio alone
//! shows its effects or its blocks' (the bubble's rows), and the sound under them only while something plays it. While the microphone is the input, the VOICE or the VOICE NOTES section is pinned under all that, which scrolls above it; the
//! ARPEGGIO section is while the gamepad is the input. Settings come from the table in `core/instrument/params.rs`. The list of sounds covers the panel (prototype/sound-menu.html, B);
//! the star's inline name (Instr-Save.png); the strip it folds to (Instr-Folded.png).

use super::{
    bubble::{self, fit},
    fx_rows,
    wave::selected_blocks,
    inputs::{self, control_rect, mic, row_label, Feel},
    instruments::{Instr, ListState, Rename, Save},
    songs_panel::{self, icon_button},
    theme::*,
    App,
};
use crate::core::effects::{self, chain::BlockFx, VoiceSet, VOICE_KNOBS, VOICE_STYLES, VOICE_STYLES_SHOWN};
use crate::core::instrument::{
    gm,
    pad::{self, ArpStyle, Grid, COLS, HEIGHTS},
    params::{index, Param, Sound, PARAMS},
    preset::{Library, Preset},
    sample::{Samples, State},
    Instrument,
};
use eframe::egui::{self, pos2, style::ScrollAnimation, vec2, Align, Align2, Button, Color32, FontId, Frame, Key, Painter, Panel, Popup, Pos2, Rect, RectAlign, RichText, ScrollArea, Sense, Shape, Stroke, Ui, UiBuilder};
use std::f32::consts::FRAC_PI_2;

pub const WIDTH: f32 = 300.0;
/// The least the strip needs between the two side panels for a gamepad one can read: with less this panel is folded until it is asked for.
const MIDDLE_MIN: f32 = 620.0;
/// The title of a part of the panel.
const HEAD_H: f32 = 24.0;
/// The knobs always under the square.
const QUICK: [&str; 8] = ["volume", "octave", "attack", "drive", "vibrato", "chorus", "echo", "reverb"];
/// The knobs under "More", top to bottom: title, then its setting ids, `PER_ROW` to a row from the left.
const LAYOUT: [(&str, &[&str]); 4] = [
    ("Main", &["brightness", "resonance", "clarity"]),
    ("Envelope", &["decay", "sustain", "release", "bend", "movement", "fenv", "bloom"]),
    ("Movement", &["tremolo", "glide"]),
    ("Character", &["shape", "metal", "ratio", "noise", "unison", "width", "sub", "vowel"]),
];
/// Height of the dark/bright, short/long square.
const SQUARE_H: f32 = 110.0;
/// The one grid of the panel's knobs, and the VOICE section's.
const PER_ROW: usize = 4;
const VOICE_PER_ROW: usize = 5;

/// What the panel asks for; `App::sound_panel` carries it out after drawing.
enum Ev {
    /// Setting number, value: while a knob moves.
    Set(usize, f32),
    /// A slider was let go: one undo step.
    End,
    /// A voice style picked in its list: all the track's VOICE knobs go to that style's (one undo step).
    VoiceStyle(usize),
    /// VOICE knob number (`VOICE_KNOBS`), value: while it moves.
    Voice(usize, f32),
    /// The microphone's settings; `true`: once Tune is let go or Monitor clicked.
    Feel(Feel, bool),
    /// The gamepad's cascade: while a knob or a drawing moves.
    Arp(ArpStyle),
    Preset(String),
    ToggleList,
    /// A raw instrument was picked in the list.
    Instrument(u8),
    /// "Drop a sample" was clicked.
    ChooseSample,
    /// Every setting back to the preset's (or the defaults').
    Reset,
    ToggleSave,
    CommitSave(String),
    CancelSave,
    Rename(String, String),
    Delete(String),
    Fold,
    /// "More" opens or shuts.
    More,
    /// What a row of the Effects section asked for, about the whole track (`true`) or about `picks`.
    Fx(bool, bubble::Act),
    /// The side of `Track | Block`.
    FxSide(usize),
}

fn star(p: &Painter, c: Pos2, size: f32, color: Color32, filled: bool) {
    let pts: Vec<Pos2> = (0..10)
        .map(|i| {
            let r = size * if i % 2 == 0 { 1.0 } else { 0.44 };
            let a = -FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
            c + vec2(a.cos(), a.sin()) * r
        })
        .collect();
    p.add(Shape::convex_polygon(pts, if filled { color } else { Color32::TRANSPARENT }, Stroke::new(1.3, color)));
}

/// The look of a list's line, its text `x` from the left: grey when it is the current one.
fn list_row(ui: &Ui, r: Rect, x: f32, name: &str, current: bool, hovered: bool) {
    if current || hovered {
        ui.painter().rect_filled(r, 0, if current { SELECTED } else { ROW_HOVER });
    }
    ui.painter().text(pos2(r.left() + x, r.center().y), Align2::LEFT_CENTER, name, FontId::proportional(13.0), TEXT);
}

/// The text of a line of the sound list, right of a star or a fold arrow at the margin.
const NAME_X: f32 = PAD + 16.0;
/// Height of a big title of the sound list, and of its "Drop a sample" with the gaps around it.
const BIG_H: f32 = 28.0;
const DROP_H: f32 = 54.0;
/// With less than this under the search box, "Drop a sample" is at the end of the list instead of under it.
const DROP_ROOM: f32 = 220.0;

/// A big title of the sound list, in `r`.
fn big_title(ui: &Ui, r: Rect, name: &str) {
    ui.painter().text(pos2(r.left() + PAD, r.center().y), Align2::LEFT_CENTER, name, semibold(13.0), TEXT);
}

/// The next line of the sound list. The sound that plays is brought in sight when the list opens (`fresh`).
fn sound_row(ui: &mut Ui, id: &str, name: &str, current: bool, fresh: bool) -> (Rect, egui::Response) {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), LIST_ROW_H), Sense::click());
    mark(ui, &format!("{id}:{name}"), r);
    if ui.is_rect_visible(r) {
        list_row(ui, r, NAME_X, name, current, resp.hovered());
    }
    if current && fresh {
        ui.scroll_to_rect_animation(r, Some(Align::Center), ScrollAnimation::none());
    }
    (r, resp)
}

/// The title of a family of the sound list.
fn family_title(ui: &mut Ui, name: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), LIST_ROW_H), Sense::hover());
    ui.painter().text(pos2(r.left() + PAD, r.center().y + 2.0), Align2::LEFT_CENTER, name, semibold(11.0), SECTION);
}

/// "Drop a sample", the list's last line: a click chooses the file (a drop works anywhere on the panel).
fn drop_row(ui: &mut Ui, out: &mut Vec<Ev>) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), DROP_H), Sense::hover());
    let r = Rect::from_min_size(r.min + vec2(PAD, 8.0), vec2(r.width() - 2.0 * PAD, CONTROL_H));
    mark(ui, "drop", r);
    let resp = ui.interact(r, ui.make_persistent_id("drop-sample"), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(r, RADIUS, BUTTON);
    }
    dashed_rect(ui.painter(), r, if resp.hovered() { MUTED } else { BORDER_STRONG });
    ui.painter().text(r.center(), Align2::CENTER_CENTER, "Drop a sample", FontId::proportional(13.0), if resp.hovered() { TEXT } else { MUTED });
    if resp.clicked() {
        out.push(Ev::ChooseSample);
    }
}

/// The list of every sound (it stays open, the keyboard plays; the arrows go up and down it): My sounds (a right-click offers Rename and Delete), the Micus sounds by family, the raw
/// instruments by folded family and "Drop a sample". `preset` or `raw` is the one that plays. Finding one by name is the app's one search.
fn sound_list(ui: &mut Ui, lib: &Library, st: &mut ListState, preset: Option<&str>, raw: Option<u8>, out: &mut Vec<Ev>) {
    let fresh = std::mem::take(&mut st.fresh);
    // Every line drawn, in order, for the arrows.
    let mut lines: Vec<(bool, Ev)> = Vec::new();
    let drop_under = ui.available_height() > DROP_ROOM;
    let room = ui.available_height() - if drop_under { DROP_H } else { 0.0 };
    let mut area = ScrollArea::vertical().auto_shrink([false, false]).max_height(room);
    if fresh {
        area = area.vertical_scroll_offset(0.0);
    }
    area.show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let (mine, made): (Vec<&Preset>, Vec<&Preset>) = lib.presets.iter().partition(|p| p.mine);
        for (title, presets) in [("My sounds", &mine), ("Micus sounds", &made)] {
            if presets.is_empty() {
                continue;
            }
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), BIG_H), Sense::hover());
            big_title(ui, r, title);
            let mut family = "";
            for p in presets {
                if !p.mine && family != p.group {
                    family = &p.group;
                    family_title(ui, family);
                }
                if p.mine && st.rename.as_ref().is_some_and(|x| x.old == p.name) {
                    rename_row(ui, &mut st.rename, out);
                    continue;
                }
                let (r, resp) = sound_row(ui, "sound", &p.name, preset == Some(&p.name), fresh);
                lines.push((preset == Some(&p.name), Ev::Preset(p.name.clone())));
                if resp.clicked() {
                    out.push(Ev::Preset(p.name.clone()));
                }
                if p.mine {
                    star(ui.painter(), pos2(r.left() + PAD + 5.0, r.center().y), 5.5, accent(ui), true);
                    resp.context_menu(|ui| {
                        ui.set_min_width(110.0);
                        if ui.button("Rename").clicked() {
                            st.rename = Some(Rename { old: p.name.clone(), text: p.name.clone(), fresh: true });
                            ui.close();
                        }
                        if ui.add(Button::new(RichText::new("Delete").color(CLIP))).clicked() {
                            out.push(Ev::Delete(p.name.clone()));
                            ui.close();
                        }
                    });
                }
            }
        }
        {
            ui.add_space(8.0);
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), BIG_H), Sense::hover());
            mark(ui, "raw-title", r);
            big_title(ui, r, "Raw instruments");
            for family in gm::list().chunk_by(|a, b| gm::group(*a) == gm::group(*b)) {
                if !fold_row(ui, gm::group(family[0]), &mut st.open) {
                    continue;
                }
                for &v in family {
                    let (r, resp) = sound_row(ui, "raw", gm::name(v as f32), raw == Some(v), fresh);
                    ui.painter().text(pos2(r.right() - PAD, r.center().y), Align2::RIGHT_CENTER, "raw", FontId::proportional(11.0), MUTED);
                    lines.push((raw == Some(v), Ev::Instrument(v)));
                    if resp.clicked() {
                        out.push(Ev::Instrument(v));
                    }
                }
            }
        }
        if !drop_under {
            drop_row(ui, out);
        }
    });
    if drop_under {
        drop_row(ui, out);
    }
    let step = std::mem::take(&mut st.step);
    if step != 0 && !lines.is_empty() {
        let now = lines.iter().position(|l| l.0);
        let to = now.map_or(0, |i| (i as isize + step).clamp(0, lines.len() as isize - 1) as usize);
        if now != Some(to) {
            out.push(lines.swap_remove(to).1);
            st.fresh = true; // in sight next frame
        }
    }
}

/// The line of a My sound while its name is typed.
fn rename_row(ui: &mut Ui, rename: &mut Option<Rename>, out: &mut Vec<Ev>) {
    let Some(x) = rename else { return };
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), LIST_ROW_H), Sense::hover());
    let tid = ui.make_persistent_id("rename-sound");
    let field = ui.put(r.with_min_x(r.left() + NAME_X - 8.0).with_max_x(r.right() - PAD).shrink2(vec2(0.0, 1.0)), text_field(ui, tid, &mut x.text).font(FontId::proportional(13.0)));
    if x.fresh {
        field.request_focus();
        x.fresh = false;
        select_all(ui.ctx(), tid, x.text.chars().count());
    }
    let esc = ui.input(|i| i.key_pressed(Key::Escape));
    if (field.lost_focus() || esc) && let Some(x) = rename.take().filter(|x| !esc && x.text.trim() != x.old) {
        out.push(Ev::Rename(x.old, x.text));
    }
}

/// The line of a family of raw instruments: a click folds or unfolds it. Returns whether it is open.
fn fold_row(ui: &mut Ui, name: &'static str, open: &mut Vec<&'static str>) -> bool {
    let shown = open.contains(&name);
    if fold_line(ui, &format!("family:{name}"), name, shown) {
        match open.iter().position(|g| *g == name) {
            Some(i) => drop(open.remove(i)),
            None => open.push(name),
        }
    }
    open.contains(&name)
}

/// A line that opens and shuts what is under it: true when it is clicked.
fn fold_line(ui: &mut Ui, id: &str, name: &str, shown: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), LIST_ROW_H), Sense::click());
    mark(ui, id, r);
    list_row(ui, r, NAME_X, name, false, resp.hovered());
    let c = pos2(r.left() + PAD + 5.0, r.center().y);
    if shown {
        drop_arrow(ui.painter(), c);
    } else {
        ui.painter().add(Shape::convex_polygon(vec![c + vec2(-2.5, -4.0), c + vec2(2.5, 0.0), c + vec2(-2.5, 4.0)], MUTED, Stroke::NONE));
    }
    resp.clicked()
}

/// A knob's cell: its dial, then its name (the value while it is touched). One size for every knob.
const KNOB_H: f32 = 58.0;
const KNOB_R: f32 = 16.0;

/// Tests: where a control was drawn (see `ctl`).
#[derive(Clone, Copy)]
struct Ctl(#[cfg_attr(not(test), allow(dead_code))] Rect);

fn mark(ui: &Ui, id: &str, r: Rect) {
    if cfg!(test) {
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::NULL.with(("ctl", id)), Ctl(r)));
    }
}

/// Tests: where the control `id` (a setting's id, "name", "star", "wave"...) was drawn last frame.
#[cfg(test)]
pub fn ctl(ctx: &egui::Context, id: &str) -> Option<Rect> {
    ctx.data(|d| d.get_temp::<Ctl>(egui::Id::NULL.with(("ctl", id)))).map(|c| c.0)
}

/// One knob of radius `kr` (the shared `theme::knob`).
fn knob(ui: &mut Ui, cell: Rect, kr: f32, i: usize, p: &Param, sound: &Sound, out: &mut Vec<Ev>) {
    let c = pos2(cell.center().x, cell.top() + kr + 4.0);
    let (v, t) = (sound.0[i], p.to_pos(sound.0[i]));
    let step = p.step() / (p.max - p.min);
    let turn = super::theme::knob(ui, ui.make_persistent_id(("knob", p.id)), c, kr, step, "", "", Dial { t, accent: accent(ui), lit: false, idle: false });
    mark(ui, p.id, turn.rect);
    if turn.reset {
        out.push(Ev::Set(i, p.default));
    } else if let Some(x) = turn.to {
        let nv = p.clamp(p.from_pos(x));
        if (nv - v).abs() > f32::EPSILON {
            out.push(Ev::Set(i, nv));
        }
    }
    if turn.end {
        out.push(Ev::End);
    }
    let (text, color) = if turn.lit { (p.show(v), TEXT) } else { (p.label.to_string(), MUTED) };
    ui.painter().text(pos2(cell.center().x, cell.top() + 2.0 * kr + 16.0), Align2::CENTER_CENTER, text, FontId::proportional(11.0), color);
}

/// Where a sound is in the square: dark to bright (Brightness), short to long (Decay and Release, as far along their knobs).
fn place(s: &Sound) -> (f32, f32) {
    let t = |id| PARAMS[index(id)].to_pos(s.0[index(id)]);
    (t("brightness"), (t("decay") + t("release")) / 2.0)
}

/// The settings that take the sound to `to`: Brightness, and Decay and Release both moved by as much. Each is worked out from `from`, the
/// sound as the drag began, so coming back gives it back exactly. Only what differs from `now` is written.
fn moved(from: &Sound, now: &Sound, to: (f32, f32)) -> Vec<(usize, f32)> {
    let at = place(from);
    let (dx, dy) = (to.0 - at.0, to.1 - at.1);
    [("brightness", dx), ("decay", dy), ("release", dy)]
        .into_iter()
        .filter_map(|(id, d)| {
            let (i, p) = (index(id), &PARAMS[index(id)]);
            let v = if d.abs() > 0.002 { p.from_pos(p.to_pos(from.0[i]) + d) } else { from.0[i] };
            (v != now.0[i]).then_some((i, v))
        })
        .collect()
}

/// The square: one point to drag, a ring where the sound started (`base`); a middle click goes back there.
fn square(ui: &mut Ui, sound: &Sound, base: &Sound, out: &mut Vec<Ev>) {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), SQUARE_H + 10.0), Sense::hover());
    let r = row.shrink2(vec2(PAD, 5.0));
    mark(ui, "square", r);
    let resp = ui.interact(r, ui.make_persistent_id("square"), Sense::click_and_drag());
    let inner = r.shrink2(vec2(54.0, 19.0)); // the point never covers a word
    let spot = |(x, y): (f32, f32)| pos2(inner.left() + x * inner.width(), inner.bottom() - y * inner.height());
    let p = ui.painter();
    p.rect_filled(r, RADIUS, CANVAS);
    p.rect_stroke(r, RADIUS, Stroke::new(1.0, BORDER_STRONG), egui::StrokeKind::Inside);
    p.hline(r.left() + 46.0..=r.right() - 52.0, r.center().y, Stroke::new(1.0, BORDER));
    p.vline(r.center().x, r.top() + 20.0..=r.bottom() - 20.0, Stroke::new(1.0, BORDER));
    for (at, align, word) in [(r.center_top() + vec2(0.0, 5.0), Align2::CENTER_TOP, "Long"), (r.center_bottom() - vec2(0.0, 5.0), Align2::CENTER_BOTTOM, "Short"), (r.left_center() + vec2(9.0, 0.0), Align2::LEFT_CENTER, "Dark"), (r.right_center() - vec2(9.0, 0.0), Align2::RIGHT_CENTER, "Bright")] {
        p.text(at, align, word, FontId::proportional(11.0), MUTED);
    }
    p.circle_stroke(spot(place(base)), 5.0, Stroke::new(1.2, MUTED));
    p.circle_filled(spot(place(sound)), 8.0, accent(ui));
    if resp.middle_clicked() {
        for id in ["brightness", "decay", "release"] {
            let i = index(id);
            out.push(Ev::Set(i, base.0[i]));
        }
        out.push(Ev::End);
        return;
    }
    let held = resp.dragged_by(egui::PointerButton::Primary) || resp.drag_stopped_by(egui::PointerButton::Primary) || resp.clicked();
    let start = resp.id.with("start");
    if !held {
        ui.data_mut(|d| d.remove::<Sound>(start));
    }
    if let Some(at) = resp.interact_pointer_pos().filter(|_| held) {
        let from = ui.data_mut(|d| *d.get_temp_mut_or_insert_with(start, || *sound));
        let to = (((at.x - inner.left()) / inner.width()).clamp(0.0, 1.0), ((inner.bottom() - at.y) / inner.height()).clamp(0.0, 1.0));
        out.extend(moved(&from, sound, to).into_iter().map(|(i, v)| Ev::Set(i, v)));
    }
    if resp.clicked() || resp.drag_stopped() {
        out.push(Ev::End);
    }
}

/// The title of a part of the panel, with a thin line to the right edge: the same gap above and below each one.
fn section_title(ui: &mut Ui, name: &str) {
    section_title_and(ui, name, 0.0);
}

/// The same, its line ending `room` earlier. Returns the end of the row, between the margins.
fn section_title_and(ui: &mut Ui, name: &str, room: f32) -> Pos2 {
    let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEAD_H), Sense::hover());
    let y = head.center().y + 2.0;
    let r = ui.painter().text(pos2(head.left() + PAD, y), Align2::LEFT_CENTER, name, semibold(11.0), SECTION);
    ui.painter().hline(r.right() + 8.0..=head.right() - PAD - room, y, Stroke::new(1.0, BORDER_STRONG));
    pos2(head.right() - PAD, y)
}

/// The title of the microphone's section, Voice or Notes, with the Monitor button at its end.
fn mic_title(ui: &mut Ui, name: &str, feel: Feel, out: &mut Vec<Ev>) {
    const SIDE: f32 = 22.0;
    let end = section_title_and(ui, name, SIDE + 8.0);
    if mic::monitor_button(ui, Rect::from_center_size(end - vec2(SIDE / 2.0, 0.0), vec2(SIDE, SIDE)), feel.monitor) {
        out.push(Ev::Feel(Feel { monitor: !feel.monitor, ..feel }, true));
    }
}

/// Cell `k` of a knob row `r`.
fn cell(r: Rect, k: usize) -> Rect {
    cell_of(r, k, PER_ROW)
}

/// Cell `k` of a row of `per` knobs.
fn cell_of(r: Rect, k: usize, per: usize) -> Rect {
    let w = (r.width() - 2.0 * PAD) / per as f32;
    Rect::from_min_size(pos2(r.left() + PAD + k as f32 * w, r.top()), vec2(w, KNOB_H))
}

/// Knobs on the grid (see `QUICK` and `LAYOUT`), under their title if they have one: those that would do nothing for this sound
/// are not there. Adds where each row ends to `ends`.
fn knob_group(ui: &mut Ui, name: &str, ids: &[&str], sound: &Sound, ends: &mut Vec<f32>, out: &mut Vec<Ev>) {
    let ids: Vec<&str> = ids.iter().copied().filter(|id| !sound.idle(&PARAMS[index(id)])).collect();
    if !name.is_empty() && !ids.is_empty() {
        section_title(ui, name);
    }
    for row in ids.chunks(PER_ROW) {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), KNOB_H), Sense::hover());
        for (k, id) in row.iter().enumerate() {
            let i = index(id);
            knob(ui, cell(r, k), KNOB_R, i, &PARAMS[i], sound, out);
        }
        ends.push(r.bottom() - ui.min_rect().top());
    }
}

/// Height of the VOICE section: its title, the style's button and the rows of knobs.
const VOICE_H: f32 = HEAD_H + PIN_ROW + KNOB_H * (VOICE_KNOBS.len() / VOICE_PER_ROW) as f32;
/// Height of the ARPEGGIO section: its title, Preset, the grid and the knobs.
const ARP_H: f32 = HEAD_H + PIN_ROW + GRID_ROW + KNOB_H;
/// Height of the VOICE NOTES section: its title and Tune.
const NOTES_H: f32 = HEAD_H + KNOB_H;
/// Of the row of its grid, the least it gives to the knobs above it, and the size of a note.
const GRID_ROW: f32 = 140.0;
const GRID_LEAST: f32 = 120.0;
const GRID_DOT: f32 = 6.5;
/// A row that holds a button.
const PIN_ROW: f32 = 42.0;
/// A section that would take more than this share of the panel is not pinned: it comes last and scrolls with the rest.
const PIN_SHARE: f32 = 0.6;

/// The next row that holds a button: its place, all the width between the margins.
fn pin_row(ui: &mut Ui) -> Rect {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), PIN_ROW), Sense::hover());
    Rect::from_min_size(r.min + vec2(PAD, 4.0), vec2(r.width() - 2.0 * PAD, CONTROL_H))
}

/// A button of a pinned section that lists the `shown` ones of `names`; `now` is the chosen one. `tiny` draws at the right
/// of each line, in the colour given. Returns the one picked.
fn pin_list(ui: &mut Ui, btn: Rect, id: &str, names: &[&str], shown: impl IntoIterator<Item = usize>, now: usize, tiny: impl Fn(&Painter, Rect, usize, Color32)) -> Option<usize> {
    mark(ui, id, btn);
    let resp = drop_button(ui, btn, id, names[now]);
    // Over the panel: the section sits at the bottom of the window. Escape, a click outside or a pick closes it.
    let w = btn.width() - 2.0 * (ui.spacing().menu_margin.leftf() + 1.0);
    let mut picked = None;
    let lit = accent(ui); // the popup does not have it
    Popup::menu(&resp).align(RectAlign::TOP_START).width(w).show(|ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        for i in shown {
            let (r, resp) = ui.allocate_exact_size(vec2(w, LIST_ROW_H), Sense::click());
            mark(ui, &format!("{id}:{i}"), r);
            list_row(ui, r, 6.0, names[i], i == now, resp.hovered());
            tiny(ui.painter(), r, i, if i == now { lit } else { MUTED });
            if resp.clicked() {
                picked = Some(i);
            }
        }
    });
    picked
}

/// A press on the arpeggio's grid.
#[derive(Clone, Copy)]
struct GridDrag {
    /// The column its note starts in, and whether it holds its end.
    note: usize,
    end: bool,
    /// The column and the height it was last on, and whether it changed the drawing.
    last: (usize, u8),
    moved: bool,
}

/// The arpeggio's grid: a press or a drag places notes, a click on one removes it, its end is dragged. `playing`: the column that sounds.
/// Returns whether a gesture ended.
fn arp_grid(ui: &mut Ui, height: f32, style: &mut ArpStyle, playing: Option<u8>) -> bool {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let r = row.shrink2(vec2(PAD, 4.0));
    let id = ui.make_persistent_id("arp-grid");
    let resp = ui.interact(r, id, Sense::click_and_drag());
    mark(ui, "arp-grid", r);
    let mut grid = style.grid();
    let shape = grid; // where its columns are: no gesture changes that
    let (w, h) = (r.width() / COLS as f32, r.height() / HEIGHTS as f32);
    let x = |c: usize| r.left() + shape.start(c) as f32 * w;
    // As far into every column: the lines are as far apart as the notes in time.
    let inset = (x(1) - x(0)).min(x(2) - x(1)) / 2.0;
    let dot = |c: usize, n: u8| pos2(x(c) + inset, r.bottom() - (n as f32 + 0.5) * h);
    // The cell at `p`, the note there and whether its end is.
    let spot = |g: &Grid, p: Pos2| {
        let c = (0..COLS).rev().find(|c| x(*c) <= p.x).unwrap_or(0);
        let n = ((r.bottom() - p.y) / h).clamp(0.0, HEIGHTS as f32 - 1.0) as u8;
        let on = g.note(c).filter(|note| note.1 == n).map(|note| note.0);
        ((c, n), on, on.is_some_and(|from| p.x > (x(g.end(c)) - 9.5).max(dot(from, n).x + GRID_DOT)))
    };
    let mut drag: Option<GridDrag> = ui.data(|d| d.get_temp(id)).flatten();
    let (down, up) = ui.input(|i| (i.pointer.primary_down(), i.pointer.primary_released()));
    if let Some(p) = resp.interact_pointer_pos().filter(|_| down || up) {
        let (cell, on, end) = spot(&grid, p);
        match &mut drag {
            None if resp.is_pointer_button_down_on() || resp.clicked() => {
                if on.is_none() {
                    grid.put(cell.0, cell.1);
                }
                drag = Some(GridDrag { note: on.unwrap_or(cell.0), end, last: cell, moved: on.is_none() });
            }
            Some(d) if d.end => grid.stretch(d.note, (0..=COLS).min_by(|a, b| (x(*a) - p.x).abs().total_cmp(&(x(*b) - p.x).abs())).unwrap_or(COLS)),
            Some(d) if cell != d.last => {
                let steps = cell.0.abs_diff(d.last.0).max(1);
                for k in 1..=steps {
                    let at = |from: f32, to: f32| (from + (to - from) * k as f32 / steps as f32).round();
                    let c = at(d.last.0 as f32, cell.0 as f32) as usize;
                    // The note that is held goes up and down along all its length.
                    let c = if grid.note(c).is_some_and(|n| n.0 == d.note) { d.note } else { c };
                    grid.put(c, at(d.last.1 as f32, cell.1 as f32) as u8);
                }
                (d.last, d.moved) = (cell, true);
            }
            _ => {}
        }
    }
    let ended = !down && drag.is_some();
    if !down && let Some(d) = drag.take().filter(|d| up && !d.moved && !d.end) {
        grid.remove(d.note);
    }
    ui.data_mut(|d| d.insert_temp(id, drag));
    style.draw(grid);

    let g = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
    g.rect_filled(r, RADIUS, INPUT_BG);
    let playing = playing.map(usize::from);
    if let Some(c) = playing {
        g.rect_filled(Rect::from_x_y_ranges(x(c)..=x(c + 1), r.y_range()), 0, BUTTON);
    }
    g.hline(r.x_range(), r.center().y, Stroke::new(1.0, BORDER));
    for c in 0..COLS {
        g.vline(dot(c, 0).x, r.top() + 5.0..=r.bottom() - 5.0, Stroke::new(1.0, if playing == Some(c) { TEXT } else { SELECTED }));
    }
    let hover = resp.hover_pos().filter(|_| drag.is_none()).map(|p| spot(&grid, p));
    if let Some(((c, n), None, _)) = hover {
        g.circle_stroke(dot(c, n), 6.0, Stroke::new(1.5, SECTION));
    }
    if drag.map_or(hover.is_some_and(|s| s.2), |d| d.end) {
        ui.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    for (from, end, n) in grid.notes() {
        let (o, hit) = (dot(from, n), playing.is_some_and(|c| (from..end).contains(&c)));
        let stop = x(from) + (x(end) - x(from)) * style.length as f32 / 100.0;
        g.hline(o.x..=(stop - 4.0).max(o.x), o.y, Stroke::new(4.0, if hit { accent(ui) } else { accent(ui).gamma_multiply(0.5) }));
        g.circle_filled(o, GRID_DOT, if hit { Color32::WHITE } else { accent(ui) });
        if hover.is_some_and(|s| s.1 == Some(from)) || drag.is_some_and(|d| d.end && d.note == from) {
            g.rect_filled(Rect::from_center_size(pos2(x(end) - 3.5, o.y), vec2(3.0, 14.0)), 1, accent(ui));
        }
    }
    ended
}

/// The ARPEGGIO section: how the gamepad's cascade runs. Its grid takes what `height` leaves it.
fn arp_section(ui: &mut Ui, height: f32, now: ArpStyle, playing: Option<u8>, out: &mut Vec<Ev>) {
    section_title(ui, "Gamepad");
    let (mut style, mut end) = (now, false);
    let row = pin_row(ui);
    row_label(ui, row, row.center().y, "Preset");
    let names: Vec<&str> = now.names().collect();
    let tiny = |p: &Painter, r: Rect, i: usize, ink: Color32| {
        let grid = now.grid_of(i);
        for (from, end, n) in grid.notes() {
            let x = |c: usize| r.right() - 58.0 + 6.0 * grid.start(c) as f32;
            p.rect_filled(Rect::from_min_max(pos2(x(from) + 1.0, r.center().y + 5.0 - 2.4 * n as f32), pos2(x(end) - 1.0, r.center().y + 7.0 - 2.4 * n as f32)), 0, ink);
        }
    };
    if let Some(i) = pin_list(ui, control_rect(row, row.center().y), "arp-preset", &names, 0..names.len(), now.preset as usize, tiny) {
        style.pick(i);
        end = true;
    }
    end |= arp_grid(ui, height - (ARP_H - GRID_ROW), &mut style, playing);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), KNOB_H), Sense::hover());
    let swing = style.grid().swing as i32;
    for (k, (id, label, v, default, span)) in [
        ("arp-length", "Length", style.length, 100, pad::LENGTHS),
        ("arp-swing", "Swing", swing, style.own_swing() as i32, (0, 100)),
        ("arp-balance", "Balance", style.balance, 0, pad::BALANCES),
        ("arp-bass", "Bass", style.bass, 100, pad::BASSES),
    ]
    .into_iter()
    .enumerate()
    {
        let (to, over) = pin_knob(ui, cell_of(r, k, 4), &PinKnob { id, label, tip: "", v: v as f32, default: default as f32, span: (span.0 as f32, span.1 as f32), shown: if k == 2 { v.to_string() } else { format!("{v} %") } });
        end |= over;
        let Some(to) = to.map(|x| x as i32) else { continue };
        match k {
            0 => style.length = to,
            1 => {
                let mut grid = style.grid();
                grid.swing = to as u8;
                style.draw(grid);
            }
            2 => style.balance = to,
            _ => style.bass = to,
        }
    }
    if style != now {
        out.push(Ev::Arp(style));
    }
    if end {
        out.push(Ev::End);
    }
}

/// A knob of a pinned section, in whole numbers.
struct PinKnob<'a> {
    id: &'a str,
    label: &'a str,
    tip: &'a str,
    v: f32,
    default: f32,
    span: (f32, f32),
    /// The value, read in place of the label while the knob is under the mouse.
    shown: String,
}

/// Draws it in `cell`. Returns its new value, and whether a gesture ended.
fn pin_knob(ui: &mut Ui, cell: Rect, k: &PinKnob) -> (Option<f32>, bool) {
    let (c, span) = (pos2(cell.center().x, cell.top() + KNOB_R + 4.0), k.span.1 - k.span.0);
    let look = Dial { t: (k.v - k.span.0) / span, accent: accent(ui), lit: false, idle: false };
    let turn = super::theme::knob(ui, ui.make_persistent_id(k.id), c, KNOB_R, 1.0 / span, k.label, k.tip, look);
    mark(ui, k.id, turn.rect);
    let (text, color) = if turn.lit { (k.shown.as_str(), TEXT) } else { (k.label, MUTED) };
    ui.painter().text(pos2(c.x, cell.top() + 2.0 * KNOB_R + 16.0), Align2::CENTER_CENTER, text, FontId::proportional(11.0), color);
    let to = if turn.reset { Some(k.default) } else { turn.to.map(|x| (k.span.0 + x * span).round()).filter(|x| *x != k.v) };
    (to, turn.end)
}

/// The VOICE section: a title like the knob groups', the style (a list like the instruments') and the knobs it sets.
fn voice_section(ui: &mut Ui, set: &VoiceSet, feel: Feel, out: &mut Vec<Ev>) {
    mic_title(ui, "Voice", feel, out);
    let btn = pin_row(ui);
    let style = set.style as usize;
    if let Some(i) = pin_list(ui, btn, "voice-style", &VOICE_STYLES, VOICE_STYLES_SHOWN, style, |_, _, _, _| {}) {
        out.push(Ev::VoiceStyle(i));
    }
    let (mut now, mut preset) = (*set, VoiceSet::of(style, 100.0));
    let values: Vec<(f32, f32)> = now.knobs().iter().zip(preset.knobs().iter()).map(|(v, d)| (**v, **d)).collect();
    for (line, row) in VOICE_KNOBS.chunks(VOICE_PER_ROW).enumerate() {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), KNOB_H), Sense::hover());
        for (k, p) in row.iter().enumerate() {
            let n = line * VOICE_PER_ROW + k;
            let (v, default) = values[n];
            let id = format!("voice-knob:{}", p.id);
            let (to, end) = pin_knob(ui, cell_of(r, k, VOICE_PER_ROW), &PinKnob { id: &id, label: p.label, tip: p.tip, v, default, span: (p.min, p.max), shown: p.show(v) });
            out.extend(to.map(|x| Ev::Voice(n, x)));
            if end {
                out.push(Ev::End);
            }
        }
    }
}

/// The VOICE NOTES section: Tune, in the middle.
fn notes_section(ui: &mut Ui, feel: Feel, locked: bool, out: &mut Vec<Ev>) {
    mic_title(ui, "Voice notes", feel, out);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), KNOB_H), Sense::hover());
    let tip = "How much the sung notes are corrected: 0 as sung, 100 each note held perfectly on its semitone.";
    let knob = PinKnob { id: "voice-tune", label: "Tune", tip, v: feel.tune as f32, default: mic::TUNE as f32, span: (0.0, 100.0), shown: format!("{} %", feel.tune) };
    let (to, end) = ui.add_enabled_ui(!locked, |ui| pin_knob(ui, cell_of(r, 0, 1), &knob)).inner;
    if !locked && (to.is_some() || end) {
        out.push(Ev::Feel(Feel { tune: to.map_or(feel.tune, |x| x as u8), ..feel }, end));
    }
}

/// What the button at the top shows.
struct Title {
    name: String,
    /// A raw instrument: it can have the name of a Micus sound.
    raw: bool,
    /// One of My sounds.
    mine: bool,
    modified: bool,
}

/// The sound's button (a click opens the list; the star's inline name takes its place) and the star.
fn name_row(ui: &mut Ui, instr: &mut Instr, title: &Title, colour: Color32, out: &mut Vec<Ev>) {
    // The star is under the fold icon.
    let row = pin_row(ui);
    let star_r = Rect::from_center_size(pos2(row.right() + PAD - SIDE_FOLDED / 2.0, row.center().y), vec2(ICON_BOX, ICON_BOX));
    let name = row.with_max_x(star_r.left());
    mark(ui, "name", name);
    mark(ui, "star", star_r);
    let filled = title.mine || instr.save.is_some();
    if icon_button(ui, star_r, "sound-star", "Save sound", |p, r, c| star(p, r.center(), 7.0, if filled { colour } else { c }, filled)) {
        out.push(Ev::ToggleSave);
    }
    if let Some(s) = &mut instr.save {
        let tid = ui.make_persistent_id("save-name");
        let field = ui.put(name, text_field(ui, tid, &mut s.text).font(FontId::proportional(13.0)).desired_width(name.width()).min_size(name.size()));
        if s.fresh {
            field.request_focus();
            s.fresh = false;
            ui.memory_mut(|m| m.request_focus(tid));
            select_all(ui.ctx(), tid, s.text.chars().count()); // typing replaces the suggested name
        }
        let (enter, esc) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
        // A press on the star comes before its click, which saves; anywhere else it gives up.
        let at = |r: Rect| ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| r.contains(p));
        let left = field.lost_focus() && !at(star_r) || ui.input(|i| i.pointer.any_pressed()) && !at(star_r) && !at(name);
        if enter {
            out.push(Ev::CommitSave(s.text.clone()));
        } else if esc || left {
            out.push(Ev::CancelSave);
        }
        return;
    }
    let resp = drop_button(ui, name, "sound-name", "");
    let tail = if title.raw { 26.0 } else { 0.0 } + if title.modified { 12.0 } else { 0.0 };
    let font = FontId::proportional(13.0);
    let shown = fit(ui, &title.name, font.clone(), name.width() - 32.0 - tail);
    let p = ui.painter();
    let mut end = p.text(pos2(name.left() + 10.0, name.center().y), Align2::LEFT_CENTER, shown, font, TEXT).right();
    if title.raw {
        let tag = p.text(pos2(end + 7.0, name.center().y + 0.5), Align2::LEFT_CENTER, "raw", FontId::proportional(11.0), MUTED);
        mark(ui, "raw-tag", tag);
        end = tag.right();
    }
    if title.modified {
        p.circle_filled(pos2(end + 9.0, name.center().y), 2.5, FAINT);
    }
    if resp.on_hover_text(if title.modified { "Modified" } else { "Choose" }).clicked() {
        out.push(Ev::ToggleList);
    }
}

/// What the Effects section shows: the whole track's, or its blocks' under their name ("3 blocks").
struct FxView {
    blocks: Option<String>,
    rows: Vec<fx_rows::Setting>,
    /// What can be added, and which of it is there.
    offer: Vec<&'static str>,
    have: Vec<&'static str>,
}

/// The effects of the track or of its blocks, as the switch says.
fn effects_section(ui: &mut Ui, view: &FxView, can_edit: bool, adding: &mut bool, out: &mut Vec<Ev>) {
    let switch = pin_row(ui);
    mark(ui, "fx-side", switch);
    if let Some(side) = inputs::segmented(ui, switch, "fx-side", ["Track", "Block"], view.blocks.is_some() as usize) {
        out.push(Ev::FxSide(side));
    }
    if let Some(name) = &view.blocks {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), LIST_ROW_H), Sense::hover());
        let name = fit(ui, name, semibold(12.0), r.width() - 2.0 * PAD);
        ui.painter().text(pos2(r.left() + PAD, r.center().y), Align2::LEFT_CENTER, name, semibold(12.0), TEXT);
    }
    let mut acts = Vec::new();
    ui.add_enabled_ui(can_edit, |ui| {
        fx_rows::list(ui, &view.rows, &mut acts);
        fx_rows::add_list(ui, adding, &view.offer, |k| view.have.contains(&k), &mut acts);
    });
    out.extend(acts.into_iter().map(|a| Ev::Fx(view.blocks.is_none(), a)));
}

/// A button that opens a list, `name` being what is chosen in it.
fn drop_button(ui: &Ui, r: Rect, id: &str, name: &str) -> egui::Response {
    let resp = ui.interact(r, ui.make_persistent_id(id), Sense::click());
    let g = ui.painter();
    g.rect_filled(r, CONTROL_RADIUS, if resp.hovered() { BUTTON_HOVER } else { BUTTON });
    let text = g.with_clip_rect(r.shrink2(vec2(8.0, 0.0)).with_max_x(r.right() - 22.0));
    text.text(pos2(r.left() + 10.0, r.center().y), Align2::LEFT_CENTER, name, FontId::proportional(13.0), TEXT);
    drop_arrow(g, pos2(r.right() - 12.0, r.center().y + 1.0));
    resp
}

/// Height of the sample's waveform, and its grab distance for an edge.
const WAVE_H: f32 = 80.0;
const GRAB_PX: f32 = 12.0;
/// Closest the selection's two edges can be, as a share of the sample.
const MIN_SPAN: f32 = 0.002;
/// Columns of the waveform kept (it is drawn stretched to the panel).
const COLUMNS: usize = 256;

fn dashed_rect(p: &Painter, r: Rect, color: Color32) {
    let path = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    for side in path.windows(2) {
        p.extend(Shape::dashed_line(side, Stroke::new(1.2, color), 5.0, 4.0));
    }
}

/// The name a sample shows in the panel: its file (a block of a take has none worth showing).
fn sample_title(id: u32) -> String {
    let named = Samples::global().title(id);
    if !named.is_empty() {
        return named;
    }
    let stem = Samples::global().reference(id).and_then(|r| r.path.file_stem().map(|s| s.to_string_lossy().into_owned())).unwrap_or_default();
    if stem.is_empty() || stem.starts_with("src-") { "Block".to_string() } else { stem }
}

/// The loaded sample's waveform where a drag picks the part that plays (a new selection, or an edge moved).
fn source_zone(ui: &mut Ui, sound: &Sound, cache: &mut (u32, Vec<(f32, f32)>), out: &mut Vec<Ev>) {
    let id = sound.sample();
    let (outer, _) = ui.allocate_exact_size(vec2(ui.available_width(), WAVE_H + 26.0), Sense::hover());
    let r = Rect::from_min_size(outer.min + vec2(PAD, 6.0), vec2(outer.width() - 2.0 * PAD, WAVE_H));
    mark(ui, "wave", r);
    let say = |ui: &Ui, text: &str, color: Color32| {
        ui.painter().text(r.center(), Align2::CENTER_CENTER, text, FontId::proportional(12.0), color);
    };
    let samples = Samples::global();
    let state = if id == 0 { State::Unknown } else { samples.state(id) };
    let inst = match state {
        State::Ready => samples.inst(id),
        State::Unknown => return say(ui, "Sound from another song", CLIP),
        State::Loading => {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
            return say(ui, "Loading…", MUTED);
        }
        State::Failed(_) => return say(ui, "Sound not found", CLIP),
    };
    ui.painter().rect_filled(r, RADIUS, CANVAS);
    let Some(inst) = inst else { return ui.ctx().request_repaint() }; // the registry was busy this frame
    let pcm = &inst.pcm[0];
    if cache.0 != id || cache.1.is_empty() {
        let per = pcm.data.len().div_ceil(COLUMNS).max(1);
        let cols = pcm.data.chunks(per).map(|c| (*c.iter().min().unwrap_or(&0) as f32 / 32768.0, *c.iter().max().unwrap_or(&0) as f32 / 32768.0));
        *cache = (id, cols.collect());
    }
    let (a, b) = (sound.0[index("sstart")], sound.0[index("send")]);
    let secs = pcm.data.len() as f32 / pcm.rate.max(1) as f32;
    if let Some(((na, nb), done)) = select_wave(ui, r, &cache.1, (a, b), secs, "sample-wave") {
        for (i, old, new) in [(index("sstart"), a, na), (index("send"), b, nb)] {
            if old != new {
                out.push(Ev::Set(i, new));
            }
        }
        if done {
            out.push(Ev::End);
        }
    }
}

/// The waveform `cols` (min, max) in `r` with the part `(a, b)` (0..1) lit and an `accent` edge at each end, and the part's length
/// of `total_secs` under it. A drag that starts at an edge moves it, anywhere else it makes a new part from where it began, a
/// double-click takes all. Returns the new part when it changed, and whether the gesture ended.
pub(super) fn select_wave(ui: &mut Ui, r: Rect, cols: &[(f32, f32)], (a, b): (f32, f32), total_secs: f32, id: &str) -> Option<((f32, f32), bool)> {
    let (xa, xb) = (r.left() + a * r.width(), r.left() + b * r.width());
    let (mid, half) = (r.center().y, r.height() / 2.0 - 3.0);
    let p = ui.painter();
    let n = cols.len().max(1) as f32;
    for (k, (lo, hi)) in cols.iter().enumerate() {
        let x = r.left() + (k as f32 + 0.5) / n * r.width();
        p.vline(x, (mid - hi * half)..=(mid - lo * half).max(mid - hi * half + 1.0), Stroke::new(r.width() / n + 0.3, if (xa..=xb).contains(&x) { WAVEFORM } else { RAIL_FILL }));
    }
    for (x, top) in [(xa, true), (xb, false)] {
        p.vline(x, r.y_range(), Stroke::new(2.0, accent(ui)));
        let tab = if top { Rect::from_min_size(pos2(x, r.top()), vec2(7.0, 12.0)) } else { Rect::from_min_size(pos2(x - 7.0, r.bottom() - 12.0), vec2(7.0, 12.0)) };
        p.rect_filled(tab, 1, accent(ui));
    }
    p.text(pos2(r.right(), r.bottom() + 10.0), Align2::RIGHT_CENTER, format!("{:.2} s", (b - a) * total_secs), FontId::proportional(11.0), FAINT);
    let resp = ui.interact(r.expand2(vec2(GRAB_PX / 2.0, 0.0)), ui.make_persistent_id(id), Sense::click_and_drag());
    let t_of = |x: f32| ((x - r.left()) / r.width()).clamp(0.0, 1.0);
    if resp.double_clicked() || resp.middle_clicked() {
        return Some(((0.0, 1.0), true));
    }
    if resp.drag_started() {
        let x = ui.input(|i| i.pointer.press_origin()).map_or(xa, |p| p.x);
        let mode = if (x - xa).abs() <= GRAB_PX && (x - xa).abs() <= (x - xb).abs() { Grab::Start } else if (x - xb).abs() <= GRAB_PX { Grab::End } else { Grab::New(t_of(x)) };
        ui.data_mut(|d| d.insert_temp(resp.id, mode));
    }
    let mut out = None;
    if let (true, Some(pt)) = (resp.dragged(), resp.interact_pointer_pos()) {
        let t = t_of(pt.x);
        out = Some(match ui.data(|d| d.get_temp::<Grab>(resp.id)).unwrap_or(Grab::New(t)) {
            Grab::Start => (t.min(b - MIN_SPAN).max(0.0), b),
            Grab::End => (a, t.max(a + MIN_SPAN).min(1.0)),
            Grab::New(t0) => {
                let lo = t.min(t0).min(1.0 - MIN_SPAN);
                (lo, t.max(t0).max(lo + MIN_SPAN).min(1.0))
            }
        });
    }
    if resp.drag_stopped() {
        return Some((out.unwrap_or((a, b)), true));
    }
    out.map(|r| (r, false))
}

/// What a drag on the waveform is doing.
#[derive(Clone, Copy)]
enum Grab {
    Start,
    End,
    /// A new selection from this place (0..1).
    New(f32),
}

/// The Reset pill under the knobs.
fn reset_row(ui: &mut Ui, out: &mut Vec<Ev>) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    let pill = Rect::from_center_size(r.center(), vec2(64.0, 22.0));
    mark(ui, "reset", pill);
    let resp = ui.interact(pill, ui.make_persistent_id("reset-pill"), Sense::click()).on_hover_text("Back to the preset's settings");
    let g = ui.painter();
    g.rect_filled(pill, RADIUS, if resp.hovered() { BUTTON_HOVER } else { BUTTON });
    g.text(pill.center(), Align2::CENTER_CENTER, "Reset", FontId::proportional(12.0), if resp.hovered() { TEXT } else { MUTED });
    if resp.clicked() {
        out.push(Ev::Reset);
    }
}

/// A sample's own row: its root key (a knob like the others) and the loop button next to it.
fn sample_row(ui: &mut Ui, sound: &Sound, out: &mut Vec<Ev>) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), KNOB_H), Sense::hover());
    let (root, looped) = (index("root"), index("loop"));
    knob(ui, cell(r, 0), KNOB_R, root, &PARAMS[root], sound, out);
    let pill = Rect::from_center_size(pos2(cell(r, 1).center().x, r.top() + KNOB_R + 4.0), vec2(60.0, 22.0));
    mark(ui, "loop", pill);
    let (on, resp) = (sound.0[looped] > 0.5, ui.interact(pill, ui.make_persistent_id("loop-pill"), Sense::click()));
    let (g, lit) = (ui.painter(), accent(ui));
    g.rect_filled(pill, RADIUS, if on { lit.gamma_multiply(0.3) } else if resp.hovered() { BUTTON_HOVER } else { BUTTON });
    g.text(pill.center(), Align2::CENTER_CENTER, PARAMS[looped].label, FontId::proportional(12.0), if on { lit } else { MUTED });
    if resp.clicked() {
        out.extend([Ev::Set(looped, if on { 0.0 } else { 1.0 }), Ev::End]);
    }
}

impl Instr {
    /// The raw instrument the sound of `ins` is: picked in the list (it has no preset's name then), or, in a song of an older
    /// Micus, in the place of its preset's own.
    fn raw(&self, ins: &Instrument) -> Option<u8> {
        let (value, sample) = (ins.sound.instrument(), ins.sound.sample() > 0);
        let other = || self.lib.find(&ins.preset).is_some_and(|p| p.sound.instrument() != value || p.sound.sample() > 0);
        (!sample && (ins.preset.is_empty() || other())).then_some(value)
    }

    /// The one name of a sound: its sample's file, the raw instrument, or the preset it comes from.
    pub(super) fn title(&self, ins: &Instrument) -> String {
        match self.raw(ins) {
            _ if ins.sound.sample() > 0 => sample_title(ins.sound.sample()),
            Some(v) => gm::name(v as f32).to_string(),
            None => ins.preset.clone(),
        }
    }
}

impl App {
    /// The blocks the Effects section is about: the selected ones (on every track, when the selected track has one of them), else the one
    /// under the playhead on the selected track, else its first. While the pointer is on the panel that block stays: playback must not move it under the hand.
    fn fx_picks(&mut self, ui: &Ui) -> Vec<(usize, usize)> {
        let Some(d) = &self.doc else { return Vec::new() };
        let p = d.ed.project();
        let t = d.wave.track_index(p);
        let Some(track) = p.tracks.get(t) else { return Vec::new() };
        let selected = selected_blocks(p, &d.wave.sel);
        if selected.iter().any(|x| x.0 == t) {
            self.instr.fx_held = None;
            return selected;
        }
        let panel = self.instr.panel;
        let on = ui.input(|i| {
            i.pointer.hover_pos().is_some_and(|p| panel.contains(p)) || i.pointer.any_down() && i.pointer.press_origin().is_some_and(|p| panel.contains(p))
        });
        // One frame more: a wheel burst ends as the pointer leaves, and its knob has to be there to close the undo step.
        let on_panel = std::mem::replace(&mut self.instr.fx_on_panel, on) || on;
        let held = self.instr.fx_held.filter(|h| on_panel && h.0 == track.id).and_then(|h| track.blocks.iter().position(|b| b.offset == h.1));
        let at = self.here();
        let i = held.or_else(|| track.blocks.iter().position(|b| b.offset <= at && at < b.end())).unwrap_or(0);
        let Some(b) = track.blocks.get(i) else { return Vec::new() };
        self.instr.fx_held = Some((track.id, b.offset));
        vec![(t, i)]
    }

    /// The panel is folded: chosen, or for lack of room (the choice is kept, and its icon opens it all the same).
    pub(super) fn sound_hidden(&self) -> bool {
        let songs = if self.songs_hidden() { SIDE_FOLDED } else { songs_panel::WIDTH };
        self.settings.sound_panel_folded || !self.instr.panel_asked && self.ctx.content_rect().width() - WIDTH - songs < MIDDLE_MIN
    }

    pub(super) fn sound_panel(&mut self, ui: &mut Ui) {
        self.end_trying(); // the track it was about may be gone
        // The microphone on Voice: the section is there before the first take.
        let on_voice = self.on_voice();
        let armed = on_voice.then(VoiceSet::natural);
        let Some((instrument, voice, audio, track_name, colour)) = self.selected_track().map(|(_, t)| (t.instrument.clone(), t.voice.or(armed), !t.blocks.is_empty() && t.blocks.iter().all(|b| b.notes().is_none()), t.name.clone(), track(t.color))) else {
            self.instr.panel = Rect::NOTHING;
            return;
        };
        let sound = instrument.sound;
        // The knobs are there when something can play the sound: notes, a sample dropped here, a voice style that sings with it, or the
        // chosen input (the strip open, the microphone not on Voice). Not `input_plays`: a take on a shut strip would bring them in.
        let knobs = !audio || sound.sample() > 0 || voice.is_some_and(|v| v.plays_instrument()) || self.settings.strip_open && !on_voice;
        let input = &self.instr.inputs[self.instr.input];
        let arp = self.doc.as_ref().and_then(|d| d.ed.project().arp).filter(|_| input.name() == inputs::GAMEPAD);
        let feel = input.feel().map(|f| Feel { tune: self.shown_tune(), ..f });
        let recording = self.recording_voice();
        let playing = input.arp_column();
        let folded = self.sound_hidden();
        let (sample, raw) = (sound.sample() > 0, self.instr.raw(&instrument));
        let preset = self.instr.lib.find(&instrument.preset).filter(|_| !sample && raw.is_none());
        // Modified: what Reset would change.
        let modified = match (raw, preset) {
            (Some(_), _) => {
                let mut own = sound;
                own.reset();
                own.differs(&sound)
            }
            (_, p) => p.is_some_and(|p| p.sound.differs(&sound)),
        };
        let title = Title { name: self.instr.title(&instrument), raw: raw.is_some(), mine: preset.is_some_and(|p| p.mine), modified };
        let base = self.base_sound(&instrument.preset, &sound);
        let more_open = self.settings.more_open;
        let mut evs: Vec<Ev> = Vec::new();
        let picks = if folded { Vec::new() } else { self.fx_picks(ui) };
        let can_edit = !self.busy() && !self.recording() && self.doc.as_ref().is_some_and(|d| d.find.is_none());
        let project = self.doc.as_ref().map(|d| d.ed.project());
        // The track's, the blocks' as soon as one is selected, or what the switch says.
        let selected = self.doc.as_ref().map_or(Vec::new(), |d| selected_blocks(d.ed.project(), &d.wave.sel));
        if selected != self.instr.fx_sel {
            if !selected.is_empty() {
                self.instr.fx_side = 1;
            }
            self.instr.fx_sel = selected;
        }
        let on_blocks = !picks.is_empty() && self.instr.fx_side == 1;
        let fx = project.zip(self.selected_track()).map(|(p, (_, track))| {
            if !on_blocks {
                let have = track.fx.0.iter().filter_map(|s| effects::LIST.into_iter().find(|k| *k == s.key)).collect();
                return FxView { blocks: None, rows: fx_rows::steps(&track.fx), offer: effects::offered_on(track), have };
            }
            let fxs: Vec<Option<&BlockFx>> = picks.iter().map(|&(t, i)| p.tracks[t].blocks[i].fx.as_deref()).collect();
            let (t, i) = picks[0];
            let name = if picks.len() > 1 { format!("{} blocks", picks.len()) } else { p.tracks[t].blocks[i].label() };
            FxView { blocks: Some(name), rows: fx_rows::rows_of(&fxs), offer: effects::LIST.into(), have: effects::LIST.into_iter().filter(|k| fx_rows::all_have(&fxs, k)).collect() }
        });
        let instr = &mut self.instr;
        if !knobs {
            (instr.list, instr.save) = (None, None); // nothing plays the sound: it is not there
        }
        if cfg!(test) {
            ui.ctx().data_mut(|d| {
                d.remove_by_type::<Ctl>();
                d.remove_by_type::<fx_rows::Ctl>();
            });
        }
        Panel::right("sound").exact_size(if folded { SIDE_FOLDED } else { WIDTH }).frame(Frame::NONE.fill(HEADER_BG)).show(ui, |ui| {
            let full = ui.max_rect();
            instr.panel = full;
            set_accent(ui, colour);
            ui.painter().vline(full.left() + 0.5, full.y_range(), Stroke::new(1.0, BORDER));
            let fold_icon = |p: &Painter, r: Rect, c: Color32| songs_panel::fold_icon(p, r, c, false);
            let fold = songs_panel::fold_rect(full, false);
            mark(ui, "fold", fold);
            if icon_button(ui, fold, "sound-fold", if folded { "Show the sound panel" } else { "Hide the sound panel" }, fold_icon) {
                evs.push(Ev::Fold);
            }
            if folded {
                // The track's name, standing up and reading from the bottom.
                let galley = ui.painter().layout_no_wrap(track_name.clone(), FontId::proportional(13.0), TEXT);
                let top = full.top() + 56.0;
                ui.painter().add(egui::epaint::TextShape::new(pos2(full.center().x - galley.size().y / 2.0, top + galley.size().x), galley, TEXT).with_angle(-FRAC_PI_2));
                return;
            }

            // Top row: the track's colour and name, the fold icon.
            let y = fold.center().y;
            ui.painter().rect_filled(Rect::from_center_size(pos2(full.left() + PAD + 5.0, y), vec2(10.0, 10.0)), 2, colour);
            let x = full.left() + PAD + 18.0;
            let shown = fit(ui, &track_name, semibold(13.0), fold.left() - x);
            ui.painter().text(pos2(x, y), Align2::LEFT_CENTER, shown, semibold(13.0), TEXT);

            // The list of sounds over the panel, under the sound's button, or the controls.
            let top = pos2(full.left() + 1.0, full.top() + SIDE_HEAD_H);
            let listing = instr.list.is_some();
            // The VOICE, the VOICE NOTES or the ARPEGGIO section keeps the bottom of the panel, the rest scrolls above it; a list covers both.
            let voice = voice.filter(|_| on_voice && !listing);
            let arp = arp.filter(|_| !listing);
            let (id, pinned) = if voice.is_some() { ("voice", VOICE_H) } else if arp.is_some() { ("arp", ARP_H) } else if feel.is_some() && !listing { ("voice-notes", NOTES_H) } else { ("", 0.0) };
            let last = pinned > full.height() * PIN_SHARE;
            // Pinned above rows that don't all fit, the ARPEGGIO section ends the last one that does: its grid is a little lower or taller for it.
            let rows = full.bottom() - top.y - (ARP_H - GRID_ROW);
            let pinned = match instr.knob_rows.iter().rfind(|y| **y <= rows - GRID_LEAST) {
                Some(y) if id == "arp" && !last && instr.knob_rows.last().is_some_and(|y| *y > rows - GRID_ROW) => full.bottom() - top.y - y,
                _ => pinned,
            };
            let split = full.bottom() - if last { 0.0 } else { pinned };
            let section = |ui: &mut Ui, evs: &mut Vec<Ev>| {
                mark(ui, id, Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), pinned)));
                match (&voice, arp, feel) {
                    (Some(set), _, Some(feel)) => voice_section(ui, set, feel, evs),
                    (_, Some(style), _) => arp_section(ui, pinned, style, playing, evs),
                    (_, _, Some(feel)) => notes_section(ui, feel, recording, evs),
                    _ => {}
                }
            };
            // Above a pinned section the rest is cut after a whole row of knobs; nowhere is a title cut.
            let room = split - top.y;
            let more = instr.knob_rows.last().is_some_and(|y| *y > room);
            let cut = instr.knob_rows.iter().rev().find(|y| **y <= room).filter(|y| more && (pinned > 0.0 && !last || room - **y < HEAD_H));
            let body = Rect::from_min_max(top, pos2(full.right(), top.y + cut.map_or(room, |y| *y)));
            let mut child = ui.new_child(UiBuilder::new().max_rect(body));
            child.spacing_mut().item_spacing = vec2(0.0, 0.0);
            if listing {
                name_row(&mut child, instr, &title, colour, &mut evs);
                let area = Rect::from_min_max(pos2(top.x, child.cursor().top() + 4.0), full.max);
                // Its own scroll, not the one of the knobs it covers.
                let mut child = ui.new_child(UiBuilder::new().id_salt("sound-list").max_rect(area));
                if let Some(st) = &mut instr.list {
                    sound_list(&mut child, &instr.lib, st, (!sample && raw.is_none()).then_some(instrument.preset.as_str()), raw, &mut evs);
                }
                return;
            }
            let mut ends = Vec::new();
            // Cut between two rows, nothing would say that there is more: the handle is always there, and the last names are not dimmed. A row cut in two fades out.
            child.spacing_mut().scroll.dormant_handle_opacity = child.spacing().scroll.active_handle_opacity;
            if cut.is_some() {
                child.spacing_mut().scroll.fade.strength = 0.0;
            }
            ScrollArea::vertical().auto_shrink([false, false]).show(&mut child, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                if let Some(view) = fx.as_ref().filter(|_| audio) {
                    effects_section(ui, view, can_edit, &mut instr.fx_adding, &mut evs);
                }
                if knobs {
                    if audio {
                        let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 13.0), Sense::hover());
                        ui.painter().hline(line.left() + PAD..=line.right() - PAD, line.center().y, Stroke::new(1.0, BORDER_STRONG));
                    }
                    name_row(ui, instr, &title, colour, &mut evs);
                    if sample {
                        source_zone(ui, &sound, &mut instr.peaks, &mut evs);
                        sample_row(ui, &sound, &mut evs);
                    }
                    square(ui, &sound, &base, &mut evs);
                    knob_group(ui, "", &QUICK, &sound, &mut ends, &mut evs);
                    if fold_line(ui, "more", "More", more_open) {
                        evs.push(Ev::More);
                    }
                    if more_open {
                        for (name, rows) in LAYOUT {
                            knob_group(ui, name, rows, &sound, &mut ends, &mut evs);
                        }
                        reset_row(ui, &mut evs);
                    }
                    // Under the sound, the effects are one line: the knobs keep the room.
                    if let Some(view) = fx.as_ref().filter(|_| !audio) {
                        let n = view.rows.len();
                        if fold_line(ui, "fx-line", &if n > 0 { format!("Effects  {n}") } else { "Effects".into() }, instr.fx_open) {
                            instr.fx_open = !instr.fx_open;
                        }
                        // Its line counts as a row: the section pinned below makes room for it.
                        ends.push(ui.cursor().top() + 4.0 - ui.min_rect().top());
                        if instr.fx_open {
                            effects_section(ui, view, can_edit, &mut instr.fx_adding, &mut evs);
                        }
                    }
                }
                ui.add_space(4.0);
                if last {
                    section(ui, &mut evs);
                }
            });
            if ends != instr.knob_rows {
                instr.knob_rows = ends;
                ui.ctx().request_repaint();
            }
            if pinned > 0.0 && !last {
                let area = Rect::from_min_max(pos2(top.x, split), full.max);
                ui.painter().hline(area.x_range(), split - 0.5, Stroke::new(1.0, BORDER));
                let mut child = ui.new_child(UiBuilder::new().id_salt(id).max_rect(area));
                child.spacing_mut().item_spacing = vec2(0.0, 0.0);
                section(&mut child, &mut evs);
            }
        });
        // Something is being dragged over the panel that it would take as its sound.
        if !folded && (self.instr.drop_on_panel || self.doc.as_ref().is_some_and(|d| d.wave.over_sound)) {
            let r = self.instr.panel;
            ui.painter().rect_stroke(r.shrink(1.0), 0, Stroke::new(2.0, colour), egui::StrokeKind::Inside);
        }
        for ev in evs {
            match ev {
                Ev::Fx(true, act) => self.track_fx_act(act),
                Ev::Fx(false, act) => self.block_act(&picks, act),
                Ev::FxSide(side) => {
                    (self.instr.fx_side, self.instr.fx_adding) = (side, false);
                }
                ev => self.sound_event(ev, &title.name),
            }
        }
        self.end_trying();
    }

    /// The sounds tried in the list are one undo step: it closes with the list.
    fn end_trying(&mut self) {
        if self.instr.list.is_none() && std::mem::take(&mut self.instr.trying) && let Some(d) = &mut self.doc {
            d.ed.end_tweak();
        }
    }

    /// The selected track takes a sound tried in the open list: heard at once, its notes too.
    pub(super) fn try_sound(&mut self, f: impl FnOnce(&mut Instrument)) {
        self.instr.trying = true;
        self.edit_instrument(false, f);
        if let Some(d) = &mut self.doc {
            d.ed.hear_tweak();
            if self.player.is_playing() {
                self.player.set_project(Some(self.hush.heard(&d.ed)), &[]);
            }
        }
    }

    /// The sound the one on the track started from: its preset's while it still is that instrument or sample, else that one's own settings.
    fn base_sound(&self, preset: &str, cur: &Sound) -> Sound {
        // Only the preset this sound still comes from (same instrument and sample): a raw instrument has none, dropping a
        // sample keeps the old preset name, and those get their own settings (`reset`).
        super::instruments::preset_sound(&self.instr.lib, preset).filter(|s| s.sample() == cur.sample() && s.instrument() == cur.instrument()).unwrap_or_else(|| {
            let mut s = *cur;
            s.reset();
            s
        })
    }

    /// The selected track takes preset `name` (one undo step).
    pub(super) fn pick_preset(&mut self, name: String) {
        self.bank_retry();
        if let Some(s) = super::instruments::preset_sound(&self.instr.lib, &name) {
            let set = |ins: &mut Instrument| {
                ins.preset = name;
                ins.sound = s;
            };
            match self.instr.list {
                Some(_) => self.try_sound(set),
                None => self.edit_instrument(true, set),
            }
        }
    }

    /// What a row of the selected track's effects asked for: heard at once, a knob drag is one undo step.
    pub(super) fn track_fx_act(&mut self, act: bubble::Act) {
        use bubble::Act;
        let Some(d) = &mut self.doc else { return };
        let p = d.ed.project();
        let (t, tempo) = (d.wave.track_index(p), p.tempo);
        let turning = matches!(act, Act::Set { .. });
        let done = d.ed.tweak(|p| {
            let Some(c) = p.tracks.get_mut(t).map(|t| &mut t.fx) else { return };
            match act {
                Act::Set { key, param, value } => c.turn(key, param, value),
                Act::Bypass(key) => c.toggle(key),
                Act::Remove(key) => c.remove(key),
                Act::Order(keys) => c.arrange(&keys),
                Act::Add(key) => {
                    c.set(key, effects::find(key).map(effects::defaults).unwrap_or_default());
                    if let Some(bpm) = tempo.filter(|_| key == "pump") {
                        c.turn(key, 1, bpm);
                    }
                }
                _ => {} // `End`: the step closes below
            }
        });
        if let Err(e) = done {
            return self.error("Can't change this effect", &e);
        }
        if !turning {
            d.ed.end_tweak();
        }
        if !turning || self.player.is_playing() {
            self.player.set_project(Some(self.hush.heard(&d.ed)), &[]);
        }
    }

    fn sound_event(&mut self, ev: Ev, title: &str) {
        match ev {
            Ev::Set(i, v) => self.edit_instrument(false, |ins| ins.sound.set(i, v)),
            Ev::End => self.edit_instrument(true, |_| {}),
            Ev::VoiceStyle(i) => self.edit_voice(true, |v| *v = VoiceSet { tonic: v.tonic, ..VoiceSet::of(i, 100.0) }),
            Ev::Voice(n, x) => self.edit_voice(false, |v| *v.knobs()[n] = x),
            Ev::Feel(mut feel, done) => {
                let tuned = self.instr.tuning.is_some() || feel.tune != self.shown_tune();
                self.instr.tuning = (tuned && !done).then_some(feel.tune);
                if !tuned {
                    feel.tune = self.settings.tune; // what was shown is the selected take's
                }
                self.instr.inputs[self.instr.input].set_feel(feel);
                if done {
                    self.feel_changed(feel, tuned);
                }
            }
            Ev::Arp(style) => self.edit_arp(false, style),
            Ev::Instrument(v) => self.pick_instrument(v),
            Ev::ChooseSample => self.queue.push(super::Action::ChooseSample),
            // A preset takes the sound whole: a dropped sample goes.
            Ev::Preset(name) => self.pick_preset(name),
            Ev::Reset => {
                // The knobs go back to the current instrument's own values (synth or recorded); defaults when it has none.
                let Some((preset, cur)) = self.selected_track().map(|(_, t)| (t.instrument.preset.clone(), t.instrument.sound)) else { return };
                let base = self.base_sound(&preset, &cur);
                self.edit_instrument(true, |ins| ins.sound.reset_knobs_to(&base));
            }
            Ev::ToggleList => {
                if self.instr.list.take().is_none() {
                    self.instr.rescan();
                    self.instr.save = None;
                    // The family of the raw instrument that plays is open.
                    let open = self.selected_track().and_then(|(_, t)| self.instr.raw(&t.instrument)).map(gm::group).into_iter().collect();
                    self.instr.list = Some(ListState { fresh: true, open, ..Default::default() });
                }
            }
            Ev::ToggleSave => match self.instr.save.take() {
                Some(s) => self.save_sound(&s.text),
                None => {
                    self.instr.rescan();
                    self.instr.list = None;
                    let text = self.instr.lib.free_name(&format!("{title} 2"));
                    self.instr.save = Some(Save { text, fresh: true });
                }
            },
            Ev::CommitSave(text) => {
                self.instr.save = None;
                self.save_sound(&text);
            }
            Ev::CancelSave => self.instr.save = None,
            Ev::Rename(old, new) => self.rename_sound(&old, &new),
            Ev::Delete(name) => self.delete_sound(&name),
            Ev::Fx(..) | Ev::FxSide(_) => {} // `sound_panel` carries them out
            Ev::More => {
                self.settings.more_open = !self.settings.more_open;
                self.save_settings();
            }
            Ev::Fold => {
                let open = self.sound_hidden();
                self.instr.list = None; // folded, it is not there to close
                (self.settings.sound_panel_folded, self.instr.panel_asked) = (false, false);
                if open {
                    self.instr.panel_asked = self.sound_hidden();
                } else {
                    self.settings.sound_panel_folded = !self.sound_hidden();
                }
                self.save_settings();
            }
        }
    }
}

//! The effects as a list, in the right panel: a row per effect (bypass dot, name, remove, a bar per setting), dragged by its name into
//! another order, and "+ Effect". It only draws and says what was asked (`Act`).

use super::{
    bubble::Act,
    theme::{accent, semibold, Dial, BORDER, BUTTON, BUTTON_HOVER, FAINT, MUTED, PAD, TEXT},
};
use crate::core::effects::{
    self,
    chain::{self, BlockFx, Chain},
};
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Rect, Sense, Stroke, Ui};

/// An effect: its title line (with the separator under it), then a line per setting.
const TITLE_H: f32 = 32.0;
const LINE_H: f32 = 22.0;
/// Where an effect's name starts, after its dot.
const NAME_X: f32 = 17.0;
const ADD_H: f32 = 28.0;
const CHIP_H: f32 = 24.0;
/// The columns before and after the bars: a setting's name, its value.
const LABEL_W: f32 = 46.0;
const VALUE_W: f32 = 56.0;

fn name_of(key: &str) -> &'static str {
    effects::find(key).map_or("", |e| e.name())
}

/// One setting of an effect.
pub(super) struct Bar {
    /// Which value of the effect it sets, and its name.
    param: usize,
    label: &'static str,
    value: f32,
    min: f32,
    max: f32,
    default: f32,
    unit: &'static str,
    /// Several blocks hold different values: no value is shown, a tick marks each one's place under the bar.
    ticks: Vec<f32>,
}

impl Bar {
    /// A wide positive range (a cutoff) moves evenly in octaves, the others evenly in value.
    fn log(&self) -> bool {
        self.min > 0.0 && self.max / self.min >= 20.0
    }

    fn pos(&self, v: f32) -> f32 {
        let t = if self.log() { (v / self.min).ln() / (self.max / self.min).ln() } else { (v - self.min) / (self.max - self.min) };
        t.clamp(0.0, 1.0)
    }

    fn at(&self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        if self.log() { self.min * (self.max / self.min).powf(t) } else { self.min + (self.max - self.min) * t }
    }

    fn show(&self) -> String {
        if !self.ticks.is_empty() {
            return "—".into();
        }
        let v = self.value;
        match self.unit {
            "dB" => format!("{v:+.1} dB"),
            "x" => format!("{v:.2}x"),
            "Hz" if v >= 1000.0 => format!("{:.1} kHz", v / 1000.0),
            "Hz" => format!("{v:.0} Hz"),
            "st" => format!("{v:+.0} st"),
            "s" => format!("{v:.2} s"),
            u => format!("{v:.0}{u}"),
        }
    }
}

/// One effect of the list.
pub(super) struct Setting {
    key: &'static str,
    label: &'static str,
    on: bool,
    bars: Vec<Bar>,
    /// How many of the selected blocks hold it, out of how many (several blocks only).
    held: (usize, usize),
}

fn bar_of(key: &str, i: usize, value: f32) -> Option<Bar> {
    // The song's, not the effect's.
    let p = effects::find(key)?.params().get(i).filter(|p| p.key != "tempo")?;
    Some(Bar { param: i, label: p.label, value, min: p.min, max: p.max, default: p.default, unit: p.unit, ticks: Vec::new() })
}

impl Setting {
    /// Whether it has a place in the order.
    fn moves(&self) -> bool {
        !matches!(self.key, "amplify" | chain::CLICKS)
    }

    fn height(&self) -> f32 {
        TITLE_H + self.bars.len() as f32 * LINE_H
    }
}

/// The block's settings in the list's order: volume, then the chain's steps.
fn settings(fx: &BlockFx) -> Vec<Setting> {
    let mut out = Vec::new();
    if let Some(s) = fx.mix.volume_db {
        out.extend(bar_of("amplify", 0, s.value).map(|k| Setting { key: "amplify", label: name_of("amplify"), on: s.on, bars: vec![k], held: (1, 1) }));
    }
    out.extend(steps(&fx.chain));
    out
}

/// The rows of a chain: a block's, or a whole track's.
pub(super) fn steps(c: &Chain) -> Vec<Setting> {
    let row = |s: &chain::Step| {
        let (label, key) = (s.name()?, chain::ORDER.into_iter().find(|k| *k == s.key)?);
        let bars = s.values.iter().enumerate().filter_map(|(i, v)| bar_of(key, i, *v)).collect();
        Some(Setting { key, label, on: s.on, bars, held: (1, 1) })
    };
    c.0.iter().filter_map(row).collect()
}

/// The settings of several blocks as one list: every setting any of them holds. A bar whose blocks differ is mixed (with a tick each).
fn merged(fxs: &[Option<&BlockFx>]) -> Vec<Setting> {
    let per: Vec<Vec<Setting>> = fxs.iter().map(|f| f.map(settings).unwrap_or_default()).collect();
    let mut out: Vec<Setting> = Vec::new();
    for s in per.iter().flatten() {
        if out.iter().any(|o| o.key == s.key) {
            continue;
        }
        let holders: Vec<&Setting> = per.iter().filter_map(|l| l.iter().find(|x| x.key == s.key)).collect();
        let bars = (0..s.bars.len())
            .map(|n| {
                let k = &holders[0].bars[n];
                let values: Vec<f32> = holders.iter().filter_map(|h| h.bars.get(n)).map(|k| k.value).collect();
                let same = values.iter().all(|v| (v - k.value).abs() <= 1e-4 * k.value.abs().max(1.0));
                Bar { param: k.param, label: k.label, value: k.value, min: k.min, max: k.max, default: k.default, unit: k.unit, ticks: if same { Vec::new() } else { values.iter().map(|v| k.pos(*v)).collect() } }
            })
            .collect();
        out.push(Setting { key: s.key, label: s.label, on: holders.iter().all(|h| h.on), bars, held: (holders.len(), fxs.len()) });
    }
    out
}

/// The rows of the blocks `fxs`: one block's own settings, or what several hold.
pub(super) fn rows_of(fxs: &[Option<&BlockFx>]) -> Vec<Setting> {
    match fxs {
        [one] => one.map(settings).unwrap_or_default(),
        many => merged(many),
    }
}

/// Whether the block already has the kind `key` (greyed in "+ Effect").
fn has(fx: Option<&BlockFx>, key: &str) -> bool {
    fx.is_some_and(|f| match key {
        "amplify" => f.mix.volume_db.is_some(),
        _ => f.chain.get(key).is_some(),
    })
}

/// Whether every block already has the kind `key`.
pub(super) fn all_have(fxs: &[Option<&BlockFx>], key: &str) -> bool {
    fxs.iter().all(|f| has(*f, key))
}

/// Tests: where a control was drawn (see `ctl`).
#[derive(Clone, Copy)]
pub(super) struct Ctl(#[cfg_attr(not(test), allow(dead_code))] Rect);

fn mark(ui: &Ui, id: &str, r: Rect) {
    #[cfg(test)]
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::NULL.with(("fx", id.to_owned())), Ctl(r)));
    #[cfg(not(test))]
    let _ = (ui, id, r);
}

/// Tests: where the control `id` ("dot:echo", "x:echo", "bar:echo:0", "add", "chip:echo") was drawn last frame.
#[cfg(test)]
pub fn ctl(ctx: &egui::Context, id: &str) -> Option<Rect> {
    ctx.data(|d| d.get_temp::<Ctl>(egui::Id::NULL.with(("fx", id.to_owned())))).map(|c| c.0)
}

/// "+ Effect" and, open, the kinds `offer`ed (the ones it has are dim).
pub(super) fn add_list(ui: &mut Ui, adding: &mut bool, offer: &[&'static str], have: impl Fn(&str) -> bool, acts: &mut Vec<Act>) {
    let width = ui.available_width();
    let (r, resp) = ui.allocate_exact_size(vec2(width, ADD_H), Sense::click());
    mark(ui, "add", r);
    let lit = resp.hovered() || *adding;
    ui.painter().text(pos2(r.left() + PAD, r.center().y), Align2::LEFT_CENTER, "+ Effect", semibold(12.0), if lit { accent(ui) } else { MUTED });
    if resp.clicked() {
        *adding = !*adding;
    }
    if !*adding {
        return;
    }
    let w = (width - 2.0 * PAD - 8.0) / 3.0;
    for row in offer.chunks(3) {
        let (line, _) = ui.allocate_exact_size(vec2(width, CHIP_H + 4.0), Sense::hover());
        for (k, key) in row.iter().enumerate() {
            let c = Rect::from_min_size(pos2(line.left() + PAD + k as f32 * (w + 4.0), line.top()), vec2(w, CHIP_H));
            let present = have(key);
            mark(ui, &format!("chip:{key}"), c);
            let resp = ui.interact(c, ui.make_persistent_id(("fx-chip", *key)), if present { Sense::hover() } else { Sense::click() });
            let fill = if resp.hovered() && !present { BUTTON_HOVER } else { BUTTON };
            ui.painter().rect_filled(c, 4, fill);
            ui.painter().text(c.center(), Align2::CENTER_CENTER, name_of(key), FontId::proportional(11.0), if present { FAINT.gamma_multiply(0.6) } else { TEXT });
            if resp.clicked() && !present {
                acts.push(Act::Add(key));
            }
        }
    }
    ui.add_space(2.0);
}

/// A row held by its name: which one, and where the pointer took it.
#[derive(Clone)]
struct Held(egui::Id, f32);

fn held_id() -> egui::Id {
    egui::Id::NULL.with("fx-row-held")
}

/// Whether a row is being dragged: no shortcut runs meanwhile.
pub fn dragging(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<Held>(held_id())).is_some() && ctx.input(|i| i.pointer.any_down())
}

/// Where the row `i` lands when it is dragged by `by`, once it is taken out (`i`: where it was): it passes a row once its edge is over
/// that row's middle. `tops`: where each row starts, then the end of the list. Nothing goes above the row `first`.
fn landing(tops: &[f32], first: usize, i: usize, by: f32) -> usize {
    let mid = |j: usize| (tops[j] + tops[j + 1]) / 2.0;
    let down = (i + 1..tops.len() - 1).filter(|j| tops[i + 1] + by > mid(*j)).count();
    let up = (first..i).filter(|j| tops[i] + by < mid(*j)).count();
    i + down - up
}

/// The rows. One is dragged by its name to another place in the chain (`Act::Order` once it is let go): it follows the pointer, a line shows where it lands.
pub(super) fn list(ui: &mut Ui, rows: &[Setting], acts: &mut Vec<Act>) {
    let mut tops = vec![ui.cursor().top()];
    tops.extend(rows.iter().scan(tops[0], |y, s| {
        *y += s.height();
        Some(*y)
    }));
    // The volume and the clicks have no place in the order: they stay first.
    let first = rows.iter().take_while(|s| !s.moves()).count();
    let held = ui.ctx().data(|d| d.get_temp::<Held>(held_id()));
    let pointer = ui.input(|i| i.pointer.interact_pos());
    let shift = |h: &Held| pointer.map_or(0.0, |p| p.y - h.1);
    let (mut gone, mut line) = (None, None);
    for (i, s) in rows.iter().enumerate() {
        let id = ui.make_persistent_id(("fx-name", s.key));
        let held = held.as_ref().filter(|h| h.0 == id);
        let grip = match held {
            Some(h) => {
                let by = shift(h).clamp(tops[first] - tops[i], tops[rows.len()] - tops[i + 1]);
                ui.scope(|ui| {
                    ui.set_opacity(0.5);
                    ui.with_visual_transform(egui::emath::TSTransform::from_translation(vec2(0.0, by)), |ui| row(ui, s, acts)).inner
                }).inner
            }
            None => row(ui, s, acts),
        };
        if !s.moves() || rows.len() - first < 2 {
            continue;
        }
        mark(ui, &format!("name:{}", s.key), grip);
        let resp = ui.interact(grip, id, Sense::drag());
        let resp = resp.on_hover_and_drag_cursor(if held.is_some() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
        if resp.drag_started() {
            let y = ui.input(|i| i.pointer.press_origin()).map_or(grip.center().y, |p| p.y);
            ui.ctx().data_mut(|d| d.insert_temp(held_id(), Held(id, y)));
        }
        let Some(h) = held else { continue };
        let to = landing(&tops, first, i, shift(h));
        if ui.input(|i| i.key_pressed(egui::Key::Escape) || !i.focused) {
            gone = Some(None);
        } else if !resp.dragged() {
            gone = Some((resp.drag_stopped() && to != i).then_some((i, to)));
        } else if to != i {
            line = Some(tops[if to > i { to + 1 } else { to }]);
        }
    }
    // Over the separators.
    if let Some(y) = line {
        ui.painter().hline(ui.max_rect().x_range().shrink(PAD), y, Stroke::new(2.0, accent(ui)));
    }
    if let Some(moved) = gone {
        ui.ctx().data_mut(|d| d.remove::<Held>(held_id()));
        if let Some((from, to)) = moved {
            let mut keys: Vec<&'static str> = rows.iter().map(|s| s.key).collect();
            let k = keys.remove(from);
            keys.insert(to, k);
            acts.push(Act::Order(keys));
        }
    }
}

/// One effect: its bypass dot, name and the cross that takes it off, a line per setting (name, bar, value), a separator. Returns
/// where it is taken to be dragged: its name.
fn row(ui: &mut Ui, s: &Setting, acts: &mut Vec<Act>) -> Rect {
    let (full, _) = ui.allocate_exact_size(vec2(ui.available_width(), s.height()), Sense::hover());
    let r = full.shrink2(vec2(PAD, 0.0));
    let cy = r.top() + TITLE_H / 2.0;
    let dim = |c: Color32| if s.on { c } else { c.gamma_multiply(0.45) };
    let g = ui.painter();

    let dot = Rect::from_center_size(pos2(r.left() + 4.5, cy), vec2(20.0, 20.0));
    mark(ui, &format!("dot:{}", s.key), dot);
    let resp = ui.interact(dot, ui.make_persistent_id(("fx-dot", s.key)), Sense::click());
    if s.on {
        g.circle_filled(dot.center(), 4.5, accent(ui));
    } else {
        g.circle_stroke(dot.center(), 4.0, Stroke::new(1.3, if resp.hovered() { MUTED } else { FAINT }));
    }
    if resp.clicked() {
        acts.push(Act::Bypass(s.key));
    }
    let label = g.text(pos2(r.left() + NAME_X, cy), Align2::LEFT_CENTER, s.label, FontId::proportional(12.0), dim(TEXT));
    if s.held.0 < s.held.1 {
        mark(ui, &format!("held:{}", s.key), label);
        g.text(pos2(label.right() + 5.0, cy), Align2::LEFT_CENTER, format!("{}/{}", s.held.0, s.held.1), FontId::proportional(11.0), FAINT);
    }

    // Drawn, not written: a "×" has room of its own on its right, and would end before the values under it.
    let cross = Rect::from_center_size(pos2(r.right() - 3.5, cy), vec2(20.0, 20.0));
    mark(ui, &format!("x:{}", s.key), cross);
    let resp = ui.interact(cross, ui.make_persistent_id(("fx-x", s.key)), Sense::click());
    for d in [vec2(3.5, 3.5), vec2(3.5, -3.5)] {
        g.line_segment([cross.center() - d, cross.center() + d], Stroke::new(1.3, if resp.hovered() { TEXT } else { MUTED }));
    }
    if resp.clicked() {
        acts.push(Act::Remove(s.key));
    }

    for (i, b) in s.bars.iter().enumerate() {
        let y = cy + (i + 1) as f32 * LINE_H;
        if s.bars.len() > 1 {
            g.text(pos2(r.left() + NAME_X, y), Align2::LEFT_CENTER, b.label, FontId::proportional(11.0), dim(MUTED));
        }
        g.text(pos2(r.right(), y), Align2::RIGHT_CENTER, b.show(), FontId::proportional(11.0), dim(MUTED));
        bar(ui, Rect::from_x_y_ranges(r.left() + NAME_X + LABEL_W..=r.right() - VALUE_W, y - 8.0..=y + 8.0), b, s, acts);
    }
    g.hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0, BORDER));
    Rect::from_min_max(pos2(label.left() - 3.0, r.top() + 4.0), pos2(label.right() + 10.0, r.top() + TITLE_H - 4.0))
}

/// The bar of a setting (the shared `theme::bar`), over `rect`. The drag is one undo step (`Act::End` at its end).
fn bar(ui: &Ui, rect: Rect, b: &Bar, s: &Setting, acts: &mut Vec<Act>) {
    let param = b.param;
    // One that goes both ways is filled from its 0.
    let zero = if b.min < 0.0 && b.max > 0.0 { b.pos(0.0) } else { 0.0 };
    let turn = super::theme::bar(ui, ui.make_persistent_id(("fx-bar", s.key, param)), rect, zero, b.label, Dial { t: b.pos(b.value), accent: accent(ui), lit: false, idle: !s.on });
    mark(ui, &format!("bar:{}:{param}", s.key), turn.rect);
    // Mixed: a tick under the bar for each block, at its own value.
    if !b.ticks.is_empty() {
        mark(ui, &format!("mixed:{}:{param}", s.key), turn.rect);
    }
    for t in &b.ticks {
        ui.painter().vline(rect.left() + rect.width() * t, rect.bottom() - 1.0..=rect.bottom() + 2.0, Stroke::new(1.0, MUTED));
    }
    let set = |value: f32| Act::Set { key: s.key, param, value };
    if turn.reset {
        acts.push(set(b.default));
    } else if let Some(x) = turn.to {
        let nv = b.at(x);
        if (nv - b.value).abs() > f32::EPSILON * b.value.abs().max(1.0) {
            acts.push(set(nv));
        }
    }
    if turn.end {
        acts.push(Act::End);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mixed_bar_shows_a_dash_and_a_shared_one_its_value() {
        let k = |ticks: Vec<f32>| Bar { param: 0, label: "Echo", value: 50.0, min: 0.0, max: 100.0, default: 50.0, unit: "%", ticks };
        assert_eq!(k(vec![0.3, 0.8]).show(), "—");
        assert_eq!(k(vec![]).show(), "50%");
    }

    /// EQ (three settings), Echo (one), Convert to mono (none), under a Volume that stays first.
    #[test]
    fn a_row_lands_past_the_middle_of_its_neighbours_whatever_their_heights() {
        let tops = [0.0, 54.0, 152.0, 206.0, 238.0];
        let to = |i: usize, by: f32| landing(&tops, 1, i, by);
        // EQ down: past Echo's middle (27), past mono's (54 + 16), and no further.
        assert_eq!([26.0, 28.0, 69.0, 71.0, 900.0].map(|by| to(1, by)), [1, 2, 2, 3, 3]);
        // Mono up: past Echo's middle (27), past EQ's (54 + 49), never above the Volume.
        assert_eq!([-26.0, -28.0, -102.0, -104.0, -900.0].map(|by| to(3, by)), [3, 2, 2, 1, 1]);
        assert_eq!([0, 1, 2, 3].map(|i| to(i.max(1), 0.0)), [1, 1, 2, 3], "not moved: where it was");
    }
}

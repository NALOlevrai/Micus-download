//! Track headers (mockups-2027-01/round3/F-final.png): the name in a bar that is also the volume (drag it sideways,
//! double-click to rename), one speaker button for mute (click) and alone (hold), the L/R balance and the dB, and the
//! right-click menu. Dragging a header reorders the tracks (the canvas draws the drop line and ends the drag).

use super::{bubble::fit, theme::*};
use crate::core::model::{MAX_DB, MIN_DB, Track};
use eframe::egui::{self, pos2, vec2, Color32, CursorIcon, FontId, Pos2, Rect, Sense, Stroke, Ui};

pub const HEADER_W: f32 = 176.0;
const PAD_L: f32 = 12.0;
const PAD_R: f32 = 10.0;
/// Width of the dB label right of the balance.
const DB_W: f32 = 44.0;
/// Top of the name bar in its header, its height (also the side of the speaker button) and the gap between the two.
const BAR_TOP: f32 = 10.0;
const BAR_H: f32 = 28.0;
const BAR_GAP: f32 = 8.0;
/// How long the speaker is held down for "this track alone" (seconds).
pub const HOLD_SECS: f64 = 0.4;
/// Room at each end of the pan line for its L and R labels.
const PAN_LABEL_W: f32 = 12.0;
/// Room kept free at the bottom of a header for the height grip.
const GRIP_ROOM: f32 = 8.0;

pub enum TrackEvent {
    Select(usize),
    /// The speaker clicked (`Project::click_speaker`) or held (`Project::hold_speaker`).
    Speaker(usize),
    Alone(usize),
    /// While a slider moves; `EndTweak` closes the undo step.
    Volume(usize, f32),
    Pan(usize, f32),
    EndTweak,
    Rename(usize, String),
    /// A new empty track at this index.
    Add(usize),
    Duplicate(usize),
    Delete(usize),
    /// `to` counts after the track is taken out.
    Move { from: usize, to: usize },
}

#[derive(Default)]
pub struct Headers {
    /// Track id and the name being typed.
    rename: Option<(u64, String)>,
    /// Index of the header being dragged to reorder.
    pub grab: Option<usize>,
    /// The pointer is on a rail: the wheel turns it, the tracks do not scroll.
    pub on_rail: bool,
    /// The rail that was clicked and when: its undo step stays open as long as a second click can make it a double-click (back to the
    /// value before in one Ctrl+Z).
    click: Option<(egui::Id, f64)>,
    /// The volume when its bar was grabbed (the drag counts from it).
    from_db: f32,
    /// Track whose speaker hold already acted: the release is not a click.
    held: Option<u64>,
    /// Where a right click opens a header's menu (`App::canvas_menus` draws it): (control, track index).
    pub menus: Vec<(egui::Response, usize)>,
}

/// Closes the undo step of a rail's gesture (see `Headers::click`).
fn end_gesture(ui: &Ui, rail: &egui::Response, st: &mut Headers, out: &mut Vec<TrackEvent>) {
    if rail.double_clicked() || rail.middle_clicked() || rail.drag_stopped() {
        st.click = None;
        out.push(TrackEvent::EndTweak);
    } else if rail.clicked() {
        st.click = Some((rail.id, ui.input(|i| i.time)));
    }
}

/// One header in `rect`. `can_edit`: false while busy.
#[allow(clippy::too_many_arguments)]
pub fn header(ui: &mut Ui, rect: Rect, i: usize, t: &Track, audible: bool, selected: bool, can_edit: bool, st: &mut Headers, out: &mut Vec<TrackEvent>) {
    let id = ui.make_persistent_id(("track", t.id));
    if let Some((rail, at)) = st.click {
        let left = at + ui.ctx().options(|o| o.input_options.max_double_click_delay) - ui.input(|i| i.time);
        // Too late for a second click, or it is on something else.
        if left < 0.0 || ui.input(|i| i.pointer.any_pressed()) && ui.ctx().read_response(rail).is_none_or(|r| !r.contains_pointer()) {
            st.click = None;
            out.push(TrackEvent::EndTweak);
        } else {
            ui.ctx().request_repaint_after_secs(left as f32 + 0.01);
        }
    }
    let body = ui.interact(rect, id, Sense::click_and_drag());
    if body.clicked() || body.secondary_clicked() || body.drag_started() {
        out.push(TrackEvent::Select(i));
    }
    if body.drag_started() && can_edit {
        st.grab = Some(i);
    }
    st.menus.push((body.clone(), i));

    let p = ui.painter_at(rect);
    let base = if selected { BUTTON } else { HEADER_BG };
    // What sits on the header: dark on the selected one, grey on the others.
    let well = if selected { HEADER_BG } else { BUTTON };
    p.rect_filled(rect, 0, base);
    p.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, SEPARATOR));
    // Grip: the header drags to reorder.
    for dy in [7.0, 4.0] {
        p.hline(rect.center().x - 10.0..=rect.center().x + 10.0, rect.bottom() - dy, Stroke::new(1.0, RAIL_FILL.gamma_multiply(0.6)));
    }
    let col = track(t.color);
    let fade = |c: Color32| if audible { c } else { mix(c, base, 0.55) };
    // The track's colour, wider when it is the selected one.
    p.rect_filled(Rect::from_min_size(rect.min, vec2(if selected { 5.0 } else { 3.0 }, rect.height())), 0, fade(col));

    let (left, right) = (rect.left() + PAD_L, rect.right() - PAD_R);
    let button = Rect::from_min_size(pos2(right - BAR_H, rect.top() + BAR_TOP), vec2(BAR_H, BAR_H));
    let bar = Rect::from_min_max(pos2(left, button.top()), pos2(button.left() - BAR_GAP, button.bottom()));
    let mut hover = false;

    // The speaker: click = mute, hold = alone.
    let speaker = ui.interact(button, id.with("speaker"), Sense::click());
    st.menus.push((speaker.clone(), i));
    let pressed = speaker.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down());
    let mut ring = None;
    if pressed && can_edit && st.held != Some(t.id) && speaker.contains_pointer() {
        let held = ui.input(|i| i.time - i.pointer.press_start_time().unwrap_or(i.time));
        if held >= HOLD_SECS {
            st.held = Some(t.id);
            out.push(TrackEvent::Alone(i));
        } else {
            // Not shown for the length of an ordinary click.
            ring = (held > 0.12).then_some((held / HOLD_SECS) as f32);
            ui.ctx().request_repaint();
        }
    }
    if speaker.clicked() && can_edit && st.held != Some(t.id) {
        out.push(TrackEvent::Speaker(i));
    }
    if !pressed && st.held == Some(t.id) {
        st.held = None;
    }
    let state = if t.solo { Heard::Alone } else if t.mute { Heard::Muted } else if audible { Heard::Yes } else { Heard::Silenced };
    speaker.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, can_edit, format!("{}: {}", t.name, state.label())));
    let (fill, ink) = match state {
        Heard::Alone => (col, PAGE),
        Heard::Muted => (TEXT, PAGE),
        Heard::Yes => (if speaker.hovered() && can_edit { BUTTON_HOVER } else { well }, TEXT_QUIET),
        Heard::Silenced => (if speaker.hovered() && can_edit { BUTTON_HOVER } else { well }, FAINT),
    };
    p.rect_filled(button, CONTROL_RADIUS, fill);
    draw_speaker(&p, button.center(), ink, state);
    if let Some(done) = ring {
        let arc = (0..=(done * 32.0) as usize).map(|k| button.center() + 17.0 * egui::Vec2::angled(k as f32 / 32.0 * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2));
        p.add(egui::Shape::line(arc.collect(), Stroke::new(2.5, col)));
    }

    // The name bar, filled up to the volume.
    if st.rename.as_ref().is_some_and(|(rid, _)| *rid == t.id) {
        let tid = id.with("name");
        let (_, text) = st.rename.as_mut().unwrap();
        let resp = ui.put(bar, text_field(ui, tid, text).font(FontId::proportional(13.0)));
        if !resp.has_focus() && !resp.lost_focus() {
            resp.request_focus();
        }
        if resp.lost_focus() {
            let (_, name) = st.rename.take().unwrap();
            let name = name.trim().to_string();
            if !ui.input(|i| i.key_pressed(egui::Key::Escape)) && !name.is_empty() && name != t.name {
                out.push(TrackEvent::Rename(i, name));
            }
        }
    } else {
        let vol = ui.interact(bar, id.with("vol"), Sense::click_and_drag());
        st.menus.push((vol.clone(), i));
        hover |= vol.hovered();
        if vol.clicked() || vol.secondary_clicked() || vol.drag_started() {
            out.push(TrackEvent::Select(i));
        }
        if can_edit {
            let moved = || vol.interact_pointer_pos().zip(ui.input(|i| i.pointer.press_origin())).map(|(now, from)| now - from);
            if vol.drag_started() {
                st.from_db = t.volume_db;
                // Pulled up or down, the bar moves the track like the rest of the header.
                if moved().is_some_and(|d| d.y.abs() > d.x.abs()) {
                    st.grab = Some(i);
                }
            }
            if vol.double_clicked() {
                st.rename = Some((t.id, t.name.clone()));
            } else if vol.middle_clicked() {
                out.extend([TrackEvent::Volume(i, 0.0), TrackEvent::EndTweak]);
            } else if vol.dragged_by(egui::PointerButton::Primary)
                && st.grab.is_none()
                && let Some(d) = moved()
            {
                let db = (st.from_db + d.x / bar.width() * (MAX_DB - MIN_DB)) * 2.0;
                out.push(TrackEvent::Volume(i, (db.round() / 2.0).clamp(MIN_DB, MAX_DB)));
            }
            if vol.drag_stopped() {
                out.push(TrackEvent::EndTweak);
            }
            let (notches, over) = knob_wheel(ui, &vol);
            if notches != 0.0 {
                out.push(TrackEvent::Volume(i, (t.volume_db + 0.5 * notches).clamp(MIN_DB, MAX_DB)));
            }
            out.extend(over.then_some(TrackEvent::EndTweak));
        }
        p.rect_filled(bar, CONTROL_RADIUS, well);
        let filled = (t.volume_db - MIN_DB) / (MAX_DB - MIN_DB) * bar.width();
        // A sliver stays at the very bottom of the range.
        let part = Rect::from_min_size(bar.min, vec2(filled.max(4.0), bar.height()));
        p.with_clip_rect(part.intersect(p.clip_rect())).rect_filled(bar, CONTROL_RADIUS, fade(mix(col, HEADER_BG, 0.4)));
        let room = bar.shrink2(vec2(8.0, 0.0));
        let shown = fit(ui, &t.name, semibold(13.0), room.width());
        if shown != t.name && vol.hovered() {
            vol.clone().on_hover_text(&t.name);
        }
        p.with_clip_rect(room.intersect(p.clip_rect())).text(room.left_center(), egui::Align2::LEFT_CENTER, shown, semibold(13.0), if audible { Color32::WHITE } else { MUTED });
    }

    let pan_row = Rect::from_x_y_ranges(left..=right - DB_W, bar.bottom() + 10.0..=bar.bottom() + 28.0);
    // The pan line stops short of its L and R labels.
    let rail_x = pan_row.left()..pan_row.right();
    let pan_x = rail_x.start + PAN_LABEL_W..rail_x.end - PAN_LABEL_W;
    let to_x = |r: &std::ops::Range<f32>, v: f32, lo: f32, hi: f32| r.start + (v - lo) / (hi - lo) * (r.end - r.start);
    let from_x = |r: &std::ops::Range<f32>, x: f32| ((x - r.start) / (r.end - r.start)).clamp(0.0, 1.0);
    // A short track hides the row that doesn't fit above the height grip.
    let fits = |r: Rect| r.bottom() <= rect.bottom() - GRIP_ROOM;

    // Pan: the same rail with a center tick.
    if fits(pan_row) {
        let pan = ui.interact(pan_row, id.with("pan"), Sense::click_and_drag());
        hover |= pan.hovered();
        if can_edit {
            if pan.double_clicked() || pan.middle_clicked() {
                out.push(TrackEvent::Pan(i, 0.0));
            } else if let Some(pt) = pan.interact_pointer_pos().filter(|_| pan.is_pointer_button_down_on()) {
                let v = from_x(&pan_x, pt.x) * 2.0 - 1.0;
                // Snaps to the center, where it is easy to miss by a pixel.
                out.push(TrackEvent::Pan(i, if v.abs() < 0.04 { 0.0 } else { v }));
            }
            end_gesture(ui, &pan, st, out);
            let (notches, over) = knob_wheel(ui, &pan);
            if notches != 0.0 {
                out.push(TrackEvent::Pan(i, (((t.pan + 0.05 * notches) * 20.0).round() / 20.0).clamp(-1.0, 1.0)));
            }
            out.extend(over.then_some(TrackEvent::EndTweak));
        }
        let y = pan_row.center().y;
        let cx = (pan_x.start + pan_x.end) / 2.0;
        let label = |x: f32, align: egui::Align2, s: &str| p.text(pos2(x, y), align, s, FontId::proportional(11.0), fade(FAINT));
        label(rail_x.start, egui::Align2::LEFT_CENTER, "L");
        label(rail_x.end, egui::Align2::RIGHT_CENTER, "R");
        p.text(pos2(right, y), egui::Align2::RIGHT_CENTER, db_label(t.volume_db), FontId::proportional(11.0), fade(MUTED));
        rail(&p, pan_x.start..=pan_x.end, y, None, fade);
        p.vline(cx, y - 4.0..=y + 4.0, Stroke::new(1.0, fade(RULER_TICK)));
        thumb(&p, to_x(&pan_x, t.pan, -1.0, 1.0), y, fade(TEXT_QUIET));
    }

    if hover && can_edit {
        st.on_rail = true;
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
}

/// What the speaker button says about its track.
#[derive(Clone, Copy, PartialEq)]
enum Heard {
    Yes,
    Muted,
    Alone,
    /// Another track is alone.
    Silenced,
}

impl Heard {
    fn label(self) -> &'static str {
        match self {
            Heard::Yes => "playing",
            Heard::Muted => "muted",
            Heard::Alone => "alone",
            Heard::Silenced => "silenced",
        }
    }
}

/// A speaker around `c`: two waves when heard, a cross when muted, nothing when silenced.
fn draw_speaker(p: &egui::Painter, c: Pos2, ink: Color32, state: Heard) {
    let at = |x: f32, y: f32| c + vec2(x, y);
    p.rect_filled(Rect::from_min_max(at(-8.0, -3.0), at(-4.5, 3.0)), 0, ink);
    p.add(egui::Shape::convex_polygon(vec![at(-5.0, -3.0), at(-0.5, -7.0), at(-0.5, 7.0), at(-5.0, 3.0)], ink, Stroke::NONE));
    let line = Stroke::new(1.6, ink);
    match state {
        Heard::Muted => {
            p.line_segment([at(2.5, -3.0), at(8.5, 3.0)], line);
            p.line_segment([at(2.5, 3.0), at(8.5, -3.0)], line);
        }
        Heard::Yes | Heard::Alone => {
            for r in [4.5, 8.0] {
                let arc = (-4..=4).map(|k| at(-1.0, 0.0) + r * egui::Vec2::angled(k as f32 * 0.2));
                p.add(egui::Shape::line(arc.collect(), line));
            }
        }
        Heard::Silenced => {}
    }
}

/// "-3 dB", "+1.5 dB", "0 dB".
fn db_label(db: f32) -> String {
    let db = db + 0.0; // -0.0 shows as 0
    let s = if db.fract() == 0.0 { format!("{db:.0}") } else { format!("{db:.1}") };
    if db > 0.0 { format!("+{s} dB") } else { format!("{s} dB") }
}

#[cfg(test)]
mod tests {
    #[test]
    fn db_labels() {
        assert_eq!(super::db_label(0.0), "0 dB");
        assert_eq!(super::db_label(-3.0), "-3 dB");
        assert_eq!(super::db_label(1.5), "+1.5 dB");
    }
}

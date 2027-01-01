//! Track headers (mockup/png/Multitrack.png): name (double-click to rename), M / S, a volume
//! slider with its dB, a pan line with a dot, and the right-click menu. Dragging a header
//! reorders the tracks (the canvas draws the drop line and ends the drag).

use super::{bubble::fit, theme::*};
use crate::core::model::{MAX_DB, MIN_DB, Track};
use eframe::egui::{self, pos2, vec2, Color32, CursorIcon, FontId, Rect, Sense, Stroke, Ui};

pub const HEADER_W: f32 = 176.0;
const PAD_L: f32 = 12.0;
const PAD_R: f32 = 10.0;
/// Width of the dB label right of the volume rail (the pan row keeps the same margin).
const DB_W: f32 = 44.0;
const BOX: f32 = 18.0;
/// Room at each end of the pan line for its L and R labels.
const PAN_LABEL_W: f32 = 12.0;
/// Room kept free at the bottom of a header for the height grip.
const GRIP_ROOM: f32 = 8.0;

pub enum TrackEvent {
    Select(usize),
    Mute(usize),
    Solo(usize),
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
    if can_edit {
        body.context_menu(|ui| {
            ui.set_min_width(160.0);
            if ui.button("New empty track").clicked() {
                out.push(TrackEvent::Add(i + 1));
            }
            if ui.button("Duplicate").clicked() {
                out.push(TrackEvent::Duplicate(i));
            }
            if ui.button(egui::RichText::new("Delete").color(CLIP)).clicked() {
                out.push(TrackEvent::Delete(i));
            }
        });
    }

    let p = ui.painter_at(rect);
    p.rect_filled(rect, 0, if selected { BUTTON } else { HEADER_BG });
    p.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, SEPARATOR));
    // Grip: the header drags to reorder.
    for dy in [7.0, 4.0] {
        p.hline(rect.center().x - 10.0..=rect.center().x + 10.0, rect.bottom() - dy, Stroke::new(1.0, RAIL_FILL.gamma_multiply(0.6)));
    }
    let fade = |c: Color32| if audible { c } else { c.gamma_multiply(0.45) };
    // The track's colour, wider when it is the selected one.
    p.rect_filled(Rect::from_min_size(rect.min, vec2(if selected { 5.0 } else { 3.0 }, rect.height())), 0, fade(track(t.color)));

    // Name row: the name, then M and S on the right.
    let (left, right) = (rect.left() + PAD_L, rect.right() - PAD_R);
    let row = Rect::from_min_max(pos2(left, rect.top() + 6.0), pos2(right, rect.top() + 6.0 + BOX));
    let s_box = Rect::from_min_size(pos2(right - BOX, row.top()), vec2(BOX, BOX));
    let m_box = s_box.translate(vec2(-BOX - 3.0, 0.0));
    for (r, label, on, ev) in [(m_box, "M", t.mute, TrackEvent::Mute(i)), (s_box, "S", t.solo, TrackEvent::Solo(i))] {
        let resp = ui.interact(r, id.with(label), Sense::click());
        let fill = if on { TEXT } else if resp.hovered() && can_edit { BUTTON_HOVER } else if selected { HEADER_BG } else { BUTTON };
        p.rect_filled(r, 3, fill);
        p.text(r.center(), egui::Align2::CENTER_CENTER, label, semibold(11.0), if on { PAGE } else { MUTED });
        if resp.clicked() && can_edit {
            out.push(ev);
        }
    }
    let name_rect = Rect::from_min_max(row.min, pos2(m_box.left() - 6.0, row.bottom()));
    let editing = st.rename.as_ref().is_some_and(|(rid, _)| *rid == t.id);
    if editing {
        let tid = id.with("name");
        let (_, text) = st.rename.as_mut().unwrap();
        let resp = ui.put(name_rect.expand2(vec2(4.0, 1.0)), text_field(ui, tid, text).font(FontId::proportional(13.0)));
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
        let color = if !audible && !selected { RAIL_FILL } else { TEXT };
        let shown = fit(ui, &t.name, semibold(13.0), name_rect.width());
        if shown != t.name && ui.rect_contains_pointer(name_rect) {
            body.clone().on_hover_text(&t.name);
        }
        p.with_clip_rect(name_rect).text(pos2(left, row.center().y), egui::Align2::LEFT_CENTER, shown, semibold(13.0), color);
        if body.double_clicked() && can_edit && name_rect.contains(body.interact_pointer_pos().unwrap_or_default()) {
            st.rename = Some((t.id, t.name.clone()));
        }
    }

    // Volume: a rail filled up to the knob, the dB on the right.
    let rail_x = left..right - DB_W;
    let vol_row = Rect::from_x_y_ranges(left..=rail_x.end, row.bottom() + 4.0..=row.bottom() + 20.0);
    let pan_row = Rect::from_x_y_ranges(left..=rail_x.end, vol_row.bottom() + 4.0..=vol_row.bottom() + 18.0);
    // The pan line stops short of its L and R labels.
    let pan_x = rail_x.start + PAN_LABEL_W..rail_x.end - PAN_LABEL_W;
    let to_x = |r: &std::ops::Range<f32>, v: f32, lo: f32, hi: f32| r.start + (v - lo) / (hi - lo) * (r.end - r.start);
    let from_x = |r: &std::ops::Range<f32>, x: f32| ((x - r.start) / (r.end - r.start)).clamp(0.0, 1.0);
    // A short track hides the rows that don't fit above the height grip.
    let fits = |r: Rect| r.bottom() <= rect.bottom() - GRIP_ROOM;
    let mut hover = false;
    if fits(vol_row) {
        let vol = ui.interact(vol_row, id.with("vol"), Sense::click_and_drag());
        hover |= vol.hovered();
        if can_edit {
            if vol.double_clicked() || vol.middle_clicked() {
                out.push(TrackEvent::Volume(i, 0.0));
            } else if let Some(pt) = vol.interact_pointer_pos().filter(|_| vol.is_pointer_button_down_on()) {
                let db = (MIN_DB + from_x(&rail_x, pt.x) * (MAX_DB - MIN_DB)) * 2.0;
                out.push(TrackEvent::Volume(i, db.round() / 2.0));
            }
            end_gesture(ui, &vol, st, out);
            let (notches, over) = knob_wheel(ui, &vol);
            if notches != 0.0 {
                out.push(TrackEvent::Volume(i, (t.volume_db + 0.5 * notches).clamp(MIN_DB, MAX_DB)));
            }
            out.extend(over.then_some(TrackEvent::EndTweak));
        }
        let y = vol_row.center().y;
        let kx = to_x(&rail_x, t.volume_db, MIN_DB, MAX_DB);
        rail(&p, rail_x.start..=rail_x.end, y, Some((rail_x.start..=kx, RAIL_FILL)), fade);
        thumb(&p, kx, y, fade(TEXT_QUIET));
        p.text(pos2(right, y), egui::Align2::RIGHT_CENTER, db_label(t.volume_db), FontId::proportional(11.0), fade(FAINT));
    }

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
        rail(&p, pan_x.start..=pan_x.end, y, None, fade);
        p.vline(cx, y - 4.0..=y + 4.0, Stroke::new(1.0, fade(RULER_TICK)));
        thumb(&p, to_x(&pan_x, t.pan, -1.0, 1.0), y, fade(TEXT_QUIET));
    }

    if hover && can_edit {
        st.on_rail = true;
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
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

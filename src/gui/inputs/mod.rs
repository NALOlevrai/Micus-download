//! Where notes come from. Each input is its own file here and registered by one line in `all`; it only
//! sends `NoteEvent`s (note on and off, pitch and expression), so the synth never knows which
//! input played. Removing an input is its file and its line; MIDI later is one new file.

pub mod gamepad;
pub mod keyboard;
pub mod mic;
pub mod mouse;

use super::{live::VoiceTx, theme::*};
use crate::core::{instrument::{pad::{self, ArpStyle}, sung::{VoiceOpts, VoiceSrc}, Frame, NoteEvent, Sound}, model::TEMPOS, record};
use eframe::egui::{self, pos2, Color32, Key, Modifiers, Painter, Pos2, Rect, Ui};
use std::time::Instant;

/// The names in the settings of the inputs that have settings of their own.
pub const GAMEPAD: &str = "Gamepad";
pub const MOUSE: &str = "Mouse";
pub const MIC: &str = "Microphone";

/// The microphone's settings: the Voice | Notes switch (`notes`), the Tune knob (0..100) and the level marker (rms, 0 = the room sets it).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Feel {
    pub notes: bool,
    pub tune: u8,
    pub gate: f32,
    /// The Monitor button: the voice (Voice) or the sung notes (Notes) are heard while singing.
    pub monitor: bool,
}

impl Feel {
    /// The saved choices.
    pub fn of(s: &crate::core::settings::Settings) -> Feel {
        Feel { notes: s.voice_notes, tune: s.tune, gate: s.voice_gate, monitor: s.voice_monitor }
    }
}

/// What an input may need from the app when it turns on or off.
pub struct Env<'a> {
    pub ctx: &'a egui::Context,
    /// The microphone chosen in Settings; `None` = the Windows default (tests have a fake one).
    #[cfg_attr(test, allow(dead_code))]
    pub device: Option<&'a str>,
}

/// What an input that hears sound (the microphone) offers so that R records a voice take: the audio
/// goes to a take file, the pitch readings come out as they are heard.
pub trait Hears {
    /// Starts keeping the audio in `take`'s file; the readings of the take start at its first sample.
    fn begin_take(&mut self, take: &record::Take, env: &Env) -> Result<(), String>;
    /// How a take made now is made (Tune, octave shift, voice options), with no readings yet.
    fn setup(&self) -> VoiceSrc;
    /// The readings made since the last call.
    fn take_frames(&mut self) -> Vec<Frame>;
    /// What the open input has written of its take so far.
    fn live(&self) -> Option<std::sync::Arc<record::Live>>;
    /// The device went away: nothing more comes.
    fn lost(&self) -> bool;
    /// Stops the take (the input goes on listening). Its audio file is complete when this returns.
    fn end_take(&mut self, env: &Env) -> Ended;
}

pub struct Ended {
    /// The readings not yet given by `take_frames`.
    pub frames: Vec<Frame>,
    /// When the take's first sample was captured (`record::line_up`).
    pub captured: Option<i64>,
    /// The audio file could not be written (the take keeps what was written).
    pub error: Option<String>,
}

pub trait Input {
    /// The input's key in the settings.
    fn name(&self) -> &'static str;

    /// The word next to its icon in the strip's list.
    fn label(&self) -> &'static str;

    /// The list's icon: a small drawing around `c`.
    fn icon(&self, p: &Painter, c: Pos2, color: Color32);

    /// True for a key press this input plays with: the editor shortcuts do not get it. `key` is the
    /// physical key (the key's place on a QWERTY board, so it is the same on AZERTY).
    fn owns(&self, key: Key, mods: Modifiers) -> bool;

    /// True when the input plays with keys: a text field that takes the keys then ends its notes. The microphone listens on.
    fn uses_keys(&self) -> bool {
        true
    }

    /// The notes this frame's input makes. `active`: the strip is open and no text field has the keys.
    fn events(&mut self, ctx: &egui::Context, active: bool) -> Vec<NoteEvent>;

    /// Notes the input already put in the synth's ring itself (see `connect`), and when: they only need recording in a take.
    fn played(&mut self) -> Vec<(Instant, NoteEvent)> {
        Vec::new()
    }

    /// The app's own buttons (record, play) pressed since the last look, as `pad` bits.
    fn presses(&mut self) -> u16 {
        0
    }

    /// A take is being recorded (for an input that draws a record button).
    fn set_recording(&mut self, _on: bool) {}

    /// What sounds now, for a take that starts under it.
    fn held(&mut self) -> Vec<NoteEvent> {
        Vec::new()
    }

    /// The way to the synth's ring, for an input that plays faster than a screen frame.
    fn connect(&mut self, _tx: VoiceTx) {}

    /// The way the microphone's samples reach the live output (hearing yourself).
    fn monitor(&mut self, _m: std::sync::Arc<super::monitor::Monitor>) {}

    /// The voice options kept in the settings.
    fn set_voice(&mut self, _opts: VoiceOpts) {}

    /// Ends every note that is held (the window lost focus, another track was selected).
    fn release_all(&mut self) -> Vec<NoteEvent>;

    /// Draws the input's own view in the bottom strip; clicks on it make notes too.
    fn view(&mut self, ui: &mut Ui, rect: Rect) -> Vec<NoteEvent>;

    /// The input is on (chosen, on a selected instrument track) or off. `Err`: it can't be, say why.
    fn activate(&mut self, _on: bool, _env: &Env) -> Result<(), String> {
        Ok(())
    }

    /// Something went wrong since the last look (the device went away): the app then falls back to the keyboard.
    fn problem(&mut self) -> Option<String> {
        None
    }

    /// 0..1 while the input is listening (tests tell by it whether the mic is on).
    #[cfg(test)]
    fn level(&self) -> Option<f32> {
        None
    }

    /// The microphone's settings: as the settings file (at launch) or the sound panel has them, and as they are now.
    fn set_feel(&mut self, _feel: Feel) {}

    fn feel(&self) -> Option<Feel> {
        None
    }

    /// The scale and key of the song, and this input's own octave.
    fn set_scale(&mut self, scale: u8, key: u8, octave: i32);

    /// The input itself changed its octave, or the key (the D-pad): the new (key, octave). Until this is asked it keeps its own.
    fn scale_changed(&mut self) -> Option<(u8, i32)>;

    /// The right column is there, under the input's Octave the song's Scale, Key and Tempo (not on the microphone's Voice).
    fn has_column(&self) -> bool {
        true
    }

    /// How the gamepad's cascade runs in the open song, and the song's tempo.
    fn set_arp_style(&mut self, _style: ArpStyle, _tempo: f32) {}

    /// The sound the input plays.
    fn set_sound(&mut self, _sound: &Sound) {}

    /// The pad itself changed it (two presses on X): the new one.
    fn arp_changed(&mut self) -> Option<ArpStyle> {
        None
    }

    /// The column of its grid the gamepad's cascade is in, while it runs.
    fn arp_column(&self) -> Option<u8> {
        None
    }

    /// A knob was let go or a choice changed in the view: the new settings of the voice view.
    fn feel_changed(&mut self) -> Option<Feel> {
        None
    }

    fn hears(&mut self) -> Option<&mut dyn Hears> {
        None
    }

    /// Tests: what the microphone hears, instead of a device.
    #[cfg(test)]
    fn fake_source(&mut self, _signal: std::sync::Arc<Vec<f32>>) {}

    /// Tests: the pad in hand (`None`: unplugged), and whether the window is in front.
    #[cfg(test)]
    fn fake_pad(&mut self, _pad: Option<crate::core::instrument::pad::Pad>, _front: bool) {}

    /// Tests: `buttons` pressed alone, let go once the pad was looked at `looks` times.
    #[cfg(test)]
    fn fake_tap(&mut self, _buttons: u16, _looks: usize) {}

    /// Tests: where the mouse is (window points) and its buttons (`mouse` bits); `None`: another window is in front.
    #[cfg(test)]
    fn fake_mouse(&mut self, _at: Option<(Pos2, u8)>) {}

    /// Tests: readings of the voice made since the microphone opened (one per 10 ms of sound).
    #[cfg(test)]
    fn heard(&self) -> usize {
        0
    }

    /// Tests: pitch points drawn in the lane so far.
    #[cfg(test)]
    fn lane_len(&self) -> usize {
        0
    }
}

/// Every input, in the order of the selector.
pub fn all() -> Vec<Box<dyn Input>> {
    vec![Box::new(keyboard::Keyboard::new()), Box::new(mic::Mic::new()), Box::new(gamepad::Gamepad::new()), Box::new(mouse::Mouse::new())]
}

/// From one row of a view's right column to the next.
const STEP: f32 = 40.0;

/// The middle of row `i` of the right column: Octave, Scale, Key, Tempo.
fn row_y(col: Rect, i: usize) -> f32 {
    col.center().y + (i as f32 - 1.5) * STEP
}
/// Width of the label column of a row (`Octave`, `Scale`); tighter in a narrow column so the controls keep some room.
pub fn label_w(col: Rect) -> f32 {
    if col.width() < 150.0 { 46.0 } else { 60.0 }
}

/// A view's centre (all the width the right column leaves) and its right column (`row_y`: the same for every input), in the
/// strip `rect` given to `view`. Draws the thin separator between them.
pub fn columns(ui: &Ui, rect: Rect) -> (Rect, Rect) {
    let (centre, col) = split(rect);
    ui.painter().vline(centre.right(), rect.y_range(), egui::Stroke::new(1.0, BORDER));
    (centre, col)
}

/// The same two places, nothing drawn. A small window gives the column 45 % of the strip, never less than what its boxes need.
pub fn split(rect: Rect) -> (Rect, Rect) {
    let x = rect.right() - 240f32.min((rect.width() * 0.45).max(176.0));
    (Rect::from_min_max(rect.min, pos2(x, rect.bottom())), Rect::from_min_max(pos2(x + PAD, rect.top()), pos2(rect.right() - PAD, rect.bottom())))
}

/// Where the middle of a drawing `w` wide goes: under the arrow that folds the strip (the middle of the panel `ui` is), or as near as
/// the view's `centre` allows with a margin of 12 px.
pub fn under_arrow(ui: &Ui, centre: Rect, w: f32) -> f32 {
    let room = (centre.width() - w - 24.0).max(0.0) / 2.0;
    let mid = centre.center().x + (ui.max_rect().center().x - centre.center().x).clamp(-room, room);
    #[cfg(test)]
    ui.ctx().data_mut(|d| d.insert_temp(ui.make_persistent_id("drawing"), Rect::from_center_size(pos2(mid, centre.center().y), egui::vec2(w, centre.height()))));
    mid
}

/// Where every control of a row sits: from the end of the label column to the column's right edge, one row tall, centred on `cy`.
pub fn control_rect(col: Rect, cy: f32) -> Rect {
    Rect::from_min_max(pos2(col.left() + label_w(col), cy - CONTROL_H / 2.0), pos2(col.right(), cy + CONTROL_H / 2.0))
}

/// A small grey label at the left of a settings row, centred on `cy`.
pub fn row_label(ui: &Ui, col: Rect, cy: f32, text: &str) {
    ui.painter().text(pos2(col.left(), cy), egui::Align2::LEFT_CENTER, text, egui::FontId::proportional(12.0), MUTED);
}

/// `Octave  ‹ 4 ›` across `col` (the same in every input). `can`: whether it may go down, and up. Returns -1, 0 or 1: the arrow that was
/// clicked (an arrow at its limit is dimmed and does nothing).
pub fn octave_group(ui: &mut Ui, col: Rect, octave: i32, (can_down, can_up): (bool, bool)) -> i32 {
    use egui::{vec2, Align2, FontId, Sense};
    row_label(ui, col, row_y(col, 0), "Octave");
    let ctl = control_rect(col, row_y(col, 0));
    let mut step = 0;
    // The arrows sit on the control's two edges; in a tight column they shrink so the value keeps its place between them.
    let size = vec2(CONTROL_H.min((ctl.width() - 18.0) / 2.0), CONTROL_H);
    for (r, way, by, sign, glyph, enabled) in [
        (Rect::from_min_size(ctl.min, size), "down", -1, "-", "\u{2039}", can_down),
        (Rect::from_min_size(pos2(ctl.right() - size.x, ctl.top()), size), "up", 1, "+", "\u{203a}", can_up),
    ] {
        let resp = ui.interact(r, ui.make_persistent_id(format!("oct-{way}")), Sense::click());
        ui.painter().rect_filled(r, CONTROL_RADIUS, if resp.hovered() && enabled { BUTTON_HOVER } else { BUTTON });
        ui.painter().text(r.center() - vec2(0.0, 1.0), Align2::CENTER_CENTER, glyph, FontId::proportional(22.0), if enabled { TEXT } else { MUTED.gamma_multiply(0.45) });
        if resp.on_hover_text(format!("Octave {sign}")).clicked() && enabled {
            step = by;
        }
    }
    // Counted from the octave at rest.
    let shown = match octave - keyboard::START_OCTAVE {
        0 => "0".to_string(),
        by => format!("{by:+}"),
    };
    ui.painter().text(ctl.center(), Align2::CENTER_CENTER, shown, FontId::proportional(22.0), TEXT);
    step
}

/// The song's rows of the right column, under Octave, the same whatever plays: Scale and Key (`key`), Tempo. Returns the ones that were
/// changed, and whether a gesture on the tempo ended. `locked`: Scale, and Key, can't be changed now (dimmed). `two`: the input plays Major or
/// Minor only (`mouse::minor`): those two are listed, lit on what it plays, and the song's scale stays until one is picked.
pub fn song_rows(ui: &mut Ui, col: Rect, key: (u8, u8), tempo: f32, locked: [bool; 2], two: bool) -> (Option<(u8, u8)>, Option<f32>, bool) {
    let mut to = key;
    for (i, label, id, now, names) in [(1, "Scale", "scale", &mut to.0, &pad::SCALES[..]), (2, "Key", "key", &mut to.1, &pad::KEYS[..])] {
        song_row(ui, col, i, label, |ui, r| {
            if locked[i - 1] {
                ui.disable();
            }
            let two = two && i == 1;
            let lit = if two { 1 + mouse::minor(*now) as u8 } else { *now };
            let mut to = lit;
            egui::ComboBox::from_id_salt(id).icon(combo_arrow).width(r.width()).wrap_mode(egui::TextWrapMode::Truncate).selected_text(names[lit as usize]).show_ui(ui, |ui| {
                for (i, name) in names.iter().enumerate().filter(|(i, _)| !two || (1..=2).contains(i)) {
                    ui.selectable_value(&mut to, i as u8, *name);
                }
            });
            if to != lit {
                *now = to;
            }
        });
    }
    let (bpm, end) = song_row(ui, col, 3, "Tempo", |ui, r| {
        box_look(ui);
        let (mut v, decimals) = (tempo, (tempo.fract() != 0.0) as usize);
        // Drag, or a click to type: what is typed counts once it is whole.
        let resp = ui.add_sized(r.size(), egui::DragValue::new(&mut v).range(TEMPOS.0..=TEMPOS.1).speed(0.5).fixed_decimals(decimals).suffix(" bpm").update_while_editing(false));
        #[cfg(test)]
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("tempo-box"), resp.rect));
        let (notches, burst_over) = knob_wheel(ui, &resp);
        if resp.dragged() || notches != 0.0 {
            v = (v + notches).round().clamp(TEMPOS.0, TEMPOS.1);
        }
        (Some(v).filter(|v| *v != tempo), resp.drag_stopped() || burst_over || resp.changed() && !resp.dragged())
    });
    (Some(to).filter(|to| *to != key), bpm, end)
}

/// Row `i` of the right column: its label, and `add` in the place of its control, as tall and as round as the others.
fn song_row<R>(ui: &mut Ui, col: Rect, i: usize, label: &str, add: impl FnOnce(&mut Ui, Rect) -> R) -> R {
    row_label(ui, col, row_y(col, i), label);
    let r = control_rect(col, row_y(col, i));
    ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
        ui.spacing_mut().interact_size.y = CONTROL_H;
        let w = &mut ui.visuals_mut().widgets;
        for w in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
            w.corner_radius = CONTROL_RADIUS.into();
        }
        add(ui, r)
    })
    .inner
}

/// A two-way switch (`Voice | Notes`) filling `r`: the chosen side has a dim `accent` fill and `accent` text. Returns the side clicked.
pub fn segmented(ui: &mut Ui, r: Rect, id: &str, labels: [&str; 2], chosen: usize) -> Option<usize> {
    use egui::{Align2, FontId, Sense, Stroke, StrokeKind};
    ui.painter().rect(r, CONTROL_RADIUS, BUTTON, Stroke::new(1.0, BORDER_STRONG), StrokeKind::Inside);
    let mut clicked = None;
    for (i, label) in labels.into_iter().enumerate() {
        let (x0, x1) = (r.left() + r.width() / 2.0 * i as f32, r.left() + r.width() / 2.0 * (i + 1) as f32);
        let half = Rect::from_min_max(pos2(x0, r.top()), pos2(x1, r.bottom()));
        let resp = ui.interact(half, ui.make_persistent_id((id, i)), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, chosen == i, label));
        let on = chosen == i;
        if on || resp.hovered() {
            ui.painter().rect_filled(half.shrink(1.0), 5, if on { accent(ui).gamma_multiply(0.22) } else { BUTTON_HOVER });
        }
        ui.painter().text(half.center(), Align2::CENTER_CENTER, label, FontId::proportional(13.0), if on { accent(ui) } else { MUTED });
        if resp.clicked() && !on {
            clicked = Some(i);
        }
    }
    clicked
}

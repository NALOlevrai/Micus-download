//! Where notes come from. Each input is its own file here and registered by one line in `all`; it only
//! sends `NoteEvent`s (note on and off, pitch and expression), so the synth never knows which
//! input played. Removing an input is its file and its line; MIDI later is one new file.

pub mod gamepad;
pub mod keyboard;
pub mod mic;
pub mod mouse;

use super::{live::VoiceTx, theme::*};
use crate::core::{instrument::{pad::{self, ArpStyle}, sung::{VoiceOpts, VoiceSrc}, Frame, NoteEvent, Sound}, model::{TEMPO, TEMPOS}, record};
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

    /// The input's octave, and whether it may go down, and up.
    fn octave_now(&mut self) -> (i32, (bool, bool));

    /// Moves it.
    fn step_octave(&mut self, by: i32);

    /// The right column (`song_block`) is there: not on the microphone's Voice, nor where a drum kit is played note by note.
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

/// Width of the label column of a row (`Octave`, `Scale`); tighter in a narrow column so the controls keep some room.
pub fn label_w(col: Rect) -> f32 {
    if col.width() < 150.0 { 46.0 } else { 60.0 }
}

/// A view's centre (all the width the right column leaves) and its right column (`song_block`: the same for every input), in the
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

/// What the block on the right of the strip shows: only what serves the input.
pub struct Shows {
    /// The input's octave, and whether it may go down, and up.
    pub octave: (i32, (bool, bool)),
    pub scale: u8,
    pub key: u8,
    /// All notes has no key, except for the inputs that play chords: they are always in one.
    pub keyed: bool,
    /// The input plays Major or Minor only (`mouse::minor`): those two are listed, lit on what it plays.
    pub two: bool,
    pub tempo: Option<f32>,
    /// A sung take is recording: it keeps what it began with.
    pub locked: bool,
}

/// What was changed on it.
#[derive(Default)]
pub struct Picked {
    pub octave: i32,
    pub key: Option<(u8, u8)>,
    pub bpm: Option<f32>,
    /// A gesture on the tempo ended.
    pub tempo_end: bool,
}

const SCALE_H: f32 = 26.0;
const PIANO_H: f32 = 70.0;
const BOX_H: f32 = 36.0;
const GAP: f32 = 6.0;
/// The note names the scale buttons show, and the shorter ones for a strip too narrow for them.
const SCALE_NAMES: [[&str; 5]; 2] = [["All", "Major", "Minor", "Pentatonic", "Blues"], ["All", "Maj", "Min", "Penta", "Blues"]];

/// The scales, a one-octave piano (the root in the track's colour, the scale's notes light; a click makes a note the root), Octave and Tempo.
pub fn song_block(ui: &mut Ui, col: Rect, s: Shows) -> Picked {
    let mut out = Picked::default();
    let top = (col.center().y - (SCALE_H + PIANO_H + BOX_H + 2.0 * GAP) / 2.0).round();
    let row = |y: f32, h: f32| Rect::from_min_size(pos2(col.left(), y), egui::vec2(col.width(), h));
    let scales = row(top, SCALE_H);
    let piano = row(scales.bottom() + GAP, PIANO_H);
    let boxes = row(piano.bottom() + GAP, BOX_H);
    ui.add_enabled_ui(!s.locked, |ui| {
        if let Some(scale) = scale_row(ui, scales, s.scale, s.two) {
            out.key = Some((scale, s.key));
        }
        // What plays: Major or Minor for the mouse, whatever the song says.
        let scale = if s.two { 1 + mouse::minor(s.scale) as u8 } else { s.scale };
        if let Some(key) = one_octave(ui, piano, scale, s.key, s.keyed || scale != 0) {
            out.key = Some((s.scale, key));
        }
    });
    let both = s.tempo.is_some();
    let w = if both { (col.width() - GAP) / 2.0 } else { col.width() };
    out.octave = octave_box(ui, Rect::from_min_size(boxes.min, egui::vec2(w, BOX_H)), s.octave.0, s.octave.1);
    if let Some(tempo) = s.tempo {
        (out.bpm, out.tempo_end) = tempo_group(ui, Rect::from_min_max(pos2(boxes.right() - w, boxes.top()), boxes.max), tempo);
    }
    out
}

fn scale_row(ui: &mut Ui, r: Rect, scale: u8, two: bool) -> Option<u8> {
    use egui::{Align2, FontId, Sense};
    let (listed, lit) = if two { (1..3, 1 + mouse::minor(scale) as u8) } else { (0..5, scale) };
    let width = |ui: &Ui, t: &str, size: f32| ui.painter().layout_no_wrap(t.to_string(), FontId::proportional(size), TEXT).size().x;
    let gap = 3.0;
    let gaps = gap * (listed.len() - 1) as f32;
    // The real names, smaller before shorter.
    let fits = [(0, 12.0), (0, 11.0), (0, 10.0), (1, 11.0), (1, 9.5)].into_iter().find(|&(n, size)| listed.clone().map(|i| width(ui, SCALE_NAMES[n][i], size) + 6.0).sum::<f32>() + gaps <= r.width());
    let (names, size) = fits.unwrap_or((1, 9.0));
    let widths: Vec<f32> = listed.clone().map(|i| width(ui, SCALE_NAMES[names][i], size)).collect();
    let pad = (r.width() - gaps - widths.iter().sum::<f32>()) / listed.len() as f32;
    let (mut x, mut to) = (r.left(), None);
    for (i, w) in listed.zip(widths) {
        let b = Rect::from_min_size(pos2(x, r.top()), egui::vec2(w + pad, r.height()));
        x = b.right() + gap;
        let resp = ui.interact(b, ui.make_persistent_id(("scale", i)), Sense::click());
        let on = i as u8 == lit;
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, format!("Scale: {}", SCALE_NAMES[0][i])));
        let fill = if on { accent(ui) } else if resp.hovered() { BUTTON_HOVER } else { BUTTON };
        ui.painter().rect_filled(b, CONTROL_RADIUS, fill);
        ui.painter().text(b.center(), Align2::CENTER_CENTER, SCALE_NAMES[names][i], FontId::proportional(size), if on { dark(accent(ui)) } else { TEXT });
        if resp.clicked() && !on {
            to = Some(i as u8);
        }
    }
    to
}

/// One octave, C to B. `keyed`: the key counts (and can be chosen).
fn one_octave(ui: &mut Ui, r: Rect, scale: u8, key: u8, keyed: bool) -> Option<u8> {
    use egui::{vec2, Align2, FontId, Sense};
    let steps = pad::scale_steps(scale);
    let gap = 2.0;
    let white_w = (r.width() - 6.0 * gap) / 7.0;
    let black = vec2(white_w * 0.68, r.height() * 0.58);
    let whites = [0u8, 2, 4, 5, 7, 9, 11].into_iter().enumerate().map(|(i, n)| (n, Rect::from_min_size(pos2(r.left() + i as f32 * (white_w + gap), r.top()), vec2(white_w, r.height()))));
    let blacks = [(1u8, 1), (3, 2), (6, 4), (8, 5), (10, 6)].into_iter().map(|(n, below)| (n, Rect::from_min_size(pos2(r.left() + below as f32 * (white_w + gap) - gap / 2.0 - black.x / 2.0, r.top()), black)));
    let mut to = None;
    // The black keys last: they lie on top, drawn and clicked.
    for (note, k) in whites.chain(blacks) {
        let is_black = pad::KEYS[note as usize].len() > 1;
        let resp = ui.interact(k, ui.make_persistent_id(("root", note)), if keyed { Sense::click() } else { Sense::hover() });
        let root = keyed && note == key;
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, keyed, root, format!("Key: {}", pad::KEYS[note as usize])));
        let within = steps.is_none_or(|s| s.contains(&((note as i32 - key as i32).rem_euclid(12))));
        let (fill, ink) = match (root, within, is_black) {
            (true, ..) => (accent(ui), dark(accent(ui))),
            (_, true, _) => (mix(accent(ui), Color32::WHITE, 0.6), dark(accent(ui))),
            (_, false, true) => (PAGE, MUTED),
            (_, false, false) => (BORDER_STRONG, MUTED),
        };
        let round = egui::CornerRadius { nw: 0, ne: 0, sw: 4, se: 4 };
        ui.painter().rect(k, round, fill, egui::Stroke::new(1.0, HEADER_BG), egui::StrokeKind::Outside);
        // A black key out of the scale is too dark for a name.
        if !is_black || within || root {
            ui.painter().text(k.center_bottom() - vec2(0.0, 9.0), Align2::CENTER_CENTER, pad::KEYS[note as usize], FontId::proportional(if is_black { 9.0 } else { 11.0 }), ink);
        }
        if resp.clicked() && !root {
            to = Some(note);
        }
    }
    to
}

/// A box with a small name over its number, between two arrows. Returns the arrow clicked (-1, 0, 1), whether a middle click was seen on an
/// arrow, and the box's own response.
fn number_box(ui: &mut Ui, r: Rect, name: &str, (can_down, can_up): (bool, bool), ids: [&str; 2]) -> (i32, bool, egui::Response) {
    use egui::{vec2, Align2, FontId, Sense};
    let whole = ui.interact(r, ui.make_persistent_id(name), Sense::click());
    whole.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, name));
    ui.painter().rect_filled(r, CONTROL_RADIUS, BUTTON);
    ui.painter().text(pos2(r.center().x, r.top() + 10.0), Align2::CENTER_CENTER, name, FontId::proportional(10.0), MUTED);
    let (mut step, mut reset) = (0, false);
    let size = vec2(22.0f32.min(r.width() / 4.0), r.height());
    for (a, id, by, glyph, enabled) in [(Rect::from_min_size(r.min, size), ids[0], -1, "\u{2039}", can_down), (Rect::from_min_size(pos2(r.right() - size.x, r.top()), size), ids[1], 1, "\u{203a}", can_up)] {
        let resp = ui.interact(a, ui.make_persistent_id(id), Sense::click());
        if resp.hovered() && enabled {
            ui.painter().rect_filled(a, CONTROL_RADIUS, BUTTON_HOVER);
        }
        ui.painter().text(a.center() - vec2(0.0, 1.0), Align2::CENTER_CENTER, glyph, FontId::proportional(20.0), if enabled { TEXT } else { MUTED.gamma_multiply(0.45) });
        reset |= resp.middle_clicked();
        if resp.clicked() && enabled {
            step = by;
        }
    }
    (step, reset, whole)
}

/// `‹ Octave 0 ›`, counted from the octave at rest. Returns how far it was moved.
fn octave_box(ui: &mut Ui, r: Rect, octave: i32, can: (bool, bool)) -> i32 {
    let (step, reset, resp) = number_box(ui, r, "Octave", can, ["oct-down", "oct-up"]);
    let mut v = (octave + step) as f32;
    let range = keyboard::MIN_OCTAVE as f32..=keyboard::MAX_OCTAVE as f32;
    if can.0 || can.1 {
        number_rule(ui, &resp, &mut v, range, 1.0, keyboard::START_OCTAVE as f32, reset);
    }
    let shown = match octave - keyboard::START_OCTAVE {
        0 => "0".to_string(),
        by => format!("{by:+}"),
    };
    ui.painter().text(pos2(r.center().x, r.bottom() - 13.0), egui::Align2::CENTER_CENTER, shown, semibold(15.0), TEXT);
    v as i32 - octave
}

/// The song's tempo: arrows, drag, or a click to type. Returns the new one, and whether a gesture on it ended.
fn tempo_group(ui: &mut Ui, r: Rect, tempo: f32) -> (Option<f32>, bool) {
    let (step, reset, whole) = number_box(ui, r, "Tempo", (tempo > TEMPOS.0, tempo < TEMPOS.1), ["tempo-down", "tempo-up"]);
    let (mut v, decimals) = (tempo, (tempo.fract() != 0.0) as usize);
    let middle = Rect::from_min_max(pos2(r.left() + 22.0, r.top() + 17.0), pos2(r.right() - 22.0, r.bottom() - 1.0));
    let number = ui
        .scope_builder(egui::UiBuilder::new().max_rect(middle), |ui| {
            let style = ui.style_mut();
            style.spacing.interact_size.y = middle.height();
            style.spacing.button_padding = egui::Vec2::ZERO;
            style.override_font_id = Some(semibold(15.0));
            let w = &mut style.visuals.widgets;
            for w in [&mut w.inactive, &mut w.hovered, &mut w.active] {
                (w.weak_bg_fill, w.bg_fill, w.bg_stroke) = (Color32::TRANSPARENT, Color32::TRANSPARENT, egui::Stroke::NONE);
            }
            // What is typed counts once it is whole.
            ui.add_sized(middle.size(), egui::DragValue::new(&mut v).range(TEMPOS.0..=TEMPOS.1).speed(0.5).fixed_decimals(decimals).update_while_editing(false))
        })
        .inner;
    #[cfg(test)]
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("tempo-box"), number.rect));
    if step != 0 {
        v = (v + step as f32).round().clamp(TEMPOS.0, TEMPOS.1);
    }
    let end = number_rule(ui, &whole, &mut v, TEMPOS.0..=TEMPOS.1, 1.0, TEMPO, reset || number.middle_clicked());
    (Some(v).filter(|v| *v != tempo), number.drag_stopped() || end || step != 0 || number.changed() && !number.dragged())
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

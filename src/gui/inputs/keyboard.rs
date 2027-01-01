//! The computer keyboard as a piano. Keys are found by their place on the board (egui's `physical_key`),
//! so it works on AZERTY and QWERTY: the home row is the white keys, the row above the black ones.
//! The letters drawn on the keys come from the current Windows layout.

use super::Input;
use crate::{
    core::instrument::{gm, pad::scale_steps, NoteEvent, Sound},
    gui::theme::*,
};
use eframe::egui::{self, pos2, vec2, Align2, Color32, Event, Key, Modifiers, Rect, Sense, Ui};

const VELOCITY: u8 = 100;
pub const MIN_OCTAVE: i32 = 1;
pub const MAX_OCTAVE: i32 = 7;
pub const START_OCTAVE: i32 = 4;
const WHITE_W: f32 = 54.0;
const KEY_H: f32 = 112.0;
/// Room kept at each side of the keys in the centre column.
const PIANO_PAD: f32 = 16.0;

struct PianoKey {
    /// Where the key is on a QWERTY board.
    key: Key,
    /// Its scan code, to ask Windows which letter the current layout prints there.
    #[cfg_attr(test, allow(dead_code))]
    scan: u32,
    /// Semitones above the octave's C.
    note: i32,
    /// The letter on an AZERTY board, when Windows does not say.
    azerty: &'static str,
}

const fn k(key: Key, scan: u32, note: i32, azerty: &'static str) -> PianoKey {
    PianoKey { key, scan, note, azerty }
}

/// C D E F G A B C D E: the home row (AZERTY Q S D F G H J K L M).
const WHITE: [PianoKey; 10] = [
    k(Key::A, 0x1E, 0, "Q"),
    k(Key::S, 0x1F, 2, "S"),
    k(Key::D, 0x20, 4, "D"),
    k(Key::F, 0x21, 5, "F"),
    k(Key::G, 0x22, 7, "G"),
    k(Key::H, 0x23, 9, "H"),
    k(Key::J, 0x24, 11, "J"),
    k(Key::K, 0x25, 12, "K"),
    k(Key::L, 0x26, 14, "L"),
    k(Key::Semicolon, 0x27, 16, "M"),
];

/// C# D# F# G# A# C# D#: the row above (AZERTY Z E / T Y U / O P).
const BLACK: [PianoKey; 7] = [
    k(Key::W, 0x11, 1, "Z"),
    k(Key::E, 0x12, 3, "E"),
    k(Key::T, 0x14, 6, "T"),
    k(Key::Y, 0x15, 8, "Y"),
    k(Key::U, 0x16, 10, "U"),
    k(Key::O, 0x18, 13, "O"),
    k(Key::P, 0x19, 15, "P"),
];

/// Octave down and up: AZERTY W and X, the same as the arrows on screen.
const OCTAVE_DOWN: Key = Key::Z;
const OCTAVE_UP: Key = Key::X;

/// A drum kit on the same keys, in the order a beat is built (General MIDI's notes): the white keys, then the black ones.
const DRUMS: [(u8, &str); 10] = [(36, "Kick"), (38, "Snare"), (42, "Hat"), (46, "Open"), (39, "Clap"), (41, "Low tom"), (45, "Mid tom"), (48, "High tom"), (49, "Crash"), (51, "Ride")];
const MORE_DRUMS: [u8; 7] = [35, 37, 44, 54, 56, 52, 53];

/// Semitones above C of the white key number `i` (0..10) in `scale` started on `key` (0 = C); `None` for All notes (the key's own note, and
/// the black keys play too).
fn scale_note(scale: u8, key: u8, i: usize) -> Option<i32> {
    let steps = scale_steps(scale)?;
    Some(steps[i % steps.len()] + 12 * (i / steps.len()) as i32 + key as i32)
}

pub struct Keyboard {
    scale: u8,
    key: u8,
    octave: i32,
    /// The track plays a drum kit: each key is a drum, whatever the scale, the key and the octave.
    kit: bool,
    /// The app does not know it yet.
    stepped: bool,
    /// (physical key, MIDI note it started): a key up ends the note it started even after an octave change.
    held: Vec<(Key, u8)>,
    /// The note under the mouse button, if one is down on the drawn keys.
    mouse: Option<u8>,
    white_labels: [String; 10],
    black_labels: [String; 7],
    /// The keyboard layout the labels were made for (see `layout`): they are made again when Windows switches (AZERTY / QWERTY).
    layout: usize,
}

impl Keyboard {
    pub fn new() -> Self {
        Keyboard { scale: 0, key: 0, octave: START_OCTAVE, kit: false, stepped: false, held: Vec::new(), mouse: None, white_labels: WHITE.each_ref().map(|k| label(k, 0)), black_labels: BLACK.each_ref().map(|k| label(k, 0)), layout: layout() }
    }

    /// Makes the letters on the keys again when the layout changed.
    fn follow_layout(&mut self, now: usize) {
        if now != self.layout {
            self.layout = now;
            self.white_labels = WHITE.each_ref().map(|k| label(k, now));
            self.black_labels = BLACK.each_ref().map(|k| label(k, now));
        }
    }

    #[cfg(test)]
    pub fn octave(&self) -> i32 {
        self.octave
    }

    fn note(&self, semitone: i32) -> u8 {
        (12 * (self.octave + 1) + semitone) as u8
    }

    fn step(&mut self, by: i32) {
        self.octave = (self.octave + by).clamp(MIN_OCTAVE, MAX_OCTAVE);
        self.stepped = true;
    }

    /// The note the white key `i` plays now.
    fn white_note(&self, i: usize) -> u8 {
        if self.kit { DRUMS[i].0 } else { self.note(scale_note(self.scale, self.key, i).unwrap_or(WHITE[i].note)) }
    }

    /// The note the black key `i` plays; `None` in a scale (they do nothing there).
    fn black_note(&self, i: usize) -> Option<u8> {
        if self.kit { Some(MORE_DRUMS[i]) } else { (self.scale == 0).then(|| self.note(BLACK[i].note)) }
    }

    /// The note of the key at this place on the board.
    fn note_of(&self, pk: Key) -> Option<u8> {
        match WHITE.iter().position(|p| p.key == pk) {
            Some(i) => Some(self.white_note(i)),
            None => BLACK.iter().position(|p| p.key == pk).and_then(|i| self.black_note(i)),
        }
    }

    /// Notes sounding now, for the lit keys.
    fn sounding(&self) -> Vec<u8> {
        self.held.iter().map(|h| h.1).chain(self.mouse).collect()
    }
}

/// Which keyboard layout Windows has on this thread now (it changes when the user switches AZERTY / QWERTY).
fn layout() -> usize {
    #[cfg(all(windows, not(test)))]
    // SAFETY: a plain lookup of the calling thread's keyboard layout.
    return unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout(0) as usize };
    #[cfg(any(not(windows), test))]
    0
}

/// The letter on `key` in the current Windows layout (uppercase), else the AZERTY one. (`layout`: tests only, 0 = AZERTY, else QWERTY.)
fn label(key: &PianoKey, layout: usize) -> String {
    #[cfg(test)]
    if layout != 0 {
        return format!("{:?}", key.key).replace("Semicolon", ";");
    }
    #[cfg(not(test))]
    let _ = layout;
    #[cfg(all(windows, not(test)))]
    // SAFETY: plain lookups of the calling thread's keyboard layout, no pointers.
    unsafe {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MapVirtualKeyW, MAPVK_VK_TO_CHAR, MAPVK_VSC_TO_VK_EX};
        let vk = MapVirtualKeyW(key.scan, MAPVK_VSC_TO_VK_EX);
        // The top bit marks a dead key (an accent waiting for a letter).
        let c = char::from_u32(MapVirtualKeyW(vk, MAPVK_VK_TO_CHAR) & 0x7fff_ffff).filter(|c| vk != 0 && c.is_alphanumeric() || *c == ';');
        if let Some(c) = c {
            return c.to_uppercase().to_string();
        }
    }
    key.azerty.to_string()
}

impl Input for Keyboard {
    fn name(&self) -> &'static str {
        "Keyboard"
    }

    fn label(&self) -> &'static str {
        "Keyboard"
    }

    fn set_scale(&mut self, scale: u8, key: u8, octave: i32) {
        (self.scale, self.key) = (scale, key);
        if !self.stepped {
            self.octave = octave.clamp(MIN_OCTAVE, MAX_OCTAVE);
        }
    }

    fn scale_changed(&mut self) -> Option<(u8, i32)> {
        std::mem::take(&mut self.stepped).then_some((self.key, self.octave))
    }

    fn octave_now(&mut self) -> (i32, (bool, bool)) {
        (self.octave, (self.octave > MIN_OCTAVE, self.octave < MAX_OCTAVE))
    }

    fn step_octave(&mut self, by: i32) {
        self.step(by);
    }

    fn set_sound(&mut self, sound: &Sound) {
        self.kit = sound.instrument() == gm::KIT;
    }

    fn has_column(&self) -> bool {
        !self.kit
    }

    fn icon(&self, p: &egui::Painter, c: egui::Pos2, color: Color32) {
        let r = Rect::from_center_size(c, vec2(20.0, 12.0));
        p.rect_stroke(r, 2, egui::Stroke::new(1.3, color), egui::StrokeKind::Inside);
        for row in 0..2 {
            for col in 0..4 {
                p.circle_filled(pos2(r.left() + 4.5 + col as f32 * 3.7, r.top() + 3.5 + row as f32 * 3.0), 0.9, color);
            }
        }
        p.line_segment([pos2(r.left() + 5.0, r.bottom() - 2.5), pos2(r.right() - 5.0, r.bottom() - 2.5)], egui::Stroke::new(1.3, color));
    }

    fn owns(&self, key: Key, mods: Modifiers) -> bool {
        !(mods.ctrl || mods.alt || mods.command) && (key == OCTAVE_DOWN || key == OCTAVE_UP || WHITE.iter().chain(&BLACK).any(|p| p.key == key))
    }

    fn events(&mut self, ctx: &egui::Context, active: bool) -> Vec<NoteEvent> {
        let mut out = Vec::new();
        let events = ctx.input(|i| i.events.clone());
        for e in events {
            match e {
                Event::WindowFocused(false) => out.extend(self.release_all()),
                Event::Key { key, physical_key, pressed: false, .. } => {
                    let pk = physical_key.unwrap_or(key);
                    if let Some(i) = self.held.iter().position(|h| h.0 == pk) {
                        let key = self.held.remove(i).1;
                        // Two keys can hold one note (an octave change between them): the last one ends it.
                        if !self.sounding().contains(&key) {
                            out.push(NoteEvent::NoteOff { key });
                        }
                    }
                }
                Event::Key { key, physical_key, pressed: true, repeat: false, modifiers } if active && self.owns(physical_key.unwrap_or(key), modifiers) => {
                    let pk = physical_key.unwrap_or(key);
                    match pk {
                        OCTAVE_DOWN | OCTAVE_UP if self.kit => {}
                        OCTAVE_DOWN => self.step(-1),
                        OCTAVE_UP => self.step(1),
                        _ => {
                            let Some(note) = self.note_of(pk) else { continue };
                            if !self.held.iter().any(|h| h.0 == pk) && note <= 127 {
                                self.held.push((pk, note));
                                out.push(NoteEvent::NoteOn { key: note, velocity: VELOCITY });
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn held(&mut self) -> Vec<NoteEvent> {
        self.sounding().into_iter().map(|key| NoteEvent::NoteOn { key, velocity: VELOCITY }).collect()
    }

    fn release_all(&mut self) -> Vec<NoteEvent> {
        self.held.drain(..).map(|h| h.1).chain(self.mouse.take()).map(|key| NoteEvent::NoteOff { key }).collect()
    }

    fn view(&mut self, ui: &mut Ui, rect: Rect) -> Vec<NoteEvent> {
        let mut out = Vec::new();
        self.follow_layout(layout());
        // A drum kit has the whole strip: no scale to show.
        let centre = if self.kit { rect } else { super::columns(ui, rect).0 };
        // The piano is 10 white keys of 54 x 112 px; it shrinks only when the centre is narrower than that.
        let gap = 2.0;
        let s = ((centre.width() - 2.0 * PIANO_PAD.min(centre.width() / 20.0)) / (10.0 * (WHITE_W + gap) - gap)).min(1.0).min((rect.height() - 24.0) / KEY_H);
        let (white_w, key_h) = (WHITE_W * s, KEY_H * s);
        let (black_w, black_h) = (34.0 * s, 70.0 * s);
        let pitch = white_w + gap;
        let keys_w = pitch * 10.0 - gap;
        let top = rect.top() + (rect.height() - key_h) / 2.0;
        let keys = Rect::from_min_size(pos2(super::under_arrow(ui, centre, keys_w) - keys_w / 2.0, top), vec2(keys_w, key_h));

        // Keys: white first, black on top. Two faded keys on each side (cut by the centre column) say that the board goes on.
        let sounding = self.sounding();
        let white_rect = |i: usize| Rect::from_min_size(pos2(keys.left() + i as f32 * pitch, top), vec2(white_w, key_h));
        let black_rect = |p: &PianoKey| {
            // Between the two white keys the black one sits on: the white key below it is the last with a lower note.
            let below = WHITE.iter().rposition(|w| w.note < p.note).unwrap_or(0);
            Rect::from_min_size(pos2(keys.left() + (below + 1) as f32 * pitch - gap / 2.0 - black_w / 2.0, top), vec2(black_w, black_h))
        };
        let round = egui::CornerRadius { nw: 0, ne: 0, sw: 6, se: 6 };
        let p = ui.painter();
        let ghosts = p.with_clip_rect(centre.shrink2(vec2(4.0, 0.0)));
        for i in [-2, -1, 10, 11].into_iter().filter(|_| s >= 1.0) {
            ghosts.rect_filled(white_rect(0).translate(vec2(i as f32 * pitch, 0.0)), round, WHITE_KEY.gamma_multiply(0.3));
        }
        let lit = accent(ui);
        for (i, &(_, drum)) in DRUMS.iter().enumerate() {
            let r = white_rect(i);
            let on = sounding.contains(&self.white_note(i));
            p.rect_filled(r, round, if on { lit } else { WHITE_KEY });
            // Letters only where a key is wide enough for one (a narrow window), never squeezed together.
            let ink = if on { dark(lit) } else { WHITE_KEY_LABEL };
            if white_w >= 22.0 {
                p.text(r.center_bottom() - vec2(0.0, 9.0), Align2::CENTER_CENTER, &self.white_labels[i], semibold(13.0), ink);
            }
            // The drum's name over the letter, where the key is wide enough for it.
            let name = p.layout_no_wrap(drum.to_string(), egui::FontId::proportional(10.0), ink);
            if self.kit && name.size().x <= white_w - 2.0 {
                p.galley(pos2(r.center().x - name.size().x / 2.0, r.bottom() - 33.0), name, ink);
            }
        }
        if self.kit || self.scale == 0 {
            for (i, b) in BLACK.iter().enumerate() {
                let r = black_rect(b);
                let on = self.black_note(i).is_some_and(|n| sounding.contains(&n));
                p.rect(r, 5, if on { lit } else { BLACK_KEY }, egui::Stroke::new(1.0, BORDER_STRONG), egui::StrokeKind::Inside);
                if black_w >= 18.0 {
                    p.text(r.center_bottom() - vec2(0.0, 8.0), Align2::CENTER_CENTER, &self.black_labels[i], semibold(12.0), if on { dark(lit) } else { TEXT_QUIET });
                }
            }
        }

        // Clicking a drawn key plays it (the black ones first, they are on top).
        let resp = ui.interact(keys, ui.make_persistent_id("piano-keys"), Sense::click_and_drag());
        let under = resp.interact_pointer_pos().filter(|_| resp.is_pointer_button_down_on()).and_then(|pos| {
            let black = BLACK.iter().position(|b| black_rect(b).contains(pos)).and_then(|i| self.black_note(i));
            black.or_else(|| (0..WHITE.len()).find(|i| white_rect(*i).expand2(vec2(gap / 2.0, 0.0)).contains(pos)).map(|i| self.white_note(i))).filter(|n| *n <= 127)
        });
        if under != self.mouse {
            out.extend(self.mouse.take().filter(|key| !self.held.iter().any(|h| h.1 == *key)).map(|key| NoteEvent::NoteOff { key }));
            if let Some(key) = under {
                self.mouse = Some(key);
                out.push(NoteEvent::NoteOn { key, velocity: VELOCITY });
            }
        }
        out
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn press(kb: &mut Keyboard, ctx: &egui::Context, key: Key, pressed: bool, repeat: bool, modifiers: Modifiers) -> Vec<NoteEvent> {
        let mut raw = egui::RawInput::default();
        raw.events.push(Event::Key { key, physical_key: Some(key), pressed, repeat, modifiers });
        let mut out = Vec::new();
        ctx.run_ui(raw, |ui| out = kb.events(ui.ctx(), true)).textures_delta.clear(); // dropping unapplied textures asserts
        out
    }

    #[test]
    fn the_letters_on_the_keys_follow_the_layout() {
        let mut kb = Keyboard::new();
        let at = |kb: &Keyboard| (kb.white_labels[0].clone(), kb.black_labels[0].clone(), kb.white_labels[9].clone());
        assert_eq!(at(&kb), ("Q".into(), "Z".into(), "M".into()), "AZERTY");
        kb.follow_layout(0);
        assert_eq!(at(&kb), ("Q".into(), "Z".into(), "M".into()), "same layout: nothing moves");
        kb.follow_layout(7);
        assert_eq!(at(&kb), ("A".into(), "W".into(), ";".into()), "QWERTY after the switch");
        kb.follow_layout(0);
        assert_eq!(at(&kb), ("Q".into(), "Z".into(), "M".into()), "and back");
    }

    #[test]
    fn keys_are_found_by_place_and_octaves_move() {
        let (ctx, mut kb) = (egui::Context::default(), Keyboard::new());
        // Physical D (AZERTY D... the third white key) is E4; the key above (physical E) is D#4.
        assert_eq!(press(&mut kb, &ctx, Key::D, true, false, Modifiers::NONE), [NoteEvent::NoteOn { key: 64, velocity: VELOCITY }]);
        assert!(press(&mut kb, &ctx, Key::D, true, true, Modifiers::NONE).is_empty(), "key repeat is ignored");
        assert_eq!(press(&mut kb, &ctx, Key::E, true, false, Modifiers::NONE), [NoteEvent::NoteOn { key: 63, velocity: VELOCITY }]);
        // Octave up (physical X), then the key up of D still ends the note it started.
        assert!(press(&mut kb, &ctx, Key::X, true, false, Modifiers::NONE).is_empty());
        assert_eq!(kb.octave(), 5);
        assert_eq!(press(&mut kb, &ctx, Key::D, false, false, Modifiers::NONE), [NoteEvent::NoteOff { key: 64 }]);
        assert_eq!(press(&mut kb, &ctx, Key::A, true, false, Modifiers::NONE), [NoteEvent::NoteOn { key: 72, velocity: VELOCITY }]);
        assert_eq!(kb.release_all(), [NoteEvent::NoteOff { key: 63 }, NoteEvent::NoteOff { key: 72 }]);
        // Limits, and Ctrl keeps its editor meaning.
        (0..9).for_each(|_| kb.step(1));
        assert_eq!(kb.octave(), MAX_OCTAVE);
        (0..9).for_each(|_| kb.step(-1));
        assert_eq!(kb.octave(), MIN_OCTAVE);
        assert!(press(&mut kb, &ctx, Key::A, true, false, Modifiers::CTRL).is_empty());
        assert!(!kb.owns(Key::A, Modifiers::CTRL) && !kb.owns(Key::Space, Modifiers::NONE) && !kb.owns(Key::R, Modifiers::NONE) && kb.owns(Key::A, Modifiers::NONE));
    }

    #[test]
    fn a_scale_puts_its_next_ten_notes_on_the_white_keys_and_mutes_the_black_ones() {
        let names = |scale: u8| (0..10).map(|i| scale_note(scale, 0, i).unwrap()).collect::<Vec<_>>();
        use crate::core::instrument::pad::{scale_bits, scale_of};
        assert_eq!((scale_bits(0, 5), scale_bits(1, 0), scale_bits(3, 5)), (0, 0b1010_1011_0101, 0b0010_1010_0101));
        assert_eq!([(0, 5), (1, 9), (2, 9), (3, 5), (4, 11)].map(|(s, k)| scale_of(scale_bits(s, k))), [None, Some((1, 9)), Some((1, 0)), Some((3, 5)), Some((4, 11))], "A minor has the notes of C major");
        assert_eq!(scale_note(0, 0, 3), None, "All notes keeps the chromatic mapping");
        assert_eq!(names(1), [0, 2, 4, 5, 7, 9, 11, 12, 14, 16], "Major: C D E F G A B C D E");
        assert_eq!(names(2), [0, 2, 3, 5, 7, 8, 10, 12, 14, 15], "Minor: C D Eb F G Ab Bb C D Eb");
        assert_eq!(names(3), [0, 2, 4, 7, 9, 12, 14, 16, 19, 21], "Pentatonic: C D E G A C D E G A");
        assert_eq!(names(4), [0, 3, 5, 6, 7, 10, 12, 15, 17, 18], "Blues: C Eb F F# G Bb C Eb F F#");
        assert_eq!([1, 2, 3, 4].map(|s| scale_note(s, 9, 1).unwrap()), [11, 11, 11, 12], "Key A shifts every scale by 9 semitones: B, B, C, C");
        assert_eq!(scale_note(3, 9, 0), Some(9), "Pentatonic in A starts on A");
        let (ctx, mut kb) = (egui::Context::default(), Keyboard::new());
        kb.set_scale(3, 0, START_OCTAVE);
        // Physical G (the fifth white key) is the A below the second C: 12*5 + 9.
        assert_eq!(press(&mut kb, &ctx, Key::G, true, false, Modifiers::NONE), [NoteEvent::NoteOn { key: 69, velocity: VELOCITY }]);
        assert!(press(&mut kb, &ctx, Key::E, true, false, Modifiers::NONE).is_empty(), "a black key does nothing in a scale");
    }
}

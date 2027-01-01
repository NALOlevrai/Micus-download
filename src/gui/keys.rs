//! Keyboard shortcuts: key names as stored in settings ("Ctrl+Z"), matching, and action labels.
//! Keys are logical (the letter printed on the key), so Ctrl+Z is the key labelled Z on AZERTY.

use crate::core::{effects::EFFECTS, settings::normalize_key};
use eframe::egui::{self, Key, Modifiers};
use std::collections::BTreeMap;

/// "Ctrl+Shift+Alt+Z" from an egui key press.
pub fn key_string(key: Key, m: Modifiers) -> String {
    let mut s = String::new();
    for (on, name) in [(m.ctrl, "Ctrl+"), (m.shift, "Shift+"), (m.alt, "Alt+")] {
        if on {
            s.push_str(name);
        }
    }
    s.push_str(match key {
        Key::Escape => "Esc",
        k => k.name(),
    });
    s
}

/// The action bound to `key` (a `key_string`), if any.
pub fn action_for<'a>(shortcuts: &'a BTreeMap<String, Vec<String>>, key: &str) -> Option<&'a str> {
    let k = normalize_key(key);
    shortcuts.iter().find(|(_, keys)| keys.iter().any(|x| normalize_key(x) == k)).map(|(a, _)| a.as_str())
}

/// First key of `action` for menus and tooltips ("" if none).
pub fn first_key(shortcuts: &BTreeMap<String, Vec<String>>, action: &str) -> String {
    shortcuts.get(action).and_then(|k| k.first()).cloned().unwrap_or_default()
}

/// Display name of a shortcut action id.
pub fn label(action: &str) -> String {
    let fixed = match action {
        "new_song" => "New song",
        "open" => "Open",
        "save_selection" => "Save selection",
        "save" => "Save",
        "play_pause" => "Play / Pause",
        "escape" => "Escape",
        "record" => "Record",
        "cut" => "Cut",
        "copy" => "Copy",
        "paste" => "Paste",
        "delete" => "Delete",
        "select_all" => "Select all",
        "undo" => "Undo",
        "redo" => "Redo",
        "split" => "Split",
        "trim" => "Trim to selection",
        "loop" => "Loop",
        "find_silences" => "Find silences",
        "find_clicks" => "Find clicks",
        "search_sounds" => "Search sounds",
        "playhead_back" => "Playhead back",
        "playhead_forward" => "Playhead forward",
        "block_start" => "Playhead to block start",
        "block_end" => "Playhead to block end",
        _ => "",
    };
    if !fixed.is_empty() {
        return fixed.into();
    }
    action
        .strip_prefix("effect.")
        .and_then(|k| EFFECTS.iter().find(|e| e.key() == k))
        .map_or_else(|| action.to_string(), |e| e.name().to_string())
}

/// The nearest block start before `at` (`forward` false, 0 if none) or block end after it (`forward` true, `at` if none).
/// `blocks` are `(start, end)` of every block of every track.
pub fn block_edge(blocks: impl Iterator<Item = (u64, u64)>, at: u64, forward: bool) -> u64 {
    if forward {
        blocks.map(|b| b.1).filter(|&e| e > at).min().unwrap_or(at)
    } else {
        blocks.map(|b| b.0).filter(|&s| s < at).max().unwrap_or(0)
    }
}

pub fn clipboard_text() -> Option<String> {
    arboard::Clipboard::new().and_then(|mut c| c.get_text()).ok()
}

/// Changes each time anything is copied, even the same text again.
pub fn clipboard_seq() -> u32 {
    unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() }
}

/// Text fields get Ctrl+X/C/V back as clipboard events: eframe's own translation is off so these
/// keys reach the app shortcuts even when the system clipboard holds no text.
pub fn clipboard_events_for_text_fields(ctx: &egui::Context, raw: &mut egui::RawInput) {
    if !ctx.egui_wants_keyboard_input() {
        return;
    }
    for ev in &mut raw.events {
        if let egui::Event::Key { key, pressed: true, modifiers, .. } = *ev
            && modifiers.command_only()
        {
            match key {
                Key::X => *ev = egui::Event::Cut,
                Key::C => *ev = egui::Event::Copy,
                Key::V => {
                    if let Some(text) = clipboard_text() {
                        *ev = egui::Event::Paste(text.replace("\r\n", "\n"));
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::settings::default_shortcuts;

    #[test]
    fn names_and_matching() {
        let s = default_shortcuts();
        assert_eq!(key_string(Key::Z, Modifiers::CTRL), "Ctrl+Z");
        assert_eq!(action_for(&s, &key_string(Key::Z, Modifiers::CTRL)), Some("undo"));
        assert_eq!(action_for(&s, &key_string(Key::Escape, Modifiers::NONE)), Some("escape"));
        assert_eq!(action_for(&s, &key_string(Key::Space, Modifiers::NONE)), Some("play_pause"));
        assert_eq!(action_for(&s, &key_string(Key::Delete, Modifiers::NONE)), Some("delete"));
        assert_eq!(action_for(&s, &key_string(Key::Z, Modifiers::CTRL | Modifiers::SHIFT)), None);
        assert_eq!(label("effect.normalize"), "Normalize");
        assert_eq!(first_key(&s, "redo"), "Ctrl+Y");
        assert_eq!(action_for(&s, &key_string(Key::ArrowLeft, Modifiers::NONE)), Some("playhead_back"));
        assert_eq!(action_for(&s, &key_string(Key::ArrowRight, Modifiers::SHIFT)), Some("block_end"));
    }

    #[test]
    fn block_edges() {
        let b = || [(10u64, 20u64), (30, 50)].into_iter();
        assert_eq!(block_edge(b(), 15, false), 10); // inside a block: its start
        assert_eq!(block_edge(b(), 10, false), 0); // already at the first start
        assert_eq!(block_edge(b(), 35, false), 30);
        assert_eq!(block_edge(b(), 30, false), 10); // at a start: the previous block's
        assert_eq!(block_edge(b(), 25, false), 10); // between blocks
        assert_eq!(block_edge(b(), 0, false), 0);
        assert_eq!(block_edge(b(), 15, true), 20);
        assert_eq!(block_edge(b(), 20, true), 50); // at an end: the next block's
        assert_eq!(block_edge(b(), 25, true), 50);
        assert_eq!(block_edge(b(), 50, true), 50); // nothing after
    }
}

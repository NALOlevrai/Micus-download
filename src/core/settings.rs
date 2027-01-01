//! `%APPDATA%\Micus\settings.toml`. Every field has a default: a missing or broken file (or a
//! missing field) gives defaults plus a log line, never a crash.

use super::{instrument::pad::tempo_of, log, model::{TEMPO, TEMPOS}, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// Actions that can have shortcuts, with their default keys (only universal ones get a default).
/// Effects are added as `effect.<key>` with no default.
pub const ACTIONS: &[(&str, &[&str])] = &[
    ("new_song", &["Ctrl+N"]),
    ("open", &["Ctrl+O"]),
    ("save", &["Ctrl+S"]),
    ("play_pause", &["Space"]),
    ("escape", &["Esc"]),
    ("record", &["R"]),
    ("cut", &["Ctrl+X"]),
    ("copy", &["Ctrl+C"]),
    ("paste", &["Ctrl+V"]),
    ("delete", &["Delete"]),
    ("select_all", &["Ctrl+A"]),
    ("undo", &["Ctrl+Z"]),
    ("redo", &["Ctrl+Y"]),
    ("split", &["C"]),
    ("trim", &[]),
    ("loop", &["B"]),
    ("find_silences", &[]),
    ("find_clicks", &[]),
    ("search_sounds", &["Ctrl+F"]),
    ("playhead_back", &["Left"]),
    ("playhead_forward", &["Right"]),
    ("block_start", &["Shift+Left"]),
    ("block_end", &["Shift+Right"]),
];

pub const MAX_KEYS: usize = 2;
pub const MAX_RECENT: usize = 10;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct WindowGeom {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
}

/// Unknown keys are ignored, so files with the old `last_file` / `last_view` (now in the session) still load.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Action → up to two keys, e.g. "Ctrl+Z" (logical key, so AZERTY Z is Z).
    pub shortcuts: BTreeMap<String, Vec<String>>,
    /// `None` = "Windows default" (follows the device chosen in Windows).
    pub output_device: Option<String>,
    pub input_device: Option<String>,
    pub record_rate: u32,
    /// Hidden (no UI): moves every overdub take this much further left, on top of the measured latency.
    pub record_offset_ms: f64,
    pub last_export_folder: Option<PathBuf>,
    pub last_export_format: Option<String>,
    pub recent_files: Vec<PathBuf>,
    pub window: Option<WindowGeom>,
    /// Last values used in each effect's dialog, by effect key.
    pub effect_values: BTreeMap<String, Vec<f32>>,
    pub silence: SilenceSettings,
    /// Find clicks, 0..100 %.
    pub click_sensitivity: f32,
    /// ffmpeg chosen with Browse… in Settings → Tools (searched first).
    pub ffmpeg_path: Option<PathBuf>,
    /// The batch window's own choices (its step values are the GUI tools' ones above).
    pub batch: BatchSettings,
    /// The songs panel is folded to its thin strip.
    pub songs_folded: bool,
    /// Where the divider of the left panel sits: the share of its height taken by the songs part (0.1..0.9).
    pub songs_split: f32,
    /// Folder name of the song that was open (it opens again at launch).
    pub last_song: Option<String>,
    /// The sound panel (instrument tracks) is folded to its thin strip.
    pub sound_panel_folded: bool,
    /// The bottom strip (the instrument input's view) is open.
    pub strip_open: bool,
    /// The input the bottom strip plays with (its name); one choice for every instrument track.
    pub instrument_input: Option<String>,
    /// How much a sung note is corrected, 0..100 (the mic input's Tune knob). A file from before Tune has it as `snap`; its `steady` is ignored.
    #[serde(alias = "snap")]
    pub tune: u8,
    /// The voice level (rms) under which the microphone is ignored: what the Level marker was dragged to; 0 = the room sets it.
    pub voice_gate: f32,
    /// The voice view's switch: false = Voice (the real voice is recorded), true = Notes (the hum plays the track's instrument).
    pub voice_notes: bool,
    /// The voice view's Monitor button: hear the voice (Voice) or the sung notes (Notes) while singing.
    pub voice_monitor: bool,
    /// The last scale, key and tempo a song had: a new one starts with them (see `core::model::Project::key`).
    pub scale: u8,
    pub key: u8,
    pub tempo: f32,
    /// The Octave of the keyboard (4: from middle C), 1..=7.
    pub octave: i32,
    /// The microphone's Notes (4: the voice as sung).
    pub voice_octave: i32,
    /// The gamepad (4: around middle C), 2..=6.
    pub pad_octave: i32,
    /// The gamepad's cascade (`core::instrument::pad::ArpStyle`): the name of its drawing, the user's own one (`Grid::text`, empty: none).
    pub pad_preset: String,
    pub pad_mine: String,
    /// How long its notes sound (%), and the balance of the two sticks.
    pub pad_length: i32,
    pub pad_balance: i32,
    /// How loud its bass is (%).
    pub pad_bass: i32,
    /// The same up to v1.7.9, only read: its rhythm and the order of its notes.
    #[serde(skip_serializing)]
    pub pad_rhythm: Option<u8>,
    #[serde(skip_serializing)]
    pub pad_order: Option<u8>,
    /// The mouse, 3..=5.
    pub mouse_octave: i32,
    /// Freesound API key (Settings > API keys). Kept in this file as typed: it only reads public sounds.
    pub freesound_key: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct BatchSettings {
    /// Keys of the ticked steps (`trim-start`, `trim-end`, effect keys, `repair-clicks`, `cut-silences`).
    pub steps: Vec<String>,
    pub trim_start: f32,
    pub trim_end: f32,
    /// Output folder; `None` = the Music folder.
    pub folder: Option<PathBuf>,
    /// Encoder key; `None` = same as input.
    pub format: Option<String>,
}

impl Default for BatchSettings {
    fn default() -> Self {
        BatchSettings { steps: Vec::new(), trim_start: 1.0, trim_end: 1.0, folder: None, format: None }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct SilenceSettings {
    pub threshold_db: f32,
    pub min_secs: f32,
    pub keep_pause: bool,
    pub pause_secs: f32,
}

impl Default for SilenceSettings {
    fn default() -> Self {
        SilenceSettings { threshold_db: -45.0, min_secs: 0.5, keep_pause: true, pause_secs: 0.2 }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            shortcuts: default_shortcuts(),
            output_device: None,
            input_device: None,
            record_rate: 48_000,
            record_offset_ms: 0.0,
            last_export_folder: None,
            last_export_format: None,
            recent_files: Vec::new(),
            window: None,
            effect_values: BTreeMap::new(),
            silence: SilenceSettings::default(),
            click_sensitivity: 60.0,
            ffmpeg_path: None,
            batch: BatchSettings::default(),
            songs_folded: false,
            songs_split: 0.4,
            last_song: None,
            sound_panel_folded: false,
            strip_open: true,
            instrument_input: None,
            tune: 50,
            voice_gate: 0.0,
            voice_notes: false,
            voice_monitor: false, // on speakers the voice would loop back into the microphone
            scale: 0,
            key: 0,
            tempo: TEMPO,
            octave: 4,
            voice_octave: 4,
            pad_octave: 4,
            pad_preset: "Up and down".into(),
            pad_mine: String::new(),
            pad_length: 100,
            pad_balance: 0,
            pad_bass: 100,
            pad_rhythm: None,
            pad_order: None,
            mouse_octave: 4,
            freesound_key: String::new(),
        }
    }
}

pub fn default_shortcuts() -> BTreeMap<String, Vec<String>> {
    let mut m: BTreeMap<String, Vec<String>> =
        ACTIONS.iter().map(|(a, keys)| (a.to_string(), keys.iter().map(|k| k.to_string()).collect())).collect();
    for key in super::effects::CLEAN_UP {
        m.insert(format!("effect.{key}"), Vec::new());
    }
    m
}

/// Canonical form for comparing keys: case-insensitive, modifiers in a fixed order.
pub fn normalize_key(k: &str) -> String {
    let parts: Vec<String> = k.split('+').map(|p| p.trim().to_ascii_lowercase()).filter(|p| !p.is_empty()).collect();
    let mut out: Vec<&str> = ["ctrl", "shift", "alt"].into_iter().filter(|m| parts.iter().any(|p| p == m)).collect();
    out.extend(parts.iter().map(String::as_str).filter(|p| !["ctrl", "shift", "alt"].contains(p)));
    out.join("+")
}

/// Keys bound to more than one action: (normalized key, actions).
pub fn conflicts(shortcuts: &BTreeMap<String, Vec<String>>) -> Vec<(String, Vec<String>)> {
    let mut by_key: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (action, keys) in shortcuts {
        for k in keys {
            by_key.entry(normalize_key(k)).or_default().push(action.clone());
        }
    }
    by_key.into_iter().filter(|(_, a)| a.len() > 1).collect()
}

/// A settings file that can't be read whole is copied to `settings-broken.toml`: the next save writes over it.
fn keep_aside(path: &Path) {
    if let Err(e) = std::fs::copy(path, path.with_file_name("settings-broken.toml")) {
        log::line(&format!("settings: can't keep a copy of the broken file: {e}"));
    }
}

impl Settings {
    pub fn path() -> PathBuf {
        super::sys::app_dir().join("settings.toml")
    }

    pub fn load() -> Settings {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &Path) -> Settings {
        let read = std::fs::read_to_string(path);
        let text = read.as_deref().unwrap_or_default().to_string();
        let mut s = match read {
            Err(e) => {
                log::line(&format!("settings: can't read {} ({e}), using defaults", path.display()));
                if e.kind() != std::io::ErrorKind::NotFound {
                    keep_aside(path);
                }
                return Settings::default();
            }
            Ok(text) => toml::from_str::<Settings>(&text).unwrap_or_else(|e| {
                log::line(&format!("settings: broken file {}, keeping what can be read: {e}", path.display()));
                keep_aside(path);
                // One field at a time: a bad value loses only itself.
                let mut t = toml::from_str::<toml::Table>(&text).unwrap_or_default();
                t.retain(|k, v| toml::Table::from_iter([(k.to_string(), v.clone())]).try_into::<Settings>().is_ok());
                t.try_into().unwrap_or_default()
            }),
        };
        // Values that parse but no control can give.
        let d = Settings::default();
        s.tune = s.tune.min(100);
        s.song_of_old(&text);
        (s.scale, s.key) = (s.scale.min(4), s.key.min(11));
        (s.pad_length, s.pad_balance, s.pad_bass) = (s.pad_length.clamp(5, 100), s.pad_balance.clamp(-100, 100), s.pad_bass.clamp(0, 200));
        if let (rhythm, order) = (s.pad_rhythm.take(), s.pad_order.take()) && rhythm.or(order).is_some() {
            let name = |names: [&'static str; 4], i: Option<u8>| names[i.unwrap_or(0).min(3) as usize];
            let order = name(["Up and down", "Up", "Low and high", "Zigzag"], order);
            s.pad_preset = name([order, "Gallop", "Offbeat", "Swing"], rhythm).into();
        }
        (s.octave, s.voice_octave) = (s.octave.clamp(1, 7), s.voice_octave.clamp(1, 7));
        (s.pad_octave, s.mouse_octave) = (s.pad_octave.clamp(2, 6), s.mouse_octave.clamp(3, 5));
        if !(8_000..=384_000).contains(&s.record_rate) {
            s.record_rate = d.record_rate;
        }
        for (v, default, lo, hi) in [(&mut s.songs_split, d.songs_split, 0.1, 0.9), (&mut s.click_sensitivity, d.click_sensitivity, 0.0, 100.0), (&mut s.voice_gate, d.voice_gate, 0.0, 1.0), (&mut s.tempo, d.tempo, TEMPOS.0, TEMPOS.1)] {
            *v = if v.is_finite() { v.clamp(lo, hi) } else { default };
        }
        // New actions get their defaults, except a key the user already gave to another action; extra keys beyond two are dropped.
        let used: Vec<String> = s.shortcuts.values().flatten().map(|k| normalize_key(k)).collect();
        for (action, keys) in default_shortcuts() {
            s.shortcuts.entry(action).or_insert_with(|| keys.into_iter().filter(|k| !used.contains(&normalize_key(k))).collect());
        }
        for keys in s.shortcuts.values_mut() {
            keys.truncate(MAX_KEYS);
        }
        s.recent_files.truncate(MAX_RECENT);
        s
    }

    /// Up to v1.15 the gamepad, the mouse and the microphone each had a scale and a key, and the arpeggio a speed: those last used are the song's.
    fn song_of_old(&mut self, text: &str) {
        let old = text.parse::<toml::Table>().unwrap_or_default();
        let number = |k: String| old.get(&k).and_then(|v| v.as_integer());
        // The gamepad and the mouse had no All notes, the first scale now.
        let input = match self.instrument_input.as_deref() {
            Some("Gamepad") => Some(("pad", 1)),
            Some("Mouse") => Some(("mouse", 1)),
            Some("Microphone") => Some(("voice", 0)),
            _ => None,
        };
        if let Some((name, first)) = input
            && let (Some(scale), Some(key)) = (number(format!("{name}_scale")), number(format!("{name}_key")))
        {
            (self.scale, self.key) = (scale.clamp(0, 4) as u8 + first, key.clamp(0, 11) as u8);
        }
        if let Some(speed) = number("pad_speed".into()) {
            self.tempo = tempo_of(speed.clamp(0, 999) as i32);
        }
    }

    /// The values an effect's dialog starts with: the last ones used if still valid, else the defaults.
    pub fn effect_values(&self, effect: &dyn super::effects::Effect) -> Vec<f32> {
        match self.effect_values.get(effect.key()) {
            Some(v) if super::effects::check_values(effect, v).is_ok() => v.clone(),
            _ => super::effects::defaults(effect),
        }
    }

    /// Writes through a temporary file so a crash mid-write never leaves a broken file.
    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self).map_err(|e| super::Error::Msg(format!("Cannot save settings: {e}")))?;
        super::sys::write_synced(path, &text)?;
        Ok(())
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::path())
    }

    /// Puts `file` first in the recent list.
    pub fn add_recent(&mut self, file: &Path) {
        self.recent_files.retain(|f| f != file);
        self.recent_files.insert(0, file.to_path_buf());
        self.recent_files.truncate(MAX_RECENT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = crate::core::sys::test_root().join(format!("micus-test-settings {name} é"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn missing_broken_partial_and_roundtrip() {
        let d = dir("a");
        let p = d.join("settings.toml");
        assert_eq!(Settings::load_from(&p), Settings::default());
        std::fs::write(&p, "this is [not toml").unwrap();
        assert_eq!(Settings::load_from(&p), Settings::default());
        std::fs::write(&p, "record_rate = \"oops\"").unwrap();
        assert_eq!(Settings::load_from(&p), Settings::default());
        // Keys from older versions (last_file, last_view) are ignored, not an error.
        std::fs::write(&p, "record_stereo = true\nlast_file = 'C:/old.wav'\n[last_view]\nstart = 5\n[shortcuts]\nundo = [\"Ctrl+W\", \"F1\", \"F2\"]\n").unwrap();
        let s = Settings::load_from(&p);
        assert_eq!(s.record_rate, 48_000);
        assert_eq!(s.shortcuts["undo"], vec!["Ctrl+W", "F1"]);
        assert_eq!(s.shortcuts["redo"], vec!["Ctrl+Y"]);
        assert_eq!((s.shortcuts["split"].clone(), s.strip_open), (vec!["C".to_string()], true), "an old file gets C for Split and the strip open");
        assert_eq!((s.pad_preset.as_str(), s.pad_mine.as_str(), s.tempo), ("Up and down", "", 120.0), "and the first arpeggio");
        std::fs::write(&p, "[shortcuts]
loop = [\"C\"]
").unwrap();
        assert!(Settings::load_from(&p).shortcuts["split"].is_empty(), "a key the user already gave away is not taken");
        assert!(s.shortcuts.contains_key("effect.normalize"));
        assert!(s.shortcuts["find_silences"].is_empty());
        // Remembered effect values: used when still valid, else the defaults.
        let amp = crate::core::effects::find("amplify").unwrap();
        let mut s2 = Settings::default();
        s2.effect_values.insert("amplify".into(), vec![-4.5]);
        assert_eq!(s2.effect_values(amp), vec![-4.5]);
        s2.effect_values.insert("amplify".into(), vec![999.0]);
        assert_eq!(s2.effect_values(amp), crate::core::effects::defaults(amp));
        let mut s = Settings::default();
        s.add_recent(&d.join("son été.wav"));
        s.window = Some(WindowGeom { x: -10, y: 20, width: 1200, height: 700, maximized: false });
        s.effect_values.insert("amplify".into(), vec![-4.5]);
        s.silence.pause_secs = 0.35;
        s.strip_open = false;
        assert_eq!((s.tune, s.voice_gate, s.voice_notes), (50, 0.0, false), "Tune, the level marker (auto) and the Voice | Notes switch (Voice) start as set");
        (s.tune, s.voice_gate, s.voice_notes, s.pad_preset, s.pad_mine) = (35, 0.02, true, "Mine".into(), "0-1.2345 swing".into());
        (s.scale, s.key, s.tempo) = (3, 7, 92.5);
        s.save_to(&p).unwrap();
        assert_eq!(Settings::load_from(&p), s);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_arpeggio_of_an_old_file_is_the_nearest_preset_and_a_damaged_one_the_first() {
        use crate::core::instrument::pad::ArpStyle;
        let p = dir("arpeggio").join("settings.toml");
        let read = |text: &str| {
            std::fs::write(&p, format!("{text}\nlast_song = \"One\"\n")).unwrap();
            let s = Settings::load_from(&p);
            assert_eq!(s.last_song.as_deref(), Some("One"), "{text}: the other settings stay");
            s.save_to(&p).unwrap();
            assert!(Settings::load_from(&p) == s && !["pad_rhythm", "pad_speed"].iter().any(|k| std::fs::read_to_string(&p).unwrap().contains(k)), "{text}: saved the new way");
            let a = ArpStyle::of(&s);
            (a.names().nth(a.preset as usize).unwrap(), a.mine.map(|g| g.text()), s.tempo)
        };
        let old = |rhythm: u8, order: u8| read(&format!("pad_rhythm = {rhythm}\npad_order = {order}\npad_speed = 130"));
        for (i, name) in ["Up and down", "Up", "Low and high", "Zigzag", "Zigzag"].into_iter().enumerate() {
            assert_eq!(old(0, i as u8), (name, None, 156.0));
        }
        for (i, name) in [(1, "Gallop"), (2, "Offbeat"), (3, "Swing"), (9, "Swing")] {
            assert_eq!(old(i, 2), (name, None, 156.0));
        }
        assert_eq!(read("pad_order = 1"), ("Up", None, 120.0), "one of the two is enough");
        for (speed, near) in [(9999, 240.0), (-3, 60.0), (0, 60.0)] {
            assert_eq!(read(&format!("pad_speed = {speed}")).2, near);
        }
        let mine = |preset: &str, grid: &str| read(&format!("pad_preset = \"{preset}\"\npad_mine = {grid}\npad_double = true\npad_speed = 130"));
        assert_eq!(mine("Mine", "\"0-1.2345 swing\""), ("Mine", Some("0-1.2345 swing".into()), 156.0));
        assert_eq!(mine("Gallop", "\"5.......\""), ("Gallop", Some("5.......".into()), 156.0), "kept while a preset is chosen");
        for bad in ["\"0-1.23\"", "\"-1234567\"", "\"\"", "12", "[1, 2]"] {
            assert_eq!(mine("Mine", bad), ("Up and down", None, 156.0), "{bad}");
        }
        assert_eq!(mine("Nothing", "\"5.......\""), ("Up and down", Some("5.......".into()), 156.0));
    }

    /// Each input had its own scale and key: those of the input chosen last are the ones a song starts with.
    #[test]
    fn the_key_of_the_last_input_of_an_old_file_is_the_last_one_used() {
        let p = dir("old key").join("settings.toml");
        let read = |input: &str| {
            std::fs::write(&p, format!("{input}scale = 4\nkey = 1\npad_scale = 1\npad_key = 2\nmouse_scale = 0\nmouse_key = 3\nvoice_scale = 3\nvoice_key = 5\n")).unwrap();
            let s = Settings::load_from(&p);
            s.save_to(&p).unwrap();
            assert_eq!(Settings::load_from(&p), s, "read once: the new file has one key");
            (s.scale, s.key)
        };
        for (input, now) in [("", (4, 1)), ("instrument_input = \"Keyboard\"\n", (4, 1)), ("instrument_input = \"Gamepad\"\n", (2, 2)), ("instrument_input = \"Mouse\"\n", (1, 3)), ("instrument_input = \"Microphone\"\n", (3, 5))] {
            assert_eq!(read(input), now, "{input}");
        }
        std::fs::write(&p, "scale = 9\nkey = 40\ntempo = nan\n").unwrap();
        let s = Settings::load_from(&p);
        assert_eq!((s.scale, s.key, s.tempo), (4, 11, 120.0));
    }

    #[test]
    fn a_settings_file_from_before_tune_keeps_its_snap_as_tune_and_a_new_one_starts_at_50() {
        let s: Settings = toml::from_str("snap = 64
steady = 100
hear = 2
").unwrap();
        assert_eq!(s.tune, 64, "the old Snap is the Tune, the old Steady and Hear are ignored");
        assert_eq!(toml::from_str::<Settings>("hear = 2
").unwrap().tune, 50);
        assert!(toml::to_string_pretty(&s).unwrap().contains("tune = 64"));
    }

    #[test]
    fn shortcut_conflicts() {
        assert!(conflicts(&default_shortcuts()).is_empty());
        let mut m = default_shortcuts();
        m.insert("trim".into(), vec!["ctrl + z".into()]);
        m.insert("loop".into(), vec!["Shift+Ctrl+L".into()]);
        m.insert("effect.normalize".into(), vec!["Ctrl+Shift+l".into()]);
        let c = conflicts(&m);
        assert_eq!(c, vec![
            ("ctrl+shift+l".to_string(), vec!["effect.normalize".to_string(), "loop".to_string()]),
            ("ctrl+z".to_string(), vec!["trim".to_string(), "undo".to_string()]),
        ]);
    }

    /// D11: a bad value loses only itself, the file is kept aside, and values out of range are brought back in.
    #[test]
    fn one_bad_value_does_not_erase_the_others() {
        let d = crate::core::sys::test_root().join("micus-test-settings-bad é");
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("settings.toml");
        let text = "tune = 300\nfreesound_key = \"abc\"\nlast_song = \"One\"\nrecord_rate = 0\nsongs_split = nan\n";
        std::fs::write(&path, text).unwrap();
        let s = Settings::load_from(&path);
        assert_eq!((s.freesound_key.as_str(), s.last_song.as_deref(), s.tune), ("abc", Some("One"), 50));
        assert_eq!((s.record_rate, s.songs_split), (48_000, 0.4));
        assert_eq!(std::fs::read_to_string(d.join("settings-broken.toml")).unwrap(), text);
        let _ = std::fs::remove_dir_all(&d);
    }
}

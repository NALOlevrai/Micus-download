//! Settings window: Shortcuts tab (two keys per action, press-to-bind, conflicts block saving)
//! Audio tab (devices, recording format) and
//! Tools tab (ffmpeg / yt-dlp: where, which version, update, remove).

use super::{keys, player, recorder, theme::*};
use crate::core::{
    effects::CLEAN_UP,
    freesound,
    settings::{conflicts, default_shortcuts, normalize_key, Settings, ACTIONS, MAX_KEYS},
    task::Task,
    tools::{self, Tool, TOOLS},
};
use eframe::egui::{self, vec2, Align, Key, Layout, RichText, ScrollArea, Sense, Stroke};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Audio,
    Shortcuts,
    Tools,
    /// API keys.
    Keys,
}

/// A tool as found now: (tool, where, version).
pub type ToolRow = (Tool, Option<PathBuf>, Option<String>);

/// Effects that left the menu may still be in a settings file: they stay out of the table and conflicts.
fn listed(action: &str) -> bool {
    action.strip_prefix("effect.").is_none_or(|k| CLEAN_UP.contains(&k))
}

pub struct SettingsWin {
    pub tab: Tab,
    draft: BTreeMap<String, Vec<String>>,
    /// (action, slot) waiting for a key press.
    capture: Option<(String, usize)>,
    devices: (Option<String>, Vec<String>),
    inputs: (Option<String>, Vec<String>),
    /// Tools tab: being looked up (each version is a process run), then the rows.
    tool_task: Option<Task<Vec<ToolRow>>>,
    tool_rows: Vec<ToolRow>,
    tool_msg: Option<String>,
    /// API keys: the key is shown, not masked.
    show_key: bool,
}

pub enum Changed {
    Nothing,
    Shortcuts,
    Device,
    /// Input device or recording format: saved, used by the next recording.
    Input,
    /// Update now / Download pressed.
    DownloadTools,
    BrowseFfmpeg,
    /// A key was typed: saved.
    Keys,
}

pub const RATES: [u32; 3] = [44_100, 48_000, 96_000];

fn visible(map: &BTreeMap<String, Vec<String>>) -> BTreeMap<String, Vec<String>> {
    map.iter().filter(|(a, _)| listed(a)).map(|(a, k)| (a.clone(), k.clone())).collect()
}

/// Table order: the fixed actions as listed in settings, then effects.
fn rows(map: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    let mut out: Vec<String> = ACTIONS.iter().map(|(a, _)| a.to_string()).collect();
    out.extend(map.keys().filter(|a| a.starts_with("effect.") && listed(a)).cloned());
    out
}

impl SettingsWin {
    pub fn new(tab: Tab, settings: &Settings) -> Self {
        SettingsWin {
            tab,
            draft: settings.shortcuts.clone(),
            capture: None,
            devices: player::output_devices(),
            inputs: recorder::input_devices(),
            tool_task: None,
            tool_rows: Vec::new(),
            tool_msg: None,
            show_key: false,
        }
    }

    /// GUI test shots: these rows, nothing looked up.
    #[cfg(test)]
    pub fn with_tool_rows(mut self, rows: Vec<ToolRow>) -> Self {
        self.tool_rows = rows;
        self
    }

    /// Looks the tools up again (after a download, a removal or Browse).
    pub fn refresh_tools(&mut self, settings: &Settings) {
        let setting = settings.ffmpeg_path.clone();
        self.tool_task = Some(Task::spawn("Tools", move |_| {
            Ok(TOOLS.iter().map(|&t| {
                let p = tools::find(t, setting.as_deref());
                let v = p.as_deref().and_then(|p| tools::version(t, p));
                (t, p, v)
            }).collect())
        }));
    }

    /// Dev drive: the Tools tab rows, once looked up.
    #[cfg(feature = "dev")]
    pub fn tools_found(&self) -> Option<&[ToolRow]> {
        (self.tool_task.is_none() && !self.tool_rows.is_empty()).then_some(&self.tool_rows[..])
    }

    pub fn is_capturing(&self) -> bool {
        self.capture.is_some()
    }

    /// Draws the window content. Returns what changed in `settings` (already applied).
    /// `downloading`: progress of a tools download in progress.
    pub fn show(&mut self, ui: &mut egui::Ui, settings: &mut Settings, downloading: Option<f32>) -> Changed {
        let mut changed = Changed::Nothing;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (tab, name) in [(Tab::Audio, "Audio"), (Tab::Shortcuts, "Shortcuts"), (Tab::Tools, "Tools"), (Tab::Keys, "API keys")] {
                let selected = self.tab == tab;
                let b = egui::Button::new(RichText::new(name).color(if selected { TEXT } else { MUTED })).frame_when_inactive(selected);
                if ui.add(b).clicked() {
                    self.tab = tab;
                    self.capture = None;
                }
            }
        });
        ui.add_space(10.0);
        match self.tab {
            Tab::Audio => changed = self.audio(ui, settings),
            Tab::Shortcuts => {
                if self.shortcuts(ui, settings) {
                    changed = Changed::Shortcuts;
                }
            }
            Tab::Tools => changed = self.tools(ui, settings, downloading),
            Tab::Keys => changed = keys_tab(ui, settings, &mut self.show_key),
        }
        changed
    }

    fn tools(&mut self, ui: &mut egui::Ui, settings: &Settings, downloading: Option<f32>) -> Changed {
        let mut changed = Changed::Nothing;
        if self.tool_rows.is_empty() && self.tool_task.is_none() {
            self.refresh_tools(settings);
        }
        if let Some(r) = self.tool_task.as_ref().and_then(Task::try_result) {
            self.tool_task = None;
            self.tool_rows = r.unwrap_or_default();
        }
        if self.tool_task.is_some() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
        for (tool, path, version) in &self.tool_rows {
            ui.horizontal(|ui| {
                cell(ui, 80.0, BUTTON_H, RichText::new(tool.name()).font(semibold(13.0)).color(TEXT));
                let v = match (path, version) {
                    (None, _) => "not found".to_string(),
                    (Some(_), Some(v)) => format!("version {v}"),
                    (Some(_), None) => "version unknown".to_string(),
                };
                ui.label(RichText::new(v).size(12.0).color(MUTED));
                if *tool == Tool::Ffmpeg {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add_enabled(downloading.is_none(), egui::Button::new("Browse…")).on_hover_text("Use another ffmpeg.exe").clicked() {
                            changed = Changed::BrowseFfmpeg;
                        }
                    });
                }
            });
            let where_ = path.as_ref().map_or_else(|| "Downloaded on first use.".to_string(), |p| p.display().to_string());
            ui.label(RichText::new(where_).size(12.0).color(FAINT));
            ui.add_space(12.0);
        }
        ui.separator();
        ui.add_space(12.0);
        if let Some(p) = downloading {
            ui.label(RichText::new(format!("Downloading… {:.0} %", p * 100.0)).color(MUTED));
            return changed;
        }
        let missing = self.tool_rows.iter().any(|r| r.1.is_none());
        ui.horizontal(|ui| {
            if ui.add_enabled(self.tool_task.is_none(), egui::Button::new(if missing { "Download" } else { "Update now" })).clicked() {
                self.tool_msg = None;
                changed = Changed::DownloadTools;
            }
            let remove = egui::Button::new(RichText::new("Remove downloaded tools").color(CLIP)).fill(DANGER.gamma_multiply(0.18));
            if ui.add_enabled(tools::has_downloaded(), remove).clicked() {
                self.tool_msg = Some(match tools::remove_downloaded() {
                    Ok(()) => "Removed. They download again on first use.".into(),
                    Err(e) => e.to_string(),
                });
                self.refresh_tools(settings);
            }
        });
        if let Some(m) = &self.tool_msg {
            ui.add_space(6.0);
            ui.label(RichText::new(m).size(12.0).color(MUTED));
        }
        changed
    }

    fn audio(&mut self, ui: &mut egui::Ui, settings: &mut Settings) -> Changed {
        let mut changed = Changed::Nothing;
        if let Some(pick) = device_row(ui, "Output device", &self.devices, &settings.output_device) {
            settings.output_device = pick;
            changed = Changed::Device;
        }
        ui.add_space(6.0);
        if let Some(pick) = device_row(ui, "Input device", &self.inputs, &settings.input_device) {
            settings.input_device = pick;
            changed = Changed::Input;
        }
        ui.horizontal(|ui| {
            cell(ui, 140.0, BUTTON_H, "");
            if ui.button("Open Windows sound settings").clicked() {
                let _ = std::process::Command::new("explorer.exe").arg("ms-settings:sound").spawn();
            }
        });
        ui.add_space(8.0);
        ui.separator();
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            cell(ui, 140.0, BUTTON_H, "Recording rate");
            let mut rate = settings.record_rate;
            egui::ComboBox::from_id_salt("record_rate").icon(combo_arrow).width(120.0).selected_text(hz(rate)).show_ui(ui, |ui| {
                for r in RATES {
                    ui.selectable_value(&mut rate, r, hz(r));
                }
            });
            if rate != settings.record_rate {
                settings.record_rate = rate;
                changed = Changed::Input;
            }
        });
        changed
    }

    fn shortcuts(&mut self, ui: &mut egui::Ui, settings: &mut Settings) -> bool {
        self.read_capture(ui);
        let clashes = conflicts(&visible(&self.draft));
        let clash_keys: Vec<&str> = clashes.iter().map(|(k, _)| k.as_str()).collect();
        let col_key = 120.0;
        let header = |ui: &mut egui::Ui| {
            ui.horizontal(|ui| {
                cell(ui, ui.available_width() - 2.0 * col_key - 16.0, 18.0, RichText::new("Action").size(12.0).color(FAINT));
                cell(ui, col_key, 18.0, RichText::new("Key").size(12.0).color(FAINT));
                cell(ui, col_key, 18.0, RichText::new("Second key").size(12.0).color(FAINT));
            });
        };
        header(ui);
        let footer_h = 40.0;
        ScrollArea::vertical().max_height(ui.available_height() - footer_h).auto_shrink([false, false]).show(ui, |ui| {
            for action in rows(&self.draft) {
                ui.horizontal(|ui| {
                    ui.set_height(27.0);
                    cell(ui, ui.available_width() - 2.0 * col_key - 16.0, 22.0, keys::label(&action));
                    for slot in 0..MAX_KEYS {
                        let key = self.draft.get(&action).and_then(|k| k.get(slot)).cloned().unwrap_or_default();
                        let capturing = self.capture.as_ref() == Some(&(action.clone(), slot));
                        let clash = !key.is_empty() && clash_keys.contains(&normalize_key(&key).as_str());
                        let (text, color, border) = if capturing {
                            ("Press a key…".to_string(), TEXT, TEXT)
                        } else if clash {
                            (key, TEXT, CLIP)
                        } else {
                            (key, TEXT, BORDER_STRONG)
                        };
                        let (rect, resp) = ui.allocate_exact_size(vec2(col_key, 22.0), Sense::click());
                        ui.painter().rect(rect, RADIUS, INPUT_BG, Stroke::new(1.0, border), egui::StrokeKind::Inside);
                        ui.painter().text(rect.left_center() + vec2(8.0, 0.0), egui::Align2::LEFT_CENTER, text, egui::FontId::proportional(12.0), color);
                        if resp.on_hover_text("Click, then press a key. Backspace clears.").clicked() {
                            self.capture = Some((action.clone(), slot));
                        }
                    }
                });
                ui.painter().hline(ui.min_rect().x_range(), ui.cursor().top() - 2.0, Stroke::new(1.0, BORDER));
            }
        });
        let mut applied = false;
        ui.separator();
        ui.horizontal(|ui| {
            ui.set_height(30.0);
            if let Some((key, actions)) = clashes.first() {
                let names: Vec<String> = actions.iter().map(|a| keys::label(a)).collect();
                ui.label(RichText::new(format!("{} is used by {}.", pretty(key), names.join(" and "))).color(CLIP).size(12.0));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Reset to defaults").clicked() {
                    self.draft = default_shortcuts();
                    self.capture = None;
                }
            });
        });
        // Conflicts block saving: the last valid set stays active until they are resolved.
        if conflicts(&visible(&self.draft)).is_empty() && self.draft != settings.shortcuts {
            settings.shortcuts = self.draft.clone();
            applied = true;
        }
        applied
    }

    /// While a slot waits: the next key press binds it, Esc cancels, Backspace clears.
    fn read_capture(&mut self, ui: &mut egui::Ui) {
        let Some((action, slot)) = self.capture.clone() else { return };
        let pressed = ui.input_mut(|i| {
            let found = i.events.iter().find_map(|e| match e {
                egui::Event::Key { key, pressed: true, modifiers, .. } => Some((*key, *modifiers)),
                _ => None,
            });
            i.events.retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_)));
            found
        });
        let Some((key, mods)) = pressed else { return };
        let keys = self.draft.entry(action).or_default();
        match key {
            Key::Escape => {}
            Key::Backspace => {
                if slot < keys.len() {
                    keys.remove(slot);
                }
            }
            k => {
                let name = keys::key_string(k, mods);
                if slot < keys.len() {
                    keys[slot] = name;
                } else {
                    keys.push(name);
                }
            }
        }
        self.capture = None;
    }
}

/// API keys: the Freesound key (masked unless shown) and where to get one.
fn keys_tab(ui: &mut egui::Ui, settings: &mut Settings, show: &mut bool) -> Changed {
    let mut changed = Changed::Nothing;
    ui.horizontal(|ui| {
        cell(ui, 140.0, BUTTON_H, "Freesound");
        let id = ui.make_persistent_id("freesound-key");
        let field = text_field(ui, id, &mut settings.freesound_key).password(!*show).desired_width(300.0).min_size(vec2(300.0, BUTTON_H));
        if ui.add(field).changed() {
            changed = Changed::Keys;
        }
        if ui.button(if *show { "Hide" } else { "Show" }).clicked() {
            *show = !*show;
        }
    });
    ui.horizontal(|ui| {
        cell(ui, 140.0, BUTTON_H, "");
        if ui.link("Get a key at freesound.org/apiv2/apply").clicked() {
            let _ = std::process::Command::new("explorer.exe").arg(freesound::APPLY_URL).spawn();
        }
    });
    changed
}

/// Label + device combo: "Windows default (name)" first, then every device. Returns the new
/// choice when it changed. A saved device that is gone shows (and works) as the default.
fn device_row(ui: &mut egui::Ui, label: &str, devices: &(Option<String>, Vec<String>), saved: &Option<String>) -> Option<Option<String>> {
    let (default, all) = devices;
    let default_label = default.as_ref().map_or_else(|| "Windows default".to_string(), |d| format!("Windows default ({d})"));
    let current = saved.clone().filter(|d| all.contains(d));
    let mut pick = current.clone();
    ui.horizontal(|ui| {
        cell(ui, 140.0, BUTTON_H, label);
        // To the edge of the window, however long the name: the combo itself would follow it.
        let r = egui::Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), BUTTON_H));
        let mut ui = ui.new_child(egui::UiBuilder::new().id_salt(label).max_rect(r));
        egui::ComboBox::from_id_salt(label).icon(combo_arrow).width(r.width()).truncate().selected_text(current.clone().unwrap_or_else(|| default_label.clone())).show_ui(&mut ui, |ui| {
            ui.selectable_value(&mut pick, None, default_label.clone());
            for d in all {
                ui.selectable_value(&mut pick, Some(d.clone()), d);
            }
        });
    });
    (pick != current).then_some(pick)
}

/// "48 000 Hz".
pub fn hz(rate: u32) -> String {
    let r = rate.to_string();
    if r.len() > 3 { format!("{} {} Hz", &r[..r.len() - 3], &r[r.len() - 3..]) } else { format!("{r} Hz") }
}

/// "ctrl+shift+l" → "Ctrl+Shift+L" for messages.
fn pretty(norm: &str) -> String {
    norm.split('+')
        .map(|p| match p {
            "esc" => "Esc".to_string(),
            p if p.len() == 1 => p.to_uppercase(),
            p => p[..1].to_uppercase() + &p[1..],
        })
        .collect::<Vec<_>>()
        .join("+")
}

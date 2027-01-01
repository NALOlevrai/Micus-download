//! Find silences / Find clicks: the detected regions (all selected at first), the bar that
//! replaces the toolbar, and the status text. Leaving the mode changes nothing; Delete (silences)
//! or Repair (clicks) is one undo step.

use super::theme::*;
use crate::core::{
    detect::{self, Found},
    model::Project,
    settings::Settings,
    task::{Task, TaskCtl},
    Error,
};
use eframe::egui::{self, Align, Button, Layout, RichText, Ui};
use std::{ops::Range, time::Instant};

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Silences,
    Clicks,
}

/// Track index of a silence region silent on every track (Find silences with no selection): it is cut from all of them.
pub const EVERY_TRACK: usize = usize::MAX;

pub struct Find {
    pub kind: Kind,
    /// What is searched: (track index, range): the selection, or every track whole (silences: `EVERY_TRACK`).
    targets: Vec<(usize, Range<u64>)>,
    /// Silences: loudness per peak bin of each target's track, and that track's length.
    env: Vec<(Vec<f32>, u64)>,
    /// Clicks: the detection pass, while it runs.
    pub task: Option<Task<Vec<(usize, Found)>>>,
    clicks: Vec<(usize, Found)>,
    /// (track index, range), by track then time.
    pub regions: Vec<(usize, Range<u64>)>,
    pub on: Vec<bool>,
    /// The settings `regions` were found with: a slider move finds them again.
    found_with: Option<[f32; 2]>,
    pub started: Instant,
}

pub enum BarAction {
    Nothing,
    Apply,
    Done,
}

impl Find {
    pub fn new(kind: Kind, p: &Project, targets: Vec<(usize, Range<u64>)>) -> Self {
        let (env, task) = match kind {
            // From the peak pyramid: instant even on 2 h.
            Kind::Silences => (targets.iter().map(|(t, _)| if *t == EVERY_TRACK { (detect::loudness_all(p), p.len()) } else { (detect::loudness(&p.tracks[*t]), p.tracks[*t].len()) }).collect(), None),
            Kind::Clicks => {
                let (p, targets) = (p.clone(), targets.clone());
                let job = move |ctl: &TaskCtl| {
                    let mut out = Vec::new();
                    for (i, (t, r)) in targets.iter().enumerate() {
                        ctl.set_part(i, targets.len());
                        out.extend(detect::clicks_under(&p, *t, r.clone(), ctl)?.into_iter().map(|c| (*t, c)));
                    }
                    Ok(out)
                };
                (Vec::new(), Some(Task::spawn("Finding clicks", job)))
            }
        };
        Find { kind, targets, env, task, clicks: Vec::new(), regions: Vec::new(), on: Vec::new(), found_with: None, started: Instant::now() }
    }

    /// Call every frame: takes the click pass result, and finds regions again when a setting moved.
    pub fn update(&mut self, s: &Settings, rate: u32) -> Option<Error> {
        if let Some(t) = &self.task {
            // Still running: nothing to show yet.
            match t.try_result()? {
                Ok(c) => self.clicks = c,
                Err(e) => return Some(e),
            }
            self.task = None;
        }
        let params = match self.kind {
            Kind::Silences => [s.silence.threshold_db, s.silence.min_secs],
            Kind::Clicks => [s.click_sensitivity, 0.0],
        };
        if self.found_with != Some(params) {
            self.found_with = Some(params);
            self.regions = match self.kind {
                Kind::Silences => {
                    let min_len = (params[1] as f64 * rate as f64) as u64;
                    let mut out = Vec::new();
                    for ((t, range), (env, len)) in self.targets.iter().zip(&self.env) {
                        // Cut to the searched range: a silence that reaches past it counts only inside.
                        let clipped = detect::silences(env, *len, params[0], min_len).into_iter().map(|r| r.start.max(range.start)..r.end.min(range.end));
                        out.extend(clipped.filter(|r| r.end > r.start && r.end - r.start >= min_len).map(|r| (*t, r)));
                    }
                    out
                }
                Kind::Clicks => {
                    let min = detect::min_score(params[0]);
                    self.clicks.iter().filter(|(_, c)| c.click.score >= min).map(|(t, c)| (*t, c.click.range.clone())).collect()
                }
            };
            self.on = vec![true; self.regions.len()];
        }
        None
    }

    /// The selected regions of each track: (track index, ranges), tracks in order.
    pub fn selected(&self) -> Vec<(usize, Vec<Range<u64>>)> {
        let mut out: Vec<(usize, Vec<Range<u64>>)> = Vec::new();
        for ((t, r), _) in self.regions.iter().zip(&self.on).filter(|(_, on)| **on) {
            match out.last_mut() {
                Some((lt, v)) if lt == t => v.push(r.clone()),
                _ => out.push((*t, vec![r.clone()])),
            }
        }
        out
    }

    /// The selected clicks.
    pub fn clicks(&self) -> Vec<Found> {
        let min = self.found_with.map_or(f32::MAX, |s| detect::min_score(s[0]));
        self.clicks.iter().filter(|(_, c)| c.click.score >= min).zip(&self.on).filter(|(_, on)| **on).map(|((_, c), _)| c.clone()).collect()
    }

    pub fn toggle(&mut self, i: usize) {
        if let Some(on) = self.on.get_mut(i) {
            *on = !*on;
        }
    }

    fn count(&self) -> usize {
        self.on.iter().filter(|on| **on).count()
    }

    /// "7 regions, total 55.6 s" / "5 clicks found, 4 selected".
    pub fn status(&self, rate: u32) -> String {
        match self.kind {
            Kind::Silences => {
                let total: u64 = self.regions.iter().zip(&self.on).filter(|(_, on)| **on).map(|((_, r), _)| r.end - r.start).sum();
                format!("{}, total {:.1} s", plural(self.count(), "region"), total as f64 / rate.max(1) as f64)
            }
            Kind::Clicks if self.task.is_some() => String::new(),
            Kind::Clicks => format!("{} found, {} selected", plural(self.regions.len(), "click"), self.count()),
        }
    }

    pub fn name(&self) -> &'static str {
        match self.kind {
            Kind::Silences => "Find silences",
            Kind::Clicks => "Find clicks",
        }
    }

    /// The bar that replaces the toolbar while the mode is on.
    pub fn bar(&self, ui: &mut Ui, s: &mut Settings) -> BarAction {
        let mut out = BarAction::Nothing;
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            // The buttons first, the settings in what is left.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Done").clicked() {
                    out = BarAction::Done;
                }
                let (verb, what) = match self.kind {
                    Kind::Silences => ("Delete", "region"),
                    Kind::Clicks => ("Repair", "click"),
                };
                let n = self.count();
                let mut text = egui::text::LayoutJob::default();
                text.append(verb, 0.0, egui::TextFormat::simple(semibold(13.0), TEXT));
                text.append(&plural(n, what), 8.0, egui::TextFormat::simple(egui::FontId::proportional(12.0), TEXT));
                let ready = self.task.is_none() && n > 0;
                let resp = ui.add_enabled(ready, Button::new(text));
                let resp = if ready { resp } else { resp.on_disabled_hover_text(if self.task.is_some() { "Still looking" } else { "Nothing selected" }) };
                if resp.clicked() {
                    out = BarAction::Apply;
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| self.knobs(ui, s));
            });
        });
        out
    }

    /// The bar's name and settings. In a narrow window the name goes.
    fn knobs(&self, ui: &mut Ui, s: &mut Settings) {
        let narrow = ui.available_width() < 580.0 && self.kind == Kind::Silences;
        let gap = if narrow { 0.0 } else { 12.0 };
        if !narrow {
            ui.label(RichText::new(self.name()).font(semibold(13.0)).color(TEXT));
            ui.add_space(8.0);
        }
        match self.kind {
            Kind::Silences => {
                let (v, d) = (&mut s.silence, crate::core::settings::Settings::default());
                ui.label(RichText::new("Threshold").color(TEXT_QUIET));
                value(ui, &mut v.threshold_db, -70.0..=-20.0, d.silence.threshold_db, 1.0, 0, " dB");
                ui.add_space(gap);
                ui.label(RichText::new("Min length").color(TEXT_QUIET));
                value(ui, &mut v.min_secs, 0.1..=2.0, d.silence.min_secs, 0.1, 1, " s");
                ui.add_space(gap);
                checkbox(ui, &mut v.keep_pause, if narrow { "Keep pause" } else { "Keep a short pause" });
                ui.add_enabled_ui(v.keep_pause, |ui| value(ui, &mut v.pause_secs, 0.1..=2.0, d.silence.pause_secs, 0.1, 1, " s"));
            }
            Kind::Clicks => {
                ui.label(RichText::new("Sensitivity").color(TEXT_QUIET));
                value(ui, &mut s.click_sensitivity, 0.0..=100.0, crate::core::settings::Settings::default().click_sensitivity, 1.0, 0, " %");
            }
        }
    }
}

fn plural(n: usize, what: &str) -> String {
    if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::{Source, SourceInfo};
    use std::sync::Arc;

    #[test]
    fn regions_follow_settings_and_start_selected() {
        // 1 s tone, 1 s silence, 1 s tone.
        let x: Vec<f32> = (0..144_000).map(|i| if (48_000..96_000).contains(&i) { 0.0 } else { (i as f32 * 0.05).sin() * 0.5 }).collect();
        let p = Project::from_source(Arc::new(Source::new(48_000, vec![x], SourceInfo::default())));
        let mut f = Find::new(Kind::Silences, &p, vec![(0, 0..p.len())]);
        let mut s = Settings::default();
        assert!(f.update(&s, 48_000).is_none());
        assert_eq!(f.regions.len(), 1);
        assert_eq!(f.on, vec![true]);
        f.toggle(0);
        assert!(f.selected().is_empty());
        assert_eq!(f.status(48_000), "0 regions, total 0.0 s");
        s.silence.min_secs = 2.0;
        f.update(&s, 48_000);
        assert!(f.regions.is_empty());
        s.silence.min_secs = 0.5;
        f.update(&s, 48_000);
        assert_eq!(f.on, vec![true], "found again: selected again");
        // Searching a range: the silence is cut to it, and one past it is not found.
        let mut f = Find::new(Kind::Silences, &p, vec![(0, 72_000..144_000)]);
        f.update(&s, 48_000);
        assert_eq!(f.regions, vec![(0, 72_000..96_000)]);
        let mut f = Find::new(Kind::Silences, &p, vec![(0, 0..40_000)]);
        f.update(&s, 48_000);
        assert!(f.regions.is_empty());
    }
}

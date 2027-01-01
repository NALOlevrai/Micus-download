//! Dev-only (`--features dev`): the `--dev-*` command lines that need the real window: `--dev-perf <file>`
//! (scroll/zoom timing) and the drives in `drive.rs`. Screenshots and the other drives are GUI tests
//! now (`uitest/`, no window).

use super::*;
use eframe::egui;
use std::{ffi::OsString, path::PathBuf, sync::Mutex, time::Instant};

/// What a perf or drive run says at the end, read by `exit_code`.
static REPORT: Mutex<Option<String>> = Mutex::new(None);

pub fn set_report(text: String) {
    *REPORT.lock().unwrap() = Some(text);
}

/// Prints the report and returns the process exit code.
pub fn exit_code() -> i32 {
    let report = REPORT.lock().unwrap().take();
    if let Some(r) = &report {
        eprintln!("{r}");
    }
    i32::from(report.is_some_and(|r| r.contains("FAILED") || r.contains("did not open")))
}

/// The `--dev-*` command lines: `Ok(None)` when `args` is not one (the first argument is a file).
/// `Err` is the exit code after a usage error.
pub fn parse(args: &[OsString]) -> Result<Option<(Mode, Option<PathBuf>)>, i32> {
    let strs: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
    let usage = |text: &str| {
        eprintln!("usage: micus {text}");
        Err(2)
    };
    let drive = |d: super::drive::Drive| Mode::Drive(Box::new(d));
    let (mode, file) = match strs.first().map(String::as_str) {
        Some("--dev-perf") => match args.get(1) {
            Some(f) => (Mode::Perf { frames: 0, cpu: Vec::new(), wall: Vec::new(), last: None }, Some(PathBuf::from(f))),
            None => return usage("--dev-perf <file>"),
        },
        Some("--dev-drive-mix") => match args.get(1) {
            Some(f) => (drive(super::drive::Drive::mix_run()), Some(PathBuf::from(f))),
            None => return usage("--dev-drive-mix <file>"),
        },
        Some("--dev-drive-link") => match (strs.get(1), args.get(2)) {
            (Some(url), Some(video)) => (drive(super::drive::Drive::link_run(url.clone(), PathBuf::from(video))), None),
            _ => return usage("--dev-drive-link <url> <video file>"),
        },
        Some("--dev-drive-drop") => match (args.get(1), strs.get(2).map(String::as_str)) {
            (Some(f), Some(kind @ ("file" | "link"))) => (drive(super::drive::Drive::drop_run(kind == "link")), Some(PathBuf::from(f))),
            _ => return usage("--dev-drive-drop <file> <file|link>"),
        },
        Some("--dev-drive-tools") => match args.get(1) {
            Some(ffmpeg) => (drive(super::drive::Drive::tools_run(PathBuf::from(ffmpeg))), None),
            None => return usage("--dev-drive-tools <ffmpeg.exe to pick with Browse>"),
        },
        _ => return Ok(None),
    };
    Ok(Some((mode, file)))
}

/// Drives open far off-screen so they don't pop over the user's work (not minimized: eframe skips
/// the UI then). The real-drop run needs to be seen by a mouse.
pub fn off_screen(mode: &Mode) -> bool {
    matches!(mode, Mode::Drive(d) if !d.needs_screen())
}

impl App {
    /// An empty songs folder (a dev run's own) and a new blank song.
    fn fresh_start(&mut self) {
        if let Some(root) = &self.songs_root {
            let _ = std::fs::remove_dir_all(root);
        }
        self.create_blank();
    }

    /// Starts a `--dev-*` run: the songs it uses, the file it opens.
    pub(super) fn start_dev(&mut self, file: Option<PathBuf>) {
        match &self.mode {
            Mode::Drive(d) if d.is_link() => {
                // A fresh start: no songs, no takes left from an earlier run.
                self.fresh_start();
            }
            Mode::Drive(_) => match file {
                Some(f) => {
                    self.fresh_start();
                    self.open_now(f);
                }
                None => self.open_last_song(),
            },
            Mode::Perf { .. } => self.open_now(file.unwrap()),
            _ => {}
        }
    }

    /// Perf runs just close when asked; a real window or a drive may need to ask first.
    pub(super) fn is_dev_probe(&self) -> bool {
        matches!(self.mode, Mode::Perf { .. })
    }

    pub(super) fn perf_step(&mut self, frame: &eframe::Frame) {
        let Mode::Perf { frames, cpu, wall, last } = &mut self.mode else { return };
        let Some(d) = &mut self.doc else {
            if self.opening.is_none() {
                set_report("perf: the file did not open".into());
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        };
        *frames += 1;
        if *frames > 10
            && let Some(c) = frame.info().cpu_usage
        {
            cpu.push(c * 1000.0);
        }
        if *frames > 10
            && let Some(t) = last
        {
            wall.push(t.elapsed().as_secs_f32() * 1000.0);
        }
        *last = Some(Instant::now());
        // Zoom in 12 steps around the middle, scroll, zoom back out; repeat.
        let vis = d.wave.visible_frames();
        let v = &mut d.wave.view;
        match (*frames / 12) % 4 {
            0 => {
                let mid = v.start + vis / 2.0;
                v.fpp *= 0.7;
                v.start = mid - vis * 0.7 / 2.0;
            }
            1 | 2 => v.start += vis * 0.37,
            _ => v.fpp /= 0.7,
        }
        self.ctx.request_repaint();
        if *frames >= 400 {
            let stats = |v: &[f32]| {
                let mut v = v.to_vec();
                v.sort_by(f32::total_cmp);
                let avg = v.iter().sum::<f32>() / v.len().max(1) as f32;
                format!("avg {avg:.2} ms, p95 {:.2} ms, max {:.2} ms", v.get(v.len() * 95 / 100).copied().unwrap_or(0.0), v.last().copied().unwrap_or(0.0))
            };
            let len = d.len() as f64 / d.ed.project().sample_rate.max(1) as f64;
            set_report(format!(
                "perf: {len:.0} s file, {} frames scrolled/zoomed\n  UI CPU per frame: {}\n  wall time between frames (incl. render, vsync): {}",
                cpu.len(),
                stats(cpu),
                stats(wall)
            ));
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

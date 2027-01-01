//! The dev runs that need the real window (`--features dev`): the ones the GUI tests (`uitest/`) can't do.
//! `--dev-drive-mix <file>`: the file 4 times as tracks, play, save the mix as WAV (timings, `outils/perf.ps1`).
//! `--dev-drive-link <url> <video>`: Ctrl+V with the link on the clipboard opens the link window, it
//! imports 0:10 to 0:15 as a new project, then the video file goes in at the playhead and Ctrl+Z
//! takes it out (network, yt-dlp, the real clipboard). With the tools missing, it answers the tools
//! prompt with Download first.
//! `--dev-drive-drop <file> <file|link>`: opens the file and waits up to 40 s for a real OLE drop
//! from another program (`outils/drop-test.ps1` drags one in): a file edits the sound, a link opens
//! the link window (or the tools prompt). Also checks the hover highlight showed during the drag.
//! `--dev-drive-tools <ffmpeg.exe>`: Settings → Tools by clicks: Update now, Remove downloaded tools,
//! Download (both come back), then Browse... (the script types the path into the file dialog).
//! All use their own session folder in `%TEMP%micus-drivesession`.

use super::{App, Mode};
use eframe::egui::{pos2, Event, Key, Modifiers, PointerButton, RawInput};
use std::{
    path::PathBuf,
    time::{Duration, Instant, SystemTime},
};

pub struct Drive {
    /// Mix perf run: the file 4 times as tracks, play, save the mix as WAV.
    mix: bool,
    /// Link run: (url, video file).
    link: Option<(String, PathBuf)>,
    /// Tools run: the ffmpeg.exe the file dialog gets.
    tools: Option<PathBuf>,
    /// Tools run: yt-dlp's update stamp before Update now.
    stamp: Option<SystemTime>,
    /// Drop run: `Some(true)` waits for a link, `Some(false)` for a file; `hovered`: a file was seen over the window.
    drop: Option<bool>,
    hovered: bool,
    started: Instant,
    step: u32,
    until: Option<Instant>,
    len0: u64,
    from: u64,
    pressed: Option<Instant>,
    log: Vec<String>,
}

impl Default for Drive {
    fn default() -> Self {
        Drive { mix: false, link: None, tools: None, stamp: None, drop: None, hovered: false, started: Instant::now(), step: 0, until: None, len0: 0, from: 0, pressed: None, log: Vec::new() }
    }
}

impl Drive {
    pub fn mix_run() -> Self {
        Drive { mix: true, ..Default::default() }
    }

    pub fn link_run(url: String, video: PathBuf) -> Self {
        Drive { link: Some((url, video)), ..Default::default() }
    }

    /// A real drag from another program has to reach the window: it can't be hidden off-screen.
    pub fn needs_screen(&self) -> bool {
        self.drop.is_some()
    }

    pub fn drop_run(link: bool) -> Self {
        Drive { drop: Some(link), ..Default::default() }
    }

    pub fn tools_run(ffmpeg: PathBuf) -> Self {
        Drive { tools: Some(ffmpeg), ..Default::default() }
    }

    pub fn is_link(&self) -> bool {
        self.link.is_some()
    }

    fn dir() -> PathBuf {
        std::env::temp_dir().join("micus-drive")
    }

    pub fn session_dir(&self) -> PathBuf {
        Self::dir().join("session")
    }

    fn check(&mut self, ok: bool, what: String) {
        self.log.push(format!("{} {what}", if ok { "ok  " } else { "FAIL" }));
    }
}

fn key(raw: &mut RawInput, key: Key, modifiers: Modifiers) {
    for pressed in [true, false] {
        raw.events.push(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
    }
}

/// Mouse at (x, y), optionally pressing or releasing the left button. y = 150 is on the first
/// track in the 1280 x 760 window the dev modes open.
fn pointer(raw: &mut RawInput, x: f32, y: f32, pressed: Option<bool>) {
    let pos = pos2(x, y);
    raw.events.push(Event::PointerMoved(pos));
    if let Some(pressed) = pressed {
        raw.events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    }
}

impl App {
    pub(super) fn drive(&mut self, raw: &mut RawInput) {
        let Mode::Drive(d) = &mut self.mode else { return };
        // The drive owns the pointer: a real mouse move between its press and release breaks a click.
        raw.events.retain(|e| !matches!(e, Event::PointerMoved(_) | Event::PointerGone | Event::PointerButton { .. } | Event::MouseMoved(_)));
        // eframe skips `ui` (where input is read) for a minimized or covered window: wait in front.
        if raw.viewports.get(&eframe::egui::ViewportId::ROOT).and_then(|v| v.visible()) == Some(false) {
            self.ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Minimized(false));
            self.ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Focus);
            self.ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        let mut d = std::mem::take(d);
        let done = match () {
            _ if d.mix => self.mix_step(&mut d, raw),
            _ if d.drop.is_some() => self.drop_step(&mut d),
            _ if d.link.is_some() => self.link_step(&mut d, raw),
            _ => self.tools_step(&mut d, raw),
        };
        if done {
            let failed = d.log.iter().any(|l| l.starts_with("FAIL"));
            super::dev::set_report(format!("drive: {}
{}", if failed { "FAILED" } else { "all steps ok" }, d.log.join("
")));
            self.ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Close);
            d.step = u32::MAX; // finished: idle until the window closes
        }
        self.mode = Mode::Drive(d);
        self.ctx.request_repaint();
    }

    /// Ctrl+V a link, import a part as a new project, insert a video file, undo it.
    /// Waits for a real drop (see the module docs); true when it landed or time ran out.
    fn drop_step(&mut self, d: &mut Drive) -> bool {
        if d.step == u32::MAX {
            return false;
        }
        d.hovered |= self.ctx.input(|i| !i.raw.hovered_files.is_empty());
        let link = d.drop == Some(true);
        let landed = if link { self.link.is_some() || matches!(self.dialog, Some(super::Dialog::Tools { .. })) } else { self.doc.as_ref().is_some_and(|x| x.ed.can_undo()) };
        if landed {
            d.check(true, format!("a dropped {} landed after {:.1} s", if link { "link opened the link window" } else { "file went into the sound" }, d.started.elapsed().as_secs_f32()));
            d.check(link || d.hovered, "the file highlight showed while it was held over the window".into());
        } else if d.started.elapsed() > Duration::from_secs(40) {
            d.check(false, "no drop landed in 40 s".into());
        }
        landed || d.started.elapsed() > Duration::from_secs(40)
    }

    fn link_step(&mut self, d: &mut Drive, raw: &mut RawInput) -> bool {
        if d.step == u32::MAX || d.until.is_some_and(|t| Instant::now() < t) || self.busy() {
            return false;
        }
        let (url, video) = d.link.clone().unwrap();
        // Tools missing: the prompt came up; Download, then the link window follows.
        if let Some(super::Dialog::Tools { missing, then }) = self.dialog.take() {
            d.log.push(format!("ok   tools prompt for {}", missing.iter().map(|t| t.name()).collect::<Vec<_>>().join(" and ")));
            self.download_tools(missing, then);
            return false;
        }
        if let Some(w) = &mut self.link {
            if let Some(msg) = w.failed() {
                d.check(false, format!("link window: {msg}"));
                return true;
            }
            if d.step == 1
                && let Some((info, thumb)) = w.ready_info()
            {
                d.check(!info.title.is_empty() && info.duration.is_some_and(|s| s > 15.0), format!("link read: {:?} by {:?}, {:?} s, thumbnail {thumb}", info.title, info.uploader, info.duration));
                w.pick_secs(10.0, 15.0);
                w.import();
                d.step = 3;
            }
            return false; // reading or downloading
        }
        d.step += 1;
        match d.step {
            1 => {
                let set = arboard::Clipboard::new().and_then(|mut c| c.set_text(url.clone()));
                d.check(set.is_ok(), "link put on the clipboard".into());
                key(raw, Key::V, Modifiers::CTRL);
            }
            2 => {
                d.check(false, "Ctrl+V with a link opens the link window".into());
                return true;
            }
            4 => {
                let Some(doc) = &self.doc else {
                    d.check(false, "the link opens as a new project".into());
                    return true;
                };
                let rate = doc.ed.project().sample_rate as f64;
                let secs = doc.len() as f64 / rate;
                d.len0 = doc.len();
                d.check((secs - 5.0).abs() < 0.6, format!("imported 0:10 to 0:15: {secs:.2} s at {rate} Hz"));
                d.check(doc.name == doc.export.name && !doc.name.is_empty(), format!("project and export name: {:?} / {:?}.{}", doc.name, doc.export.name, doc.export.format));
                d.check(doc.export.folder.ends_with("Music"), format!("export folder {}", doc.export.folder.display()));
                self.queue.push(super::Action::OpenPath(video));
            }
            5 => {
                let Some(doc) = &self.doc else { return true };
                d.check(doc.len() > d.len0 && doc.ed.can_undo(), format!("video file inserted at the playhead: {} -> {} frames", d.len0, doc.len()));
                key(raw, Key::Z, Modifiers::CTRL);
            }
            _ => {
                let len = self.doc.as_ref().map_or(0, |d| d.len());
                d.check(len == d.len0, format!("one Ctrl+Z takes the video out: {len} frames"));
                return true;
            }
        }
        false
    }


    /// Settings → Tools: Update now, Remove, Download, Browse..., all by clicks at their place in the window.
    fn tools_step(&mut self, d: &mut Drive, raw: &mut RawInput) -> bool {
        use crate::core::tools::{self, Tool};
        if d.step == u32::MAX || d.until.is_some_and(|t| Instant::now() < t) || self.busy() {
            return false;
        }
        let Some(win) = &self.settings_win else {
            if d.step > 0 {
                d.check(false, "the Settings window stays open".into());
                return true;
            }
            d.step = 1;
            d.until = Some(Instant::now() + Duration::from_millis(400)); // the window centres itself first
            self.queue.push(super::Action::Settings);
            return false;
        };
        // Where each step presses; the next step releases there (= the click).
        let at = match d.step {
            1 | 2 => (525.0, 178.0), // "Tools" tab
            3 | 4 | 7 | 8 => (403.0, 380.0), // "Update now", then "Download" once removed
            5 | 6 => (549.0, 380.0), // "Remove downloaded tools"
            _ => (885.0, 222.0), // "Browse…": blocks in the file dialog until the script answers it
        };
        if d.step.is_multiple_of(2) {
            pointer(raw, at.0, at.1, Some(false));
            d.step += 1;
            return false;
        }
        // Browse... opens its dialog a frame after the click; wait for the pick (60 s at most).
        if d.step == 11 && self.settings.ffmpeg_path.is_none() && d.pressed.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(60) {
            return false;
        }
        // Each check waits for the tab's rows (looked up again after every change).
        let Some(rows) = win.tools_found().map(<[_]>::to_vec) else {
            if d.step > 1 {
                return false;
            }
            pointer(raw, at.0, at.1, Some(true));
            d.step += 1;
            return false;
        };
        let found = |t: Tool| rows.iter().find(|r| r.0 == t).and_then(|r| r.1.clone());
        let own = |t: Tool| tools::tools_dir().join(t.exe());
        let stamp = || std::fs::metadata(tools::tools_dir().join("yt-dlp.updated")).and_then(|m| m.modified()).ok();
        if self.dialog.is_some() {
            d.check(false, format!("step {} ended in an error dialog", d.step));
            return true;
        }
        match d.step {
            3 => {
                // Both there: the button is Update now; one missing: Download. Both renew the stamp.
                d.log.push(format!("ok   Tools tab: ffmpeg {:?}, yt-dlp {:?}", found(Tool::Ffmpeg), found(Tool::YtDlp)));
                d.stamp = stamp();
            }
            5 => d.check(stamp().is_some_and(|s| d.stamp.is_none_or(|old| s > old)), "Update now updated the tools (stamp renewed)".into()),
            7 => {
                let gone = !own(Tool::Ffmpeg).exists() && !own(Tool::YtDlp).exists();
                d.check(gone && found(Tool::Ffmpeg).is_none() && found(Tool::YtDlp).is_none(), format!("Remove downloaded tools: files gone {gone}, rows {:?} / {:?}", found(Tool::Ffmpeg), found(Tool::YtDlp)));
            }
            9 => {
                let back = own(Tool::Ffmpeg).is_file() && own(Tool::YtDlp).is_file();
                d.check(back && found(Tool::Ffmpeg) == Some(own(Tool::Ffmpeg)), format!("Download brought both back: {back}, ffmpeg row {:?}", found(Tool::Ffmpeg)));
            }
            _ => {
                let want = d.tools.clone();
                d.check(self.settings.ffmpeg_path == want && found(Tool::Ffmpeg) == want, format!("Browse... picked {:?}, row {:?}", self.settings.ffmpeg_path, found(Tool::Ffmpeg)));
                return true;
            }
        }
        pointer(raw, at.0, at.1, Some(true));
        d.step += 1;
        false
    }


    /// First launch: cut, Normalize, cut, select, zoom, then close the window (no prompt).
    /// Perf: the opened file added 3 more times as tracks at 0:00, Space plays the mix, then Ctrl+S saves it as WAV.
    fn mix_step(&mut self, d: &mut Drive, raw: &mut RawInput) -> bool {
        if d.step == u32::MAX || d.until.is_some_and(|t| Instant::now() < t) || self.busy() {
            return false;
        }
        let Some(doc) = &self.doc else {
            d.check(false, "open the file".into());
            return true;
        };
        let p = doc.ed.project();
        let (n, len) = (p.tracks.len(), p.len());
        let path = p.tracks[0].blocks.first().and_then(|b| b.source.info.path.clone()).unwrap_or_default();
        d.step += 1;
        match d.step {
            1 => {
                d.log.push(format!("ok   opened {} ({len} frames) in {} ms", doc.name, d.started.elapsed().as_millis()));
                d.len0 = len;
                d.pressed = Some(Instant::now());
                if let Some(doc) = &mut self.doc {
                    doc.wave.playhead = 0;
                }
                self.insert_file(path, None);
            }
            2 | 3 => self.insert_file(path, None),
            4 => {
                d.check(n == 4 && len == d.len0, format!("3 more tracks added in {} ms", d.pressed.map_or(0, |t| t.elapsed().as_millis())));
                d.from = doc.wave.playhead;
                key(raw, Key::Space, Modifiers::NONE);
                d.pressed = Some(Instant::now());
            }
            5 => {
                let waited = d.pressed.map_or(Duration::ZERO, |t| t.elapsed());
                if self.player.pos() == d.from && waited < Duration::from_secs(5) {
                    d.step -= 1; // poll again next frame
                    return false;
                }
                d.check(self.player.is_playing() && self.player.pos() > d.from, format!("Space plays the 4-track mix: sound moved after {} ms", waited.as_millis()));
                d.until = Some(Instant::now() + Duration::from_secs(1));
            }
            6 => key(raw, Key::Space, Modifiers::NONE),
            7 => {
                d.check(!self.player.is_playing(), "Space pauses".into());
                if let Some(doc) = &mut self.doc {
                    doc.wave.sel.clear();
                    doc.export.name = "drive mix".into();
                    doc.export.format = "wav";
                    doc.export.picked = true;
                    let target = doc.export.folder.join("drive mix.wav");
                    doc.export.confirmed.insert((target, false));
                }
                key(raw, Key::S, Modifiers::CTRL);
                d.pressed = Some(Instant::now());
            }
            8 => {
                let saved = self.status.as_ref().is_some_and(|(s, _)| s.starts_with("Saved to") && s.ends_with("drive mix.wav"));
                d.check(saved, format!("Ctrl+S saved the mix as WAV in {} ms", d.pressed.map_or(0, |t| t.elapsed().as_millis())));
                return true;
            }
            _ => {}
        }
        false
    }

}

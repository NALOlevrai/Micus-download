//! Every GUI state rendered offscreen (wgpu, no window) to `%TEMP%micus-shots<state>.png`, at
//! 1280 x 760 like the mockup PNGs in `mockup/png/`. `outils/dev-shots.sh` runs it. It needs a GPU
//! adapter (wgpu opens none in a window: a headless device), so a plain `cargo test` skips it.

use super::{fixtures, Setup, T};
use crate::core::{
    effects,
    link,
        model::Source,
    tools::{self, Tool},
    Error,
};
use crate::gui::{
    bubble, find, link_win::LinkWin, settings_win::{SettingsWin, Tab}, theme::BLOCK_STRIP_H, tracks, wave::{self, View}, App, Dialog, Doc, TaskKind, Then,
};
use eframe::egui::{self, pos2};
use egui_kittest::kittest::Queryable;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

pub const STATES: &[&str] = &["songs", "search", "blank", "empty-song", "strip-closed", "missing", "folded", "rename", "songs-menu", "instr-piano", "instr-piano-scale", "instr-pad", "instr-pad-none", "instr-pad-playing", "instr-pad-arp", "instr-pad-held", "instr-pad-locked", "instr-pad-soft", "instr-pad-swing", "instr-pad-presets", "instr-mouse", "instr-mouse-strum", "instr-mouse-melody", "instr-mouse-both", "instr-mouse-pin", "instr-take", "instr-recording", "instr-voice", "instr-voice-take", "instr-voice-live", "instr-presets", "instr-list", "instr-instruments", "instr-raw", "instr-guitar", "instr-save", "instr-folded", "sample-panel", "zoomed-out", "editor", "multitrack", "timeline-notes", "bubble-notes", "bubble-sound", "block-fx", "block-volume", "block-fades", "zone", "bubble", "bubble-rename", "panel-voice", "panel-voice-robot", "panel-voice-list", "panel-voice-keyboard", "panel-audio-mouse", "panel-track-fx", "panel-block-fx", "panel-notes-fx", "panel-notes-fx-open", "multitrack-menu", "multitrack-drag", "multitrack-drag-new", "multitrack-tall", "multitrack-mono", "split", "export-menu", "save-replace", "task", "drop-preview", "error", "settings-shortcuts", "settings-audio", "settings-keys", "sounds-nokey", "sounds", "silences", "clicks", "effect-dialog", "link-reading", "link-ready", "link-picked", "link-downloading", "link-error", "tools-prompt", "settings-tools", "about", "music", "menu-timeline", "menu-ruler", "menu-gear", "menu-cleanup"];

/// Selects the block of the selected track that holds `frame` (the Voice block the mockups show selected).
fn select_block_at(d: &mut Doc, frame: u64) {
    let track = d.wave.track;
    let span = d.ed.project().tracks.iter().find(|t| t.id == track).and_then(|t| t.blocks.iter().find(|b| (b.offset..b.end()).contains(&frame)).map(|b| b.offset..b.end()));
    span.into_iter().for_each(|r| d.wave.select(r));
}

impl App {
    pub(super) fn setup_shot(&mut self, state: String) {
        // Folded by itself in a narrow window: the pictures of the sound panel open it, as a click on its icon does.
        self.instr.panel_asked = state.starts_with("panel-") || ["instr-list", "instr-presets", "instr-instruments", "instr-raw", "instr-save", "instr-pad-swing", "instr-pad-presets"].contains(&state.as_str());
        match state.as_str() {
            "songs" | "blank" | "missing" | "folded" | "rename" | "songs-menu" => self.setup_songs(&state),
            // The online sounds: no key yet, then a search's results (the first one listened to, from 40 %).
            "sounds-nokey" => {
                self.setup_songs("songs-closed");
                self.show_songs();
            }
            "sounds" => {
                self.setup_songs("songs-closed");
                self.settings.freesound_key = "key".into();
                self.set_results(fixtures::sound_hits());
                self.show_songs();
            }
            // A new song: 0 tracks, only "+ Track", the strip open under it.
            "empty-song" => self.setup_songs("blank"),
            "search" => {
                self.setup_songs("songs");
                self.search.text = "re".into();
            }
            // The strip shut like a shutter, a track selected.
            "strip-closed" => {
                self.setup_songs("instr-piano");
                self.settings.strip_open = false;
            }
            // The keyboard on the Pentatonic scale: no black keys.
            "instr-piano-scale" => {
                self.setup_songs("instr-piano");
                self.edit_key(true, (3, 0));
            }
            // The gamepad: at rest, with no pad, and played (both sticks, sharp and the locks on, RT, X; B left on; soft), Swing, the presets of X.
            "instr-pad" | "instr-pad-none" | "instr-pad-playing" | "instr-pad-arp" | "instr-pad-held" | "instr-pad-locked" | "instr-pad-soft" | "instr-pad-swing" | "instr-pad-presets" => {
                self.setup_songs("instr-piano");
                self.instr.input = 2;
                self.instr.inputs[2].fake_pad((state != "instr-pad-none").then(Default::default), true);
                let mut style = crate::core::instrument::pad::ArpStyle::default();
                if state == "instr-pad-swing" {
                    style.pick(6);
                }
                self.edit_arp(true, style);
            }
            // The mouse: at rest, a strum under way, the melody, a pin.
            "instr-mouse" | "instr-mouse-strum" | "instr-mouse-melody" | "instr-mouse-both" | "instr-mouse-pin" => {
                self.setup_songs("instr-piano");
                self.instr.input = 3;
            }
            // A track playing a sample: waveform with its markers, root key, loop on.
            "sample-panel" => {
                use crate::core::instrument::{params::index, sample::{pcm_of, SampleRef, Samples}};
                self.setup_songs("instr-piano");
                let x: Vec<f32> = (0..96_000).map(|i| { let t = i as f32 / 48_000.0; ((t * 196.0 * std::f32::consts::TAU).sin() + 0.4 * (t * 392.0 * std::f32::consts::TAU).sin()) * (-t * 1.4).exp() * 0.8 }).collect();
                let r = SampleRef { path: "low note.wav".into(), rate: 48_000, channels: 1, start: 0, end: 96_000 };
                let id = Samples::global().put(&r, pcm_of(&[&x], 48_000));
                self.edit_instrument(true, |i| {
                    i.sound.pick_sample(id);
                    i.sound.set(index("root"), 55.0);
                    i.sound.set(index("loop"), 1.0);
                    i.sound.set(index("sstart"), 0.12);
                    i.sound.set(index("send"), 0.78);
                });
            }
            s if s.starts_with("instr-") => {
                self.setup_songs(&state);
                if matches!(state.as_str(), "instr-presets" | "instr-list") {
                    // Three of the user's own sounds, as in the mockup, and the list open over the panel.
                    let sound = self.instr.lib.find("Soft piano").map(|p| p.sound).unwrap_or_default();
                    let _ = std::fs::remove_dir_all(self.instr.dir.join("mine")); // the last run's
                    self.instr.rescan();
                    for name in ["My bell", "Dark room", "Slam keys"] {
                        let _ = crate::core::instrument::preset::save_mine(&self.instr.dir, &self.instr.lib, name, &sound);
                        self.instr.rescan();
                    }
                    self.instr.list = Some(crate::gui::instruments::ListState::default());
                }
                if matches!(state.as_str(), "instr-instruments" | "instr-raw") {
                    // The raw Classical guitar: the list open on it with two families unfolded, or closed.
                    self.pick_instrument(25);
                    self.instr.list = (state == "instr-instruments").then(|| crate::gui::instruments::ListState { fresh: true, open: vec!["Organ", "Guitar"], ..Default::default() });
                }
                if state == "instr-save" {
                    self.instr.save = Some(crate::gui::instruments::Save { text: "Soft piano 2".into(), fresh: true });
                }
                self.settings.sound_panel_folded = matches!(state.as_str(), "instr-folded" | "instr-voice");
                if state == "instr-recording" || state == "instr-voice" {
                    // Take 2 being played: it started at 1:28 and is 40 s long so far.
                    self.shot_note_take(88 * 48_000, 40 * 48_000, state.starts_with("instr-voice"));
                }
                if state.starts_with("instr-voice") {
                    // The microphone is the chosen input and hears a sung phrase.
                    self.instr.input = 1;
                    self.instr.inputs[1].fake_source(fixtures::sung_signal());
                    // The hum-to-notes shots are on Notes; "instr-voice-live" is the Voice side (the live waveform).
                    if state != "instr-voice-live" {
                        self.settings.voice_notes = true;
                        self.instr.inputs[1].set_feel(crate::gui::inputs::Feel { notes: true, tune: 75, gate: 0.0, monitor: true });
                    }
                }
            }
            "error" => self.open_now(fixtures::broken_file()),
            "link-reading" | "link-ready" | "link-picked" | "link-downloading" | "link-error" => {
                let info = link::LinkInfo {
                    url: "https://www.youtube.com/watch?v=8fQ2xk7LmPq".into(),
                    title: "Rain on a tin roof, one hour of field recording".into(),
                    uploader: "Quiet Places Audio".into(),
                    duration: Some(3734.0),
                    ..Default::default()
                };
                self.link = Some(LinkWin::shot("https://www.youtube.com/watch?v=8fQ2xk7LmPq", (state != "link-reading").then_some(info), &state[5..]));
            }
            "about" => self.dialog = Some(Dialog::About { notices: true }),
            "tools-prompt" => self.dialog = Some(Dialog::Tools { missing: tools::TOOLS.to_vec(), then: Then::Nothing }),
            "settings-tools" => {
                let dir = tools::tools_dir();
                let rows = vec![(Tool::Ffmpeg, Some(dir.join("ffmpeg.exe")), Some("7.1".into())), (Tool::YtDlp, Some(dir.join("yt-dlp.exe")), Some("2026.11.21".into()))];
                self.settings_win = Some(SettingsWin::new(Tab::Tools, &self.settings).with_tool_rows(rows));
            }
            "music" | "menu-timeline" | "menu-ruler" | "menu-gear" | "menu-cleanup" | "multitrack" | "timeline-notes" | "bubble-notes" | "bubble-sound" | "block-fx" | "block-volume" | "block-fades" | "zone" | "bubble" | "bubble-rename" | "panel-voice" | "panel-voice-robot" | "panel-voice-list" | "panel-voice-keyboard" | "panel-audio-mouse" | "panel-track-fx" | "panel-block-fx" | "panel-notes-fx" | "panel-notes-fx-open" | "multitrack-menu" | "multitrack-drag" | "multitrack-drag-new" | "multitrack-tall" | "multitrack-mono" | "split" | "zoomed-out" => {
                let mut p = if state == "music" { fixtures::music_project() } else { fixtures::multitrack_project() };
                if state.ends_with("-notes") || state == "bubble-sound" {
                    // A track of notes, its second block made sound.
                    let (sound, sec) = (p.tracks[1].instrument.sound, p.sample_rate as u64);
                    let tune = |n: u64| (0..n).map(|i| crate::core::instrument::Note { start: i * sec / 2, len: sec * 2 / 5, key: 60 + [0, 4, 7, 12, 11, 7, 5, 2][i as usize % 8], velocity: 100, bend: Default::default() }).collect::<Vec<_>>();
                    p.tracks[1].blocks = [0, 34 * sec].map(|at| crate::core::instrument::render::test_block(p.sample_rate, p.channels, at, 32 * sec, tune(64), sound)).to_vec();
                    p.tracks[1].name = "Keys".into();
                    p = crate::core::edit::to_sound(&p, &[(1, 1)]).expect("notes").project;
                }
                let fx = matches!(state.as_str(), "block-fx" | "bubble" | "bubble-rename");
                if fx {
                    // Voice's first block with every clean-up, a filter, an echo and a fade in: "fx" after its name, the echo's tail paler after a dashed line.
                    let fade = crate::core::effects::chain::MixStep { value: 48_000, on: true };
                    p = crate::core::edit::set_fx(&p, &[(1, 0)], |f| {
                        f.chain.add_clicks([(9000, 9010)]);
                        f.chain.set("denoise", vec![60.0]);
                        f.chain.set("filter", vec![3000.0]);
                        f.chain.set("echo", vec![70.0]);
                        f.chain.set("mono", vec![]);
                        f.mix.fade_in = Some(fade);
                    })
                    .expect("effects to add")
                    .project;
                    crate::core::instrument::render::refresh(&mut p, &Default::default()).expect("render");
                }
                if state == "block-volume" {
                    // Voice's first block lowered by 12 dB with the volume line: the wave is smaller, the line is below 0 dB.
                    p = crate::core::edit::set_fx(&p, &[(1, 0)], |f| crate::core::effects::chain::set_value(f, "amplify", 0, -12.0, 48_000)).expect("volume to set").project;
                }
                if state == "block-fades" {
                    // Voice's first block with a 6 s fade in and out: a slope and a handle at each end of its volume line.
                    let fade = crate::core::effects::chain::MixStep { value: 6 * 48_000, on: true };
                    p = crate::core::edit::set_fx(&p, &[(1, 0)], |f| {
                        f.mix.fade_in = Some(fade);
                        f.mix.fade_out = Some(fade);
                    })
                    .expect("fades to set")
                    .project;
                }
                if state == "split" {
                    // C in the middle of the first block of Voice: two touching blocks.
                    let b = &p.tracks[1].blocks[0];
                    p = crate::core::edit::split_at(&p, &[1], b.offset + b.len / 2).expect("a block to cut").project;
                }
                if state == "multitrack-mono" {
                    // Voice: Convert to mono on that track alone (the project stays stereo). Take 2: a mono file
                    // as a stereo project holds it (both channels equal).
                    let len = p.tracks[1].len();
                    p = crate::core::effects::apply(p, 1, crate::core::effects::find("mono").unwrap(), &[], 0..len, &Default::default()).expect("convert to mono").project;
                    for b in &mut p.tracks[2].blocks {
                        let l = b.source.data[0].clone();
                        b.source = Arc::new(Source::new(b.source.rate, vec![l.clone(), l], b.source.info.clone()));
                    }
                }
                if state.starts_with("panel-voice") {
                    // Voice is a voice track; the microphone is on Voice (the VOICE section is pinned), or the keyboard is chosen (it is not there).
                    p.tracks[1].voice = Some(crate::core::effects::VoiceSet::of(if state == "panel-voice-robot" { 3 } else { 0 }, 100.0));
                    self.settings.strip_open = true;
                    if state != "panel-voice-keyboard" {
                        self.instr.input = 1;
                        self.instr.inputs[1].fake_source(fixtures::sung_signal());
                    }
                }
                if state == "panel-audio-mouse" {
                    // A track of audio alone, the mouse plays its sound: the effects, then the sound's knobs.
                    p = crate::core::edit::set_fx(&p, &[(1, 0)], |f| f.chain.set("reverb", vec![30.0])).expect("an effect to add").project;
                    self.settings.strip_open = true;
                    self.instr.input = 3;
                }
                if matches!(state.as_str(), "panel-track-fx" | "panel-block-fx" | "panel-notes-fx" | "panel-notes-fx-open") {
                    let notes = state.starts_with("panel-notes-fx");
                    let set = |c: &mut crate::core::effects::chain::Chain, n: usize| [("eq", vec![4.0, -3.0, 6.0]), ("compressor", vec![50.0]), ("pump", vec![60.0, 120.0]), ("echo", vec![35.0])].into_iter().take(n).for_each(|(k, v)| c.set(k, v));
                    if state == "panel-block-fx" {
                        p = crate::core::edit::set_fx(&p, &[(1, 0)], |f| set(&mut f.chain, 4)).expect("effects to add").project;
                    } else {
                        set(&mut p.tracks[1].fx, if notes { 3 } else { 4 });
                    }
                    if notes {
                        let n = crate::core::instrument::Note { start: 0, len: 48_000, key: 60, velocity: 100, bend: Default::default() };
                        p.tracks[1].blocks = vec![crate::core::instrument::render::test_block(p.sample_rate, p.channels, 0, 96_000, vec![n], Default::default())];
                    }
                    self.instr.fx_open = state == "panel-notes-fx-open";
                }
                let rate = p.sample_rate as f64;
                let mut d = Doc::new(p, "podcast_mix".into(), None, None);
                d.export.name = "podcast_mix".into();
                d.export.format = "wav";
                d.wave.track = d.ed.project().tracks[1].id;
                d.wave.view = if fx { View { start: 60.0 * rate, fpp: rate / 12.0 } } else { View { start: 0.0, fpp: rate / 4.2 } }; // the mockup's 4.2 px per second
                if state != "panel-track-fx" {
                    select_block_at(&mut d, if state == "bubble-notes" { 0 } else { (41.2 * rate) as u64 });
                }
                d.wave.playhead = (41.2 * rate) as u64;
                if state.starts_with("bubble") {
                    // The right-click bubble of Voice's first block.
                    let (id, offset) = (d.ed.project().tracks[1].id, d.ed.project().tracks[1].blocks[(state == "bubble-sound") as usize].offset);
                    d.wave.bubble = Some(bubble::Bubble::new(d.ed.project(), id, offset).renaming(state == "bubble-rename"));
                }
                if state == "multitrack-mono" {
                    // Music (real stereo) keeps its L and R lanes, the two mono tracks show one.
                    let ids: Vec<u64> = d.ed.project().tracks.iter().map(|t| t.id).collect();
                    d.wave.heights.extend(ids[..3].iter().map(|&id| (id, 150.0)));
                }
                if state == "music" {
                    // The whole phrase across the lanes.
                    d.wave.view = View { start: 0.0, fpp: rate * 16.5 / 740.0 };
                    d.wave.playhead = (5.3 * rate) as u64;
                    d.wave.sel.clear();
                }
                if state == "zone" {
                    // A loop zone over every lane, from 36 s to 60 s.
                    d.wave.sel.clear();
                    d.wave.zone = Some((36.0 * rate) as u64..(60.0 * rate) as u64);
                }
                if state == "zoomed-out" {
                    d.wave.view = View { start: 0.0, fpp: 1e9 }; // the layout clamps it to the furthest zoom-out
                }
                if state == "multitrack-tall" {
                    // Music tall enough for its L and R lanes, Take 2 at the smallest height.
                    let ids: Vec<u64> = d.ed.project().tracks.iter().map(|t| t.id).collect();
                    d.wave.heights.extend([(ids[0], 220.0), (ids[2], wave::MIN_TRACK_H)]);
                }
                self.doc = Some(d);
            }
            "clicks" => {
                let p = fixtures::vinyl_project();
                let rate = p.sample_rate as f64;
                let mut d = Doc::new(p, "vinyl_side_a.flac".into(), None, None);
                d.export.name = "vinyl_side_a_edit".into();
                d.wave.view = View { start: 62.0 * rate, fpp: 5.6 * rate / 1248.0 };
                d.wave.playhead = (63.538 * rate) as u64;
                d.find = Some(find::Find::new(find::Kind::Clicks, d.ed.project(), vec![(0, 0..d.len())]));
                self.doc = Some(d);
            }
            _ => {
                let silences = state == "silences";
                let p = if silences { fixtures::pauses_project() } else { fixtures::demo_project() };
                let rate = p.sample_rate as f64;
                let mut d = Doc::new(p, "interview_raw.wav".into(), None, None);
                select_block_at(&mut d, (41.2 * rate) as u64);
                d.wave.playhead = (41.2 * rate) as u64;
                d.export.format = "wav";
                match state.as_str() {
                    "export-menu" => d.export.menu_open = true,
                    "save-replace" => {
                        // SAVE was clicked onto an existing file (it is never written here).
                        d.export.name = "interview_edit".into();
                        d.export.armed = Some((d.export.target(), false));
                    }
                    "task" => {
                        // Dev only: a real task that holds still so the strip can be captured.
                        let _ = d.ed.run("Normalize", |_, ctl| {
                            ctl.set_progress(0.46);
                            while !ctl.is_cancelled() {
                                std::thread::sleep(Duration::from_millis(10));
                            }
                            Err(Error::Cancelled)
                        });
                        d.task = Some((TaskKind::Edit, Instant::now() - Duration::from_secs(34)));
                    }
                    "silences" => {
                        d.wave.sel.clear();
                        d.wave.playhead = (19.41 * rate) as u64;
                        let mut f = find::Find::new(find::Kind::Silences, d.ed.project(), vec![(0, 0..d.len())]);
                        f.update(&self.settings, d.ed.project().sample_rate);
                        f.toggle(2);
                        d.find = Some(f);
                    }
                    "effect-dialog" => {
                        let e = effects::find("denoise").unwrap();
                        self.dialog = Some(Dialog::Effect { effect: e, values: self.settings.effect_values(e) });
                    }
                    "settings-shortcuts" => self.settings_win = Some(SettingsWin::new(Tab::Shortcuts, &self.settings)),
                    "settings-keys" => {
                        self.settings.freesound_key = "k7Qm2xV9aT4rLw8Zs1PdY6uNc3HbEo5JfG0iX".into();
                        self.settings_win = Some(SettingsWin::new(Tab::Keys, &self.settings));
                    }
                    "settings-audio" => self.settings_win = Some(SettingsWin::new(Tab::Audio, &self.settings)),
                    _ => {}
                }
                self.doc = Some(d);
            }
        }
    }

}

impl App {
    /// The songs mockups: the panel with six songs, a project of three tracks; the Voice block at 93 s is missing in
    /// "missing", "blank" has no sound yet, "rename" types in a row and has a right-click menu open on another.
    fn setup_songs(&mut self, state: &str) {
        let root = self.songs_root.clone().expect("a songs folder");
        let missing = state == "missing";
        let blank = state == "blank";
        let open = if blank { "14 Dec 15h20" } else if missing { "Boss theme" } else { "Night drive" };
        let mut d = if blank {
            self.blank_doc(open)
        } else {
            let sound = self.instr.lib.find(if state == "instr-guitar" { "Classical guitar" } else { "Soft piano" }).map(|p| p.sound);
            let mut p = if missing {
                fixtures::songs_project_missing()
            } else if state.starts_with("instr-voice") {
                fixtures::instrument_voice(sound.unwrap_or_default(), state == "instr-voice")
            } else if matches!(state, "instr-take" | "instr-recording" | "instr-guitar") {
                fixtures::instrument_takes(sound.unwrap_or_default(), state == "instr-recording")
            } else if state.starts_with("instr-") {
                fixtures::instrument_project(sound)
            } else {
                fixtures::songs_project()
            };
            if state == "instr-guitar"
                && let Some(t) = p.tracks.last_mut()
            {
                t.instrument.preset = "Classical guitar".into();
            }
            let mut d = Doc::new(p, open.into(), None, None);
            d.export.name = open.into();
            d.export.format = "wav";
            let at = if state.starts_with("instr-voice") { d.ed.project().tracks.iter().position(|t| t.blocks.iter().any(|b| b.source.notes.is_some())).unwrap_or(0) } else if state.starts_with("instr-") { d.ed.project().tracks.len() - 1 } else { 1 };
            d.wave.track = d.ed.project().tracks[at].id;
            d.wave.view = View { start: 0.0, fpp: 48_000.0 / 4.2 };
            d.wave.playhead = 62 * 48_000;
            d
        };
        d.export.folder = root.clone();
        self.doc = Some(d);
        self.session = Some(root.join(open));
        self.songs = fixtures::songs_list(&root, blank);
        self.songs_pinned = true;
        self.settings.songs_folded = state == "folded";
    }
}

/// The pointer a state needs held somewhere (a drag, a menu, a file over the window); `frame` is how
/// many frames have run.
fn input(t: &mut T, state: &str, frame: u32) {
    let ev = |t: &mut T, e: egui::Event| t.h.input_mut().events.push(e);
    match state {
        "drop-preview" => {
            // A file held over the waveform at 2/3 of its width: the playhead shows the insert point.
            t.h.input_mut().hovered_files.push(egui::HoveredFile::default());
            ev(t, egui::Event::PointerMoved(pos2(850.0, 380.0)));
        }
        "multitrack-drag" | "multitrack-drag-new" => {
            // The Voice block at 1:49 held by its strip over Take 2, past that track's last block.
            let d = t.doc();
            let p = d.ed.project();
            let x_of = |secs: f64| d.wave.area.left() + tracks::HEADER_W + (secs * p.sample_rate as f64 / d.wave.view.fpp) as f32;
            let from = pos2(x_of(116.0), d.wave.lane_top(p, 1) + BLOCK_STRIP_H / 2.0);
            // "-new": under the last track (the faint lane outline of the new track).
            let to = pos2(x_of(156.0), d.wave.lane_top(p, if state == "multitrack-drag-new" { p.tracks.len() } else { 2 }) + 40.0);
            let pos = from + (to - from) * ((frame.saturating_sub(10)) as f32 / 3.0).min(1.0);
            if frame >= 10 {
                ev(t, egui::Event::PointerMoved(pos));
            }
            if frame == 10 {
                ev(t, egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
            }
        }
        "instr-mouse-strum" | "instr-mouse-melody" | "instr-mouse-both" | "instr-mouse-pin" if frame > 20 => {
            use crate::core::instrument::mouse::{PIN, SING, STRUM};
            let r = t.a().instr.pad_rects.iter().find(|r| r.0 == "strings").expect("the strings").1;
            // Up and down over the middle strings; or the melody, with a pin before it.
            let (dx, y, buttons) = match (state, frame) {
                (_, ..24) => (0.0, 0.0, 0),
                ("instr-mouse-strum", f) => (120.0 * (f as f32 * 0.35).sin(), 0.0, STRUM),
                ("instr-mouse-both", f) => (120.0 * (f as f32 * 0.35).sin(), -30.0, SING | STRUM),
                ("instr-mouse-pin", 24..30) => (-90.0, -20.0, PIN),
                ("instr-mouse-pin", 30..36) => (-90.0, -20.0, 0),
                _ => (62f32.min(r.width() * 0.2), -30.0, SING),
            };
            let pos = r.center() + egui::vec2(dx, y);
            ev(t, egui::Event::PointerMoved(pos));
            t.app().instr.inputs[3].fake_mouse(Some((pos, buttons)));
        }
        "instr-pad-playing" | "instr-pad-held" | "instr-pad-locked" | "instr-pad-soft" if frame == 15 => {
            use crate::core::instrument::pad::{Pad, L3, LB, R3, RB};
            let buttons = match state { "instr-pad-held" => L3, "instr-pad-locked" => L3 | R3, "instr-pad-soft" => RB, _ => LB | L3 | R3 };
            t.app().instr.inputs[2].fake_pad(Some(Pad { buttons, ..Pad::default() }), true);
        }
        // Both sticks pushed; then no thumb on the locked ones.
        "instr-pad-locked" | "instr-pad-soft" if frame == 25 || frame == 40 && state == "instr-pad-locked" => {
            use crate::core::instrument::pad::Pad;
            let (left, right) = if frame == 25 { ((-0.7, -0.7), (0.7, -0.7)) } else { Default::default() };
            t.app().instr.inputs[2].fake_pad(Some(Pad { left, right, ..Pad::default() }), true);
        }
        "instr-pad-presets" if frame == 40 => {
            let at = crate::gui::sound_panel::ctl(&t.a().ctx, "arp-preset").expect("the preset's button").center();
            t.click(at.x, at.y);
        }
        // The cascade alone: X on, a chord held.
        "instr-pad-arp" | "instr-pad-swing" | "instr-pad-presets" if frame == 25 => {
            use crate::core::instrument::pad::{Pad, X};
            t.app().instr.inputs[2].fake_pad(Some(Pad { left: (-0.7, -0.7), buttons: X, ..Pad::default() }), true);
        }
        // In a short window the section is at the end of the panel.
        "instr-pad-arp" | "instr-voice-take" | "instr-voice-live" if frame == 35 && t.a().ctx.content_rect().height() < 500.0 => {
            let at = t.a().instr.panel.center_top();
            t.wheel(at.x, at.y + 60.0, -200.0, Default::default());
        }
        "instr-pad-playing" if frame == 25 => {
            use crate::core::instrument::pad::{Pad, X};
            t.app().instr.inputs[2].fake_pad(Some(Pad { left: (-0.7, -0.7), right: (0.7, -0.7), lt: 0.0, rt: 0.67, buttons: X }), true);
        }
        // The chord let go, its lock holds it. A and B on (tapped at 40, no finger on them at 42), the drop, the cross, LT.
        "instr-pad-held" if matches!(frame, 25 | 40 | 42) => {
            use crate::core::instrument::pad::{Pad, A, B, LEFT, Y};
            let left = if frame == 25 { (-0.7, -0.7) } else { (0.0, 0.0) };
            t.app().instr.inputs[2].fake_pad(Some(Pad { left, right: (0.7, -0.7), lt: if frame == 25 { 0.0 } else { 0.5 }, buttons: match frame { 25 => 0, 40 => A | B | Y | LEFT, _ => Y | LEFT }, ..Pad::default() }), true);
        }
        "instr-piano" | "instr-piano-scale" if frame == 10 => {
            // D and G held down (physical keys, as the piano reads them).
            for key in [egui::Key::D, egui::Key::G] {
                ev(t, egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: Default::default() });
            }
        }
        "instr-presets" if frame == 12 || frame == 13 => {
            // A right-click on a Mine sound.
            let pos = crate::gui::sound_panel::ctl(&t.a().ctx, "sound:Slam keys").expect("a Mine sound").center();
            ev(t, egui::Event::PointerMoved(pos));
            ev(t, egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed: frame == 12, modifiers: Default::default() });
        }
        "missing" => {
            // A right-click on the missing take opens its menu (Locate file… / Remove block).
            let d = t.doc();
            let p = d.ed.project();
            let x = d.wave.area.left() + tracks::HEADER_W + (120.0 * p.sample_rate as f64 / d.wave.view.fpp) as f32;
            let pos = pos2(x, d.wave.lane_top(p, 1) + 50.0);
            if frame == 10 || frame == 11 {
                ev(t, egui::Event::PointerMoved(pos));
                ev(t, egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed: frame == 10, modifiers: Default::default() });
            }
        }
        "songs-menu" => {
            // A right-click on a song row opens its menu.
            let pos = pos2(120.0, 197.0);
            if frame == 10 || frame == 11 {
                ev(t, egui::Event::PointerMoved(pos));
                ev(t, egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed: frame == 10, modifiers: Default::default() });
            }
        }
        "rename" => {
            // The name of the second song being typed (double-click or Rename in the menu).
            if frame == 10 {
                let dir = t.a().songs_root.clone().unwrap().join("Boss theme");
                t.app().rename = Some(crate::gui::songs_panel::Rename { dir, text: "Boss theme".into(), fresh: true });
            }
        }
        "multitrack-menu" => {
            // A right-click on the Voice header opens its menu, as in the mockup.
            let pos = pos2(133.0, 237.0);
            if frame == 10 || frame == 11 {
                ev(t, egui::Event::PointerMoved(pos));
                ev(t, egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed: frame == 10, modifiers: Default::default() });
            }
        }
        "menu-timeline" | "menu-ruler" | "menu-gear" | "menu-cleanup" if matches!(frame, 10 | 11 | 16 | 17) => {
            let first = frame < 12;
            let d = t.doc();
            let (area, lane) = (d.wave.area, d.wave.lane_top(d.ed.project(), 1));
            let x = area.left() + tracks::HEADER_W + 200.0;
            // The clean-up rows open with a second click, on the block's menu.
            let (pos, button) = match (state, first) {
                ("menu-timeline", true) => (pos2(x, area.bottom() - 10.0), egui::PointerButton::Secondary),
                ("menu-ruler", true) => (pos2(x, d.wave.lane_top(d.ed.project(), 0) - 10.0), egui::PointerButton::Secondary),
                ("menu-gear", true) => (t.h.get_by_label("Settings and help").rect().center(), egui::PointerButton::Primary),
                ("menu-cleanup", true) => (pos2(x, lane + 40.0), egui::PointerButton::Secondary),
                ("menu-cleanup", false) => match bubble::ctl(&t.a().ctx, "act:cleanup") {
                    Some(r) => (r.center(), egui::PointerButton::Primary),
                    None => return,
                },
                _ => return,
            };
            ev(t, egui::Event::PointerMoved(pos));
            ev(t, egui::Event::PointerButton { pos, button, pressed: frame.is_multiple_of(2), modifiers: Default::default() });
        }
        "panel-voice-list" if frame == 10 || frame == 11 => {
            if let Some(pos) = crate::gui::sound_panel::ctl(&t.a().ctx, "voice-style").map(|r| r.center()) {
                ev(t, egui::Event::PointerMoved(pos));
                ev(t, egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: frame == 10, modifiers: Default::default() });
            }
        }
        _ => {}
    }
}

fn ready(t: &mut T, state: &str, frame: u32) -> bool {
    match state {
        "error" => t.a().dialog.is_some(),
        "sounds" => {
            // Only the rows in sight ask for their preview.
            let rows = &t.a().sfx.rows;
            let loaded = !rows.is_empty() && rows.iter().all(|r| t.a().sfx.settled(r.0));
            if loaded && t.a().sfx.is_playing().is_none() {
                let id = rows[1.min(rows.len() - 1)].0;
                t.app().sfx_play(crate::gui::sfx::Heard::Sound(id), Some(0.4));
            }
            loaded && t.a().sfx.is_playing().is_some()
        }
        "multitrack-menu" | "multitrack-drag" | "multitrack-drag-new" => frame > 14,
        s if s.starts_with("menu-") => frame > 22,
        "missing" => frame > 14,
        "rename" | "songs-menu" => frame > 16,
        "sample-panel" | "zoomed-out" | "instr-piano" | "instr-piano-scale" | "instr-take" | "instr-recording" | "instr-presets" | "instr-list" | "instr-instruments" | "instr-raw" | "instr-guitar" | "strip-closed" | "empty-song" => frame > 18,
        "instr-pad" | "instr-pad-none" | "instr-pad-playing" | "instr-pad-arp" | "instr-pad-held" | "instr-pad-locked" | "instr-pad-soft" | "instr-pad-swing" | "instr-pad-presets" | "instr-mouse" | "instr-mouse-strum" | "instr-mouse-melody" | "instr-mouse-both" | "instr-mouse-pin" => frame > 60,
        s if s.starts_with("panel-") => frame > 60,
        // The lane shows 6 s of the phrase.
        "instr-voice" | "instr-voice-take" | "instr-voice-live" => frame > 18 && t.a().instr.inputs[1].lane_len() >= 600,
        // The click pass has finished and one click is left unselected, as in the mockup.
        "clicks" => {
            let Some(f) = t.app().doc.as_mut().and_then(|d| d.find.as_mut()) else { return false };
            if f.task.is_none() && f.on.iter().all(|on| *on) {
                f.toggle(3); // the faint fourth click stays unselected
            }
            f.task.is_none() && f.on.iter().any(|on| !on)
        }
        _ => t.a().opening.is_none(),
    }
}

/// Renders one state to `out`.
fn shoot(state: &str, out: &std::path::Path) -> Result<(), String> {
    let mut t = T::new(Setup { name: "shots", wgpu: true, panel: matches!(state, "menu-gear" | "search" | "empty-song" | "songs" | "blank" | "missing" | "rename" | "songs-menu" | "sounds" | "sounds-nokey") || state.starts_with("instr-"), strip: state.starts_with("instr-") || state == "empty-song", ..Default::default() });
    t.app().setup_shot(state.to_string());
    // What is open about a track goes when the song changes: it opens once the song is there.
    let open = (t.app().instr.list.take(), t.app().instr.save.take());
    t.frames(2);
    (t.app().instr.list, t.app().instr.save) = open;
    let (mut stable, mut frame) = (0, 0);
    while stable < 3 {
        if frame > 3000 {
            return Err(format!("{state}: not ready after 3000 frames (lane {})", t.a().instr.inputs[1].lane_len()));
        }
        input(&mut t, state, frame);
        t.frame();
        frame += 1;
        stable = if ready(&mut t, state, frame) { stable + 1 } else { 0 };
        std::thread::sleep(Duration::from_millis(2));
    }
    let img = t.h.render()?;
    let file = std::fs::File::create(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), img.width(), img.height());
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(|e| e.to_string())?;
    w.write_image_data(img.as_raw()).map_err(|e| e.to_string())?;
    w.finish().map_err(|e| e.to_string())
}

/// `cargo test shots -- --ignored --nocapture` (`outils/dev-shots.sh`); `MICUS_SHOT=<state>,<state>` renders those alone,
/// `MICUS_SHOT_SIZE=760x440` at another size into a folder of that name.
#[test]
#[ignore = "needs a GPU adapter: outils/dev-shots.sh"]
fn shots() {
    let dir = std::env::temp_dir().join("micus-shots").join(std::env::var("MICUS_SHOT_SIZE").unwrap_or_default());
    std::fs::create_dir_all(&dir).unwrap();
    let only = std::env::var("MICUS_SHOT").ok();
    let mut failed = Vec::new();
    for state in STATES.iter().filter(|s| only.as_deref().is_none_or(|o| o.split(',').any(|o| o == **s))) {
        let out = dir.join(format!("{state}.png"));
        match shoot(state, &out) {
            Ok(()) => println!("ok {state}"),
            Err(e) => {
                println!("FAILED {state}: {e}");
                failed.push(*state);
            }
        }
    }
    println!("{}", dir.display());
    assert!(failed.is_empty(), "failed: {failed:?}");
}

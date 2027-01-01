//! Recording notes: R (or the record button) with an instrument track selected records what the input
//! plays as a take of notes, instead of the microphone. Same flow as an audio take: the song plays under
//! it, Stop ends it, one block goes on the track as one undo step. The notes are written to a recovery
//! file while they are played (`core::instrument::take`), so a crash keeps them.
//! With the microphone on Voice (not Notes) the same flow records the real voice: no notes, an audio block with Denoise on.

use super::{
    bar, inputs, instruments,
    theme::*,
    App, TaskKind, STATUS_BAR_H, TOOLBAR_H,
};
use crate::core::{
    edit,
    err, log, record,
    instrument::{
        render,
        take::{self, NoteTake},
        NoteEvent,
    },
    model::{Project, Source, Track},
};
use eframe::egui::{self, vec2, Panel, RichText, Sense};
use std::{sync::Arc, time::{Duration, Instant}};

use super::player::PlayState;

/// How often the take is rendered on while it is recorded.
const AHEAD_EVERY: Duration = Duration::from_secs(3);

/// A take of notes being played.
pub struct NoteRec {
    pub take: NoteTake,
    /// The instrument track's name, for the bars.
    name: String,
    started: Instant,
    /// The song (project) rate.
    rate: u32,
    /// The other tracks play while it records: the song position then comes from the player.
    overdub: bool,
    /// How far the player is behind the clock since the take began, in frames (see `follow_player`).
    behind: Option<i64>,
    /// A sung take: the take of the voice's own audio (the take's readings come from the same samples).
    audio: Option<record::Take>,
    /// The part of it already rendered, and when that was last seen to.
    pub ahead: (render::Ahead, Instant),
    /// GUI tests: the song position, instead of the clocks.
    #[cfg(test)]
    pub clock: Option<u64>,
}

impl NoteRec {
    pub fn at(&self) -> u64 {
        self.take.at
    }

    /// Where the song would be had it started with the take.
    fn clock_pos(&self) -> u64 {
        self.at() + (self.started.elapsed().as_secs_f64() * self.rate as f64) as u64
    }
}

/// "take N": one more than the highest taken number in this song.
fn take_name(p: &Project) -> String {
    let n = p.sources().iter().filter_map(|s| s.info.name.strip_prefix("take ")?.parse::<u32>().ok()).max().unwrap_or(0);
    format!("take {}", n + 1)
}

impl App {
    pub(super) fn recording(&self) -> bool {
        self.note_rec.is_some()
    }

    /// The take being recorded comes from the microphone: it keeps the scale, the octave and the Tune it began with.
    pub(super) fn recording_voice(&self) -> bool {
        self.note_rec.as_ref().is_some_and(|r| r.audio.is_some())
    }

    /// Seconds of the take so far, when notes are being recorded.
    pub(super) fn note_secs(&self) -> Option<f64> {
        let r = self.note_rec.as_ref()?;
        Some(self.note_pos().saturating_sub(r.at()) as f64 / r.rate as f64)
    }

    /// Where the song is now, in project frames: the player's position while it plays under the take, else the clock since the take began.
    pub(super) fn note_pos(&self) -> u64 {
        let Some(r) = &self.note_rec else { return 0 };
        #[cfg(test)]
        if let Some(c) = r.clock {
            return c;
        }
        r.clock_pos().saturating_sub_signed(r.behind.unwrap_or(0))
    }

    /// Once a frame while a take records. The player's position moves by whole callbacks (10 ms): notes stamped with it would not
    /// keep their rhythm. So they are stamped with the clock, set back by the least the player was seen behind it.
    fn follow_player(&mut self) {
        // At the end of the song it waits for the echoes to ring out: the clock goes on alone.
        let (playing, pos) = (self.player.is_playing() && self.player.pos() < self.player.bounds().0, self.player.pos());
        let Some(r) = self.note_rec.as_mut().filter(|r| r.overdub && playing) else { return };
        let behind = r.clock_pos() as i64 - pos as i64;
        // Far more than a callback: the sound stopped for a while (another output device).
        if r.behind.is_none_or(|b| behind < b || behind > b + r.rate as i64 / 20) {
            r.behind = Some(behind);
        }
    }

    /// Now and then while notes are recorded: what is played is rendered as it goes, a stop has little left to wait for.
    fn render_ahead(&mut self) {
        let (now, Some(p)) = (self.note_pos(), self.doc.as_ref().map(|d| d.ed.project())) else { return };
        let Some(r) = self.note_rec.as_mut().filter(|r| r.ahead.1.elapsed() >= AHEAD_EVERY) else { return };
        r.ahead.1 = Instant::now();
        if let (Some(t), Some(played)) = (p.track_index(r.take.track), r.take.all_so_far(now)) {
            r.ahead.0.follow(p.tracks[t].instrument.sound, p.channels, played, r.rate, now.saturating_sub(r.at()));
        }
    }

    /// Where a key struck now belongs in the song: the player hears the live sound a little late, so it was struck that much earlier.
    fn struck_at(&self) -> u64 {
        let rate = self.note_rec.as_ref().map_or(0, |r| r.rate);
        take::shifted(self.note_pos(), (self.live.latency().as_secs_f64() * rate as f64) as u64)
    }

    /// A note from the input: it sounds, and goes into the take when one is recording on the selected track.
    pub(super) fn send_note(&mut self, e: NoteEvent) {
        if matches!(e, NoteEvent::NoteOn { .. }) {
            self.first_track();
        }
        // No track selected: the keys light up but nothing plays.
        if self.selected_track().is_some() {
            self.live.send(e);
        }
        self.record_note(e, self.struck_at(), Instant::now());
    }

    /// Notes an input played by itself since the last frame, each at its own time (one look at the clock: a chord stays together).
    pub(super) fn record_played(&mut self, played: Vec<(Instant, NoteEvent)>) {
        // These went to a synth that was not there yet when they are the first of the song: said again.
        if played.iter().any(|(_, e)| matches!(e, NoteEvent::NoteOn { .. })) && self.first_track() {
            played.iter().for_each(|(_, e)| self.live.send(*e));
        }
        let (now, pos, rate) = (Instant::now(), self.struck_at(), self.note_rec.as_ref().map_or(0, |r| r.rate));
        for (at, e) in played {
            self.record_note(e, pos.saturating_sub((now.saturating_duration_since(at).as_secs_f64() * rate as f64) as u64), at);
        }
    }

    /// A note that sounded at `pos` in the song: it goes into the take when one is recording on the selected track.
    fn record_note(&mut self, e: NoteEvent, pos: u64, at: Instant) {
        // A take that starts while a voice is sung starts as loud as it is.
        match e {
            NoteEvent::Expression(_) => self.instr.swell[0] = e,
            NoteEvent::Brightness(_) => self.instr.swell[1] = e,
            _ => {}
        }
        if self.note_rec.is_none() {
            self.hear(e, at);
        }
        let on_take = self.note_rec.as_ref().is_some_and(|r| self.selected_track().is_some_and(|(_, t)| t.id == r.take.track));
        if let Some(r) = self.note_rec.as_mut().filter(|_| on_take) {
            r.take.event(e, pos);
        }
    }

    pub(super) fn start_note_recording(&mut self) {
        self.sfx.stop();
        if !self.ensure_track() {
            return;
        }
        // The microphone listens only once the track is there (a new track just made).
        let input = self.instr.input;
        self.sync_input(true);
        if self.instr.input != input {
            return; // no microphone: the message says so, a take of the keyboard is not what was asked
        }
        let at = self.here();
        let Some((_, t)) = self.selected_track() else { return };
        let (track, name) = (t.id, format!("{} · {}", t.name, self.instr.title(&t.instrument)));
        let Some(d) = self.doc.as_ref().filter(|d| !d.temp) else { return };
        let (rate, len) = (d.ed.project().sample_rate, d.len());
        if d.ed.is_locked() || self.busy() {
            return self.set_status("Wait for the current task to finish.");
        }
        let sung = self.instr.on == Some(self.instr.input) && self.instr.inputs[self.instr.input].hears().is_some();
        let (take, audio) = match if sung { self.begin_voice_take(track, at, rate, self.settings.voice_notes) } else { NoteTake::begin(&self.rec_dir(), track, at, rate).map(|t| (t, None)) } {
            Ok(t) => t,
            Err(e) => return self.error("Can't record", &e),
        };
        if self.player.is_playing() {
            self.player.pause();
        }
        // What plays is on screen.
        if !std::mem::replace(&mut self.settings.strip_open, true) {
            self.save_settings();
        }
        // The other tracks play from the playhead while the notes are played (as under an audio take).
        let overdub = at < len
            && match self.player.start(PlayState { pos: at, to: len, looping: None, playing: true }) {
                Ok(()) => true,
                Err(e) => {
                    log::line(&format!("playback during the take: {e}"));
                    false
                }
            };
        if let Some(d) = &mut self.doc {
            d.wave.sel.clear();
            d.wave.free = false;
            (d.wave.playhead, d.play_origin) = (at, at);
            d.wave.open_for_take(rate, at);
        }
        self.note_rec = Some(NoteRec { take, name, started: Instant::now(), rate, overdub, behind: None, audio, ahead: (Default::default(), Instant::now()), #[cfg(test)] clock: None });
        if self.instr.swell != instruments::NO_SWELL {
            self.instr.swell.into_iter().for_each(|e| self.record_note(e, at, Instant::now()));
        }
        // The mouse's melody sounds since before: it is in the take from its start.
        self.instr.inputs[self.instr.input].held().into_iter().for_each(|e| self.record_note(e, at, Instant::now()));
    }

    /// A sung take: the voice's audio goes to its own take file; in Notes the readings go to the notes' recovery file,
    /// in Voice (`notes` false) the audio is the take and there are no readings.
    fn begin_voice_take(&mut self, track: u64, at: u64, rate: u32, notes: bool) -> crate::core::Result<(NoteTake, Option<record::Take>)> {
        let dir = self.rec_dir();
        let audio = record::Take::begin(&dir, self.settings.record_rate, 1, at, false)?;
        let ctx = self.ctx.clone();
        let env = inputs::Env { ctx: &ctx, device: self.settings.input_device.as_deref() };
        let Some(ear) = self.instr.inputs[self.instr.input].hears() else { return err("This input can't hear.") };
        let started = (if notes { NoteTake::begin_voice(&dir, track, at, rate, ear.setup(), audio.id) } else { NoteTake::begin(&dir, track, at, rate) }).and_then(|t| match ear.begin_take(&audio, &env) {
            Ok(()) => Ok(t),
            Err(e) => {
                t.discard();
                err(e)
            }
        });
        match started {
            Ok(t) => Ok((t, Some(audio))),
            Err(e) => {
                audio.discard();
                Err(e)
            }
        }
    }

    /// What a Voice take has written so far (its waveform) and its rate.
    pub(super) fn sung_live(&mut self) -> Option<(Arc<record::Live>, u32)> {
        let rate = self.note_rec.as_ref().filter(|r| !r.take.is_voice())?.audio.as_ref()?.rate;
        Some((self.instr.inputs[self.instr.input].hears()?.live()?, rate))
    }

    /// While a voice take records: the readings go into the take as they come.
    pub(super) fn pump_voice(&mut self) {
        self.follow_player();
        self.render_ahead();
        if self.note_rec.as_ref().is_none_or(|r| r.audio.is_none()) {
            return;
        }
        let (frames, lost) = self.instr.inputs[self.instr.input].hears().map(|h| (h.take_frames(), h.lost())).unwrap_or_default();
        if let Some(r) = &mut self.note_rec {
            frames.into_iter().for_each(|f| r.take.frame(f));
        }
        if lost {
            // First: what `stop_note_recording` finds (a full disk) says more and takes its place.
            self.set_status("The microphone stopped.");
            self.stop_note_recording();
        }
    }

    pub(super) fn stop_note_recording(&mut self) {
        let end = self.struck_at();
        let Some(mut r) = self.note_rec.take() else { return };
        // Read before the pause: pausing makes the player's stamp unknown.
        let heard = r.overdub.then(|| self.player.heard()).flatten();
        if r.overdub {
            self.player.pause();
        }
        let (mut sung, mut failed) = (None, false);
        if let Some(audio) = r.audio.take() {
            let ctx = self.ctx.clone();
            let env = inputs::Env { ctx: &ctx, device: self.settings.input_device.as_deref() };
            let ended = self.instr.inputs[self.instr.input].hears().map(|h| h.end_take(&env));
            if let Some(e) = &ended {
                e.frames.iter().for_each(|f| r.take.frame(*f));
            }
            if let Some(e) = ended.as_ref().and_then(|e| e.error.as_ref()) {
                log::line(&format!("recording voice: {e}"));
                self.set_status(format!("The voice recording stopped: {e}"));
                failed = true;
            }
            sung = Some((audio, ended.and_then(|e| e.captured)));
        }
        // Voice (no notes): the audio is the take.
        let voice_audio = sung.is_some() && !r.take.is_voice();
        let empty = if voice_audio { sung.as_ref().is_none_or(|(a, _)| a.frames() == 0) } else { r.take.is_empty() };
        if empty {
            let (sung_notes, voice) = (r.take.is_voice(), voice_audio);
            r.take.discard();
            if let Some((a, _)) = sung {
                a.discard();
            }
            if failed {
                return; // the disk error stays on screen
            }
            return self.set_status(if voice { "Nothing was recorded." } else if sung_notes { "No notes were sung." } else { "No notes were played." });
        }
        let mut fin = r.take.finish(end);
        fin.ahead = r.ahead.0;
        if let Some((mut audio, captured)) = sung {
            // The same shift as an audio take: the voice was heard late by the song's own latency.
            if let Some(d) = self.doc.as_ref().filter(|_| r.overdub && audio.frames() > 0) {
                let (at, skip, ms) = record::line_up(audio.at, d.ed.project().sample_rate, heard, captured, self.settings.record_offset_ms, audio.rate);
                log::line(&format!("recording voice: take shifted {ms:+.1} ms"));
                if voice_audio
                    && let Err(e) = audio.place(at, skip)
                {
                    log::line(&format!("recording voice: {e}"));
                }
                fin.place(at, skip, audio.rate);
            }
            // Notes keep no sung audio: only Voice does.
            if voice_audio {
                fin.audio = Some(audio);
            } else {
                audio.discard();
            }
        }
        // The latency set the take a little earlier: the playhead is at its start, to go to its end with it.
        if let Some(d) = &mut self.doc {
            (d.wave.playhead, d.play_origin) = (fin.at, fin.at);
        }
        self.note_takes.push(fin);
    }

    /// Adds the oldest finished take once nothing else runs, as one undo step on its track.
    pub(super) fn add_note_takes(&mut self) {
        if self.recording() || self.opening.is_some() || self.note_takes.is_empty() {
            return;
        }
        let Some(d) = self.doc.as_ref().filter(|d| !d.temp && !d.ed.is_locked()) else { return };
        let take = self.note_takes.remove(0);
        let (t, name) = (take.clone(), take_name(d.ed.project()));
        self.run_task("Adding the recording", TaskKind::Notes(take), move |mut p, ctl| {
            // Its track was not saved yet when Micus crashed: a new one in its place.
            let i = p.track_index(t.track).unwrap_or_else(|| {
                let name = edit::free_name(&p, "Track");
                p.tracks.push(Track { id: t.track, ..Track::new(name, Vec::new()) });
                p.tracks.len() - 1
            });
            // A voice take (no notes): the audio itself, with Denoise on.
            if t.voice.is_none() && t.notes.is_empty() && let Some(a) = t.audio.filter(|a| a.frames() > 0) {
                return edit::add_voice_take(&p, i, a.at, a.load(ctl)?, &name, ctl).map(Some);
            }
            edit::add_note_take(&p, i, t.at, t.len, t.id, t.notes, t.moves, t.voice, &t.ahead, &name, ctl).map(Some)
        });
    }

    /// Takes of notes a crash (or closing while recording) left in the session folder go in again,
    /// unless the restored song already has them.
    pub(super) fn recover_note_takes(&mut self) {
        let Some(dir) = &self.session else { return };
        for mut t in take::leftovers(dir) {
            // A sung take finds its audio among the recovered takes again.
            if let Some(i) = t.audio_id.and_then(|id| self.takes.iter().position(|a| a.id == id)) {
                t.audio = Some(self.takes.remove(i));
            }
            if t.notes.is_empty() || self.doc.as_ref().is_some_and(|d| d.ed.has_source(t.id)) {
                t.discard();
            } else {
                log::line(&format!("recording: recovering {} notes", t.notes.len()));
                self.note_takes.push(t);
                self.set_status("A recording that was cut short was recovered.");
            }
        }
    }

    /// Screenshots: a take of notes (sung when `voice`) started at project frame `at` and `len` frames long so far.
    #[cfg(test)]
    pub(super) fn shot_note_take(&mut self, at: u64, len: u64, voice: bool) {
        let Some((_, t)) = self.selected_track() else { return };
        let (track, name) = (t.id, t.name.clone());
        let dir = crate::core::sys::temp_dir();
        let begun = if voice { NoteTake::begin_voice(&dir, track, at, 48_000, crate::core::instrument::sung::VoiceSrc { frames: Vec::new(), tune: 75, octave: 0, opts: Default::default(), scale: 0 }, 0) } else { NoteTake::begin(&dir, track, at, 48_000) };
        let Ok(mut take) = begun else { return };
        for (secs, hold, key) in [(0.5, 2.0, 64u8), (3.0, 1.0, 67), (5.0, 0.6, 62), (6.0, 1.5, 64), (9.0, 0.5, 60), (10.0, 2.2, 67), (14.0, 1.0, 72), (16.0, 1.0, 65), (20.0, 2.5, 60), (24.0, 0.7, 62), (26.0, 1.8, 69), (30.0, 1.2, 64), (33.0, 0.9, 67), (38.5, 1.2, 62)] {
            take.event(NoteEvent::NoteOn { key, velocity: 100 }, at + (secs * 48_000.0) as u64);
            take.event(NoteEvent::NoteOff { key }, at + ((secs + hold) * 48_000.0) as u64);
        }
        let audio = if voice { record::Take::begin(&crate::core::sys::temp_dir(), 48_000, 1, at, false).ok() } else { None };
        self.note_rec = Some(NoteRec { take, name, started: Instant::now(), rate: 48_000, overdub: false, behind: None, audio, ahead: (Default::default(), Instant::now()), clock: Some(at + len) });
    }

    /// The toolbar while notes are recorded: what is recorded and where it goes.
    pub(super) fn note_recording_bar(&mut self, ui: &mut egui::Ui) {
        let Some(r) = &self.note_rec else { return };
        let from = match (&r.audio, r.take.is_voice()) {
            (Some(_), true) => "Notes from the microphone",
            (Some(_), false) => "Voice from the microphone",
            _ => match self.instr.inputs[self.instr.input].name() {
                inputs::GAMEPAD => "Notes from the gamepad",
                inputs::MOUSE => "Notes from the mouse",
                _ => "Notes from the keyboard",
            },
        };
        let name = r.name.clone();
        Panel::top("toolbar").exact_size(TOOLBAR_H + 1.0).frame(bar(PANEL, PAD as i8)).show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (dot, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 5.0, REC);
                ui.label(RichText::new("Recording").font(semibold(13.0)).color(REC));
                ui.add_space(14.0);
                ui.label(RichText::new(from).color(TEXT));
                ui.label(RichText::new(name).color(MUTED));
            });
        });
    }

    pub(super) fn note_status_bar(&mut self, ui: &mut egui::Ui) {
        let Some(rate) = self.note_rec.as_ref().map(|r| r.rate) else { return };
        Panel::bottom("status").exact_size(STATUS_BAR_H + 1.0).frame(bar(STATUS_BAR, PAD as i8)).show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(RichText::new(format!("{} kHz", rate as f64 / 1000.0)).size(12.0).color(TEXT_QUIET));
            });
        });
    }

    /// A block standing in for the take as it grows: its notes so far, drawn as dashes.
    pub(super) fn note_stand_in(&self, rate: u32, channels: u16) -> Option<(usize, u64, edit::Clip)> {
        let r = self.note_rec.as_ref()?;
        let d = self.doc.as_ref()?;
        let track = d.ed.project().track_index(r.take.track)?;
        let sound = d.ed.project().tracks[track].instrument.sound;
        let (at, pos) = (r.at(), self.note_pos());
        let len = pos.saturating_sub(at).max(1);
        let info = crate::core::model::SourceInfo { name: take_name(d.ed.project()), ..Default::default() };
        let src = Source::note(rate, channels, len, info, crate::core::instrument::NoteSrc { notes: r.take.so_far(pos), moves: Arc::default(), sound, voice: None, stand_in: false, frozen: None });
        Some((track, at, edit::Clip::from_source(Arc::new(src))))
    }
}


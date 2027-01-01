//! Sounds in the window: the state tracks share (the list of sounds, inputs), the notes played
//! from an input, the bottom strip (a shutter) with the input's view, and sound edits.
//! The sound panel itself is `sound_panel.rs`; the notes' own sound path is `live.rs`.

use super::{
    bar,
    inputs::{self, Feel, Input},
    live::Turn,
    theme::*,
    App, Doc,
};
use crate::core::{
    edit,
    effects::{rack, VoiceSet},
    instrument::{
        bank::Bank,
        preset::{self, Library},
        render,
        pad::{self, ArpStyle},
        sample::Samples,
        sung::VoiceOpts,
        Instrument, NoteEvent, Sound,
    },
    model::{Project, Track},
    log,
    settings::Settings,
};
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Key, Panel, Rect, Sense, Stroke, Ui};
use std::{path::PathBuf, time::{Duration, Instant}};

/// Height of the bottom strip's view, and of the handle row above it (all that shows while it is closed).
pub const STRIP_H: f32 = 176.0;
pub const HANDLE_H: f32 = 14.0;
/// The list of inputs: its width, and the space between two. In a middle narrower than `WIDE` it is their icons alone: the view gets the rest.
/// Two presses of X closer than this are one undo step.
const ARP_STEP: Duration = Duration::from_secs(1);
const LIST_W: f32 = 200.0;
const LIST_GAP: f32 = 4.0;
const WIDE: f32 = 900.0;

/// The list of sounds being shown: the search box, the Mine sound being renamed and the unfolded families of raw instruments.
#[derive(Default)]
pub struct ListState {
    /// Arrows pressed: lines to go down the list (up when negative).
    pub step: isize,
    pub rename: Option<Rename>,
    pub open: Vec<&'static str>,
    /// The sound that plays is brought in sight.
    pub fresh: bool,
}

pub struct Rename {
    pub old: String,
    pub text: String,
    pub fresh: bool,
}

/// The star was clicked: the name the sound will be saved under, typed in the top row.
pub struct Save {
    pub text: String,
    pub fresh: bool,
}

/// The loudness and the brightness as the sound has them.
pub const NO_SWELL: [NoteEvent; 2] = [NoteEvent::Expression(1.0), NoteEvent::Brightness(0.5)];

pub struct Instr {
    /// The loudness and brightness the input last sent.
    pub swell: [NoteEvent; 2],
    /// `sounds\` with `factory\` and `mine\` in it.
    pub dir: PathBuf,
    pub lib: Library,
    /// The list of sounds over the sound panel.
    pub list: Option<ListState>,
    /// Sounds tried in the list: their one undo step is open.
    pub trying: bool,
    pub save: Option<Save>,
    pub inputs: Vec<Box<dyn Input>>,
    /// The input shown in the strip.
    pub input: usize,
    /// The input that is listening right now (the chosen one while an instrument track is selected).
    pub on: Option<usize>,
    /// The selected instrument track and the song's folder last frame.
    active: Option<u64>,
    song: Option<PathBuf>,
    /// The next sound sent to the synth replaces the old one at once (another track).
    jump: bool,
    /// The last change the pad made to the cascade (X) or the key (D-pad), while its undo step is open.
    arp_step: Option<Instant>,
    /// The selected track's instrument last frame.
    played: Option<Instrument>,
    /// A file from Explorer is over the sound panel (last time it was dragged over the window).
    pub drop_on_panel: bool,
    /// Where the sound panel was drawn last frame (the nothing rectangle when there is none).
    pub panel: Rect,
    /// The waveform of the sample shown in the panel: its id and (min, max) per column.
    pub peaks: (u32, Vec<(f32, f32)>),
    /// The sound panel's Effects section: the block it keeps while the pointer is on it (track id, offset), and "+ Effect" open.
    pub fx_held: Option<(u64, u64)>,
    pub fx_adding: bool,
    /// The side of `Track | Block` it is on, the blocks that were selected last frame (a new selection goes to Block), and whether the line of a track that
    /// plays an instrument is open.
    pub fx_side: usize,
    /// The Tune being turned (the takes and the settings get it when it is let go).
    pub tuning: Option<u8>,
    /// The sound panel was opened by hand in a window too narrow for it.
    pub panel_asked: bool,
    pub fx_sel: Vec<(usize, usize)>,
    pub fx_open: bool,
    /// The pointer was on the panel last frame.
    pub fx_on_panel: bool,
    /// Where the rows of knobs end in the right panel, from the top of what scrolls: last frame's (see `sound_panel`).
    pub knob_rows: Vec<f32>,
    /// Where the input list's rows were drawn last frame (tests).
    #[cfg(test)]
    pub buttons: Vec<Rect>,
    /// Where the drawn pad's parts, or the mouse's strings, were last frame (tests).
    #[cfg(test)]
    pub pad_rects: Vec<(&'static str, Rect)>,
    /// Where the strip's handle was drawn last frame (tests).
    #[cfg(test)]
    pub handle: Rect,
}

impl Instr {
    /// `feel` (the voice view's knobs and choices) and `input` (a name) are the saved choices.
    pub fn new(dir: PathBuf, feel: Feel, input: Option<&str>) -> Self {
        preset::ensure_factory(&dir);
        let lib = preset::scan(&dir);
        let mut inputs = inputs::all();
        inputs.iter_mut().for_each(|i| i.set_feel(feel));
        let input = input.and_then(|n| inputs.iter().position(|i| i.name() == n)).unwrap_or(0);
        Instr { swell: NO_SWELL, dir, lib, list: None, trying: false, save: None, inputs, input, on: None, active: None, song: None, jump: true, arp_step: None, played: None, fx_held: None, fx_adding: false, fx_side: 0, tuning: None, panel_asked: false, fx_sel: Vec::new(), fx_open: false, fx_on_panel: false, drop_on_panel: false, panel: Rect::NOTHING, peaks: (0, Vec::new()), knob_rows: Vec::new(), #[cfg(test)] buttons: Vec::new(), #[cfg(test)] pad_rects: Vec::new(), #[cfg(test)] handle: Rect::NOTHING }
    }

    pub fn rescan(&mut self) {
        self.lib = preset::scan(&self.dir);
    }

    fn input(&mut self) -> &mut dyn Input {
        self.inputs[self.input].as_mut()
    }
}

/// The text of "name" without the folder path, for messages.
fn friendly(e: &crate::core::Error) -> String {
    super::friendly(e)
}

impl App {
    /// The selected track (none in a song without tracks).
    pub(super) fn selected_track(&self) -> Option<(usize, &Track)> {
        let p = self.doc.as_ref()?.ed.project();
        let i = self.doc.as_ref()?.wave.track_index(p);
        p.tracks.get(i).map(|t| (i, t))
    }

    /// Once a frame, before the shortcuts: keeps the live sound open and in step with the selected
    /// track, and turns the input's keys into notes.
    pub(super) fn instrument_frame(&mut self) {
        self.pump_voice();
        let open = self.input_plays();
        // In the key its takes are tuned to: the ear and the song share one scale.
        let key = self.song_key();
        let selected = self.selected_track().map(|(_, t)| (t.id, t.instrument.sound, VoiceSet { tonic: render::voice_key(t, Some(key)), ..t.voice.unwrap_or_else(VoiceSet::natural) }));
        self.live.tick(open && self.doc.as_ref().is_some_and(|d| !d.ed.project().tracks.is_empty()));
        let (id, before) = (selected.map(|s| s.0), self.instr.active);
        if id != before {
            // Another track (or none): the keys that were down stop sounding.
            for e in self.instr.input().release_all() {
                self.send_note(e);
            }
            self.instr.active = id;
            self.instr.jump = true;
        }
        if id != before || self.session != self.instr.song {
            self.instr.song.clone_from(&self.session);
            // A press that selects a track is a gesture of the tracks: only what is held in the panel was about the old one.
            (self.instr.fx_adding, self.instr.fx_side) = (false, 0);
            self.let_go(self.ctx.input(|i| i.pointer.press_origin()).is_some_and(|p| self.instr.panel.contains(p)));
        }
        // The ear hears the voice with the selected track's VOICE setting (a track with none yet gets Natural, as its first take will).
        self.live.set_voice(selected.map(|(_, sound, voice)| (voice, sound)));
        if let Some((_, sound, _)) = selected {
            // A sample is read in the background the first time a track plays it.
            if sound.sample() > 0 {
                Samples::global().want(sound.sample());
            }
            let now = self.selected_track().map(|(_, t)| t.instrument.clone());
            if now != self.instr.played {
                // Asked for before the synth is told, for it to wait.
                Bank::global().want(sound.instrument());
                let picked = now.as_ref().zip(self.instr.played.as_ref()).is_some_and(|(now, old)| now.picked_after(old));
                let by = if self.instr.jump { Turn::Track } else if picked { Turn::Pick } else { Turn::Knob };
                self.live.set_sound(sound, by);
                self.instr.played = now;
            }
            self.instr.jump = false;
            self.live.set_sound(sound, Turn::Track); // a stream that is new, or that was full
        }
        // As the take will be heard: through the track's volume, pan, mute, and the others' solo.
        if let Some(gains) = self.selected_track().map(|(i, _)| i).zip(self.doc.as_ref()).map(|(i, d)| d.ed.project().gains(i)) {
            self.live.set_gain(gains);
        }
        if let Some(fx) = self.selected_track().map(|(_, t)| rack::Plan::of(&t.fx)) {
            self.live.set_fx(fx);
        }
        let rate = self.doc.as_ref().map_or(0, |d| d.ed.project().sample_rate).max(1) as f64;
        if self.recording() {
            self.live.set_at(self.note_pos() as f64 / rate);
        } else if self.player.is_playing() {
            self.live.set_at(self.player.pos() as f64 / rate);
        }
        if self.live.take_fresh() {
            // A new synth (another output device) knows nothing of what a lock or a pin holds. What was played until now goes in the take first.
            let played = self.instr.input().played();
            self.record_played(played);
            let held = self.instr.input().held();
            self.instr.swell.into_iter().chain(held).for_each(|e| self.live.send(e));
        }
        let modal = self.dialog.is_some() || self.settings_win.is_some() || self.link.is_some();
        // A text field (rename, search, preset name) gets the keys as text. An input that plays with keys lets go of its
        // notes then; the microphone does not use keys and goes on listening.
        let typing = modal || self.ctx.egui_wants_keyboard_input();
        // The mouse is needed by a dialog: its notes end, the pinned one too.
        if typing && self.instr.inputs[self.instr.input].uses_keys() || modal && self.instr.inputs[self.instr.input].name() == inputs::MOUSE {
            for e in self.instr.input().release_all() {
                self.send_note(e);
            }
        }
        self.instr.input().set_voice(VoiceOpts::ON);
        // The song's cascade, key and tempo. What the input itself changed waits while a task has the song.
        if self.doc.as_ref().is_some_and(|d| !d.ed.is_locked()) {
            if let Some(style) = self.instr.input().arp_changed() {
                self.edit_arp(false, style);
                self.instr.arp_step = Some(Instant::now());
            }
            if let Some((key, octave)) = self.instr.input().scale_changed() {
                let slot = self.octave_slot();
                if std::mem::replace(slot, octave) != octave {
                    self.save_settings();
                }
                let now = self.song_key();
                if key != now.1 {
                    self.edit_key(false, (now.0, key));
                    self.instr.arp_step = Some(Instant::now());
                }
            }
            // Quick presses (X, the D-pad) are one undo step.
            if self.instr.arp_step.is_some_and(|t| t.elapsed() > ARP_STEP) {
                self.instr.arp_step = None;
                if let Some(d) = self.doc.as_mut() {
                    d.ed.end_tweak();
                }
            } else if self.instr.arp_step.is_some() {
                self.ctx.request_repaint_after(ARP_STEP);
            }
            if let Some(d) = self.doc.as_mut() {
                let style = d.ed.arp(ArpStyle::of(&self.settings));
                d.ed.key((self.settings.scale, self.settings.key));
                let tempo = d.ed.tempo(self.settings.tempo);
                self.instr.input().set_arp_style(style, tempo);
            }
            if let Some(sound) = self.selected_track().map(|(_, t)| t.instrument.sound) {
                self.instr.input().set_sound(&sound);
            }
        }
        let ((scale, key), octave) = (self.song_key(), *self.octave_slot());
        self.instr.input().set_scale(scale, key, octave);
        // A song with no track listens too: its first note makes one.
        let empty = self.doc.as_ref().is_some_and(|d| d.ed.project().tracks.is_empty());
        self.sync_input(open && (id.is_some() || empty));
        let ctx = self.ctx.clone();
        for e in self.instr.input().events(&ctx, open && !typing) {
            self.send_note(e);
        }
        let played = self.instr.input().played();
        self.record_played(played);
        // The gamepad's buttons do what the ones on screen do, and like them nothing under a dialog.
        let pressed = self.instr.input().presses();
        if pressed == 0 || modal {
            return;
        }
        if pressed & pad::MENU != 0 {
            self.queue.push(super::Action::Record);
        }
        if pressed & pad::VIEW != 0 {
            if self.player.is_playing() || self.recording() {
                self.queue.push(super::Action::PlayPause);
            } else if self.blocked(&super::Action::PlayPause).is_none() {
                self.play_block();
            }
        }
    }

    /// The one place that ends what is open about the selected track (the list of sounds, the star's name) and, with `held`,
    /// what the mouse holds: another track, another song or an undo took what they were about.
    pub(super) fn let_go(&mut self, held: bool) {
        (self.instr.list, self.instr.save, self.instr.tuning) = (None, None, None);
        if held && self.ctx.input(|i| i.pointer.any_down()) {
            // The button is up for every control, drag or press, until it is pressed again.
            self.ctx.stop_dragging();
            self.ctx.input_mut(|i| i.pointer = Default::default());
        }
    }

    /// Where the settings keep the chosen input's Octave.
    fn octave_slot(&mut self) -> &mut i32 {
        let s = &mut self.settings;
        match self.instr.inputs[self.instr.input].name() {
            inputs::GAMEPAD => &mut s.pad_octave,
            inputs::MOUSE => &mut s.mouse_octave,
            inputs::MIC => &mut s.voice_octave,
            _ => &mut s.octave,
        }
    }

    /// The scale and key of the song: every input plays in it.
    fn song_key(&self) -> (u8, u8) {
        self.doc.as_ref().and_then(|d| d.ed.project().key).unwrap_or((self.settings.scale, self.settings.key))
    }

    /// The tempo of the song.
    pub(super) fn song_tempo(&self) -> f32 {
        self.doc.as_ref().and_then(|d| d.ed.project().tempo).unwrap_or(self.settings.tempo)
    }

    /// The chosen input listens while the strip is open on a selected track (`wanted`) and not otherwise. One that
    /// can't (no microphone) or that fails later gives way to the keyboard, with a message. A take keeps its input until it ends.
    pub(super) fn sync_input(&mut self, wanted: bool) {
        if self.note_rec.is_some() && self.instr.on.is_some() {
            return;
        }
        let want = wanted.then_some(self.instr.input);
        let mut problem = self.instr.on.and_then(|i| self.instr.inputs[i].problem());
        if self.instr.on == want && problem.is_none() {
            return;
        }
        let ctx = self.ctx.clone();
        let device = self.settings.input_device.clone();
        let env = inputs::Env { ctx: &ctx, device: device.as_deref() };
        if let Some(i) = self.instr.on.take() {
            let _ = self.instr.inputs[i].activate(false, &env);
            // The voice leaves the wheel, loudness and filter where it stopped (often silent): put them back (and the gamepad's hold)
            // so the next input (the keyboard) is heard.
            let release = self.instr.inputs[i].release_all();
            for e in release.into_iter().chain([NoteEvent::Pitch(0.0), NoteEvent::Hold(false)]).chain(NO_SWELL) {
                self.send_note(e);
            }
        }
        let failed = self.instr.input;
        if problem.is_none() {
            problem = want.and_then(|i| self.instr.inputs[i].activate(true, &env).err());
        }
        match problem {
            None => self.instr.on = want,
            Some(msg) => {
                for e in self.instr.inputs[failed].release_all() {
                    self.send_note(e);
                }
                self.instr.input = 0;
                self.instr.on = wanted.then_some(0); // the choice in the settings stays: the microphone may be back next time
                self.set_status(msg);
            }
        }
    }

    /// The strip's input is `i`: kept in the settings.
    fn choose_input(&mut self, i: usize) {
        self.instr.input = i;
        self.settings.instrument_input = Some(self.instr.inputs[i].name().to_string());
        self.save_settings();
    }

    /// The sung takes selected on the selected track (source id) and the Tune of each.
    fn sung_takes(&self) -> Vec<(u64, u8)> {
        let sel = self.doc.as_ref().and_then(|d| d.wave.track_range());
        let (Some((_, track)), Some(sel)) = (self.selected_track(), sel) else { return Vec::new() };
        let under = track.blocks.iter().filter(|b| b.offset < sel.end && b.end() > sel.start);
        under.filter_map(|b| Some((b.dry().id, b.notes()?.voice.as_ref()?.tune))).collect()
    }

    /// The Tune the panel shows: the one being turned, the selected take's, else the next take's.
    pub(super) fn shown_tune(&self) -> u8 {
        let take = || self.sung_takes().first().map(|t| t.1).filter(|_| !self.recording());
        self.instr.tuning.or_else(take).unwrap_or(self.settings.tune)
    }

    /// Tune was let go or a choice of the microphone changed: kept in the settings, and the sung takes selected on this track
    /// are derived again when Tune is not what they were made with.
    /// `tuned`: it is Tune that was turned; the level marker must not change a selected old take.
    pub(super) fn feel_changed(&mut self, feel: Feel, tuned: bool) {
        let s = &mut self.settings;
        (s.voice_notes, s.tune, s.voice_gate, s.voice_monitor) = (feel.notes, feel.tune, feel.gate, feel.monitor);
        self.save_settings();
        if !tuned || self.recording() {
            return;
        }
        let tune = feel.tune;
        let Some((t, _)) = self.selected_track() else { return };
        let mut ids: Vec<u64> = self.sung_takes().into_iter().filter(|x| x.1 != tune).map(|x| x.0).collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            return;
        }
        if self.doc.as_ref().is_none_or(|d| d.ed.is_locked()) || self.busy() {
            return self.set_status("Wait for the current task to finish.");
        }
        self.run_task("Changing the voice", super::TaskKind::Edit, move |p, ctl| edit::set_feel(&p, t, &ids, tune, ctl).map(Some));
    }

    /// The selected input plays: the strip is open, or a take records from it (the strip may be shut).
    fn input_plays(&self) -> bool {
        self.settings.strip_open || self.note_rec.is_some()
    }

    /// The selected input is the microphone on Voice (not Notes).
    pub(super) fn on_voice(&mut self) -> bool {
        !self.settings.voice_notes && self.instr.input().hears().is_some()
    }

    /// True when the input plays this key press: the editor shortcuts do not see it.
    pub(super) fn piano_owns(&self, key: Key, mods: egui::Modifiers) -> bool {
        self.input_plays() && self.instr.inputs[self.instr.input].owns(key, mods)
    }

    /// "+ Track" in a blank song, or R with no track to record on: the song starts with one empty track, selected.
    pub(super) fn add_first_track(&mut self) {
        let Some(d) = &self.doc else { return };
        if d.ed.is_locked() || self.recording() {
            return self.set_status("Wait for the current task to finish.");
        }
        if d.temp {
            let project = Project { sample_rate: 48_000, channels: 2, tracks: Vec::new(), ..Default::default() };
            self.reap_save(true); // a write of the blank song must not land after the new one
            let Some(old) = self.doc.take() else { return };
            let mut d = Doc::new(project, old.name, self.settings.last_export_folder.as_deref(), self.session.clone());
            d.export = old.export;
            self.doc = Some(d);
            self.saved = None;
            self.save_failed = false;
            self.songs_dirty = true;
        }
        let Some(d) = &self.doc else { return };
        // An edit of the empty song: one undo step.
        let add = edit::add_track(d.ed.project(), 0);
        let id = add.project.tracks[0].id;
        self.apply(add);
        if let Some(d) = &mut self.doc {
            d.wave.track = id;
            self.player.set_project(Some(self.hush.heard(&d.ed)), &[]);
        }
    }

    /// A note played in a song with no track: the track is made as R makes it, and the synth is ready for this very note.
    /// True when it was made now.
    pub(super) fn first_track(&mut self) -> bool {
        let empty = self.doc.as_ref().is_some_and(|d| d.ed.project().tracks.is_empty() && !d.ed.is_locked());
        if !empty || self.recording() || self.dialog.is_some() || self.settings_win.is_some() || !self.ensure_track() {
            return false;
        }
        let Some((id, sound)) = self.selected_track().map(|(_, t)| (t.id, t.instrument.sound)) else { return false };
        // Not "another track" at the next frame: that would end the note.
        self.instr.active = Some(id);
        self.live.tick(true);
        self.live.set_sound(sound, Turn::Track);
        self.live.take_fresh();
        true
    }

    /// True when a track is selected: with none (a song with no track yet) a new one is made.
    pub(super) fn ensure_track(&mut self) -> bool {
        if self.selected_track().is_none() {
            self.add_first_track();
        }
        self.selected_track().is_some()
    }

    /// C: cuts the blocks under the playhead, on the tracks of the selected blocks, else on every track. One undo step.
    pub(super) fn split_here(&mut self) {
        let Some(d) = &self.doc else { return };
        let p = d.ed.project();
        let mut tracks: Vec<usize> = d.wave.sel.iter().filter_map(|s| p.track_index(s.0)).collect();
        if tracks.is_empty() {
            tracks = (0..p.tracks.len()).collect();
        }
        match edit::split_at(p, &tracks, self.here()) {
            Some(e) => self.apply(e),
            None => self.set_status("No block under the playhead to split."),
        }
    }

    /// Changes the selected instrument's preset name and sound. `finish`: one undo step now (a
    /// slider drag finishes when the mouse is released).
    pub(super) fn edit_instrument(&mut self, finish: bool, f: impl FnOnce(&mut Instrument)) {
        let Some(d) = self.doc.as_mut() else { return };
        let i = d.wave.track_index(d.ed.project());
        let set = |p: &mut Project| {
            if let Some(t) = p.tracks.get_mut(i) {
                f(&mut t.instrument);
            }
        };
        if d.ed.tweak(set).is_ok() && finish {
            d.ed.end_tweak();
        }
    }

    /// Changes how the cascade runs in this song; `finish` as in `edit_instrument`.
    pub(super) fn edit_arp(&mut self, finish: bool, style: ArpStyle) {
        let Some(d) = self.doc.as_mut() else { return };
        if d.ed.tweak(|p| p.arp = Some(style)).is_ok() && finish {
            d.ed.end_tweak();
        }
    }

    /// Changes the song's scale and key; `finish` as in `edit_instrument`.
    pub(super) fn edit_key(&mut self, finish: bool, key: (u8, u8)) {
        let Some(d) = self.doc.as_mut() else { return };
        if d.ed.tweak(|p| p.key = Some(key)).is_ok() && finish {
            d.ed.end_tweak();
        }
    }

    /// Changes the song's tempo (`None`: only `finish`, as in `edit_instrument`). A Pump is heard at it while the song plays.
    pub(super) fn edit_tempo(&mut self, finish: bool, bpm: Option<f32>) {
        let Some(d) = self.doc.as_mut() else { return };
        if bpm.is_some_and(|bpm| d.ed.tweak(|p| p.set_tempo(bpm)).is_err()) {
            return;
        }
        if finish {
            d.ed.end_tweak();
        }
        if d.ed.project().pump_tempo().is_some() && (finish || self.player.is_playing()) {
            self.player.set_project(Some(self.hush.heard(&d.ed)), &[]);
        }
    }

    /// Changes the selected track's voice setting (the sound panel's VOICE section); `finish` as in `edit_instrument`. The track's audio
    /// blocks render again in the background when the undo step ends.
    pub(super) fn edit_voice(&mut self, finish: bool, f: impl FnOnce(&mut VoiceSet)) {
        let Some(d) = self.doc.as_mut() else { return };
        let i = d.wave.track_index(d.ed.project());
        let set = |p: &mut Project| {
            // A track with no take yet starts from Natural, as its first take will.
            if let Some(t) = p.tracks.get_mut(i) {
                f(t.voice.get_or_insert_with(VoiceSet::natural));
            }
        };
        if d.ed.tweak(set).is_ok() && finish {
            d.ed.end_tweak();
        }
    }

    /// The bottom strip, a shutter: the handle row opens and closes it; open, it shows the input's own view
    /// (the piano) and plays the selected track's sound.
    pub(super) fn piano_strip(&mut self, ui: &mut Ui) {
        let open = self.settings.strip_open;
        let (mut notes, mut picked, mut toggle) = (Vec::new(), None, false);
        let (key, tempo) = (self.song_key(), self.song_tempo());
        let (sung, plays) = (self.recording_voice(), self.instr.inputs[self.instr.input].name());
        let chords = [inputs::GAMEPAD, inputs::MOUSE].contains(&plays);
        // The tempo serves the gamepad's cascade, and a Pump effect in the song.
        let pumps = self.doc.as_ref().is_some_and(|d| d.ed.project().pump_tempo().is_some());
        let mut song = inputs::Picked::default();
        let h = HANDLE_H + if open { STRIP_H } else { 0.0 };
        Panel::bottom("piano").exact_size(h + 1.0).frame(bar(HEADER_BG, 0)).show(ui, |ui| {
            let full = ui.max_rect();
            set_accent(ui, track(self.selected_track().and_then(|(_, t)| t.color)));
            ui.painter().hline(full.x_range(), full.top() + 0.5, Stroke::new(1.0, BORDER));
            let handle = Rect::from_min_size(pos2(full.left(), full.top() + 1.0), vec2(full.width(), HANDLE_H));
            #[cfg(test)]
            {
                self.instr.handle = handle;
            }
            let resp = ui.interact(handle, ui.make_persistent_id("strip-handle"), Sense::click());
            // A bare chevron: dim at rest, in the strip's colour when the pointer is on the handle.
            let (c, dy) = (handle.center(), if open { -2.0 } else { 2.0 });
            let stroke = Stroke::new(if resp.hovered() { 2.0 } else { 1.5 }, if resp.hovered() { accent(ui) } else { MUTED });
            let p = ui.painter();
            p.line_segment([c + vec2(-5.0, dy), c + vec2(0.0, -dy)], stroke);
            p.line_segment([c + vec2(0.0, -dy), c + vec2(5.0, dy)], stroke);
            if resp.on_hover_text(if open { "Close the strip" } else { "Open the strip" }).clicked() {
                toggle = true;
            }
            #[cfg(test)]
            self.instr.buttons.clear();
            if !open {
                return;
            }
            let rect = Rect::from_min_max(pos2(full.left(), handle.bottom()), full.max);
            // The inputs as a list: icon and word (its tip in a narrow window), the chosen one lit with a coloured icon.
            let recording = self.recording();
            let words = rect.width() >= WIDE;
            let side = if words { LIST_W } else { CONTROL_H + 2.0 * PAD };
            let n = self.instr.inputs.len() as f32;
            let top = rect.center().y - (n * (CONTROL_H + LIST_GAP) - LIST_GAP) / 2.0;
            let row_at = |i: usize| Rect::from_min_size(pos2(rect.left() + PAD, top + i as f32 * (CONTROL_H + LIST_GAP)), vec2(side - 2.0 * PAD, CONTROL_H));
            ui.painter().vline(rect.left() + side, rect.y_range(), Stroke::new(1.0, BORDER));
            for (i, input) in self.instr.inputs.iter().enumerate() {
                let r = row_at(i);
                #[cfg(test)]
                self.instr.buttons.push(r);
                let resp = ui.interact(r, ui.make_persistent_id(("input", i)), Sense::click());
                let on = i == self.instr.input;
                let (c, p, lit) = (pos2(r.left() + if words { 20.0 } else { CONTROL_H / 2.0 }, r.center().y), ui.painter(), accent(ui));
                p.rect_filled(r, CONTROL_RADIUS, if on { BUTTON } else if resp.hovered() { BUTTON.gamma_multiply(0.5) } else { HEADER_BG });
                let color = if on { lit } else { MUTED };
                input.icon(p, c, color);
                if words {
                    p.text(pos2(r.left() + 42.0, r.center().y), Align2::LEFT_CENTER, input.label(), FontId::proportional(13.0), if on { Color32::WHITE } else { TEXT_QUIET });
                }
                let resp = if words { resp } else { resp.on_hover_text(input.label()) };
                if resp.clicked() && !on && !recording {
                    picked = Some(i);
                }
            }
            let view = Rect::from_min_max(pos2(rect.left() + side + 1.0, rect.top()), rect.max);
            self.instr.inputs[self.instr.input].set_recording(recording);
            let input = &mut self.instr.inputs[self.instr.input];
            let column = input.has_column();
            notes.extend(input.view(ui, view));
            if column {
                let shows = inputs::Shows { octave: input.octave_now(), scale: key.0, key: key.1, keyed: chords, two: plays == inputs::MOUSE, tempo: (plays == inputs::GAMEPAD || pumps).then_some(tempo), locked: sung };
                song = inputs::song_block(ui, inputs::split(view).1, shows);
                if song.octave != 0 {
                    input.step_octave(song.octave);
                }
            }
            #[cfg(test)]
            {
                let at = |id| ui.ctx().read_response(ui.make_persistent_id(("pad", id))).map(|r| (id, r.rect));
                self.instr.pad_rects = ["chords", "a", "b", "x", "y", "melody", "strings", "lt", "rt", "lb", "rb", "up", "down", "left", "right", "view", "menu"].into_iter().filter_map(at).collect();
                let drawing = ui.ctx().data(|d| d.get_temp(ui.make_persistent_id("drawing")));
                self.instr.pad_rects.extend(drawing.map(|r| ("drawing", r)));
            }
        });
        if toggle && !self.recording() {
            notes.extend(self.instr.inputs[self.instr.input].release_all());
            self.settings.strip_open = !open;
            self.save_settings();
        }
        if let Some(i) = picked {
            notes.extend(self.instr.inputs[self.instr.input].release_all());
            self.choose_input(i);
        }
        if let Some(feel) = self.instr.inputs[self.instr.input].feel_changed() {
            self.feel_changed(feel, false);
        }
        let inputs::Picked { key, bpm, tempo_end: end, .. } = song;
        if let Some(key) = key {
            self.edit_key(true, key);
        }
        if bpm.is_some() || end {
            self.edit_tempo(end, bpm);
        }
        // The next new song starts from this one's cascade, key and tempo. Not at each column a drag goes through.
        let last = |s: &Settings| (ArpStyle::of(s), s.scale, s.key, s.tempo);
        let kept = last(&self.settings);
        let arp = self.doc.as_ref().and_then(|d| d.ed.project().arp);
        if let Some(s) = arp.filter(|_| !ui.input(|i| i.pointer.any_down())) {
            let ((scale, key), tempo) = (self.song_key(), self.song_tempo());
            if (ArpStyle { before: None, mine: s.mine.or(kept.0.mine), ..s }, scale, key, tempo) != kept {
                s.save(&mut self.settings);
                (self.settings.scale, self.settings.key, self.settings.tempo) = (scale, key, tempo);
                self.save_settings();
            }
        }
        for e in notes {
            self.send_note(e);
        }
    }

    /// Sends a Mine sound's files to the Recycle Bin.
    pub(super) fn delete_sound(&mut self, name: &str) {
        // The sound's own copy of its sample goes with it.
        for path in [preset::mine_path(&self.instr.dir, name), preset::mine_wav(&self.instr.dir, name)].into_iter().filter(|p| p.is_file()) {
            if let Err(e) = self.recycle(&path) {
                log::line(&format!("sounds: {}: {e}", path.display()));
                self.set_status(format!("Can't delete {name}: {e}"));
            }
        }
        self.instr.rescan();
    }

    /// True, and said, while a task has the song: its tracks can't follow a sound's new name then.
    fn song_locked(&mut self) -> bool {
        let locked = self.doc.as_ref().is_some_and(|d| d.ed.is_locked());
        if locked {
            self.set_status("Wait for the current task to finish.");
        }
        locked
    }

    /// Renames a Mine sound; the tracks that use it follow.
    pub(super) fn rename_sound(&mut self, old: &str, new: &str) {
        if self.song_locked() {
            return;
        }
        match preset::rename_mine(&self.instr.dir, &self.instr.lib, old, new) {
            Ok(new) => {
                if new != old {
                    let (o, n) = (old.to_string(), new);
                    if let Some(d) = self.doc.as_mut() {
                        let _ = d.ed.tweak(|p| {
                            for ins in p.tracks.iter_mut().map(|t| &mut t.instrument).filter(|i| i.preset == o) {
                                ins.preset = n.clone();
                            }
                        });
                        d.ed.end_tweak();
                    }
                }
            }
            Err(e) => self.set_status(friendly(&e)),
        }
        self.instr.rescan();
    }

    /// Saves the selected sound to Mine under `name`; the track then is that preset.
    pub(super) fn save_sound(&mut self, name: &str) {
        if self.song_locked() {
            return;
        }
        let Some(sound) = self.selected_track().map(|(_, t)| t.instrument.sound) else { return };
        match preset::save_mine(&self.instr.dir, &self.instr.lib, name, &sound) {
            Ok(name) => {
                self.instr.rescan();
                // The file keeps three decimals: the track takes them, so it is the preset exactly.
                let saved = self.instr.lib.find(&name).map(|p| p.sound).unwrap_or(sound);
                self.edit_instrument(true, |i| {
                    i.preset = name;
                    i.sound = saved;
                });
            }
            Err(e) => self.set_status(friendly(&e)),
        }
    }
}

/// The sound a list click gives.
pub fn preset_sound(lib: &Library, name: &str) -> Option<Sound> {
    lib.find(name).map(|p| p.sound)
}

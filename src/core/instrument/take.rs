//! A take of notes being played: note on/off events with their song position become `Note`s, and each
//! event is written at once to a recovery file in the session folder (`rec-<id>.notes`, one text line
//! per event), so a crash keeps what was played. `leftovers` finds the files a crash left behind.
//! A take with no notes leaves nothing.

use super::{pitch::Frame, render::Ahead, sung::{VoiceOpts, VoiceSrc}, Note, NoteEvent, MAX_EXPRESSION, MAX_LEVEL};
use crate::core::{log, model, record, Result};
use std::{
    cell::RefCell,
    fs::File,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

/// The notes of a take, and what moved while they were played.
pub type Played = (Vec<Note>, Vec<(u64, NoteEvent)>);

/// Notes made from events: a key that goes down starts one, its key up ends it.
#[derive(Default, Clone, Debug)]
pub struct Notes {
    /// (key, start, velocity) of the keys held now.
    held: Vec<(u8, u64, u8)>,
    done: Vec<Note>,
    /// Every other event a take keeps (`NoteSrc::moves`).
    moves: Vec<(u64, NoteEvent)>,
    hold: bool,
}

/// The velocity of a note that slid in from before the take, as the synth gives one it has lost.
const SLID_IN: u8 = 90;

impl Notes {
    /// `t`: frames since the take began. A key already down is ended first (the same key struck twice).
    pub fn event(&mut self, e: NoteEvent, t: u64) {
        match e {
            NoteEvent::NoteOn { key, velocity } => {
                self.end(key, t);
                self.held.push((key, t, velocity));
            }
            NoteEvent::NoteOff { key } => self.end(key, t),
            NoteEvent::Slide { from, to, .. } => {
                let held = self.held.iter().find(|h| h.0 == from).copied();
                self.end(to, t);
                // A bend told in this very frame goes with the note.
                for (_, m) in self.moves.iter_mut().rev().take_while(|m| m.0 >= t) {
                    if let NoteEvent::Bend { key, .. } = m
                        && *key == from
                    {
                        *key = to;
                    }
                }
                match held {
                    // It has only just begun: it begins on the other key.
                    Some((_, start, _)) if start >= t => {
                        self.held.iter_mut().filter(|h| h.0 == from).for_each(|h| h.0 = to);
                        // It came by a slide itself: that one goes straight here. How it was to begin goes with it.
                        for (_, m) in self.moves.iter_mut().rev().take_while(|m| m.0 >= t) {
                            if let NoteEvent::Slide { to: there, .. } | NoteEvent::Soft(there) | NoteEvent::Near(there, _) | NoteEvent::Level { key: there, .. } | NoteEvent::Ease { key: there, .. } = m
                                && *there == from
                            {
                                *there = to;
                            }
                        }
                    }
                    Some((_, _, velocity)) => {
                        self.end(from, t);
                        self.held.push((to, t, velocity));
                        self.moves.push((t, e));
                    }
                    None => self.held.push((to, t, SLID_IN)),
                }
            }
            NoteEvent::Expression(_) | NoteEvent::Brightness(_) | NoteEvent::Bend { .. } | NoteEvent::Soft(_) | NoteEvent::Near(..) | NoteEvent::Level { .. } | NoteEvent::Ease { .. } | NoteEvent::Cut(_) | NoteEvent::Fade { .. } | NoteEvent::Drop(_) | NoteEvent::Stop => self.moves.push((t, e)),
            // Told with every note: only a change counts.
            NoteEvent::Hold(on) if on != self.hold => {
                self.hold = on;
                self.moves.push((t, e));
            }
            NoteEvent::Hold(_) | NoteEvent::Pitch(_) => {}
        }
    }

    fn end(&mut self, key: u8, t: u64) {
        if let Some(i) = self.held.iter().position(|h| h.0 == key) {
            let (key, start, velocity) = self.held.remove(i);
            self.done.push(Note { start, len: t.saturating_sub(start).max(1), key, velocity, bend: Default::default() });
        }
    }

    /// Ends every held note at `t` and returns all notes in the order they started, and what moved.
    pub fn close(mut self, t: u64) -> Played {
        for key in self.held.iter().map(|h| h.0).collect::<Vec<_>>() {
            self.end(key, t);
        }
        self.done.sort_by_key(|n| (n.start, n.key));
        (self.done, self.moves)
    }

    /// The notes so far, held ones lasting until `t` (for drawing the take as it grows).
    pub fn so_far(&self, t: u64) -> Vec<Note> {
        let held = self.held.iter().map(|&(key, start, velocity)| Note { start, len: t.saturating_sub(start).max(1), key, velocity, bend: Default::default() });
        self.done.iter().copied().chain(held).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.done.is_empty() && self.held.is_empty()
    }
}

/// An event as a line of the recovery file; `None` for one a take does not keep.
pub fn line(t: u64, e: NoteEvent) -> Option<String> {
    Some(match e {
        NoteEvent::NoteOn { key, velocity } => format!("on {t} {key} {velocity}"),
        NoteEvent::NoteOff { key } => format!("off {t} {key}"),
        NoteEvent::Slide { from, to, ms } => format!("slide {t} {from} {to} {ms}"),
        NoteEvent::Expression(x) => format!("loud {t} {x}"),
        NoteEvent::Brightness(x) => format!("bright {t} {x}"),
        NoteEvent::Hold(on) => format!("hold {t} {}", on as u8),
        NoteEvent::Bend { key, cents } => format!("bend {t} {key} {cents}"),
        NoteEvent::Soft(key) => format!("soft {t} {key}"),
        NoteEvent::Near(key, 100) => format!("near {t} {key}"),
        NoteEvent::Near(key, loud) => format!("near {t} {key} {loud}"),
        NoteEvent::Level { key, by } => format!("level {t} {key} {by}"),
        NoteEvent::Ease { key, ms } => format!("ease {t} {key} {ms}"),
        NoteEvent::Cut(key) => format!("cut {t} {key}"),
        NoteEvent::Fade { key, ms } => format!("fade {t} {key} {ms}"),
        NoteEvent::Stop => format!("stop {t}"),
        NoteEvent::Drop(on) => format!("drop {t} {}", on as u8),
        NoteEvent::Pitch(_) => return None,
    })
}

/// The event of such a line, checked.
pub fn read(line: &str) -> Option<(u64, NoteEvent)> {
    let p: Vec<&str> = line.split(' ').collect();
    let key = |s: &str| s.parse().ok().filter(|k: &u8| *k <= 127);
    let value = |s: &str, max: f32| s.parse().ok().filter(|v: &f32| (0.0..=max).contains(v));
    let e = match p[..] {
        ["on", _, k, vel] => NoteEvent::NoteOn { key: key(k)?, velocity: vel.parse().ok().filter(|v| (1..=127).contains(v))? },
        ["off", _, k] => NoteEvent::NoteOff { key: key(k)? },
        ["slide", _, from, to, ms] => NoteEvent::Slide { from: key(from)?, to: key(to)?, ms: ms.parse().ok()? },
        ["loud", _, x] => NoteEvent::Expression(value(x, MAX_EXPRESSION)?),
        ["hold", _, on @ ("0" | "1")] => NoteEvent::Hold(on == "1"),
        ["bend", _, k, cents] => NoteEvent::Bend { key: key(k)?, cents: cents.parse().ok().filter(|c| (-2400..=2400).contains(c))? },
        ["soft", _, k] => NoteEvent::Soft(key(k)?),
        ["near", _, k] => NoteEvent::Near(key(k)?, 100),
        // Only up to v1.12.1: the arpeggio had a Volume, up to 150 %.
        ["near", _, k, loud] => NoteEvent::Near(key(k)?, loud.parse().ok().filter(|l| *l <= 150)?),
        ["level", _, k, by] => NoteEvent::Level { key: key(k)?, by: value(by, MAX_LEVEL)? },
        ["ease", _, k, ms] => NoteEvent::Ease { key: key(k)?, ms: ms.parse().ok()? },
        ["stop", _] => NoteEvent::Stop,
        ["cut", _, k] => NoteEvent::Cut(key(k)?),
        ["fade", _, k, ms] => NoteEvent::Fade { key: key(k)?, ms: ms.parse().ok()? },
        ["drop", _, on @ ("0" | "1")] => NoteEvent::Drop(on == "1"),
        ["bright", _, x] => NoteEvent::Brightness(value(x, 1.0)?),
        _ => return None,
    };
    Some((p[1].parse().ok()?, e))
}

/// Where a note struck at song position `heard` (frames, where the playing song was when the key went
/// down) belongs: the player hears the live sound `latency` frames late, so they struck it that much earlier.
pub fn shifted(heard: u64, latency: u64) -> u64 {
    heard.saturating_sub(latency)
}

/// What a sung take records instead of note events: the pitch readings (its notes are derived from them).
struct Sung {
    voice: VoiceSrc,
    /// The take of the voice's audio (`record::Take` id) that goes with it.
    audio: u64,
    /// The notes drawn while it records and how many readings they were made from: deriving a long take on every frame is slow.
    drawn: RefCell<(usize, Vec<Note>)>,
}

/// New readings (10 ms each) before the notes drawn are derived again.
const REDRAW: usize = 10;

pub struct NoteTake {
    pub id: u64,
    /// The instrument track it goes on.
    pub track: u64,
    /// Where it starts (project frames).
    pub at: u64,
    notes: Notes,
    sung: Option<Sung>,
    rate: u32,
    file: Option<BufWriter<File>>,
    path: PathBuf,
    /// Frames of the latest event (the take is at least this long), and its place among those of its frame.
    last: u64,
    order: (u8, u8),
    /// The last loudness and brightness kept (see `STILL`).
    swell: [f32; 2],
}

/// The loudness and the brightness are kept when they have moved by this much: an input tells them every 4 ms while they glide.
pub const STILL: f32 = 0.005;

fn path_of(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("rec-{id}.notes"))
}

impl NoteTake {
    /// Starts a take on `track` at project frame `at` (`rate` frames per second), with its file in `dir`.
    pub fn begin(dir: &Path, track: u64, at: u64, rate: u32) -> Result<NoteTake> {
        std::fs::create_dir_all(dir)?;
        let id = model::next_id();
        let path = path_of(dir, id);
        let mut file = BufWriter::new(File::create(&path)?);
        writeln!(file, "micus-notes 1 track {track} at {at} rate {rate}")?;
        file.flush()?;
        Ok(NoteTake { id, track, at, notes: Notes::default(), sung: None, rate, file: Some(file), path, last: 0, order: (0, 0), swell: [f32::NAN; 2] })
    }

    /// A take held in memory only, with no recovery file: a phrase that may be kept.
    pub fn memory(track: u64, at: u64, rate: u32) -> NoteTake {
        NoteTake { id: model::next_id(), track, at, rate, notes: Notes::default(), file: None, path: PathBuf::new(), last: 0, order: (0, 0), swell: [f32::NAN; 2], sung: None }
    }

    /// A sung take: its readings go to the file (header says Tune, octave, voice options, scale and the audio take that goes with it).
    /// `voice` is how the take is made: its `frames` are empty.
    pub fn begin_voice(dir: &Path, track: u64, at: u64, rate: u32, voice: VoiceSrc, audio: u64) -> Result<NoteTake> {
        let mut t = NoteTake::begin(dir, track, at, rate)?;
        if let Some(f) = &mut t.file {
            writeln!(f, "voice {} {} audio {audio} opts {} scale {}", voice.tune, voice.octave, voice.opts.bits(), voice.scale)?;
            f.flush()?;
        }
        t.sung = Some(Sung { voice, audio, drawn: RefCell::default() });
        Ok(t)
    }

    pub fn is_voice(&self) -> bool {
        self.sung.is_some()
    }

    /// The next 10 ms reading of the voice; on its way to disk before this returns.
    pub fn frame(&mut self, f: Frame) {
        let Some(s) = &mut self.sung else { return };
        s.voice.frames.push(f);
        if let Some(file) = &mut self.file
            && let Err(e) = writeln!(file, "f {} {} {}", f.hz10, f.clar, f.level).and_then(|()| file.flush())
        {
            log::line(&format!("recording notes: {e}"));
            self.file = None;
        }
    }

    /// `pos`: the song position of the event, in project frames. The line is on its way to disk before this returns.
    pub fn event(&mut self, e: NoteEvent, pos: u64) {
        if self.sung.is_some() {
            return; // a sung take is made from its readings, not from the notes that were heard live
        }
        if let NoteEvent::Expression(x) | NoteEvent::Brightness(x) = e {
            let kept = &mut self.swell[matches!(e, NoteEvent::Brightness(_)) as usize];
            if (x - *kept).abs() < STILL {
                return;
            }
            *kept = x;
        }
        let t = pos.saturating_sub(self.at).max(self.last); // the song's clock is read once a frame: never back in time
        // In a frame a block plays what ends, what moves, what starts (low keys first), what bends: an event out of that order is a frame later
        // (not a slide: `Notes` starts a note that has only just begun on its new key).
        let order = match e {
            NoteEvent::NoteOff { .. } => (0, 0),
            NoteEvent::NoteOn { key, .. } => (2, key),
            NoteEvent::Bend { .. } => (3, 0),
            _ => (1, 0),
        };
        let t = t + (t == self.last && order < self.order && !matches!(e, NoteEvent::Slide { .. })) as u64;
        let Some(line) = line(t, e) else { return };
        self.notes.event(e, t);
        (self.last, self.order) = (t, order);
        // shortcut: flushed to the OS but not fsynced per event (a power cut can lose the last second), fsynced at the end.
        if let Some(f) = &mut self.file
            && let Err(e) = writeln!(f, "{line}").and_then(|()| f.flush())
        {
            log::line(&format!("recording notes: {e}"));
            self.file = None; // the take goes on in memory
        }
    }

    pub fn so_far(&self, now: u64) -> Vec<Note> {
        match &self.sung {
            Some(s) => {
                let mut drawn = s.drawn.borrow_mut();
                if s.voice.frames.len() >= drawn.0 + REDRAW {
                    *drawn = (s.voice.frames.len(), s.voice.notes(self.rate));
                }
                drawn.1.clone()
            }
            None => self.notes.so_far(now.saturating_sub(self.at)),
        }
    }

    /// The same with what moved, for `Ahead`; `None` for a sung take, whose notes are only known at its end.
    pub fn all_so_far(&self, now: u64) -> Option<Played> {
        self.sung.is_none().then(|| self.notes.clone().close(now.saturating_sub(self.at)))
    }

    pub fn is_empty(&self) -> bool {
        match &self.sung {
            Some(s) => s.voice.notes(self.rate).is_empty(),
            None => self.notes.is_empty(),
        }
    }

    /// Ends the take at project frame `pos`: held notes end there. Returns (notes, take length in frames).
    pub fn finish(mut self, pos: u64) -> Finished {
        let len = pos.saturating_sub(self.at).max(self.last).max(self.sung.as_ref().map_or(0, |s| s.voice.frames.len() as u64 * self.rate as u64 / 100));
        if let Some(f) = self.file.take() {
            let _ = f.into_inner().map_err(|e| log::line(&format!("recording notes: {e}"))).map(|f| f.sync_all());
        }
        let sung = self.sung.take();
        let voice = sung.as_ref().map(|s| Arc::new(s.voice.clone()));
        let (notes, moves) = match &voice {
            Some(v) => (v.notes(self.rate), Vec::new()),
            None => std::mem::take(&mut self.notes).close(len),
        };
        Finished { id: self.id, track: self.track, at: self.at, notes, moves, len, voice, audio_id: sung.map(|s| s.audio), audio: None, ahead: Ahead::default(), rate: self.rate, path: self.path.clone() }
    }

    /// A cancelled take, or one with nothing in it: its file goes.
    pub fn discard(mut self) {
        self.file = None;
        let _ = std::fs::remove_file(&self.path);
    }
}

/// A take that has ended, waiting to be added to the project. Its file goes with `discard`, once the song has the notes.
#[derive(Clone, Debug)]
pub struct Finished {
    pub id: u64,
    pub track: u64,
    pub at: u64,
    pub notes: Vec<Note>,
    pub moves: Vec<(u64, NoteEvent)>,
    pub len: u64,
    /// A sung take: the readings the notes come from.
    pub voice: Option<Arc<VoiceSrc>>,
    /// Its audio take's id (from the file), and the take itself once it is found / recorded.
    pub audio_id: Option<u64>,
    pub audio: Option<record::Take>,
    /// What of it was rendered while it was recorded.
    pub ahead: Ahead,
    rate: u32,
    path: PathBuf,
}

impl Finished {
    pub fn discard(&self) {
        let _ = std::fs::remove_file(&self.path);
        if let Some(a) = &self.audio {
            a.discard();
        }
    }

    /// Lines a sung take up with its audio: it starts at project frame `at`, the first `skip` take frames
    /// (at `take_rate`) are before the song's start and dropped. The notes are derived again.
    pub fn place(&mut self, at: u64, skip: u64, take_rate: u32) {
        self.at = at;
        if let Some(v) = &self.voice {
            let drop = (skip * 100 / take_rate.max(1) as u64) as usize;
            let v = Arc::new(VoiceSrc { frames: v.frames[drop.min(v.frames.len())..].to_vec(), ..(**v).clone() });
            self.notes = v.notes(self.rate);
            self.voice = Some(v);
        }
    }
}

/// Takes of notes a crash (or closing while recording) left in `dir`.
pub fn leftovers(dir: &Path) -> Vec<Finished> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<Finished> = entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("rec-") && e.file_name().to_string_lossy().ends_with(".notes"))
        .filter_map(|e| {
            let text = std::fs::read_to_string(e.path()).ok()?;
            let id = e.file_name().to_string_lossy().trim_start_matches("rec-").trim_end_matches(".notes").parse().ok()?;
            let f = parse(&text, id, e.path());
            if f.is_none() {
                log::line(&format!("recording notes: can't read {}", e.path().display()));
            }
            f
        })
        .collect();
    out.sort_by_key(|f| f.id);
    out.iter().for_each(|f| model::reserve_ids(f.id));
    out
}

fn parse(text: &str, id: u64, path: PathBuf) -> Option<Finished> {
    let mut lines = text.lines();
    let head: Vec<&str> = lines.next()?.split(' ').collect();
    let ["micus-notes", "1", "track", track, "at", at, "rate", rate] = head[..] else { return None };
    let (track, at, rate): (u64, u64, u32) = (track.parse().ok()?, at.parse().ok()?, rate.parse().ok()?);
    let (mut notes, mut last) = (Notes::default(), 0);
    let mut voice: Option<(VoiceSrc, u64)> = None;
    // A crash can cut the last line: it, and anything unreadable, is skipped.
    for l in lines {
        let p: Vec<&str> = l.split(' ').collect();
        match p[..] {
            ["voice", tune, octave, "audio", audio, ..] => {
                // A take from before 0.2.14 has no "opts": all off, as it was made. The first number was Snap before Tune (it is Tune now); a "steady" or "volume" field (0.2.40 to 0.2.49) is ignored.
                let opts = p.get(6).map_or(Some(VoiceOpts::default()), |b| b.parse().ok().map(VoiceOpts::from_bits))?;
                let scale = p.iter().position(|w| *w == "scale").and_then(|i| p.get(i + 1)?.parse().ok()).unwrap_or(0);
                voice = Some((VoiceSrc { frames: Vec::new(), tune: tune.parse().ok()?, octave: octave.parse().ok()?, opts, scale }, audio.parse().ok()?));
                continue;
            }
            ["f", hz, clar, level] => {
                let (Some((v, _)), Ok(hz10), Ok(clar), Ok(level)) = (&mut voice, hz.parse(), clar.parse(), level.parse()) else { break };
                v.frames.push(Frame { hz10, clar, level });
                continue;
            }
            _ => {}
        }
        let Some((t, event)) = read(l) else { break };
        notes.event(event, t);
        last = last.max(t);
    }
    if let Some((v, audio)) = voice {
        let len = v.frames.len() as u64 * rate as u64 / 100;
        let v = Arc::new(v);
        return Some(Finished { id, track, at, notes: v.notes(rate), moves: Vec::new(), len, voice: Some(v), audio_id: Some(audio), audio: None, ahead: Ahead::default(), rate, path });
    }
    let (notes, moves) = notes.close(last);
    Some(Finished { id, track, at, notes, moves, len: last, voice: None, audio_id: None, audio: None, ahead: Ahead::default(), rate, path })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(key: u8) -> NoteEvent {
        NoteEvent::NoteOn { key, velocity: 100 }
    }

    fn off(key: u8) -> NoteEvent {
        NoteEvent::NoteOff { key }
    }

    #[test]
    fn events_become_notes_and_held_ones_end_at_the_stop() {
        let mut n = Notes::default();
        n.event(on(60), 100);
        n.event(on(64), 150);
        n.event(off(60), 400);
        n.event(on(64), 500); // struck again while down: the first one ends here
        assert_eq!(n.so_far(600).len(), 3);
        let (notes, _) = n.close(1000);
        let got: Vec<_> = notes.iter().map(|n| (n.key, n.start, n.len)).collect();
        assert_eq!(got, [(60, 100, 300), (64, 150, 350), (64, 500, 500)], "a note still held ends at the stop");
    }

    #[test]
    fn the_output_latency_moves_a_note_earlier_but_never_before_zero() {
        assert_eq!(shifted(48_000, 2_000), 46_000);
        assert_eq!(shifted(500, 2_000), 0);
    }

    #[test]
    fn a_take_keeps_its_notes_in_a_file_and_a_crash_gives_them_back() {
        let d = crate::core::session::tests::dir("notetake");
        let mut t = NoteTake::begin(&d, 7, 48_000, 48_000).unwrap();
        t.event(on(60), 48_000 + 100);
        t.event(off(60), 48_000 + 900);
        t.event(on(67), 48_000 + 1000); // never released: the app dies here
        // What the crash left: the file as it is, plus half a line.
        let text = std::fs::read_to_string(d.join(format!("rec-{}.notes", t.id))).unwrap();
        assert_eq!(text.lines().count(), 4, "every event is on its way to disk at once");
        std::fs::write(d.join(format!("rec-{}.notes", t.id)), format!("{text}off 12")).unwrap();
        let found = leftovers(&d);
        assert_eq!(found.len(), 1);
        let f = &found[0];
        assert_eq!((f.track, f.at, f.len), (7, 48_000, 1000));
        let got: Vec<_> = f.notes.iter().map(|n| (n.key, n.start, n.len)).collect();
        assert_eq!(got, [(60, 100, 800), (67, 1000, 1)]);
        f.discard();
        assert!(leftovers(&d).is_empty());
        // A finished take is the same notes, and an empty or cancelled one leaves no file.
        let t = NoteTake::begin(&d, 7, 0, 48_000).unwrap();
        assert!(t.is_empty());
        let path = path_of(&d, t.id);
        t.discard();
        assert!(!path.exists());
        crate::core::session::clear(&d);
    }

    /// The recovery file gives a gamepad take back whole: the slide joins two notes, and one that comes at a note's very start only moves its key.
    #[test]
    fn slides_and_the_swell_are_kept_and_read_back() {
        let loud = NoteEvent::Level { key: 36, by: MAX_LEVEL };
        assert_eq!(line(7, loud).and_then(|l| read(&l)), Some((7, loud)), "the walking bass is over 1");
        let d = crate::core::session::tests::dir("padtake");
        let mut t = NoteTake::begin(&d, 7, 0, 48_000).unwrap();
        let slide = |from, to| NoteEvent::Slide { from, to, ms: 45 };
        for (e, pos) in [(on(60), 100), (slide(60, 62), 100), (NoteEvent::Expression(1.25), 300), (slide(62, 63), 500), (slide(63, 64), 500), (NoteEvent::Brightness(0.7), 400), (off(64), 900), (slide(40, 41), 950)] {
            t.event(e, pos);
        }
        let found = leftovers(&d).remove(0);
        let fin = t.finish(1000);
        let got: Vec<_> = fin.notes.iter().map(|n| (n.key, n.start, n.len, n.velocity)).collect();
        assert_eq!(got, [(62, 100, 400, 100), (64, 500, 400, 100), (41, 950, 50, SLID_IN)]);
        assert_eq!(fin.moves, [(300, NoteEvent::Expression(1.25)), (500, slide(62, 64)), (500, NoteEvent::Brightness(0.7))], "never back in time");
        assert_eq!((&found.notes[..2], &found.moves), (&fin.notes[..2], &fin.moves), "the file says the same");
        assert!(["slide 1 60 200 45", "loud 1 NaN", "loud 1 9", "bright 1", "wheel 1 0"].iter().all(|l| read(l).is_none()));
        crate::core::session::clear(&d);
    }

    /// A gentle start whose note moves on within its first frame goes with it, and both new lines are read back.
    #[test]
    fn a_gentle_start_and_the_stop_are_kept() {
        let mut n = Notes::default();
        for e in [NoteEvent::Ease { key: 60, ms: 150 }, on(60), NoteEvent::Slide { from: 60, to: 62, ms: 200 }] {
            n.event(e, 100);
        }
        n.event(off(62), 300);
        n.event(NoteEvent::Stop, 300);
        let moves = n.close(400).1;
        assert_eq!(moves, [(100, NoteEvent::Ease { key: 62, ms: 150 }), (300, NoteEvent::Stop)]);
        assert!(moves.iter().all(|m| read(&line(m.0, m.1).unwrap()) == Some(*m)));
        assert!(["ease 1 200 150", "ease 1 60", "stop"].iter().all(|l| read(l).is_none()));
    }

    /// X10: wherever a crash cuts the file, the notes before the cut come back.
    #[test]
    fn a_line_cut_anywhere_keeps_the_notes_before_it() {
        let whole = "micus-notes 1 track 7 at 0 rate 48000\non 100 60 90\noff 900 60\n";
        let last = "on 1000 67 90";
        for cut in 0..=last.len() {
            let f = parse(&format!("{whole}{}", &last[..cut]), 1, PathBuf::new());
            assert!(f.is_some_and(|f| !f.notes.is_empty() && f.notes[0].key == 60), "cut after {cut} characters");
        }
    }

    /// The song's clock went back a little: a string and the melody's note after it fall on one frame, and each keeps its own `Hold`.
    #[test]
    fn what_falls_on_one_frame_keeps_its_order() {
        let dir = crate::core::sys::test_root().join("micus-one-frame");
        let mut take = NoteTake::begin(&dir, 1, 0, 48_000).unwrap();
        for (e, pos) in [(NoteEvent::NoteOn { key: 60, velocity: 50 }, 100), (NoteEvent::Hold(true), 90), (NoteEvent::NoteOn { key: 55, velocity: 60 }, 90), (NoteEvent::NoteOff { key: 60 }, 90)] {
            take.event(e, pos);
        }
        let f = take.finish(200);
        f.clone().discard();
        assert_eq!(f.moves, [(101, NoteEvent::Hold(true))]);
        assert_eq!(f.notes.iter().map(|n| (n.key, n.start, n.len)).collect::<Vec<_>>(), [(60, 100, 2), (55, 101, 99)]);
    }
}

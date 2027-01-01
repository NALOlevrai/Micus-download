//! Keeping what was just played. Without recording, the notes since the last silence are held in memory; after the next silence they wait
//! as a ghost block, and Enter (or its button) makes it a real one. Nothing reaches the song or the disk before that.

use super::{wave, App};
use crate::core::instrument::{
    take::{NoteTake, Finished},
    NoteEvent,
};
use std::{
    ops::Range,
    time::{Duration, Instant},
};

/// A silence this long ends the phrase: longer than a breath between two bars.
pub const SILENCE: Duration = Duration::from_secs(2);

/// What was played since a silence.
#[derive(Default)]
pub struct Phrase {
    track: u64,
    // shortcut: every event is kept while one phrase goes on; cap it if someone ever plays for hours without a breath.
    events: Vec<(Instant, NoteEvent)>,
    /// The keys down now.
    held: Vec<u8>,
    /// Where it starts when it was played along the song; else it stands at the playhead.
    along: Option<u64>,
    /// The loop that ran when it started.
    looping: Option<Range<u64>>,
}

impl Phrase {
    fn over(&self) -> bool {
        self.held.is_empty() && self.events.last().is_some_and(|(at, _)| at.elapsed() >= SILENCE)
    }
}

/// The song positions of a phrase's events (their frames since its first one), played from `at`. In a loop each stands where it was
/// heard: only the last loop length is kept, and a note still held at the turn ends at the loop's end.
fn laid(events: Vec<(u64, NoteEvent)>, at: u64, looping: Option<Range<u64>>) -> Vec<(u64, NoteEvent)> {
    let Some(l) = looping else { return events.into_iter().map(|(t, e)| (at + t, e)).collect() };
    let n = l.end - l.start;
    let from = events.last().map_or(0, |e| e.0).saturating_sub(n);
    let turn = |t: u64| (at + t).checked_sub(l.end).map_or((0, at + t), |over| (1 + over / n, l.start + over % n));
    let (mut out, mut live, mut pass) = (Vec::new(), Vec::new(), 0);
    for (t, e) in events {
        // What set the sound before the part that is kept still holds at its start.
        let (now, pos) = turn(t.max(from));
        if now != pass {
            out.extend(live.drain(..).map(|key| (l.end, NoteEvent::NoteOff { key })));
            pass = now;
        }
        match e {
            NoteEvent::NoteOn { key, .. } if t >= from => live.push(key),
            NoteEvent::NoteOff { key } if live.contains(&key) => live.retain(|k| *k != key),
            NoteEvent::Slide { from, to, .. } if live.contains(&from) => live.iter_mut().filter(|k| **k == from).for_each(|k| *k = to),
            NoteEvent::Stop => live.clear(),
            NoteEvent::NoteOn { .. } | NoteEvent::NoteOff { .. } | NoteEvent::Slide { .. } => continue,
            _ => {}
        }
        out.push((pos, e));
    }
    // A take only goes forward in time: the part after the turn comes first.
    out.sort_by_key(|e| e.0);
    out
}

impl App {
    /// A note that sounded without a take.
    pub(super) fn hear(&mut self, e: NoteEvent, at: Instant) {
        let (Some((_, t)), Some(d)) = (self.selected_track(), self.doc.as_ref()) else { return };
        let track = t.id;
        let now = at;
        if matches!(e, NoteEvent::NoteOn { .. }) {
            let p = &self.phrase;
            let stale = p.track != track || p.held.is_empty() && p.events.last().is_none_or(|(last, _)| now.saturating_duration_since(*last) >= SILENCE);
            if stale {
                let playing = self.player.is_playing();
                // Where the song was when the note was struck (the microphone's notes are read a little after).
                let along = playing.then(|| self.player.pos().saturating_sub((at.elapsed().as_secs_f64() * d.ed.project().sample_rate as f64) as u64));
                let (to, looping) = self.player.bounds();
                let looping = looping.filter(|_| playing).map(|l| l.start..to).filter(|l| l.start < l.end && along.is_some_and(|a| a < l.end));
                let swell = self.instr.swell.into_iter().filter(|_| self.instr.swell != super::instruments::NO_SWELL);
                self.phrase = Phrase { track, events: swell.map(|e| (at, e)).collect(), held: Vec::new(), along, looping };
            }
        } else if self.phrase.held.is_empty() {
            return; // nothing sounds: a knob or the end of a note that is not ours
        }
        let p = &mut self.phrase;
        match e {
            NoteEvent::NoteOn { key, .. } => p.held.push(key),
            NoteEvent::NoteOff { key } => p.held.retain(|k| *k != key),
            NoteEvent::Slide { from, to, .. } => p.held.iter_mut().filter(|k| **k == from).for_each(|k| *k = to),
            NoteEvent::Stop => p.held.clear(),
            _ => {}
        }
        p.events.push((at, e));
    }

    /// Where the phrase waiting to be kept stands: (track index, frame). `None`: nothing is shown.
    pub(super) fn ghost_place(&self) -> Option<(usize, u64)> {
        let d = self.doc.as_ref()?;
        let p = &self.phrase;
        if self.recording() || !p.over() {
            return None;
        }
        Some((d.ed.project().track_index(p.track)?, p.along.unwrap_or(d.wave.playhead)))
    }

    /// The phrase as a finished take at frame `at`, in memory.
    fn phrase_take(&self, at: u64) -> Option<Finished> {
        let rate = self.doc.as_ref()?.ed.project().sample_rate;
        let first = self.phrase.events.first()?.0;
        let timed = self.phrase.events.iter().map(|(t, e)| ((t.saturating_duration_since(first).as_secs_f64() * rate as f64) as u64, *e));
        let events = laid(timed.collect(), at, self.phrase.looping.clone());
        let mut take = NoteTake::memory(self.phrase.track, events.first()?.0, rate);
        let mut end = take.at;
        for (pos, e) in events {
            take.event(e, pos);
            end = end.max(pos);
        }
        Some(take.finish(end)).filter(|f| !f.notes.is_empty())
    }

    /// Once a frame: the phrase goes when a take starts (an edit leaves it: a sound is often chosen right after trying it), and the window wakes when one is due.
    pub(super) fn watch_phrase(&mut self) {
        let Some(last) = self.phrase.events.last().map(|e| e.0) else { return };
        if self.recording() {
            self.drop_phrase();
        } else if self.phrase.held.is_empty() && last.elapsed() < SILENCE {
            self.ctx.request_repaint_after(SILENCE - last.elapsed());
        }
    }

    pub(super) fn drop_phrase(&mut self) {
        self.phrase = Phrase::default();
    }

    /// The ghost block the timeline draws.
    pub(super) fn ghost(&self) -> Option<wave::Ghost> {
        let (track, at) = self.ghost_place()?;
        let f = self.phrase_take(at)?;
        Some(wave::Ghost { track, at: f.at, len: f.len.max(1), notes: f.notes.iter().map(|n| (n.start, n.len, n.key)).collect() })
    }

    /// Enter: the ghost becomes a block (`add_note_takes`: one undo step).
    pub(super) fn keep_phrase(&mut self) {
        let Some((_, at)) = self.ghost_place() else { return };
        if let Some(take) = self.phrase_take(at) {
            self.note_takes.push(take);
        }
        self.drop_phrase();
    }

    /// Tests: the notes struck in the phrase.
    #[cfg(test)]
    pub fn phrase_keys(&self) -> Vec<u8> {
        self.phrase.events.iter().filter_map(|e| if let NoteEvent::NoteOn { key, .. } = e.1 { Some(key) } else { None }).collect()
    }

    /// Tests: the silence has passed.
    #[cfg(test)]
    pub fn pass_silence(&mut self) {
        self.phrase.events.iter_mut().for_each(|e| e.0 -= SILENCE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The notes `(struck, released, key)` played from `at`, in a loop of 100..1100: (position, key, on).
    fn lay(notes: &[(u64, u64, u8)], at: u64) -> Vec<(u64, u8, bool)> {
        let mut events: Vec<(u64, NoteEvent)> = notes.iter().flat_map(|&(a, b, key)| [(a, NoteEvent::NoteOn { key, velocity: 100 }), (b, NoteEvent::NoteOff { key })]).collect();
        events.sort_by_key(|e| e.0);
        let out = laid(events, at, Some(100..1100));
        out.into_iter().map(|(p, e)| match e { NoteEvent::NoteOn { key, .. } => (p, key, true), NoteEvent::NoteOff { key } => (p, key, false), _ => panic!() }).collect()
    }

    #[test]
    fn in_a_loop_a_phrase_stands_where_it_was_heard() {
        // One pass.
        assert_eq!(lay(&[(0, 50, 60), (200, 300, 62)], 400), [(400, 60, true), (450, 60, false), (600, 62, true), (700, 62, false)]);
        // Over the turn: what came after it stands at the loop's start.
        assert_eq!(lay(&[(0, 100, 60), (400, 500, 62)], 800), [(200, 62, true), (300, 62, false), (800, 60, true), (900, 60, false)]);
        // Three passes: the last loop length only.
        assert_eq!(lay(&[(0, 100, 60), (1000, 1100, 62), (2100, 2200, 64)], 100), [(200, 64, true), (300, 64, false)]);
        // Held over the turn: cut at the loop's end.
        assert_eq!(lay(&[(0, 300, 60)], 1000), [(1000, 60, true), (1100, 60, false)]);
        // No loop: laid out by the time that went by.
        assert_eq!(laid(vec![(5000, NoteEvent::Stop)], 100, None), [(5100, NoteEvent::Stop)]);
    }
}

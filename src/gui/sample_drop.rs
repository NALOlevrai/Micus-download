//! A block dragged from the timeline, or a sound file dragged from Explorer, onto the sound panel: the selected track's
//! sound becomes that audio (a sample sound, see `core/instrument/sample.rs`). One undo step each; the track's note
//! blocks render again with the new sound like on any sound change.

use super::{file_name, App, TaskKind};
use crate::core::{
    decode,
    edit::Edit,
    instrument::sample::{pcm_of, Samples, MAX_FRAMES},
    model::Source,
    session,
    task::TaskCtl,
};
use std::path::PathBuf;

impl App {
    /// The block `idx` of track `track`, as its visible span: the selected track's sound plays it.
    pub(super) fn block_to_sample(&mut self, track: usize, idx: usize) {
        let Some(dir) = self.session.clone() else { return self.set_status("Nothing to save the sample in: open a song first.") };
        let Some(b) = self.doc.as_ref().and_then(|d| d.ed.project().tracks.get(track)?.blocks.get(idx).cloned()) else { return };
        let s = &b.source;
        if s.is_missing() || !s.is_loaded() {
            return self.set_status("This sound is not available: it can't be used as a sample.");
        }
        if b.len > MAX_FRAMES {
            return self.set_status("This block is too long to be a sample.");
        }
        let voice = self.doc.as_ref().and_then(|d| d.ed.project().tracks.get(track).and_then(crate::core::instrument::render::voice_of));
        if b.fx.as_ref().is_some_and(|f| f.key(voice.as_ref()) != s.fx_key) || (voice.is_some() && b.fx.is_none() && s.notes.is_none()) {
            return self.set_status("Effects are still being applied.");
        }
        let (start, end) = (b.start, b.start + b.len);
        // Volume and fades are not in the audio: a block that has them is written with them.
        let env = b.env();
        let applied = (!env.is_flat()).then(|| {
            let data = s.data.iter().map(|c| c[start as usize..end as usize].iter().enumerate().map(|(i, x)| x * env.at(i as i64)).collect()).collect();
            Source::new(s.rate, data, s.info.clone())
        });
        let (s, start, end) = match &applied {
            Some(a) => (a, 0, b.len),
            None => (&**s, start, end),
        };
        let r = match session::sample_ref(s, start, end, &dir, &TaskCtl::default()) {
            Ok(r) => r,
            Err(e) => return self.set_status(super::friendly(&e)),
        };
        let pcm = pcm_of(&s.data.iter().map(|c| &c[start as usize..end as usize]).collect::<Vec<_>>(), s.rate);
        let id = Samples::global().put(&r, pcm);
        Samples::global().set_title(id, &b.label());
        self.instr.list = None;
        self.edit_instrument(true, |i| i.sound.pick_sample(id));
    }

    /// A sound file: its whole length, read on a worker thread (a long file takes a moment).
    pub(super) fn file_to_sample(&mut self, path: PathBuf) {
        let (Some(dir), Some(track)) = (self.session.clone(), self.selected_track().map(|(_, t)| t.id)) else { return };
        self.instr.list = None;
        let ffmpeg = self.ffmpeg();
        self.run_task(&format!("Reading {}", file_name(&path)), TaskKind::Edit, move |mut p, ctl| {
            let src = decode::open(&path, ffmpeg.as_deref(), ctl)?;
            if src.len() > MAX_FRAMES {
                return crate::core::err("This file is too long to be a sample.");
            }
            let r = session::sample_ref(&src, 0, src.len(), &dir, ctl)?;
            let id = Samples::global().put(&r, pcm_of(&src.data.iter().map(Vec::as_slice).collect::<Vec<_>>(), src.rate));
            let Some(t) = p.tracks.iter_mut().find(|t| t.id == track) else { return Ok(None) };
            t.instrument.sound.pick_sample(id);
            Ok(Some(Edit { project: p, changes: Vec::new() }))
        });
    }
}

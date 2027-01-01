//! A track that is being made again (its instrument, a knob, an effect) does not play its old sound meanwhile: what is about to change is
//! silent from the change until it is there. Only for the ear: an export and a save wait for the render.

use super::App;
use crate::core::{editor::Editor, instrument::render, model::Project};
use std::{sync::Arc, time::{Duration, Instant}};

/// A render that ends before this leaves no hole.
const HOLE: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Hush {
    #[default]
    No,
    /// A render runs since then.
    Wait(Instant),
    On,
    /// The render ended and something could not be made: it keeps the sound it has.
    GaveUp,
}

impl Hush {
    /// The song as it is played now.
    pub fn heard(self, ed: &Editor) -> Arc<Project> {
        let mut p = ed.project().clone();
        if self == Hush::On {
            render::hush_stale(&mut p);
        }
        Arc::new(p)
    }

    fn next(self, ed: &Editor) -> Hush {
        let runs = ed.is_rendering() || ed.is_loading();
        // Between two renders: a knob is held, or a task has the song.
        let between = ed.is_tweaking() || ed.is_locked();
        match self {
            Hush::No if runs => Hush::Wait(Instant::now()),
            Hush::Wait(from) if runs && from.elapsed() >= HOLE => Hush::On,
            Hush::Wait(_) if !runs => Hush::No,
            Hush::On | Hush::GaveUp if !runs && !between => if render::pending(ed.project()) { Hush::GaveUp } else { Hush::No },
            same => same,
        }
    }
}

impl App {
    /// Once a pass, after the tasks were looked at.
    pub(super) fn hush_frame(&mut self) {
        let Some(d) = &self.doc else { return self.hush = Hush::No };
        let next = self.hush.next(&d.ed);
        if let Hush::Wait(_) = next {
            self.ctx.request_repaint_after(HOLE);
        }
        // `No`: the render that ended has told the player already.
        if next != std::mem::replace(&mut self.hush, next) && matches!(next, Hush::On | Hush::GaveUp) && render::pending(d.ed.project()) {
            self.player.set_project(Some(next.heard(&d.ed)), &[]);
        }
    }
}

//! Undo/redo. A step stores the whole previous project: cheap, since block lists only hold
//! `Arc`s to shared sources. Sources kept in memory only by history are capped (1 GB): past it,
//! the oldest steps' sources are unloaded (their samples stay on disk, see `session`) and come
//! back when the step is undone. Session copies kept only by history are capped too: past that,
//! the oldest steps are dropped.

use super::{
    edit::{invert, Change},
    err, log,
    model::{Project, Source},
    Result,
};
use std::{collections::HashSet, sync::Arc};

pub const UNDO_CAP: u64 = 1 << 30;
/// A history step: the project before an edit, and the edit's changes.
pub type Step<'a> = (&'a Project, &'a [Change]);
/// Disk used by session copies that only undo still needs (a 2 h stereo effect step is 2.8 GB).
pub const UNDO_DISK_CAP: u64 = 10 << 30;

struct Entry {
    project: Project,
    /// Changes that led from this entry's project to the next state.
    changes: Vec<Change>,
}

pub struct History {
    undo: Vec<Entry>,
    redo: Vec<Entry>,
    cap: u64,
    disk_cap: u64,
}

impl History {
    pub fn new(cap: u64) -> Self {
        History { undo: Vec::new(), redo: Vec::new(), cap, disk_cap: UNDO_DISK_CAP }
    }

    /// Restored steps, oldest first.
    pub fn from_steps(undo: Vec<(Project, Vec<Change>)>, redo: Vec<(Project, Vec<Change>)>, cap: u64) -> Self {
        let e = |v: Vec<(Project, Vec<Change>)>| v.into_iter().map(|(project, changes)| Entry { project, changes }).collect();
        History { undo: e(undo), redo: e(redo), cap, disk_cap: UNDO_DISK_CAP }
    }

    /// (undo steps, redo steps), oldest first.
    pub fn steps(&self) -> (impl Iterator<Item = Step<'_>>, impl Iterator<Item = Step<'_>>) {
        fn pair(e: &Entry) -> (&Project, &[Change]) {
            (&e.project, &e.changes)
        }
        (self.undo.iter().map(pair), self.redo.iter().map(pair))
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Records `before` (the project before an edit that produced `current`).
    pub fn push(&mut self, before: Project, changes: Vec<Change>, current: &Project) {
        self.redo.clear();
        self.undo.push(Entry { project: before, changes });
        self.enforce_cap(current);
    }

    /// Returns the previous project (its sources may be unloaded) and the changes that map
    /// positions from `current` to it. Refuses if its audio can no longer be read back.
    pub fn undo(&mut self, current: Project) -> Result<Option<(Project, Vec<Change>)>> {
        let Some(e) = self.undo.last() else { return Ok(None) };
        check_on_disk(&e.project)?;
        let e = self.undo.pop().unwrap();
        let back = invert(&e.changes);
        self.redo.push(Entry { project: current, changes: e.changes });
        self.enforce_cap(&e.project);
        Ok(Some((e.project, back)))
    }

    pub fn redo(&mut self, current: Project) -> Result<Option<(Project, Vec<Change>)>> {
        let Some(e) = self.redo.last() else { return Ok(None) };
        check_on_disk(&e.project)?;
        let e = self.redo.pop().unwrap();
        self.undo.push(Entry { project: current, changes: e.changes.clone() });
        self.enforce_cap(&e.project);
        Ok(Some((e.project, e.changes)))
    }

    /// Puts `with` in place of every source with the same id (e.g. its unloaded version).
    pub fn replace_source(&mut self, with: &Arc<Source>) {
        for e in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            replace(&mut e.project, with);
        }
    }

    /// The in-memory copies held by history and not by `current`, each source once, oldest steps first.
    fn kept(&self, current: &Project) -> Vec<Arc<Source>> {
        let mut seen: HashSet<u64> = current.uses().map(|s| s.id).collect();
        let steps = self.undo.iter().chain(self.redo.iter().rev());
        steps.flat_map(|e| e.project.uses()).filter(|s| s.bytes() > 0 && seen.insert(s.id)).cloned().collect()
    }

    /// The in-memory copy of source `id` held by some step, if any.
    pub fn loaded(&self, id: u64) -> Option<Arc<Source>> {
        self.undo.iter().chain(&self.redo).flat_map(|e| e.project.uses()).find(|s| s.id == id && s.bytes() > 0).cloned()
    }

    fn enforce_cap(&mut self, current: &Project) {
        let kept = self.kept(current);
        let mut bytes: u64 = kept.iter().map(|s| s.bytes()).sum();
        for loaded in &kept {
            if bytes <= self.cap {
                break;
            }
            if !loaded.on_disk() {
                log::line(&format!("undo: {} has no copy on disk, kept in memory", loaded.info.name));
                continue;
            }
            self.replace_source(&Arc::new(loaded.with_data(Vec::new())));
            bytes -= loaded.bytes();
        }
        // Session copies only undo steps need: drop the oldest steps past the disk cap. Redo
        // steps are not counted: dropping undo steps cannot free them.
        while self.undo.len() > 1 && self.undo_disk(current) > self.disk_cap {
            self.undo.remove(0);
        }
    }

    /// Bytes of session copies used by undo steps and by neither `current` nor redo.
    fn undo_disk(&self, current: &Project) -> u64 {
        let mut skip: HashSet<u64> = current.uses().chain(self.redo.iter().flat_map(|e| e.project.uses())).map(|s| s.id).collect();
        self.undo
            .iter()
            .flat_map(|e| e.project.uses())
            .filter(|s| s.raw.get().is_some() && skip.insert(s.id))
            .map(|s| s.len() * s.channels() as u64 * 4)
            .sum()
    }
}

fn check_on_disk(p: &Project) -> Result<()> {
    match p.sources().iter().find(|s| !s.is_loaded() && !s.is_missing() && !s.on_disk()) {
        Some(s) => err(format!("Can't undo this step: {} changed or was moved.", s.info.name)),
        None => Ok(()),
    }
}

/// Puts `with` in place of every block source (and the audio under block effects) with the same id.
pub fn replace(p: &mut Project, with: &Arc<Source>) {
    p.replace_source(with);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{edit::tests::ramp, render::render, session, task::TaskCtl};

    #[test]
    fn big_step_unloads_and_comes_back_exactly() {
        let d = session::tests::dir("history");
        let mut h = History::new(100_000);
        let a = Project::from_source(ramp(48_000, 2, 50_000)); // 400 kB
        session::persist(&a, &d, &TaskCtl::default()).unwrap();
        let original = render(&a, 0..50_000);
        let weak = Arc::downgrade(&a.tracks[0].blocks[0].source);
        let b = Project::from_source(ramp(48_000, 2, 10));
        h.push(a, vec![], &b);
        assert!(weak.upgrade().is_none(), "unloaded source must leave memory");
        let (mut back, _) = h.undo(b).unwrap().unwrap();
        assert!(!back.is_loaded());
        let s = session::load(&back.tracks[0].blocks[0].source, &TaskCtl::default()).unwrap();
        replace(&mut back, &Arc::new(s));
        assert_eq!(render(&back, 0..50_000), original);
        let (fwd, _) = h.redo(back).unwrap().unwrap();
        assert_eq!(fwd.len(), 10);
        session::clear(&d);
    }

    #[test]
    fn disk_cap_drops_oldest_undo_steps_only() {
        let d = session::tests::dir("history-disk");
        let mut h = History::new(1 << 30);
        h.disk_cap = 1_000_000;
        let step = || {
            let p = Project::from_source(ramp(48_000, 1, 100_000)); // 400 kB on disk each
            session::persist(&p, &d, &TaskCtl::default()).unwrap();
            p
        };
        let mut cur = step();
        for _ in 0..4 {
            let next = step();
            h.push(std::mem::replace(&mut cur, next), vec![], &cur);
        }
        assert_eq!(h.undo.len(), 2, "800 kB kept, the two oldest dropped");
        // Undoing moves copies to redo: they no longer count, so nothing more is dropped.
        let (p, _) = h.undo(cur).unwrap().unwrap();
        let (p, _) = h.undo(p).unwrap().unwrap();
        assert_eq!(p.len(), 100_000);
        assert_eq!(h.redo.len(), 2);
        drop((h, p)); // copies in use are kept by clear
        session::clear(&d);
        assert!(!d.exists());
    }

    #[test]
    fn no_copy_on_disk_stays_in_memory() {
        let mut h = History::new(1_000_000);
        let mut cur = Project::from_source(ramp(48_000, 1, 100_000)); // 400 kB each, never written
        for _ in 0..4 {
            let next = Project::from_source(ramp(48_000, 1, 100_000));
            h.push(std::mem::replace(&mut cur, next), vec![], &cur);
        }
        assert_eq!(h.undo.len(), 4);
        assert!(h.undo.iter().all(|e| e.project.is_loaded()));
    }
}

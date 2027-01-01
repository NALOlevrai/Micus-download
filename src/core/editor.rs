//! The open project, its history, and the one background task allowed to touch it.
//! The GUI holds one `Editor`; edits are pure functions from `edit`/`effects` committed here.
//! With a session folder, every new source is written there by its task before it is
//! committed, so history can always unload it and the session can always be saved.

use super::{
    edit::{self, Change, Edit},
    effects::chain::BlockFx,
    history::{replace, History, UNDO_CAP},
    err, export, log,
    instrument::{pad::ArpStyle, render, sample::Samples},
    kept,
    model::{Project, Source, Track},
    session::{self, UiState},
    task::{Task, TaskCtl},
    Error, Result,
};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Clone, Copy, PartialEq)]
enum Job {
    Edit,
    /// Reads unloaded sources of the current project back from disk.
    Load,
    /// Renders the note sources whose track's sound changed. Only a cache: any edit cancels it, and it starts again after.
    Render,
}

pub struct Editor {
    project: Project,
    history: History,
    task: Option<(Task<Option<Edit>>, Job)>,
    version: u64,
    dir: Option<PathBuf>,
    /// The project before the track settings changes still running (a slider drag): one undo step.
    tweak_from: Option<Project>,
    /// Blocks a finished render made longer or shorter, for the selection to follow (see `take_resized`).
    resized: Vec<Resized>,
    /// What a task could not render (see `render::refresh_fx`), for the window to say.
    skipped: Arc<Mutex<Option<String>>>,
    /// The last of them the window was given.
    said: Option<String>,
    /// The same for the last edit or export alone, said every time.
    pub left_out: Option<String>,
    /// The version whose render or load failed or skipped something, and how many takes asked to be rendered then: the
    /// same state is not tried again (an instrument that becomes ready changes the count).
    failed: Option<(u64, usize)>,
    /// The takes the running render has finished.
    ready: Arc<render::Ready>,
    /// What had to be left out to open the song (see `Saved::repaired`).
    pub repaired: Option<String>,
}

/// A block whose end moved when its effects were rendered: (track id, block offset, old end, new end).
pub type Resized = (u64, u64, u64, u64);

/// Makes every sound of `p` ready to be heard: notes render first (no audio needed), then the audio comes back (a cache is not read:
/// it is made again from its dry), then the effects. Returns what had to be left out.
pub fn load_all(p: &mut Project, ready: &render::Ready, caches: &[Arc<Source>], ctl: &TaskCtl) -> Result<Option<String>> {
    render::refresh_notes(p, ready, ctl)?;
    let mut seen = HashSet::new();
    let todo: Vec<_> = p.sources().into_iter().filter(|s| !s.is_loaded() && !s.is_missing() && s.fx_key.is_none() && seen.insert(s.id)).collect();
    render::load(&todo, ctl)?.iter().for_each(|s| replace(p, s));
    render::refresh_fx(p, caches, ctl)
}

impl Editor {
    /// `dir`: the session folder (`None`: nothing is written, e.g. dev screenshots).
    pub fn new(mut project: Project, dir: Option<PathBuf>) -> Self {
        project.give_colors();
        if let Some(d) = &dir
            && let Err(e) = session::persist(&project, d, &TaskCtl::default())
        {
            log::line(&format!("session: {e}"));
        }
        Editor { repaired: None, project, history: History::new(UNDO_CAP), task: None, version: 0, dir, tweak_from: None, resized: Vec::new(), skipped: Arc::default(), said: None, left_out: None, failed: None, ready: Arc::default() }
    }

    /// The session saved in `dir` (`Ok(None)` if there is none). Its audio loads in the background.
    pub fn restore(dir: PathBuf) -> Result<Option<(Editor, UiState)>> {
        let Some(s) = session::restore(&dir)? else { return Ok(None) };
        s.undo.iter().chain(&s.redo).map(|(p, _)| p).chain([&s.project]).for_each(render::forget_sung);
        let history = History::from_steps(s.undo, s.redo, UNDO_CAP);
        let mut ed = Editor { repaired: s.repaired, project: s.project, history, task: None, version: 0, dir: Some(dir), tweak_from: None, resized: Vec::new(), skipped: Arc::default(), said: None, left_out: None, failed: None, ready: Arc::default() };
        ed.load_missing();
        Ok(Some((ed, s.ui)))
    }

    /// Rewrites the session index (small and quick: sources are already on disk).
    pub fn save_session(&self, ui: &UiState) -> Result<()> {
        let Some(d) = &self.dir else { return Ok(()) };
        let (undo, redo) = self.history.steps();
        session::save(d, ui, &self.project, undo, redo)
    }

    /// The quick half of `save_session`: the folder and the index to write there (`None`: no session folder).
    pub fn prepare_session(&self, ui: &UiState) -> Result<Option<(PathBuf, session::Prepared)>> {
        let Some(d) = &self.dir else { return Ok(None) };
        let (undo, redo) = self.history.steps();
        Ok(Some((d.clone(), session::prepare(ui, &self.project, undo, redo)?)))
    }

    /// Where the song is kept (`None`: nowhere yet).
    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    /// The effects caches in memory, those of the undo/redo steps too (see `render::refresh_fx`).
    fn caches(&self) -> Vec<Arc<Source>> {
        let (undo, redo) = self.history.steps();
        let mut seen = HashSet::new();
        std::iter::once(&self.project).chain(undo.chain(redo).map(|(p, _)| p)).flat_map(Project::uses).filter(|s| s.fx_key.is_some() && s.is_loaded() && seen.insert(s.id)).cloned().collect()
    }

    /// Every source the project or its undo/redo steps use.
    pub fn all_sources(&self) -> Vec<Arc<Source>> {
        let (undo, redo) = self.history.steps();
        std::iter::once(&self.project).chain(undo.chain(redo).map(|(p, _)| p)).flat_map(Project::sources).collect()
    }

    /// Refuses an export target that this song (or its undo/redo steps) plays from: an original, or an instrument's sample.
    pub fn check_target(&self, target: &Path) -> Result<()> {
        export::check_target(&self.all_sources(), target)?;
        let (undo, redo) = self.history.steps();
        let steps = std::iter::once(&self.project).chain(undo.chain(redo).map(|(p, _)| p));
        let ids: HashSet<u32> = steps.flat_map(Project::sounds).map(|s| s.sample()).collect();
        let samples = ids.into_iter().filter_map(|id| Samples::global().reference(id)).map(|r| r.path);
        if export::is_one_of(samples, target) {
            return err("This would overwrite the sample an instrument of this song plays. Choose another name.");
        }
        Ok(())
    }

    /// True if the project or its history uses source `id` (e.g. a take already added).
    pub fn has_source(&self, id: u64) -> bool {
        self.all_sources().iter().any(|s| s.id == id)
    }

    /// Changes whenever the project or its history does.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// True while a background task runs: edits, undo and redo are refused. (Not while note sources render:
    /// an edit cancels that.)
    pub fn is_locked(&self) -> bool {
        matches!(&self.task, Some((_, job)) if *job != Job::Render)
    }

    /// True while note sources render after a sound change.
    pub fn is_rendering(&self) -> bool {
        matches!(self.task, Some((_, Job::Render)))
    }

    /// True while a knob or a slider is held: its step is not closed.
    pub fn is_tweaking(&self) -> bool {
        self.tweak_from.is_some()
    }

    /// Before an edit: a running render is cancelled (it goes on from the new state: the takes it finished are kept), a real task refuses.
    fn unlock(&mut self) -> Result<()> {
        if let Some((t, Job::Render)) = &self.task {
            t.cancel();
            self.task = None;
            let done = std::mem::take(&mut *self.ready.lock().unwrap_or_else(|e| e.into_inner()));
            if !done.is_empty() {
                render::put(&mut self.project, &done);
                self.version += 1;
            }
        }
        if self.is_locked() { Err(Error::Locked) } else { Ok(()) }
    }

    /// True while audio is read back from disk (after undo, redo, restore): it cannot be cancelled.
    pub fn is_loading(&self) -> bool {
        matches!(self.task, Some((_, Job::Load)))
    }

    /// Commits a finished edit as one undo step. Returns the changes to map the playhead with.
    pub fn apply(&mut self, edit: Edit) -> Result<Vec<Change>> {
        self.unlock()?;
        self.finish_tweak();
        let changes = self.commit(edit);
        self.load_missing(); // e.g. a paste from a clipboard whose source an effect unloaded
        Ok(changes)
    }

    /// Changes track settings (name, mute, solo, volume, pan) at once. They become one undo step
    /// at `end_tweak`, so a slider drag is one step. Refused while a task runs (its result would
    /// replace the change).
    pub fn tweak(&mut self, f: impl FnOnce(&mut Project)) -> Result<()> {
        self.unlock()?;
        self.tweak_from.get_or_insert_with(|| self.project.clone());
        f(&mut self.project);
        self.version += 1;
        Ok(())
    }

    /// How the cascade runs in this song. One that does not say takes `last`, the last one used.
    pub fn arp(&mut self, last: ArpStyle) -> ArpStyle {
        *self.project.arp.get_or_insert(last)
    }

    /// The song's scale and key, and its tempo: the last ones used when it does not say, as above.
    pub fn key(&mut self, last: (u8, u8)) -> (u8, u8) {
        *self.project.key.get_or_insert(last)
    }

    pub fn tempo(&mut self, last: f32) -> f32 {
        *self.project.tempo.get_or_insert(last)
    }

    /// Changes the effects of the blocks `picks` (see `edit::set_fx`) as a tweak: a bar drag is one undo step, and the
    /// blocks are rendered at `end_tweak`. `Ok(false)` when nothing changes.
    pub fn tweak_fx(&mut self, picks: &[(usize, usize)], f: impl Fn(&mut BlockFx)) -> Result<bool> {
        self.unlock()?;
        let Some(e) = edit::set_fx(&self.project, picks, f) else { return Ok(false) };
        self.tweak(|p| *p = e.project)?;
        Ok(true)
    }

    /// Changes the effects of the blocks `picks` as one undo step; they render in the background. `Ok(false)` when nothing changes.
    pub fn set_fx(&mut self, picks: &[(usize, usize)], f: impl Fn(&mut BlockFx)) -> Result<bool> {
        self.unlock()?;
        let Some(e) = edit::set_fx(&self.project, picks, f) else { return Ok(false) };
        self.apply(e).map(|_| true)
    }

    /// Ends the running tweak: one undo step if a setting changed. A changed sound renders its note sources.
    pub fn end_tweak(&mut self) {
        self.finish_tweak();
        self.load_missing();
    }

    fn finish_tweak(&mut self) {
        let Some(before) = self.tweak_from.take() else { return };
        let settings = |p: &Project| {
            let fx = |t: &Track| t.blocks.iter().map(|b| (b.name.clone(), b.fx.as_ref().map(|f| (f.chain.clone(), f.mix.clone())))).collect::<Vec<_>>();
            p.tracks.iter().map(|t| (t.id, t.name.clone(), t.mute, t.solo, t.volume_db.to_bits(), t.pan.to_bits(), (t.instrument.preset.clone(), t.instrument.sound), t.voice, t.fx.clone(), fx(t))).collect::<Vec<_>>()
        };
        let song = |p: &Project| (p.arp, p.key, p.tempo);
        if song(&before) != song(&self.project) || settings(&before) != settings(&self.project) {
            self.history.push(before, vec![], &self.project);
            self.version += 1;
        }
    }

    fn commit(&mut self, edit: Edit) -> Vec<Change> {
        let before = std::mem::replace(&mut self.project, edit.project);
        self.project.give_colors();
        self.history.push(before, edit.changes.clone(), &self.project);
        self.version += 1;
        edit.changes
    }

    /// Runs `job` on a worker thread with a copy of the project (cheap: blocks share sources).
    /// `Ok(Some(edit))` from the job is committed by `poll`; `Ok(None)` is for jobs like export.
    pub fn run(&mut self, label: &str, job: impl FnOnce(Project, &TaskCtl) -> Result<Option<Edit>> + Send + 'static) -> Result<()> {
        self.unlock()?;
        self.finish_tweak();
        let p = self.project.clone();
        self.spawn(label, p, job);
        Ok(())
    }

    fn spawn(&mut self, label: &str, p: Project, job: impl FnOnce(Project, &TaskCtl) -> Result<Option<Edit>> + Send + 'static) {
        let (dir, skipped, caches) = (self.dir.clone(), self.skipped.clone(), self.caches());
        let task = Task::spawn(label, move |ctl| {
            // Whatever the job reads (an export, an effect) sees every note source rendered with its track's sound.
            let mut p = p;
            let left_out = render::refresh_with(&mut p, &caches, &render::Ready::default(), ctl)?;
            drop(caches);
            *skipped.lock().unwrap_or_else(|e| e.into_inner()) = left_out;
            let e = job(p, ctl)?;
            if let (Some(e), Some(d)) = (&e, &dir) {
                session::persist(&e.project, d, ctl)?;
            }
            Ok(e)
        });
        self.task = Some((task, Job::Edit));
    }

    /// Starts reading back any unloaded source of the current project, and rendering note sources that
    /// do not follow their track's sound. Not while a slider is being dragged (the sound is not final).
    fn load_missing(&mut self) {
        let stale = render::pending(&self.project);
        if (self.project.is_loaded() && !stale) || self.task.is_some() || self.tweak_from.is_some() || self.failed == Some(self.state()) {
            return;
        }
        self.ready = Arc::default();
        let (p, skipped, caches, ready) = (self.project.clone(), self.skipped.clone(), self.caches(), self.ready.clone());
        let job = if self.project.is_loaded() { Job::Render } else { Job::Load };
        let task = Task::spawn(if job == Job::Render { "Rendering" } else { "Loading" }, move |ctl| {
            let mut p = p;
            let left_out = load_all(&mut p, &ready, &caches, ctl)?;
            *skipped.lock().unwrap_or_else(|e| e.into_inner()) = left_out;
            Ok(Some(Edit { project: p, changes: vec![] }))
        });
        self.task = Some((task, job));
    }

    /// Renders what a running tweak changed, without closing its undo step: a sound tried in the list is a whole sound.
    pub fn hear_tweak(&mut self) {
        let held = self.tweak_from.take();
        self.load_missing();
        self.tweak_from = held;
    }

    /// What `failed` compares.
    fn state(&self) -> (u64, usize) {
        (self.version, render::stale(&self.project).len())
    }

    /// Renders again, in the background and with no undo step, the note blocks that hold the oscillator in place of an
    /// instrument that is ready now (see `render::stale`). Does nothing while a task runs or a slider is dragged.
    pub fn rerender_stale(&mut self) {
        self.load_missing();
    }

    /// (label, progress) of the running task.
    pub fn task_status(&self) -> Option<(&str, f32)> {
        self.task.as_ref().map(|(t, _)| (t.label(), t.progress()))
    }

    /// Tests: see `Task::hold`.
    #[cfg(test)]
    pub fn hold_task(&self, progress: f32) -> bool {
        self.task.as_ref().is_some_and(|(t, _)| t.hold(progress))
    }

    pub fn cancel_task(&self) {
        if let Some((t, Job::Edit)) = &self.task {
            t.cancel();
        }
    }

    /// Call every frame. When the task has ended: `Some(Ok(changes))` (empty if nothing was
    /// committed) or `Some(Err(..))` (including `Cancelled`). The project unlocks.
    pub fn poll(&mut self) -> Option<Result<Vec<Change>>> {
        let (t, job) = self.task.as_ref()?;
        let r = t.try_result()?;
        let job = *job;
        self.task = None;
        self.ready = Arc::default();
        let before = self.version;
        let left_out = self.skipped.lock().unwrap_or_else(|e| e.into_inner()).clone();
        // A cancelled render goes on; one that failed or left something out would only fail again.
        let failed = job != Job::Edit && match &r {
            Ok(_) => left_out.is_some(),
            Err(e) => *e != Error::Cancelled,
        };
        if job == Job::Edit {
            self.left_out = left_out;
        }
        let out = match r {
            Ok(Some(e)) if job != Job::Edit => {
                self.resized = resized(&self.project, &e.project);
                self.project = e.project;
                self.version += 1;
                Ok(vec![])
            }
            Ok(e) => Ok(e.map(|e| self.commit(e)).unwrap_or_default()),
            Err(e) => Err(e),
        };
        self.failed = failed.then(|| self.state()).or(self.failed);
        if self.version != before {
            kept::keep(&self.project);
        }
        if job == Job::Edit {
            self.load_missing();
        }
        Some(out)
    }

    /// The blocks the last render made longer or shorter (an echo's tail, a slower speed): taken once.
    pub fn take_resized(&mut self) -> Vec<Resized> {
        std::mem::take(&mut self.resized)
    }

    /// The block whose effects the last task could not make, and why: given once, not again by every task that tries.
    pub fn take_skipped(&mut self) -> Option<String> {
        let now = self.skipped.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if now == self.said {
            return None;
        }
        self.said = now.clone();
        now
    }

    pub fn can_undo(&self) -> bool {
        !self.is_locked() && (self.history.can_undo() || self.tweak_from.is_some())
    }

    pub fn can_redo(&self) -> bool {
        !self.is_locked() && self.history.can_redo()
    }

    /// `Ok(None)` if there is nothing to undo. Unloaded audio of that step starts loading.
    pub fn undo(&mut self) -> Result<Option<Vec<Change>>> {
        self.unlock()?;
        self.finish_tweak();
        let r = self.history.undo(self.project.clone())?;
        Ok(r.map(|(p, changes)| self.switch(p, changes)))
    }

    pub fn redo(&mut self) -> Result<Option<Vec<Change>>> {
        self.unlock()?;
        self.finish_tweak();
        let r = self.history.redo(self.project.clone())?;
        Ok(r.map(|(p, changes)| self.switch(p, changes)))
    }

    fn switch(&mut self, mut p: Project, changes: Vec<Change>) -> Vec<Change> {
        // A step may hold the unloaded copy of a source another step still has in memory.
        for s in p.sources().into_iter().filter(|s| !s.is_loaded()) {
            if let Some(l) = self.history.loaded(s.id) {
                replace(&mut p, &l);
            }
        }
        self.project = p;
        self.version += 1;
        self.load_missing();
        changes
    }
}

/// The blocks of `new` that start where a block of `old` did, on the same track, and end elsewhere.
fn resized(old: &Project, new: &Project) -> Vec<Resized> {
    let mut out = Vec::new();
    for t in &new.tracks {
        let Some(o) = old.tracks.iter().find(|o| o.id == t.id) else { continue };
        for b in &t.blocks {
            if let Some(ob) = o.blocks.iter().find(|ob| ob.offset == b.offset).filter(|ob| ob.end() != b.end()) {
                out.push((t.id, b.offset, ob.end(), b.end()));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::effects::{self, chain};
    use std::time::Duration;

    #[test]
    fn a_track_keeps_its_colour_for_life_and_a_new_one_takes_the_least_used() {
        let mut ed = Editor::new(Project::from_source(crate::core::edit::tests::ramp(48_000, 2, 1000)), None);
        let colours = |ed: &Editor| ed.project().tracks.iter().map(|t| t.color.unwrap()).collect::<Vec<_>>();
        for at in 1..6 {
            ed.apply(edit::add_track(ed.project(), at)).unwrap();
        }
        assert_eq!(colours(&ed), [0, 1, 2, 3, 4, 0], "each the least used, the first of them on a tie");
        ed.apply(edit::delete_track(ed.project(), 2)).unwrap();
        assert_eq!(colours(&ed), [0, 1, 3, 4, 0], "deleting changes no other track");
        ed.apply(edit::duplicate_track(ed.project(), 0)).unwrap();
        assert_eq!(colours(&ed), [0, 2, 1, 3, 4, 0], "a copy is a new track");
        ed.apply(edit::move_track(ed.project(), 1, 4)).unwrap();
        assert_eq!(colours(&ed), [0, 1, 3, 4, 2, 0], "reordering keeps them");
        ed.tweak(|p| p.tracks[0].name = "Renamed".into()).unwrap();
        ed.end_tweak();
        for _ in 0..4 {
            ed.undo().unwrap();
        }
        assert_eq!(colours(&ed), [0, 1, 2, 3, 4, 0], "undo gives back the deleted track in its colour");
        ed.redo().unwrap();
        assert_eq!(colours(&ed), [0, 1, 3, 4, 0]);
    }
    use crate::core::{
        detect, edit,
        edit::tests::{layout, ramp},
        model::Block,
        render::render,
        session::tests::dir,
    };

    fn wait(ed: &mut Editor) -> Result<Vec<Change>> {
        loop {
            if !ed.is_locked() {
                return Ok(vec![]); // nothing to wait for (e.g. undo found its audio in memory)
            }
            if let Some(r) = ed.poll() {
                if !ed.is_locked() {
                    return r;
                }
                r?;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn export_guard_knows_files_only_undo_and_redo_use() {
        use crate::core::{edit::Clip, model::SourceInfo};
        let d = dir("guard");
        std::fs::create_dir_all(&d).unwrap();
        let (a, b) = (d.join("a.wav"), d.join("b.wav"));
        std::fs::write(&a, b"x").unwrap();
        std::fs::write(&b, b"x").unwrap();
        let with_path = |p: &std::path::Path| Source::new(8000, vec![vec![0.0; 100]], SourceInfo { path: Some(p.to_path_buf()), ..Default::default() });
        let mut ed = Editor::new(Project::from_source(Arc::new(with_path(&a))), None);
        let added = edit::insert_as_track(ed.project(), 0, &Clip::from_source(Arc::new(with_path(&b))), "b", &TaskCtl::default()).unwrap();
        ed.apply(added).unwrap();
        assert!(ed.check_target(&b).is_err());
        ed.undo().unwrap(); // b.wav is now only in the redo step
        assert!(ed.project().sources().len() == 1);
        assert!(ed.check_target(&b).is_err(), "redo still needs b.wav");
        assert!(ed.check_target(&d.join("c.wav")).is_ok());
        // C9: a file an instrument of the song plays as its sample.
        std::fs::write(d.join("c.wav"), b"x").unwrap();
        let id = Samples::global().intern(&crate::core::instrument::sample::SampleRef { path: d.join("c.wav"), rate: 48_000, channels: 1, start: 0, end: 1 });
        ed.tweak(|p| p.tracks[0].instrument.sound.pick_sample(id)).unwrap();
        assert!(ed.check_target(&d.join("c.wav")).is_err());
        std::fs::remove_file(d.join("c.wav")).unwrap();
        session::clear(&d);
    }

    #[test]
    fn track_ops_and_settings_are_one_undo_step_each() {
        let mut ed = Editor::new(Project::from_source(ramp(48_000, 2, 10_000)), None);
        let snap = |ed: &Editor| ed.project().tracks.iter().map(|t| format!("{} {} {} {} {}", t.name, t.mute, t.solo, t.volume_db, t.pan)).collect::<Vec<_>>();
        let mut seen = vec![snap(&ed)];
        ed.apply(edit::add_track(ed.project(), 1)).unwrap();
        seen.push(snap(&ed));
        ed.apply(edit::duplicate_track(ed.project(), 0)).unwrap();
        seen.push(snap(&ed));
        ed.apply(edit::move_track(ed.project(), 2, 0)).unwrap();
        seen.push(snap(&ed));
        // A slider drag: many values, one step.
        for db in [-1.0, -2.5, -4.0] {
            ed.tweak(|p| p.tracks[1].volume_db = db).unwrap();
        }
        ed.end_tweak();
        seen.push(snap(&ed));
        for f in [|p: &mut Project| p.tracks[0].mute = true, |p: &mut Project| p.tracks[2].solo = true, |p: &mut Project| p.tracks[0].name = "Voice".into(), |p: &mut Project| p.tracks[2].pan = -0.5] {
            ed.tweak(f).unwrap();
            ed.end_tweak();
            seen.push(snap(&ed));
        }
        // Back where it started: no step.
        ed.tweak(|p| p.tracks[1].pan = 0.3).unwrap();
        ed.tweak(|p| p.tracks[1].pan = 0.0).unwrap();
        ed.end_tweak();
        // An edit in one track.
        let (e, _) = edit::cut(ed.project(), 2, 0..1000);
        ed.apply(e).unwrap();
        assert_eq!(ed.project().tracks.iter().map(|t| t.len()).collect::<Vec<_>>(), [0, 10_000, 9000]);
        seen.push(snap(&ed));
        ed.apply(edit::delete_track(ed.project(), 0)).unwrap();
        // A drag still going when Ctrl+Z comes: it is ended, then undone first.
        ed.tweak(|p| p.tracks[0].volume_db = 6.0).unwrap();
        ed.undo().unwrap();
        assert_eq!(ed.project().tracks.len(), 2, "the drag was undone, not the delete");
        ed.undo().unwrap();
        seen.pop(); // the cut changed audio, not settings
        assert_eq!(ed.project().tracks.len(), 3);
        ed.undo().unwrap();
        while let Some(want) = seen.pop() {
            assert_eq!(snap(&ed), want);
            if seen.is_empty() {
                break;
            }
            ed.undo().unwrap();
        }
        assert!(!ed.can_undo(), "one step per change");
        ed.tweak(|_| {}).unwrap();
        ed.end_tweak();
        assert!(!ed.can_undo(), "a tweak that changes nothing adds no step");
        assert!(ed.redo().unwrap().is_some());
    }

    #[test]
    fn edits_undo_redo_and_lock() {
        let p = Project::from_source(ramp(48_000, 2, 10_000));
        let original = render(&p, 0..10_000);
        let mut ed = Editor::new(p, None);
        let (e, clip) = edit::cut(ed.project(), 0, 1000..3000);
        assert_eq!(ed.apply(e).unwrap(), vec![Change::Remove(1000..3000)]);
        ed.run("paste", move |p, ctl| edit::insert(&p, 0, 8000, &clip, ctl).map(Some)).unwrap();
        assert!(ed.is_locked());
        assert_eq!(ed.undo(), Err(Error::Locked));
        assert_eq!(wait(&mut ed).unwrap(), vec![Change::Move { from: 8000..8001, to: 10_000 }]);
        assert_eq!(ed.project().len(), 10_000);
        ed.undo().unwrap().unwrap();
        assert_eq!(ed.undo().unwrap().unwrap(), vec![Change::Insert { at: 1000, len: 2000 }]);
        assert_eq!(layout(ed.project()), vec![(0, 0, 10_000)]);
        assert_eq!(render(ed.project(), 0..10_000), original);
        assert_eq!(ed.undo().unwrap(), None);
        ed.redo().unwrap().unwrap();
        assert_eq!(ed.project().len(), 8000);
    }

    #[test]
    fn every_clean_up_tool_is_one_undo_step() {
        let p = Project::from_source(ramp(48_000, 2, 20_000));
        let original = render(&p, 0..20_000);
        let mut ed = Editor::new(p, None);
        let undo_once = |ed: &mut Editor, what: &str| {
            assert!(ed.can_undo(), "{what}");
            ed.undo().unwrap().unwrap();
            settle(ed);
            assert!(!ed.can_undo(), "{what}: one step");
            assert_eq!(render(ed.project(), 0..20_000), original, "{what}");
        };
        for &e in effects::EFFECTS.iter().filter(|e| e.timing() == effects::Timing::Same) {
            ed.set_fx(&[(0, 0)], |f| chain::add(f, e.key(), &if e.key() == "eq" { vec![6.0; 3] } else { effects::defaults(e) }, 48_000)).unwrap();
            settle(&mut ed);
            assert_ne!(render(ed.project(), 0..20_000)[0], original[0], "{} changed something", e.name());
            assert_eq!(ed.project().plays_mono(), e.makes_mono());
            undo_once(&mut ed, e.name());
        }
        let e = detect::cut_silences(ed.project(), 0, &[1000..3000, 8000..9000], 0);
        ed.apply(e).unwrap();
        assert_eq!(ed.project().len(), 17_000);
        undo_once(&mut ed, "cut silences");
        ed.set_fx(&[(0, 0)], |f| f.chain.add_clicks([(500, 510), (7000, 7010)])).unwrap();
        settle(&mut ed);
        assert_eq!(ed.project().len(), 20_000);
        assert_ne!(render(ed.project(), 0..20_000), original);
        undo_once(&mut ed, "repair clicks");
    }

    #[test]
    fn imported_sound_goes_in_at_the_playhead_as_one_undo_step() {
        // As a link or video import does: a decoded source inserted at the playhead by a task.
        let p = Project::from_source(ramp(48_000, 2, 10_000));
        let original = render(&p, 0..10_000);
        let mut ed = Editor::new(p, None);
        let link = Arc::new(Source::new(48_000, vec![vec![0.5; 3000]; 2], Default::default()));
        ed.run("Adding", move |p, ctl| edit::insert(&p, 0, 4000, &edit::Clip::from_source(link), ctl).map(Some)).unwrap();
        assert_eq!(wait(&mut ed).unwrap(), vec![Change::Move { from: 4000..4001, to: 7000 }]);
        assert_eq!((layout(ed.project()), ed.project().tracks[1].blocks[0].offset), (vec![(0, 0, 10_000)], 4000));
        ed.undo().unwrap().unwrap();
        assert!(!ed.can_undo());
        assert_eq!(render(ed.project(), 0..10_000), original);
    }

    #[test]
    fn block_moved_to_another_track_is_one_undo_step() {
        let mut ed = Editor::new(Project::from_source(ramp(48_000, 2, 10_000)), None);
        ed.apply(edit::add_track(ed.project(), 1)).unwrap();
        let (e, landed) = edit::move_block_to(ed.project(), 0, 0, 1, 2000, false).unwrap();
        ed.apply(e).unwrap();
        let lens = |ed: &Editor| ed.project().tracks.iter().map(|t| t.len()).collect::<Vec<_>>();
        assert_eq!((landed, lens(&ed)), (vec![(ed.project().tracks[1].id, 2000..12_000)], vec![0, 12_000]));
        ed.undo().unwrap().unwrap();
        assert_eq!((lens(&ed), layout(ed.project())), (vec![10_000, 0], vec![(0, 0, 10_000)]));
        ed.redo().unwrap().unwrap();
        assert_eq!(lens(&ed), [0, 12_000]);
    }

    #[test]
    fn deleting_a_gap_shifts_only_its_track_and_is_one_undo_step() {
        let src = ramp(48_000, 1, 10_000);
        let mut p = Project::from_source(src.clone());
        p.tracks[0].blocks = vec![
            Block { offset: 0, source: src.clone(), start: 0, len: 1000, fx: None, name: None },
            Block { offset: 2000, source: src.clone(), start: 5000, len: 1000, fx: None, name: None },
            Block { offset: 4000, source: src, start: 8000, len: 1000, fx: None, name: None },
        ];
        let mut ed = Editor::new(p, None);
        ed.apply(edit::add_track(ed.project(), 1)).unwrap();
        ed.apply(edit::delete(ed.project(), 0, 1000..2000)).unwrap();
        assert_eq!(layout(ed.project()), vec![(0, 0, 1000), (1000, 5000, 1000), (3000, 8000, 1000)]);
        assert!(ed.project().tracks[1].blocks.is_empty());
        ed.undo().unwrap().unwrap();
        assert_eq!(layout(ed.project()), vec![(0, 0, 1000), (2000, 5000, 1000), (4000, 8000, 1000)]);
    }

    #[test]
    fn effect_then_session_roundtrip_with_history() {
        let d = dir("editor");
        let p = Project::from_source(ramp(48_000, 2, 40_000)); // 320 kB
        let original = render(&p, 0..40_000);
        let mut ed = Editor::new(p, Some(d.clone()));
        ed.history = History::new(100_000);
        let husk = Arc::new(ed.project().tracks[0].blocks[0].source.with_data(Vec::new()));
        let (e, _) = edit::cut(ed.project(), 0, 0..1000);
        ed.apply(e).unwrap();
        let cut = render(ed.project(), 0..39_000);
        ed.set_fx(&[(0, 0)], |f| f.chain.set("normalize", vec![-6.0])).unwrap();
        settle(&mut ed);
        let louder = render(ed.project(), 0..39_000);
        assert_ne!(louder, cut);
        // Pasting the unloaded original, as the clipboard holds it after the effect, reads it back.
        let ins = edit::insert(ed.project(), 0, 50_000, &edit::Clip::from_source(husk), &TaskCtl::default()).unwrap();
        ed.apply(ins).unwrap();
        assert!(ed.is_loading());
        wait(&mut ed).unwrap();
        assert_eq!(render(ed.project(), 50_000..90_000), original);
        ed.undo().unwrap();
        let ui = UiState { name: "x".into(), playhead: 77, ..Default::default() };
        ed.save_session(&ui).unwrap();
        drop(ed);

        let (mut ed, back_ui) = Editor::restore(d.clone()).unwrap().unwrap();
        assert_eq!(back_ui, ui);
        assert!(ed.is_loading());
        wait(&mut ed).unwrap();
        assert_eq!(render(ed.project(), 0..39_000), louder);
        ed.undo().unwrap().unwrap();
        wait(&mut ed).unwrap();
        assert_eq!(render(ed.project(), 0..39_000), cut, "undo after restart gives the exact samples");
        ed.undo().unwrap().unwrap();
        wait(&mut ed).unwrap();
        assert_eq!(render(ed.project(), 0..40_000), original);
        ed.redo().unwrap().unwrap();
        ed.redo().unwrap().unwrap();
        wait(&mut ed).unwrap();
        assert_eq!(render(ed.project(), 0..39_000), louder);
        drop(ed);
        session::clear(&d);
        assert!(!d.exists());
        assert!(Editor::restore(d).unwrap().is_none());
    }

    fn settle(ed: &mut Editor) {
        while ed.is_rendering() || ed.is_locked() {
            let _ = ed.poll();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn sine(n: usize) -> Arc<Source> {
        crate::core::effects::chain_tests::sine(n)
    }

    /// A render that always fails is tried once per change, not twice a second for ever.
    #[test]
    fn a_render_that_fails_is_not_tried_again() {
        // At 100 Hz the rounding of Speed's rate is far more than what is padded: it can't be made.
        let mut ed = Editor::new(Project::from_source(Arc::new(Source::new(100, vec![vec![0.1; 10_000]], Default::default()))), None);
        assert!(ed.set_fx(&[(0, 0)], |f| f.chain.set("speed", vec![0.996])).unwrap());
        settle(&mut ed);
        assert!(ed.take_skipped().is_some());
        let version = ed.version();
        for _ in 0..3 {
            ed.rerender_stale();
            assert!(!ed.is_rendering() && !ed.is_locked());
        }
        // An export leaves it out and says so each time.
        for _ in 0..2 {
            ed.run("Saving", |_, _| Ok(None)).unwrap();
            settle(&mut ed);
            assert!(ed.left_out.is_some());
        }
        assert_eq!(ed.version(), version, "nothing new to save");
        assert!(ed.set_fx(&[(0, 0)], |f| f.chain.set("speed", vec![1.5])).unwrap());
        settle(&mut ed);
        assert!(ed.project().tracks[0].blocks[0].source.fx_key.is_some(), "a change is tried");
    }

    #[test]
    fn effects_are_one_undo_step_each_and_a_knob_drag_renders_after_release() {
        let mut ed = Editor::new(Project::from_source(sine(24_000)), None);
        assert!(ed.set_fx(&[(0, 0)], |f| f.chain.set("echo", vec![40.0])).unwrap());
        settle(&mut ed);
        let first = ed.project().tracks[0].blocks[0].source.clone();
        assert!(first.fx_key.is_some() && first.is_loaded());
        // A drag on the Echo knob: many values, the block keeps playing its last sound, one step, one render after the release.
        let mut last = first.clone();
        for v in [50.0, 60.0, 70.0, 80.0] {
            assert!(ed.tweak_fx(&[(0, 0)], |f| f.chain.set("echo", vec![v])).unwrap());
            assert!(!ed.is_rendering(), "nothing renders while the knob is held");
            last = ed.project().tracks[0].blocks[0].source.clone();
            assert!(Arc::ptr_eq(&last, &first), "the previous sound plays");
        }
        ed.end_tweak();
        assert!(ed.is_rendering());
        settle(&mut ed);
        let now = ed.project().tracks[0].blocks[0].source.clone();
        assert!(!Arc::ptr_eq(&now, &last) && now.fx_key.as_ref().unwrap().chain[0].values == vec![80.0]);
        // The volume is a mix: heard at once, nothing to render.
        assert!(ed.tweak_fx(&[(0, 0)], |f| f.mix.volume_db = Some(crate::core::effects::chain::MixStep { value: -6.0, on: true })).unwrap());
        ed.end_tweak();
        assert!(!ed.is_rendering());
        // Steps: add, drag, volume.
        ed.undo().unwrap();
        ed.undo().unwrap();
        settle(&mut ed);
        assert_eq!(ed.project().tracks[0].blocks[0].fx.as_ref().unwrap().chain.get("echo").unwrap().values, vec![40.0]);
        ed.undo().unwrap();
        assert!(ed.project().tracks[0].blocks[0].fx.is_none());
        assert!(!ed.can_undo(), "three steps");
        ed.redo().unwrap();
        ed.redo().unwrap();
        ed.redo().unwrap();
        settle(&mut ed);
        let b = &ed.project().tracks[0].blocks[0];
        assert_eq!((b.fx.as_ref().unwrap().mix.volume_db.is_some(), b.source.fx_key.as_ref().unwrap().chain[0].values.clone()), (true, vec![80.0]));
    }

    #[test]
    fn an_edit_during_a_render_cancels_it_and_its_result_is_not_committed() {
        // 30 s of audio with a reverb: the render is slow enough to still be running when the edit comes.
        let mut ed = Editor::new(Project::from_source(sine(48_000 * 30)), None);
        ed.set_fx(&[(0, 0)], |f| f.chain.set("reverb", vec![50.0])).unwrap();
        assert!(ed.is_rendering());
        let v = ed.version();
        ed.apply(edit::add_track(ed.project(), 1)).unwrap();
        assert!(ed.version() > v);
        assert_eq!(ed.project().tracks.len(), 2, "the edit kept");
        // The render starts again from the new state and lands once.
        assert!(ed.is_rendering());
        settle(&mut ed);
        let b = &ed.project().tracks[0].blocks[0];
        assert!(b.source.fx_key.is_some() && ed.project().tracks.len() == 2, "the result is on top of the edit, not instead of it");
    }

    #[test]
    fn a_cache_that_history_unloaded_is_made_again_on_undo_with_the_same_samples() {
        let mut ed = Editor::new(Project::from_source(sine(24_000)), None);
        ed.history = History::new(1);
        ed.set_fx(&[(0, 0)], |f| f.chain.set("echo", vec![40.0])).unwrap();
        settle(&mut ed);
        let a = render(ed.project(), 0..ed.project().len());
        ed.set_fx(&[(0, 0)], |f| f.chain.set("echo", vec![90.0])).unwrap();
        settle(&mut ed);
        assert_ne!(render(ed.project(), 0..ed.project().len()), a);
        ed.undo().unwrap();
        settle(&mut ed);
        assert_eq!(render(ed.project(), 0..ed.project().len()), a, "the same key gives the same samples");
    }

    #[test]
    fn a_recording_that_only_exists_under_an_effect_survives_a_restart() {
        let d = dir("fx-recording");
        let rec = Arc::new(Source::new(48_000, vec![(0..24_000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect()], crate::core::model::SourceInfo { name: "take".into(), codec: "recording".into(), ..Default::default() }));
        let mut ed = Editor::new(Project::from_source(rec), Some(d.clone()));
        ed.set_fx(&[(0, 0)], |f| {
            f.chain.set("drive", vec![60.0]);
            f.mix.fade_out = Some(crate::core::effects::chain::MixStep { value: 2400, on: true });
        })
        .unwrap();
        settle(&mut ed);
        // The block plays the cache now: the recording itself is only the audio under the effect.
        let dry_id = ed.project().tracks[0].blocks[0].dry().id;
        assert_ne!(dry_id, ed.project().tracks[0].blocks[0].source.id);
        let before = render(ed.project(), 0..ed.project().len());
        ed.save_session(&UiState::default()).unwrap();
        assert!(d.join(format!("src-{dry_id}.f32")).is_file(), "its raw copy is written and not collected");
        drop(ed);
        let (mut ed, _) = Editor::restore(d.clone()).unwrap().unwrap();
        settle(&mut ed);
        let b = &ed.project().tracks[0].blocks[0];
        assert!(b.fx.is_some() && b.source.is_loaded() && b.source.fx_key.is_some());
        assert_eq!(render(ed.project(), 0..ed.project().len()), before, "the same samples after a restart");
        drop(ed);
        session::clear(&d);
    }

    /// D12: an edit made while the takes are rendered keeps the ones that are finished.
    #[test]
    fn takes_rendered_before_an_edit_are_kept() {
        let _one = crate::core::task::heavy();
        use crate::core::instrument::{params::index, Note, Sound};
        let rate = 48_000;
        let mut p = Project { sample_rate: rate, channels: 2, tracks: Vec::new(), ..Default::default() };
        // A short take, then long ones that are still being made when the edit comes.
        for secs in [1u64, 300, 300, 300] {
            let notes = (0..secs * 4).map(|n| Note { start: n * 12_000, len: 11_000, key: 60, velocity: 100, bend: Default::default() }).collect();
            let mut t = crate::core::model::Track::new("Keys", vec![render::test_block(rate, 2, 0, secs * rate as u64, notes, Sound::default())]);
            t.instrument.sound.set(index("shape"), 0.4);
            p.tracks.push(t);
        }
        let mut ed = Editor::new(p, None);
        ed.rerender_stale();
        while ed.ready.lock().unwrap().is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let made = ed.ready.lock().unwrap()[0].2.clone();
        assert!(ed.is_rendering(), "the long takes are not finished");
        ed.tweak(|p| p.tracks[3].name = "Other".into()).unwrap();
        assert!(Arc::ptr_eq(&ed.project().tracks[0].blocks[0].source, &made) && made.is_loaded());
    }
}

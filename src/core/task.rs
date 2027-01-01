//! Background task runner: every heavy job (decode, effect, export) runs on a worker thread
//! with a progress value (0..1), a cancel flag and a result channel.

use super::{log, Error, Result};
use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    mpsc, Arc, Mutex,
};

/// Shared between the job and whoever watches it.
pub struct TaskCtl {
    progress: AtomicU32,
    cancel: Arc<AtomicBool>,
    /// (start, share) of the part of the job running now: `set_progress` maps 0..1 into it.
    span: Mutex<(f32, f32)>,
    /// Tests: the job stays at its next `check` once its progress is this far (`HOLD_MAX` at most).
    #[cfg(test)]
    hold: Arc<AtomicU32>,
}

/// A test that waits for the job it holds would wait for ever.
#[cfg(test)]
const HOLD_MAX: std::time::Duration = std::time::Duration::from_secs(60);

impl Default for TaskCtl {
    fn default() -> Self {
        TaskCtl { progress: AtomicU32::new(0), cancel: Arc::default(), span: Mutex::new((0.0, 1.0)), #[cfg(test)] hold: Arc::new(AtomicU32::new(f32::INFINITY.to_bits())) }
    }
}

impl TaskCtl {
    /// The control of a part of the job that runs beside the others: cancelled (and held, in a test) with it, its progress its own.
    pub fn beside(&self) -> TaskCtl {
        TaskCtl { cancel: self.cancel.clone(), #[cfg(test)] hold: self.hold.clone(), ..TaskCtl::default() }
    }

    pub fn set_progress(&self, p: f32) {
        let (start, share) = *self.span.lock().unwrap_or_else(|e| e.into_inner());
        self.progress.store((start + p.clamp(0.0, 1.0) * share).to_bits(), Ordering::Relaxed);
    }

    /// Part `i` of `n` equal parts of the job starts: its 0..1 progress fills that part.
    pub fn set_part(&self, i: usize, n: usize) {
        let n = n.max(1) as f32;
        *self.span.lock().unwrap_or_else(|e| e.into_inner()) = (i as f32 / n, 1.0 / n);
        self.set_progress(0.0);
    }

    pub fn progress(&self) -> f32 {
        f32::from_bits(self.progress.load(Ordering::Relaxed))
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// `Err(Cancelled)` once cancel was requested: call it in job loops with `?`.
    pub fn check(&self) -> Result<()> {
        #[cfg(test)]
        self.wait_while_held();
        if self.is_cancelled() { Err(Error::Cancelled) } else { Ok(()) }
    }
}

#[cfg(test)]
impl TaskCtl {
    fn held(&self) -> bool {
        self.progress() >= f32::from_bits(self.hold.load(Ordering::Relaxed)) && !self.is_cancelled()
    }

    fn wait_while_held(&self) {
        let start = std::time::Instant::now();
        while self.held() {
            if start.elapsed() > HOLD_MAX {
                self.hold.store(f32::INFINITY.to_bits(), Ordering::Relaxed);
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

/// Tests that fill the memory or every core by themselves take turns: side by side they only measure the machine.
#[cfg(test)]
pub(crate) fn heavy() -> std::sync::MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

/// A job works below the window and the sound: on a slow PC a long decode must not take the CPU the screen needs.
/// Not in tests: next to a build that takes every core, Windows hardly ever runs a thread below the others.
pub(crate) fn lower_priority() {
    #[cfg(all(windows, not(test)))]
    // SAFETY: only sets the priority of the calling thread.
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

pub struct Task<T> {
    label: String,
    ctl: Arc<TaskCtl>,
    rx: mpsc::Receiver<Result<T>>,
}

impl<T: Send + 'static> Task<T> {
    /// Starts `job` on a new worker thread. A panic in the job becomes an error result.
    pub fn spawn(label: impl Into<String>, job: impl FnOnce(&TaskCtl) -> Result<T> + Send + 'static) -> Self {
        let label = label.into();
        let ctl = Arc::new(TaskCtl::default());
        let (tx, rx) = mpsc::channel();
        let c = ctl.clone();
        let name = label.clone();
        #[cfg(test)] // the folder a test keeps its takes in is its thread's
        let kept = super::kept::dir();
        std::thread::spawn(move || {
            #[cfg(test)]
            super::kept::TEST_DIR.with(|d| *d.borrow_mut() = kept);
            lower_priority();
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&c)))
                .unwrap_or_else(|_| Err(Error::Msg(format!("{name} failed: internal error (see log)"))));
            if let Err(e) = &r
                && *e != Error::Cancelled
            {
                log::line(&format!("task '{name}': {e}"));
            }
            let _ = tx.send(r);
        });
        Task { label, ctl, rx }
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn progress(&self) -> f32 {
        self.ctl.progress()
    }

    pub fn cancel(&self) {
        self.ctl.cancel();
    }

    /// Tests: the job stays where it is from `progress` on (`f32::INFINITY`: it goes on). Says whether it was still held.
    #[cfg(test)]
    pub fn hold(&self, progress: f32) -> bool {
        let held = self.ctl.held();
        self.ctl.hold.store(progress.to_bits(), Ordering::Relaxed);
        held
    }

    /// The result once the job has finished, without blocking.
    pub fn try_result(&self) -> Option<Result<T>> {
        match self.rx.try_recv() {
            Ok(r) => Some(r),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(Error::Msg(format!("{} stopped unexpectedly", self.label)))),
        }
    }

    pub fn wait(self) -> Result<T> {
        self.rx.recv().unwrap_or_else(|_| Err(Error::Msg(format!("{} stopped unexpectedly", self.label))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_fill_their_share() {
        let c = TaskCtl::default();
        c.set_progress(0.5);
        assert_eq!(c.progress(), 0.5);
        c.set_part(2, 4);
        c.set_progress(0.5);
        assert_eq!(c.progress(), 0.625);
    }

    #[test]
    fn progress_cancel_and_panic() {
        let t = Task::spawn("count", |ctl| {
            ctl.set_progress(0.5);
            loop {
                ctl.check()?;
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        });
        while t.progress() == 0.0 {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(t.try_result().is_none());
        t.cancel();
        assert_eq!(t.wait(), Err::<(), _>(Error::Cancelled));
        assert_eq!(Task::spawn("ok", |_| Ok(5)).wait(), Ok(5));
        let p: Task<()> = Task::spawn("boom", |_| panic!("test panic"));
        assert!(matches!(p.wait(), Err(Error::Msg(_))));
    }
}

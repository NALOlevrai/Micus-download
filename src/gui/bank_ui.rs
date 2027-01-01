//! The recorded instruments in the window: the one download of the bank (a task of its own, never behind a blocked
//! window: playing goes on), what the song needs decoded, and the blocks rendered with the oscillator meanwhile.

use super::{friendly, App};
use crate::core::{
    instrument::{
        bank::{self, Bank, State},
        gm,
    },
    task::Task,
    Error,
};
use std::{collections::BTreeSet, time::{Duration, Instant}};

/// How often the song's instruments are looked at again.
const EVERY: Duration = Duration::from_millis(500);

pub struct BankState {
    /// The download, and when it started.
    pub task: Option<(Task<()>, Instant)>,
    /// The last download failed or was cancelled: the next pick or song tries again, not every frame.
    failed: bool,
    next: Instant,
    /// The tracks of the song last looked at: other tracks mean another song, which asks again.
    tracks: Vec<u64>,
    /// The file was replaced once because it was not a SoundFont: a second time would loop on 40 MB downloads.
    refetched: bool,
    /// Instruments the status line already said can't be read.
    warned: Vec<u8>,
    /// Tests: how many downloads were started (they never reach the network).
    #[cfg(test)]
    pub downloads: usize,
}

impl Default for BankState {
    fn default() -> Self {
        BankState { task: None, failed: false, next: Instant::now(), tracks: Vec::new(), refetched: false, warned: Vec::new(), #[cfg(test)] downloads: 0 }
    }
}

/// The download; tests never reach the network: theirs fails at once.
#[cfg(not(test))]
fn download_job(ctl: &crate::core::task::TaskCtl) -> crate::core::Result<()> {
    bank::download(ctl)
}

#[cfg(test)]
fn download_job(_: &crate::core::task::TaskCtl) -> crate::core::Result<()> {
    Err(Error::Msg("Can't download the instruments. Check the internet connection (test).".into()))
}

impl App {
    /// A pick or a song asks for the instruments: look now, and try the download again if it had failed.
    pub(super) fn bank_retry(&mut self) {
        self.bank.failed = false;
        self.bank.next = Instant::now();
    }

    /// A raw instrument of the list: the track takes `value` (one undo step), Source, Filter and Envelope go neutral, no preset's name.
    pub(super) fn pick_instrument(&mut self, value: u8) {
        self.bank_retry();
        let set = |ins: &mut crate::core::instrument::Instrument| {
            ins.preset.clear();
            ins.sound.pick_instrument(value);
        };
        match self.instr.list {
            Some(_) => self.try_sound(set),
            None => self.edit_instrument(true, set),
        }
    }

    /// Once a frame: ends the download, and (twice a second) asks for what the song's tracks play, starts the download
    /// when the file is missing, and renders again the blocks that hold the oscillator in place of an instrument that is ready now.
    pub(super) fn bank_frame(&mut self) {
        if let Some((t, _)) = &self.bank.task
            && let Some(r) = t.try_result()
        {
            self.bank.task = None;
            match r {
                Ok(()) => {
                    Bank::global().forget_failures();
                    self.bank_retry();
                }
                Err(e) => {
                    self.bank.failed = true;
                    self.set_status(if e == Error::Cancelled { "Download of the instruments cancelled.".to_string() } else { friendly(&e) });
                }
            }
        }
        if Instant::now() < self.bank.next {
            return;
        }
        self.bank.next = Instant::now() + EVERY;
        let Some(d) = &mut self.doc else { return };
        let p = d.ed.project();
        let tracks: Vec<u64> = p.tracks.iter().map(|t| t.id).collect();
        let needed: BTreeSet<u8> = p.sounds().map(|s| s.instrument()).collect();
        let bank = Bank::global();
        if self.bank.tracks != tracks {
            self.bank.tracks = tracks;
            self.bank.failed = false;
        }
        let mut missing = false;
        for slot in needed.into_iter().filter(|s| *s != 0) {
            match bank.want(slot) {
                State::Missing => missing = true,
                State::Failed if !self.bank.warned.contains(&slot) => {
                    self.bank.warned.push(slot);
                    self.status = Some((format!("Can't read {} from the instruments file.", gm::name(slot as f32)), Instant::now()));
                }
                _ => {}
            }
        }
        d.ed.rerender_stale();
        // A file that is not a SoundFont is replaced by a fresh download (unless it is the one `MICUS_BANK` points to).
        if bank.damaged() && std::env::var_os("MICUS_BANK").is_none() && !self.bank.refetched {
            self.bank.refetched = true;
            let _ = std::fs::remove_file(bank.path());
            bank.forget_failures();
            self.bank.failed = false;
            self.set_status("The instruments file was damaged: downloading it again.");
            return;
        }
        if missing && self.bank.task.is_none() && !self.bank.failed {
            #[cfg(test)]
            {
                self.bank.downloads += 1;
            }
            self.bank.task = Some((Task::spawn(format!("Downloading the instruments ({} MB)", bank::BYTES / 1_000_000), download_job), Instant::now()));
        }
    }
}

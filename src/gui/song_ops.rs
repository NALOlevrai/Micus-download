//! What the songs do: open the last one, new, switch, rename, delete, `.micus` in and out, relink a
//! missing sound. Every way out of a song first waits for its autosave, so a song never loses data
//! on a switch, a rename or a close.

use super::{file_name, friendly, is_pack, log, session, songs, sys, App, Doc, Then, TaskKind};
use crate::core::{
    decode,
    edit::Edit,
    editor::Editor,
    err,
    model::{Project, Source},
    pack,
    task::Task,
    Error, Result,
};
use eframe::egui;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Instant, SystemTime},
};

/// What Explorer is asked to show: a file selected in its folder, a folder opened, and for something that is gone the folder it was in.
fn explorer_arg(p: &Path) -> String {
    if p.is_file() {
        return format!("/select,\"{}\"", p.display());
    }
    let folder = if p.is_dir() { Some(p) } else { p.parent() };
    format!("\"{}\"", folder.unwrap_or(p).display())
}

/// A song the app may open by itself: its folder can be written, so its autosave will hold.
fn usable(song: &Path) -> bool {
    songs::writable(song).is_ok()
}

#[cfg(test)]
#[test]
fn a_song_is_judged_by_its_own_folder() {
    // A file in a writable folder: the parent can be written, the "song" cannot.
    let file = std::env::temp_dir().join("micus-usable-test");
    std::fs::write(&file, "").unwrap();
    assert!(!usable(&file) && usable(&std::env::temp_dir()));
    let _ = std::fs::remove_file(file);
}

impl App {
    /// The open song's name (its folder), "" with none.
    pub(super) fn song_name(&self) -> String {
        self.session.as_deref().map(file_name).unwrap_or_default()
    }

    /// The old single session (`%LOCALAPPDATA%\Micus\session`) becomes the song "Previous session".
    pub(super) fn adopt_old_session(&mut self, old: &Path) {
        let Some(root) = &self.songs_root else { return };
        match songs::adopt_old_session(old, root) {
            Ok(Some(dir)) => {
                self.settings.last_song = Some(file_name(&dir));
                self.save_settings();
            }
            Ok(None) => {}
            Err(e) => {
                log::line(&format!("songs: {e}"));
                self.set_status(friendly(&e));
            }
        }
    }

    /// The Music songs folder when it can be written, else Micus' own. Chosen before anything is put in it.
    pub(super) fn choose_songs_folder(&mut self) {
        if let Some(Err(e)) = self.songs_root.as_deref().map(songs::writable) {
            self.use_fallback(&e.to_string());
        }
    }

    /// Opens the song of the last run, else the newest one, else a new blank song. A song that cannot be
    /// read is set aside (kept, never deleted) and the next one is tried.
    pub(super) fn open_last_song(&mut self) {
        self.choose_songs_folder();
        let Some(root) = self.songs_root.clone() else { return };
        // The last song's name can be in both folders: the one saved last.
        let last = self.settings.last_song.as_ref().and_then(|n| {
            let both = [Some(&root), self.songs_other.as_ref()].into_iter().flatten().map(|r| r.join(n)).filter(|d| d.is_dir() && usable(d));
            both.max_by_key(|d| std::fs::metadata(d.join(session::INDEX)).and_then(|m| m.modified()).ok())
        });
        let mut tries: Vec<PathBuf> = last.into_iter().collect();
        for s in self.all_songs(None) {
            if !tries.contains(&s.dir) && usable(&s.dir) {
                tries.push(s.dir);
            }
        }
        for dir in tries {
            match self.load_song(dir.clone()) {
                Ok(()) => return,
                Err(e) => {
                    log::line(&format!("song: can't open {}: {e}", dir.display()));
                    self.song_failed(&dir, &e);
                }
            }
        }
        self.create_blank();
    }

    /// Makes song folder `dir` the open one. On an error the open song stays open and nothing moved.
    fn load_song(&mut self, dir: PathBuf) -> Result<()> {
        let name = file_name(&dir);
        match Editor::restore(dir.clone())? {
            Some((ed, ui)) => {
                let mut d = Doc::restored(ed, ui, &name, self.settings.last_export_folder.as_deref());
                let repaired = d.ed.repaired.take();
                self.install(d, dir, true);
                if let Some(what) = repaired {
                    self.saved = None; // written again without what was left out
                    self.set_status(what);
                }
            }
            None => {
                let d = self.blank_doc(&name);
                self.install(d, dir, false);
            }
        }
        self.recover_takes();
        self.recover_note_takes();
        Ok(())
    }

    /// `doc` is now the open song, in `dir`. `restored`: it comes from disk, so it is saved as it stands.
    fn install(&mut self, doc: Doc, dir: PathBuf, restored: bool) {
        if self.doc.as_ref().is_some_and(|d| d.temp)
            && let Some(old) = self.session.as_ref().filter(|o| **o != dir)
        {
            let _ = std::fs::remove_dir(old); // a blank song's empty folder
        }
        self.player.pause();
        self.sfx.stop();
        self.player.set_project(None, &[]);
        if !doc.temp {
            self.player.set_project(Some(self.hush.heard(&doc.ed)), &[]);
        }
        self.saved = restored.then(|| (doc.ed.version(), doc.ui_state()));
        self.restoring = restored;
        self.play_wait = false;
        self.doc = Some(doc);
        self.session = Some(dir.clone());
        self.clip = None; // its sounds belong to the song it was copied in
        self.drop_phrase(); // so was this
        self.clip_seq = None;
        self.pending_insert = None;
        self.save_failed = false;
        self.save_due = None;
        self.rename = None;
        self.settings.last_song = Some(file_name(&dir));
        self.save_settings();
        self.songs_dirty = true;
    }

    /// A blank song: no sound yet, nothing to autosave. It stands in until the first sound arrives.
    pub(super) fn blank_doc(&self, name: &str) -> Doc {
        let project = Project { sample_rate: 48_000, channels: 2, tracks: Vec::new(), ..Default::default() };
        let mut d = Doc::new(project, name.into(), self.settings.last_export_folder.as_deref(), None);
        d.export.name = name.into();
        d.export.format = "wav";
        d.temp = true;
        d
    }

    /// The blank stand-in again (a recording that came to nothing, or failed).
    pub(super) fn blank_again(&mut self) {
        if self.doc.as_ref().is_some_and(|d| d.temp) {
            self.doc = Some(self.blank_doc(&self.song_name()));
        }
    }

    /// A new blank song in its own folder, now.
    pub(super) fn create_blank(&mut self) {
        let Some(root) = self.songs_root.clone() else { return };
        let name = songs::auto_name();
        let made = songs::create(&root, &name).or_else(|e| {
            self.use_fallback(&e.to_string());
            songs::create(self.songs_root.as_deref().unwrap_or(&root), &name)
        });
        match made {
            Ok(dir) => {
                let d = self.blank_doc(&file_name(&dir));
                self.install(d, dir, false);
            }
            Err(e) => {
                log::line(&format!("songs: {e}"));
                self.error("Can't create a song", &e);
                // Still something to work in: with no folder its autosave fails, so closing asks (see `autosave`).
                if self.doc.is_none() {
                    self.doc = Some(self.blank_doc(&name));
                }
            }
        }
    }

    /// The songs folder refuses: from now on the songs are kept in Micus' own folder, and the message says where.
    fn use_fallback(&mut self, why: &str) {
        let Some(root) = &self.songs_root else { return };
        let to = if self.is_test() { root.with_file_name("fallback-songs") } else { sys::local_dir().join("songs") };
        if *root == to {
            return;
        }
        log::line(&format!("songs: can't write in {}: {why}", root.display()));
        let msg = format!("Micus can't write in {} ({why}). Songs are now kept in {}", root.display(), to.display());
        self.songs_other = self.songs_root.replace(to);
        self.songs_dirty = true;
        self.error("Can't use the songs folder", &crate::core::Error::Msg(msg));
    }

    /// Lets go of the open song without touching its folder; returns the folder.
    pub(super) fn drop_doc(&mut self) -> Option<PathBuf> {
        self.reap_save(true);
        self.player.pause();
        self.player.set_project(None, &[]);
        self.doc = None;
        self.restoring = false;
        self.pending_insert = None;
        self.saved = None;
        self.save_failed = false;
        self.clip = None;
        self.clip_seq = None;
        self.songs_dirty = true;
        self.session.take()
    }

    /// A song that did not open. One that only can't be read now (a file in use, a newer Micus) stays where it is; a broken one
    /// is renamed to `session-broken-<secs>` (kept). Says so.
    pub(super) fn song_failed(&mut self, dir: &Path, e: &Error) {
        let name = file_name(dir);
        if let Error::Unavailable(why) = e {
            self.songs_dirty = true;
            return self.set_status(format!("{name} can't be opened now, nothing in it was changed: {why}"));
        }
        let msg = match session::set_aside(dir, |p| self.recycle(p)) {

            Some(kept) => format!("{name} could not be read. It was kept in {}", kept.display()),
            None => format!("{name} could not be read."),
        };
        self.songs_dirty = true;
        self.set_status(msg);
    }

    /// Removes the open song's folder when it is a blank one with nothing in it.
    pub(super) fn drop_blank_dir(&self) -> bool {
        self.doc.as_ref().is_some_and(|d| d.temp) && self.session.as_ref().is_some_and(|d| std::fs::remove_dir(d).is_ok())
    }

    /// Autosaves the open song and waits for it. False (and says so) when that failed: nothing may be lost by leaving.
    fn leave_song(&mut self) -> bool {
        self.player.pause();
        self.autosave(true);
        if self.save_failed {
            self.set_status("Can't leave this song: its autosave failed.");
            return false;
        }
        true
    }

    /// Ctrl+N: a new blank song (one is already open: nothing to do).
    pub(super) fn new_song(&mut self) {
        if self.songs_root.is_none() || self.doc.as_ref().is_some_and(|d| d.temp) || !self.leave_song() {
            return;
        }
        self.create_blank();
    }

    /// Opens another song. The song left is saved first; one that cannot be read leaves the open one open.
    pub(super) fn switch_song(&mut self, dir: PathBuf) {
        if self.session.as_deref() == Some(dir.as_path()) || !self.leave_song() {
            return;
        }
        if let Err(e) = self.load_song(dir.clone()) {
            log::line(&format!("song: can't open {}: {e}", dir.display()));
            self.song_failed(&dir, &e);
            self.error("Can't open this song", &e);
        }
    }

    /// Renames song folder `dir`. The open song is saved, renamed, then read back from its new folder.
    pub(super) fn rename_song(&mut self, dir: PathBuf, to: String) {
        let old = file_name(&dir);
        if to.trim() == old {
            return;
        }
        let open = self.session.as_deref() == Some(dir.as_path());
        if open && !self.leave_song() {
            return;
        }
        let new = match songs::rename(&dir, &to) {
            Ok(p) => p,
            Err(e) => return self.set_status(friendly(&e)),
        };
        let new_name = file_name(&new);
        // Two folders may hold the same name: only the open song is the one remembered.
        if open && self.settings.last_song.as_deref() == Some(old.as_str()) {
            self.settings.last_song = Some(new_name.clone());
            self.save_settings();
        }
        self.songs_dirty = true;
        if !open {
            return;
        }
        if self.doc.as_ref().is_some_and(|d| d.temp) {
            self.session = Some(new);
            self.doc = Some(self.blank_doc(&new_name));
            return;
        }
        // The files of the open song know their folder: read it back from the new one.
        let follows = self.doc.as_ref().is_some_and(|d| d.export.name == old);
        match Editor::restore(new.clone()) {
            Ok(Some((ed, ui))) => {
                let mut d = Doc::restored(ed, ui, &new_name, self.settings.last_export_folder.as_deref());
                if follows {
                    d.export.name = new_name;
                }
                self.install(d, new, true);
                self.saved = None; // the index on disk still has the old export name
            }
            other => {
                // Cannot read it back: undo the rename so the open song still has its folder.
                let _ = std::fs::rename(&new, &dir);
                self.settings.last_song = Some(old);
                self.save_settings();
                let e = other.err().unwrap_or_else(|| Error::Msg("The song has no saved index.".into()));
                log::line(&format!("song: renamed, but can't read it back: {e}"));
                self.error("Can't rename this song", &e);
            }
        }
    }

    /// Sends song folder `dir` to the Recycle Bin. Deleting the open song opens the next one, else a new blank song.
    pub(super) fn delete_song(&mut self, dir: PathBuf) {
        self.sfx.stop();
        let open = self.session.as_deref() == Some(dir.as_path());
        let next = self.songs.iter().find(|s| s.dir != dir && s.dir.join(session::INDEX).is_file() && usable(&s.dir)).map(|s| s.dir.clone());
        if open {
            if !self.leave_song() {
                return;
            }
            self.drop_doc(); // nothing of the folder stays in use
        }
        match self.recycle(&dir) {
            Ok(()) => self.songs_dirty = true,
            Err(e) => {
                log::line(&format!("song: can't delete {}: {e}", dir.display()));
                self.error("Can't delete this song", &Error::from(e));
                if open {
                    let _ = self.load_song(dir); // still there: open it again
                }
            }
        }
        if self.doc.is_none() {
            match next.map(|n| self.load_song(n)) {
                Some(Ok(())) => {}
                _ => self.create_blank(),
            }
        }
    }

    /// The Recycle Bin (a restorable delete). Tests keep to their own folder: it goes to `recycled` next to the songs.
    pub(super) fn recycle(&self, dir: &Path) -> std::io::Result<()> {
        #[cfg(test)]
        if self.is_test() {
            let bin = dir.parent().map_or_else(|| PathBuf::from("recycled"), |p| p.with_file_name("recycled"));
            std::fs::create_dir_all(&bin)?;
            return std::fs::rename(dir, bin.join(songs::unique(&bin, &file_name(dir))));
        }
        sys::recycle(dir)
    }

    /// Context menu "Export as .micus": asks where, then writes it.
    pub(super) fn export_pack(&mut self, dir: PathBuf, frame: &eframe::Frame) {
        let name = file_name(&dir);
        let folder = self.doc.as_ref().map(|d| d.export.folder.clone()).filter(|f| f.is_dir()).unwrap_or_else(sys::music_dir);
        let dest = rfd::FileDialog::new().add_filter("Micus song", &[pack::EXT]).set_file_name(format!("{name}.{}", pack::EXT)).set_directory(folder).set_parent(frame).save_file();
        if let Some(mut dest) = dest {
            if !is_pack(&dest) {
                let mut full = dest.into_os_string();
                full.push(format!(".{}", pack::EXT));
                dest = full.into();
            }
            self.export_pack_to(dir, dest);
        }
    }

    /// Writes song `dir` to `dest` as a `.micus` file. The open song goes through its task (and is listed in
    /// its exports); another one is read from its folder.
    pub(super) fn export_pack_to(&mut self, dir: PathBuf, dest: PathBuf) {
        let name = file_name(&dir);
        if self.session.as_deref() == Some(dir.as_path()) {
            if !self.has_sound() {
                return self.set_status("Nothing to export yet.");
            }
            self.run_task(&format!("Exporting {name}"), TaskKind::Save { target: dest.clone(), part: false }, move |p, ctl| {
                pack::export(&p, Some(&dir), &dest, ctl)?;
                Ok(None)
            });
        } else {
            let msg = format!("Saved to {}", dest.display());
            let task = Task::spawn(format!("Exporting {name}"), move |ctl| {
                let saved = session::restore(&dir)?.ok_or_else(|| Error::Msg("This song has nothing saved yet.".into()))?;
                pack::export(&saved.project, Some(&dir), &dest, ctl)
            });
            self.tools_task = Some((task, Then::Status(msg), Instant::now()));
        }
    }

    /// A `.micus` file becomes a new song (unpacked in the background), then opens.
    pub(super) fn import_pack(&mut self, path: PathBuf) {
        let Some(root) = self.songs_root.clone() else { return };
        let task = Task::spawn(format!("Opening {}", file_name(&path)), move |ctl| pack::open(&path, &root, ctl));
        self.importing = Some((task, Instant::now()));
    }

    /// The songs of both folders, newest first.
    fn all_songs(&self, current: Option<&Path>) -> Vec<songs::Song> {
        let folders = [self.songs_root.as_deref(), self.songs_other.as_deref()];
        // What is already known of a song is not read again.
        let known: HashMap<&Path, &songs::Song> = self.songs.iter().map(|s| (s.dir.as_path(), s)).collect();
        let mut all: Vec<songs::Song> = folders.into_iter().flatten().flat_map(|r| songs::list(r, current, &known)).collect();
        songs::sort(&mut all);
        all
    }

    /// Reads the songs folders again for the panel.
    pub(super) fn refresh_songs(&mut self) {
        if self.songs_root.is_none() {
            return;
        }
        #[cfg(test)]
        if self.songs_pinned {
            self.songs_dirty = false;
            self.songs_at = Instant::now();
            return;
        }
        let mut list = self.all_songs(self.session.as_deref());
        // The open song before its first autosave has no folder yet.
        if let Some(cur) = self.session.clone().filter(|c| !list.iter().any(|s| s.dir == *c)) {
            list.insert(0, songs::Song { name: file_name(&cur), dir: cur, worked: SystemTime::now(), lanes: None, meta: None, missing: 0, exports: Vec::new() });
        }
        self.songs = list;
        self.songs_at = Instant::now();
        self.songs_dirty = false;
    }

    /// "Show in folder": a folder opens, a file is selected in its folder. (Tests do not open Explorer.)
    pub(super) fn show_in_folder(&self, p: &Path) {
        if self.is_test() {
            return;
        }
        use std::os::windows::process::CommandExt;
        // Not `arg`: Rust would quote the whole "/select,<path>" because of the spaces, and Explorer ignores that.
        let _ = std::process::Command::new("explorer.exe").raw_arg(explorer_arg(p)).spawn();
    }

    /// The window title: the song and the version.
    pub(super) fn window_title(&mut self) {
        let (name, version) = (self.song_name(), env!("CARGO_PKG_VERSION"));
        let title = if name.is_empty() { format!("Micus {version}") } else { format!("{name} - Micus {version}") };
        if title != self.title {
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    /// Right-click on a missing block, "Locate file…": asks for the file.
    pub(super) fn locate(&mut self, id: u64, frame: &eframe::Frame) {
        let Some(src) = self.missing_source(id) else { return };
        let mut dlg = rfd::FileDialog::new().set_title(format!("Locate {}", src.info.name)).add_filter("Sound and video", &decode::sound_and_video()).add_filter("All files", &["*"]).set_parent(frame);
        let was = src.info.path.as_deref().or(src.file.as_ref().map(|f| f.path.as_path()));
        if let Some(dir) = was.and_then(Path::parent).filter(|d| d.is_dir()) {
            dlg = dlg.set_directory(dir);
        }
        if let Some(path) = dlg.pick_file() {
            self.relink(id, path);
        }
    }

    fn missing_source(&self, id: u64) -> Option<Arc<Source>> {
        self.doc.as_ref()?.ed.project().missing().into_iter().find(|s| s.id == id)
    }

    /// Every block of missing source `id` plays `path` instead, as one undo step. Only a file with the same
    /// length, rate and channels is accepted.
    pub(super) fn relink(&mut self, id: u64, path: PathBuf) {
        let Some(missing) = self.missing_source(id) else { return };
        let ffmpeg = self.ffmpeg();
        self.run_task("Relinking", TaskKind::Edit, move |mut p, ctl| {
            let found = Arc::new(decode::open(&path, ffmpeg.as_deref(), ctl)?);
            if (found.rate, found.channels(), found.len()) != (missing.rate, missing.channels(), missing.len()) {
                return err(format!("{} is not the same sound: its length, rate or channels differ.", file_name(&path)));
            }
            for t in &mut p.tracks {
                t.swap_source(missing.id, &found);
            }
            Ok(Some(Edit { project: p, changes: vec![] }))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::explorer_arg;

    #[test]
    fn explorer_gets_the_path_in_quotes_even_with_spaces_and_accents_and_a_gone_file_opens_its_folder() {
        let d = crate::core::sys::test_root().join("micus explorer é");
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("14 Dec 20h11 é.mp3");
        std::fs::write(&f, b"x").unwrap();
        assert_eq!(explorer_arg(&f), format!("/select,\"{}\"", f.display()));
        assert_eq!(explorer_arg(&d), format!("\"{}\"", d.display()));
        std::fs::remove_file(&f).unwrap();
        assert_eq!(explorer_arg(&f), format!("\"{}\"", d.display()), "the file is gone: its folder");
        let _ = std::fs::remove_dir(&d);
    }
}

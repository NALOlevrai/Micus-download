//! The rendered takes on disk, so a song opens ready to play: one file per rendering in `%LOCALAPPDATA%\Micus\takes`, named by the hash of
//! everything that makes its sound. Only a cache: what is not there, or is damaged, is rendered again.

use super::{
    effects::chain::FxKey,
    instrument::{bank::Bank, sample::Samples, Sound},
    log,
    model::{Project, Source},
    task::{lower_priority, TaskCtl},
    Result,
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fmt::Write as _,
    fs::{self, File},
    io::{Read, Write as _},
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex, OnceLock},
    time::{Duration, SystemTime},
};

/// The hash of the code that renders (see `build.rs`): what another Micus rendered is only played while it would sound the same.
const ENGINE: &str = env!("MICUS_ENGINE");
/// All of them together: about 45 minutes of stereo takes.
const MOST: u64 = 1 << 30;
/// Written once nothing has changed for this long: a knob tried ten ways is not ten files.
const QUIET: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 10 });
/// Before the samples (planar f32 little endian): the hash of what follows it, then how many frames and channels.
const HEAD: usize = 48;

#[cfg(test)]
thread_local! {
    /// Tests: the folder of this thread and of the tasks it starts (none: nothing is kept).
    pub static TEST_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

pub fn dir() -> Option<PathBuf> {
    #[cfg(test)]
    return TEST_DIR.with(|d| d.borrow().clone());
    #[cfg(not(test))]
    Some(super::sys::local_dir().join("takes"))
}

/// Hashes what is written to it: `{:?}` of a value holds all of it, a field added later too.
struct Print(Sha256);

impl std::fmt::Write for Print {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.update(s.as_bytes());
        Ok(())
    }
}

impl Print {
    fn new() -> Self {
        Print(Sha256::new_with_prefix(ENGINE))
    }

    /// The recording `sound` plays, by its file. `None`: it is not there.
    fn recording(&mut self, sound: &Sound) -> Option<()> {
        if sound.sample() > 0 {
            write!(self, "{:?}", Samples::global().stamp(sound.sample())?).ok()
        } else if sound.instrument() > 0 {
            write!(self, "{:?}", stamp(Bank::global().path())?).ok()
        } else {
            Some(())
        }
    }

    fn name(self) -> String {
        self.0.finalize().iter().fold(String::new(), |s, b| s + &format!("{b:02x}"))
    }
}

/// What tells that a file is still the one that was read.
pub fn stamp(path: &Path) -> Option<(PathBuf, u64, SystemTime)> {
    let m = fs::metadata(path).ok()?;
    Some((path.to_path_buf(), m.len(), m.modified().ok()?))
}

/// The file of the take `s`.
pub fn take(s: &Source) -> Option<PathBuf> {
    let (dir, n, mut p) = (dir()?, s.notes.as_ref()?, Print::new());
    p.recording(&n.sound)?;
    write!(p, "{:?}", (s.rate, s.channels(), s.len(), &n.sound, &n.notes, &n.moves, n.voice.as_ref().map(|v| (v.tune, v.opts.bright)))).ok()?;
    Some(dir.join(p.name()))
}

/// The file of the effects `key` over `dry`: by the audio they run on, whatever it came from.
pub fn effects(dry: &Source, key: &FxKey) -> Option<PathBuf> {
    let (dir, mut p) = (dir()?, Print::new());
    if let Some(s) = key.voice.as_ref().and_then(|v| v.sound()) {
        p.recording(&s)?;
    }
    write!(p, "{:?}", (dry.rate, key.dry_start, key.dry_len, &key.chain, &key.voice)).ok()?;
    let (from, to) = (key.dry_start as usize, (key.dry_start + key.dry_len) as usize);
    for c in &dry.data {
        bytes(&c[from.min(c.len())..to.min(c.len())], |b| p.0.update(b));
    }
    Some(dir.join(p.name()))
}

/// The samples as they are on disk, a piece at a time.
fn bytes(x: &[f32], mut f: impl FnMut(&[u8])) {
    let mut buf = Vec::with_capacity(1 << 18);
    for part in x.chunks(1 << 16) {
        buf.clear();
        buf.extend(part.iter().flat_map(|v| v.to_le_bytes()));
        f(&buf);
    }
}

/// The rendering kept in `path`, when it is whole.
pub fn read(path: &Path, ctl: &TaskCtl) -> Result<Option<Vec<Vec<f32>>>> {
    let Ok(mut f) = File::options().read(true).write(true).open(path) else { return Ok(None) };
    let mut whole = || -> std::io::Result<Option<Vec<Vec<f32>>>> {
        let mut head = [0; HEAD];
        f.read_exact(&mut head)?;
        let n = |at: usize| u64::from_le_bytes(head[at..at + 8].try_into().expect("8 bytes"));
        let (frames, channels) = (n(32), n(40));
        // Its length is checked before any memory is taken for it.
        if frames.checked_mul(channels).and_then(|n| n.checked_mul(4)?.checked_add(HEAD as u64)) != Some(f.metadata()?.len()) {
            return Ok(None);
        }
        let mut hash = Sha256::new_with_prefix(&head[32..]);
        let mut buf = vec![0; 1 << 20];
        let mut data = Vec::new();
        for _ in 0..channels {
            let mut c: Vec<f32> = Vec::with_capacity(frames as usize);
            while c.len() < frames as usize && !ctl.is_cancelled() {
                let n = ((frames as usize - c.len()) * 4).min(buf.len());
                f.read_exact(&mut buf[..n])?;
                hash.update(&buf[..n]);
                c.extend(buf[..n].as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)));
            }
            data.push(c);
        }
        Ok((hash.finalize()[..] == head[..32]).then_some(data))
    };
    let data = whole().ok().flatten();
    ctl.check()?;
    match &data {
        // The one used last goes out last.
        Some(_) => drop(f.set_modified(SystemTime::now())),
        None => {
            drop(f);
            log::line(&format!("takes: {} is damaged, rendered again", path.display()));
            let _ = fs::remove_file(path);
        }
    }
    Ok(data)
}

/// Writes `data` unless it is there. The oldest files make room for it, never those of `song`.
fn write(path: &Path, data: &[Vec<f32>], song: &HashSet<PathBuf>, most: u64) -> std::io::Result<()> {
    let Some(dir) = path.parent().filter(|_| !path.exists()) else { return Ok(()) };
    fs::create_dir_all(dir)?;
    let size = (HEAD + data.iter().map(|c| c.len() * 4).sum::<usize>()) as u64;
    let mut all: Vec<(SystemTime, u64, PathBuf)> = fs::read_dir(dir)?.flatten().filter_map(|e| e.metadata().ok().filter(|m| m.is_file()).and_then(|m| Some((m.modified().ok()?, m.len(), e.path())))).collect();
    all.sort();
    let mut total = size + all.iter().map(|f| f.1).sum::<u64>();
    let old: Vec<_> = all.into_iter().filter(|f| !song.contains(&f.2)).take_while(|f| total > most && { total -= f.1; true }).collect();
    if total > most {
        return Ok(());
    }
    old.iter().try_for_each(|f| fs::remove_file(&f.2))?;
    let part = path.with_extension("part");
    let put = || {
        let mut f = File::create(&part)?;
        let shape = [data.first().map_or(0, Vec::len) as u64, data.len() as u64].map(u64::to_le_bytes).concat();
        let mut hash = Sha256::new_with_prefix(&shape);
        data.iter().for_each(|c| bytes(c, |b| hash.update(b)));
        f.write_all(&hash.finalize())?;
        f.write_all(&shape)?;
        let mut r = Ok(());
        data.iter().for_each(|c| bytes(c, |b| r = std::mem::replace(&mut r, Ok(())).and_then(|()| f.write_all(b))));
        r
    };
    put().and_then(|()| fs::rename(&part, path)).inspect_err(|_| drop(fs::remove_file(&part)))
}

/// A rendering, and what its effects ran on.
type Made = (Arc<Source>, Option<Arc<Source>>);
/// A song's, and the folder they go in.
type Batch = (PathBuf, Vec<Made>);

/// Keeps what is rendered in `p`, a little later and on a thread of its own: nobody waits for it, closing neither.
pub fn keep(p: &Project) {
    static TO: OnceLock<Mutex<mpsc::Sender<Batch>>> = OnceLock::new();
    let Some(dir) = dir() else { return };
    let mut all: Vec<Made> = Vec::new();
    for b in p.tracks.iter().flat_map(|t| &t.blocks) {
        for s in [b.dry(), &b.source].into_iter().filter(|s| s.is_loaded() && (s.notes.is_some() || s.fx_key.is_some())) {
            if !all.iter().any(|m| m.0.id == s.id) {
                all.push((s.clone(), s.fx_key.as_ref().map(|_| b.dry().clone())));
            }
        }
    }
    let to = TO.get_or_init(|| {
        let (to, from) = mpsc::channel::<Batch>();
        let work = move || {
            lower_priority();
            while let Ok(first) = from.recv() {
                // The latest for each folder: tests that run together each have their own, and none drops another's.
                let mut last = std::collections::HashMap::from([first]);
                while let Ok((dir, made)) = from.recv_timeout(QUIET) {
                    last.insert(dir, made);
                }
                for (_dir, made) in last {
                    #[cfg(test)]
                    TEST_DIR.with(|d| *d.borrow_mut() = Some(_dir));
                    write_all(&made);
                }
            }
        };
        if let Err(e) = std::thread::Builder::new().name("takes".into()).spawn(work) {
            log::line(&format!("takes: {e}"));
        }
        Mutex::new(to)
    });
    let _ = to.lock().unwrap_or_else(|e| e.into_inner()).send((dir, all));
}

fn write_all(all: &[Made]) {
    let named: Vec<(PathBuf, &Arc<Source>)> = all.iter().filter_map(|(s, dry)| Some((name(s, dry.as_deref())?, s))).collect();
    let song: HashSet<PathBuf> = named.iter().map(|n| n.0.clone()).collect();
    for (path, s) in named {
        if let Err(e) = write(&path, &s.data, &song, MOST) {
            log::line(&format!("takes: {e}"));
        }
    }
}

/// The file of `s`; none for one that was rendered without the recording it plays, nor for effects still to be made again over a new `dry`.
fn name(s: &Source, dry: Option<&Source>) -> Option<PathBuf> {
    let there = |sound: &Sound| if sound.sample() > 0 { Samples::global().inst(sound.sample()).is_some() } else { Bank::global().is_ready(sound.instrument()) };
    match (&s.fx_key, &s.notes) {
        (Some(k), _) => effects(dry.filter(|d| d.id == k.dry_id && d.is_loaded() && !d.is_missing())?, k).filter(|_| k.voice.as_ref().and_then(|v| v.sound()).is_none_or(|s| there(&s))),
        (None, Some(n)) => take(s).filter(|_| !n.stand_in && (n.sound.sample() == 0 || there(&n.sound))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    include!("../../outils/own_version.rs");

    /// The takes on disk are made again when a dependency changes, not at every release.
    #[test]
    fn the_cache_name_covers_cargo_lock() {
        assert!(env!("MICUS_ENGINE_FILES").contains("Cargo.lock"));
        let lock = |micus: &str, other: &str| format!("[[package]]\nname = \"micus\"\nversion = \"{micus}\"\n\n[[package]]\nname = \"rubato\"\nversion = \"{other}\"\n");
        assert_eq!(without_own_version(&lock("1.0.0", "5.1.0")), without_own_version(&lock("1.0.1", "5.1.0")));
        assert_ne!(without_own_version(&lock("1.0.0", "5.1.0")), without_own_version(&lock("1.0.0", "5.1.1")));
    }
    use crate::core::{
        edit,
        editor::Editor,
        instrument::{params::index, render, Note},
        model::Track,
        session::UiState,
        sys::TempDir,
    };

    fn on(dir: &Path) {
        TEST_DIR.with(|d| *d.borrow_mut() = Some(dir.to_path_buf()));
    }

    /// A song of one short take.
    fn song() -> Project {
        let notes = (0..4).map(|i| Note { start: i * 9_000, len: 8_000, key: 60 + i as u8, velocity: 100, bend: Default::default() }).collect();
        let p = Project { sample_rate: 48_000, channels: 2, tracks: vec![Track::new_instrument("Keys", "", Default::default())], ..Default::default() };
        edit::add_note_take(&p, 0, 0, 48_000, crate::core::model::next_id(), notes, Vec::new(), None, &Default::default(), "take", &TaskCtl::default()).unwrap().project
    }

    fn files(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir).map(|d| d.map(|e| e.unwrap().path()).collect()).unwrap_or_default()
    }

    fn settle(ed: &mut Editor) {
        while !ed.project().is_loaded() || ed.is_locked() || ed.is_rendering() {
            ed.poll();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn until(what: &str, f: impl Fn() -> bool) {
        let t = std::time::Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// S1: a song renders once; opened again it plays what is on disk, its effects too, until something of its sound changes.
    #[test]
    fn a_song_opens_with_the_takes_kept_on_disk() {
        let (dir, at) = (TempDir::new("kept-song").unwrap(), TempDir::new("kept").unwrap());
        on(&at.0);
        let mut ed = Editor::new(song(), Some(dir.0.clone()));
        ed.set_fx(&[(0, 0)], |f| f.chain.set("echo", vec![60.0])).unwrap();
        settle(&mut ed);
        let (take_file, fx_file) = {
            let b = &ed.project().tracks[0].blocks[0];
            (take(b.dry()).unwrap(), effects(b.dry(), b.source.fx_key.as_ref().unwrap()).unwrap())
        };
        until("the take and its effects are written", || take_file.exists() && fx_file.exists());
        let sound = ed.project().tracks[0].blocks[0].source.data.clone();
        ed.save_session(&UiState::default()).unwrap();
        drop(ed);
        let open = || {
            let (mut ed, _) = Editor::restore(dir.0.clone()).unwrap().unwrap();
            settle(&mut ed);
            ed
        };
        assert!(open().project().tracks[0].blocks[0].source.data == sound, "the same to the bit");
        // Other audio under the same name: it is what plays, so nothing was rendered.
        let mark: Vec<Vec<f32>> = sound.iter().map(|c| c.iter().map(|x| x * 0.5).collect()).collect();
        fs::remove_file(&fx_file).unwrap();
        write(&fx_file, &mark, &HashSet::new(), MOST).unwrap();
        let mut ed = open();
        assert!(ed.project().tracks[0].blocks[0].source.data == mark, "read, not rendered");
        assert_eq!(files(&at.0).len(), 2, "nothing more was written");
        // The old effects over a take that has just changed are not that take's.
        let b = &ed.project().tracks[0].blocks[0];
        let changed = b.dry().with_notes((**b.dry().notes.as_ref().unwrap()).clone());
        assert!(name(&b.source, Some(b.dry())) == Some(fx_file.clone()) && name(&b.source, Some(&changed)).is_none());
        // Another sound: rendered, and kept too.
        ed.tweak(|p| p.tracks[0].instrument.sound.set(index("shape"), 0.9)).unwrap();
        ed.end_tweak();
        settle(&mut ed);
        let b = &ed.project().tracks[0].blocks[0];
        assert!(b.source.data != mark && b.source.data != sound);
        let new = take(b.dry()).unwrap();
        assert_ne!(new, take_file);
        until("the new sound is written", || new.exists());
    }

    #[test]
    fn what_makes_the_sound_names_the_file() {
        let at = TempDir::new("kept-name").unwrap();
        on(&at.0);
        let p = song();
        let s = p.tracks[0].blocks[0].source.clone();
        let base = take(&s).unwrap();
        let with = |f: &dyn Fn(&mut crate::core::instrument::NoteSrc)| {
            let mut n = (**s.notes.as_ref().unwrap()).clone();
            f(&mut n);
            take(&s.with_notes(n))
        };
        assert_eq!(with(&|_| {}), Some(base.clone()), "another take that sounds the same is the same file");
        assert_eq!(with(&|n| n.frozen = Some("Bell".into())), Some(base.clone()));
        type Change<'a> = (&'a str, &'a dyn Fn(&mut crate::core::instrument::NoteSrc));
        let changes: [Change; 4] = [
            ("a note", &|n| n.notes[2].start += 1),
            ("its strength", &|n| n.notes[2].velocity -= 1),
            ("a knob", &|n| n.sound.set(index("reverb"), 0.123)),
            ("a move", &|n| n.moves = vec![(10, crate::core::instrument::NoteEvent::Pitch(0.1))].into()),
        ];
        for (what, f) in changes {
            assert!(with(f).is_some_and(|f| f != base), "{what}");
        }
        assert_eq!(with(&|n| n.sound.set(index("sample"), 77.0)), None, "a sample that is not there");
        let notes = || (**s.notes.as_ref().unwrap()).clone();
        assert_ne!(take(&Source::note(44_100, 2, s.len(), Default::default(), notes())), Some(base.clone()), "the rate");
        assert_ne!(take(&Source::note(48_000, 1, s.len(), Default::default(), notes())), Some(base), "the channels");
        // Rendered without its recording: not kept.
        let mut n = notes();
        n.stand_in = true;
        assert_eq!(name(&s.with_notes(n), None), None);
    }

    #[test]
    fn a_damaged_file_is_rendered_again() {
        let at = TempDir::new("kept-damaged").unwrap();
        on(&at.0);
        let p = song();
        let s = p.tracks[0].blocks[0].source.clone();
        let file = take(&s).unwrap();
        let ctl = TaskCtl::default();
        let whole = || {
            write(&file, &s.data, &HashSet::new(), MOST).unwrap();
            fs::read(&file).unwrap()
        };
        let good = whole();
        assert!(read(&file, &ctl).unwrap().unwrap() == s.data);
        let turned = |at: usize| {
            let mut b = good.clone();
            b[at] ^= 1;
            b
        };
        for bad in [good[..good.len() - 1].to_vec(), good[..20].to_vec(), Vec::new(), turned(0), turned(33), turned(47), turned(good.len() / 2), [&good[..], &[0]].concat()] {
            fs::write(&file, bad).unwrap();
            assert!(read(&file, &ctl).unwrap().is_none() && !file.exists(), "ignored, and out of the way");
            fs::write(&file, turned(good.len() - 1)).unwrap();
            assert!(render::render_source(&s.with_data(Vec::new()), &ctl).unwrap().data == s.data);
            whole();
        }
    }

    #[test]
    fn the_oldest_make_room_and_nothing_is_written_twice() {
        let at = TempDir::new("kept-room").unwrap();
        let (file, none) = (|n: u32| at.0.join(n.to_string()), HashSet::new());
        let data = vec![vec![0.5f32; 1000]; 2];
        let size = (HEAD + 8000) as u64;
        let there = || (0..9).filter(|n| file(*n).exists()).collect::<Vec<_>>();
        for n in 0..3 {
            write(&file(n), &data, &none, size * 3).unwrap();
            File::options().write(true).open(file(n)).unwrap().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1000 + n as u64)).unwrap();
        }
        let first = fs::metadata(file(0)).unwrap().modified().unwrap();
        write(&file(0), &data, &none, size * 3).unwrap();
        assert_eq!(fs::metadata(file(0)).unwrap().modified().unwrap(), first, "an entry that is there is left alone");
        // Played again: it is not the oldest any more.
        read(&file(0), &TaskCtl::default()).unwrap().unwrap();
        write(&file(3), &data, &none, size * 3).unwrap();
        assert_eq!(there(), [0, 2, 3]);
        // A song bigger than the room does not push its own takes out: they would be written again at every opening.
        write(&file(4), &data, &[file(0), file(2), file(3)].into(), size * 3).unwrap();
        assert_eq!(there(), [0, 2, 3]);
    }
}

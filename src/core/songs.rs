//! Songs: one folder per song in `<Music>\Micus\<name>\` holding what the old single session held
//! (see `session`). The folder name is the song's name. Tests and dev runs point the root elsewhere
//! with `MICUS_SONGS_DIR`.

use super::{
    err, log,
    session::{self, Meta},
    sys, Result,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// What the old single session is called once it becomes a song.
pub const PREVIOUS_SESSION: &str = "Previous session";
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// The folder holding every song: `MICUS_SONGS_DIR` if set, else the Windows Music folder + `Micus`.
pub fn root() -> PathBuf {
    match std::env::var_os("MICUS_SONGS_DIR").filter(|v| !v.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => sys::music_dir().join("Micus"),
    }
}

/// "14 Dec 15h20": a new song's name (Windows folder names cannot hold a colon).
pub fn auto_name() -> String {
    let t = sys::local_now();
    format!("{} {} {:02}h{:02}", t.day, MONTHS[(t.month.clamp(1, 12) - 1) as usize], t.hour, t.minute)
}

/// "14 Dec" (with the year when it is not this one), for the panel.
pub fn date_label(t: SystemTime) -> String {
    let (d, now) = (sys::local_time(t), sys::local_now());
    let year = if d.year != now.year { format!(" {}", d.year) } else { String::new() };
    format!("{} {}{year}", d.day, MONTHS[(d.month.clamp(1, 12) - 1) as usize])
}

/// The name trimmed, or why Windows (or Micus) would refuse it for a folder.
pub fn check_name(name: &str) -> Result<String> {
    let n = name.trim();
    let stem = n.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.len() == 4 && stem.ends_with(|c: char| c.is_ascii_digit()));
    if n.is_empty() {
        err("Type a name first.")
    } else if n.chars().any(|c| "<>:\"/\\|?*".contains(c) || c.is_control()) || n.ends_with('.') {
        err("A name can't contain < > : \" / \\ | ? * or end with a dot.")
    } else if n.starts_with('.') || n.starts_with("session-broken-") {
        // The songs list hides these (import temp folders, sessions set aside): the song would vanish from it.
        err("A name can't start with a dot.")
    } else if reserved {
        err("Windows does not allow that name.")
    } else if n.chars().count() > 100 {
        err("That name is too long.")
    } else {
        Ok(n.to_string())
    }
}

/// `base`, or "base (2)", "base (3)"… the first that is not a folder in `root` yet.
pub fn unique(root: &Path, base: &str) -> String {
    let mut name = base.to_string();
    let mut k = 2;
    while root.join(&name).exists() {
        name = format!("{base} ({k})");
        k += 1;
    }
    name
}

/// Whether new song folders can be made in `root`: Windows' ransomware protection refuses, a network drive can be away.
pub fn writable(root: &Path) -> Result<()> {
    std::fs::create_dir_all(root)?;
    let probe = root.join(format!(".micus-probe-{}", std::process::id()));
    std::fs::create_dir(&probe)?;
    Ok(std::fs::remove_dir(probe)?)
}

/// A new empty song folder named `base` (made unique) in `root`.
pub fn create(root: &Path, base: &str) -> Result<PathBuf> {
    let dir = root.join(unique(root, base));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Renames the folder of song `from` to `to`. Refuses a name Windows forbids or a song that exists.
pub fn rename(from: &Path, to: &str) -> Result<PathBuf> {
    let to = check_name(to)?;
    let target = from.with_file_name(&to);
    let same_song = from.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(&to));
    if !same_song && target.exists() {
        return err("A song with that name already exists.");
    }
    std::fs::rename(from, &target)?;
    Ok(target)
}

/// A song as the panel shows it.
#[derive(Clone, Debug)]
pub struct Song {
    pub name: String,
    pub dir: PathBuf,
    /// The last time its index was written (a blank song: when its folder was made).
    pub worked: SystemTime,
    /// The mini picture, read when the row first shows and the meta file has none.
    pub lanes: Option<Vec<session::Lane>>,
    /// `None`: nothing saved yet (a blank song) or an index that cannot be read.
    pub meta: Option<Meta>,
    /// How many of its original files are gone.
    pub missing: usize,
    /// The files it was exported to that still exist, oldest first.
    pub exports: Vec<PathBuf>,
}

/// "Today", "Yesterday", else the date.
pub fn day_label(t: SystemTime) -> String {
    let day = |t: SystemTime| {
        let d = sys::local_time(t);
        (d.year, d.month, d.day)
    };
    let now = SystemTime::now();
    if day(t) == day(now) {
        "Today".into()
    } else if now.checked_sub(std::time::Duration::from_secs(86_400)).is_some_and(|y| day(t) == day(y)) {
        "Yesterday".into()
    } else {
        date_label(t)
    }
}

/// Every song in `root`, the last worked on first. `current` (the open song) is listed even when still empty. A song of `known`
/// (the last listing) whose index did not change is not read again. Reading is all it does.
pub fn list(root: &Path, current: Option<&Path>, known: &HashMap<&Path, &Song>) -> Vec<Song> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let mut songs: Vec<Song> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            // Temp folders of an import, and the folders of sessions that could not be restored, are not songs.
            if name.starts_with('.') || name.starts_with("session-broken-") {
                return None;
            }
            let dir = e.path();
            let index = std::fs::metadata(dir.join(session::INDEX)).ok().filter(|m| m.is_file());
            if index.is_none() && Some(dir.as_path()) != current {
                return None;
            }
            let md = e.metadata().ok()?;
            let worked = index.and_then(|m| m.modified().ok()).or_else(|| md.created().or_else(|_| md.modified()).ok()).unwrap_or(SystemTime::UNIX_EPOCH);
            let old = known.get(dir.as_path()).filter(|o| o.worked == worked && o.meta.is_some());
            let (meta, lanes) = match old {
                Some(o) => (o.meta.clone(), o.lanes.clone()),
                None => {
                    let meta = session::meta(&dir);
                    let lanes = meta.as_ref().and_then(|m| m.lanes.clone());
                    (meta, lanes)
                }
            };
            let missing = meta.as_ref().map_or(0, Meta::missing);
            let exports = meta.as_ref().map(|m| m.exports.iter().filter(|p| p.is_file()).cloned().collect()).unwrap_or_default();
            Some(Song { name, meta, lanes, missing, exports, worked, dir })
        })
        .collect();
    sort(&mut songs);
    songs
}

/// The last worked on first.
pub fn sort(songs: &mut [Song]) {
    songs.sort_by(|a, b| b.worked.cmp(&a.worked).then_with(|| a.name.cmp(&b.name)));
}

/// Moves the old single session (`old`, if it holds anything) into `root` as a song named "Previous session".
/// One rename, else a copy that is finished before the original goes; on any failure the original stays.
pub fn adopt_old_session(old: &Path, root: &Path) -> Result<Option<PathBuf>> {
    if !old.is_dir() || std::fs::read_dir(old)?.next().is_none() {
        return Ok(None);
    }
    std::fs::create_dir_all(root)?;
    let to = root.join(unique(root, PREVIOUS_SESSION));
    if let Err(e) = std::fs::rename(old, &to) {
        log::line(&format!("songs: can't rename the old session ({e}), copying it"));
        let part = root.join(".previous-session.part");
        let _ = std::fs::remove_dir_all(&part); // ours, from an earlier try
        if let Err(e) = copy_dir(old, &part).and_then(|()| std::fs::rename(&part, &to)) {
            let _ = std::fs::remove_dir_all(&part);
            return err(format!("The old session could not be moved: {e}"));
        }
        if let Err(e) = std::fs::remove_dir_all(old) {
            log::line(&format!("songs: copied the old session, but can't remove the original: {e}"));
        }
    }
    log::line(&format!("songs: the old session is now {}", to.display()));
    Ok(Some(to))
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target)?;
        } else {
            std::fs::copy(e.path(), &target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(name: &str) -> PathBuf {
        let d = crate::core::sys::test_root().join(format!("micus-test-songs {name} é"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn names_windows_forbids_are_refused() {
        assert_eq!(check_name("  Night drive ").unwrap(), "Night drive");
        assert_eq!(check_name("Été (2)").unwrap(), "Été (2)");
        for bad in ["", "   ", "a:b", "a/b", "a\\b", "a*", "a?", "a\"b", "a<b", "a|b", "ends.", ".hidden", "session-broken-5", "CON", "nul.txt", "com1", "LPT9"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        assert!(check_name("com10").is_ok() && check_name("Console").is_ok());
        assert!(check_name(&"x".repeat(101)).is_err());
    }

    #[test]
    fn a_taken_name_gets_a_number() {
        let r = root("unique");
        assert_eq!(unique(&r, "14 Dec 15h20"), "14 Dec 15h20");
        create(&r, "14 Dec 15h20").unwrap();
        assert_eq!(unique(&r, "14 Dec 15h20"), "14 Dec 15h20 (2)");
        assert_eq!(create(&r, "14 Dec 15h20").unwrap().file_name().unwrap(), "14 Dec 15h20 (2)");
        assert_eq!(unique(&r, "14 dec 15H20"), "14 dec 15H20 (3)", "Windows folder names ignore case");
        assert!(auto_name().contains('h') && !auto_name().contains(':'));
    }

    #[test]
    fn rename_refuses_a_name_in_use_and_keeps_the_folder() {
        let r = root("rename");
        let a = create(&r, "Night drive").unwrap();
        create(&r, "Boss theme").unwrap();
        std::fs::write(a.join("index.toml"), "x").unwrap();
        assert!(rename(&a, "Boss theme").unwrap_err().to_string().contains("exists"));
        assert!(rename(&a, "a:b").is_err());
        assert!(a.join("index.toml").is_file(), "still there after a refusal");
        let b = rename(&a, "Night drive 2").unwrap();
        assert!(!a.exists() && b.join("index.toml").is_file());
        // Only the case changes: allowed (the same folder).
        assert_eq!(rename(&b, "NIGHT DRIVE 2").unwrap().file_name().unwrap(), "NIGHT DRIVE 2");
    }

    #[test]
    fn list_has_songs_with_an_index_and_the_open_one() {
        let r = root("list");
        let a = create(&r, "A").unwrap();
        std::fs::write(a.join(session::INDEX), "not even toml").unwrap();
        let open = create(&r, "Open").unwrap();
        create(&r, "Empty junk").unwrap();
        create(&r, ".x.part").unwrap();
        create(&r, "session-broken-123").unwrap();
        let names = |cur: Option<&Path>| {
            let mut v: Vec<String> = list(&r, cur, &HashMap::new()).into_iter().map(|s| s.name).collect();
            v.sort();
            v
        };
        assert_eq!(names(None), ["A"]);
        assert_eq!(names(Some(&open)), ["A", "Open"]);
        assert!(list(&r, None, &HashMap::new())[0].meta.is_none(), "an unreadable index lists without a length");
    }

    #[test]
    fn the_old_session_moves_in_as_a_song() {
        let t = root("old");
        let (old, songs) = (t.join("session"), t.join("Micus"));
        assert!(adopt_old_session(&old, &songs).unwrap().is_none(), "no session: nothing");
        std::fs::create_dir_all(&old).unwrap();
        assert!(adopt_old_session(&old, &songs).unwrap().is_none(), "an empty folder is not a session");
        std::fs::write(old.join("index.toml"), "x").unwrap();
        std::fs::write(old.join("src-1.f32"), [1u8, 2, 3]).unwrap();
        let moved = adopt_old_session(&old, &songs).unwrap().unwrap();
        assert_eq!(moved, songs.join("Previous session"));
        assert!(!old.exists());
        assert_eq!(std::fs::read(moved.join("src-1.f32")).unwrap(), [1, 2, 3]);
        // A second old session (the name is taken) gets a number; nothing is lost.
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("index.toml"), "y").unwrap();
        assert_eq!(adopt_old_session(&old, &songs).unwrap().unwrap(), songs.join("Previous session (2)"));
        assert_eq!(std::fs::read_to_string(moved.join("index.toml")).unwrap(), "x");
        // The copy path (a rename that fails across drives) gives the same folder.
        let copy = songs.join("copy");
        copy_dir(&moved, &copy).unwrap();
        assert_eq!(std::fs::read(copy.join("src-1.f32")).unwrap(), [1, 2, 3]);
    }
}

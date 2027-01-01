//! `%APPDATA%\Micus\micus.log`: errors and notable events, rotated at 1 MB to `micus.old.log`.
//! Plain `std`: a logging crate would add dependencies for one file and one format.

use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};

const MAX_BYTES: u64 = 1 << 20;

static LOG: Mutex<Option<(File, PathBuf)>> = Mutex::new(None);

/// Opens the log in `dir` and installs the panic hook. Calling it again switches the file.
pub fn init(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join("micus.log");
    rotate(&path);
    if let Ok(f) = OpenOptions::new().create(true).append(true).open(&path) {
        *LOG.lock().unwrap_or_else(|e| e.into_inner()) = Some((f, path));
    }
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        line(&format!("PANIC: {info}"));
        prev(info);
    }));
}

/// Appends one timestamped line. A no-op before `init` (tests, early startup).
pub fn line(msg: &str) {
    let mut guard = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let Some((f, path)) = guard.as_mut() else { return };
    let _ = writeln!(f, "{} {msg}", timestamp());
    if f.metadata().map(|m| m.len() > MAX_BYTES).unwrap_or(false) {
        let path = path.clone();
        rotate(&path);
        if let Ok(nf) = OpenOptions::new().create(true).append(true).open(&path) {
            *f = nf;
        }
    }
}

fn rotate(path: &Path) {
    if std::fs::metadata(path).map(|m| m.len() > MAX_BYTES).unwrap_or(false) {
        let _ = std::fs::rename(path, path.with_file_name("micus.old.log"));
    }
}

/// UTC "YYYY-MM-DD HH:MM:SSZ" without a date crate.
fn timestamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}Z", rem / 3600, rem / 60 % 60, rem % 60)
}

#[cfg(test)]
mod tests {
    #[test]
    fn rotates_big_log() {
        let dir = crate::core::sys::test_root().join("micus-test-log");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("micus.log"), vec![b'x'; (super::MAX_BYTES + 10) as usize]).unwrap();
        super::rotate(&dir.join("micus.log"));
        assert!(dir.join("micus.old.log").exists());
        assert!(!dir.join("micus.log").exists());
        assert!(super::timestamp().ends_with('Z'));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

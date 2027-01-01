//! Windows locations and system queries. Paths stay `PathBuf` end to end (spaces, accents, long paths).

use std::path::PathBuf;

/// `%APPDATA%\Micus`: settings and log.
pub fn app_dir() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("Micus")
}

/// `%LOCALAPPDATA%\Micus`: the session and the downloaded tools (not Roaming: too big to sync).
pub fn local_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("Micus")
}

/// `%LOCALAPPDATA%\Micus\session`: the autosaved working state (see `session`).
pub fn session_dir() -> PathBuf {
    local_dir().join("session")
}

/// `%TEMP%\Micus`: runtime temp files (downloads, ffmpeg output).
pub fn temp_dir() -> PathBuf {
    #[cfg(test)]
    return test_root().join("Micus");
    #[cfg(not(test))]
    std::env::temp_dir().join("Micus")
}

/// Tests: where this run writes, its own even when another copy runs its tests at the same time: %TEMP%, or when that one is
/// taken the first free `%TEMP%\micus-tests-N`. Used again by the next runs.
#[cfg(test)]
pub fn test_root() -> PathBuf {
    static ROOT: std::sync::OnceLock<(PathBuf, std::fs::File)> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        let temp = std::env::temp_dir();
        (0..).find_map(|n| {
            let dir = if n == 0 { temp.clone() } else { temp.join(format!("micus-tests-{n}")) };
            std::fs::create_dir_all(&dir).unwrap();
            let lock = std::fs::File::create(dir.join("micus-tests.lock")).unwrap();
            lock.try_lock().is_ok().then_some((dir, lock))
        }).unwrap()
    }).0.clone()
}

/// A new, empty, unique folder in `temp_dir`, deleted with everything in it when dropped.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(what: &str) -> std::io::Result<TempDir> {
        let d = temp_dir().join(format!("{what}-{}-{}", std::process::id(), super::model::next_id()));
        std::fs::create_dir_all(&d)?;
        Ok(TempDir(d))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Deletes `%TEMP%\Micus` (runtime temp files) on clean exit.
pub fn cleanup_temp() {
    let _ = std::fs::remove_dir_all(temp_dir());
}

/// Free physical memory in bytes, `None` if unknown.
pub fn free_ram() -> Option<u64> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut m: MEMORYSTATUSEX = std::mem::zeroed();
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut m) != 0 {
            return Some(m.ullAvailPhys);
        }
    }
    None
}

/// Free bytes on the disk that holds folder `dir`, `None` if unknown.
pub fn free_disk(dir: &std::path::Path) -> Option<u64> {
    #[cfg(windows)]
    unsafe {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let w: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
        let mut free = 0u64;
        if GetDiskFreeSpaceExW(w.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) != 0 {
            return Some(free);
        }
    }
    None
}

/// A local date and time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LocalTime {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
}

/// The local time now.
pub fn local_now() -> LocalTime {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};
        let mut t: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut t);
        LocalTime { year: t.wYear, month: t.wMonth, day: t.wDay, hour: t.wHour, minute: t.wMinute }
    }
    #[cfg(not(windows))]
    LocalTime::default()
}

/// `t` in local time (a folder's creation time, for the songs panel).
pub fn local_time(t: std::time::SystemTime) -> LocalTime {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::{
            Foundation::{FILETIME, SYSTEMTIME},
            System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
        };
        // FILETIME counts 100 ns from 1601; the Unix epoch is 11644473600 s later.
        let ticks = (t.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() / 100) + 11_644_473_600 * 10_000_000) as u64;
        let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
        let (mut utc, mut local): (SYSTEMTIME, SYSTEMTIME) = (std::mem::zeroed(), std::mem::zeroed());
        if FileTimeToSystemTime(&ft, &mut utc) != 0 && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) != 0 {
            return LocalTime { year: local.wYear, month: local.wMonth, day: local.wDay, hour: local.wHour, minute: local.wMinute };
        }
    }
    let _ = t;
    LocalTime::default()
}

/// Local date and time as "2026-12-10_14-32" (recording names).
pub fn local_stamp() -> String {
    let t = local_now();
    format!("{}-{:02}-{:02}_{:02}-{:02}", t.year, t.month, t.day, t.hour, t.minute)
}

/// Sends a file or folder to the Windows Recycle Bin (it can be restored from there).
pub fn recycle(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(windows)]
    unsafe {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::{FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FO_DELETE, SHFILEOPSTRUCTW, SHFileOperationW};
        // The list of names ends with two zeros.
        let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
        let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
        op.wFunc = FO_DELETE;
        op.pFrom = from.as_ptr();
        // A song too big for the bin (or a bin that is off) would be erased for good: Windows asks first.
        op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING) as _;
        let code = SHFileOperationW(&mut op);
        if code != 0 || op.fAnyOperationsAborted != 0 {
            return Err(std::io::Error::other(format!("the Recycle Bin refused {} (code {code})", path.display())));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    std::fs::remove_dir_all(path).or_else(|_| std::fs::remove_file(path))
}

/// The user's Music folder (follows OneDrive/redirection), else `%USERPROFILE%\Music`.
pub fn music_dir() -> PathBuf {
    #[cfg(windows)]
    unsafe {
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::System::Com::CoTaskMemFree;
        use windows_sys::Win32::UI::Shell::{FOLDERID_Music, SHGetKnownFolderPath};
        let mut p: windows_sys::core::PWSTR = std::ptr::null_mut();
        if SHGetKnownFolderPath(&FOLDERID_Music, 0, std::ptr::null_mut(), &mut p) == 0 && !p.is_null() {
            let len = (0..).take_while(|&i| *p.add(i) != 0).count();
            let path = std::ffi::OsString::from_wide(std::slice::from_raw_parts(p, len));
            CoTaskMemFree(p as _);
            return PathBuf::from(path);
        }
    }
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default().join("Music")
}

/// Writes `text` to `path` through a temporary file: data synced before the rename, so a power
/// cut never leaves an empty file. No directory sync: NTFS journals the rename and Windows
/// does not allow flushing a directory handle from std.
pub fn write_synced(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    drop(f);
    // An antivirus or a sync tool holds a file for a moment only.
    for _ in 0..3 {
        if std::fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    std::fs::rename(&tmp, path)
}

/// True if another Micus window already holds the session. The lock lives until the process exits.
pub fn another_instance_running() -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::{Foundation::{ERROR_ALREADY_EXISTS, GetLastError}, System::Threading::CreateMutexW};
        let name: Vec<u16> = r"Local\Micus".encode_utf16().chain([0]).collect();
        let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        !h.is_null() && GetLastError() == ERROR_ALREADY_EXISTS
    }
    #[cfg(not(windows))]
    false
}

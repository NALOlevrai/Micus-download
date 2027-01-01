//! The two external programs for videos and web links: ffmpeg (any file symphonia cannot read)
//! and yt-dlp (web links). Never bundled: found on disk in a fixed order, or downloaded from their
//! official builds on first need into `%LOCALAPPDATA%\Micus\tools`. Every run is a hidden child
//! process (no console window) inside a job object, so cancelling or quitting stops its children too.

use super::{err, log, sys, task::TaskCtl, Error, Result};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, SystemTime},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Ffmpeg,
    YtDlp,
}

pub const TOOLS: [Tool; 2] = [Tool::Ffmpeg, Tool::YtDlp];

impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Tool::Ffmpeg => "ffmpeg",
            Tool::YtDlp => "yt-dlp",
        }
    }

    pub fn exe(self) -> String {
        format!("{}.exe", self.name())
    }

    /// Download size in MB, for the prompt.
    pub fn download_mb(self) -> u32 {
        match self {
            Tool::Ffmpeg => 97,
            Tool::YtDlp => 18,
        }
    }
}

/// `%LOCALAPPDATA%\Micus\tools`.
pub fn tools_dir() -> PathBuf {
    sys::local_dir().join("tools")
}

/// Where `tool` is: the Settings path (ffmpeg only), the PATH, then Micus's
/// own folder. yt-dlp is always Micus's own copy: `yt-dlp -U` often fails on package-manager installs.
pub fn find(tool: Tool, setting: Option<&Path>) -> Option<PathBuf> {
    find_in(tool, setting, std::env::var_os("PATH").as_deref(), &tools_dir())
}

fn find_in(tool: Tool, setting: Option<&Path>, path_var: Option<&OsStr>, own: &Path) -> Option<PathBuf> {
    let own = own.join(tool.exe());
    if tool == Tool::YtDlp {
        return own.is_file().then_some(own);
    }
    setting
        .map(Path::to_path_buf)
        .into_iter()
        .chain(path_var.into_iter().flat_map(std::env::split_paths).filter(|d| d.is_absolute()).map(|d| d.join(tool.exe())))
        .chain([own])
        .find(|p| p.is_file())
}

/// The tools that are not found.
pub fn missing(ffmpeg_setting: Option<&Path>) -> Vec<Tool> {
    TOOLS.into_iter().filter(|&t| find(t, ffmpeg_setting).is_none()).collect()
}

/// A child process with no console window and UTF-8 output from yt-dlp (Python).
/// Arguments go through `Command` as separate strings, so spaces and accents need no quoting.
pub fn command(exe: &Path) -> Command {
    let mut c = Command::new(exe);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

/// What a finished child printed.
pub struct Ran {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Runs `cmd` (from `command`), handing every output line (stdout and stderr) to `line` as it
/// comes. Cancel kills it and everything it started.
pub fn run(cmd: &mut Command, ctl: &TaskCtl, mut line: impl FnMut(&str)) -> Result<Ran> {
    let name = Path::new(cmd.get_program()).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut child = cmd.spawn().map_err(|e| Error::Msg(format!("Can't start {name} ({e})")))?;
    let job = Job::of(&child);
    let (tx, rx) = mpsc::channel::<(bool, String)>();
    let readers: Vec<_> = [(false, child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>)), (true, child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>))]
        .into_iter()
        .filter_map(|(is_err, s)| s.map(|s| (is_err, s)))
        .map(|(is_err, s)| {
            let tx = tx.clone();
            std::thread::spawn(move || {
                // Split on \r too: some tools redraw one line in place.
                let mut r = BufReader::new(s);
                let mut buf = Vec::new();
                while r.read_until(b'\n', &mut buf).is_ok_and(|n| n > 0) {
                    for part in String::from_utf8_lossy(&buf).split('\r') {
                        let _ = tx.send((is_err, part.trim_end_matches('\n').to_string()));
                    }
                    buf.clear();
                }
            })
        })
        .collect();
    drop(tx);
    let (mut out, mut errs) = (String::new(), String::new());
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok((is_err, l)) => {
                line(&l);
                let s = if is_err { &mut errs } else { &mut out };
                s.push_str(&l);
                s.push('\n');
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if ctl.is_cancelled() {
            drop(job); // kills the child and its children
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Cancelled);
        }
    }
    readers.into_iter().for_each(|r| {
        let _ = r.join();
    });
    let status = child.wait()?;
    Ok(Ran { ok: status.success(), stdout: out, stderr: errs })
}

/// A Windows job object holding one child: closing it kills the child and any process it started
/// (yt-dlp runs ffmpeg), also when Micus itself exits.
struct Job(#[cfg(windows)] windows_sys::Win32::Foundation::HANDLE);

impl Job {
    #[cfg(windows)]
    fn of(child: &std::process::Child) -> Job {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::*;
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if !job.is_null() {
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as _, std::mem::size_of_val(&info) as u32);
                AssignProcessToJobObject(job, child.as_raw_handle() as _);
            }
            Job(job)
        }
    }

    #[cfg(not(windows))]
    fn of(_: &std::process::Child) -> Job {
        Job()
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        #[cfg(windows)]
        if !self.0.is_null() {
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
        }
    }
}

/// "7.1" for ffmpeg, "2026.11.21" for yt-dlp; `None` if it does not run.
pub fn version(tool: Tool, exe: &Path) -> Option<String> {
    let arg = if tool == Tool::Ffmpeg { "-version" } else { "--version" };
    let r = run(command(exe).arg(arg), &TaskCtl::default(), |_| {}).ok().filter(|r| r.ok)?;
    let first = r.stdout.lines().next()?.trim();
    Some(match tool {
        // "ffmpeg version 7.1-essentials_build-www.gyan.dev Copyright…"; BtbN: "N-117…-g…".
        Tool::Ffmpeg => {
            let v = first.strip_prefix("ffmpeg version ")?.split_whitespace().next()?;
            if v.starts_with(|c: char| c.is_ascii_digit()) { v.split('-').next()? } else { v }.to_string()
        }
        Tool::YtDlp => first.to_string(),
    })
}

// ---- download ----

const YTDLP_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
const YTDLP_SUMS: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/SHA2-256SUMS";
/// (zip, checksum file): gyan.dev "essentials", then BtbN if gyan.dev is down.
const FFMPEG_BUILDS: [(&str, &str); 2] = [
    ("https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip", "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip.sha256"),
    ("https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip", "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/checksums.sha256"),
];
/// Bigger than any real build: a runaway download stops here.
const MAX_DOWNLOAD: u64 = 400 << 20;

pub(crate) fn agent() -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    ureq::Agent::config_builder()
        // Windows' own TLS and certificate store: no TLS library compiled in.
        .tls_config(TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build())
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_body(Some(Duration::from_secs(60)))
        .user_agent(concat!("Micus/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn net_err(what: &str, e: impl std::fmt::Display) -> Error {
    Error::Msg(format!("Can't download {what}. Check the internet connection ({e})"))
}

/// The expected SHA-256 of `file` in a checksum file: "hash  name" lines (yt-dlp, BtbN) or a
/// file holding only the hash (gyan.dev).
pub fn expected_hash(sums: &str, file: &str) -> Option<String> {
    let is_hash = |h: &str| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit());
    sums.lines().find_map(|l| {
        let mut parts = l.split_whitespace();
        match (parts.next(), parts.next()) {
            (Some(h), None) if is_hash(h) => Some(h.to_ascii_lowercase()),
            (Some(h), Some(n)) if is_hash(h) && n.trim_start_matches('*') == file => Some(h.to_ascii_lowercase()),
            _ => None,
        }
    })
}

/// The published checksum: a download is never used unchecked.
fn published_hash(agent: &ureq::Agent, what: &str, sums_url: &str, file: &str) -> Result<String> {
    let text = agent.get(sums_url).call().ok().and_then(|r| r.into_body().with_config().limit(1 << 20).read_to_string().ok());
    require_hash(text.as_deref(), what, file).inspect_err(|_| log::line(&format!("tools: no checksum for {file} at {sums_url}")))
}

fn require_hash(sums: Option<&str>, what: &str, file: &str) -> Result<String> {
    sums.and_then(|t| expected_hash(t, file)).ok_or_else(|| Error::Msg(format!("The {what} download is damaged, try again later.")))
}

/// Downloads `url` to `dest`, checking its size and the checksum published at `sums_url`. `progress` gets 0..1.
fn fetch(agent: &ureq::Agent, what: &str, url: &str, sums_url: &str, dest: &Path, ctl: &TaskCtl, progress: &dyn Fn(f32)) -> Result<()> {
    let file = url.rsplit('/').next().unwrap_or_default();
    let want = published_hash(agent, what, sums_url, file)?;
    fetch_to(agent, what, url, &want, dest, ctl, progress)
}

/// `fetch` for a file whose SHA-256 (lowercase hex) is already known.
pub(crate) fn fetch_to(agent: &ureq::Agent, what: &str, url: &str, want: &str, dest: &Path, ctl: &TaskCtl, progress: &dyn Fn(f32)) -> Result<()> {
    // The agent's limit is for the whole body: on a slow line 100 MB take longer than a minute. Cancel stops it at any time.
    let resp = agent.get(url).config().timeout_recv_body(Some(Duration::from_secs(3600))).build().call().map_err(|e| net_err(what, e))?;
    let total = resp.body().content_length();
    let mut body = resp.into_body().into_with_config().limit(MAX_DOWNLOAD).reader();
    let mut out = std::io::BufWriter::new(std::fs::File::create(dest)?);
    let (mut hasher, mut got, mut buf) = (Sha256::new(), 0u64, vec![0u8; 1 << 16]);
    loop {
        ctl.check()?;
        let n = body.read(&mut buf).map_err(|e| net_err(what, e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])?;
        got += n as u64;
        if let Some(t) = total.filter(|t| *t > 0) {
            progress(got as f32 / t as f32);
        }
    }
    out.flush()?;
    if total.is_some_and(|t| t != got) {
        return Err(net_err(what, format!("got {got} of {} bytes", total.unwrap_or(0))));
    }
    let hash: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if !want.eq_ignore_ascii_case(&hash) {
        return err(format!("The {what} download is damaged: its checksum does not match. Try again later."));
    }
    Ok(())
}

/// Copies `…/bin/ffmpeg.exe` out of an ffmpeg build zip.
fn unzip_ffmpeg(zip: &Path, dest: &Path) -> Result<()> {
    let bad = |e: &dyn std::fmt::Display| Error::Msg(format!("The ffmpeg download is damaged ({e})"));
    let mut z = zip::ZipArchive::new(std::fs::File::open(zip)?).map_err(|e| bad(&e))?;
    let name = z.file_names().filter_map(|n| n.ok()).find(|n| n.ends_with("/bin/ffmpeg.exe")).map(|n| n.into_owned()).ok_or_else(|| bad(&"no ffmpeg.exe inside"))?;
    let mut entry = z.by_name(&name).map_err(|e| bad(&e))?;
    std::io::copy(&mut entry, &mut std::fs::File::create(dest)?)?;
    Ok(())
}

/// Downloads `tools` into the tools folder (each written under a temp name, then renamed, so a
/// cancelled or failed download never leaves a broken exe).
pub fn download(tools: &[Tool], ctl: &TaskCtl) -> Result<()> {
    let dir = tools_dir();
    std::fs::create_dir_all(&dir)?;
    let agent = agent();
    let total: u32 = tools.iter().map(|t| t.download_mb()).sum::<u32>().max(1);
    let mut done = 0u32;
    for &tool in tools {
        let share = tool.download_mb() as f32 / total as f32;
        let base = done as f32 / total as f32;
        let progress = |p: f32| ctl.set_progress(base + p * share);
        let exe = dir.join(tool.exe());
        let part = dir.join(format!("{}.part", tool.exe()));
        let r = match tool {
            Tool::YtDlp => fetch(&agent, "yt-dlp", YTDLP_URL, YTDLP_SUMS, &part, ctl, &progress),
            Tool::Ffmpeg => {
                let tmp = sys::TempDir::new("tools")?;
                let zip = tmp.0.join("ffmpeg.zip");
                let mut r = err("no ffmpeg build");
                for (url, sums) in FFMPEG_BUILDS {
                    r = fetch(&agent, "ffmpeg", url, sums, &zip, ctl, &|p| progress(p * 0.95)).and_then(|()| unzip_ffmpeg(&zip, &part));
                    match &r {
                        Err(Error::Cancelled) | Ok(()) => break,
                        Err(e) => log::line(&format!("tools: {url}: {e}")),
                    }
                }
                r
            }
        };
        if let Err(e) = r.and_then(|()| Ok(std::fs::rename(&part, &exe)?)) {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
        if tool == Tool::YtDlp {
            touch_update_stamp();
        }
        done += tool.download_mb();
        log::line(&format!("tools: downloaded {}", exe.display()));
    }
    ctl.set_progress(1.0);
    Ok(())
}

/// Deletes the tools folder (tools found elsewhere stay).
pub fn remove_downloaded() -> Result<()> {
    match std::fs::remove_dir_all(tools_dir()) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => err(format!("Can't remove the tools: one may still be running ({e})")),
        _ => Ok(()),
    }
}

pub fn has_downloaded() -> bool {
    TOOLS.iter().any(|t| tools_dir().join(t.exe()).is_file())
}

// ---- yt-dlp self-update ----

fn stamp() -> PathBuf {
    tools_dir().join("yt-dlp.updated")
}

fn touch_update_stamp() {
    // set_modified: rewriting an empty file does not always move its date.
    let _ = std::fs::File::create(stamp()).and_then(|f| f.set_modified(SystemTime::now()));
}

/// True if yt-dlp has not tried to update itself in the last 24 hours.
pub fn update_due() -> bool {
    let age = std::fs::metadata(stamp()).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok());
    age.is_none_or(|a| a > Duration::from_secs(24 * 3600))
}

/// `yt-dlp -U`: sites change often and old copies stop working.
pub fn update_ytdlp(ctl: &TaskCtl) -> Result<()> {
    let Some(exe) = find(Tool::YtDlp, None) else { return err("yt-dlp is not downloaded") };
    touch_update_stamp(); // once a day, even when offline
    let r = run(command(&exe).arg("-U"), ctl, |_| {})?;
    log::line(&format!("tools: yt-dlp -U: {}", r.stdout.lines().chain(r.stderr.lines()).rfind(|l| !l.trim().is_empty()).unwrap_or("")));
    if r.ok { Ok(()) } else { err("yt-dlp could not update itself. Check the internet connection.") }
}

/// The daily update before a link import; a failure is only logged.
pub fn update_if_due(ctl: &TaskCtl) -> Result<()> {
    if update_due() {
        match update_ytdlp(ctl) {
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(e) => log::line(&format!("tools: {e}")),
            Ok(()) => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_order() {
        let root = crate::core::sys::test_root().join("micus-test-tools dossier é");
        let _ = std::fs::remove_dir_all(&root);
        let [set, p1, p2, own] = ["réglage", "path one", "path two", "own"].map(|d| root.join(d));
        for d in [&set, &p1, &p2, &own] {
            std::fs::create_dir_all(d).unwrap();
        }
        let path_var = std::env::join_paths([&p1, &p2]).unwrap();
        let put = |d: &Path, t: Tool| std::fs::write(d.join(t.exe()), b"x").unwrap();
        let find = |t, setting: Option<&Path>| find_in(t, setting, Some(&path_var), &own);
        let setting = set.join("ffmpeg.exe");
        assert_eq!(find(Tool::Ffmpeg, Some(&setting)), None);
        put(&own, Tool::Ffmpeg);
        assert_eq!(find(Tool::Ffmpeg, Some(&setting)), Some(own.join("ffmpeg.exe")));
        put(&p2, Tool::Ffmpeg);
        assert_eq!(find(Tool::Ffmpeg, Some(&setting)), Some(p2.join("ffmpeg.exe")));
        put(&p1, Tool::Ffmpeg);
        assert_eq!(find(Tool::Ffmpeg, Some(&setting)), Some(p1.join("ffmpeg.exe")));
        put(&set, Tool::Ffmpeg);
        assert_eq!(find(Tool::Ffmpeg, Some(&setting)), Some(setting.clone()));
        // yt-dlp: only Micus's own copy, whatever else exists.
        put(&p1, Tool::YtDlp);
        assert_eq!(find(Tool::YtDlp, None), None);
        put(&own, Tool::YtDlp);
        assert_eq!(find(Tool::YtDlp, None), Some(own.join("yt-dlp.exe")));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An empty or relative PATH entry (`;;`) means the current folder, which may be Downloads.
    #[test]
    fn path_entries_must_be_absolute() {
        let rel = std::path::PathBuf::from("micus-test-relative-path");
        std::fs::create_dir_all(&rel).unwrap();
        std::fs::write(rel.join("ffmpeg.exe"), b"x").unwrap();
        let path_var = std::env::join_paths([std::path::PathBuf::new(), rel.clone()]).unwrap();
        let found = find_in(Tool::Ffmpeg, None, Some(&path_var), &crate::core::sys::test_root().join("micus-test-no-own"));
        let _ = std::fs::remove_dir_all(&rel);
        assert_eq!(found, None);
    }

    #[test]
    fn checksum_files() {
        let h = "a".repeat(64);
        assert_eq!(expected_hash(&format!("{h}\n"), "ffmpeg-release-essentials.zip"), Some(h.clone()));
        let sums = format!("{}  yt-dlp\n{h}  yt-dlp.exe\n{}  yt-dlp_x86.exe\n", "b".repeat(64), "c".repeat(64));
        assert_eq!(expected_hash(&sums, "yt-dlp.exe"), Some(h.clone()));
        assert_eq!(expected_hash(&format!("{}  *other.zip\n{}  *ffmpeg.zip", "d".repeat(64), "E".repeat(64)), "ffmpeg.zip"), Some("e".repeat(64)));
        assert_eq!(expected_hash("<html>not found</html>", "yt-dlp.exe"), None);
        assert!(require_hash(None, "yt-dlp", "yt-dlp.exe").is_err());
        assert!(require_hash(Some("<html>not found</html>"), "yt-dlp", "yt-dlp.exe").is_err());
        assert_eq!(require_hash(Some(&sums), "yt-dlp", "yt-dlp.exe").unwrap(), h);
    }

    #[test]
    fn runs_hidden_and_cancels() {
        // cmd.exe is always there: output comes back line by line, a long run is cancelled.
        let mut lines = Vec::new();
        let r = run(command(Path::new("cmd.exe")).args(["/c", "echo one& echo deux é"]), &TaskCtl::default(), |l| lines.push(l.to_string())).unwrap();
        assert!(r.ok);
        assert_eq!(r.stdout.lines().next(), Some("one"));
        let ctl = std::sync::Arc::new(TaskCtl::default());
        let c = ctl.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            c.cancel();
        });
        let t = std::time::Instant::now();
        assert_eq!(run(command(Path::new("cmd.exe")).args(["/c", "ping -n 30 127.0.0.1"]), &ctl, |_| {}).err(), Some(Error::Cancelled));
        assert!(t.elapsed() < Duration::from_secs(5));
    }
}

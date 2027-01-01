//! Web links through yt-dlp: one call reads the metadata (`--dump-json`, printed before the download starts) and
//! fetches the audio (optionally only a part) into `%TEMP%\Micus`, decode it and delete the download.

use super::{
    decode, err, log,
    model::{Source, SourceInfo},
    sys::TempDir,
    task::TaskCtl,
    tools::{self, Tool},
    Error, Result,
};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// What `--dump-json` says about a link.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LinkInfo {
    pub url: String,
    pub title: String,
    pub uploader: String,
    /// Seconds.
    pub duration: Option<f64>,
    pub thumbnail: Option<String>,
    /// Average audio bitrate of the best audio format, kbps.
    pub abr: Option<f64>,
}

/// True for text that is one web link (what Ctrl+V and a browser drop hand over).
pub fn is_url(text: &str) -> bool {
    let t = text.trim();
    (t.starts_with("https://") || t.starts_with("http://")) && t.len() > 10 && !t.chars().any(char::is_whitespace)
}

pub fn parse_info(url: &str, json: &str) -> Result<LinkInfo> {
    // One JSON object per line; warnings may come first.
    let line = json.lines().find(|l| l.trim_start().starts_with('{')).ok_or_else(|| Error::Msg("yt-dlp gave no information for this link".into()))?;
    let v: serde_json::Value = serde_json::from_str(line).map_err(|e| Error::Msg(format!("yt-dlp gave unreadable information ({e})")))?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).filter(|s| !s.is_empty()).map(str::to_string);
    let f = |k: &str| v.get(k).and_then(|x| x.as_f64()).filter(|x| x.is_finite() && *x > 0.0);
    // The best audio-only format's bitrate (what `-f bestaudio` picks), else the top-level one.
    let best_abr = v.get("formats").and_then(|f| f.as_array()).and_then(|fs| {
        fs.iter()
            .filter(|f| f.get("vcodec").and_then(|c| c.as_str()) == Some("none"))
            .filter_map(|f| f.get("abr").and_then(|a| a.as_f64()))
            .max_by(f64::total_cmp)
    });
    Ok(LinkInfo {
        url: url.to_string(),
        title: s("title").or_else(|| s("fulltitle")).unwrap_or_else(|| "link".into()),
        uploader: s("uploader").or_else(|| s("channel")).or_else(|| s("uploader_id")).unwrap_or_default(),
        duration: f("duration"),
        thumbnail: s("thumbnail").filter(|t| t.starts_with("https://")),
        abr: f("abr").or(best_abr).filter(|a| *a > 0.0),
    })
}

/// A file name from a title: no characters Windows refuses, no reserved names, not too long.
pub fn clean_title(title: &str) -> String {
    let replaced: String = title.chars().map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { ' ' } else { c }).collect();
    let mut name = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.chars().count() > 120 {
        name = name.chars().take(120).collect();
    }
    let name = name.trim_end_matches(['.', ' ']).trim().to_string();
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
    match name {
        n if n.is_empty() => "link".into(),
        n if reserved => format!("{n}_"),
        n => n,
    }
}

/// "12:30" → 750, "1:02:14" → 3734, "90" → 90, "12:30.5" → 750.5. `None` for anything else.
pub fn parse_time(text: &str) -> Option<f64> {
    let parts: Vec<&str> = text.trim().split(':').collect();
    if parts.len() > 3 || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    let (last, rest) = parts.split_last()?;
    let secs: f64 = last.parse().ok().filter(|s: &f64| s.is_finite() && *s >= 0.0)?;
    if !rest.is_empty() && secs >= 60.0 {
        return None;
    }
    let mut total = secs;
    for (i, p) in rest.iter().rev().enumerate() {
        let n: u32 = p.parse().ok()?;
        if i == 0 && parts.len() == 3 && n >= 60 {
            return None; // minutes in h:mm:ss
        }
        total += n as f64 * if i == 0 { 60.0 } else { 3600.0 };
    }
    Some(total)
}

/// Checks the From / To fields (either may be empty) against the length. Returns the part to fetch.
pub fn parse_part(from: &str, to: &str, duration: Option<f64>) -> std::result::Result<Option<(f64, Option<f64>)>, &'static str> {
    let field = |t: &str| if t.trim().is_empty() { Ok(None) } else { parse_time(t).map(Some).ok_or("Use minutes:seconds, like 1:20.") };
    let (a, b) = (field(from)?, field(to)?);
    if a.is_none() && b.is_none() {
        return Ok(None);
    }
    let a = a.unwrap_or(0.0);
    if let Some(d) = duration
        && a >= d
    {
        return Err("From is after the end.");
    }
    if b.is_some_and(|b| b <= a) {
        return Err("To must be after From.");
    }
    Ok(Some((a, b.filter(|b| duration.is_none_or(|d| *b < d)))))
}

/// yt-dlp options shared by every call: only the linked item, no user config, nothing in the user's folders.
fn base_args() -> Vec<OsString> {
    ["--no-playlist", "--playlist-items", "1", "--ignore-config", "--no-cache-dir", "--no-warnings", "--encoding", "utf-8"].map(OsString::from).to_vec()
}

/// Progress lines look like "micus <downloaded> <total> <estimate> <speed>" (bytes, bytes/s, or NA).
const PROGRESS: &str = "download:micus %(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.total_bytes_estimate)s %(progress.speed)s";

pub fn download_args(url: &str, dir: &Path, ffmpeg: &Path, part: Option<(f64, Option<f64>)>) -> Vec<OsString> {
    let mut a = base_args();
    // The audio-only stream as it is (no re-encode), 4 fragments at a time. --dump-json --no-simulate prints the metadata
    // once the page is read (one extraction instead of two) and downloads; --progress because --dump-json implies --quiet.
    a.extend(["-f", "bestaudio/best", "-N", "4", "--dump-json", "--no-simulate", "--progress", "--no-mtime", "--newline", "--progress-template", PROGRESS].map(OsString::from));
    // -P is a plain folder (an -o template would read any % in it as a field).
    a.extend([OsString::from("--ffmpeg-location"), ffmpeg.into(), "-P".into(), dir.into(), "-o".into(), "audio.%(ext)s".into()]);
    if let Some((from, to)) = part {
        a.extend(["--download-sections".into(), format!("*{from}-{}", to.map_or("inf".into(), |t| t.to_string())).into()]);
    }
    // "--" ends the options: a link can never be read as one.
    a.extend(["--", url].map(OsString::from));
    a
}

/// (fraction done if known, speed in bytes/s if known) from a progress line.
pub fn parse_progress(line: &str) -> Option<(Option<f32>, Option<f64>)> {
    let mut it = line.trim().strip_prefix("micus ")?.split_whitespace().map(|x| x.parse::<f64>().ok().filter(|v| v.is_finite()));
    let (done, total, estimate, speed) = (it.next()?, it.next()?, it.next()?, it.next()?);
    let frac = done.zip(total.or(estimate).filter(|t| *t > 0.0)).map(|(d, t)| (d / t).clamp(0.0, 1.0) as f32);
    Some((frac, speed))
}

/// yt-dlp's error in plain words; the original line goes in parentheses (kept in the log).
pub fn friendly_error(stderr: &str) -> String {
    let line = stderr.lines().rev().find(|l| l.contains("ERROR:")).or_else(|| stderr.lines().rev().find(|l| !l.trim().is_empty())).unwrap_or("no details").trim();
    let l = line.to_ascii_lowercase();
    let says = |keys: &[&str]| keys.iter().any(|k| l.contains(k));
    let plain = if says(&["private video", "this video is private"]) {
        "This video is private."
    } else if says(&["country", "geo restrict", "geo-restrict"]) {
        "This video is not available in your country."
    } else if says(&["unsupported url"]) {
        "This site is not supported."
    } else if says(&["confirm your age", "age-restricted", "age restricted", "inappropriate for some users"]) {
        "This video is age-restricted and needs a signed-in account."
    } else if says(&["not a bot", "sign in to confirm", "login required", "log in", "requires authentication", "cookies"]) {
        "The site asks to sign in. Try again later."
    } else if says(&["is live", "live event", "premieres in", "will begin"]) {
        "Live streams and upcoming videos can't be imported."
    } else if says(&["video unavailable", "has been removed", "no longer available", "http error 404", "not found"]) {
        "This video is unavailable."
    } else if says(&["getaddrinfo", "failed to resolve", "unable to download webpage", "timed out", "connection", "network"]) {
        "Can't reach the site. Check the internet connection."
    } else {
        "This link could not be read."
    };
    format!("{plain} ({line})")
}

/// The thumbnail at about 352×198 (RGBA), converted by ffmpeg (webp/jpg → png). `None` on any failure.
pub fn thumbnail(url: &str, ffmpeg: &Path, ctl: &TaskCtl) -> Option<(u32, u32, Vec<u8>)> {
    let tmp = TempDir::new("thumb").ok()?;
    let (src, png) = (tmp.0.join("thumb"), tmp.0.join("thumb.png"));
    let bytes = tools::agent().get(url).call().ok()?.into_body().with_config().limit(8 << 20).read_to_vec().ok()?;
    std::fs::write(&src, bytes).ok()?;
    let mut cmd = tools::command(ffmpeg);
    cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"]).arg(file_arg(&src));
    cmd.args(["-vf", "scale=352:198:force_original_aspect_ratio=increase,crop=352:198", "-frames:v", "1", "-pix_fmt", "rgba"]).arg(file_arg(&png));
    tools::run(&mut cmd, ctl, |_| {}).ok().filter(|r| r.ok)?;
    let mut dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&png).ok()?)).read_info().ok()?;
    let mut buf = vec![0; dec.output_buffer_size()?];
    let info = dec.next_frame(&mut buf).ok()?;
    (info.color_type == png::ColorType::Rgba && info.bit_depth == png::BitDepth::Eight).then(|| (info.width, info.height, buf[..info.buffer_size()].to_vec()))
}

/// A path for ffmpeg's `-i`/output: `file:` so a name starting with "-" or holding ":" is never an option or protocol.
pub fn file_arg(p: &Path) -> OsString {
    let mut s = OsString::from("file:");
    s.push(p);
    s
}

/// Downloads the link's audio (or a part of it), decodes it and deletes the download. `on_info` gets the metadata as soon
/// as yt-dlp has read the page. `speed` gets the download speed in bytes/s.
pub fn fetch(url: &str, part: Option<(f64, Option<f64>)>, ytdlp: &Path, ffmpeg: &Path, speed: &AtomicU64, ctl: &TaskCtl, mut on_info: impl FnMut(&LinkInfo)) -> Result<(LinkInfo, Source)> {
    let dir = TempDir::new("link")?;
    let mut cmd = tools::command(ytdlp);
    cmd.args(download_args(url, &dir.0, ffmpeg, part));
    let mut info = None;
    let r = tools::run(&mut cmd, ctl, |l| {
        if info.is_none() && l.trim_start().starts_with('{') {
            info = parse_info(url, l).ok();
            if let Some(i) = &info {
                on_info(i);
            }
        } else if let Some((frac, s)) = parse_progress(l) {
            if let Some(f) = frac {
                ctl.set_progress(f * 0.9);
            }
            speed.store(s.unwrap_or(0.0) as u64, Ordering::Relaxed);
        }
    })?;
    if !r.ok {
        return Err(Error::Msg(friendly_error(&r.stderr)));
    }
    let info = info.ok_or_else(|| Error::Msg("yt-dlp gave no information for this link".into()))?;
    let file = downloaded_file(&dir.0).ok_or_else(|| Error::Msg(format!("yt-dlp downloaded nothing ({})", r.stdout.lines().last().unwrap_or(""))))?;
    speed.store(0, Ordering::Relaxed);
    let mut src = decode::open(&file, Some(ffmpeg), ctl)?;
    let cut = head_surplus(src.len(), src.rate, part, info.duration) as usize;
    if cut > 0 {
        log::line(&format!("link: the download starts {:.2} s early, cutting it", cut as f64 / src.rate as f64));
        let data = std::mem::take(&mut src.data).into_iter().map(|mut c| c.split_off(cut)).collect();
        src = Source::new(src.rate, data, src.info.clone());
    }
    src.info = SourceInfo {
        name: clean_title(&info.title),
        path: None,
        codec: "link".into(),
        lossless: false,
        bitrate_kbps: info.abr.map(|a| a.round() as u32).or(src.info.bitrate_kbps),
        bit_depth: None,
    };
    src.file = None;
    Ok((info, src))
}

/// Frames to drop from the start of a part: some sites ignore the start of `--download-sections`
/// (YouTube audio comes from 0) or cut at an earlier keyframe, but they stop at the right end.
fn head_surplus(frames: u64, rate: u32, part: Option<(f64, Option<f64>)>, duration: Option<f64>) -> u64 {
    let Some((from, to)) = part else { return 0 };
    let Some(end) = to.or(duration) else { return 0 };
    let extra = frames.saturating_sub(((end - from).max(0.0) * rate as f64) as u64);
    if extra > rate as u64 / 2 { extra } else { 0 }
}

/// The finished download in `dir` (yt-dlp may leave .part/.ytdl files on errors).
fn downloaded_file(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file() && !p.extension().is_some_and(|e| e == "part" || e == "ytdl"))
        .max_by_key(|p| std::fs::metadata(p).map_or(0, |m| m.len()))
}

/// Seconds as "1:02:14" / "12:30".
pub fn fmt_secs(s: f64) -> String {
    let s = s.round() as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// The yt-dlp and ffmpeg paths, or the tools that are missing.
pub fn tools_for_links(ffmpeg_setting: Option<&Path>) -> std::result::Result<(PathBuf, PathBuf), Vec<Tool>> {
    match (tools::find(Tool::YtDlp, None), tools::find(Tool::Ffmpeg, ffmpeg_setting)) {
        (Some(y), Some(f)) => Ok((y, f)),
        _ => Err(tools::missing(ffmpeg_setting)),
    }
}

/// `err` with the tools named, for the CLI and messages.
pub fn need_tools<T>(missing: &[Tool]) -> Result<T> {
    let names: Vec<&str> = missing.iter().map(|t| t.name()).collect();
    err(format!("This needs {} (not found)", names.join(" and ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = include_str!("../../tests/fixtures/ytdlp-dump.json");

    #[test]
    fn parses_ytdlp_json() {
        let i = parse_info("https://example.org/v", &format!("WARNING: something\n{SAMPLE}")).unwrap();
        assert_eq!(i.title, "Big Buck Bunny: été / \"trailer\"?");
        assert_eq!(i.uploader, "Blender Foundation");
        assert_eq!(i.duration, Some(33.0));
        assert_eq!(i.thumbnail.as_deref(), Some("https://upload.wikimedia.org/thumb.jpg"));
        assert_eq!(i.abr, Some(160.0), "best audio-only format");
        assert!(parse_info("u", "ERROR: nothing").is_err());
        assert!(parse_info("u", "{broken").is_err());
        let bare = parse_info("u", r#"{"title": "", "duration": null, "thumbnail": "http://insecure/x.jpg"}"#).unwrap();
        assert_eq!((bare.title.as_str(), bare.duration, bare.thumbnail), ("link", None, None));
    }

    #[test]
    fn titles_become_windows_names() {
        assert_eq!(clean_title("Big Buck Bunny: été / \"trailer\"?"), "Big Buck Bunny été trailer");
        assert_eq!(clean_title("  a\tb\u{7}c...  "), "a b c");
        assert_eq!(clean_title("con"), "con_");
        assert_eq!(clean_title("COM1.mp3"), "COM1.mp3_");
        assert_eq!(clean_title("Computer"), "Computer");
        assert_eq!(clean_title("???"), "link");
        assert_eq!(clean_title(&"é".repeat(300)).chars().count(), 120);
    }

    #[test]
    fn a_part_that_starts_early_loses_its_head() {
        let r = 48_000;
        // YouTube: 0:10 to 0:15 arrives as 0:00 to 0:15.
        assert_eq!(head_surplus(15 * r as u64, r, Some((10.0, Some(15.0))), Some(597.0)), 10 * r as u64);
        // Right length, or a few ms over: kept.
        assert_eq!(head_surplus(5 * r as u64 + 900, r, Some((10.0, Some(15.0))), None), 0);
        // Open end: the length comes from the duration.
        assert_eq!(head_surplus(30 * r as u64, r, Some((570.0, None)), Some(597.0)), 3 * r as u64);
        assert_eq!(head_surplus(30 * r as u64, r, None, Some(597.0)), 0);
        assert_eq!(head_surplus(30 * r as u64, r, Some((570.0, None)), None), 0);
    }

    #[test]
    fn times_and_parts() {
        assert_eq!(parse_time("12:30"), Some(750.0));
        assert_eq!(parse_time("1:02:14"), Some(3734.0));
        assert_eq!(parse_time(" 90 "), Some(90.0));
        assert_eq!(parse_time("0:05.5"), Some(5.5));
        assert_eq!(parse_time("120:00"), Some(7200.0));
        for bad in ["", "1:", ":30", "12:75", "1:60:00", "a:10", "-5", "1:2:3:4"] {
            assert_eq!(parse_time(bad), None, "{bad}");
        }
        assert_eq!(parse_part("", "", Some(100.0)), Ok(None));
        assert_eq!(parse_part("0:10", "", Some(100.0)), Ok(Some((10.0, None))));
        assert_eq!(parse_part("", "1:00", Some(100.0)), Ok(Some((0.0, Some(60.0)))));
        assert_eq!(parse_part("0:10", "5:00", Some(100.0)), Ok(Some((10.0, None))), "a To past the end means the end");
        assert!(parse_part("1:00", "0:30", None).is_err());
        assert!(parse_part("2:00", "", Some(100.0)).is_err());
        assert!(parse_part("x", "", None).is_err());
    }

    #[test]
    fn progress_lines() {
        assert_eq!(parse_progress("micus 500 1000 NA 2048.5"), Some((Some(0.5), Some(2048.5))));
        assert_eq!(parse_progress("micus 500 NA 2000 NA"), Some((Some(0.25), None)));
        assert_eq!(parse_progress("micus 500 NA NA 10"), Some((None, Some(10.0))));
        assert_eq!(parse_progress("[download] Destination: x"), None);
    }

    #[test]
    fn arguments_keep_spaces_accents_and_end_options() {
        let dir = Path::new(r"C:\Users\Ada Byron\AppData\Local\Temp\Micus\link 1 é");
        let ffmpeg = Path::new(r"C:\Program Files\outils é\ffmpeg.exe");
        let a = download_args("-https://x", dir, ffmpeg, Some((750.0, Some(900.5))));
        let has = |x: &OsString| a.contains(x);
        assert!(has(&dir.as_os_str().into()) && has(&ffmpeg.as_os_str().into()), "each path is one argument, unquoted");
        assert!(has(&"*750-900.5".into()));
        assert_eq!(a[a.len() - 2..], [OsString::from("--"), OsString::from("-https://x")], "the link comes after --");
        assert!(download_args("u", dir, ffmpeg, Some((10.0, None))).contains(&"*10-inf".into()));
        assert!(!download_args("u", dir, ffmpeg, None).contains(&"--download-sections".into()));
        assert_eq!(file_arg(Path::new(r"C:\a b\é.mkv")), OsString::from(r"file:C:\a b\é.mkv"));
    }

    #[test]
    fn errors_in_plain_words() {
        assert!(friendly_error("ERROR: [youtube] abc: Private video. Sign in if you've been granted access").starts_with("This video is private."));
        assert!(friendly_error("ERROR: Unsupported URL: https://example.org").starts_with("This site is not supported."));
        assert!(friendly_error("ERROR: [youtube] x: Video unavailable").starts_with("This video is unavailable."));
        assert!(friendly_error("ERROR: [youtube] x: The uploader has not made this video available in your country").starts_with("This video is not available in your country."));
        assert!(friendly_error("ERROR: Unable to download webpage: <urlopen error [Errno 11001] getaddrinfo failed>").starts_with("Can't reach the site."));
        assert!(friendly_error("weird").starts_with("This link could not be read. (weird)"));
        assert!(is_url(" https://youtu.be/x \r\n") && !is_url("hello https://x.y") && !is_url("C:\\a.wav") && !is_url("ftp://x.y/z"));
        assert_eq!(fmt_secs(3734.0), "1:02:14");
        assert_eq!(fmt_secs(750.0), "12:30");
    }
}

//! Freesound API v2 (https://freesound.org/apiv2/): text search, the `preview-*-mp3` files, and the credit
//! line a CC-BY sound needs. Previews only: the full originals need OAuth2. Every call blocks, so callers run
//! it inside a `Task`. The key goes in the `Authorization` header and is never logged.

use super::{err, model::Source, sys, task::TaskCtl, tools, Error, Result};
use serde::Deserialize;
use std::path::Path;

pub const APPLY_URL: &str = "https://freesound.org/apiv2/apply";
const SEARCH_URL: &str = "https://freesound.org/apiv2/search/text/";
const PAGE_SIZE: &str = "30";
/// The longest sound shown, in seconds.
const MAX_SECS: f64 = 120.0;
const FIELDS: &str = "id,name,duration,username,license,url,previews";
/// The credits file of a song folder (a CC-BY sound needs its author named).
pub const CREDITS: &str = "credits.txt";
/// A preview bigger than this is not one (a 3-minute hq mp3 is ~3 MB).
const MAX_PREVIEW: u64 = 16 << 20;
/// Longer sounds get no waveform and no listening: decoded, they would take hundreds of MB.
pub const MAX_LISTEN_SECS: f64 = 60.0;
/// Columns of the mini waveform.
pub const PEAKS: usize = 100;

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub id: u64,
    pub name: String,
    pub secs: f64,
    pub user: String,
    pub license: String,
    /// The sound's page on freesound.org.
    pub url: String,
    pub lq: String,
    pub hq: String,
}

#[derive(Deserialize)]
struct Reply {
    results: Vec<Raw>,
}

#[derive(Deserialize)]
struct Raw {
    id: u64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    duration: f64,
    #[serde(default)]
    username: String,
    #[serde(default)]
    license: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    previews: Previews,
}

#[derive(Deserialize, Default)]
struct Previews {
    #[serde(default, rename = "preview-lq-mp3")]
    lq: String,
    #[serde(default, rename = "preview-hq-mp3")]
    hq: String,
}

/// Only Freesound's own https hosts are fetched, whatever a reply says.
fn trusted(url: &str) -> bool {
    url.strip_prefix("https://").and_then(|r| r.split('/').next()).is_some_and(|h| h == "freesound.org" || h.ends_with(".freesound.org"))
}

/// The results of a search reply. A result without both previews, or longer than `MAX_SECS`, is dropped.
pub fn parse(json: &str) -> Result<Vec<Hit>> {
    let reply: Reply = serde_json::from_str(json).map_err(|e| Error::Msg(format!("Freesound sent an unreadable answer ({e}).")))?;
    Ok(reply
        .results
        .into_iter()
        .filter(|r| trusted(&r.previews.lq) && trusted(&r.previews.hq) && r.duration <= MAX_SECS)
        .map(|r| Hit { id: r.id, name: r.name, secs: r.duration, user: r.username, license: r.license, url: r.url, lq: r.previews.lq, hq: r.previews.hq })
        .collect())
}

/// "https://creativecommons.org/licenses/by-nc/4.0/" -> "CC BY-NC 4.0"; anything else as it came.
pub fn license_label(url: &str) -> String {
    let parts: Vec<&str> = url.trim_end_matches('/').rsplit('/').collect();
    match parts.as_slice() {
        [ver, "zero", ..] => format!("CC0 {ver}"),
        [ver, kind, "licenses", ..] => format!("CC {} {ver}", kind.to_uppercase()),
        _ => url.to_string(),
    }
}

fn net(e: ureq::Error) -> Error {
    match e {
        ureq::Error::StatusCode(401 | 403) => Error::Msg("Freesound refused the API key. Check it in Settings.".into()),
        ureq::Error::StatusCode(429) => Error::Msg("Freesound: too many searches, try again in a minute.".into()),
        e => Error::Msg(format!("Can't reach Freesound. Check the internet connection ({e})")),
    }
}

/// The first page of results for `query`.
pub fn search(key: &str, query: &str, ctl: &TaskCtl) -> Result<Vec<Hit>> {
    ctl.check()?;
    let resp = tools::agent()
        .get(SEARCH_URL)
        .query("query", query)
        .query("filter", format!("duration:[0 TO {MAX_SECS}]"))
        .query("fields", FIELDS)
        .query("page_size", PAGE_SIZE)
        .header("Authorization", format!("Token {key}"))
        .call()
        .map_err(net)?;
    let text = resp.into_body().with_config().limit(4 << 20).read_to_string().map_err(net)?;
    ctl.check()?;
    parse(&text)
}

/// Downloads a preview into `dest` (through a temp name, so a cancel never leaves half a file).
pub fn download(url: &str, dest: &Path, ctl: &TaskCtl) -> Result<()> {
    if !trusted(url) {
        return err("Freesound sent an unexpected address.");
    }
    ctl.check()?;
    let bytes = tools::agent().get(url).call().map_err(net)?.into_body().with_config().limit(MAX_PREVIEW).read_to_vec().map_err(net)?;
    ctl.check()?;
    let mut tmp = dest.as_os_str().to_owned();
    tmp.push(".part");
    let tmp = std::path::PathBuf::from(tmp);
    let done = std::fs::write(&tmp, &bytes).and_then(|()| std::fs::rename(&tmp, dest));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(done?)
}

/// `PEAKS` columns of the loudest sample (any channel), scaled so the loudest column is 1.
pub fn peaks(s: &Source) -> Vec<f32> {
    let len = s.data.first().map_or(0, Vec::len);
    let mut out: Vec<f32> = (0..PEAKS)
        .map(|i| {
            let (a, b) = (len * i / PEAKS, len * (i + 1) / PEAKS);
            s.data.iter().flat_map(|ch| ch[a..b].iter()).fold(0.0f32, |m, x| m.max(x.abs()))
        })
        .collect();
    let top = out.iter().copied().fold(0.0f32, f32::max);
    if top > 0.0 {
        out.iter_mut().for_each(|x| *x /= top);
    }
    out
}

/// Every Freesound sound is brought to this peak (-1 dBFS), whatever level it was uploaded at.
const TARGET_PEAK: f32 = 0.891;
/// The most a quiet sound is raised (+24 dB): a near-silent file stays quiet instead of turning into noise.
const MAX_GAIN: f32 = 15.85;

/// The gain that brings `peak` to the target: it can also lower a sound that is too hot.
pub fn level_gain(peak: f32) -> f32 {
    if peak > 1e-6 { (TARGET_PEAK / peak).min(MAX_GAIN) } else { 1.0 }
}

/// The decoded sound at the common level. A new source with no file behind it: the downloaded mp3 is never
/// touched, and the session keeps this leveled copy (decoding the mp3 again would give the quiet one).
pub fn level(s: Source) -> Source {
    let peak = s.data.iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()));
    let g = level_gain(peak);
    let mut data = s.data;
    data.iter_mut().flatten().for_each(|x| *x *= g);
    Source::new(s.rate, data, s.info)
}

/// "name - author - licence - page", one line of `credits.txt`.
pub fn credit_line(h: &Hit) -> String {
    let one = |s: &str| s.replace(['\r', '\n'], " ");
    format!("{} - {} - {} - {}", one(&h.name), one(&h.user), license_label(&h.license), h.url)
}

/// Adds the credit of `h` to `dir`\credits.txt unless its page is already there.
pub fn add_credit(dir: &Path, h: &Hit) -> Result<()> {
    let path = dir.join(CREDITS);
    let mut text = match std::fs::read_to_string(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        r => r?, // locked, or saved in another encoding: never replaced
    };
    if text.lines().any(|l| l.ends_with(&h.url)) {
        return Ok(());
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&credit_line(h));
    text.push('\n');
    Ok(sys::write_synced(&path, &text)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::SourceInfo;

    const SAMPLE: &str = include_str!("../../tests/fixtures/freesound-search.json");

    #[test]
    fn a_search_reply_gives_its_results() {
        let hits = parse(SAMPLE).unwrap();
        assert_eq!(hits.len(), 2, "the result without previews is dropped");
        let long = parse(&SAMPLE.replace("61.5", "120.5")).unwrap();
        assert_eq!(long.iter().map(|h| h.id).collect::<Vec<_>>(), [413854], "and one over 2 minutes");
        assert_eq!(parse(&SAMPLE.replace("61.5", "120")).unwrap().len(), 2);
        let h = &hits[0];
        assert_eq!((h.id, h.name.as_str(), h.user.as_str()), (413854, "Door Slam Heavy.wav", "somebody"));
        assert!((h.secs - 2.35).abs() < 1e-9);
        assert!(h.lq.ends_with("-lq.mp3") && h.hq.ends_with("-hq.mp3") && h.url.ends_with("/sounds/413854/"));
        assert_eq!(credit_line(h), "Door Slam Heavy.wav - somebody - CC BY 4.0 - https://freesound.org/people/somebody/sounds/413854/");
        assert_eq!(license_label(&hits[1].license), "CC0 1.0");
    }

    #[test]
    fn sounds_are_leveled_to_the_target_with_a_capped_boost() {
        let src = |amp: f32| Source::new(8000, vec![vec![0.0, amp, -amp / 2.0]], SourceInfo { name: "x".into(), path: None, codec: "mp3".into(), lossless: false, bitrate_kbps: None, bit_depth: None });
        let peak = |s: &Source| s.data[0].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!((peak(&level(src(0.1))) - TARGET_PEAK).abs() < 1e-4, "a quiet sound is raised to the target");
        assert!((peak(&level(src(1.0))) - TARGET_PEAK).abs() < 1e-4, "a hot one is lowered");
        assert!((peak(&level(src(0.001))) - 0.001 * MAX_GAIN).abs() < 1e-5, "a near-silent one is only raised by the cap");
        assert_eq!(level_gain(0.0), 1.0, "silence is left alone");
    }

    #[test]
    fn broken_or_foreign_replies_are_refused() {
        assert!(parse("<html>").is_err());
        let foreign = SAMPLE.replace("https://cdn.freesound.org", "https://evil.example");
        assert!(parse(&foreign).unwrap().is_empty());
        assert!(!trusted("https://freesound.org.evil.example/a.mp3") && trusted("https://cdn.freesound.org/a.mp3"));
    }

    #[test]
    fn credits_are_added_once_per_sound() {
        let d = crate::core::sys::test_root().join("micus-test-credits é");
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let hits = parse(SAMPLE).unwrap();
        add_credit(&d, &hits[0]).unwrap();
        add_credit(&d, &hits[0]).unwrap();
        add_credit(&d, &hits[1]).unwrap();
        let text = std::fs::read_to_string(d.join(CREDITS)).unwrap();
        assert_eq!(text.lines().count(), 2, "{text}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn peaks_are_scaled_to_the_loudest_column() {
        let mut data = vec![0.0f32; 1000];
        data[500] = -0.5;
        data[10] = 0.25;
        let s = Source::new(8000, vec![data], SourceInfo::default());
        let p = peaks(&s);
        assert_eq!(p.len(), PEAKS);
        assert_eq!((p[50], p[1]), (1.0, 0.5));
    }

    /// The real service. `FREESOUND_KEY=... cargo test --profile fast -- --ignored freesound`
    #[test]
    #[ignore]
    fn freesound_answers_a_real_search() {
        let key = std::env::var("FREESOUND_KEY").expect("set FREESOUND_KEY");
        let hits = search(&key, "door", &TaskCtl::default()).unwrap();
        assert!(!hits.is_empty());
        let d = crate::core::sys::test_root().join("micus-test-freesound");
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("p.mp3");
        download(&hits[0].lq, &f, &TaskCtl::default()).unwrap();
        assert!(std::fs::metadata(&f).unwrap().len() > 1000);
    }

    /// D28: a credits file that cannot be read is never replaced.
    #[test]
    fn unreadable_credits_are_left_alone() {
        let d = crate::core::sys::test_root().join("micus-test-credits-latin");
        std::fs::create_dir_all(&d).unwrap();
        let latin = b"Porte - Andr\xe9 - CC BY 4.0 - https://freesound.org/x/\n";
        std::fs::write(d.join(CREDITS), latin).unwrap();
        assert!(add_credit(&d, &parse(SAMPLE).unwrap()[0]).is_err());
        assert_eq!(std::fs::read(d.join(CREDITS)).unwrap(), latin);
        let _ = std::fs::remove_dir_all(&d);
    }
}

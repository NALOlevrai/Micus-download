//! Decodes any file symphonia reads (wav, mp3, flac, ogg/vorbis, aac/m4a, alac, aiff, caf…)
//! at its own sample rate and channel count, after checking it fits in free memory.

use super::{
    err,
    model::{Source, SourceInfo},
    sys,
    task::TaskCtl,
    Error, Result,
};
use std::path::Path;
use symphonia::core::{
    codecs::audio::{well_known::*, AudioCodecId, AudioDecoderOptions},
    errors::Error as SymError,
    formats::{probe::Hint, FormatOptions, TrackType},
    io::MediaSourceStream,
    meta::MetadataOptions,
};

/// Bytes a decoded source takes in memory.
pub fn estimate_bytes(frames: u64, channels: u64) -> u64 {
    frames.saturating_mul(channels).saturating_mul(4)
}

/// Clear error if `need` bytes would not fit in `free`.
pub fn check_fits(need: u64, free: Option<u64>) -> Result<()> {
    match free {
        Some(free) if need > free => Err(super::Error::Unavailable(format!(
            "This file needs about {:.1} GB of memory and only {:.1} GB is free. Close other programs or open a shorter file.",
            need as f64 / 1e9,
            free as f64 / 1e9
        ))),
        _ => Ok(()),
    }
}

/// (codec name, lossless) for the export rule.
fn codec_name(id: AudioCodecId, path: &Path) -> (String, bool) {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let name = match id {
        CODEC_ID_MP3 => "mp3",
        CODEC_ID_VORBIS => "ogg",
        CODEC_ID_FLAC => "flac",
        CODEC_ID_AAC => "aac",
        CODEC_ID_ALAC => "alac",
        CODEC_ID_OPUS => "opus",
        _ if (CODEC_ID_PCM_S32LE..=CODEC_ID_PCM_F64BE_PLANAR).contains(&id) => {
            return (if ext == "wav" { "wav" } else { "pcm" }.into(), true);
        }
        _ => "other",
    };
    // symphonia numbers its well-known lossless codecs FLAC..=TRUEHD.
    (name.into(), (CODEC_ID_FLAC..=CODEC_ID_TRUEHD).contains(&id))
}

/// How far a decode is: by frames when the header gave the length, else by the share of the file read
/// (an MP3 with no length in its header would sit at 0 % the whole time).
fn fraction(have: u64, est_frames: u64, audio_bytes: u64, file_len: u64) -> Option<f32> {
    let p = if est_frames > 0 { have as f64 / est_frames as f64 } else if file_len > 0 { audio_bytes as f64 / file_len as f64 } else { return None };
    Some(p.min(0.99) as f32)
}

/// Length in seconds from the file header, without decoding (None if the header does not say).
pub fn probe_duration(path: &Path) -> Option<f64> {
    let file = std::fs::File::open(path).ok()?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let format = symphonia::default::get_probe().probe(&hint, mss, FormatOptions::default(), MetadataOptions::default()).ok()?;
    let track = format.default_track(TrackType::Audio)?;
    let rate = track.codec_params.as_ref()?.audio()?.sample_rate?;
    Some(track.num_frames? as f64 / rate as f64)
}

pub fn decode(path: &Path, ctl: &TaskCtl) -> Result<Source> {
    let shown = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let file = std::fs::File::open(path).map_err(|e| Error::Msg(format!("Cannot open {}: {e}", path.display())))?;
    let file_ref = super::model::FileRef::of(path);
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| Error::Unsupported(format!("{shown} is damaged or in an unsupported format ({e})")))?;
    let track = format.default_track(TrackType::Audio).ok_or_else(|| Error::Unsupported(format!("{shown}: no sound found")))?;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or_else(|| Error::Unsupported(format!("{shown}: unsupported sound format")))?
        .clone();
    let track_id = track.id;
    let est_frames = track.num_frames.unwrap_or(0);
    let mut channels = params.channels.as_ref().map_or(0, |c| c.count());
    let free = sys::free_ram();
    check_fits(estimate_bytes(est_frames, channels as u64), free)?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .map_err(|_| Error::Unsupported(format!("{shown}: unsupported sound format")))?;

    let mut data: Vec<Vec<f32>> = Vec::new();
    let mut tmp: Vec<Vec<f32>> = Vec::new();
    let mut rate = params.sample_rate.unwrap_or(0);
    let mut since_check = 0usize;
    let file_len = std::fs::metadata(path).map_or(0, |m| m.len());
    let (mut bad_packets, mut packets, mut non_finite) = (0usize, 0usize, 0usize);
    // Audio bytes read: the real audio bitrate, even inside a video file.
    let mut audio_bytes = 0u64;
    loop {
        ctl.check()?;
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) | Err(SymError::ResetRequired) => break,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return err(format!("{shown}: read error: {e}")),
        };
        if packet.track_id != track_id {
            continue;
        }
        audio_bytes += packet.data.len() as u64;
        packets += 1;
        let buf = match decoder.decode(&packet) {
            Ok(b) => b,
            Err(SymError::DecodeError(_)) | Err(SymError::IoError(_)) => {
                bad_packets += 1;
                continue;
            }
            Err(e) => return err(format!("{shown}: decode error: {e}")),
        };
        if data.is_empty() {
            channels = buf.spec().channels().count();
            rate = buf.spec().rate();
            check_fits(estimate_bytes(est_frames, channels as u64), free)?;
            // Exact reservation: growing by doubling would need twice the memory on long files.
            data = (0..channels).map(|_| Vec::with_capacity(est_frames as usize)).collect();
        }
        buf.copy_to_vecs_planar::<f32>(&mut tmp);
        for (d, t) in data.iter_mut().zip(&mut tmp) {
            // A float file can hold inf or NaN; one of them would turn Normalize and the mix silent.
            for x in t.iter_mut().filter(|x| !x.is_finite()) {
                *x = 0.0;
                non_finite += 1;
            }
            d.extend_from_slice(t);
        }
        since_check += buf.frames();
        if since_check > 1 << 20 {
            since_check = 0;
            let have = data[0].len() as u64;
            if let Some(p) = fraction(have, est_frames, audio_bytes, file_len) {
                ctl.set_progress(p);
            }
            // Length unknown up front (some MP3s): stop before memory runs out.
            if have > est_frames {
                check_fits(estimate_bytes(have, channels as u64), free)?;
            }
        }
    }
    // Many bad packets mean a format change mid-file or a broken file, not a few damaged frames:
    // refuse, so `open` hands the file to ffmpeg instead of silently keeping only the start.
    // (A few bad packets are normal for MP3, even 60 in a 2 h podcast: they stay a log line.)
    if mostly_bad(bad_packets, packets) {
        return Err(Error::Unsupported(format!("{shown} changes format partway or is damaged ({bad_packets} of {packets} parts unreadable)")));
    }
    if non_finite > 0 {
        super::log::line(&format!("decode {shown}: replaced {non_finite} non-finite samples with silence"));
    }
    if bad_packets > 0 {
        super::log::line(&format!("decode {shown}: skipped {bad_packets} damaged packets"));
    }
    let frames = data.first().map_or(0, Vec::len);
    if frames == 0 || rate == 0 {
        return err(format!("{shown}: no sound could be decoded"));
    }
    let (codec, lossless) = codec_name(params.codec, path);
    let secs = frames as f64 / rate as f64;
    let info = SourceInfo {
        name: path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
        path: Some(path.to_path_buf()),
        codec,
        lossless,
        bitrate_kbps: (!lossless && secs > 0.0).then(|| (audio_bytes as f64 * 8.0 / secs / 1000.0).round() as u32),
        bit_depth: if lossless { params.bits_per_sample } else { None },
    };
    ctl.set_progress(1.0);
    let mut src = Source::new(rate, data, info);
    src.file = file_ref;
    Ok(src)
}

/// What the Open dialog lists besides `FFMPEG_EXTENSIONS` (symphonia reads these).
pub const OPEN_EXTENSIONS: &[&str] = &["wav", "mp3", "flac", "ogg", "oga", "m4a", "mp4", "aac", "aif", "aiff", "caf"];

/// Files worth asking for ffmpeg when symphonia cannot read them (videos and rarer audio formats).
pub const FFMPEG_EXTENSIONS: &[&str] = &[
    "mkv", "webm", "mov", "avi", "wmv", "flv", "m4v", "mpg", "mpeg", "ts", "m2ts", "mts", "3gp", "vob", "ogv", "opus", "wma", "mka", "ac3", "eac3", "dts", "amr", "ape", "wv", "tta", "mp2",
];

/// Every extension the Open dialogs list.
pub fn sound_and_video() -> Vec<&'static str> {
    [OPEN_EXTENSIONS, FFMPEG_EXTENSIONS].concat()
}

pub fn wants_ffmpeg(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| FFMPEG_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Any file with sound: symphonia first, then ffmpeg (if given) for what symphonia cannot read.
pub fn open(path: &Path, ffmpeg: Option<&Path>, ctl: &TaskCtl) -> Result<Source> {
    match (decode(path, ctl), ffmpeg) {
        (Err(Error::Unsupported(m)), Some(f)) => {
            super::log::line(&format!("decode: {m}; trying ffmpeg"));
            via_ffmpeg(path, f, ctl)
        }
        (r, _) => r,
    }
}

/// ffmpeg extracts the first audio stream to a temp float WAV (lossless, any rate and channel
/// count), which is decoded and deleted. The source keeps the original codec and bitrate for the
/// export rule, and is not tied to the file (the session keeps its own copy).
fn via_ffmpeg(path: &Path, ffmpeg: &Path, ctl: &TaskCtl) -> Result<Source> {
    use super::{link::file_arg, sys::TempDir, tools};
    let shown = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if !path.is_file() {
        return err(format!("Cannot open {}", path.display()));
    }
    let tmp = TempDir::new("ffmpeg")?;
    let wav = tmp.0.join("audio.wav");
    let mut cmd = tools::command(ffmpeg);
    cmd.args(["-nostdin", "-hide_banner", "-nostats", "-progress", "pipe:1", "-y", "-i"]).arg(file_arg(path));
    cmd.args(["-vn", "-map", "0:a:0", "-c:a", "pcm_f32le", "-f", "wav"]).arg(file_arg(&wav));
    let mut duration = None;
    let r = tools::run(&mut cmd, ctl, |l| {
        if duration.is_none() {
            duration = parse_ffmpeg_duration(l);
        }
        if let (Some(d), Some(us)) = (duration, l.strip_prefix("out_time_us=").and_then(|v| v.trim().parse::<f64>().ok())) {
            ctl.set_progress((us / 1e6 / d) as f32 * 0.8);
        }
    })?;
    if !r.ok {
        let last = r.stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
        return if r.stderr.contains("matches no streams") || r.stderr.contains("does not contain any stream") {
            err(format!("{shown}: no sound found"))
        } else {
            err(format!("{shown} is damaged or in an unsupported format (ffmpeg: {last})"))
        };
    }
    let mut src = decode(&wav, ctl)?;
    let (codec, kbps) = parse_ffmpeg_audio(&r.stderr).unwrap_or(("other".into(), None));
    let lossless = codec.starts_with("pcm_") || ["flac", "alac", "wavpack", "ape", "tta", "truehd", "mlp"].contains(&codec.as_str());
    src.info = SourceInfo {
        name: path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
        path: Some(path.to_path_buf()),
        codec,
        lossless,
        bitrate_kbps: if lossless { None } else { kbps },
        bit_depth: None,
    };
    src.file = None;
    Ok(src)
}

/// "  Duration: 00:01:02.35, start: …" → 62.35 s.
fn parse_ffmpeg_duration(line: &str) -> Option<f64> {
    let t = line.trim().strip_prefix("Duration: ")?.split(',').next()?;
    let mut parts = t.split(':').map(|p| p.parse::<f64>().ok());
    let (h, m, s) = (parts.next()??, parts.next()??, parts.next()??);
    Some(h * 3600.0 + m * 60.0 + s).filter(|d| *d > 0.0)
}

/// (codec, kbps) of the input's first audio stream, from ffmpeg's stream list
/// ("Stream #0:1(eng): Audio: aac (LC) (mp4a / 0x6134706D), 44100 Hz, stereo, fltp, 128 kb/s").
fn parse_ffmpeg_audio(stderr: &str) -> Option<(String, Option<u32>)> {
    // The input's streams come before "Output #0".
    let input = stderr.split("Output #0").next()?;
    let line = input.lines().find(|l| l.trim_start().starts_with("Stream #") && l.contains(": Audio: "))?;
    let rest = line.split(": Audio: ").nth(1)?;
    let codec = rest.split([' ', ',']).next()?.to_ascii_lowercase();
    let kbps = rest.split(", ").find_map(|p| p.trim().strip_suffix(" (default)").unwrap_or(p.trim()).strip_suffix(" kb/s")?.parse().ok());
    Some((codec, kbps))
}

/// More than 10 bad packets and over 1 % of all: a format change mid-file or a broken file, not damaged frames.
fn mostly_bad(bad: usize, packets: usize) -> bool {
    bad > 10 && bad * 100 > packets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmpeg_output_lines() {
        assert_eq!(parse_ffmpeg_duration("  Duration: 00:01:02.35, start: 0.000000, bitrate: 1234 kb/s"), Some(62.35));
        assert_eq!(parse_ffmpeg_duration("  Duration: N/A, bitrate: N/A"), None);
        let log = "Input #0, matroska,webm, from 'file:C:\\a b\\é.mkv':\n  Duration: 00:00:05.00\n  Stream #0:0: Video: h264 (High), yuv420p\n  Stream #0:1(fre): Audio: aac (LC) (mp4a / 0x6134706D), 44100 Hz, stereo, fltp, 128 kb/s (default)\nOutput #0, wav, to 'file:x':\n  Stream #0:0: Audio: pcm_f32le, 44100 Hz, stereo, flt, 2822 kb/s\n";
        assert_eq!(parse_ffmpeg_audio(log), Some(("aac".into(), Some(128))));
        let opus = "Input #0, matroska,webm:\n  Stream #0:0(eng): Audio: opus, 48000 Hz, stereo, fltp (default)\nOutput #0, wav:\n  Stream #0:0: Audio: pcm_f32le, 48000 Hz, stereo, flt, 3072 kb/s\n";
        assert_eq!(parse_ffmpeg_audio(opus), Some(("opus".into(), None)));
        assert!(wants_ffmpeg(Path::new("C:/a b/clip é.MKV")) && !wants_ffmpeg(Path::new("x.mp3")));
    }

    #[test]
    fn inf_and_nan_samples_become_silence() {
        let dir = crate::core::sys::test_root().join("micus-test-inf");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("inf.wav");
        let spec = hound::WavSpec { channels: 1, sample_rate: 8000, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        for x in [0.5f32, f32::INFINITY, f32::NAN, -0.25, f32::NEG_INFINITY] {
            w.write_sample(x).unwrap();
        }
        w.finalize().unwrap();
        let src = decode(&path, &TaskCtl::default()).unwrap();
        assert_eq!(src.data, vec![vec![0.5, 0.0, 0.0, -0.25, 0.0]]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn progress_by_frames_or_by_bytes_when_the_length_is_unknown() {
        assert_eq!(fraction(50, 200, 0, 0), Some(0.25));
        assert_eq!(fraction(5, 0, 300, 1200), Some(0.25));
        assert_eq!(fraction(5, 0, 300, 0), None);
        assert_eq!(fraction(300, 200, 0, 0), Some(0.99)); // a header that said too little: never 100 % before the end
    }

    #[test]
    fn mp3_changing_format_is_refused_not_cut_short() {
        use crate::core::{encode, model::Project};
        let dir = crate::core::sys::test_root().join("micus-test-mp3-change é");
        std::fs::create_dir_all(&dir).unwrap();
        let make = |rate: u32, channels: usize, name: &str| {
            let data = (0..channels).map(|_| (0..rate as usize * 2).map(|i| (i as f32 * 0.05).sin() * 0.5).collect()).collect();
            let p = Project::from_source(std::sync::Arc::new(Source::new(rate, data, SourceInfo::default())));
            let path = dir.join(name);
            encode::export(&p, 0..p.len(), encode::find("mp3").unwrap(), &encode::EncodeOpts { bit_depth: 16, mp3_kbps: 128 }, &path, &TaskCtl::default()).unwrap();
            std::fs::read(path).unwrap()
        };
        let joined = dir.join("podcast.mp3");
        std::fs::write(&joined, [make(44_100, 1, "a.mp3"), make(48_000, 2, "b.mp3")].concat()).unwrap();
        assert!(matches!(decode(&joined, &TaskCtl::default()), Err(Error::Unsupported(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_few_bad_packets_in_a_long_file_are_not_a_format_change() {
        assert!(!mostly_bad(60, 275_000)); // 0.02 % of a 2 h podcast
        assert!(!mostly_bad(10, 20)); // a short clip: a log line
        assert!(mostly_bad(11, 20)); // most of a short file
        assert!(mostly_bad(5_000, 275_000)); // a format change: everything after it fails
    }

    #[test]
    fn memory_guard_and_bad_files() {
        assert!(check_fits(estimate_bytes(1000, 2), Some(1 << 30)).is_ok());
        let e = check_fits(estimate_bytes(7200 * 48_000, 2), Some(1 << 30)).unwrap_err();
        assert!(e.to_string().contains("2.8 GB"), "{e}");
        assert_eq!(estimate_bytes(u64::MAX / 2, 8), u64::MAX, "a header that lies does not wrap around");
        let dir = crate::core::sys::test_root().join("micus-test-bad");
        std::fs::create_dir_all(&dir).unwrap();
        let junk = dir.join("pas un son.mp3");
        std::fs::write(&junk, b"this is not audio at all").unwrap();
        assert!(decode(&junk, &TaskCtl::default()).unwrap_err().to_string().contains("damaged or in an unsupported format"));
        assert!(decode(&dir.join("missing.wav"), &TaskCtl::default()).unwrap_err().to_string().contains("Cannot open"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

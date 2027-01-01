//! Export formats. Adding one = a new file implementing `Encoder` + one line in `ENCODERS`.
//! No quality settings: each encoder applies the common defaults (see `export::encode_opts`).

mod flac;
mod mp3;
mod ogg;
mod wav;

pub use flac::MAX_RATE as FLAC_MAX_RATE;
use super::{model::Project, render::Chunks, task::TaskCtl, Error, Result};
use std::{fmt::Display, fs::File, ops::Range, path::Path};

/// Derived from the sources by `export::encode_opts`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EncodeOpts {
    /// WAV and FLAC: 16 or 24.
    pub bit_depth: u16,
    /// MP3: a standard bitrate.
    pub mp3_kbps: u32,
}

pub trait Encoder: Sync {
    /// Identifier and file extension ("mp3").
    fn key(&self) -> &'static str;
    /// Menu label ("MP3").
    fn name(&self) -> &'static str;
    fn lossless(&self) -> bool;
    /// Encodes every chunk into `file` at the project rate and channel count.
    fn encode(&self, chunks: &mut Chunks, opts: &EncodeOpts, file: File, ctl: &TaskCtl) -> Result<()>;
}

/// Menu order (MP3 / OGG / WAV / FLAC).
pub static ENCODERS: &[&dyn Encoder] = &[&mp3::Mp3, &ogg::Ogg, &wav::Wav, &flac::Flac];

pub fn find(key: &str) -> Option<&'static dyn Encoder> {
    ENCODERS.iter().copied().find(|e| e.key() == key)
}

/// The encoder for a path's extension (case-insensitive).
pub fn for_path(path: &Path) -> Option<&'static dyn Encoder> {
    find(&path.extension()?.to_str()?.to_ascii_lowercase())
}

pub const MP3_KBPS: [u32; 13] = [32, 40, 48, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];

/// Smallest standard MP3 bitrate at or above `kbps` (320 at most).
pub fn round_up_kbps(kbps: u32) -> u32 {
    MP3_KBPS.iter().copied().find(|&k| k >= kbps).unwrap_or(320)
}

const CHUNK: usize = 1 << 16;

/// Renders `range` and writes it to `path` through a temporary file next to it, so a failed or
/// cancelled export never leaves a broken file or destroys an existing one.
pub fn export(p: &Project, range: Range<u64>, enc: &dyn Encoder, opts: &EncodeOpts, path: &Path, ctl: &TaskCtl) -> Result<()> {
    if range.is_empty() || p.channels == 0 {
        return Err(Error::Msg("Nothing to export".into()));
    }
    let mut name = path.file_name().ok_or_else(|| Error::Msg("Missing file name".into()))?.to_os_string();
    name.push(".micus-tmp");
    let tmp = path.with_file_name(name);
    let file = File::create(&tmp).map_err(|e| Error::Msg(format!("Cannot write {}: {e}", path.display())))?;
    let mut chunks = Chunks::new(p, range, CHUNK);
    // The data is synced before the rename: a power cut right after "Saved" must not leave the target empty.
    let r = enc.encode(&mut chunks, opts, file, ctl).and_then(|_| Ok(std::fs::OpenOptions::new().write(true).open(&tmp)?.sync_all()?)).and_then(|_| Ok(std::fs::rename(&tmp, path)?));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

pub(crate) fn fail(e: impl Display) -> Error {
    Error::Msg(format!("Export failed: {e}"))
}

/// f32 to signed integer with `bits` bits, clipped: the inverse of the decoder (full scale is 2^(bits-1)), so an untouched sound is saved bit for bit.
pub(crate) fn to_int(x: f32, bits: u16) -> i32 {
    let full = 1i32 << (bits - 1);
    ((x.clamp(-1.0, 1.0) as f64 * full as f64).round() as i32).min(full - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{decode, edit::tests::ramp, model::Source, model::SourceInfo};
    use std::sync::Arc;

    fn sine_project(rate: u32, channels: usize, secs: f32) -> Project {
        let n = (rate as f32 * secs) as usize;
        let data = (0..channels)
            .map(|c| (0..n).map(|i| (i as f32 * (440.0 + c as f32 * 220.0) * std::f32::consts::TAU / rate as f32).sin() * 0.5).collect())
            .collect();
        Project::from_source(Arc::new(Source::new(rate, data, SourceInfo::default())))
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn roundtrip_every_format() {
        let dir = crate::core::sys::test_root().join("micus-test-enc dossier é");
        std::fs::create_dir_all(&dir).unwrap();
        for channels in [1, 2] {
            let p = sine_project(44_100, channels, 1.5);
            for enc in ENCODERS {
                let path = dir.join(format!("son été {channels}.{}", enc.key()));
                let opts = EncodeOpts { bit_depth: 16, mp3_kbps: 192 };
                export(&p, 0..p.len(), *enc, &opts, &path, &TaskCtl::default()).unwrap();
                let src = decode::decode(&path, &TaskCtl::default()).unwrap();
                assert_eq!((src.rate, src.channels() as usize), (44_100, channels), "{}", enc.key());
                // Exact length for every format (MP3 through its gapless Info tag).
                assert_eq!(src.len(), p.len(), "{}", enc.key());
                if enc.lossless() {
                    let orig = &p.tracks[0].blocks[0].source.data[0];
                    let err = orig.iter().zip(&src.data[0]).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
                    assert!(err < 1.0 / 30_000.0, "{} error {err}", enc.key());
                }
                for c in 0..channels {
                    let r = rms(&src.data[c][5000..50_000]);
                    assert!((r - 0.5 / 2f32.sqrt()).abs() < 0.02, "{} rms {r}", enc.key());
                }
                assert_eq!(src.info.codec, enc.key());
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wav_24_bit_and_size_limit() {
        let dir = crate::core::sys::test_root().join("micus-test-wav24");
        std::fs::create_dir_all(&dir).unwrap();
        let p = Project::from_source(ramp(48_000, 2, 1000));
        let path = dir.join("a.wav");
        export(&p, 0..1000, find("wav").unwrap(), &EncodeOpts { bit_depth: 24, mp3_kbps: 192 }, &path, &TaskCtl::default()).unwrap();
        let src = decode::decode(&path, &TaskCtl::default()).unwrap();
        assert_eq!(src.info.bit_depth, Some(24));
        // 4 GB check happens before writing anything: a fake 7 h 96 kHz stereo range.
        let huge = 7 * 3600 * 96_000;
        let mut p2 = p.clone();
        p2.tracks[0].blocks[0].offset = huge;
        let e = export(&p2, 0..huge + 1000, find("wav").unwrap(), &EncodeOpts { bit_depth: 24, mp3_kbps: 192 }, &dir.join("b.wav"), &TaskCtl::default());
        assert!(e.unwrap_err().to_string().contains("FLAC"));
        assert!(!dir.join("b.wav").exists() && !dir.join("b.wav.micus-tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn helpers() {
        assert_eq!(round_up_kbps(130), 160);
        assert_eq!(round_up_kbps(999), 320);
        assert_eq!(to_int(1.5, 16), 32767);
        // D18: every 16-bit value comes back as it was, and 24-bit ones at every 97th.
        assert!((-32_768..32_768).all(|v| to_int(v as f32 / 32_768.0, 16) == v));
        assert!((-8_388_608..8_388_608).step_by(97).all(|v| to_int(v as f32 / 8_388_608.0, 24) == v));
        assert_eq!(to_int(-1.0, 24), -8_388_608);
        assert_eq!(for_path(Path::new("x/Son.FLAC")).unwrap().key(), "flac");
        assert!(for_path(Path::new("a.m4a")).is_none());
    }
}

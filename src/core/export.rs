//! Export defaults: format follows the best source, quality settings follow the sources,
//! default name and folder, and the "never overwrite the source file" check.

use super::{
    encode::{round_up_kbps, EncodeOpts},
    err,
    model::{Project, Source, SourceInfo},
    sys, Result,
};
use std::{path::{Path, PathBuf}, sync::Arc};

/// Micus writes these losslessly; any other lossless source exports as FLAC.
fn is_wav(i: &SourceInfo) -> bool {
    i.codec == "wav" || i.codec == "recording"
}

/// Higher is better: lossless beats lossy, then bit depth / bitrate.
fn rank(i: &SourceInfo) -> (bool, u32) {
    (i.lossless, if i.lossless { i.bit_depth.unwrap_or(16) } else { i.bitrate_kbps.unwrap_or(0) })
}

/// The best of several sources (e.g. for an effect result that merges them).
pub fn best_info<'a>(infos: impl Iterator<Item = &'a SourceInfo>) -> SourceInfo {
    infos.max_by_key(|i| rank(i)).cloned().unwrap_or_default()
}

/// Default export format key: lossless if any source is (FLAC unless all are WAV/recordings),
/// else the highest-bitrate lossy source (OGG stays OGG, anything else counts as MP3).
pub fn default_format(p: &Project) -> &'static str {
    let sources = p.sources();
    let lossless: Vec<_> = sources.iter().filter(|s| s.info.lossless).collect();
    if !lossless.is_empty() {
        return if lossless.iter().all(|s| is_wav(&s.info)) { "wav" } else { "flac" };
    }
    // On equal bitrates the second key makes MP3 win.
    match sources.iter().max_by_key(|s| (s.info.bitrate_kbps.unwrap_or(0), s.info.codec != "ogg")) {
        Some(s) if s.info.codec == "ogg" => "ogg",
        _ => "mp3",
    }
}

/// Bit depth: highest lossless source (24 max, 16 otherwise). MP3: highest bitrate among
/// non-OGG lossy sources, rounded up to a standard value, else 192.
pub fn encode_opts(p: &Project) -> EncodeOpts {
    let sources = p.sources();
    let depth = sources.iter().filter(|s| s.info.lossless).filter_map(|s| s.info.bit_depth).max().unwrap_or(16);
    let kbps = sources.iter().filter(|s| !s.info.lossless && s.info.codec != "ogg").filter_map(|s| s.info.bitrate_kbps).max();
    EncodeOpts { bit_depth: if depth >= 24 { 24 } else { 16 }, mp3_kbps: kbps.map_or(192, round_up_kbps) }
}

/// The first source's name (Save asks before replacing it); a recording or a link keeps its own name ("recording_<date-time>",
/// the cleaned video title).
pub fn default_name(p: &Project) -> String {
    match p.sources().first().filter(|s| !s.info.name.is_empty()) {
        Some(s) => s.info.name.clone(),
        None => "sound".into(),
    }
}

/// The last folder the user chose, else the first source's folder, else the Music folder.
pub fn default_folder(p: &Project, last: Option<&Path>) -> PathBuf {
    if let Some(d) = last.filter(|d| d.is_dir()) {
        return d.to_path_buf();
    }
    p.sources()
        .iter()
        .filter_map(|s| s.info.path.as_deref()?.parent().filter(|d| d.is_dir()).map(Path::to_path_buf))
        .next()
        .unwrap_or_else(sys::music_dir)
}

/// Refuses a target that is one of the source files (of the project, and of its undo/redo steps).
pub fn check_target(sources: &[Arc<Source>], target: &Path) -> Result<()> {
    if is_one_of(sources.iter().filter_map(|s| s.info.path.as_ref()), target) {
        return err("This would overwrite the original file. Choose another name.");
    }
    Ok(())
}

/// True when `target` exists and is one of `files`, however each is written.
pub fn is_one_of(files: impl IntoIterator<Item = impl AsRef<Path>>, target: &Path) -> bool {
    let Ok(t) = target.canonicalize() else { return false }; // does not exist yet
    files.into_iter().any(|f| f.as_ref().canonicalize().is_ok_and(|f| f == t))
}

/// "<name>_1" (or _2, _3… if taken): a name with no file in `folder` yet, for "Save as _1".
pub fn free_variant(folder: &Path, name: &str, ext: &str) -> String {
    (1..).map(|n| format!("{name}_{n}")).find(|v| !folder.join(format!("{v}.{ext}")).exists()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{edit, model::Source, task::TaskCtl};
    use std::sync::Arc;

    fn src(codec: &str, lossless: bool, kbps: Option<u32>, depth: Option<u32>) -> edit::Clip {
        let info = SourceInfo { name: codec.into(), codec: codec.into(), lossless, bitrate_kbps: kbps, bit_depth: depth, ..Default::default() };
        edit::Clip::from_source(Arc::new(Source::new(44_100, vec![vec![0.0; 10]], info)))
    }

    fn project(clips: &[edit::Clip]) -> Project {
        clips.iter().fold(Project::default(), |p, c| edit::insert(&p, 0, p.len(), c, &TaskCtl::default()).unwrap().project)
    }

    #[test]
    fn best_source_picks_format() {
        let mp3_96 = src("mp3", false, Some(96), None);
        let flac = src("flac", true, None, Some(16));
        let wav = src("wav", true, None, Some(24));
        assert_eq!(default_format(&project(&[mp3_96.clone(), flac.clone()])), "flac");
        assert_eq!(default_format(&project(&[wav.clone(), flac])), "flac");
        assert_eq!(default_format(&project(&[wav.clone(), src("recording", true, None, Some(16))])), "wav");
        assert_eq!(default_format(&project(&[mp3_96.clone(), src("ogg", false, Some(160), None)])), "ogg");
        assert_eq!(default_format(&project(&[src("ogg", false, Some(128), None), src("mp3", false, Some(128), None)])), "mp3");
        assert_eq!(default_format(&project(&[mp3_96.clone(), src("aac", false, Some(256), None)])), "mp3");
        assert_eq!(default_format(&project(&[src("alac", true, None, Some(16))])), "flac");
        assert_eq!(encode_opts(&project(&[wav, mp3_96.clone()])), EncodeOpts { bit_depth: 24, mp3_kbps: 96 });
        assert_eq!(encode_opts(&project(&[src("aac", false, Some(130), None)])).mp3_kbps, 160);
        assert_eq!(encode_opts(&project(&[src("ogg", false, Some(500), None)])).mp3_kbps, 192);
        assert_eq!(default_name(&project(&[mp3_96])), "mp3");
        assert_eq!(default_name(&project(&[src("recording", true, None, Some(24))])), "recording");
        // A link or a video counts as MP3 at its bitrate; a link keeps its title as the name.
        let link = src("link", false, Some(129), None);
        assert_eq!((default_format(&project(std::slice::from_ref(&link))), encode_opts(&project(std::slice::from_ref(&link))).mp3_kbps), ("mp3", 160));
        assert_eq!(default_name(&project(&[link])), "link");
        assert_eq!(default_format(&project(&[src("opus", false, Some(250), None), src("ogg", false, Some(160), None)])), "mp3");
        assert_eq!(best_info([src("mp3", false, Some(320), None), src("flac", true, None, Some(16))].iter().map(|c| &c.blocks[0].source.info)).codec, "flac");
    }

    #[test]
    fn never_overwrites_source_and_folders() {
        let dir = crate::core::sys::test_root().join("micus-test-target dossier é");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("chanson.wav");
        std::fs::write(&file, b"x").unwrap();
        let info = SourceInfo { name: "chanson".into(), path: Some(file.clone()), codec: "wav".into(), lossless: true, ..Default::default() };
        let p = Project::from_source(Arc::new(Source::new(8000, vec![vec![0.0; 10]], info)));
        assert!(check_target(&p.sources(), &dir.join("CHANSON.WAV")).is_err());
        assert!(check_target(&p.sources(), &dir.join(".").join("chanson.wav")).is_err());
        assert!(check_target(&p.sources(), &dir.join("chanson_edit.wav")).is_ok());
        assert_eq!(default_folder(&p, None), dir);
        // "Save as _1" skips names already taken (in that format only).
        assert_eq!(free_variant(&dir, "chanson", "wav"), "chanson_1");
        std::fs::write(dir.join("chanson_1.wav"), b"x").unwrap();
        assert_eq!(free_variant(&dir, "chanson", "wav"), "chanson_2");
        assert_eq!(free_variant(&dir, "chanson", "flac"), "chanson_1");
        assert_eq!(default_folder(&p, Some(&crate::core::sys::test_root())), crate::core::sys::test_root());
        // Recordings have no folder of their own: Music.
        assert_eq!(default_folder(&Project::default(), Some(Path::new("Z:/nope"))), sys::music_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

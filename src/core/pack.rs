//! `.micus` files: one song in one zip. `index.toml` (the current project, no history) and `src-<id>.flac`
//! for each sound the project uses (24 bit, recordings included). Opening one unpacks it into a new song
//! folder as a normal session (`src-<id>.f32` + `index.toml`), built in a temp folder and renamed at the end.

use super::{
    encode::{self, EncodeOpts},
    err, decode,
    instrument::sample::Samples,
    log,
    model::{Project, Source, SourceInfo},
    session::{self, UiState},
    songs, sys,
    task::TaskCtl,
    Error, Result,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::File,
    io::{BufWriter, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

pub const EXT: &str = "micus";
use super::freesound::CREDITS;
const MAX_CREDITS: u64 = 1 << 20;
/// An index bigger than this is not ours (a long history of a long song is a few MB).
const MAX_INDEX: u64 = 256 << 20;

fn bad(e: impl std::fmt::Display) -> Error {
    Error::Msg(format!("This .micus file is damaged ({e})."))
}

/// Writes the current project of a song to `dest` (a temp file first, synced, then renamed). `song` is the
/// song folder: its `credits.txt` (the authors of the sounds it uses) goes in the file too.
pub fn export(p: &Project, song: Option<&Path>, dest: &Path, ctl: &TaskCtl) -> Result<()> {
    let mut name = dest.file_name().ok_or_else(|| Error::Msg("Missing file name".into()))?.to_os_string();
    name.push(".micus-tmp");
    let tmp = dest.with_file_name(name);
    let r = write_zip(p, song, &tmp, ctl).and_then(|()| Ok(std::fs::rename(&tmp, dest)?)); // write_zip synced the file
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

fn write_zip(p: &Project, song: Option<&Path>, tmp: &Path, ctl: &TaskCtl) -> Result<()> {
    let zip_err = |e: zip::result::ZipError| Error::Msg(format!("Cannot write the .micus file: {e}"));
    let mut zip = ZipWriter::new(BufWriter::new(File::create(tmp).map_err(|e| Error::Msg(format!("Cannot write {}: {e}", tmp.display())))?));
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    if let Some(credits) = song.and_then(|d| std::fs::read_to_string(d.join(CREDITS)).ok()) {
        zip.start_file(CREDITS, deflated).map_err(zip_err)?;
        zip.write_all(credits.as_bytes())?;
    }
    // A take is its notes in the index: its audio is made again from them.
    let sources: Vec<Arc<Source>> = p.sources().into_iter().filter(|s| !s.is_missing() && s.notes.is_none() && s.fx_key.is_none()).collect();
    let samples: BTreeSet<u32> = p.sounds().map(|s| s.sample()).collect();
    let parts = sources.len() + samples.len();
    let scratch = sys::TempDir::new("pack")?;
    let mut gains = BTreeMap::new();
    let mut add = |id: u64, mut sound: Arc<Source>| -> Result<()> {
        // FLAC stops at full scale: a louder sound goes in turned down, and the index says by how much.
        let peak = sound.data.iter().flatten().map(|x| x.abs()).filter(|x| x.is_finite()).fold(0.0f32, f32::max);
        if peak > 1.0 {
            gains.insert(id.to_string(), peak);
            sound = Arc::new(Source::new(sound.rate, sound.data.iter().map(|c| c.iter().map(|x| x / peak).collect()).collect(), sound.info.clone()));
        }
        // Above FLAC's highest rate the sound goes in as WAV.
        let ext = if sound.rate > encode::FLAC_MAX_RATE { "wav" } else { "flac" };
        let name = format!("src-{id}.{ext}");
        let flac = scratch.0.join(&name);
        let one = Project::from_source(sound);
        encode::export(&one, 0..one.len(), encode::find(ext).expect("registered"), &EncodeOpts { bit_depth: 24, mp3_kbps: 192 }, &flac, ctl)?;
        // FLAC is already compressed: stored as is. Large sounds need the zip64 fields.
        zip.start_file(name, SimpleFileOptions::default().compression_method(CompressionMethod::Stored).large_file(true)).map_err(zip_err)?;
        std::io::copy(&mut File::open(&flac)?, &mut zip)?;
        let _ = std::fs::remove_file(&flac);
        Ok(())
    };
    for (i, s) in sources.iter().enumerate() {
        ctl.check()?;
        ctl.set_part(i, parts);
        add(s.id, if s.is_loaded() { s.clone() } else { Arc::new(session::load(s, ctl)?) })?;
    }
    // An instrument's sample goes in as a sound of its own: only the part it plays, wherever it was read from.
    let mut copies = HashMap::new();
    for (i, id) in samples.into_iter().enumerate() {
        ctl.set_part(sources.len() + i, parts);
        let Some(r) = Samples::global().reference(id) else { continue };
        match r.channels_data(ctl) {
            Ok(data) => {
                let sound = Source::new(r.rate, data, SourceInfo::default());
                copies.insert(id, (sound.id, sound.len()));
                add(sound.id, Arc::new(sound))?;
            }
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(e) => log::line(&format!("pack: a sample is left out: {e}")), // missing here too
        }
    }
    zip.start_file(session::INDEX, deflated).map_err(zip_err)?;
    zip.write_all(session::pack_index(&UiState::default(), p, &copies, gains)?.as_bytes())?;
    zip.finish().map_err(zip_err)?.into_inner().map_err(|e| Error::from(e.into_error()))?.sync_all()?;
    Ok(())
}

/// Clear error if `need` bytes do not fit on the disk.
fn check_disk(need: u64, free: Option<u64>) -> Result<()> {
    match free {
        Some(free) if need > free => err(format!(
            "This .micus file needs {:.1} GB of disk space and only {:.1} GB is free.",
            need as f64 / 1e9,
            free as f64 / 1e9
        )),
        _ => Ok(()),
    }
}

/// Copies a zip entry, which may not hold more than the size it announces.
fn copy_announced(entry: impl Read, announced: u64, mut to: impl Write) -> Result<()> {
    if std::io::copy(&mut entry.take(announced.saturating_add(1)), &mut to)? > announced {
        return Err(bad("more data than announced"));
    }
    Ok(())
}

/// Unpacks `file` as a new song in `root`, named after the file (made unique). Returns the song folder.
pub fn open(file: &Path, root: &Path, ctl: &TaskCtl) -> Result<PathBuf> {
    let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let name = songs::check_name(&stem).unwrap_or_else(|_| songs::auto_name());
    std::fs::create_dir_all(root)?;
    // One fixed name (one Micus window, one import at a time): a leftover of a closed or crashed import is cleared here.
    let part = root.join(".import.part");
    let _ = std::fs::remove_dir_all(&part);
    std::fs::create_dir_all(&part)?;
    let done = unpack(file, &part, ctl).and_then(|()| {
        let target = root.join(songs::unique(root, &name));
        std::fs::rename(&part, &target)?;
        Ok(target)
    });
    if done.is_err() {
        let _ = std::fs::remove_dir_all(&part);
    }
    done
}

fn unpack(file: &Path, part: &Path, ctl: &TaskCtl) -> Result<()> {
    let mut z = ZipArchive::new(File::open(file).map_err(|e| Error::Msg(format!("Cannot open {}: {e}", file.display())))?).map_err(bad)?;
    let mut index = String::new();
    z.by_name(session::INDEX).map_err(|_| bad("no index"))?.take(MAX_INDEX).read_to_string(&mut index).map_err(bad)?;
    let (index, gains) = session::unpack_index(&index)?;
    // Only the names we wrote are read: nothing in the zip picks where a file goes.
    let audio: Vec<(usize, u64, &str)> = (0..z.len())
        .filter_map(|i| {
            let name = z.name_for_index(i)?.ok()?;
            let (id, ext) = name.strip_prefix("src-")?.split_once('.')?;
            Some((i, id.parse().ok()?, ["flac", "wav"].into_iter().find(|e| *e == ext)?))
        })
        .collect();
    let mut announced = index.len() as u64;
    for (i, ..) in &audio {
        announced = announced.saturating_add(z.by_index(*i).map_err(bad)?.size());
    }
    check_disk(announced, sys::free_disk(part))?;
    for (k, (i, id, ext)) in audio.iter().enumerate() {
        ctl.check()?;
        ctl.set_part(k, audio.len());
        let flac = part.join(format!("src-{id}.{ext}"));
        let entry = z.by_index(*i).map_err(bad)?;
        let size = entry.size();
        copy_announced(entry, size, File::create(&flac)?)?;
        let mut s = decode::decode(&flac, ctl)?;
        if let Some(g) = gains.get(&id.to_string()).filter(|g| g.is_finite()) {
            s.data.iter_mut().flatten().for_each(|x| *x *= g);
        }
        std::fs::remove_file(&flac)?;
        // A few bytes of FLAC can be hours of silence.
        check_disk(decode::estimate_bytes(s.data.first().map_or(0, Vec::len) as u64, s.data.len() as u64), sys::free_disk(part))?;
        session::write_planar(&part.join(format!("src-{id}.f32")), &s.data, ctl)?;
    }
    // The credits of the sounds the song uses travel with it (a CC-BY sound needs its author named).
    if let Ok(entry) = z.by_name(CREDITS) {
        let mut credits = String::new();
        if entry.take(MAX_CREDITS).read_to_string(&mut credits).is_ok() {
            sys::write_synced(&part.join(CREDITS), &credits)?;
        }
    }
    check_disk(index.len() as u64, sys::free_disk(part))?;
    sys::write_synced(&part.join(session::INDEX), &index)?;
    // The unpacked song must read back, and every copy must have the size its index says.
    let saved = session::restore(part)?.ok_or_else(|| bad("no project"))?;
    for s in saved.project.sources().iter().filter(|s| !s.is_missing() && s.notes.is_none() && s.fx_key.is_none()) {
        let size = s.raw.get().and_then(|r| std::fs::metadata(r.path()).ok()).map(|m| m.len());
        if size != Some(s.len() * s.channels() as u64 * 4) {
            return err(format!("This .micus file is damaged ({} does not match its index).", s.info.name));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{
        edit::{self, tests::ramp},
        render::render,
    };

    fn dir(name: &str) -> PathBuf {
        let d = crate::core::sys::test_root().join(format!("micus-test-pack {name} é"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn export_then_open_gives_the_same_project_and_audio() {
        let d = dir("round");
        // Two sounds: one only in memory, one that is a file on disk; the second cut in two.
        let a = Project::from_source(ramp(48_000, 2, 6000));
        let (cut, _) = edit::cut(&a, 0, 1000..2000);
        let wav = d.join("deux.wav");
        let mut w = hound::WavWriter::create(&wav, hound::WavSpec { channels: 2, sample_rate: 48_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }).unwrap();
        (0..4000).for_each(|i| (0..2).for_each(|c| w.write_sample(((i * 7 + c * 100) % 20_000) as i16).unwrap()));
        w.finalize().unwrap();
        let file = Arc::new(decode::decode(&wav, &TaskCtl::default()).unwrap());
        let both = edit::insert_as_track(&cut.project, 0, &edit::Clip::from_source(file), "Deux", &TaskCtl::default()).unwrap().project;
        let packed = d.join("chanson é.micus");
        std::fs::write(d.join(CREDITS), "Door - somebody - CC BY 4.0 - https://freesound.org/x/
").unwrap();
        export(&both, Some(&d), &packed, &TaskCtl::default()).unwrap();
        assert!(!d.join("chanson é.micus.micus-tmp").exists());
        let zip_names: Vec<String> = ZipArchive::new(File::open(&packed).unwrap()).unwrap().file_names().map(|n| n.unwrap().into_owned()).collect();
        assert_eq!(zip_names.len(), 4, "the index, the credits and two sounds: {zip_names:?}");

        let root = d.join("songs");
        let song = open(&packed, &root, &TaskCtl::default()).unwrap();
        assert_eq!(song.file_name().unwrap(), "chanson é");
        assert!(std::fs::read_to_string(song.join(CREDITS)).unwrap().contains("somebody"), "the credits come back with the song");
        assert_eq!(open(&packed, &root, &TaskCtl::default()).unwrap().file_name().unwrap(), "chanson é (2)", "a taken name gets a number");
        let mut s = session::restore(&song).unwrap().unwrap();
        assert_eq!(edit::tests::layout(&s.project), edit::tests::layout(&both));
        // Audio: load every source back from the song folder and compare the renders (24 bit: 1e-5).
        for t in &mut s.project.tracks {
            for b in &mut t.blocks {
                b.source = Arc::new(session::load(&b.source, &TaskCtl::default()).unwrap());
            }
        }
        let (want, got) = (render(&both, 0..both.len()), render(&s.project, 0..both.len()));
        let worst = want.iter().zip(&got).flat_map(|(x, y)| x.iter().zip(y)).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
        assert!(worst < 1e-5, "worst difference {worst}");
        assert!(s.project.sources().iter().all(|x| x.info.name == both.sources().iter().find(|o| o.id == x.id).map_or("", |o| &o.info.name)), "names kept");
        assert!(root.read_dir().unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with('.')), "no temp folder is left");
    }

    #[test]
    fn an_instrument_track_and_its_notes_survive_a_micus_file() {
        use crate::core::instrument::{params::index, render, Note, Sound};
        let d = dir("instrument");
        let mut p = edit::duplicate_track(&Project::from_source(ramp(48_000, 2, 3000)), 0).project;
        let mut sound = Sound::default();
        sound.set(index("shape"), 0.9);
        p.tracks[1] = crate::core::model::Track { id: p.tracks[1].id, ..crate::core::model::Track::new_instrument("Keys é", "Soft piano", sound) };
        let notes = vec![Note { start: 0, len: 500, key: 60, velocity: 90, bend: Default::default() }, Note { start: 500, len: 500, key: 64, velocity: 127, bend: Default::default() }];
        p.tracks[1].blocks = vec![render::test_block(48_000, 2, 100, 1000, notes.clone(), sound), render::test_block(48_000, 2, 2000, 10, vec![], sound)];
        let packed = d.join("notes.micus");
        export(&p, None, &packed, &TaskCtl::default()).unwrap();
        let z = ZipArchive::new(File::open(&packed).unwrap()).unwrap();
        assert_eq!(z.len(), 2, "the index and the one audio file: a take is its notes, not audio");
        let song = open(&packed, &d.join("songs"), &TaskCtl::default()).unwrap();
        let s = session::restore(&song).unwrap().unwrap();
        assert_eq!(s.project.tracks[1].instrument, p.tracks[1].instrument);
        assert_eq!(s.project.tracks[1].len(), 2010);
        assert_eq!(s.project.tracks[1].blocks[0].source.notes.as_ref().unwrap().notes, notes);
        assert_eq!(s.project.tracks[0].instrument, crate::core::instrument::Instrument::default());
    }

    /// D19: a sound above FLAC's highest rate goes in the file as WAV and comes back at its own rate.
    #[test]
    fn a_192_khz_sound_survives_a_micus_file() {
        let d = dir("192k");
        let p = Project::from_source(ramp(192_000, 2, 5000));
        let packed = d.join("high.micus");
        export(&p, None, &packed, &TaskCtl::default()).unwrap();
        let song = open(&packed, &d.join("songs"), &TaskCtl::default()).unwrap();
        let s = session::restore(&song).unwrap().unwrap();
        let back = session::load(&s.project.tracks[0].blocks[0].source, &TaskCtl::default()).unwrap();
        assert_eq!((back.rate, back.len()), (192_000, 5000));
        let was = &p.tracks[0].blocks[0].source.data;
        assert!(was.iter().flatten().zip(back.data.iter().flatten()).all(|(a, b)| (a - b).abs() < 1e-5));
    }

    #[test]
    fn a_micus_file_cannot_fill_the_disk() {
        let mut out = Vec::new();
        assert!(copy_announced(&[7u8; 100][..], 100, &mut out).is_ok());
        out.clear();
        assert!(copy_announced(std::io::repeat(0), 100, &mut out).unwrap_err().to_string().contains("damaged"));
        assert_eq!(out.len(), 101, "it stops there");
        assert!(check_disk(2_000_000_000, Some(1_000_000_000)).unwrap_err().to_string().contains("2.0 GB of disk"));
        assert!(check_disk(1, Some(1)).is_ok() && check_disk(u64::MAX, None).is_ok());
        assert!(sys::free_disk(&crate::core::sys::test_root()).is_some_and(|f| f > 0));
    }

    #[test]
    fn a_damaged_file_opens_nothing_and_leaves_nothing() {
        let d = dir("bad");
        let root = d.join("songs");
        std::fs::write(d.join("nope.micus"), b"not a zip").unwrap();
        assert!(open(&d.join("nope.micus"), &root, &TaskCtl::default()).is_err());
        // A zip without an index.
        let mut z = ZipWriter::new(File::create(d.join("empty.micus")).unwrap());
        z.start_file("readme.txt", SimpleFileOptions::default()).unwrap();
        z.write_all(b"hi").unwrap();
        z.finish().unwrap();
        assert!(open(&d.join("empty.micus"), &root, &TaskCtl::default()).unwrap_err().to_string().contains("damaged"));
        assert_eq!(root.read_dir().unwrap().count(), 0);
    }

    /// C5 and D20: an instrument's sample travels in the file, and a sound over 0 dB is not clipped.
    #[test]
    fn a_sample_instrument_and_a_loud_sound_survive_a_micus_file() {
        use crate::core::{instrument::sample::Samples, model::SourceInfo};
        let d = dir("sample");
        let mut p = Project::from_source(Arc::new(Source::new(48_000, vec![vec![1.8, -2.5, 0.5, 0.0]], SourceInfo::default())));
        let note = crate::core::instrument::render::test_block(48_000, 1, 0, 1000, vec![], Default::default());
        let mut audio = Source::new(48_000, vec![vec![0.25; 700]], SourceInfo::default());
        audio.notes = note.source.notes.clone();
        let r = session::sample_ref(&audio, 100, 600, &d, &TaskCtl::default()).unwrap();
        let id = Samples::global().intern(&r);
        Samples::global().set_title(id, "Mine");
        p.tracks[0].instrument.sound.pick_sample(id);
        let packed = d.join("s.micus");
        export(&p, None, &packed, &TaskCtl::default()).unwrap();
        std::fs::remove_file(&r.path).unwrap(); // another PC: the first song's copy is not there
        let song = open(&packed, &d.join("songs"), &TaskCtl::default()).unwrap();
        let s = session::restore(&song).unwrap().unwrap();
        let new = s.project.tracks[0].instrument.sound.sample();
        let back = Samples::global().reference(new).unwrap();
        assert!(back.path.starts_with(&song), "{:?}", back.path);
        let audio = back.channels_data(&TaskCtl::default()).unwrap();
        assert!(audio[0].len() == 500 && audio[0].iter().all(|v| (v - 0.25).abs() < 1e-5));
        assert_eq!(Samples::global().title(new), "Mine");
        let loud = session::load(&s.project.tracks[0].blocks[0].source, &TaskCtl::default()).unwrap();
        assert!(loud.data[0].iter().zip([1.8, -2.5, 0.5, 0.0]).all(|(a, b)| (a - b).abs() < 1e-5), "{:?}", loud.data[0]);
    }

    /// C11: no path of this PC goes out, and a path on another machine's share is never looked at.
    #[test]
    fn paths_in_a_micus_file_stay_home() {
        use crate::core::{instrument::sample::{SampleRef, Samples}, model::{FileRef, SourceInfo}};
        let d = dir("paths");
        let far = PathBuf::from(r"C:\Users\somebody\secret\x.wav");
        let info = SourceInfo { name: "x".into(), path: Some(far.clone()), ..Default::default() };
        let gone = Source::unloaded_from(crate::core::model::next_id(), 48_000, 1, 10, info, Some(FileRef { path: far.clone() }), None).into_missing();
        let mut p = Project::from_source(Arc::new(gone));
        p.tracks[0].instrument.sound.pick_sample(Samples::global().intern(&SampleRef { path: far, rate: 48_000, channels: 1, start: 0, end: 5 }));
        let packed = d.join("p.micus");
        export(&p, None, &packed, &TaskCtl::default()).unwrap();
        let mut index = String::new();
        ZipArchive::new(File::open(&packed).unwrap()).unwrap().by_name(session::INDEX).unwrap().read_to_string(&mut index).unwrap();
        assert!(!index.contains("secret") && index.contains("x.wav"), "{index}");
        // A crafted file.
        let bad = index.replace("\"x.wav\"", r"'\\host\share\x.wav'");
        assert!(bad.contains("share"));
        let crafted = d.join("crafted.micus");
        let mut z = ZipWriter::new(File::create(&crafted).unwrap());
        z.start_file(session::INDEX, SimpleFileOptions::default()).unwrap();
        z.write_all(bad.as_bytes()).unwrap();
        z.finish().unwrap();
        let song = open(&crafted, &d.join("songs"), &TaskCtl::default()).unwrap();
        assert!(!std::fs::read_to_string(song.join(session::INDEX)).unwrap().contains("share"));
    }
}

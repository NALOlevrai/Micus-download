//! Presets are small text files, factory and Mine alike, editable in Notepad: `key = value` lines,
//! `#` comments, `group = Keys`, `order = 3`. The preset name is the file name. Missing keys take the
//! table default, values are clamped to the table range, unknown keys are ignored with one log line.
//!
//! Folders (next to the settings file, `MICUS_SOUNDS_DIR` replaces the base): `sounds\factory\` (the files
//! of `sounds/*.txt` in the repo, written when missing or outdated, never over an edited one) and `sounds\mine\`.

use super::{
    params::{index, Fmt, Sound, PARAMS},
    sample::{SampleRef, Samples},
};
use crate::core::{err, log, sys, task::TaskCtl, Result};
use std::path::{Path, PathBuf};

pub const GROUPS: &[&str] = &["Keys", "Guitar", "Strings", "Winds", "World", "Drums", "Bass", "Lead", "Pad", "Pluck", "FX"];
pub const MINE: &str = "Mine";

macro_rules! files {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("../../../sounds/", $name, ".txt")))),*]
    };
}

/// The factory presets, built into the program.
const FACTORY: &[(&str, &str)] = files![
    "Soft piano", "Bright piano", "Electric piano", "Organ", "Clav", "Sub bass", "Pluck bass", "Saw lead", "8-bit lead", "Whistle",
    "Warm pad", "Glass pad", "Pluck", "Kalimba", "Bell", "Noise sweep", "Grand piano", "Classical guitar", "Steel guitar",
    "Clean electric guitar", "Distorted guitar", "Violin", "Cello", "String section", "Harp", "Flute", "Clarinet", "Alto sax", "Trumpet",
    "Brass section", "Sitar", "Koto", "Drum kit", "Acoustic bass", "Fingered bass", "Choir", "Sunrise", "Crystal", "Synth choir", "Arcade",
    "Magma", "8-bit bass", "8-bit pluck", "Accordion", "Acid bass", "Big drums", "Boom", "Breath", "Church organ", "Crunchy snare",
    "Deep space", "Dream guitar", "Dream keys", "French horn", "Game flute", "Game strings", "Growl bass", "Harpsichord", "Hollow lead",
    "Laser", "Marimba", "Music box", "Muted guitar", "Ocarina", "Pan flute", "Pizzicato", "Raindrops", "Riser", "Robot voice",
    "Rubber bass", "Slap bass", "Soft lead", "Steel drums", "String machine", "Synth brass", "Synth toms", "Tape dream", "Toy piano",
    "Tremolo strings", "Vibraphone", "Wind",
];

/// `print` of every text a factory file had in an earlier version: such a file was never edited, the new one takes its place. (A preset that
/// changes: the print of its old text goes here.)
const OUTDATED: &[u64] = &[
    0x4876d6b3a3a9cc74, 0x031029a6698e1d16, 0xe37ad442ade24305, 0x1f9ff400fb217571, 0xbbca095120f1f6b2, 0x8c3a3b2ea6365390, 0xc5b4b37e13f185d8,
    0x7ef5308a256a43ae, 0xe5d994adedef9fad, 0x87f0365ffd8176c4, 0x4f29035c3e865d2d, 0x4175da8b2f3d363e, 0x682a5dd08127b4d6, 0xe03382d563a56bc9,
    0x9609db38f9575045, 0x820a8c97fab86a4e, 0x1c32a25e08443e6e, 0x403fa442623c9945, 0x2f7a2d9126b28997, 0x2670e15459a12d80, 0xe8c8f0a8a2517283,
    0xc4e4b6c4487bbd98, 0xfd7d098367388c34, 0xabd40507f0c570b0, 0xa0a11683341039ed, 0x989f034cb617f88b, 0x2f48a9f85239e1c0, 0xb1b7dcf0333268b5,
    0x16ab1994a3fdeb0a, 0x2aa621ff4e0e85d1, 0xfd1d080e40eb67f9, 0xb10f9e542187b2ca, 0xbfa350ba61a174b2, 0x562afea24841cd93, 0x1f49af95b8279070,
    0x92f1d51fc837a345, 0x3c6fe1a21fc91fe6, 0x9566ba30fa88c743, 0xac5c89f5e446b507, 0xcbf252ff1c23d66e, 0x5bec79bc2c568465, 0xbff4b15e18e78c48,
    0x501d54421bdf84b4, 0x38d8e6b0e3bc7bc0, 0x933be5a4148ef934, 0xb8ed5da698891c01, 0xc09dbae2d960763e, 0x8c5ba141f32c34fd, 0x26899f52578db862,
    0xfb1d30dc62efb022, 0x6d73dad5cc261edf, 0x16ff8f5823c34354, 0x071e1886e35c37fa, 0x9f495ef38b438d3c, 0x6852665935f12b37, 0x139f1a5ce0c6263e,
    0x0ffb7eb33a52223b, 0x944399a89956dc4a, 0x5b48510169379f37, 0x4da896bb5b5ed1b2, 0x668074620824bc15, 0xf09eba87e5d70089, 0x9bb1e743a6e17cfa,
    0x77edefb8b90d29eb, 0x527aa902a3a407e0, 0x2abe05b3f8be8526, 0x742e2574efb8b387,
    // v1.13.1: a Volume of its own in each, since every sound is brought to one level.
    0x55c513a291005f7d, 0x3628b7c74929cee3, 0xda5e56c230ddf715, 0x1cb2069ab417357c, 0x71de086e51601d69, 0x2c57f36a893668a5, 0xa9fb2f9e6a964123,
    0x3befe055e542404a, 0xd9e24edf9f4c90d0, 0x39bfe5a184faf755, 0x52a283c1b34b0534, 0x350253df8c741ac3, 0x5b4bd11bc2ec8e68, 0xfa86585b0920b03f,
    0xa9ef591242d35392, 0x10c44d4aec3f6fca, 0xa53822867b52a1ae, 0x5fa2c8a4c1caaab4, 0xb370a062819558ba, 0xa07a8db16973b505, 0xc2f4fbe465fcfafe,
    0x507edf9a2a1fcfaa, 0x8c1dd177fc012175, 0x2a245219b1fb7470, 0x400f7e881b8267be, 0xba74f643ed1c104a, 0x71c77eb89dcf72a3, 0x2fc5553596734d22,
    0x9edfa97c502ab69f, 0xf4b9c2cde70d104f, 0xeabc475cc0ec1dc4, 0x47bf720e0d1169e2, 0x58e9ec166d47bcd0, 0xc3608aa806fe414d, 0x3a61655420272e1d,
    0x082016fb8eadaac8, 0x9a38709e474186ed, 0xc0c3cd31131c6f3a, 0x95d4a7f80aa9da7b, 0xa36682c82479eba1, 0xaaae95e48a355018, 0x9d014015a5cb4eca,
    0xa026e6bf69667781, 0xb437c4589db27e5a, 0xca6cc79b15575090, 0x4943073893a470b7, 0xa0afdd3a16b21d9c, 0xb09c18830cec6f00, 0x8d904ea67ff57ad6,
    0xb3b49b10384a655b, 0x4d22514eb7c5e781, 0x03afa2ab5f8bbc9c, 0x28eca60f4ed80b57, 0xe965b06edcc6ed4d, 0x41784dffc564c8b4, 0x9f731e3e78093f76,
    0x1a6f7003a3e218bc, 0x1421adaddfbb3f6f, 0x8f68f1cea426c6b7, 0x484e5cec31b95a87, 0x0945b897627ce8fe, 0x09ab166e188b8273, 0xe06246cb082cd6ec,
    0x3d2c127c89c76229, 0xc47f7d50fef9d99a, 0xaf20afbfebe98155, 0x57fbc534a5e809fb, 0xb6bd6a3939df1784, 0xa74d923c22fd6bfc, 0x2eb8c63d4487cd50,
    0xbdbd5558e2b75043, 0x1c2eabbcb664c9f2, 0x8ab1f78de9da5ad9, 0x3b1de50dc37916d3, 0x4e5349ddb727029b,
];

/// The first factory preset, built in: what a track plays until another sound is picked (it never reads the disk).
pub fn first() -> (&'static str, Sound) {
    (FACTORY[0].0, parse(FACTORY[0].1).sound)
}

/// The sound of a factory preset as it is built in, and all their names.
#[cfg(test)]
pub fn factory(name: &str) -> Option<Sound> {
    FACTORY.iter().find(|f| f.0 == name).map(|f| parse(f.1).sound)
}

#[cfg(test)]
pub fn factory_names() -> impl Iterator<Item = &'static str> {
    FACTORY.iter().map(|f| f.0)
}

/// `%APPDATA%\Micus\sounds`, or `MICUS_SOUNDS_DIR`.
pub fn sounds_dir() -> PathBuf {
    std::env::var_os("MICUS_SOUNDS_DIR").map(PathBuf::from).filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| sys::app_dir().join("sounds"))
}

fn factory_dir(base: &Path) -> PathBuf {
    base.join("factory")
}

fn mine_dir(base: &Path) -> PathBuf {
    base.join("mine")
}

pub fn mine_path(base: &Path, name: &str) -> PathBuf {
    mine_dir(base).join(format!("{name}.txt"))
}

pub struct Parsed {
    pub sound: Sound,
    pub group: Option<String>,
    pub order: Option<i32>,
    /// Keys no setting has, and values that are not numbers.
    pub unknown: Vec<String>,
}

pub fn parse(text: &str) -> Parsed {
    parse_in(text, None)
}

/// `parse`, where a relative `sample` path is read from `dir` (a Mine sound keeps its own copy next to its text file).
fn parse_in(text: &str, dir: Option<&Path>) -> Parsed {
    let (mut group, mut order, mut unknown, mut pairs) = (None, None, Vec::new(), Vec::new());
    // What a sample sound plays: `sample` is the file's path (read whole: a `#` can be in a path), the rest numbers.
    let mut name = String::new();
    let (mut path, mut sr) = (None, SampleRef { path: Default::default(), rate: 0, channels: 0, start: 0, end: 0 });
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        let Some((key, value)) = line.split_once('=').filter(|_| !line.starts_with('#')) else { continue };
        // A `#` after the value starts a comment (the files Micus writes carry each range there).
        let key = key.trim().to_ascii_lowercase();
        if key == "sample" {
            let p = PathBuf::from(value.trim());
            path = Some(match dir {
                Some(d) => d.join(p), // an absolute path (an old preset) stays as it is
                None => p,
            });
            continue;
        }
        if key == "sample_name" {
            name = value.trim().to_string(); // whole line, like the path: a `#` can be in a name
            continue;
        }
        let value = value.split('#').next().unwrap_or("").trim();
        match key.as_str() {
            "sample_rate" => sr.rate = value.parse().unwrap_or(0),
            "sample_channels" => sr.channels = value.parse().unwrap_or(0),
            "sample_start" => sr.start = value.parse().unwrap_or(0),
            "sample_end" => sr.end = value.parse().unwrap_or(0),
            "group" => group = Some(value.to_string()),
            "order" => order = value.parse().ok(),
            _ => match value.parse::<f32>() {
                Ok(v) => pairs.push((key, v)),
                Err(_) => unknown.push(key),
            },
        }
    }
    let (mut sound, more) = Sound::from_pairs(pairs.iter().map(|(k, v)| (k.as_str(), *v)));
    unknown.extend(more);
    // The sample's id is only good for this run: the file says where its audio is, the id follows from that.
    sound.set(index("sample"), 0.0);
    if let Some(path) = path.filter(|_| sr.rate > 0 && sr.channels > 0 && sr.end > sr.start) {
        let id = Samples::global().intern(&SampleRef { path, ..sr });
        if !name.is_empty() {
            Samples::global().set_title(id, &name);
        }
        sound.set(index("sample"), id as f32);
    }
    Parsed { sound, group, order, unknown }
}

/// The text of a preset file: every setting, with its range as a comment.
pub fn to_text(sound: &Sound, group: Option<&str>) -> String {
    text(sound, group, Samples::global().reference(sound.sample()))
}

/// `sample` is where the audio is; the panel name is read from the registry (it is the same for the original and the copy).
fn text(sound: &Sound, group: Option<&str>, sample: Option<SampleRef>) -> String {
    let mut s = String::from("# A Micus sound. One setting per line; a missing line takes its default value.\n");
    if let Some(g) = group {
        s.push_str(&format!("group = {g}\n"));
    }
    for (p, v) in PARAMS.iter().zip(sound.0).filter(|(p, _)| p.fmt != Fmt::Id) {
        s.push_str(&format!("{} = {}   # {} to {}\n", p.id, (v * 1000.0).round() / 1000.0, p.min, (p.max * 1000.0).round() / 1000.0));
    }
    if let Some(r) = sample {
        s.push_str(&format!("sample = {}\nsample_rate = {}\nsample_channels = {}\nsample_start = {}\nsample_end = {}\n", r.path.display(), r.rate, r.channels, r.start, r.end));
        let name = Samples::global().title(sound.sample());
        if !name.is_empty() {
            s.push_str(&format!("sample_name = {name}\n"));
        }
    }
    s
}

#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub name: String,
    pub group: String,
    pub mine: bool,
    pub sound: Sound,
    order: i32,
}

#[derive(Clone, Debug, Default)]
pub struct Library {
    /// The groups of `GROUPS`, then other groups, then Mine; each in file order, else by name.
    pub presets: Vec<Preset>,
}

impl Library {
    pub fn find(&self, name: &str) -> Option<&Preset> {
        self.presets.iter().find(|p| p.name == name)
    }


    /// The preset whose file `name` would land on: Windows file names ignore case.
    fn taken(&self, name: &str) -> Option<&Preset> {
        self.presets.iter().find(|p| p.name.to_lowercase() == name.to_lowercase())
    }

    /// `base`, or "base 2", "base 3"… when a preset (factory or mine) already has the name.
    pub fn free_name(&self, base: &str) -> String {
        if self.taken(base).is_none() {
            return base.to_string();
        }
        let stem = base.rsplit_once(' ').filter(|(_, n)| n.parse::<u32>().is_ok()).map_or(base, |(s, _)| s);
        (2..).map(|n| format!("{stem} {n}")).find(|n| self.taken(n).is_none()).unwrap_or_default()
    }
}

/// The checksum (FNV-1a) of a preset's text, whatever its line ends.
fn print(text: &str) -> u64 {
    text.bytes().filter(|b| *b != b'\r').fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
}

/// Writes the factory files that are missing or as an earlier version wrote them (an edited one stays as it is).
pub fn ensure_factory(base: &Path) {
    let dir = factory_dir(base);
    if let Err(e) = std::fs::create_dir_all(&dir).and_then(|()| std::fs::create_dir_all(mine_dir(base))) {
        return log::line(&format!("sounds: {}: {e}", dir.display()));
    }
    for (name, text) in FACTORY {
        let path = dir.join(format!("{name}.txt"));
        let outdated = |t: String| t.replace('\r', "") != text.replace('\r', "") && OUTDATED.contains(&print(&t));
        if (!path.exists() || std::fs::read_to_string(&path).is_ok_and(outdated))
            && let Err(e) = sys::write_synced(&path, text)
        {
            log::line(&format!("sounds: {}: {e}", path.display()));
        }
    }
}

/// Reads both folders again.
pub fn scan(base: &Path) -> Library {
    let mut out = Vec::new();
    for (dir, mine) in [(factory_dir(base), false), (mine_dir(base), true)] {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = e.path();
            let (Some(name), true) = (path.file_stem().map(|s| s.to_string_lossy().into_owned()), path.extension().is_some_and(|x| x.eq_ignore_ascii_case("txt"))) else { continue };
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let p = parse_in(&text, path.parent());
            if !p.unknown.is_empty() {
                log::line(&format!("sounds: {}: ignored {}", path.display(), p.unknown.join(", ")));
            }
            let group = if mine { MINE.to_string() } else { p.group.filter(|g| !g.is_empty()).unwrap_or_else(|| "FX".into()) };
            out.push(Preset { name, group, mine, sound: p.sound, order: p.order.unwrap_or(i32::MAX) });
        }
    }
    let rank = |g: &str| if g == MINE { usize::MAX } else { GROUPS.iter().position(|x| x.eq_ignore_ascii_case(g)).unwrap_or(GROUPS.len()) };
    out.sort_by(|a, b| (rank(&a.group), &a.group, a.order, a.name.to_lowercase()).cmp(&(rank(&b.group), &b.group, b.order, b.name.to_lowercase())));
    Library { presets: out }
}

/// A usable file name, or why not.
pub fn clean_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return err("Type a name first.");
    }
    if name.chars().any(|c| "<>:\"/\\|?*".contains(c) || c.is_control()) || name.ends_with('.') {
        return err("A name can't contain < > : \" / \\ | ? * or end with a dot.");
    }
    Ok(name.to_string())
}

/// Saves `sound` to Mine as `name` (a taken name gets a number). Returns the name used.
pub fn save_mine(base: &Path, lib: &Library, name: &str, sound: &Sound) -> Result<String> {
    let name = lib.free_name(&clean_name(name)?);
    std::fs::create_dir_all(mine_dir(base))?;
    // A sample sound keeps its own copy of the part it plays, so it outlives the song and the file it came from.
    let mut copy = None;
    if let Some(r) = Samples::global().reference(sound.sample()) {
        let file = format!("{name}.wav");
        let data = r.channels_data(&TaskCtl::default())?;
        write_wav(&mine_dir(base).join(&file), &data, r.rate)?;
        copy = Some(SampleRef { path: PathBuf::from(file), start: 0, end: data[0].len() as u64, ..r });
    }
    sys::write_synced(&mine_path(base, &name), &text(sound, None, copy))?;
    Ok(name)
}

/// 32-bit float, so the copy is exactly what the sample plays.
fn write_wav(path: &Path, data: &[Vec<f32>], rate: u32) -> Result<()> {
    let spec = hound::WavSpec { channels: data.len() as u16, sample_rate: rate, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
    let mut w = hound::WavWriter::create(path, spec).map_err(|e| crate::core::Error::Msg(e.to_string()))?;
    for i in 0..data.first().map_or(0, Vec::len) {
        for c in data {
            w.write_sample(c[i]).map_err(|e| crate::core::Error::Msg(e.to_string()))?;
        }
    }
    w.finalize().map_err(|e| crate::core::Error::Msg(e.to_string()))
}

/// The copy of a Mine sound's sample, when it has one.
pub fn mine_wav(base: &Path, name: &str) -> PathBuf {
    mine_path(base, name).with_extension("wav")
}

/// Renames a Mine file. The new name must be free.
pub fn rename_mine(base: &Path, lib: &Library, old: &str, new: &str) -> Result<String> {
    let new = clean_name(new)?;
    if new == old {
        return Ok(new);
    }
    if lib.taken(&new).is_some_and(|p| p.name != old) {
        return err(format!("There is already a sound called {new}."));
    }
    std::fs::rename(mine_path(base, old), mine_path(base, &new))?;
    let wav = mine_wav(base, old);
    if wav.is_file() {
        // The text names its copy: move the copy and change the name in the text.
        std::fs::rename(&wav, mine_wav(base, &new))?;
        let t = std::fs::read_to_string(mine_path(base, &new))?;
        let fixed = t.replace(&format!("sample = {old}.wav"), &format!("sample = {new}.wav"));
        sys::write_synced(&mine_path(base, &new), &fixed)?;
    }
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::instrument::params::index;

    fn dir(name: &str) -> PathBuf {
        let d = crate::core::sys::test_root().join(format!("micus-test-sounds {name} é"));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn text_round_trip() {
        let mut s = Sound::default();
        s.set(index("shape"), 0.625);
        s.set(index("attack"), 123.0);
        s.set(index("movement"), -0.5);
        let p = parse(&to_text(&s, Some("Keys")));
        assert_eq!(p.sound, s);
        assert_eq!(p.group.as_deref(), Some("Keys"));
        assert!(p.unknown.is_empty());
    }

    #[test]
    fn missing_unknown_and_out_of_range_keys() {
        let p = parse("\u{feff}# comment\n  Shape = 9  \nattack=-4\nbogus = 1\nresonance = high\n\nnot a setting line\ngroup=Lead\norder = 2\n");
        assert_eq!(p.sound.0[index("shape")], PARAMS[index("shape")].max, "clamped to the table's range");
        assert_eq!(p.sound.0[index("attack")], 1.0);
        assert_eq!(p.sound.0[index("sustain")], 0.6, "missing: the table default");
        assert_eq!(p.sound.0[index("resonance")], 0.1, "not a number: the default");
        assert_eq!(p.unknown, ["resonance", "bogus"]);
        assert_eq!((p.group.as_deref(), p.order), (Some("Lead"), Some(2)));
    }

    #[test]
    fn every_factory_preset_makes_a_sound_with_a_known_group() {
        assert!(FACTORY.len() >= 80);
        for (name, text) in FACTORY {
            let p = parse(text);
            assert!(p.unknown.is_empty(), "{name}: {:?}", p.unknown);
            assert!(GROUPS.contains(&p.group.as_deref().unwrap_or("")), "{name}: group");
            assert!(p.order.is_some(), "{name}: order");
        }
    }

    #[test]
    fn factory_files_are_written_once_and_never_over_an_edit() {
        let base = dir("factory");
        ensure_factory(&base);
        let organ = factory_dir(&base).join("Organ.txt");
        assert_eq!(std::fs::read_dir(factory_dir(&base)).unwrap().count(), FACTORY.len());
        std::fs::write(&organ, "shape = 0.9\n").unwrap();
        // As v1.13.1 wrote it, on a disk with the other line ends.
        let bell = factory_dir(&base).join("Bell.txt");
        let was = "# Bell. Edit freely: a line you delete takes its default value. Ranges: see any file Micus saved to Mine.\r\ngroup = Pluck\r\norder = 3\r\nshape = 0\r\nmetal = 0.8\r\nbrightness = 0.85\r\nattack = 1\r\ndecay = 3000\r\nsustain = 0\r\nrelease = 3000\r\nreverb = 0.4\r\nvolume = 0.42\r\n";
        std::fs::write(&bell, was).unwrap();
        ensure_factory(&base);
        assert_eq!(parse(&std::fs::read_to_string(&bell).unwrap()).sound, factory("Bell").unwrap(), "never edited: the new one");
        assert_ne!(parse(was).sound, factory("Bell").unwrap());
        std::fs::remove_file(factory_dir(&base).join("Bell.txt")).unwrap();
        ensure_factory(&base);
        assert_eq!(std::fs::read_to_string(&organ).unwrap(), "shape = 0.9\n", "the edit stays");
        assert!(factory_dir(&base).join("Bell.txt").exists(), "a missing one comes back");
        let lib = scan(&base);
        assert_eq!(lib.find("Organ").unwrap().sound.0[index("shape")], 0.9);
        assert_eq!(lib.presets.len(), FACTORY.len());
        assert_eq!(lib.presets[0].group, "Keys");
    }

    #[test]
    fn mine_save_rename_and_names() {
        let base = dir("mine");
        ensure_factory(&base);
        let mut lib = scan(&base);
        let s = Sound::default();
        assert_eq!(save_mine(&base, &lib, "Soft piano 2", &s).unwrap(), "Soft piano 2");
        lib = scan(&base);
        assert_eq!(lib.free_name("Soft piano 2"), "Soft piano 3");
        assert_eq!(lib.free_name("Soft piano"), "Soft piano 3");
        assert_eq!(save_mine(&base, &lib, "Organ", &s).unwrap(), "Organ 2", "a taken name gets a number");
        assert!(save_mine(&base, &lib, "a/b", &s).is_err() && save_mine(&base, &lib, "  ", &s).is_err());
        lib = scan(&base);
        let last = lib.presets.last().unwrap();
        assert!(last.mine && last.group == MINE);
        assert!(rename_mine(&base, &lib, "Organ 2", "Bell").is_err());
        assert_eq!(rename_mine(&base, &lib, "Organ 2", "Mon orgue é").unwrap(), "Mon orgue é");
        assert!(scan(&base).find("Mon orgue é").is_some_and(|p| p.mine));
    }

    #[test]
    fn a_sample_sound_keeps_its_own_copy() {
        let base = dir("copy");
        ensure_factory(&base);
        let src = crate::core::sys::test_root().join("micus-test-sounds copy é.wav");
        let x: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.1).sin() * 0.5).collect();
        write_wav(&src, &[x.clone(), x], 48_000).unwrap();
        let r = SampleRef { path: src.clone(), rate: 48_000, channels: 2, start: 1000, end: 4000 };
        let mut s = Sound::default();
        let src_id = Samples::global().intern(&r);
        Samples::global().set_title(src_id, "Block # 1.wav");
        s.pick_sample(src_id);
        let name = save_mine(&base, &scan(&base), "Copy", &s).unwrap();
        assert!(mine_wav(&base, &name).is_file());
        std::fs::remove_file(&src).unwrap();
        // The original is gone: the preset plays from its copy.
        let loaded = scan(&base).find(&name).unwrap().sound;
        let id = loaded.sample();
        assert_ne!(id, 0);
        assert_eq!(Samples::global().reference(id).unwrap().end, 3000);
        assert_eq!(Samples::global().title(id), "Block # 1.wav", "the copy keeps the panel name");
        assert!(Samples::global().load(id));
        let pcm = Samples::global().reference(id).unwrap().channels_data(&TaskCtl::default()).unwrap();
        assert_eq!((pcm.len(), pcm[0].len()), (2, 3000));
        assert!(pcm[0].iter().any(|v| v.abs() > 0.1), "the sample plays");
        let moved = rename_mine(&base, &scan(&base), &name, "Copie é").unwrap();
        assert!(mine_wav(&base, &moved).is_file() && !mine_wav(&base, &name).exists());
        assert!(scan(&base).find(&moved).is_some_and(|p| p.sound.sample() != 0));
    }

    /// D10: Windows file names ignore case, so "bass" must not land on "Bass".
    #[test]
    fn a_name_that_differs_only_by_case_is_taken() {
        let d = dir("case");
        let mut loud = Sound::default();
        loud.set(index("volume"), 0.9);
        save_mine(&d, &scan(&d), "Été bass", &loud).unwrap();
        assert_eq!(save_mine(&d, &scan(&d), "été BASS", &Sound::default()).unwrap(), "été BASS 2");
        assert_eq!(scan(&d).presets.iter().filter(|p| p.mine).count(), 2);
        assert!(rename_mine(&d, &scan(&d), "été BASS 2", "ÉTÉ bass").is_err());
        assert_eq!(rename_mine(&d, &scan(&d), "Été bass", "ÉTÉ BASS").unwrap(), "ÉTÉ BASS", "its own name in other capitals is fine");
        assert!(scan(&d).presets.iter().any(|p| p.mine && !p.sound.differs(&loud)), "the first sound is intact");
    }
}

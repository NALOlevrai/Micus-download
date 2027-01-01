//! Batch and CLI processing: the step list in effect-list order, one file through the ticked
//! steps, and output names that never overwrite anything. Used by `micus process`/`batch` and the
//! batch window, so both run exactly the same steps.

use super::{
    decode, detect, edit,
    effects::{self, Effect, Param, EFFECTS},
    encode, err, export,
    model::Project,
    task::TaskCtl,
    Error, Result,
};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// One step of the list: a registry effect, or one of the two clean-up finds applied to every
/// region found (Find clicks = repair them, Find silences = cut them, keeping a pause).
#[derive(Clone, Copy)]
pub enum Step {
    Effect(&'static dyn Effect),
    RepairClicks,
    CutSilences,
}

// Same defaults and ranges as the Find clicks / Find silences bars (settings.rs, gui/find.rs).
static CLICK_PARAMS: [Param; 1] = [Param { key: "sensitivity", label: "Sensitivity", default: 60.0, min: 0.0, max: 100.0, unit: "%" }];
static SILENCE_PARAMS: [Param; 3] = [
    Param { key: "threshold", label: "Threshold", default: -45.0, min: -70.0, max: -20.0, unit: "dB" },
    Param { key: "min-len", label: "Min length", default: 0.5, min: 0.1, max: 2.0, unit: "s" },
    Param { key: "keep-pause", label: "Pause kept", default: 0.2, min: 0.0, max: 2.0, unit: "s" },
];

impl Step {
    pub fn key(self) -> &'static str {
        match self {
            Step::Effect(e) => e.key(),
            Step::RepairClicks => "repair-clicks",
            Step::CutSilences => "cut-silences",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Step::Effect(e) => e.name(),
            Step::RepairClicks => "Repair clicks",
            Step::CutSilences => "Cut silences",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Step::Effect(e) => e.description(),
            Step::RepairClicks => "Find clicks and repair them all",
            Step::CutSilences => "Find silences and cut them, keeping a short pause",
        }
    }

    pub fn params(self) -> &'static [Param] {
        match self {
            Step::Effect(e) => e.params(),
            Step::RepairClicks => &CLICK_PARAMS,
            Step::CutSilences => &SILENCE_PARAMS,
        }
    }

    /// The CLI flag carries the first parameter (`--normalize -1`); Cut silences has a flag per
    /// parameter instead (`--cut-silences --threshold -45`).
    pub fn flag_takes_value(self) -> bool {
        !matches!(self, Step::CutSilences)
    }

    /// Fades need a selection: no use on whole files in the batch window.
    pub fn in_batch_window(self) -> bool {
        !matches!(self, Step::Effect(e) if e.needs_selection() || e.key() == "filter")
    }
}

/// Effect-list order (= processing order), with the two clean-up finds after
/// noise reduction.
pub fn all_steps() -> Vec<Step> {
    let mut v = Vec::new();
    for &e in EFFECTS.iter().filter(|e| e.in_batch()) {
        v.push(Step::Effect(e));
        if e.key() == "denoise" {
            v.extend([Step::RepairClicks, Step::CutSilences]);
        }
    }
    v
}

/// What to do to each file: trims first, then the steps in list order.
#[derive(Clone, Default)]
pub struct Plan {
    pub trim_start: f64,
    pub trim_end: f64,
    steps: Vec<(Step, Vec<f32>)>,
}

impl Plan {
    /// Checks every value and sorts the steps into list order, whatever order they came in.
    pub fn new(trim_start: f64, trim_end: f64, mut steps: Vec<(Step, Vec<f32>)>) -> Result<Plan> {
        for (name, t) in [("Trim start", trim_start), ("Trim end", trim_end)] {
            if !(t.is_finite() && t >= 0.0) {
                return err(format!("{name} must be a positive number of seconds"));
            }
        }
        for (s, values) in &steps {
            if values.len() != s.params().len() {
                return err(format!("{}: expected {} values", s.name(), s.params().len()));
            }
            for (p, &v) in s.params().iter().zip(values) {
                p.check(v).map_err(|e| Error::Msg(format!("{}: {e}", s.name())))?;
            }
        }
        let order = all_steps();
        steps.sort_by_key(|(s, _)| order.iter().position(|o| o.key() == s.key()));
        Ok(Plan { trim_start, trim_end, steps })
    }

    pub fn steps(&self) -> impl Iterator<Item = Step> + '_ {
        self.steps.iter().map(|(s, _)| *s)
    }

    /// Trims, then runs each step on the whole sound (one track). Progress: part `first + i` of `parts` per step.
    pub fn run(&self, mut p: Project, ctl: &TaskCtl, first: usize, parts: usize) -> Result<Project> {
        let rate = p.sample_rate as f64;
        let (cut_start, cut_end) = ((self.trim_start * rate).round() as u64, (self.trim_end * rate).round() as u64);
        let cut = cut_start.saturating_add(cut_end);
        if cut > 0 {
            if cut >= p.len() {
                return err("The trims remove the whole sound");
            }
            p = edit::trim(&p, 0, cut_start..p.len() - cut_end).project;
        }
        for (i, (step, v)) in self.steps.iter().enumerate() {
            ctl.set_part(first + i, parts);
            ctl.check()?;
            let len = p.len();
            p = match step {
                Step::Effect(e) => effects::apply(p, 0, *e, v, 0..len, ctl)?.project,
                Step::RepairClicks => {
                    let min = detect::min_score(v[0]);
                    let clicks = detect::find_clicks(&p, 0, 0..len, ctl)?.into_iter().filter(|c| c.score >= min).map(|c| c.range).collect();
                    detect::repair_clicks(p, 0, clicks, ctl)?.project
                }
                Step::CutSilences => {
                    let regions = detect::silences(&detect::loudness(&p.tracks[0]), len, v[0], (v[1] as f64 * rate) as u64);
                    detect::cut_silences(&p, 0, &regions, (v[2] as f64 * rate) as u64).project
                }
            };
        }
        Ok(p)
    }
}

/// Decodes `input`, runs `plan` and encodes to the path `out` gives (its extension = format).
/// One file in memory. Progress: decode, each step, encode as equal parts.
pub fn process_file(input: &Path, out: impl FnOnce(&Project) -> Result<PathBuf>, plan: &Plan, ffmpeg: Option<&Path>, ctl: &TaskCtl) -> Result<PathBuf> {
    ctl.set_part(0, plan.steps.len() + 2);
    let p = Project::from_source(Arc::new(decode::open(input, ffmpeg, ctl)?));
    process(p, out, plan, ctl, 1)
}

/// Runs `plan` on `p` and encodes it to the path `out` gives. Progress: `done` parts already
/// done (decoding), then one per step and one for the encode.
pub fn process(p: Project, out: impl FnOnce(&Project) -> Result<PathBuf>, plan: &Plan, ctl: &TaskCtl, done: usize) -> Result<PathBuf> {
    let parts = done + plan.steps.len() + 1;
    let p = plan.run(p, ctl, done, parts)?;
    let out = out(&p)?;
    let enc = encode::for_path(&out).ok_or_else(|| Error::Msg(format!("Unknown output format: {}", out.display())))?;
    export::check_target(&p.sources(), &out)?;
    ctl.set_part(parts - 1, parts);
    encode::export(&p, 0..p.len(), enc, &export::encode_opts(&p), &out, ctl)?;
    Ok(out)
}

/// The sound and video files of `paths`: folders give the files directly inside them that Micus
/// opens (sorted by name), files stay as given. No duplicates.
pub fn list_inputs(paths: &[PathBuf]) -> Vec<PathBuf> {
    let known = |p: &Path| p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        let e = e.to_ascii_lowercase();
        decode::OPEN_EXTENSIONS.contains(&e.as_str()) || decode::FFMPEG_EXTENSIONS.contains(&e.as_str())
    });
    let mut out: Vec<PathBuf> = Vec::new();
    for p in paths {
        if p.is_dir() {
            let mut files: Vec<PathBuf> = std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).filter(|f| f.is_file() && known(f)).collect();
            files.sort();
            out.extend(files);
        } else {
            out.push(p.clone());
        }
    }
    let mut seen = HashSet::new();
    out.retain(|p| seen.insert(p.to_string_lossy().to_lowercase()));
    out
}

/// `<dir>/<stem>.<ext>`, or `<stem>_1.<ext>`, `<stem>_2.<ext>`… when the name exists on disk
/// (an input included) or was given to an earlier file of this run (`taken`, lowercase: Windows
/// names ignore case). The name returned is added to `taken`.
pub fn free_name(dir: &Path, input: &Path, ext: &str, taken: &Mutex<HashSet<String>>) -> PathBuf {
    let stem = input.file_stem().map_or("sound".into(), |s| s.to_string_lossy().into_owned());
    let mut taken = taken.lock().unwrap_or_else(|e| e.into_inner());
    for n in 0.. {
        let name = if n == 0 { format!("{stem}.{ext}") } else { format!("{stem}_{n}.{ext}") };
        let path = dir.join(name);
        if !path.exists() && taken.insert(path.to_string_lossy().to_lowercase()) {
            return path;
        }
    }
    unreachable!()
}

/// How one file of a batch went.
#[derive(Clone, Debug, PartialEq)]
pub enum FileState {
    Waiting,
    Running,
    Done(PathBuf),
    Failed(String),
    /// Cancel was pressed before or while this file ran (nothing written for it).
    Skipped,
}

pub struct Batch {
    pub inputs: Vec<PathBuf>,
    pub out_dir: PathBuf,
    /// Encoder key (`mp3`, `ogg`, `wav`, `flac`); `None` = same as input (the export rule's format).
    pub format: Option<&'static str>,
    pub plan: Plan,
    pub ffmpeg: Option<PathBuf>,
}

impl Batch {
    /// Runs every file in turn; a failing file does not stop the rest. `states[i]` follows file `i`,
    /// the task progress follows the running file. Returns once all ran or Cancel was pressed.
    pub fn run(&self, states: &Mutex<Vec<FileState>>, ctl: &TaskCtl) -> Result<()> {
        std::fs::create_dir_all(&self.out_dir).map_err(|e| Error::Msg(format!("Cannot create {}: {e}", self.out_dir.display())))?;
        let taken = Mutex::new(HashSet::new());
        let set = |i: usize, s: FileState| states.lock().unwrap_or_else(|e| e.into_inner())[i] = s;
        for (i, input) in self.inputs.iter().enumerate() {
            if ctl.is_cancelled() {
                set(i, FileState::Skipped);
                continue;
            }
            set(i, FileState::Running);
            let out = |p: &Project| Ok(free_name(&self.out_dir, input, self.format.unwrap_or_else(|| export::default_format(p)), &taken));
            let r = process_file(input, out, &self.plan, self.ffmpeg.as_deref(), ctl);
            set(i, match r {
                Ok(out) => FileState::Done(out),
                Err(Error::Cancelled) => FileState::Skipped,
                Err(e) => {
                    super::log::line(&format!("batch: {}: {e}", input.display()));
                    FileState::Failed(e.to_string())
                }
            });
        }
        ctl.set_part(0, 1);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{encode, model::{Source, SourceInfo}};

    fn tone(rate: u32, secs: f32, amp: f32) -> Vec<f32> {
        (0..(rate as f32 * secs) as usize).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * amp).collect()
    }

    fn write_wav(path: &Path, data: Vec<Vec<f32>>) {
        let p = Project::from_source(Arc::new(Source::new(8000, data, SourceInfo::default())));
        encode::export(&p, 0..p.len(), encode::find("wav").unwrap(), &export::encode_opts(&p), path, &TaskCtl::default()).unwrap();
    }

    fn step(key: &str) -> Step {
        *all_steps().iter().find(|s| s.key() == key).unwrap()
    }

    #[test]
    fn list_order_and_flags() {
        let keys: Vec<_> = all_steps().iter().map(|s| s.key()).collect();
        let at = |k| keys.iter().position(|x| *x == k).unwrap();
        assert!(at("mono") < at("denoise") && at("denoise") < at("repair-clicks") && at("repair-clicks") < at("cut-silences") && at("cut-silences") < at("pitch"));
        assert!(all_steps().iter().filter(|s| !s.in_batch_window()).all(|s| s.key().starts_with("fade") || s.key() == "filter"));
    }

    #[test]
    fn steps_run_in_list_order_whatever_the_given_order() {
        let given = vec![(step("normalize"), vec![-1.0]), (step("reverse"), vec![]), (step("mono"), vec![])];
        let plan = Plan::new(0.0, 0.0, given).unwrap();
        assert_eq!(plan.steps().map(|s| s.key()).collect::<Vec<_>>(), ["mono", "normalize", "reverse"]);
        assert!(Plan::new(0.0, 0.0, vec![(step("normalize"), vec![5.0])]).is_err());
        assert!(Plan::new(-1.0, 0.0, vec![]).is_err());
    }

    #[test]
    fn trims_then_cut_silences_with_a_pause() {
        // 1 s tone, 1 s silence, 1 s tone at 8 kHz; trim 0.5 s off the start.
        let mut d = tone(8000, 1.0, 0.5);
        d.extend(vec![0.0; 8000]);
        d.extend(tone(8000, 1.0, 0.5));
        let p = Project::from_source(Arc::new(Source::new(8000, vec![d], SourceInfo::default())));
        assert!(Plan::new(1e20, 1.0, vec![]).unwrap().run(p.clone(), &TaskCtl::default(), 0, 1).is_err(), "huge trims remove everything");
        let plan = Plan::new(0.5, 0.0, vec![(step("cut-silences"), vec![-45.0, 0.5, 0.2])]).unwrap();
        let out = plan.run(p, &TaskCtl::default(), 0, 1).unwrap();
        let secs = out.len() as f64 / 8000.0;
        assert!((secs - 1.7).abs() < 0.1, "{secs} s");
    }

    #[test]
    fn names_never_overwrite() {
        let dir = crate::core::sys::test_root().join("micus-test-batch names é");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("voix.wav");
        std::fs::write(&input, b"x").unwrap();
        let taken = Mutex::new(HashSet::new());
        // Same folder and format as the input: never the input itself.
        assert_eq!(free_name(&dir, &input, "wav", &taken), dir.join("voix_1.wav"));
        // A name given earlier in the run counts as taken, even before it is written.
        assert_eq!(free_name(&dir, &dir.join("VOIX.mp3"), "wav", &taken), dir.join("VOIX_2.wav"));
        assert_eq!(free_name(&dir, &input, "ogg", &taken), dir.join("voix.ogg"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_file_does_not_stop_the_batch() {
        let dir = crate::core::sys::test_root().join("micus-test-batch run é");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        write_wav(&dir.join("a.wav"), vec![tone(8000, 0.5, 0.3)]);
        std::fs::write(dir.join("b broken.mp3"), b"not a sound").unwrap();
        write_wav(&dir.join("c.wav"), vec![tone(8000, 0.5, 0.3), tone(8000, 0.5, 0.3)]);
        std::fs::write(dir.join("notes.txt"), b"skip me").unwrap();
        let inputs = list_inputs(std::slice::from_ref(&dir));
        assert_eq!(inputs.len(), 3);
        let out_dir = dir.join("out");
        let b = Batch { inputs, out_dir: out_dir.clone(), format: None, plan: Plan::new(0.0, 0.0, vec![(step("mono"), vec![])]).unwrap(), ffmpeg: None };
        let states = Mutex::new(vec![FileState::Waiting; 3]);
        b.run(&states, &TaskCtl::default()).unwrap();
        let s = states.into_inner().unwrap();
        assert_eq!(s[0], FileState::Done(out_dir.join("a.wav")));
        assert!(matches!(&s[1], FileState::Failed(_)), "{s:?}");
        assert_eq!(s[2], FileState::Done(out_dir.join("c.wav")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

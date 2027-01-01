//! Headless CLI: `micus info`, `process`, `batch`, `import` and `mix`. Results on stdout, progress and
//! errors on stderr. Exit codes: 0 ok, 1 processing error, 2 bad arguments.

use crate::core::{
    batch::{self, Batch, FileState, Plan}, decode, edit, encode, export, link, log, model::{Project, Source, MAX_DB, MIN_DB}, settings::Settings,
    task::{Task, TaskCtl}, tools::{self, Tool}, Error,
};
use clap::{parser::ValueSource, value_parser, Arg, ArgAction, ArgMatches, Command};
use std::{
    ffi::OsString,
    io::IsTerminal,
    path::{Path, PathBuf},
    sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex},
    time::Duration,
};

const SUBCOMMANDS: &[&str] = &["info", "process", "batch", "import", "mix", "help", "--help", "-h", "--version", "-V"];

/// True when the first argument is a CLI subcommand (or help/version); anything else opens the GUI.
pub fn is_cli(args: &[OsString]) -> bool {
    args.get(1).and_then(|a| a.to_str()).is_some_and(|a| SUBCOMMANDS.contains(&a) || (cfg!(feature = "dev") && a == "dev-presets"))
}

enum Fail {
    Args(String),
    Processing(String),
}

impl From<crate::core::Error> for Fail {
    fn from(e: crate::core::Error) -> Self {
        Fail::Processing(e.to_string())
    }
}

fn command() -> Command {
    let file = || Arg::new("file").required(true).value_parser(value_parser!(PathBuf)).help("Sound file");
    let seconds = |id: &'static str, help: &'static str| Arg::new(id).long(id).value_name("SECONDS").value_parser(value_parser!(f64)).allow_negative_numbers(true).help(help);
    let overwrite = || Arg::new("overwrite").long("overwrite").action(ArgAction::SetTrue).help("Replace the output file if it exists");
    let process = Command::new("process")
        .about("Trim, apply effects and export a sound file")
        .arg(file())
        .arg(Arg::new("output").short('o').long("output").value_name("FILE").value_parser(value_parser!(PathBuf))
            .help("Output file; its extension picks the format (mp3, ogg, wav, flac). Default: <name>_edit.<ext> next to the input"))
        .arg(seconds("trim-start", "Remove N seconds from the start (runs before effects)"))
        .arg(seconds("trim-end", "Remove N seconds from the end (runs before effects)"))
        .arg(overwrite());
    let batch = Command::new("batch")
        .about("Run the same steps on many files; each one is saved in the output folder under its own name")
        .arg(Arg::new("inputs").required(true).num_args(1..).value_name("FOLDER_OR_FILES").value_parser(value_parser!(PathBuf))
            .help("Sound or video files, or folders (the sound and video files directly inside)"))
        .arg(Arg::new("output").short('o').long("output").required(true).value_name("FOLDER").value_parser(value_parser!(PathBuf))
            .help("Output folder, created if missing. Name: input name + new extension, _1, _2... if taken. Inputs are never overwritten"))
        .arg(Arg::new("format").long("format").value_name("FORMAT").default_value("same").value_parser(["mp3", "ogg", "wav", "flac", "same"])
            .help("Output format. same: the input's (a format Micus cannot write becomes MP3, or FLAC if lossless)"))
        .arg(seconds("trim-start", "Remove N seconds from the start (runs before effects)"))
        .arg(seconds("trim-end", "Remove N seconds from the end (runs before effects)"));
    let time = |id: &'static str, help: &'static str| Arg::new(id).long(id).value_name("MM:SS").help(help);
    let import = Command::new("import")
        .about("Import the sound of a web link or a video file, apply effects and export it")
        .arg(Arg::new("source").required(true).value_name("URL_OR_FILE").help("A web link (through yt-dlp) or a video/audio file"))
        .arg(Arg::new("output").short('o').long("output").required(true).value_name("FILE").value_parser(value_parser!(PathBuf))
            .help("Output file; its extension picks the format (mp3, ogg, wav, flac)"))
        .arg(time("from", "Start of the part to import (a link downloads only that part)"))
        .arg(time("to", "End of the part to import"))
        .arg(Arg::new("download-tools").long("download-tools").action(ArgAction::SetTrue)
            .help("Download ffmpeg and yt-dlp into %LOCALAPPDATA%\\Micus\\tools if they are missing (~115 MB)"))
        .arg(overwrite());
    // allow_hyphen_values: "--vol -3,-6" is a value, not a flag.
    let list = |id: &'static str, name: &'static str, help: String| Arg::new(id).long(id).value_name(name).value_delimiter(',').value_parser(value_parser!(f64)).allow_hyphen_values(true).help(help);
    let mix = Command::new("mix")
        .about("Mix sound files into one: each file is a track, they play at the same time")
        .arg(Arg::new("files").required(true).num_args(1..).value_name("FILES").value_parser(value_parser!(PathBuf)).help("Sound or video files, one track each"))
        .arg(Arg::new("output").short('o').long("output").required(true).value_name("FILE").value_parser(value_parser!(PathBuf))
            .help("Output file; its extension picks the format (mp3, ogg, wav, flac)"))
        .arg(list("vol", "DB,DB,...", format!("Volume of each file in dB, in file order ({MIN_DB}..{MAX_DB}, default 0)")))
        .arg(list("offset", "S,S,...", "Start of each file in seconds, in file order (0..86400, default 0)".into()))
        .arg(overwrite());
    let cmd = Command::new("micus")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Micus: a simple audio editor. Without a subcommand (or with just a file) it opens the editor.")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(Command::new("info").about("Show duration, format and levels of a sound file").arg(file())
            .arg(Arg::new("json").long("json").action(ArgAction::SetTrue).help("Machine-readable output")))
        .subcommand(effect_args(process))
        .subcommand(effect_args(batch))
        .subcommand(effect_args(import))
        .subcommand(mix);
    #[cfg(feature = "dev")]
    let cmd = cmd.subcommand(Command::new("dev-presets").about("Dev only: render a short phrase of every factory preset to WAV files").arg(
        Arg::new("out").long("out").value_name("FOLDER").value_parser(value_parser!(PathBuf)).help(r"Default: %TEMP%\micus-presets"),
    ));
    cmd
}

/// One flag per step of the effect list, generated from it; they run in list order whatever the
/// command-line order. The flag carries the first parameter, later ones get flags of their own.
fn effect_args(mut cmd: Command) -> Command {
    for step in batch::all_steps() {
        let params = step.params();
        let mut a = Arg::new(step.key()).long(step.key());
        match params.first().filter(|_| step.flag_takes_value()) {
            // The style is picked by name (the first value of Voice style is its number).
            Some(_) if step.key() == "voice-style" => {
                let names: Vec<String> = style_names();
                a = a.value_name("STYLE").num_args(0..=1).value_parser(clap::builder::PossibleValuesParser::new(names)).default_missing_value("pop")
                    .help(format!("{}: {} (Amount --amount 0..100, default 100)", step.name(), step.description()));
            }
            Some(p) => {
                a = a
                    .value_name(p.unit.to_uppercase())
                    .num_args(0..=1)
                    .value_parser(value_parser!(f32))
                    .allow_negative_numbers(true)
                    .default_missing_value(p.default.to_string())
                    .help(format!("{}: {} ({} {}..{} {}, default {})", step.name(), step.description(), p.label, p.min, p.max, p.unit, p.default));
            }
            None => a = a.action(ArgAction::SetTrue).help(format!("{}: {}", step.name(), step.description())),
        }
        cmd = cmd.arg(a);
        if step.key() == "voice-style" {
            // The old v0.2.59 flag: the Talk box style.
            cmd = cmd.arg(Arg::new("vocoder").long("vocoder").value_name("%").num_args(0..=1).value_parser(value_parser!(f32)).default_missing_value("100").hide(true).conflicts_with("voice-style")
                .help("Same as --voice-style talk-box with --amount"));
        }
        for p in params.iter().skip(step.flag_takes_value() as usize) {
            cmd = cmd.arg(
                Arg::new(p.key).long(p.key).value_name(p.unit.to_uppercase()).value_parser(value_parser!(f32)).allow_negative_numbers(true).requires(step.key())
                    .help(format!("{}: {} ({}..{} {}, default {})", step.name(), p.label, p.min, p.max, p.unit, p.default)),
            );
        }
    }
    cmd
}

pub fn run(args: Vec<OsString>) -> i32 {
    // Usage lines name the binary that was run (micus or micus-cli).
    let name = args.first().and_then(|a| Path::new(a).file_stem()).map_or("micus".into(), |s| s.to_string_lossy().into_owned());
    let m = match command().bin_name(name).try_get_matches_from(args) {
        Ok(m) => m,
        Err(e) => {
            let _ = e.print();
            return if e.use_stderr() { 2 } else { 0 };
        }
    };
    let r = match m.subcommand() {
        Some(("info", m)) => info(m),
        Some(("process", m)) => process(m),
        Some(("batch", m)) => run_batch(m),
        Some(("import", m)) => import(m),
        Some(("mix", m)) => mix(m),
        #[cfg(feature = "dev")]
        Some(("dev-presets", m)) => dev_presets(m.get_one::<PathBuf>("out").cloned().unwrap_or_else(|| std::env::temp_dir().join("micus-presets"))),
        _ => Err(Fail::Args("unknown command".into())),
    };
    match r {
        Ok(()) => 0,
        Err(Fail::Args(msg)) => {
            eprintln!("error: {msg}");
            2
        }
        Err(Fail::Processing(msg)) => {
            eprintln!("error: {msg}");
            log::line(&format!("cli: {msg}"));
            1
        }
    }
}

/// Runs a job through the task runner, showing progress on stderr when it is a terminal.
fn run_task<T: Send + 'static>(label: &str, job: impl FnOnce(&TaskCtl) -> crate::core::Result<T> + Send + 'static) -> crate::core::Result<T> {
    let tty = std::io::stderr().is_terminal();
    if !tty {
        eprintln!("{label}...");
    }
    let t = Task::spawn(label, job);
    loop {
        if let Some(r) = t.try_result() {
            if tty {
                eprintln!("\r{label}... {}", if r.is_ok() { "done" } else { "failed" });
            }
            return r;
        }
        if tty {
            eprint!("\r{label}... {:>3}%", (t.progress() * 100.0) as u32);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

fn db(x: f64) -> Option<f64> {
    (x > 0.0).then(|| 20.0 * x.log10())
}

fn json_str(s: &str) -> String {
    let mut o = String::from('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

const FFMPEG_HINT: &str = ". Videos and rarer formats need ffmpeg: use micus import with --download-tools once";

fn find_ffmpeg() -> Option<PathBuf> {
    tools::find(Tool::Ffmpeg, Settings::load().ffmpeg_path.as_deref())
}

/// A processing error; a file symphonia cannot read says how to get ffmpeg when it is missing.
fn failed(e: Error, ffmpeg_missing: bool) -> Fail {
    match e {
        Error::Unsupported(m) if ffmpeg_missing => Fail::Processing(format!("{m}{FFMPEG_HINT}")),
        e => e.into(),
    }
}

/// Any sound or video file: symphonia, then ffmpeg when it is on this PC.
fn decode_file(path: PathBuf) -> Result<Source, Fail> {
    let ffmpeg = find_ffmpeg();
    let missing = ffmpeg.is_none();
    run_task("Decoding", move |ctl| decode::open(&path, ffmpeg.as_deref(), ctl)).map_err(|e| failed(e, missing))
}

fn info(m: &ArgMatches) -> Result<(), Fail> {
    let src = decode_file(m.get_one::<PathBuf>("file").unwrap().clone())?;
    let (mut peak, mut sum, mut clipped) = (0f32, 0f64, 0u64);
    for ch in &src.data {
        for &x in ch {
            let a = x.abs();
            peak = peak.max(a);
            sum += (x as f64) * (x as f64);
            clipped += (a >= 1.0) as u64;
        }
    }
    let samples = (src.len() * src.channels() as u64).max(1);
    let (peak_db, rms_db) = (db(peak as f64), db((sum / samples as f64).sqrt()));
    let duration = src.len() as f64 / src.rate as f64;
    let fmt = |v: Option<f64>| v.map_or("-inf".to_string(), |v| format!("{v:.2}"));
    let file = m.get_one::<PathBuf>("file").unwrap().display().to_string();
    if m.get_flag("json") {
        let num = |v: Option<f64>| v.map_or("null".to_string(), |v| format!("{v:.2}"));
        println!(
            "{{\"file\":{},\"codec\":{},\"duration\":{duration:.6},\"frames\":{},\"sample_rate\":{},\"channels\":{},\"peak_db\":{},\"rms_db\":{},\"clipped_samples\":{clipped}}}",
            json_str(&file), json_str(&src.info.codec), src.len(), src.rate, src.channels(), num(peak_db), num(rms_db)
        );
    } else {
        println!("file:            {file}");
        println!("codec:           {}", src.info.codec);
        println!("duration:        {duration:.3} s ({} frames)", src.len());
        println!("sample rate:     {} Hz", src.rate);
        println!("channels:        {}", src.channels());
        println!("peak:            {} dB", fmt(peak_db));
        println!("rms:             {} dB", fmt(rms_db));
        println!("clipped samples: {clipped}");
    }
    Ok(())
}

fn seconds(m: &ArgMatches, id: &str) -> Result<f64, Fail> {
    match m.get_one::<f64>(id) {
        Some(&v) if !(v.is_finite() && v >= 0.0) => Err(Fail::Args(format!("--{id} must be a positive number of seconds"))),
        v => Ok(v.copied().unwrap_or(0.0)),
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

fn check_format(o: &Path) -> Result<(), Fail> {
    encode::for_path(o).map(|_| ()).ok_or_else(|| Fail::Args(format!("unknown output format for {} (use .mp3, .ogg, .wav or .flac)", o.display())))
}

fn check_exists(out: &Path, overwrite: bool) -> Result<(), Fail> {
    if out.exists() && !overwrite {
        return Err(Fail::Args(format!("{} already exists (add --overwrite to replace it)", out.display())));
    }
    Ok(())
}

/// The names of the Voice style styles as the command line spells them (talk-box).
fn style_names() -> Vec<String> {
    crate::core::effects::VOICE_STYLES.iter().map(|n| n.to_lowercase().replace(' ', "-")).collect()
}

/// The trims (process and batch only) and the steps given on the command line, values checked.
fn plan(m: &ArgMatches, trims: bool) -> Result<Plan, Fail> {
    let (start, end) = if trims { (seconds(m, "trim-start")?, seconds(m, "trim-end")?) } else { (0.0, 0.0) };
    let mut steps = Vec::new();
    for step in batch::all_steps() {
        // --vocoder [MIX] (v0.2.59) is the Talk box style at that Amount.
        if step.key() == "voice-style" && m.value_source("vocoder") == Some(ValueSource::CommandLine) {
            let mix = m.get_one::<f32>("vocoder").copied().unwrap_or(100.0);
            let values = vec![crate::core::effects::TALK_BOX, mix];
            step.params().iter().zip(&values).try_for_each(|(p, v)| p.check(*v)).map_err(|err| Fail::Args(format!("--vocoder: {err}")))?;
            steps.push((step, values));
            continue;
        }
        if m.value_source(step.key()) != Some(ValueSource::CommandLine) {
            continue;
        }
        let mut values: Vec<f32> = step.params().iter().map(|p| p.default).collect();
        for (i, p) in step.params().iter().enumerate() {
            let id = if i == 0 && step.flag_takes_value() { step.key() } else { p.key };
            let given = if step.key() == "voice-style" && i == 0 {
                m.get_one::<String>(id).and_then(|n| style_names().iter().position(|s| s == n)).map(|v| v as f32)
            } else {
                m.get_one::<f32>(id).copied()
            };
            if let Some(v) = given {
                values[i] = v;
            }
            p.check(values[i]).map_err(|err| Fail::Args(format!("--{id}: {err}")))?;
        }
        steps.push((step, values));
    }
    Plan::new(start, end, steps).map_err(|e| Fail::Args(e.to_string()))
}

/// Runs the plan on `p` and encodes to `out`.
fn finish(p: Project, plan: Plan, out: PathBuf) -> Result<(), Fail> {
    let out = run_task("Processing", move |ctl| batch::process(p, |_| Ok(out), &plan, ctl, 0))?;
    println!("{}", out.display());
    Ok(())
}

/// `<name>_edit.<ext>` next to the input.
fn edit_name(input: &Path, ext: &str) -> PathBuf {
    let stem = input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    input.with_file_name(format!("{stem}_edit.{ext}"))
}

fn check_out(out: &Path, input: &Path, overwrite: bool) -> Result<(), Fail> {
    if same_file(out, input) {
        return Err(Fail::Args("the output would overwrite the input file".into()));
    }
    check_exists(out, overwrite)
}

fn process(m: &ArgMatches) -> Result<(), Fail> {
    let input = m.get_one::<PathBuf>("file").unwrap().clone();
    let overwrite = m.get_flag("overwrite");
    let plan = plan(m, true)?;
    // Output: -o, else <name>_edit.<ext> next to the input; when Micus cannot write the input's
    // format, the export rule picks it after decoding.
    let out = match m.get_one::<PathBuf>("output") {
        Some(o) => {
            check_format(o)?;
            Some(o.clone())
        }
        None => encode::for_path(&input).map(|e| edit_name(&input, e.key())),
    };
    if let Some(o) = &out {
        check_out(o, &input, overwrite)?;
    }
    let ffmpeg = find_ffmpeg();
    let missing = ffmpeg.is_none();
    let late_args = Arc::new(AtomicBool::new(false));
    let late = late_args.clone();
    let name = input.file_name().map_or("sound".into(), |n| n.to_string_lossy().into_owned());
    let r = run_task(&format!("Processing {name}"), move |ctl| {
        let out = |p: &Project| match out {
            Some(o) => Ok(o),
            None => {
                let o = edit_name(&input, export::default_format(p));
                check_out(&o, &input, overwrite).map(|()| o).map_err(|f| {
                    late.store(true, Ordering::Relaxed);
                    Error::Msg(match f {
                        Fail::Args(m) | Fail::Processing(m) => m,
                    })
                })
            }
        };
        batch::process_file(&input, out, &plan, ffmpeg.as_deref(), ctl)
    });
    match r {
        Ok(o) => {
            println!("{}", o.display());
            Ok(())
        }
        Err(e) if late_args.load(Ordering::Relaxed) => Err(Fail::Args(e.to_string())),
        Err(e) => Err(failed(e, missing)),
    }
}

/// `batch`: every file in turn, one output path per line on stdout, failures on stderr.
fn run_batch(m: &ArgMatches) -> Result<(), Fail> {
    let paths: Vec<PathBuf> = m.get_many::<PathBuf>("inputs").unwrap().cloned().collect();
    if let Some(p) = paths.iter().find(|p| !p.exists()) {
        return Err(Fail::Args(format!("{} does not exist", p.display())));
    }
    let out_dir = m.get_one::<PathBuf>("output").unwrap().clone();
    if out_dir.is_file() {
        return Err(Fail::Args(format!("{} is a file: -o takes a folder", out_dir.display())));
    }
    let format = match m.get_one::<String>("format").map(String::as_str) {
        Some("same") | None => None,
        Some(f) => encode::find(f).map(|e| e.key()),
    };
    let plan = plan(m, true)?;
    let inputs = batch::list_inputs(&paths);
    if inputs.is_empty() {
        return Err(Fail::Args("no sound or video files found".into()));
    }
    let n = inputs.len();
    let ffmpeg = find_ffmpeg();
    let missing = ffmpeg.is_none();
    let states = Arc::new(Mutex::new(vec![FileState::Waiting; n]));
    let job = Batch { inputs: inputs.clone(), out_dir, format, plan, ffmpeg };
    let st = states.clone();
    let task = Task::spawn("Batch", move |ctl| job.run(&st, ctl));
    let tty = std::io::stderr().is_terminal();
    let mut told = vec![false; n];
    let (mut done, mut failures) = (0, 0);
    loop {
        let end = task.try_result();
        let now = states.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for (i, s) in now.iter().enumerate() {
            let name = inputs[i].file_name().map_or_else(|| inputs[i].display().to_string(), |f| f.to_string_lossy().into_owned());
            // No ANSI codes: older consoles print them. Spaces wipe the progress line.
            let clear = if tty { format!("\r{:79}\r", "") } else { String::new() };
            match s {
                _ if told[i] => continue,
                FileState::Done(o) => {
                    eprintln!("{clear}[{}/{n}] {name}: done", i + 1);
                    println!("{}", o.display());
                    done += 1;
                }
                FileState::Failed(e) => {
                    let hint = if missing && decode::wants_ffmpeg(&inputs[i]) { FFMPEG_HINT } else { "" };
                    let why = format!("{e}{hint}");
                    eprintln!("{clear}[{}/{n}] {name}: error: {why}", i + 1);
                    failures += 1;
                }
                FileState::Skipped => eprintln!("{clear}[{}/{n}] {name}: skipped", i + 1),
                FileState::Running if tty => {
                    eprint!("\r[{}/{n}] {name}... {:>3}%", i + 1, (task.progress() * 100.0) as u32);
                    continue;
                }
                _ => continue,
            }
            told[i] = true;
        }
        if let Some(r) = end {
            r?;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    eprintln!("{done} done, {failures} failed");
    if failures > 0 {
        return Err(Fail::Processing(format!("{failures} of {n} files failed")));
    }
    Ok(())
}

fn import(m: &ArgMatches) -> Result<(), Fail> {
    let what = m.get_one::<String>("source").unwrap().trim().to_string();
    let out = m.get_one::<PathBuf>("output").unwrap().clone();
    check_format(&out)?;
    check_exists(&out, m.get_flag("overwrite"))?;
    let plan = plan(m, false)?;
    let field = |id: &str| m.get_one::<String>(id).cloned().unwrap_or_default();
    let (from, to) = (field("from"), field("to"));
    // Checked now (bad arguments), and against the length once it is known.
    link::parse_part(&from, &to, None).map_err(|e| Fail::Args(e.into()))?;
    let setting = Settings::load().ffmpeg_path;
    if m.get_flag("download-tools") {
        let missing = tools::missing(setting.as_deref());
        if !missing.is_empty() {
            run_task("Downloading tools", move |ctl| tools::download(&missing, ctl))?;
        }
    }
    let p = if link::is_url(&what) {
        let (ytdlp, ffmpeg) = match link::tools_for_links(setting.as_deref()) {
            Ok(t) => t,
            Err(missing) => return Err(Fail::Processing(format!("{}: add --download-tools", link::need_tools::<()>(&missing).unwrap_err()))),
        };
        let part = link::parse_part(&from, &to, None).map_err(|e| Fail::Args(e.into()))?;
        let speed = std::sync::atomic::AtomicU64::new(0);
        let (_, src) = run_task("Downloading", move |ctl| {
            link::fetch(&what, part, &ytdlp, &ffmpeg, &speed, ctl, |i| eprintln!("{} ({})", i.title, i.duration.map_or("length unknown".into(), link::fmt_secs)))
        })?;
        Project::from_source(Arc::new(src))
    } else {
        let input = PathBuf::from(&what);
        if same_file(&out, &input) {
            return Err(Fail::Args("the output would overwrite the input file".into()));
        }
        let p = Project::from_source(Arc::new(decode_file(input)?));
        let (rate, len) = (p.sample_rate as f64, p.len());
        match link::parse_part(&from, &to, Some(len as f64 / rate)).map_err(|e| Fail::Args(e.into()))? {
            Some((a, b)) => edit::trim(&p, 0, (a * rate).round() as u64..b.map_or(len, |b| ((b * rate).round() as u64).min(len))).project,
            None => p,
        }
    };
    finish(p, plan, out)
}

/// `mix`: one track per file at its start and volume; the sum is exported (the encoder clamps).
fn mix(m: &ArgMatches) -> Result<(), Fail> {
    let files: Vec<PathBuf> = m.get_many::<PathBuf>("files").unwrap().cloned().collect();
    let out = m.get_one::<PathBuf>("output").unwrap().clone();
    let per_file = |id: &str| -> Result<Vec<f64>, Fail> {
        let Some(v) = m.get_many::<f64>(id) else { return Ok(vec![0.0; files.len()]) };
        let v: Vec<f64> = v.copied().collect();
        if v.len() != files.len() {
            return Err(Fail::Args(format!("--{id} needs one value per file ({} files, {} values)", files.len(), v.len())));
        }
        Ok(v)
    };
    let (vols, offsets) = (per_file("vol")?, per_file("offset")?);
    if let Some(v) = vols.iter().find(|v| !(MIN_DB as f64..=MAX_DB as f64).contains(*v)) {
        return Err(Fail::Args(format!("--vol {v}: use {MIN_DB}..{MAX_DB} dB")));
    }
    // 24 h at most: a typo in ms would write days of silence until the disk is full.
    if offsets.iter().any(|s| !(s.is_finite() && (0.0..=86_400.0).contains(s))) {
        return Err(Fail::Args("--offset must be seconds from 0 to 86400".into()));
    }
    check_format(&out)?;
    if files.iter().any(|f| same_file(&out, f)) {
        return Err(Fail::Args("the output would overwrite an input file".into()));
    }
    check_exists(&out, m.get_flag("overwrite"))?;
    let enc = encode::for_path(&out).unwrap();
    let ffmpeg = find_ffmpeg();
    let missing = ffmpeg.is_none();
    let o = out.clone();
    run_task("Mixing", move |ctl| {
        let n = files.len();
        let mut p = Project { tracks: Vec::new(), ..Project::default() };
        for (i, f) in files.iter().enumerate() {
            ctl.set_part(i, n + 1);
            let src = decode::open(f, ffmpeg.as_deref(), ctl)?;
            let name = f.file_stem().map_or_else(|| src.info.name.clone(), |s| s.to_string_lossy().into_owned());
            // The start in frames of the project so far; a later file with a higher rate rescales it.
            let rate = if p.sample_rate == 0 { src.rate } else { p.sample_rate };
            p = edit::insert_as_track(&p, (offsets[i] * rate as f64).round() as u64, &edit::Clip::from_source(Arc::new(src)), &name, ctl)?.project;
            p.tracks[i].volume_db = vols[i] as f32;
        }
        ctl.set_part(n, n + 1);
        export::check_target(&p.sources(), &o)?;
        encode::export(&p, 0..p.len(), enc, &export::encode_opts(&p), &o, ctl)
    })
    .map_err(|e| failed(e, missing))?;
    println!("{}", out.display());
    Ok(())
}

/// Dev only: one WAV per factory preset (an arpeggio, then a held chord, 2 octaves down for Bass) in
/// `out`, from freshly written factory files, so a preset can be checked by numbers (`info --json`) and by ear.
#[cfg(feature = "dev")]
fn dev_presets(out: PathBuf) -> Result<(), Fail> {
    use crate::core::instrument::{preset, render, Note};
    const RATE: u32 = 48_000;
    let io = |e: std::io::Error| Fail::Processing(format!("{}: {e}", out.display()));
    std::fs::create_dir_all(&out).map_err(io)?;
    let base = out.join("sounds");
    let _ = std::fs::remove_dir_all(&base);
    preset::ensure_factory(&base);
    let lib = preset::scan(&base);
    // A recorded instrument is waited for when the bank is on disk (MICUS_BANK, else the installed one): say when it is not.
    let bank = crate::core::instrument::bank::Bank::global();
    if !bank.exists() {
        eprintln!("no instruments file at {}: the recorded presets are rendered with the oscillator", bank.path().display());
    }
    for p in lib.presets.iter().filter(|p| !p.mine) {
        let low = if p.group == "Bass" { -24 } else { 0 };
        let note = |t: f64, secs: f64, key: i32| Note { start: (t * RATE as f64) as u64, len: (secs * RATE as f64) as u64, key: (key + low) as u8, velocity: 100, bend: Default::default() };
        // A drum kit plays its drums (kick, snare, hat, snare, then a crash), the others a phrase and a chord.
        let mut notes: Vec<Note> = if p.sound.instrument() == crate::core::instrument::gm::KIT {
            [36, 38, 42, 38].iter().enumerate().map(|(i, k)| note(i as f64 * 0.45, 0.4, *k)).chain([note(2.0, 1.5, 49), note(2.0, 1.5, 36)]).collect()
        } else {
            [60, 64, 67, 72].iter().enumerate().map(|(i, k)| note(i as f64 * 0.45, 0.4, *k)).collect()
        };
        if p.sound.instrument() != crate::core::instrument::gm::KIT {
            notes.extend([60, 64, 67].map(|k| note(2.0, 2.2, k)));
        }
        let [l, r] = render::notes(&p.sound, &notes, RATE, RATE as u64 * 3 / 2);
        let rms = (l.iter().map(|v| v * v).sum::<f32>() / l.len().max(1) as f32).sqrt();
        let peak = l.iter().chain(&r).fold(0.0f32, |m, v| m.max(v.abs()));
        let path = out.join(format!("{}.wav", p.name));
        let mut w = hound::WavWriter::create(&path, hound::WavSpec { channels: 2, sample_rate: RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }).map_err(|e| Fail::Processing(e.to_string()))?;
        for (a, b) in l.iter().zip(&r) {
            for v in [a, b] {
                w.write_sample((v * 32767.0).round() as i16).map_err(|e| Fail::Processing(e.to_string()))?;
            }
        }
        w.finalize().map_err(|e| Fail::Processing(e.to_string()))?;
        println!("{}  rms {rms:.3}  peak {peak:.2}", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn json_escaping() {
        assert_eq!(super::json_str("a\"b\\c\né"), "\"a\\\"b\\\\c\\u000aé\"");
    }

    #[test]
    fn cli_definition_is_valid() {
        super::command().debug_assert();
    }
}

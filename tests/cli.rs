//! Runs the real `micus` binary: exit codes, output naming, paths with spaces and accents.

use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// Points the app's data folders at a temp folder, so a test run never writes NALO's real ones.
fn sandboxed(mut c: Command) -> Command {
    let d = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("micus-test-appdata");
    c.env("APPDATA", &d).env("LOCALAPPDATA", &d);
    c
}

fn micus(args: &[&std::ffi::OsStr]) -> Output {
    sandboxed(Command::new(env!("CARGO_BIN_EXE_micus"))).args(args).output().unwrap()
}

fn run(args: &[&str]) -> Output {
    let a: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsStr::new).collect();
    micus(&a)
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// A temp folder with a space and an accent, holding a 2 s 44.1 kHz stereo sine at -6 dB.
fn setup(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("micus-cli dossier é {name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("son à tester.wav");
    let spec = hound::WavSpec { channels: 2, sample_rate: 44_100, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(&input, spec).unwrap();
    for i in 0..88_200 {
        let v = ((i as f32 * 440.0 * std::f32::consts::TAU / 44_100.0).sin() * 0.5 * 32767.0) as i16;
        w.write_sample(v).unwrap();
        w.write_sample(v / 2).unwrap();
    }
    w.finalize().unwrap();
    (dir, input)
}

fn json_num(json: &str, key: &str) -> f64 {
    let start = json.find(&format!("\"{key}\":")).unwrap() + key.len() + 3;
    json[start..].split([',', '}']).next().unwrap().parse().unwrap()
}

fn info_json(path: &Path) -> String {
    let o = micus(&[std::ffi::OsStr::new("info"), path.as_os_str(), std::ffi::OsStr::new("--json")]);
    assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
    stdout(&o)
}

#[test]
fn help_version_and_bad_args() {
    let v = run(&["--version"]);
    assert_eq!(v.status.code(), Some(0));
    assert!(stdout(&v).contains(env!("CARGO_PKG_VERSION")));
    let h = run(&["process", "--help"]);
    assert_eq!(h.status.code(), Some(0));
    assert!(stdout(&h).contains("--normalize"));
    assert_eq!(run(&["info"]).status.code(), Some(2));
    assert_eq!(run(&["info", "x.wav", "--bogus"]).status.code(), Some(2));
    assert_eq!(run(&["info", "does-not-exist.wav"]).status.code(), Some(1));
    // Not a subcommand: the GUI path (only a dev build exits on a bad dev flag before opening a window).
    #[cfg(feature = "dev")]
    assert_eq!(run(&["--dev-perf"]).status.code(), Some(2));
    // The console build runs the same CLI.
    let c = sandboxed(Command::new(env!("CARGO_BIN_EXE_micus-cli"))).args(["info", "does-not-exist.wav"]).output().unwrap();
    assert_eq!(c.status.code(), Some(1));
    let c = sandboxed(Command::new(env!("CARGO_BIN_EXE_micus-cli"))).arg("--version").output().unwrap();
    assert!(stdout(&c).contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn info_reports_levels() {
    let (dir, input) = setup("info");
    let j = info_json(&input);
    assert_eq!(json_num(&j, "sample_rate"), 44_100.0);
    assert_eq!(json_num(&j, "channels"), 2.0);
    assert!((json_num(&j, "duration") - 2.0).abs() < 1e-6);
    assert!((json_num(&j, "peak_db") + 6.02).abs() < 0.05);
    assert!((json_num(&j, "rms_db") + 11.07).abs() < 0.05, "{j}"); // L -9.03 dB, R -15.05 dB → mean power -11.07 dB
    assert_eq!(json_num(&j, "clipped_samples"), 0.0);
    assert!(j.contains("dossier é"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn process_default_name_overwrite_and_steps() {
    let (dir, input) = setup("process");
    let inp = input.to_str().unwrap();
    let o = run(&["process", inp, "--normalize"]);
    assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
    let expected = dir.join("son à tester_edit.wav");
    assert_eq!(stdout(&o).trim(), expected.to_str().unwrap());
    assert!((json_num(&info_json(&expected), "peak_db") + 1.0).abs() < 0.01, "default -1 dB");
    // Existing output: refused, then replaced with --overwrite.
    assert_eq!(run(&["process", inp]).status.code(), Some(2));
    assert_eq!(run(&["process", inp, "--overwrite"]).status.code(), Some(0));
    // Trims run first, effects after, format from -o.
    let out = dir.join("résultat final.flac");
    let o = run(&["process", inp, "-o", out.to_str().unwrap(), "--trim-start", "0.5", "--trim-end", "0.25", "--normalize", "-3"]);
    assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
    let j = info_json(&out);
    assert!((json_num(&j, "duration") - 1.25).abs() < 1e-4, "{j}");
    assert!((json_num(&j, "peak_db") + 3.0).abs() < 0.01, "{j}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn process_errors() {
    let (dir, input) = setup("errors");
    let inp = input.to_str().unwrap();
    let out = dir.join("x.wav");
    let o = out.to_str().unwrap();
    assert_eq!(run(&["process", inp, "-o", "out.xyz"]).status.code(), Some(2));
    assert_eq!(run(&["process", inp, "-o", o, "--normalize", "5"]).status.code(), Some(2));
    assert_eq!(run(&["process", inp, "-o", o, "--trim-start", "-1"]).status.code(), Some(2));
    assert_eq!(run(&["process", inp, "-o", inp, "--overwrite"]).status.code(), Some(2));
    assert_eq!(run(&["process", inp, "-o", o, "--trim-start", "1.5", "--trim-end", "1"]).status.code(), Some(1));
    assert_eq!(run(&["process", inp, "-o", o, "--trim-start", "1e300", "--trim-end", "0.00002"]).status.code(), Some(1));
    assert!(!out.exists());
    std::fs::write(dir.join("broken.mp3"), b"nope").unwrap();
    let b = dir.join("broken.mp3");
    assert_eq!(run(&["process", b.to_str().unwrap(), "-o", o]).status.code(), Some(1));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn info_json_shape() {
    let (dir, input) = setup("shape");
    let j = info_json(&input);
    let keys = ["file", "codec", "duration", "frames", "sample_rate", "channels", "peak_db", "rms_db", "clipped_samples"];
    let at: Vec<usize> = keys.iter().map(|k| j.find(&format!("\"{k}\":")).unwrap_or_else(|| panic!("{k} missing in {j}"))).collect();
    assert!(at.windows(2).all(|w| w[0] < w[1]), "{j}");
    assert!(j.trim().starts_with('{') && j.trim().ends_with('}') && j.trim().lines().count() == 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn steps_run_in_list_order_whatever_the_flag_order() {
    let (dir, input) = setup("order");
    let inp = input.to_str().unwrap();
    // List order: Volume, then Normalize. Obeying the flag order would end at -7 dB.
    for (i, flags) in [["--amplify", "-6", "--normalize", "-1"], ["--normalize", "-1", "--amplify", "-6"]].iter().enumerate() {
        let out = dir.join(format!("order {i}.wav"));
        let mut args = vec!["process", inp, "-o", out.to_str().unwrap()];
        args.extend(flags);
        let o = run(&args);
        assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
        assert!((json_num(&info_json(&out), "peak_db") + 1.0).abs() < 0.01, "{flags:?}");
    }
    // Clean-up steps: a value flag of Cut silences needs --cut-silences; out-of-range values are bad arguments.
    let o = dir.join("x.wav");
    let o = o.to_str().unwrap();
    assert_eq!(run(&["process", inp, "-o", o, "--threshold", "-40"]).status.code(), Some(2));
    assert_eq!(run(&["process", inp, "-o", o, "--cut-silences", "--threshold", "-10"]).status.code(), Some(2));
    assert_eq!(run(&["process", inp, "-o", o, "--repair-clicks", "150"]).status.code(), Some(2));
    let ok = run(&["process", inp, "-o", o, "--mono", "--denoise", "--repair-clicks", "--cut-silences", "--threshold", "-45", "--min-len", "0.5", "--keep-pause", "0.2", "--pitch", "2", "--normalize", "-1"]);
    assert_eq!(ok.status.code(), Some(0), "{}", String::from_utf8_lossy(&ok.stderr));
    assert_eq!(json_num(&info_json(Path::new(o)), "channels"), 1.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn batch_names_never_overwrite_and_go_on_after_a_broken_file() {
    let (dir, input) = setup("batch");
    let original = std::fs::read(&input).unwrap();
    std::fs::write(dir.join("cassé.mp3"), b"not a sound").unwrap();
    std::fs::copy(&input, dir.join("autre.wav")).unwrap();
    let d = dir.to_str().unwrap();
    let out = dir.join("sortie ogg");
    // A broken file: the others are still written, exit 1, one output path per line.
    let o = run(&["batch", d, "-o", out.to_str().unwrap(), "--format", "ogg", "--normalize", "-2"]);
    assert_eq!(o.status.code(), Some(1), "{}", String::from_utf8_lossy(&o.stderr));
    let lines: Vec<String> = stdout(&o).lines().map(String::from).collect();
    assert_eq!(lines, [out.join("autre.ogg"), out.join("son à tester.ogg")].map(|p| p.to_str().unwrap().to_string()));
    assert!(String::from_utf8_lossy(&o.stderr).contains("cassé.mp3: error"));
    assert!((json_num(&info_json(&out.join("autre.ogg")), "peak_db") + 2.0).abs() < 0.3);
    // Again into the same folder: _1, nothing replaced.
    let o = run(&["batch", input.to_str().unwrap(), "-o", out.to_str().unwrap(), "--format", "ogg"]);
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(stdout(&o).trim(), out.join("son à tester_1.ogg").to_str().unwrap());
    // Same folder and format as the input ("same"): the input is never overwritten.
    let o = run(&["batch", input.to_str().unwrap(), "-o", d, "--mono"]);
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(stdout(&o).trim(), dir.join("son à tester_1.wav").to_str().unwrap());
    assert_eq!(std::fs::read(&input).unwrap(), original);
    // Bad arguments: a missing input, -o naming a file, nothing to process.
    assert_eq!(run(&["batch", "nope.wav", "-o", d]).status.code(), Some(2));
    assert_eq!(run(&["batch", d, "-o", input.to_str().unwrap()]).status.code(), Some(2));
    std::fs::create_dir(out.join("vide")).unwrap();
    assert_eq!(run(&["batch", out.join("vide").to_str().unwrap(), "-o", d]).status.code(), Some(2));
    assert_eq!(run(&["batch", d, "-o", d, "--format", "aiff"]).status.code(), Some(2));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mix_sums_tracks_at_their_start_and_volume() {
    let (dir, input) = setup("mix");
    let inp = input.to_str().unwrap();
    let out = dir.join("mélange.wav");
    let o = out.to_str().unwrap();
    // The 440 Hz sine 1 s later is in phase: where both play the sum is 2 × 0.5 × -6 dB = -6 dB.
    let r = run(&["mix", inp, inp, "-o", o, "--vol", "-6.0206,-6.0206", "--offset", "0,1"]);
    assert_eq!(r.status.code(), Some(0), "{}", String::from_utf8_lossy(&r.stderr));
    assert_eq!(stdout(&r).trim(), o);
    let j = info_json(&out);
    assert!((json_num(&j, "duration") - 3.0).abs() < 1e-3, "{j}");
    assert!((json_num(&j, "peak_db") + 6.02).abs() < 0.05, "{j}");
    // Default 0 dB: the two add up to full scale (a louder sum is clamped by the encoder).
    let r = run(&["mix", inp, inp, "-o", o, "--overwrite"]);
    assert_eq!(r.status.code(), Some(0), "{}", String::from_utf8_lossy(&r.stderr));
    assert!(json_num(&info_json(&out), "peak_db") > -0.1);
    // Bad arguments: exit 2, nothing written.
    let x = dir.join("x.wav");
    let x = x.to_str().unwrap();
    for args in [
        vec!["mix", inp, inp, "-o", x, "--vol", "-3"],
        vec!["mix", inp, "-o", x, "--vol", "20"],
        vec!["mix", inp, "-o", x, "--offset", "-1"],
        vec!["mix", inp, "-o", x, "--offset", "600000"],
        vec!["mix", inp, "-o", x, "--offset", "a"],
        vec!["mix", inp, "-o", "x.xyz"],
        vec!["mix", inp, "-o", inp, "--overwrite"],
        vec!["mix", inp, "-o", o],
        vec!["mix", "-o", x],
    ] {
        assert_eq!(run(&args).status.code(), Some(2), "{args:?}");
    }
    assert!(!Path::new(x).exists());
    // A file that cannot be read: a processing error.
    std::fs::write(dir.join("broken.mp3"), b"nope").unwrap();
    assert_eq!(run(&["mix", inp, dir.join("broken.mp3").to_str().unwrap(), "-o", x]).status.code(), Some(1));
    assert!(!Path::new(x).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

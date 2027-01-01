include!("outils/own_version.rs");

/// A number for the code that renders a take or its effects: another one when any of it changes, so nobody has to remember to raise it
/// (see `core::kept`). Left out: the tests, and what only makes the notes.
fn engine() -> String {
    let (mut files, mut hash) = (vec!["src/core/detect.rs".to_string(), "src/core/decode.rs".into(), "src/core/resample.rs".into(), "Cargo.toml".into(), "Cargo.lock".into()], 0xcbf2_9ce4_8422_2325u64);
    for dir in ["src/core/instrument", "src/core/effects"] {
        println!("cargo:rerun-if-changed={dir}");
        let names = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap());
        files.extend(names.filter(|n| n.ends_with(".rs") && !n.ends_with("_tests.rs") && !["pad.rs", "mouse.rs", "take.rs", "preset.rs"].contains(&&n[..])).map(|n| format!("{dir}/{n}")));
    }
    files.sort();
    println!("cargo:rustc-env=MICUS_ENGINE_FILES={}", files.join(";"));
    for f in files {
        println!("cargo:rerun-if-changed={f}");
        let text = std::fs::read_to_string(&f).unwrap();
        // Of Cargo.toml only what the program is built with: its version changes every time.
        let text = match &f[..] {
            "Cargo.toml" => text[text.find("[dependencies]").unwrap()..].to_string(),
            "Cargo.lock" => without_own_version(&text),
            _ => text,
        };
        text.bytes().filter(|b| *b != b'\r').for_each(|b| hash = (hash ^ b as u64).wrapping_mul(0x0100_0000_01b3));
    }
    format!("{hash:016x}")
}

fn main() {
    println!("cargo:rerun-if-changed=outils/own_version.rs");
    println!("cargo:rerun-if-changed=micus.rc");
    println!("cargo:rerun-if-changed=assets/micus.ico");
    println!("cargo:rustc-env=MICUS_ENGINE={}", engine());
    // No-op off Windows. Uses rc.exe from the Windows SDK (MSVC toolchain).
    embed_resource::compile("micus.rc", embed_resource::NONE).manifest_optional().unwrap();
}

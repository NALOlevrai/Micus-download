// Shared by build.rs and its test (core::kept).

/// Cargo.lock without Micus' own version, which changes at every release.
fn without_own_version(lock: &str) -> String {
    lock.replace('\r', "").split("\n\n").map(|p| if p.contains("name = \"micus\"\n") { p.lines().filter(|l| !l.starts_with("version = ")).collect::<Vec<_>>().join("\n") } else { p.to_string() }).collect::<Vec<_>>().join("\n\n")
}

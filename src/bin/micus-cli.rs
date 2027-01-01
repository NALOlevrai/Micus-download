//! Console build of the CLI (same code as `micus.exe <subcommand>`). PowerShell and cmd do not
//! wait for GUI-subsystem programs nor read their exit code, so scripts there use this one.

fn main() {
    micus::core::log::init(&micus::core::sys::app_dir());
    std::process::exit(micus::cli::run(std::env::args_os().collect()));
}

// Release builds are GUI-subsystem (no console window); the CLI attaches to the caller's console.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    micus::console::attach();
    micus::core::log::init(&micus::core::sys::app_dir());
    if micus::cli::is_cli(&args) {
        std::process::exit(micus::cli::run(args));
    }
    std::process::exit(micus::gui::run(&args[1..]));
}

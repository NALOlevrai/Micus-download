//! Console for the CLI from a GUI-subsystem exe (release builds have no console of their own).
//! Inherited handles (pipes, files, Git Bash) are used as they are; missing ones are attached to
//! the parent console, if there is one.

#[cfg(windows)]
pub fn attach() {
    use windows_sys::Win32::{
        Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE},
        Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
        System::Console::{AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
    };
    let ids = [(STD_OUTPUT_HANDLE, "CONOUT$"), (STD_ERROR_HANDLE, "CONOUT$"), (STD_INPUT_HANDLE, "CONIN$")];
    unsafe {
        let missing = |id| {
            let h = GetStdHandle(id);
            h.is_null() || h == INVALID_HANDLE_VALUE
        };
        if !ids.iter().any(|&(id, _)| missing(id)) || AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return;
        }
        for (id, name) in ids {
            if missing(id) {
                let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
                let h = CreateFileW(wide.as_ptr(), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut());
                if h != INVALID_HANDLE_VALUE {
                    SetStdHandle(id, h);
                }
            }
        }
    }
}

#[cfg(not(windows))]
pub fn attach() {}

//! The threads that talk to cpal. WASAPI needs COM in MTA mode, but drag and drop (OLE) makes
//! the GUI thread STA, and the thread mode can't change afterwards: building a stream there fails
//! with RPC_E_CHANGED_MODE ("Failed to get audio client"). Every device query and every stream
//! build runs on the `audio` thread instead (MTA); the callbacks run on cpal's own threads and the GUI
//! keeps the `Stream` handles to play, pause and drop them (those only send a command to the stream's thread).
//! A device that arrives while Micus runs can make the first activation want the other mode
//! (the same error, on the MTA thread): `run_retry` then tries once more on the `audio-sta` thread,
//! which is cpal's own default mode.

use std::sync::{mpsc, OnceLock};

type Job = Box<dyn FnOnce() + Send>;

/// The text of RPC_E_CHANGED_MODE (0x80010106) in a cpal error ("os error -2147417850").
const CHANGED_MODE: &str = "-2147417850";

/// Runs `f` on the audio thread and waits for its result. `f` must not call `run` itself.
/// A panic inside `f` (cpal on an odd device) comes back as an error and the thread lives on.
pub fn run<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    static JOBS: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    run_on(&JOBS, "audio", false, f)
}

/// `f` on the audio thread, and once more on the STA one if it fails with RPC_E_CHANGED_MODE.
/// `f` must not call `run` itself.
pub fn run_retry<T: Send + 'static>(mut f: impl FnMut() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    static JOBS: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    let (first, f) = run(move || (f(), f))?;
    match first {
        Err(e) if e.contains(CHANGED_MODE) => run_on(&JOBS, "audio-sta", true, f)?,
        done => done,
    }
}

fn run_on<T: Send + 'static>(jobs: &'static OnceLock<mpsc::Sender<Job>>, name: &'static str, sta: bool, f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    let jobs = jobs.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                #[cfg(windows)]
                // SAFETY: first call on a thread nobody else has initialised; the mode stays for its life.
                unsafe {
                    use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED};
                    CoInitializeEx(std::ptr::null(), if sta { COINIT_APARTMENTTHREADED } else { COINIT_MULTITHREADED } as u32);
                }
                #[cfg(not(windows))]
                let _ = sta;
                rx.iter().for_each(|job| job());
            })
            .expect("can't start the audio thread");
        tx
    });
    let (tx, rx) = mpsc::sync_channel(1);
    let failed = || "Audio device error".to_string();
    let job = move || drop(tx.send(std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|_| failed())));
    jobs.send(Box::new(job)).map_err(|_| failed())?;
    rx.recv().map_err(|_| failed())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_off_the_calling_thread() {
        let me = std::thread::current().id();
        assert_ne!(run(|| std::thread::current().id()), Ok(me));
        assert_eq!(run(|| 7), Ok(7));
    }

    #[test]
    fn a_panicking_job_does_not_kill_the_thread() {
        assert_eq!(run(|| -> u8 { panic!("odd device") }), Err("Audio device error".to_string()));
        assert_eq!(run(|| 7), Ok(7));
    }

    /// A device that wants the other COM mode (RPC_E_CHANGED_MODE on the MTA thread) opens on the STA thread.
    #[test]
    fn retries_on_the_sta_thread_only_for_a_changed_mode() {
        let name = || std::thread::current().name().unwrap_or("").to_string();
        let wants_sta = move || if name() == "audio-sta" { Ok(name()) } else { Err(format!("Failed to get audio client: (os error {CHANGED_MODE})")) };
        assert_eq!(run_retry(wants_sta), Ok("audio-sta".to_string()));
        assert_eq!(run_retry(|| Ok(std::thread::current().name().unwrap_or("").to_string())), Ok("audio".to_string()));
        assert_eq!(run_retry(|| -> Result<(), _> { Err("no microphone".to_string()) }), Err("no microphone".to_string()));
    }

    /// The STA thread really is STA (asking for MTA there is RPC_E_CHANGED_MODE) and the audio thread MTA.
    #[cfg(windows)]
    #[test]
    fn the_two_threads_have_their_modes() {
        use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        const CHANGED: i32 = 0x8001_0106u32 as i32;
        let wants_mta = || Ok(unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) });
        assert_ne!(run(wants_mta).unwrap().unwrap(), CHANGED);
        let on_sta = move || if std::thread::current().name() == Some("audio-sta") { wants_mta() } else { Err(CHANGED_MODE.to_string()) };
        assert_eq!(run_retry(on_sta).unwrap(), CHANGED);
    }
}

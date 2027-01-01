//! Audio core: model, edits, undo, render, effects, codecs, settings. No UI or audio-device code.
//! Time is always a `u64` sample (frame) position at the project rate; seconds only for display and CLI input.

pub mod steps;
pub mod decode;
pub mod detect;
pub mod edit;
pub mod editor;
pub mod effects;
pub mod encode;
pub mod freesound;
pub mod export;
pub mod history;
pub mod instrument;
pub mod kept;
pub mod link;
pub mod log;
pub mod model;
pub mod pack;
pub mod peaks;
pub mod record;
pub mod render;
pub mod resample;
pub mod search;
pub mod session;
pub mod settings;
pub mod songs;
pub mod sys;
pub mod task;
pub mod tools;

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    Cancelled,
    /// A background task is running: the project cannot be edited until it ends.
    Locked,
    Msg(String),
    /// The disk refused (a file held by another program), or the data is from a newer Micus: what is there is fine, later it may open.
    Unavailable(String),
    /// symphonia cannot read this file: ffmpeg may (see `decode::open`).
    Unsupported(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Cancelled => f.write_str("Cancelled"),
            Error::Locked => f.write_str("Busy: wait for the current task to finish"),
            Error::Msg(m) | Error::Unavailable(m) | Error::Unsupported(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Unavailable(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub fn err<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error::Msg(msg.into()))
}

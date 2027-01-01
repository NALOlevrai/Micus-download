//! Micus: a simple, portable single-track audio editor.
//! `core` holds everything without UI or audio-device code; the GUI and the CLI both call it.

pub mod cli;
pub mod console;
pub mod core;
pub mod gui;

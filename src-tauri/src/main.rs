#![cfg_attr(
    any(not(debug_assertions), feature = "custom-protocol"),
    windows_subsystem = "windows"
)]

//! Clickiee: a desktop assistant that works on top of any app.
//!
//! - [`platform`]: everything OS-specific, behind neutral types and traits.
//! - [`interaction`]: global gestures and the interaction state machine.
//! - [`analysis`]: the action registry and the pipeline that runs actions.
//! - [`services`]: local models, tool servers, calendar, privacy, settings.
//! - [`walkthrough`]: the pure state machine, geometry and matching behind
//!   on-screen walkthroughs.
//! - [`voice`]: the pure state machine and speech text behind voice questions.
//! - [`app`]: startup, windows ("surfaces"), hotkeys, tray and commands.

mod analysis;
mod app;
mod interaction;
mod platform;
mod services;
mod walkthrough;
// The actor that drives it arrives with the voice wiring (docs/plans/voice-control.md, phase 5).
#[allow(dead_code)]
mod voice;

fn main() {
    // The cursor-restore watchdog runs as a child copy of this executable.
    if let Some(code) = platform::win::cursor_theme::helper() {
        std::process::exit(code);
    }
    app::run();
}

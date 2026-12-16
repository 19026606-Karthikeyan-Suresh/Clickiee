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
mod browser;
mod interaction;
mod platform;
mod services;
mod walkthrough;
mod voice;

fn main() {
    if std::env::args().nth(1).as_deref() == Some(browser::EXTENSION_ORIGIN) {
        browser::serve();
        return;
    }
    // The cursor-restore watchdog runs as a child copy of this executable.
    if let Some(code) = platform::win::cursor_theme::helper() {
        std::process::exit(code);
    }
    app::run();
}

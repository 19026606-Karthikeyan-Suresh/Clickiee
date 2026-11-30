#![cfg_attr(
    any(not(debug_assertions), feature = "custom-protocol"),
    windows_subsystem = "windows"
)]

mod ai;
mod booking;
mod calendar;
mod capture;
mod cursor;
mod cursor_theme;
mod cursor_uia;
mod desktop;
mod mcp;
mod privacy;
mod settings;

fn main() {
    if let Some(code) = cursor_theme::helper() {
        std::process::exit(code);
    }
    desktop::run();
}

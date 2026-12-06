//! Tauri commands, grouped by the surface that uses them. Every command
//! checks the calling window's label before doing anything.

pub mod session;
pub mod settings;
pub mod surface;
pub mod voice;
pub mod walk;

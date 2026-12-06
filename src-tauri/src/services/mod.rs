//! Platform-independent services: local models (Ollama), MCP tool servers,
//! the Scheduley calendar client and booking flow, secret scrubbing, settings,
//! verification of local updates, and the local Whisper speech model.

pub mod ai;
pub mod booking;
pub mod calendar;
pub mod deadline;
pub mod mcp;
pub mod page;
pub mod practice;
pub mod privacy;
pub mod settings;
pub mod schedule;
pub mod signals;
// Used by the voice actor (docs/plans/voice-control.md, phase 5).
#[allow(dead_code)]
pub mod stt;
pub mod updates;
// Used by the voice actor (docs/plans/voice-control.md, phase 5).
#[allow(dead_code)]
pub mod voice_model;

pub mod tasks;

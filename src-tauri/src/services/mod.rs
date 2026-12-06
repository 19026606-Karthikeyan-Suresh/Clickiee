//! Platform-independent services: local models (Ollama), MCP tool servers,
//! the Scheduley calendar client and booking flow, secret scrubbing, settings
//! and verification of local updates.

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
pub mod updates;

pub mod tasks;

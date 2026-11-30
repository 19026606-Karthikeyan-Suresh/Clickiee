//! Platform-independent services: local models (Ollama), MCP tool servers,
//! the Scheduley calendar client and booking flow, secret scrubbing, and settings.

pub mod ai;
pub mod booking;
pub mod calendar;
pub mod mcp;
pub mod privacy;
pub mod settings;
pub mod signals;

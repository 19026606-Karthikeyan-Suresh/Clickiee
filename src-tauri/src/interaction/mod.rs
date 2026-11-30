//! Global gestures and the interaction state machine.
//!
//! - [`state`]: the pure reducer that decides which gesture is in charge.
//! - [`gestures`]: hover-dwell and double-click recognizers.
//! - [`placement`]: where floating surfaces go relative to the pointer.
//! - [`tracker`]: the spring that lets the card follow the pointer.
//! - [`driver`]: the thread that wires OS input to all of the above.

pub mod driver;
pub mod gestures;
pub mod placement;
pub mod state;
pub mod tracker;

pub use state::{Effect, Event, Machine, Phase, Snapshot, Surface};

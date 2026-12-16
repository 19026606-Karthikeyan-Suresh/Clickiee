//! Analysis pipeline and action registry.
//!
//! Captured content arrives as scrubbed [`crate::platform::Context`] (plus an
//! optional OCR-masked image). The [`registry`] ranks plain-language
//! [`Offer`]s for it, and [`pipeline`] runs the chosen [`Action`] into an
//! [`Outcome`] the user then approves or dismisses.

pub mod actions;
pub mod pipeline;
pub mod registry;

pub use pipeline::{Job, JobHost};
pub use registry::{Action, ActionId, Offer, Payload, Registry, Style};

use crate::{
    platform::{OcrLine, accessibility::Preview},
    services::{ai::PromptQuestion, calendar, mcp, page},
    walkthrough,
};
use serde::Serialize;
use uuid::Uuid;

/// What an action produced, awaiting the user's decision.
#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Outcome {
    /// Event drafts to review before anything is written to the calendar.
    Calendar {
        drafts: Vec<calendar::Draft>,
        preferred_calendar: String,
        lines: Vec<OcrLine>,
        /// The page an assignment deadline was read from, so its name and notes can be edited.
        #[serde(skip_serializing_if = "Option::is_none")]
        page: Option<page::PageInfo>,
    },
    /// Text to copy, or to paste over the original selection when `replace`.
    Answer {
        text: String,
        replace: bool,
        original: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        style: Option<Style>,
    },
    /// Questions about a draft prompt, answered in the panel before it is
    /// rewritten. `original` is the draft.
    Questions { questions: Vec<PromptQuestion>, original: String },
    /// A structured overview of the selection. `text` is the plain-text form used for Copy.
    Summary { digest: actions::summarize::Digest, style: Style, text: String },
    /// Click-by-click steps highlighted on screen.
    Guide { steps: Vec<walkthrough::StepSummary> },
    /// Tool calls that run only after approval.
    Agent { id: Uuid, plan: mcp::Plan },
    /// A control Clickiee will press only after approval.
    Press { preview: Preview },
}

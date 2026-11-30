//! Built-in actions. Each module implements [`super::Action`].
//!
//! To add one: create a module here, implement `offer` (when to suggest it
//! and in what words) and `run` (what it produces), then register it in
//! `Registry::builtin`.

pub mod agent;
pub mod calendar;
pub mod explain;
pub mod guide;
pub mod press;
pub mod rewrite;
pub mod translate;

use super::{Job, Outcome};
use crate::services::ai;

/// Shared runner for the text actions: stream a local-model answer.
pub(super) async fn answer(job: &Job<'_>, default_prompt: &str, replace: bool) -> Result<Outcome, String> {
    let prompt = if job.request.is_empty() {
        default_prompt
    } else {
        job.request
    };
    let text = ai::answer(job.settings, job.context, prompt, |partial| {
        job.host.stream(partial)
    })
    .await?;
    Ok(Outcome::Answer { text, replace })
}

/// Has the content any readable text at all?
pub(super) fn readable(job_text: &str) -> bool {
    job_text.chars().any(char::is_alphanumeric)
}

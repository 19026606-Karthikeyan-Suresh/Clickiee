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
pub mod prompt;
pub mod rewrite;
pub mod summarize;
pub mod translate;

use super::{Job, Outcome};
use crate::services::ai;

/// Shared runner for the text actions: stream a local-model answer of at
/// most `max_tokens` (a typed question may run to 900).
pub(super) async fn answer(
    job: &Job<'_>,
    default_prompt: &str,
    replace: bool,
    max_tokens: u32,
) -> Result<Outcome, String> {
    let (prompt, max_tokens) = if job.request.is_empty() {
        (default_prompt, max_tokens)
    } else {
        (job.request, max_tokens.max(900))
    };
    let text = ai::answer(job.settings, job.context, prompt, max_tokens, |partial| {
        job.host.stream(partial)
    })
    .await?;
    Ok(Outcome::Answer {
        text,
        replace,
        original: None,
        style: None,
    })
}

/// A token budget that grows with the input, for rewrites and translations.
pub(super) fn scaled(text: &str) -> u32 {
    (text.chars().count() as u32 / 2 + 160).clamp(256, 1800)
}

/// Has the content any readable text at all?
pub(super) fn readable(job_text: &str) -> bool {
    job_text.chars().any(char::is_alphanumeric)
}

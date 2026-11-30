//! Running an action. A [`Job`] bundles everything an action may read; the
//! app supplies a [`JobHost`] for the few things that touch the desktop
//! (streaming partial answers, re-capturing for the guide, staleness checks).

use super::{ActionId, Outcome, Registry};
use crate::{
    platform::{Context, Masked, accessibility::Preview},
    services::{ai, settings::Settings},
};
use std::{future::Future, pin::Pin, sync::Arc};

pub type Recapture<'a> = Pin<Box<dyn Future<Output = Result<Arc<Masked>, String>> + Send + 'a>>;

/// Desktop-facing services an action may need while it runs.
pub trait JobHost: Send + Sync {
    /// Streams the answer so far (already scrubbed).
    fn stream(&self, text: &str);
    /// False once the session was dismissed or replaced.
    fn current(&self) -> bool;
    /// Captures and OCR-masks the original window again (for vision).
    fn recapture(&self) -> Recapture<'_>;
}

pub struct Job<'a> {
    pub host: &'a dyn JobHost,
    pub settings: &'a Settings,
    pub context: &'a Context,
    pub request: &'a str,
    pub image: Option<Arc<Masked>>,
    pub replaceable: bool,
    pub preview: Option<Preview>,
}

/// Picks the action for a typed request: the one the user chose, or the
/// model's classification of the request.
pub async fn resolve(
    chosen: Option<ActionId>,
    settings: &Settings,
    context: &Context,
    request: &str,
) -> Result<ActionId, String> {
    if let Some(action) = chosen {
        return Ok(action);
    }
    Ok(match ai::classify(settings, context, request).await? {
        ai::Intent::Calendar => ActionId::Calendar,
        ai::Intent::Guide => ActionId::Guide,
        ai::Intent::Answer => ActionId::Explain,
        ai::Intent::Agent => ActionId::Agent,
    })
}

pub async fn run(registry: &Registry, action: ActionId, job: Job<'_>) -> Result<Outcome, String> {
    registry
        .get(action)
        .ok_or("That action is not available.")?
        .run(job)
        .await
}

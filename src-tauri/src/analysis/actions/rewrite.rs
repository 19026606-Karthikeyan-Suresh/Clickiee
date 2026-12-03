//! "Make this clearer": rewrite a selection Clickiee can paste back.

use crate::analysis::Outcome;
use super::{answer, readable, scaled};
use crate::analysis::{Action, ActionId, Offer, Payload, pipeline::Job, registry::Running};

pub struct Rewrite;

impl Action for Rewrite {
    fn id(&self) -> ActionId {
        ActionId::Rewrite
    }

    fn offer(&self, payload: &Payload) -> Option<Offer> {
        (payload.replaceable && readable(&payload.context.text)).then(|| Offer {
            action: ActionId::Rewrite,
            label: "Make this clearer".into(),
            detail: "You'll see the new wording before it replaces yours.".into(),
            rank: 70,
        })
    }

    fn run<'a>(&'a self, job: Job<'a>) -> Running<'a> {
        Box::pin(async move {
            let mut outcome = answer(
                &job,
                "Rewrite the selected text so it reads clearly and naturally. Keep its meaning, tone and language. Return only the rewritten text.",
                job.replaceable,
                scaled(&job.context.text),
            )
            .await?;
            if let Outcome::Answer { original, .. } = &mut outcome {
                *original = Some(job.context.text.clone());
            }
            Ok(outcome)
        })
    }
}

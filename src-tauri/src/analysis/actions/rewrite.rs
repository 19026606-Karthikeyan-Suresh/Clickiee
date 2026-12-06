//! Preview a paraphrase of highlighted text for copying or verified replacement.

use super::{answer, readable, scaled};
use crate::analysis::Outcome;
use crate::analysis::{Action, ActionId, Offer, Payload, pipeline::Job, registry::Running};

pub struct Rewrite;

impl Action for Rewrite {
    fn id(&self) -> ActionId {
        ActionId::Rewrite
    }

    fn offer(&self, payload: &Payload) -> Option<Offer> {
        ((payload.highlight || payload.replaceable) && readable(&payload.context.text)).then(|| {
            Offer {
                action: ActionId::Rewrite,
                label: "Paraphrase".into(),
                detail: if payload.replaceable {
                    "Preview the wording, then copy it or replace the selection."
                } else {
                    "Preview and copy another way to say this."
                }
                .into(),
                rank: 70,
            }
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

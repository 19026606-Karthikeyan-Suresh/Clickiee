//! "Translate this into English": offered for text that looks non-English.

use super::{answer, scaled};
use crate::{
    analysis::{Action, ActionId, Offer, Payload, pipeline::Job, registry::Running},
    services::signals,
};

pub struct Translate;

impl Action for Translate {
    fn id(&self) -> ActionId {
        ActionId::Translate
    }

    fn offer(&self, payload: &Payload) -> Option<Offer> {
        signals::looks_foreign(&payload.context.text).then(|| Offer {
            action: ActionId::Translate,
            label: "Translate this into English".into(),
            detail: "Translated on this computer.".into(),
            rank: 60,
            style: None,
        })
    }

    fn run<'a>(&'a self, job: Job<'a>) -> Running<'a> {
        Box::pin(async move {
            answer(
                &job,
                "Translate the selected text into English. Return only the translation.",
                job.replaceable,
                scaled(&job.context.text),
            )
            .await
        })
    }
}

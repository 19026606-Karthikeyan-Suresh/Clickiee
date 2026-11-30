//! "Explain this in plain words": a short answer about any readable text.

use super::{answer, readable};
use crate::analysis::{
    Action, ActionId, Offer, Payload,
    pipeline::Job,
    registry::{Running, quote},
};

pub struct Explain;

impl Action for Explain {
    fn id(&self) -> ActionId {
        ActionId::Explain
    }

    fn offer(&self, payload: &Payload) -> Option<Offer> {
        let text = payload.context.text.trim();
        if !readable(text) {
            return None;
        }
        let label = if text.split_whitespace().count() <= 3 {
            format!("What does \u{201c}{}\u{201d} mean?", quote(text, 32))
        } else {
            "Explain this in plain words".to_owned()
        };
        Some(Offer {
            action: ActionId::Explain,
            label,
            detail: "A short explanation, written on this computer.".into(),
            rank: 40,
        })
    }

    fn run<'a>(&'a self, job: Job<'a>) -> Running<'a> {
        Box::pin(async move {
            answer(
                &job,
                "Explain the selected content in plain words, in two or three short sentences.",
                job.replaceable,
            )
            .await
        })
    }
}

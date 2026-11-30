//! "What is this here?": a short answer about any readable text, read in the
//! context of the app, page and nearby text it came from.

use super::{answer, readable};
use crate::{
    analysis::{
        Action, ActionId, Offer, Payload,
        pipeline::Job,
        registry::{Running, quote},
    },
    services::privacy,
};

const PROMPT: &str = "Work out what the selected text means in this context: use the app, page title, site and nearby text to tell which meaning applies (a game term, product, code identifier, person, place…). Answer directly in one or two sentences, then add one useful detail from the nearby text if there is one. Don't give the everyday dictionary meaning when the context points elsewhere.";

const SUMMARY: &str = "Summarize the selected text in plain words, in context: use the app, page title, site and nearby text to tell what it is about. Start with a one-sentence gist, then up to four short points covering what matters most. Explain any jargon briefly.";

/// More than this many words is a passage to summarize rather than a term.
const PASSAGE: usize = 40;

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
        let site = privacy::host(&payload.context.site);
        let words = text.split_whitespace().count();
        let label = if words > PASSAGE {
            "Summarize and explain this".to_owned()
        } else if words > 3 {
            "Explain this in plain words".to_owned()
        } else if site.is_empty() {
            format!("What is \u{201c}{}\u{201d} here?", quote(text, 32))
        } else {
            format!("What is \u{201c}{}\u{201d} on {site}?", quote(text, 32))
        };
        Some(Offer {
            action: ActionId::Explain,
            label,
            detail: "A short explanation, written on this computer.".into(),
            // Highlighting text asks about it, so explaining comes first.
            rank: if payload.highlight { 85 } else { 40 },
        })
    }

    fn run<'a>(&'a self, job: Job<'a>) -> Running<'a> {
        Box::pin(async move {
            if job.context.text.split_whitespace().count() > PASSAGE {
                let budget = (super::scaled(&job.context.text) / 2).clamp(320, 600);
                answer(&job, SUMMARY, job.replaceable, budget).await
            } else {
                answer(&job, PROMPT, job.replaceable, 320).await
            }
        })
    }
}

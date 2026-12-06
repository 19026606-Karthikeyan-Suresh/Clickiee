//! "Press 'Save' for me": the button or toggle under the pointer. Running it
//! only prepares the approval; the UI Automation worker re-verifies the exact
//! control before pressing it.

use crate::analysis::{
    Action, ActionId, Offer, Outcome, Payload,
    pipeline::Job,
    registry::{Running, quote},
};

pub struct Press;

impl Action for Press {
    fn id(&self) -> ActionId {
        ActionId::Press
    }

    fn offer(&self, payload: &Payload) -> Option<Offer> {
        let preview = payload.press?;
        let control = quote(&preview.control, 32);
        let label = match preview.state {
            Some("On") => format!("Turn off \u{201c}{control}\u{201d} for me"),
            Some("Off") => format!("Turn on \u{201c}{control}\u{201d} for me"),
            Some(_) => format!("Switch \u{201c}{control}\u{201d} for me"),
            None => format!("Press \u{201c}{control}\u{201d} for me"),
        };
        Some(Offer {
            action: ActionId::Press,
            label,
            detail: "Clickiee checks it's still the same control before pressing.".into(),
            rank: 80,
            style: None,
        })
    }

    fn run<'a>(&'a self, job: Job<'a>) -> Running<'a> {
        Box::pin(async move {
            let preview = job
                .preview
                .clone()
                .ok_or("There is no control to press here.")?;
            Ok(Outcome::Press { preview })
        })
    }
}

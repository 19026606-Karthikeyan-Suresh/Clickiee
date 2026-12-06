//! "Show me how to ...": step-by-step highlights from the vision model, using
//! only an OCR-masked screenshot of the original window.

use crate::{
    analysis::{
        Action, ActionId, Offer, Outcome, Payload,
        pipeline::Job,
        registry::{Running, quote},
    },
    services::ai,
};

pub struct Guide;

impl Action for Guide {
    fn id(&self) -> ActionId {
        ActionId::Guide
    }

    fn offer(&self, payload: &Payload) -> Option<Offer> {
        let request = payload.request.trim();
        (!request.is_empty()).then(|| Offer {
            action: ActionId::Guide,
            label: format!("Show me how to {}", quote(request, 40)),
            detail: "Highlights each step on screen. You do the clicking.".into(),
            rank: 30,
            style: None,
        })
    }

    fn run<'a>(&'a self, job: Job<'a>) -> Running<'a> {
        Box::pin(async move {
            if job.request.is_empty() {
                return Err("Describe what you want to do in the original window.".into());
            }
            let image = match job.image.clone().filter(|image| !image.png.is_empty()) {
                Some(image) => image,
                None => job.host.recapture().await?,
            };
            let steps = ai::guide(job.settings, job.context, &image, job.request).await?;
            Ok(Outcome::Guide { steps })
        })
    }
}

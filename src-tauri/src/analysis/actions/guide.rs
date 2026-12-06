//! "Show me how to ...": plans an on-screen walkthrough from one OCR-masked
//! picture of the original app and the labels of its visible controls. The panel only receives the instructions; the
//! full steps stay in Rust until the walkthrough starts.

use crate::{
    analysis::{
        Action, ActionId, Offer, Outcome, Payload,
        pipeline::Job,
        registry::{Running, quote},
    },
    services::ai,
    walkthrough::{self, StepSummary},
};
use std::time::Instant;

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
            walkthrough::start_first_step();
            // Always a fresh picture: the app may have changed since the panel opened.
            let stage = Instant::now();
            let image = job.host.recapture(false).await?;
            walkthrough::log_stage("capture_ocr", stage);
            let stage = Instant::now();
            let controls = job.host.controls().await;
            walkthrough::log_stage("controls", stage);
            if cfg!(debug_assertions) {
                eprintln!("[clickiee walk] planning with {} controls: {controls:?}", controls.len());
            }
            let stage = Instant::now();
            let steps = ai::outline(job.settings, job.context, &image, job.request, &controls).await?;
            walkthrough::log_stage("plan", stage);
            let summaries = steps.iter().map(StepSummary::from).collect();
            job.host.walkthrough(steps);
            Ok(Outcome::Guide { steps: summaries })
        })
    }
}

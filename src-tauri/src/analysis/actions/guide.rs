//! "Show me how to ...": plans an on-screen walkthrough from one OCR-masked
//! picture of the original app and the labels of its visible controls. The panel only receives the instructions; the
//! full steps stay in Rust until the walkthrough starts.

use crate::{
    analysis::{
        Action, ActionId, Offer, Outcome, Payload,
        pipeline::Job,
        registry::{Running, quote},
    },
    platform::Masked,
    services::ai,
    walkthrough::{self, StepSummary, matching::Control},
};
use std::{sync::Arc, time::Instant};

pub struct Guide;

/// What planning needs from the screen: the readable control labels and, only
/// when there are too few of them, a fresh masked picture of the app.
async fn gather(job: &Job<'_>) -> Result<(Vec<Control>, Option<Arc<Masked>>), String> {
    let stage = Instant::now();
    let controls = job.host.controls().await?;
    walkthrough::log_stage("controls", stage);
    if cfg!(debug_assertions) {
        let names: Vec<_> = controls.iter().map(|control| control.name.as_str()).collect();
        eprintln!("[clickiee walk] planning with {} controls: {names:?}", controls.len());
    }
    if controls.len() >= ai::PLAN_FROM_CONTROLS {
        return Ok((controls, None));
    }
    // Always a fresh picture: the app may have changed since the panel opened.
    let stage = Instant::now();
    let image = job.host.recapture(true).await?;
    walkthrough::log_stage("capture_ocr", stage);
    Ok((controls, Some(image)))
}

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
            let (controls, image) = gather(&job).await?;
            let stage = Instant::now();
            let steps = ai::outline(job.settings, job.context, image.as_deref(), job.request, &controls).await?;
            walkthrough::log_stage("plan", stage);
            // The panel stayed up while planning; the first step goes on the app.
            job.host.focus_app().await?;
            let summaries = steps.iter().map(StepSummary::from).collect();
            job.host.walkthrough(steps);
            Ok(Outcome::Guide { steps: summaries })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        analysis::pipeline::{Controls, FocusApp, JobHost, Recapture},
        platform::Context,
        services::settings::Settings,
        walkthrough::PlannedStep,
    };

    /// A host with readable controls whose picture must never be asked for.
    struct Readable(usize);

    impl JobHost for Readable {
        fn calendar_progress(&self, _: &Outcome, _: &[String]) {}
        fn stream(&self, _: &str) {}
        fn current(&self) -> bool {
            true
        }
        fn recapture(&self, _: bool) -> crate::analysis::pipeline::Recapture<'_> {
            panic!("a plan from readable controls must not take a picture");
        }
        fn controls(&self) -> Controls<'_> {
            let labels = (0..self.0)
                .map(|n| Control { name: format!("Control {n}"), kind: "button", keys: String::new(), toggle: false })
                .collect();
            Box::pin(async move { Ok(labels) })
        }
        fn focus_app(&self) -> FocusApp<'_> {
            Box::pin(async { Ok(()) })
        }
        fn walkthrough(&self, _: Vec<PlannedStep>) {}
    }

    /// A host that can read nothing, so a picture is the only way to plan.
    struct Unreadable;

    impl JobHost for Unreadable {
        fn calendar_progress(&self, _: &Outcome, _: &[String]) {}
        fn stream(&self, _: &str) {}
        fn current(&self) -> bool {
            true
        }
        fn recapture(&self, restore_panel: bool) -> Recapture<'_> {
            assert!(restore_panel, "the panel must come back after the picture is taken");
            Box::pin(async { Err("picture requested".to_owned()) })
        }
        fn controls(&self) -> Controls<'_> {
            Box::pin(async {
                Ok(vec![Control { name: "File".into(), kind: "menu item", keys: String::new(), toggle: false }])
            })
        }
        fn focus_app(&self) -> FocusApp<'_> {
            Box::pin(async { Ok(()) })
        }
        fn walkthrough(&self, _: Vec<PlannedStep>) {}
    }

    fn job<'a>(host: &'a dyn JobHost, settings: &'a Settings, context: &'a Context) -> Job<'a> {
        Job {
            host,
            settings,
            context,
            request: "change the font size",
            image: None,
            replaceable: false,
            preview: None,
            style: None,
        }
    }

    #[tokio::test]
    async fn a_plan_from_controls_needs_no_picture() {
        let (settings, context) = (Settings::default(), Context::default());
        let (controls, image) = gather(&job(&Readable(ai::PLAN_FROM_CONTROLS), &settings, &context)).await.unwrap();
        assert_eq!(controls.len(), ai::PLAN_FROM_CONTROLS);
        assert!(image.is_none());
    }

    #[tokio::test]
    async fn too_few_controls_ask_for_a_picture() {
        let (settings, context) = (Settings::default(), Context::default());
        let error = gather(&job(&Unreadable, &settings, &context)).await.err();
        assert_eq!(error.as_deref(), Some("picture requested"));
    }
}

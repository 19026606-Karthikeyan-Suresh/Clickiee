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
    walkthrough::{self, StepSummary, matching::ControlList, needs, routes},
};

use std::time::Instant;

pub struct Guide;

/// Most controls the planner is told about.
const PLAN_CONTROLS: usize = 60;

/// What planning needs from the screen: the readable controls and, only when
/// there are too few of them, the text of a fresh masked picture of the app
/// as more controls. The picture itself is dropped at once.
async fn gather(job: &Job<'_>) -> Result<ControlList, String> {
    let stage = Instant::now();
    let mut list = job.host.controls().await?;
    walkthrough::log_stage("controls", stage);
    if cfg!(debug_assertions) {
        let names: Vec<_> = list.controls.iter().map(|control| control.name.as_str()).collect();
        eprintln!("[clickiee walk] planning with {} controls: {names:?}", names.len());
    }
    if list.controls.len() >= ai::PLAN_FROM_CONTROLS {
        return Ok(list);
    }
    // Always a fresh picture: the app may have changed since the panel opened.
    let stage = Instant::now();
    let image = job.host.recapture(true).await?;
    walkthrough::log_stage("capture_ocr", stage);
    let text = ai::text_controls(&image.lines, &list.controls, PLAN_CONTROLS);
    list.controls.extend(text);
    Ok(list)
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
            let list = gather(&job).await?;
            let app = job.host.app().await;
            let stage = Instant::now();
            // A route the app already knows needs no model call.
            let (steps, calls) = match routes::known(job.request, &app, &list.nodes) {
                Some(steps) => (steps, 0),
                None => {
                    let input = ai::PlanInput { goal: job.request, app: &app, controls: &list.controls, done: &[] };
                    (ai::route(job.settings, &input).await?, 1)
                }
            };
            let selected = job.host.selection().await;
            let steps = needs::with_selection(steps, selected, job.request, &app.exe);
            walkthrough::log_stage("plan", stage);
            if steps.is_empty() {
                return Err(format!(
                    "I can't see a way to do that in {}. Open the right window or menu and ask again.",
                    app.name()
                ));
            }
            // The panel stayed up while planning; the first step goes on the app.
            job.host.focus_app().await?;
            let summaries = steps.iter().map(StepSummary::from).collect();
            job.host.walkthrough(steps, calls);
            Ok(Outcome::Guide { steps: summaries })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::walkthrough::matching::Control;
    use crate::{
        analysis::pipeline::{AppFuture, Controls, FocusApp, JobHost, Recapture, Selection},
        platform::Context,
        services::settings::Settings,
        walkthrough::{AppInfo, PlannedStep},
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
            let controls = (0..self.0)
                .map(|n| Control { name: format!("Control {n}"), kind: "button", keys: String::new(), toggle: false })
                .collect();
            Box::pin(async move { Ok(ControlList { controls, nodes: Vec::new() }) })
        }
        fn selection(&self) -> Selection<'_> {
            Box::pin(async { None })
        }
        fn app(&self) -> AppFuture<'_> {
            Box::pin(async { AppInfo::default() })
        }
        fn focus_app(&self) -> FocusApp<'_> {
            Box::pin(async { Ok(()) })
        }
        fn walkthrough(&self, _: Vec<PlannedStep>, _: u8) {}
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
                let file = Control { name: "File".into(), kind: "menu item", keys: String::new(), toggle: false };
                Ok(ControlList { controls: vec![file], nodes: Vec::new() })
            })
        }
        fn selection(&self) -> Selection<'_> {
            Box::pin(async { None })
        }
        fn app(&self) -> AppFuture<'_> {
            Box::pin(async { AppInfo::default() })
        }
        fn focus_app(&self) -> FocusApp<'_> {
            Box::pin(async { Ok(()) })
        }
        fn walkthrough(&self, _: Vec<PlannedStep>, _: u8) {}
    }

    /// A host showing Windows 11 Notepad, which records the plan it is handed.
    struct Notepad(std::sync::Mutex<Option<(usize, u8)>>);

    impl JobHost for Notepad {
        fn calendar_progress(&self, _: &Outcome, _: &[String]) {}
        fn stream(&self, _: &str) {}
        fn current(&self) -> bool {
            true
        }
        fn recapture(&self, _: bool) -> Recapture<'_> {
            panic!("a known route needs no picture");
        }
        fn controls(&self) -> Controls<'_> {
            let node = |id: &str, name: &str, role| crate::walkthrough::matching::Candidate {
                id: id.into(),
                name: name.into(),
                role,
                enabled: true,
                ..Default::default()
            };
            let nodes = vec![node("SettingsButton", "Settings", crate::walkthrough::Role::Button)];
            let controls = (0..ai::PLAN_FROM_CONTROLS)
                .map(|n| Control { name: format!("Control {n}"), kind: "button", keys: String::new(), toggle: false })
                .collect();
            Box::pin(async move { Ok(ControlList { controls, nodes }) })
        }
        fn selection(&self) -> Selection<'_> {
            Box::pin(async { None })
        }
        fn app(&self) -> AppFuture<'_> {
            Box::pin(async { AppInfo { exe: "Notepad.exe".into(), name: "Notepad".into(), ..AppInfo::default() } })
        }
        fn focus_app(&self) -> FocusApp<'_> {
            Box::pin(async { Ok(()) })
        }
        fn walkthrough(&self, steps: Vec<PlannedStep>, calls: u8) {
            *self.0.lock().unwrap() = Some((steps.len(), calls));
        }
    }

    #[tokio::test]
    async fn a_known_route_makes_no_model_call() {
        let (settings, context) = (Settings::default(), Context::default());
        let host = Notepad(std::sync::Mutex::new(None));
        let mut job = job(&host, &settings, &context);
        job.request = "How do I change the font size?";
        let outcome = Guide.run(job).await.unwrap();
        assert!(matches!(outcome, Outcome::Guide { steps } if steps.len() == 3));
        assert_eq!(*host.0.lock().unwrap(), Some((3, 0)));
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
        let list = gather(&job(&Readable(ai::PLAN_FROM_CONTROLS), &settings, &context)).await.unwrap();
        assert_eq!(list.controls.len(), ai::PLAN_FROM_CONTROLS);
    }

    #[tokio::test]
    async fn too_few_controls_ask_for_a_picture() {
        let (settings, context) = (Settings::default(), Context::default());
        let error = gather(&job(&Unreadable, &settings, &context)).await.err();
        assert_eq!(error.as_deref(), Some("picture requested"));
    }
}

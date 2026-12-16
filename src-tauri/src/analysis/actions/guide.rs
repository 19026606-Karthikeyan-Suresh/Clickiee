//! "Show me how to ...": plans an on-screen walkthrough from the labels of the
//! app's or website's visible controls, or the text of one OCR-masked picture
//! when there are too few. The panel only receives the instructions; the full
//! steps stay in Rust until the walkthrough starts. When nothing on screen can
//! be pointed at, the person gets written steps instead.

use crate::{
    analysis::{
        Action, ActionId, Offer, Outcome, Payload,
        pipeline::Job,
        registry::{Running, quote},
    },
    platform::BLOCKED,
    services::ai,
    walkthrough::{self, AppInfo, StepSummary, matching::{self, Control, ControlList}, needs, routes},
};

use std::time::Instant;

pub struct Guide;

/// The request as a how-to question. Speech recognition often drops the first
/// word of "How do I save this?", and "Do I save this?" reads as a yes-or-no
/// question. Only for requests already known to ask for guidance.
pub(crate) fn question(request: &str) -> String {
    match request.get(..5) {
        Some(start) if start.eq_ignore_ascii_case("do i ") => format!("How do I {}", &request[5..]),
        _ => request.to_owned(),
    }
}

/// Written steps, when nothing can be pointed at.
async fn written(job: &Job<'_>, goal: &str, app: &AppInfo, controls: &[Control]) -> Result<Outcome, String> {
    if !job.host.current() {
        return Err("This request was superseded.".into());
    }
    let input = ai::PlanInput { goal, app, controls, done: &[] };
    let text = ai::how_to(job.settings, &input, |partial| job.host.stream(partial)).await?;
    Ok(Outcome::Answer { text, replace: false, original: None, style: None })
}

/// What planning needs from the screen: the readable controls and, only when
/// there are too few of them, the text of a fresh masked picture of the app
/// as more controls. The picture itself is dropped at once.
async fn gather(job: &Job<'_>, goal: &str, site: bool) -> Result<ControlList, String> {
    let stage = Instant::now();
    let mut list = job.host.controls().await?;
    walkthrough::log_stage("controls", stage);
    if cfg!(debug_assertions) {
        let names: Vec<_> = list.controls.iter().map(|control| control.name.as_str()).collect();
        eprintln!("[clickiee walk] planning with {} controls: {names:?}", names.len());
    }
    let readable = matching::usable(&list.controls, site);
    list.controls = matching::offer(list.controls, goal, site, matching::OFFERED);
    if readable >= ai::PLAN_FROM_CONTROLS {
        return Ok(list);
    }
    // Always a fresh picture: the app may have changed since the panel opened.
    let stage = Instant::now();
    let image = job.host.recapture(true).await?;
    walkthrough::log_stage("capture_ocr", stage);
    let text = ai::text_controls(&image.lines, &list.controls, matching::OFFERED);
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
            let goal = question(job.request);
            let app = job.host.app().await;
            let list = match gather(&job, &goal, app.is_site()).await {
                Ok(list) => list,
                // A private window is refused. Anything else that can't be read
                // still gets an answer, from the question alone.
                Err(message) if message == BLOCKED => return Err(message),
                Err(_) => return written(&job, &goal, &app, &[]).await,
            };
            let stage = Instant::now();
            // A route the app already knows needs no model call.
            let (steps, calls) = match routes::known(&goal, &app, &list.nodes) {
                Some(steps) => (steps, 0),
                None => {
                    let input = ai::PlanInput { goal: &goal, app: &app, controls: &list.controls, done: &[] };
                    match ai::route(job.settings, &input).await {
                        Ok(steps) => (steps, 1),
                        Err(message) if message == ai::UNUSABLE_PLAN => (Vec::new(), 2),
                        Err(message) => return Err(message),
                    }
                }
            };
            let selected = job.host.selection().await;
            let steps = needs::with_selection(steps, selected, &goal, &app.exe);
            walkthrough::log_stage("plan", stage);
            if steps.is_empty() {
                return written(&job, &goal, &app, &list.controls).await;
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
    use crate::{
        analysis::pipeline::{AppFuture, Controls, FocusApp, JobHost, Recapture, Selection},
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
            let controls = (0..self.0)
                .map(|n| Control { name: format!("Control {n}"), kind: "button", keys: String::new(), toggle: false, page: false, within: String::new() })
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
                let file = Control { name: "File".into(), kind: "menu item", keys: String::new(), toggle: false, page: false, within: String::new() };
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
                .map(|n| Control { name: format!("Control {n}"), kind: "button", keys: String::new(), toggle: false, page: false, within: String::new() })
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

    /// A host whose controls can't be had, for the reason given.
    struct Refused(&'static str);

    impl JobHost for Refused {
        fn calendar_progress(&self, _: &Outcome, _: &[String]) {}
        fn stream(&self, _: &str) {}
        fn current(&self) -> bool {
            true
        }
        fn recapture(&self, _: bool) -> Recapture<'_> {
            panic!("a refused app is never pictured");
        }
        fn controls(&self) -> Controls<'_> {
            let message = self.0.to_owned();
            Box::pin(async move { Err(message) })
        }
        fn selection(&self) -> Selection<'_> {
            Box::pin(async { None })
        }
        fn app(&self) -> AppFuture<'_> {
            Box::pin(async { AppInfo { exe: "regedit.exe".into(), name: "Registry Editor".into(), ..AppInfo::default() } })
        }
        fn focus_app(&self) -> FocusApp<'_> {
            panic!("there is nothing to point at");
        }
        fn walkthrough(&self, _: Vec<PlannedStep>, _: u8) {
            panic!("there is nothing to point at");
        }
    }

    #[tokio::test]
    async fn a_private_window_is_refused_without_written_steps() {
        let (settings, context) = (Settings::default(), Context::default());
        let outcome = Guide.run(job(&Refused(BLOCKED), &settings, &context)).await;
        assert_eq!(outcome.err().as_deref(), Some(BLOCKED));
    }

    #[tokio::test]
    #[ignore = "needs local Ollama"]
    async fn an_app_that_cant_be_read_gets_written_steps() {
        let (settings, context) = (Settings::default(), Context::default());
        let mut job = job(&Refused(crate::analysis::pipeline::ELEVATED), &settings, &context);
        job.request = "Do I back up the registry?";
        let Ok(Outcome::Answer { text, replace: false, .. }) = Guide.run(job).await else {
            panic!("expected written steps");
        };
        println!("{text}");
        assert!(text.starts_with(ai::HOW_TO_OPENING) && text.contains("1."));
    }

    #[test]
    fn a_question_that_lost_its_first_word_is_repaired() {
        assert_eq!(question("Do I download these two things?"), "How do I download these two things?");
        for kept in ["How do I save?", "download this", "Do it", "\u{e9}\u{e9}\u{e9}", ""] {
            assert_eq!(question(kept), kept);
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
            answers: None,
        }
    }

    #[tokio::test]
    async fn a_plan_from_controls_needs_no_picture() {
        let (settings, context) = (Settings::default(), Context::default());
        let list = gather(&job(&Readable(ai::PLAN_FROM_CONTROLS), &settings, &context), "", false).await.unwrap();
        assert_eq!(list.controls.len(), ai::PLAN_FROM_CONTROLS);
    }

    #[tokio::test]
    async fn too_few_controls_ask_for_a_picture() {
        let (settings, context) = (Settings::default(), Context::default());
        let error = gather(&job(&Unreadable, &settings, &context), "", false).await.err();
        assert_eq!(error.as_deref(), Some("picture requested"));
    }
}

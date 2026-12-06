//! "Add '...' to my calendar": draft events for review. Nothing is written
//! until the user approves the drafts in the panel.

use crate::{
    analysis::{
        Action, ActionId, Offer, Outcome, Payload,
        pipeline::Job,
        registry::{Running, quote},
    },
    platform::Context,
    services::{ai, calendar::Draft, settings::Settings, signals},
};

pub struct Calendar;

pub async fn read_selection(
    settings: &Settings,
    context: &Context,
    progress: impl Fn(Vec<Draft>),
) -> Result<(), String> {
    ai::selected_drafts(settings, context, progress).await
}

pub fn selection_outcome(settings: &Settings, context: &Context, drafts: Vec<Draft>) -> Outcome {
    let (_, preferred_calendar) = ai::skill_context(settings, context, "");
    Outcome::Calendar {
        drafts,
        preferred_calendar,
        lines: Vec::new(),
        page: None,
    }
}

impl Action for Calendar {
    fn id(&self) -> ActionId {
        ActionId::Calendar
    }

    fn offer(&self, payload: &Payload) -> Option<Offer> {
        let text = &payload.context.text;
        signals::mentions_event(text).then(|| Offer {
            action: ActionId::Calendar,
            label: format!("Add \u{201c}{}\u{201d} to my calendar", quote(text, 40)),
            detail: "You'll check the time and calendar before anything is saved.".into(),
            rank: 90,
            style: None,
        })
    }

    fn run<'a>(&'a self, job: Job<'a>) -> Running<'a> {
        Box::pin(async move {
            let (_, preferred_calendar) = ai::skill_context(job.settings, job.context, job.request);
            let result = |drafts| Outcome::Calendar {
                drafts,
                preferred_calendar: preferred_calendar.clone(),
                lines: job
                    .image
                    .as_ref()
                    .map(|image| image.lines.clone())
                    .unwrap_or_default(),
                page: None,
            };
            if job.request.is_empty() {
                if let Some(image) = &job.image
                    && !image.schedule.is_empty()
                {
                    let mut drafts = Vec::new();
                    let mut warnings = Vec::new();
                    for row in &image.schedule {
                        if !job.host.current() {
                            return Err("This scan was dismissed.".into());
                        }
                        let draft = row.draft(&job.settings.time_zone);
                        warnings.push(row.warning(&draft));
                        drafts.push(draft);
                        job.host
                            .calendar_progress(&result(drafts.clone()), &warnings);
                    }
                    return Ok(result(drafts));
                }
                if !job.context.text.trim().is_empty() {
                    let found = std::sync::Mutex::new(Vec::new());
                    read_selection(job.settings, job.context, |drafts| {
                        job.host.calendar_progress(&result(drafts.clone()), &[]);
                        *found.lock().unwrap() = drafts;
                    })
                    .await?;
                    return Ok(result(found.into_inner().unwrap()));
                }
            }
            let drafts = ai::drafts(job.settings, job.context, job.request, |found| {
                job.host
                    .stream(&format!("Reading events\u{2026} {found} found"));
            })
            .await?;
            Ok(result(drafts))
        })
    }
}

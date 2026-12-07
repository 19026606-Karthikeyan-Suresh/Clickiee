//! Running an action. A [`Job`] bundles everything an action may read; the
//! app supplies a [`JobHost`] for the few things that touch the desktop
//! (streaming partial answers, re-capturing for the guide, staleness checks).

use super::{ActionId, Outcome, Registry, Style};
use crate::{
    platform::{Context, Masked, accessibility::Preview},
    services::{ai, settings::Settings},
    walkthrough::{AppInfo, PlannedStep, matching::ControlList},
};
use std::{
    collections::VecDeque,
    future::Future,
    hash::{DefaultHasher, Hash, Hasher},
    pin::Pin,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub type Recapture<'a> = Pin<Box<dyn Future<Output = Result<Arc<Masked>, String>> + Send + 'a>>;
pub type Controls<'a> = Pin<Box<dyn Future<Output = Result<ControlList, String>> + Send + 'a>>;
pub type Selection<'a> = Pin<Box<dyn Future<Output = Option<bool>> + Send + 'a>>;
pub type AppFuture<'a> = Pin<Box<dyn Future<Output = AppInfo> + Send + 'a>>;
pub type FocusApp<'a> = Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

/// Why an app running as administrator has no controls to point at: Windows blocks reading it.
pub const ELEVATED: &str = "Clickiee can't guide inside apps running as administrator.";

/// Desktop-facing services an action may need while it runs.
pub trait JobHost: Send + Sync {
    fn calendar_progress(&self, outcome: &Outcome, warnings: &[String]);
    /// Streams the answer so far (already scrubbed).
    fn stream(&self, text: &str);
    /// False once the session was dismissed or replaced.
    fn current(&self) -> bool;
    /// Captures and OCR-masks the original app again (for vision), sized for
    /// the vision model. The panel stays hidden unless `restore_panel`.
    fn recapture(&self, restore_panel: bool) -> Recapture<'_>;
    /// The labels of the original app's visible menus, buttons and tabs, for
    /// planning a walkthrough; empty when UI Automation can't read them. An
    /// error means the app can't be guided at all (administrator, private window).
    fn controls(&self) -> Controls<'_>;
    /// Whether text is selected in the app's document; `None` when it can't be told.
    fn selection(&self) -> Selection<'_>;
    /// Which app is being guided, by name and version.
    fn app(&self) -> AppFuture<'_>;
    /// Hides the panel and brings the original app back to the front, so the
    /// first step can be shown on it.
    fn focus_app(&self) -> FocusApp<'_>;
    /// Hands the planned walkthrough to the session, which keeps the full
    /// steps in Rust (webviews only ever see their summaries).
    /// `model_calls` is how many model calls planning used (0 for a known route).
    fn walkthrough(&self, steps: Vec<PlannedStep>, model_calls: u8);
}

pub struct Job<'a> {
    pub host: &'a dyn JobHost,
    pub settings: &'a Settings,
    pub context: &'a Context,
    pub request: &'a str,
    pub image: Option<Arc<Masked>>,
    pub replaceable: bool,
    pub preview: Option<Preview>,
    /// The variant of a text action to run, when the user picked one.
    pub style: Option<Style>,
}

/// Requests that always mean "show me on screen": they start with one of
/// these, and no text is selected that the question could be about.
fn asks_how(request: &str, context: &Context) -> bool {
    const STARTS: [&str; 4] = ["how do i ", "how can i ", "show me how ", "how do you "];
    let text = request.trim_start().to_lowercase();
    context.text.trim().is_empty() && STARTS.iter().any(|start| text.starts_with(start))
}

/// Picks the action for a typed request: the one the user chose, a
/// walkthrough for a "how do I" question, or the model's classification.
pub async fn resolve(
    chosen: Option<ActionId>,
    settings: &Settings,
    context: &Context,
    request: &str,
) -> Result<ActionId, String> {
    if let Some(action) = chosen {
        return Ok(action);
    }
    if asks_how(request, context) {
        return Ok(ActionId::Guide);
    }
    Ok(match ai::classify(settings, context, request).await? {
        ai::Intent::Calendar => ActionId::Calendar,
        ai::Intent::Guide => ActionId::Guide,
        ai::Intent::Answer => ActionId::Explain,
        ai::Intent::Summarize => ActionId::Summarize,
        ai::Intent::Rewrite => ActionId::Rewrite,
        ai::Intent::Agent => ActionId::Agent,
    })
}

/// Runs `action`. Text answers for the same scrubbed content, request and
/// model are reused for a few minutes, so hovering the same thing again is instant.
pub async fn run(registry: &Registry, action: ActionId, job: Job<'_>) -> Result<Outcome, String> {
    let key = cache_key(action, &job);
    if let Some(key) = key
        && let Some(outcome) = ANSWERS.lock().unwrap().get(key, Instant::now())
    {
        if let Outcome::Answer { text, .. } | Outcome::Summary { text, .. } = &outcome {
            job.host.stream(text);
        }
        return Ok(outcome);
    }
    let outcome = registry
        .get(action)
        .ok_or("That action is not available.")?
        .run(job)
        .await?;
    if let Some(key) = key {
        ANSWERS
            .lock()
            .unwrap()
            .put(key, Instant::now(), outcome.clone());
    }
    Ok(outcome)
}

static ANSWERS: Mutex<AnswerCache> = Mutex::new(AnswerCache::new());

/// Only text answers are cached; calendar drafts, guides, plans and presses
/// depend on live state and always run.
fn cache_key(action: ActionId, job: &Job<'_>) -> Option<u64> {
    if !matches!(
        action,
        ActionId::Explain | ActionId::Summarize | ActionId::Rewrite | ActionId::Translate
    ) {
        return None;
    }
    let context = job.context;
    let mut hasher = DefaultHasher::new();
    (
        action,
        &job.settings.text_model,
        &job.settings.skills.len(),
        job.request,
        job.replaceable,
        job.style,
    )
        .hash(&mut hasher);
    (
        &context.text,
        &context.paragraph,
        &context.nearby,
        &context.site,
        &context.title,
        &context.exe,
    )
        .hash(&mut hasher);
    Some(hasher.finish())
}

/// A small in-memory cache of recent outcomes (scrubbed text only).
struct AnswerCache {
    entries: VecDeque<(u64, Instant, Outcome)>,
}

impl AnswerCache {
    const SIZE: usize = 16;
    const TTL: Duration = Duration::from_secs(10 * 60);

    const fn new() -> Self {
        Self {
            entries: VecDeque::new(),
        }
    }

    fn get(&mut self, key: u64, now: Instant) -> Option<Outcome> {
        self.entries
            .retain(|(_, at, _)| now.saturating_duration_since(*at) < Self::TTL);
        self.entries
            .iter()
            .find(|(candidate, ..)| *candidate == key)
            .map(|(.., outcome)| outcome.clone())
    }

    fn put(&mut self, key: u64, now: Instant, outcome: Outcome) {
        self.entries.retain(|(candidate, ..)| *candidate != key);
        if self.entries.len() == Self::SIZE {
            self.entries.pop_front();
        }
        self.entries.push_back((key, now, outcome));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(text: &str) -> Outcome {
        Outcome::Answer {
            text: text.into(),
            replace: false,
            original: None,
            style: None,
        }
    }

    fn text(outcome: Option<Outcome>) -> Option<String> {
        match outcome? {
            Outcome::Answer { text, .. } => Some(text),
            _ => None,
        }
    }

    #[test]
    fn how_questions_go_straight_to_a_walkthrough() {
        let none = Context::default();
        assert!(asks_how("How do I change the font size?", &none));
        assert!(asks_how("  show me how to print", &none));
        assert!(!asks_how("Explain how DNS works", &none));
        let selected = Context { text: "bonjour".into(), ..Context::default() };
        assert!(!asks_how("how do I say this in French", &selected));
    }

    #[test]
    fn answers_are_reused_until_they_expire() {
        let mut cache = AnswerCache::new();
        let now = Instant::now();
        cache.put(1, now, answer("A barbarian is a D&D class."));
        assert_eq!(
            text(cache.get(1, now + Duration::from_secs(60))).as_deref(),
            Some("A barbarian is a D&D class.")
        );
        assert!(cache.get(2, now).is_none());
        assert!(cache.get(1, now + AnswerCache::TTL).is_none());
    }

    struct Quiet;

    impl JobHost for Quiet {
        fn calendar_progress(&self, _: &Outcome, _: &[String]) {}
        fn stream(&self, _: &str) {}
        fn current(&self) -> bool {
            true
        }
        fn recapture(&self, _: bool) -> Recapture<'_> {
            Box::pin(async { Err("unused".to_owned()) })
        }
        fn controls(&self) -> Controls<'_> {
            Box::pin(async { Ok(ControlList::default()) })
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

    #[test]
    fn cache_key_differs_by_style() {
        let (settings, context) = (Settings::default(), Context::default());
        let key = |style| {
            let job = Job {
                host: &Quiet,
                settings: &settings,
                context: &context,
                request: "",
                image: None,
                replaceable: false,
                preview: None,
                style,
            };
            cache_key(ActionId::Summarize, &job)
        };
        assert!(key(Some(Style::KeyPoints)).is_some());
        assert_ne!(key(Some(Style::KeyPoints)), key(Some(Style::Brief)));
        assert_eq!(key(Some(Style::Brief)), key(Some(Style::Brief)));
    }

    #[test]
    fn the_oldest_answer_is_dropped_when_full() {
        let mut cache = AnswerCache::new();
        let now = Instant::now();
        for key in 0..=AnswerCache::SIZE as u64 {
            cache.put(key, now, answer("x"));
        }
        assert!(cache.get(0, now).is_none());
        assert!(cache.get(AnswerCache::SIZE as u64, now).is_some());
    }
}

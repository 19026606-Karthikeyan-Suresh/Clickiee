//! The action registry. Each capability is an [`Action`]: it decides from a
//! [`Payload`] whether to offer itself (with a plain-language label) and how
//! to run. Adding a capability means writing one module in `actions/` and
//! registering it in [`Registry::builtin`].

use super::{
    Outcome,
    actions::{agent, calendar, explain, guide, press, prompt::Place, rewrite, summarize, translate},
    pipeline::Job,
};
use crate::platform::{Context, accessibility::Preview};
use serde::{Deserialize, Serialize};
use std::{future::Future, pin::Pin};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ActionId {
    Calendar,
    Explain,
    Summarize,
    Rewrite,
    Translate,
    Guide,
    Agent,
    Press,
}

/// A variant of a text action. Flat so one value crosses IPC unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Style {
    // Summarize
    KeyPoints,
    Brief,
    Simple,
    // Rewrite
    Paraphrase,
    Message,
    Email,
    Formal,
    Friendly,
    Shorter,
    Proofread,
    /// A clearer prompt for an AI, in sections (`actions::prompt`).
    Prompt,
}

impl Style {
    pub const SUMMARIZE: [Style; 3] = [Style::KeyPoints, Style::Brief, Style::Simple];
    pub const REWRITE: [Style; 8] = [
        Style::Paraphrase,
        Style::Message,
        Style::Email,
        Style::Formal,
        Style::Friendly,
        Style::Shorter,
        Style::Proofread,
        Style::Prompt,
    ];

    /// The action this style belongs to.
    pub fn action(self) -> ActionId {
        match self {
            Style::KeyPoints | Style::Brief | Style::Simple => ActionId::Summarize,
            _ => ActionId::Rewrite,
        }
    }

    /// Chip text; `src/ipc/styles.ts` mirrors these.
    pub fn label(self) -> &'static str {
        match self {
            Style::KeyPoints => "Key points",
            Style::Brief => "Brief",
            Style::Simple => "Explain simply",
            Style::Paraphrase => "Paraphrase",
            Style::Message => "As a message",
            Style::Email => "As an email",
            Style::Formal => "More formal",
            Style::Friendly => "Friendlier",
            Style::Shorter => "Shorter",
            Style::Proofread => "Fix grammar",
            Style::Prompt => "As a prompt",
        }
    }
}

/// A suggestion shown in the peek, the card or the panel.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Offer {
    pub action: ActionId,
    /// What Clickiee will do, in the user's words ("Add 'Lunch Friday' to my calendar").
    pub label: String,
    /// One short line on what happens next ("You'll review it before anything is saved.").
    pub detail: String,
    /// Higher ranks are listed first; the top offer runs automatically after a snap.
    pub rank: u8,
    /// The style the offer will run with, for actions that have styles.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<Style>,
}

/// What an action can know about the content before running.
pub struct Payload<'a> {
    pub context: &'a Context,
    /// Text the user typed in the panel, if any.
    pub request: &'a str,
    /// The text is a live selection Clickiee can replace.
    pub replaceable: bool,
    /// A button or toggle under the pointer Clickiee could press.
    pub press: Option<&'a Preview>,
    /// At least one MCP tool server is configured.
    pub tools: bool,
    /// The user highlighted this text to learn about it: lead with Explain.
    pub highlight: bool,
    /// Recognized text from a user-drawn Snap region.
    pub ocr: bool,
    /// Where the text is, as far as prompts are concerned: an AI chat box,
    /// a drafting app, a terminal or elsewhere.
    pub place: Place,
}

pub type Running<'a> = Pin<Box<dyn Future<Output = Result<Outcome, String>> + Send + 'a>>;

pub trait Action: Send + Sync {
    fn id(&self) -> ActionId;
    /// Returns an offer when this action makes sense for `payload`.
    fn offer(&self, payload: &Payload) -> Option<Offer>;
    /// Runs the action. Model calls stream progress through the job.
    fn run<'a>(&'a self, job: Job<'a>) -> Running<'a>;
}

pub struct Registry {
    actions: Vec<Box<dyn Action>>,
}

impl Default for Registry {
    fn default() -> Self {
        Self::builtin()
    }
}

impl Registry {
    pub fn builtin() -> Self {
        Self {
            actions: vec![
                Box::new(calendar::Calendar),
                Box::new(press::Press),
                Box::new(rewrite::Rewrite),
                Box::new(translate::Translate),
                Box::new(summarize::Summarize),
                Box::new(explain::Explain),
                Box::new(guide::Guide),
                Box::new(agent::Agent),
            ],
        }
    }

    pub fn get(&self, id: ActionId) -> Option<&dyn Action> {
        self.actions
            .iter()
            .find(|action| action.id() == id)
            .map(AsRef::as_ref)
    }

    /// Every applicable offer, best first.
    pub fn offers(&self, payload: &Payload) -> Vec<Offer> {
        let mut offers: Vec<_> = self
            .actions
            .iter()
            .filter_map(|action| action.offer(payload))
            .collect();
        offers.sort_by(|a, b| b.rank.cmp(&a.rank));
        offers
    }
}

/// Shortens screen text for use inside a label, on a word boundary.
pub fn quote(text: &str, limit: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= limit {
        return text;
    }
    let mut cut: String = text.chars().take(limit).collect();
    if let Some(space) = cut.rfind(' ').filter(|&space| space > limit / 2) {
        cut.truncate(space);
    }
    format!("{}…", cut.trim_end_matches([',', ';', ':', '.', ' ']))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(text: &str) -> Context {
        Context {
            text: text.into(),
            ..Default::default()
        }
    }

    fn payload<'a>(context: &'a Context) -> Payload<'a> {
        Payload {
            context,
            request: "",
            replaceable: false,
            press: None,
            tools: false,
            highlight: false,
            ocr: false,
            place: Place::Other,
        }
    }

    fn rewrite_offer(offers: &[Offer]) -> &Offer {
        offers.iter().find(|offer| offer.action == ActionId::Rewrite).unwrap()
    }

    #[test]
    fn a_draft_in_an_ai_chat_box_leads_with_improving_the_prompt() {
        // Even text that mentions a meeting: in a chat box it is a prompt.
        let invite = context("write an invite for lunch with Sam on Friday at 1pm");
        let mut draft = payload(&invite);
        draft.highlight = true;
        draft.replaceable = true;
        draft.place = Place::Chat;
        let offers = Registry::builtin().offers(&draft);
        assert_eq!(
            (offers[0].action, offers[0].label.as_str(), offers[0].style),
            (ActionId::Rewrite, "Improve this prompt", Some(Style::Prompt))
        );
        // The assistant's reply can't be edited: it is explained as anywhere else.
        let reply = context("A fierce warrior of primal background who can enter a battle rage.");
        let mut read_only = payload(&reply);
        read_only.highlight = true;
        read_only.place = Place::Chat;
        let offers = Registry::builtin().offers(&read_only);
        assert_eq!(offers[0].action, ActionId::Explain);
        assert_eq!(rewrite_offer(&offers).style, Some(Style::Paraphrase));
    }

    #[test]
    fn drafting_apps_and_terminals_lead_with_it_only_for_requests() {
        let request = context("Write a short story about a lighthouse keeper for kids");
        let mut notepad = payload(&request);
        notepad.highlight = true;
        notepad.replaceable = true;
        notepad.place = Place::Draft;
        let offers = Registry::builtin().offers(&notepad);
        assert_eq!((offers[0].label.as_str(), offers[0].style), ("Improve this prompt", Some(Style::Prompt)));
        assert!(offers[0].detail.contains("replace"));
        let note = context("Buy milk, eggs and bread tomorrow");
        let mut shopping = payload(&note);
        shopping.highlight = true;
        shopping.replaceable = true;
        shopping.place = Place::Draft;
        let offers = Registry::builtin().offers(&shopping);
        assert_eq!(offers[0].action, ActionId::Explain);
        assert_eq!(rewrite_offer(&offers).style, Some(Style::Paraphrase));
        let mut terminal = payload(&request);
        terminal.highlight = true;
        terminal.place = Place::Terminal;
        let offers = Registry::builtin().offers(&terminal);
        assert_eq!(offers[0].style, Some(Style::Prompt));
        assert!(!offers[0].detail.contains("replace"));
    }

    #[test]
    fn a_snap_of_a_chat_box_keeps_its_copy_only_paraphrase() {
        let invite = context("write an invite for lunch with Sam");
        let mut snap = payload(&invite);
        snap.ocr = true;
        snap.place = Place::Chat;
        let offers = Registry::builtin().offers(&snap);
        assert_eq!(rewrite_offer(&offers).style, Some(Style::Paraphrase));
    }

    fn labels(offers: &[Offer]) -> Vec<(ActionId, &str)> {
        offers
            .iter()
            .map(|offer| (offer.action, offer.label.as_str()))
            .collect()
    }

    #[test]
    fn snap_offers_a_copy_only_paraphrase_after_the_default_action() {
        let mut context = context("Hello from a screenshot");
        context.exe = "Telegram.exe".into();
        let mut snap = payload(&context);
        snap.ocr = true;
        let offers = Registry::builtin().offers(&snap);
        assert_eq!(offers[0].action, ActionId::Explain);
        let rewrite = offers.iter().find(|offer| offer.action == ActionId::Rewrite).unwrap();
        assert_eq!(rewrite.style, Some(Style::Paraphrase));
        assert!(!rewrite.detail.contains("replace"));
    }

    #[test]
    fn meetings_rank_first_and_quote_the_text() {
        let context = context("Lunch with Sam on Friday at 1pm?");
        let offers = Registry::builtin().offers(&payload(&context));
        assert_eq!(
            labels(&offers),
            vec![
                (
                    ActionId::Calendar,
                    "Add \u{201c}Lunch with Sam on Friday at 1pm?\u{201d} to my calendar"
                ),
                (ActionId::Explain, "Explain this in plain words"),
            ]
        );
    }

    #[test]
    fn selections_can_be_rewritten_and_foreign_text_translated() {
        let context = context("Nous devons réviser le budget trimestriel avant jeudi.");
        let mut selection = payload(&context);
        selection.replaceable = true;
        let actions: Vec<_> = Registry::builtin()
            .offers(&selection)
            .into_iter()
            .map(|offer| offer.action)
            .collect();
        assert_eq!(
            actions,
            vec![ActionId::Rewrite, ActionId::Translate, ActionId::Explain]
        );
    }

    #[test]
    fn highlights_lead_with_an_explanation_sized_to_the_text() {
        let short = context("Barbarian");
        let mut highlight = payload(&short);
        highlight.highlight = true;
        assert_eq!(
            labels(&Registry::builtin().offers(&highlight)),
            vec![(ActionId::Explain, "What is \u{201c}Barbarian\u{201d} here?"), (ActionId::Rewrite, "Paraphrase")]
        );
        let sentence =
            context("A fierce warrior of primal background who can enter a battle rage.");
        let mut editable = payload(&sentence);
        editable.highlight = true;
        editable.replaceable = true;
        assert_eq!(
            labels(&Registry::builtin().offers(&editable)),
            vec![
                (ActionId::Explain, "Explain this in plain words"),
                (ActionId::Rewrite, "Paraphrase"),
            ]
        );
        let long = context(&"The barbarian rages in battle. ".repeat(9));
        let mut paragraph = payload(&long);
        paragraph.highlight = true;
        let offers = Registry::builtin().offers(&paragraph);
        assert_eq!(
            (offers[0].action, offers[0].label.as_str()),
            (ActionId::Summarize, "Summarize this")
        );
        assert!(offers.iter().any(|offer| {
            offer.action == ActionId::Explain && offer.label == "Explain this in plain words"
        }));
    }

    #[test]
    fn rewrite_offer_label_follows_source_app() {
        let mut slack = context("Can we move the review to Thursday? I need more time.");
        slack.exe = "Slack.exe".into();
        let mut selection = payload(&slack);
        selection.replaceable = true;
        let offers = Registry::builtin().offers(&selection);
        let rewrite = offers.iter().find(|offer| offer.action == ActionId::Rewrite).unwrap();
        assert_eq!((rewrite.label.as_str(), rewrite.style), ("Rewrite as a message", Some(Style::Message)));
        slack.exe = "outlook.exe".into();
        let mut selection = payload(&slack);
        selection.replaceable = true;
        let offers = Registry::builtin().offers(&selection);
        let rewrite = offers.iter().find(|offer| offer.action == ActionId::Rewrite).unwrap();
        assert_eq!(rewrite.label, "Rewrite as an email");
    }

    #[test]
    fn style_belongs_to_one_action() {
        assert!(Style::SUMMARIZE.iter().all(|style| style.action() == ActionId::Summarize));
        assert!(Style::REWRITE.iter().all(|style| style.action() == ActionId::Rewrite));
        assert!(Style::SUMMARIZE.iter().chain(&Style::REWRITE).all(|style| !style.label().is_empty()));
    }

    #[test]
    fn guide_and_tools_need_a_typed_request() {
        let context = context("Settings page");
        let mut panel = payload(&context);
        panel.tools = true;
        assert!(
            Registry::builtin()
                .offers(&panel)
                .iter()
                .all(|offer| !matches!(offer.action, ActionId::Guide | ActionId::Agent))
        );
        panel.request = "turn on dark mode";
        let actions: Vec<_> = Registry::builtin()
            .offers(&panel)
            .into_iter()
            .map(|offer| offer.action)
            .collect();
        assert!(actions.contains(&ActionId::Guide) && actions.contains(&ActionId::Agent));
    }

    #[test]
    fn empty_content_offers_nothing() {
        let context = context("   ");
        assert!(Registry::builtin().offers(&payload(&context)).is_empty());
    }

    #[test]
    fn quotes_are_trimmed_on_word_boundaries() {
        assert_eq!(quote("short", 20), "short");
        assert_eq!(
            quote("Quarterly planning review with the whole team", 24),
            "Quarterly planning…"
        );
    }
}

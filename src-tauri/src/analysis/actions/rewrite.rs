//! Preview a rewrite of highlighted text (paraphrase, chat message, email,
//! formal, friendly, shorter, proofread or a prompt for an AI) for copying
//! or verified replacement. The default style follows the app or site the
//! text came from; prompts are handled in [`super::prompt`].

use super::{answer, prompt, readable, scaled};
use crate::{
    analysis::{Action, ActionId, Offer, Outcome, Payload, Style, pipeline::Job, registry::Running},
    platform::Context,
    services::signals::{self, on_site},
};

const EMAIL_EXES: [&str; 3] = ["outlook.exe", "olk.exe", "thunderbird.exe"];
const EMAIL_SITES: [&str; 6] = [
    "mail.google.com",
    "outlook.live.com",
    "outlook.office.com",
    "outlook.office365.com",
    "mail.yahoo.com",
    "mail.proton.me",
];
const MESSAGE_EXES: [&str; 7] = [
    "slack.exe",
    "teams.exe",
    "ms-teams.exe",
    "discord.exe",
    "whatsapp.exe",
    "telegram.exe",
    "signal.exe",
];
const MESSAGE_SITES: [&str; 7] = [
    "app.slack.com",
    "teams.microsoft.com",
    "discord.com",
    "web.whatsapp.com",
    "web.telegram.org",
    "messages.google.com",
    "linkedin.com/messaging",
];

const SUFFIX: &str = " Keep the facts, names, numbers, dates and links exactly. Don't add information that isn't in the text. Keep the original language. Return only the rewritten text, with no preamble, quotes or explanation.";

/// The style that fits where the text came from. Pure.
pub fn default_style(context: &Context) -> Style {
    if signals::code_like(&context.text) {
        return Style::Paraphrase;
    }
    let exe = context.exe.to_lowercase();
    let site = context.site.to_lowercase();
    if EMAIL_EXES.contains(&exe.as_str()) || on_site(&site, &EMAIL_SITES) {
        Style::Email
    } else if MESSAGE_EXES.contains(&exe.as_str()) || on_site(&site, &MESSAGE_SITES) {
        Style::Message
    } else {
        Style::Paraphrase
    }
}

fn prompt(style: Style) -> String {
    let task = match style {
        Style::Message => "Rewrite as a short, natural chat message. Conversational, no greeting line or sign-off unless the original has one, no subject line. Split into at most 3 short paragraphs.",
        Style::Email => "Turn the selected text into a clear, ready-to-send email body. It may be a rough draft or notes. Add a greeting and a closing line. Don't invent names: use the recipient's name only if it appears, otherwise write 'Hi,'. Leave the sign-off name off. No subject line. Use short paragraphs; bullet lists only for 3+ parallel items.",
        Style::Formal => "Rewrite in a polite, professional tone.",
        Style::Friendly => "Rewrite in a warm, friendly tone without becoming informal slang.",
        Style::Shorter => "Rewrite to about half the length, keeping every key fact and request.",
        Style::Proofread => "Fix only spelling, grammar and punctuation. Change as few words as possible. Keep the tone and formatting.",
        _ => "Rewrite the selected text so it reads clearly and naturally. Keep its meaning, tone and language.",
    };
    format!("{task}{SUFFIX}")
}

fn budget(style: Style, text: &str) -> u32 {
    let base = scaled(text);
    match style {
        Style::Email => (base + 200).min(1800),
        Style::Shorter => (base / 2).max(200),
        _ => base,
    }
}

/// Removes what models add around a rewrite: a "Here is…:" line, code fences,
/// wrapping quotes and (for chat and email) a subject line.
pub(super) fn tidy(text: &str, style: Style) -> String {
    let mut text = text.trim().to_owned();
    if text.starts_with("```") && text.ends_with("```") && text.len() >= 6 {
        let inner = &text[3..text.len() - 3];
        let inner = inner.split_once('\n').map_or(inner, |(_, rest)| rest);
        text = inner.trim().to_owned();
    }
    if let Some((first, rest)) = text.split_once('\n') {
        let lower = first.trim().to_lowercase();
        let chatter = ["here is", "here's", "here are", "sure", "certainly", "of course", "okay", "ok,", "rewritten", "revised"];
        if lower.ends_with(':') && chatter.iter().any(|start| lower.starts_with(start)) {
            text = rest.trim().to_owned();
        }
    }
    for (open, close) in [('"', '"'), ('\u{201c}', '\u{201d}')] {
        let inner = text.strip_prefix(open).and_then(|rest| rest.strip_suffix(close));
        if let Some(inner) = inner
            && !inner.contains(open)
            && !inner.contains(close)
        {
            text = inner.trim().to_owned();
            break;
        }
    }
    if matches!(style, Style::Email | Style::Message)
        && let Some((first, rest)) = text.split_once('\n')
        && first.trim().to_lowercase().starts_with("subject:")
    {
        text = rest.trim().to_owned();
    }
    text.trim().to_owned()
}

pub struct Rewrite;

/// A browser extension selection has no replaceable Windows text range.
pub async fn browser_paraphrase(settings: &crate::services::settings::Settings, context: &Context) -> Result<String, String> {
    let style = Style::Paraphrase;
    let answer = crate::services::ai::answer(settings, context, &prompt(style), budget(style, &context.text), |_| {}).await?;
    let text = tidy(&answer, style);
    if text.is_empty() {
        return Err("The local model returned an empty rewrite.".into());
    }
    Ok(text)
}

impl Action for Rewrite {
    fn id(&self) -> ActionId {
        ActionId::Rewrite
    }

    fn offer(&self, payload: &Payload) -> Option<Offer> {
        if !((payload.highlight || payload.replaceable || payload.ocr) && readable(&payload.context.text)) {
            return None;
        }
        // Words in a picture stay a copy-only paraphrase, even of a chat box.
        if !payload.ocr
            && let Some(offer) = prompt::offer(payload.place, &payload.context.text, payload.replaceable)
        {
            return Some(offer);
        }
        let style = if payload.ocr { Style::Paraphrase } else { default_style(payload.context) };
        let label = match style {
            Style::Message => "Rewrite as a message",
            Style::Email => "Rewrite as an email",
            _ => "Paraphrase",
        };
        Some(Offer {
            action: ActionId::Rewrite,
            label: label.into(),
            detail: if payload.replaceable {
                "Preview the wording, then copy it or replace the selection."
            } else {
                "Preview and copy another way to say this."
            }
            .into(),
            rank: if payload.ocr { 35 } else { 70 },
            style: Some(style),
        })
    }

    fn run<'a>(&'a self, job: Job<'a>) -> Running<'a> {
        Box::pin(async move {
            // Without a chosen style, follow the offer's rule. A typed request
            // ("make it shorter") is used as written instead.
            let style = job
                .style
                .filter(|style| style.action() == ActionId::Rewrite)
                .unwrap_or_else(|| {
                    let place = prompt::place(job.context, job.settings);
                    if job.request.is_empty() && prompt::offer(place, &job.context.text, job.replaceable).is_some() {
                        Style::Prompt
                    } else {
                        default_style(job.context)
                    }
                });
            if style == Style::Prompt {
                return prompt::run(&job).await;
            }
            let typed = !job.request.is_empty();
            let mut outcome = answer(
                &job,
                &prompt(style),
                job.replaceable,
                budget(style, &job.context.text),
            )
            .await?;
            if let Outcome::Answer {
                text,
                original,
                style: used,
                ..
            } = &mut outcome
            {
                *original = Some(job.context.text.clone());
                if !typed {
                    *text = tidy(text, style);
                    if text.is_empty() {
                        return Err("The local model returned an empty rewrite.".into());
                    }
                    *used = Some(style);
                }
            }
            Ok(outcome)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(exe: &str, site: &str, text: &str) -> Context {
        Context {
            exe: exe.into(),
            site: site.into(),
            text: text.into(),
            ..Default::default()
        }
    }

    #[test]
    fn default_style_from_app_and_site() {
        let prose = "Can we move the review to Thursday? I need more time for the numbers.";
        assert_eq!(default_style(&from("OUTLOOK.EXE", "", prose)), Style::Email);
        assert_eq!(default_style(&from("chrome.exe", "mail.google.com/mail/u/0", prose)), Style::Email);
        assert_eq!(default_style(&from("slack.exe", "", prose)), Style::Message);
        assert_eq!(default_style(&from("chrome.exe", "web.whatsapp.com", prose)), Style::Message);
        assert_eq!(default_style(&from("chrome.exe", "linkedin.com/messaging/thread/1", prose)), Style::Message);
        assert_eq!(default_style(&from("chrome.exe", "linkedin.com/feed", prose)), Style::Paraphrase);
        assert_eq!(default_style(&from("notepad.exe", "", prose)), Style::Paraphrase);
        let code = "fn main() {\n    let x = vec![1, 2];\n    println!(\"{x:?}\");\n}";
        assert_eq!(default_style(&from("slack.exe", "", code)), Style::Paraphrase);
    }

    #[test]
    fn tidy_strips_preamble_quotes_fences_subject() {
        assert_eq!(tidy("Here is the rewrite:\n\nSee you at 5.", Style::Message), "See you at 5.");
        assert_eq!(tidy("\"See you at 5.\"", Style::Message), "See you at 5.");
        assert_eq!(tidy("```\nSee you at 5.\n```", Style::Paraphrase), "See you at 5.");
        assert_eq!(
            tidy("Subject: Friday\n\nHi,\nSee you at 5.", Style::Email),
            "Hi,\nSee you at 5."
        );
        assert_eq!(tidy("Subject: Friday\nbody", Style::Paraphrase), "Subject: Friday\nbody");
        assert_eq!(tidy("\"A\" and \"B\"", Style::Formal), "\"A\" and \"B\"");
        assert_eq!(tidy("Sure, I can join at 5.\nSee you.", Style::Message), "Sure, I can join at 5.\nSee you.");
        assert_eq!(tidy("  \n", Style::Message), "");
    }
}

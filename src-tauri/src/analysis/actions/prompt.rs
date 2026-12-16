//! "Improve this prompt": turns a draft the user is about to send to an AI
//! into a clear prompt with Goal, Context, Requirements and Output sections.
//! It first asks up to three questions about details the draft leaves out;
//! the answers go into the rewrite, and a skipped question becomes a
//! `[placeholder]`.
//!
//! Where the text is decides whether this leads the suggestions: the message
//! box of an AI chat app or site (only text the user can still edit, never
//! the assistant's replies), or a drafting app or terminal when the text
//! reads like a request to an AI. Anywhere else it is the "As a prompt" chip.

use super::{readable, rewrite};
use crate::{
    analysis::{ActionId, Offer, Outcome, Style, pipeline::Job},
    platform::Context,
    services::{
        ai::{self, PromptAnswer, PromptQuestion},
        privacy,
        settings::Settings,
        signals::{self, listed},
    },
};
use regex::Regex;
use std::sync::LazyLock;

/// Where a selection was made, as far as prompts are concerned.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Place {
    /// The message box of an AI chat app or site.
    Chat,
    /// An app or site the user drafts prompts in (Notepad, Obsidian…).
    Draft,
    /// A terminal, where coding agents run. Its text can't be replaced.
    Terminal,
    #[default]
    Other,
}

const TERMINAL_EXES: [&str; 8] = [
    "windowsterminal.exe",
    "openconsole.exe",
    "conhost.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "wezterm-gui.exe",
    "alacritty.exe",
];

/// The sections of a rewritten prompt, in order.
const SECTIONS: [&str; 4] = ["Goal", "Context", "Requirements", "Output"];

pub const LABEL: &str = "Improve this prompt";

/// Where `context` came from. Pure.
pub fn place(context: &Context, settings: &Settings) -> Place {
    let exe = context.exe.to_lowercase();
    let site = context.site.to_lowercase();
    if signals::ai_chat(&exe, &site, &settings.ai_chats) {
        Place::Chat
    } else if TERMINAL_EXES.contains(&exe.as_str()) {
        Place::Terminal
    } else if settings.prompt_drafts.iter().any(|entry| listed(entry, &exe, &site)) {
        Place::Draft
    } else {
        Place::Other
    }
}

/// The prompt offer at `place`, or `None` when the usual rewrite fits
/// better. In a chat box it needs text the user can still edit (their
/// draft, not the assistant's reply); in a drafting app or a terminal it
/// needs text that reads like a request to an AI.
pub fn offer(place: Place, text: &str, replaceable: bool) -> Option<Offer> {
    let rank = match place {
        Place::Chat if replaceable => 95,
        // Below a real calendar event (90), above Summarize and Explain.
        Place::Draft | Place::Terminal if signals::reads_like_request(text) => 89,
        _ => return None,
    };
    Some(Offer {
        action: ActionId::Rewrite,
        label: LABEL.into(),
        detail: if replaceable {
            "Answer a question or two, then replace your draft with a clearer prompt."
        } else {
            "Answer a question or two, then copy a clearer prompt."
        }
        .into(),
        rank,
        style: Some(Style::Prompt),
    })
}

/// Output room for the rewrite: a prompt in sections is longer than its draft.
fn budget(text: &str) -> u32 {
    (text.chars().count() as u32 / 2 + 500).clamp(600, 1800)
}

/// The section a line heads, for headings such as "## Goal", "**Goal**" or "Goal:".
fn section(line: &str) -> Option<&'static str> {
    let name = line
        .trim()
        .trim_start_matches('#')
        .trim()
        .trim_matches('*')
        .trim()
        .trim_end_matches(':')
        .trim_matches('*')
        .trim();
    SECTIONS
        .iter()
        .copied()
        .find(|section| section.eq_ignore_ascii_case(name))
}

/// Cleans a rewritten prompt: what `rewrite::tidy` removes, anything before
/// the Goal heading (a "Here's your prompt" line), headings in one form
/// ("## Goal") and a closing offer to help further. Lines inside code
/// blocks are never touched.
fn tidy(text: &str) -> String {
    let text = rewrite::tidy(text, Style::Prompt);
    let mut fenced = false;
    let mut lines: Vec<(String, Option<&str>)> = Vec::new();
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            lines.push((line.to_owned(), None));
        } else {
            let heading = if fenced { None } else { section(line) };
            lines.push((line.to_owned(), heading));
        }
    }
    let start = lines
        .iter()
        .position(|(_, heading)| *heading == Some("Goal"))
        .unwrap_or(0);
    let mut kept: Vec<String> = lines
        .into_iter()
        .skip(start)
        .map(|(line, heading)| heading.map_or(line, |name| format!("## {name}")))
        .collect();
    const CHATTER: [&str; 4] = ["let me know", "i hope", "hope this", "feel free"];
    while let Some(last) = kept.last() {
        let lower = last.trim().to_lowercase();
        if lower.is_empty() || CHATTER.iter().any(|start| lower.starts_with(start)) {
            kept.pop();
        } else {
            break;
        }
    }
    kept.join("\n").trim().to_owned()
}

/// The tidied prompt opens with its Goal section and has something in it,
/// so the model rewrote the draft instead of answering it.
fn structured(text: &str) -> bool {
    let mut lines = text.lines();
    lines.next().is_some_and(|line| line == "## Goal")
        && lines.any(|line| readable(line) && section(line).is_none())
}

/// While streaming: the text so far is, or begins, a prompt that opens with
/// its Goal heading, so it can be shown as it arrives.
fn on_track(partial: &str) -> bool {
    const HEAD: &str = "## Goal";
    let start = partial.trim_start();
    if start.len() < HEAD.len() {
        HEAD.starts_with(start)
    } else {
        start.starts_with(HEAD)
    }
}

fn clip(text: &str, limit: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    privacy::scrub(&text).0.chars().take(limit).collect()
}

/// A question the user needn't be asked: about solving the task (what
/// causes it, how to fix it), which the assistant works out itself; about
/// which AI answers, which they already chose by writing there; or a
/// catch-all ("Any specific constraints?") that names no detail.
fn needless(question: &str) -> bool {
    let lower = question.to_lowercase();
    lower.starts_with("why ")
        || [
            "cause", "fix", "solve", "debug", "wrong with", "go wrong",
            "which ai", "what ai", "ai tool", "ai model", "chatbot", "which assistant",
        ]
        .iter()
        .any(|word| lower.contains(word))
        || ["any specific", "any other", "anything else", "any constraint", "any requirement"]
            .iter()
            .any(|catch_all| lower.contains(catch_all))
}

/// Answers that name the language to write in: the draft's own language
/// already says it.
fn names_a_language(options: &[String]) -> bool {
    const ENGLISH: [&str; 7] = ["english", "englisch", "anglais", "inglés", "ingles", "inglese", "inglês"];
    options.iter().any(|option| ENGLISH.contains(&option.trim().to_lowercase().as_str()))
}

/// A draft that already says a lot (25 words or more), or holds code or a
/// file path, is detailed enough: asking about it costs more than it adds.
fn detailed(draft: &str) -> bool {
    static PATH: LazyLock<Regex> =
        // A file name with a typical extension; ".js" is left out, since it
        // ends names like "Node.js" that aren't files.
        LazyLock::new(|| Regex::new(r"[\w.-]+[/\\][\w./\\-]*\.\w{1,6}\b|\b\w+\.(?:rs|py|ts|tsx|go|java|cs|cpp|rb|php|sql|json|ya?ml|toml|md)\b").unwrap());
    draft.split_whitespace().count() >= 25 || draft.contains("```") || PATH.is_match(draft)
}

/// The placeholder for a missing detail: "[audience]", or "[your answer]"
/// when it has no name.
fn placeholder(detail: &str) -> String {
    let name = detail
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
        .replace(['[', ']'], "");
    let name = ["the ", "a ", "an "]
        .iter()
        .find_map(|article| name.strip_prefix(article))
        .unwrap_or(&name)
        .chars()
        .take(40)
        .collect::<String>();
    format!("[{}]", if readable(&name) { name.trim() } else { "your answer" })
}

/// Does `text` (lowercase) say `phrase` as words of its own, not as part of
/// longer words? Answers shorter than four characters ("Yes", "No") are
/// too common to tell.
fn says(text: &str, phrase: &str) -> bool {
    let phrase = phrase.trim().to_lowercase();
    if phrase.chars().count() < 4 {
        return false;
    }
    text.match_indices(&phrase).any(|(at, found)| {
        let before = text[..at].chars().next_back();
        let after = text[at + found.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// At most three distinct questions of up to 120 characters about what the
/// user wants, each with up to four distinct short answers that aren't
/// questions themselves. Dropped: needless questions, questions about the
/// language to write in, and questions one of whose answers the draft
/// already says ("Who is it for? Manager" for "…for my manager").
pub fn tidy_questions(draft: &str, questions: Vec<PromptQuestion>) -> Vec<PromptQuestion> {
    let draft = draft.to_lowercase();
    let mut kept: Vec<PromptQuestion> = Vec::new();
    for asked in questions {
        let question = clip(&asked.question, 120);
        if !readable(&question)
            || needless(&question)
            || names_a_language(&asked.options)
            || kept.iter().any(|prior| prior.question.eq_ignore_ascii_case(&question))
            || asked.options.iter().any(|option| says(&draft, option))
        {
            continue;
        }
        let mut options: Vec<String> = Vec::new();
        for option in asked.options.iter().map(|option| clip(option, 120)) {
            if readable(&option)
                && !option.ends_with('?')
                && !options.contains(&option)
                && options.len() < 4
            {
                options.push(option);
            }
        }
        // A real gap has likely answers; one without any is filler.
        if options.len() < 2 {
            continue;
        }
        let detail = clip(&asked.detail, 40);
        kept.push(PromptQuestion { question, options, detail });
        if kept.len() == 3 {
            break;
        }
    }
    kept
}

/// The fenced code blocks of `text`, each with its fences.
fn code_blocks(text: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut open: Option<Vec<&str>> = None;
    for line in text.lines() {
        let fence = line.trim_start().starts_with("```");
        match (open.as_mut(), fence) {
            (None, true) => open = Some(vec![line]),
            (Some(lines), true) => {
                lines.push(line);
                blocks.push(lines.join("\n"));
                open = None;
            }
            (Some(lines), false) => lines.push(line),
            (None, false) => {}
        }
    }
    blocks
}

/// Code is copied, never paraphrased: puts back any code block of the draft
/// whose code the rewrite left out or changed, at the end of its Context
/// section (adding one after the Goal when there is none).
fn keep_code(draft: &str, prompt: &str) -> String {
    // Compared without whitespace: the code may sit indented under a bullet.
    let squash = |text: &str| text.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let squashed = squash(prompt);
    let missing: Vec<String> = code_blocks(draft)
        .into_iter()
        .filter(|block| {
            let lines: Vec<&str> = block.lines().collect();
            let body = squash(&lines[1..lines.len() - 1].join("\n"));
            !body.is_empty() && !squashed.contains(&body)
        })
        .collect();
    if missing.is_empty() {
        return prompt.to_owned();
    }
    in_context(prompt, &missing.join("\n\n"))
}

/// The questions the user skipped, as lines to fill in at the end of the
/// Context section ("- Who is it for? [audience]"), unless the prompt already
/// holds that placeholder. Placed in code, so the model can't word them away.
fn fill_gaps(prompt: &str, skipped: &[&PromptAnswer]) -> String {
    let lines: Vec<String> = skipped
        .iter()
        .filter(|answer| readable(&answer.question))
        .filter_map(|answer| {
            let gap = placeholder(&answer.detail);
            (!prompt.contains(&gap)).then(|| format!("- {} {gap}", answer.question.trim()))
        })
        .collect();
    if lines.is_empty() {
        return prompt.to_owned();
    }
    in_context(prompt, &lines.join("\n"))
}

/// Adds `block` at the end of the Context section, or as a new Context
/// section after the Goal when there is none.
fn in_context(prompt: &str, block: &str) -> String {
    let lines: Vec<&str> = prompt.lines().collect();
    let next_heading = |from: usize| {
        lines
            .iter()
            .skip(from)
            .position(|line| line.starts_with("## "))
            .map_or(lines.len(), |offset| from + offset)
    };
    let (at, heading) = match lines.iter().position(|line| *line == "## Context") {
        Some(context) => (next_heading(context + 1), false),
        None => (next_heading(1), true),
    };
    let mut out: Vec<String> = lines[..at].iter().map(|line| (*line).to_owned()).collect();
    while out.last().is_some_and(|line| line.trim().is_empty()) {
        out.pop();
    }
    out.push(String::new());
    if heading {
        out.push("## Context".to_owned());
    }
    out.push(block.to_owned());
    if at < lines.len() {
        out.push(String::new());
        out.extend(lines[at..].iter().map(|line| (*line).to_owned()));
    }
    out.join("\n")
}

/// The questions the user answered, one per line, as the rewrite reads
/// them. Skipped ones aren't sent: [`fill_gaps`] adds them afterwards.
fn answers_note(answers: &[&PromptAnswer]) -> String {
    answers
        .iter()
        .filter(|answer| readable(&answer.question) && readable(&answer.answer))
        .map(|answer| format!("- {} {}", answer.question.trim(), answer.answer.trim()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Asks about the draft's gaps first (unless the user already answered, or
/// the draft is detailed), then rewrites it into sections.
pub async fn run(job: &Job<'_>) -> Result<Outcome, String> {
    if !readable(&job.context.text) {
        return Err("Select the prompt you want to improve.".into());
    }
    let guidance = job.request.trim();
    let answers: &[PromptAnswer] = match job.answers {
        Some(answers) => answers,
        None if detailed(&job.context.text) => &[],
        None => {
            // A question step that fails just means no questions.
            let questions = ai::prompt_questions(job.settings, job.context, guidance)
                .await
                .map(|questions| tidy_questions(&job.context.text, questions))
                .unwrap_or_default();
            if !questions.is_empty() {
                return Ok(Outcome::Questions {
                    questions,
                    original: job.context.text.clone(),
                });
            }
            &[]
        }
    };
    let (answered, skipped): (Vec<&PromptAnswer>, Vec<&PromptAnswer>) =
        answers.iter().partition(|answer| readable(&answer.answer));
    let note = answers_note(&answered);
    let budget = budget(&job.context.text);
    let first = ai::improve_prompt(job.settings, job.context, guidance, &note, false, budget, |partial| {
        if on_track(partial) {
            job.host.stream(partial);
        }
    })
    .await?;
    let mut text = tidy(&first);
    if !structured(&text) {
        // Small models sometimes answer the draft instead of rewriting it.
        // The retry isn't streamed: the card can't take back what it showed.
        let again = ai::improve_prompt(job.settings, job.context, guidance, &note, true, budget, |_| {}).await?;
        text = tidy(&again);
        if !structured(&text) {
            return Err("The local model answered the prompt instead of rewriting it. Try again, or choose a larger text model in Settings.".into());
        }
    }
    let text = fill_gaps(&keep_code(&job.context.text, &text), &skipped);
    Ok(Outcome::Answer {
        text,
        replace: job.replaceable,
        original: Some(job.context.text.clone()),
        style: Some(Style::Prompt),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(exe: &str, site: &str) -> Context {
        Context {
            exe: exe.into(),
            site: site.into(),
            ..Default::default()
        }
    }

    #[test]
    fn places_come_from_the_app_the_site_and_settings() {
        let mut settings = Settings::default();
        assert_eq!(place(&from("Claude.exe", ""), &settings), Place::Chat);
        assert_eq!(place(&from("ChatGPT.exe", ""), &settings), Place::Chat);
        assert_eq!(place(&from("chrome.exe", "claude.ai/new"), &settings), Place::Chat);
        assert_eq!(place(&from("msedge.exe", "chatgpt.com/c/123"), &settings), Place::Chat);
        assert_eq!(place(&from("chrome.exe", "huggingface.co/chat/abc"), &settings), Place::Chat);
        assert_eq!(place(&from("chrome.exe", "huggingface.co/models"), &settings), Place::Other);
        assert_eq!(place(&from("chrome.exe", "mail.google.com/mail"), &settings), Place::Other);
        assert_eq!(place(&from("WindowsTerminal.exe", ""), &settings), Place::Terminal);
        assert_eq!(place(&from("Notepad.exe", ""), &settings), Place::Draft);
        assert_eq!(place(&from("Obsidian.exe", ""), &settings), Place::Draft);
        assert_eq!(place(&from("Notes.exe", ""), &settings), Place::Draft);
        assert_eq!(place(&from("chrome.exe", "notion.so/team/page"), &settings), Place::Draft);
        assert_eq!(place(&from("winword.exe", ""), &settings), Place::Other);
        settings.ai_chats = vec!["chat.example.test".into(), "MyAssistant.exe".into()];
        settings.prompt_drafts.clear();
        assert_eq!(place(&from("chrome.exe", "chat.example.test/x"), &settings), Place::Chat);
        assert_eq!(place(&from("myassistant.exe", ""), &settings), Place::Chat);
        assert_eq!(place(&from("Notepad.exe", ""), &settings), Place::Other);
    }

    #[test]
    fn chat_boxes_offer_it_for_drafts_and_elsewhere_for_requests() {
        let request = "write a cover letter for a junior data analyst job";
        let draft = offer(Place::Chat, "hi", true).unwrap();
        assert_eq!((draft.label.as_str(), draft.rank, draft.style), (LABEL, 95, Some(Style::Prompt)));
        assert!(draft.detail.contains("replace"));
        // The assistant's reply can't be edited: no prompt offer.
        assert!(offer(Place::Chat, request, false).is_none());
        let notepad = offer(Place::Draft, request, true).unwrap();
        assert_eq!(notepad.rank, 89);
        assert!(offer(Place::Draft, "Buy milk, eggs and bread tomorrow", true).is_none());
        let terminal = offer(Place::Terminal, request, false).unwrap();
        assert!(!terminal.detail.contains("replace"));
        assert!(offer(Place::Other, request, true).is_none());
    }

    #[test]
    fn tidy_keeps_the_prompt_from_its_goal_and_normalizes_headings() {
        let raw = "Improved prompt:\n\n**Goal**\nWrite a haiku about rain.\n\nRequirements:\n- 5-7-5 syllables\n\n```python\n# Output\nprint(1)\n```\n\nLet me know if you want changes!";
        assert_eq!(
            tidy(raw),
            "## Goal\nWrite a haiku about rain.\n\n## Requirements\n- 5-7-5 syllables\n\n```python\n# Output\nprint(1)\n```"
        );
        assert!(structured(&tidy(raw)));
        // An answer to the draft has no Goal section.
        let answered = tidy("Rain on the window,\nsoft drums on a quiet roof,\nthe street exhales.");
        assert!(!structured(&answered));
        assert!(!structured("## Goal\n\n## Output"));
    }

    #[test]
    fn only_a_prompt_that_opens_with_its_goal_streams() {
        assert!(on_track(""));
        assert!(on_track("## Go"));
        assert!(on_track("\n## Goal\nWrite"));
        assert!(!on_track("Rain on the"));
        assert!(!on_track("# Goal"));
    }

    fn asked(question: &str, options: &[&str]) -> PromptQuestion {
        PromptQuestion {
            question: question.into(),
            options: options.iter().map(|&option| option.into()).collect(),
            ..Default::default()
        }
    }

    fn answer(question: &str, reply: &str, detail: &str) -> PromptAnswer {
        PromptAnswer { question: question.into(), answer: reply.into(), detail: detail.into() }
    }

    #[test]
    fn questions_are_few_short_and_distinct() {
        let long = "word ".repeat(60);
        let mut first = asked("Who is it for?", &["Beginners", "Beginners", "Experts", " "]);
        first.detail = "  the  audience ".into();
        let questions = tidy_questions("", vec![
            first,
            asked("  ", &[]),
            asked(&long, &["a", "b", "c", "d", "e"]),
            asked("Any deadline?", &["Today"]),
            asked("How long?", &["Short", "Long"]),
            asked("Which format?", &["List", "Table"]),
        ]);
        assert_eq!(questions.len(), 3);
        assert_eq!(questions[0].options, ["Beginners", "Experts"]);
        assert_eq!(questions[0].detail, "the audience");
        assert_eq!(questions[1].question.chars().count(), 120);
        assert_eq!(questions[1].options.len(), 4);
        assert_eq!(questions[2].question, "How long?");
    }

    #[test]
    fn only_answered_questions_reach_the_model() {
        let (given, skipped) = (answer("Who is it for?", "Beginners", "audience"), answer("How long?", " ", "length"));
        assert_eq!(answers_note(&[&given, &skipped]), "- Who is it for? Beginners");
        assert!(answers_note(&[]).is_empty());
    }

    #[test]
    fn skipped_questions_become_placeholders_in_context() {
        let length = answer("How long should it be?", "", "the length");
        let audience = answer("Who is it for?", "", "audience");
        let unnamed = answer("Any deadline?", "", "");
        assert_eq!(
            fill_gaps("## Goal\nWrite a post.\n\n## Output\n- A post.", &[&length, &unnamed]),
            "## Goal\nWrite a post.\n\n## Context\n- How long should it be? [length]\n- Any deadline? [your answer]\n\n## Output\n- A post."
        );
        assert_eq!(
            fill_gaps("## Goal\nWrite a post.\n\n## Context\n- For [audience].", &[&audience, &length]),
            "## Goal\nWrite a post.\n\n## Context\n- For [audience].\n\n- How long should it be? [length]"
        );
        assert_eq!(fill_gaps("## Goal\nX.", &[]), "## Goal\nX.");
        assert_eq!(placeholder("[Target Job]"), "[target job]");
    }

    #[test]
    fn detailed_drafts_need_no_questions() {
        assert!(!detailed("write a blog post about our new offline mode feature"));
        assert!(!detailed("regex for uk postcodes"));
        assert!(detailed("the login form in src/auth/LoginForm.tsx throws when I submit it"));
        assert!(detailed("why is main.py slow"));
        assert!(!detailed("write a tutorial about Node.js streams"));
        assert!(detailed("explain this\n```\nlet x = 1;\n```"));
        assert!(detailed(&"word ".repeat(25)));
    }

    #[test]
    fn questions_about_solving_the_task_are_dropped() {
        let questions = tidy_questions("summarize the thread", vec![
            asked("Why does the function return None?", &[]),
            asked("What could cause 'email' to be undefined?", &[]),
            asked("How can the function be fixed?", &[]),
            asked("Which AI tool should I use?", &["Gemini", "ChatGPT"]),
            asked("What language should the summary be in?", &["English", "Spanish"]),
            asked("Who will read the summary?", &["Who will read the summary?", "My manager", "The team"]),
            asked("who will read the summary?", &[]),
            asked("Which Python version?", &["Is it 3.12?", "3.12", "3.8"]),
        ]);
        assert_eq!(
            questions,
            [asked("Who will read the summary?", &["My manager", "The team"]), asked("Which Python version?", &["3.12", "3.8"])]
        );
    }

    #[test]
    fn questions_the_draft_already_answers_are_dropped() {
        let draft = "Summarize this thread for my Manager in 3 bullet points, no jokes";
        let questions = tidy_questions(draft, vec![
            asked("Who is it for?", &["Manager", "Team"]),
            asked("Which format?", &["3 bullet points", "Prose"]),
            asked("Any tone?", &["No", "Formal"]),
            asked("For which team?", &["Managers", "Sales"]),
            asked("Any specific constraints?", &["None", "Formal"]),
            asked("How long?", &["Short", "Long"]),
        ]);
        let kept: Vec<&str> = questions.iter().map(|asked| asked.question.as_str()).collect();
        // "No" is too common to count, and "Managers" isn't "manager".
        assert_eq!(kept, ["Any tone?", "For which team?", "How long?"]);
    }

    #[test]
    fn code_the_rewrite_left_out_is_put_back_in_context() {
        let draft = "why does this return None?\n```python\ndef find(xs, t):\n    return x\n```";
        assert_eq!(
            keep_code(draft, "## Goal\nExplain it.\n\n## Context\n- The function `find`.\n\n## Output\n- Short."),
            "## Goal\nExplain it.\n\n## Context\n- The function `find`.\n\n```python\ndef find(xs, t):\n    return x\n```\n\n## Output\n- Short."
        );
        assert_eq!(
            keep_code(draft, "## Goal\nExplain it.\n\n## Output\n- Short."),
            "## Goal\nExplain it.\n\n## Context\n```python\ndef find(xs, t):\n    return x\n```\n\n## Output\n- Short."
        );
        assert_eq!(
            keep_code(draft, "## Goal\nExplain it."),
            "## Goal\nExplain it.\n\n## Context\n```python\ndef find(xs, t):\n    return x\n```"
        );
        let kept = "## Goal\nExplain it.\n\n## Context\n```py\ndef find(xs, t):\n    return x\n```";
        assert_eq!(keep_code(draft, kept), kept);
        let indented = "## Goal\nExplain it.\n\n## Context\n- The code:\n  ```python\n  def find(xs, t):\n      return x\n  ```";
        assert_eq!(keep_code(draft, indented), indented);
        assert_eq!(keep_code("no code here", "## Goal\nX."), "## Goal\nX.");
    }

    #[test]
    fn the_budget_grows_with_the_draft() {
        assert_eq!(budget("short"), 600);
        assert!(budget(&"x".repeat(1000)) > budget(&"x".repeat(400)));
        assert_eq!(budget(&"x".repeat(100_000)), 1800);
    }

    /// A draft from `tests/fixtures/prompt/drafts.json`: where it was
    /// written, what the rewrite must keep, and whether it is complete enough
    /// that no question should be needed.
    #[derive(serde::Deserialize)]
    struct Fixture {
        id: String,
        draft: String,
        exe: String,
        site: String,
        keep: Vec<String>,
        complete: bool,
    }

    fn fixtures() -> Vec<Fixture> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("prompt")
            .join("drafts.json");
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn fixture_context(fixture: &Fixture) -> Context {
        Context {
            text: fixture.draft.clone(),
            exe: fixture.exe.clone(),
            site: fixture.site.clone(),
            title: "New chat".into(),
            ..Default::default()
        }
    }

    #[test]
    fn prompt_fixtures_are_valid() {
        let fixtures = fixtures();
        assert!(fixtures.len() >= 8);
        let settings = Settings::default();
        for fixture in &fixtures {
            // Each was written where prompts are written.
            assert_ne!(place(&fixture_context(fixture), &settings), Place::Other, "{}", fixture.id);
            for kept in &fixture.keep {
                assert!(fixture.draft.contains(kept.as_str()), "{}: {kept}", fixture.id);
            }
        }
    }

    fn eval_job<'a>(
        host: &'a dyn crate::analysis::JobHost,
        settings: &'a Settings,
        context: &'a Context,
        answers: Option<&'a [PromptAnswer]>,
    ) -> Job<'a> {
        Job {
            host,
            settings,
            context,
            request: "",
            image: None,
            replaceable: true,
            preview: None,
            style: Some(Style::Prompt),
            answers,
        }
    }

    /// Runs each fixture draft through the real rewrite with the local model:
    /// the questions first, then the rewrite with every question skipped.
    /// Every draft must be rewritten, not answered; the rest is reported.
    /// `CLICKIEE_EVAL_MODEL` picks the text model (default `qwen3:8b`).
    #[tokio::test]
    #[ignore = "needs local Ollama"]
    async fn prompt_eval_live() {
        let model = std::env::var("CLICKIEE_EVAL_MODEL").unwrap_or_else(|_| "qwen3:8b".into());
        let settings = Settings { text_model: model.clone(), ..Settings::default() };
        let host = crate::analysis::pipeline::Quiet;
        let fixtures = fixtures();
        let (mut rewritten, mut kept, mut keep_total) = (0, 0, 0);
        let (mut quiet, mut complete, mut placeheld, mut skipped) = (0, 0, 0, 0);
        let (mut asked_vague, mut vague) = (0, 0);
        for fixture in &fixtures {
            let context = fixture_context(fixture);
            let started = std::time::Instant::now();
            let (questions, outcome) = match run(&eval_job(&host, &settings, &context, None)).await {
                Ok(Outcome::Questions { questions, .. }) => {
                    let answers: Vec<PromptAnswer> = questions
                        .iter()
                        .map(|asked| PromptAnswer {
                            question: asked.question.clone(),
                            answer: String::new(),
                            detail: asked.detail.clone(),
                        })
                        .collect();
                    let outcome = run(&eval_job(&host, &settings, &context, Some(&answers))).await;
                    (questions, outcome)
                }
                other => (Vec::new(), other),
            };
            let elapsed = started.elapsed().as_millis();
            assert!(questions.len() <= 3, "{}: {} questions", fixture.id, questions.len());
            if fixture.complete {
                complete += 1;
                quiet += usize::from(questions.is_empty());
            } else {
                vague += 1;
                asked_vague += usize::from(!questions.is_empty());
            }
            let text = match outcome {
                Ok(Outcome::Answer { text, .. }) => text,
                Ok(_) => "(not a rewrite)".to_owned(),
                Err(error) => format!("(failed: {error})"),
            };
            let ok = structured(&text);
            rewritten += usize::from(ok);
            let lower = text.to_lowercase();
            let found = fixture.keep.iter().filter(|token| lower.contains(&token.to_lowercase())).count();
            kept += found;
            keep_total += fixture.keep.len();
            let placeholders = if questions.is_empty() {
                "-"
            } else {
                skipped += 1;
                let held = text.contains('[') && text.contains(']');
                placeheld += usize::from(held);
                if held { "yes" } else { "no" }
            };
            println!(
                "{:<20} questions {}  rewrite {}  kept {found}/{}  placeholders {placeholders}  {elapsed} ms",
                fixture.id,
                questions.len(),
                if ok { "ok" } else { "ANSWERED" },
                fixture.keep.len(),
            );
            for asked in &questions {
                println!("    ? {}  [{}]", asked.question, asked.options.join(" | "));
            }
            for line in text.lines().take(14) {
                println!("    | {line}");
            }
        }
        println!(
            "model {model}  rewrites {rewritten}/{}  kept {kept}/{keep_total}  complete drafts asked nothing {quiet}/{complete}  vague drafts asked something {asked_vague}/{vague}  skipped questions became placeholders {placeheld}/{skipped}",
            fixtures.len()
        );
        assert_eq!(rewritten, fixtures.len(), "some drafts were answered instead of rewritten");
    }
}

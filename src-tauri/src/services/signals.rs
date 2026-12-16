//! Cheap, local text heuristics used to rank suggestions instantly, before
//! (or instead of) asking a model.

use super::privacy;
use regex::Regex;
use std::sync::LazyLock;

/// AI chat apps, by executable. Settings → Prompts adds more.
const CHAT_EXES: [&str; 6] = [
    "claude.exe",
    "chatgpt.exe",
    "codex.exe",
    "copilot.exe",
    "m365copilot.exe",
    "perplexity.exe",
];

/// AI chat sites: a host (with its subdomains) or a host and path prefix.
const CHAT_SITES: [&str; 12] = [
    "chatgpt.com",
    "chat.openai.com",
    "claude.ai",
    "gemini.google.com",
    "aistudio.google.com",
    "copilot.microsoft.com",
    "perplexity.ai",
    "chat.mistral.ai",
    "chat.deepseek.com",
    "grok.com",
    "poe.com",
    "huggingface.co/chat",
];

/// Does `site` ("host/path", lowercase) match a listed host, or host plus path?
pub fn on_site(site: &str, list: &[&str]) -> bool {
    let host = privacy::host(site);
    list.iter().any(|entry| {
        if entry.contains('/') {
            site.starts_with(entry)
        } else {
            host == *entry || host.ends_with(&format!(".{entry}"))
        }
    })
}

/// Does a Settings entry (`name.exe`, a host, or a host and path) name this
/// app or site? `exe` and `site` are lowercase.
pub fn listed(entry: &str, exe: &str, site: &str) -> bool {
    let entry = entry.trim().to_lowercase();
    if entry.is_empty() {
        false
    } else if entry.ends_with(".exe") {
        entry == exe
    } else {
        !site.is_empty() && on_site(site, &[entry.as_str()])
    }
}

/// Is this app or site (`site` as `privacy::site` writes it) an AI chat,
/// built in or one of `extra`, where what the user types is a prompt?
pub fn ai_chat(exe: &str, site: &str, extra: &[String]) -> bool {
    let (exe, site) = (exe.to_lowercase(), site.to_lowercase());
    CHAT_EXES.contains(&exe.as_str())
        || (!site.is_empty() && on_site(&site, &CHAT_SITES))
        || extra.iter().any(|entry| listed(entry, &exe, &site))
}

const MONTH: &str = r"(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?";

static DATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?ix)\b(today|tomorrow|(?:mon|tues|wednes|thurs|fri|satur|sun)day|\d{{4}}-\d{{2}}-\d{{2}}|\d{{1,2}}/\d{{1,2}}(?:/\d{{2,4}})?|{MONTH}\s+\d{{1,2}}(?:st|nd|rd|th)?(?:,?\s+\d{{4}})?|\d{{1,2}}(?:st|nd|rd|th)?\s+{MONTH}(?:\s+\d{{4}})?)\b"
    ))
    .unwrap()
});
static TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)\b(\d{1,2}\s?:\s?\d{2}(?:\s*[ap]\.?m\.?)?|\d{1,2}\s*[ap]\.?m\.?|noon|midnight)",
    )
    .unwrap()
});

/// A quoted time of day or explicit all-day wording can support a model draft.
/// A day of the month, even if it happens to be a valid hour, cannot.
pub fn scheduling_time(text: &str) -> bool {
    static OTHER: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r"(?ix)\b(?:all[\s-]day|at\s+(?:\d{1,2}|one|two|three|four|five|six|seven|eight|nine|ten|eleven|twelve)|o['’]clock|half\s+past|quarter\s+(?:past|to))\b|\d{1,2}\s*(?:h(?:eures?)?\b|時|时|點|点)|全天|終日|ganztägig|toute\s+la\s+journée|todo\s+el\s+día"
    ).unwrap());
    TIME.is_match(text) || OTHER.is_match(text)
}

/// The text proposes or lists a concrete event: an event word plus a date
/// or time, or a schedule (several dates and several times, as in a table).
pub fn mentions_event(text: &str) -> bool {
    static EVENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(lets meet|let['’]s meet|meet(?:ing)?|appointment|schedule|reschedule|book|interview|calendar invite|call|lunch|dinner|sync|workshop|training|session|class|lecture|tutorial|seminar|webinar|rehearsal|dry run|exam|deadline|conference|talk|event)s?\b").unwrap()
    });
    let when = DATE.is_match(text) || TIME.is_match(text);
    static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:assignment|homework|quiz|assessment|coursework|essay|problem set|submission)s?\b").unwrap());
    static DUE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:due|deadline|submit by)\b").unwrap());
    (ASSIGNMENT.is_match(text) && DUE.is_match(text) && DATE.is_match(text))
        || (EVENT.is_match(text) && when)
        || (DATE.find_iter(text).take(2).count() >= 2 && TIME.find_iter(text).take(2).count() >= 2)
}

/// Most lines look like code or markup rather than prose.
pub fn code_like(text: &str) -> bool {
    let (mut lines, mut code) = (0, 0);
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        lines += 1;
        let total = line.chars().count();
        let plain = line
            .chars()
            .filter(|c| c.is_alphanumeric() || c.is_whitespace())
            .count();
        if plain * 10 < total * 8 {
            code += 1;
        }
    }
    lines > 0 && code * 10 > lines * 4
}

/// The text reads like a request to an AI assistant rather than a note to
/// self. It needs two of: an instruction as the first word ("Write…",
/// "Refactor…"), something a model is asked to make or fix (code, an essay,
/// a summary…) and a question word. Asking the assistant directly ("can
/// you…", "I want you to…", "help me…", "act as…") counts as two. Terse
/// notes such as "Fix the sink before Friday" and code don't qualify.
pub fn reads_like_request(text: &str) -> bool {
    static OPENER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^[^\p{L}\p{N}]*(?:please\s+)?(?:write|rewrite|draft|create|generate|build|design|implement|refactor|debug|fix|explain|summari[sz]e|translate|review|analy[sz]e|compare|list|plan|suggest|improve|optimi[sz]e|convert|outline|brainstorm|research|proofread|edit|make|add|update|find|describe|turn|tell\s+me|show\s+me|teach\s+me|give\s+me|act\s+as|pretend|imagine)\b").unwrap()
    });
    static ASK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:can|could|would|will)\s+you\b|\bi\s+(?:want|need|would\s+like)\s+(?:you\s+to|to|a|an|some)\b|\bhelp\s+(?:me|us)\b|\bact\s+as\b|\byou\s+are\s+an?\b|\byour\s+task\b|\bwhat(?:'s|\s+is)\s+the\s+best\s+way\b").unwrap()
    });
    static TASK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:code|function|method|class|script|program|query|regex|bug|error|tests?|component|endpoint|api|app|website|essay|email|letter|post|tweet|article|blog|story|poem|song|summary|outline|table|chart|examples?|steps|report|resume|cv|explanation|description|prompt|recipe|slides?|presentation|document|spec)\b").unwrap()
    });
    static QUESTION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\?|\b(?:how|why|what|which|whether)\b").unwrap());
    if text.split_whitespace().count() < 5 || code_like(text) {
        return false;
    }
    let first = text.lines().find(|line| !line.trim().is_empty()).unwrap_or_default();
    let score = 2 * u8::from(ASK.is_match(text))
        + u8::from(OPENER.is_match(first))
        + u8::from(TASK.is_match(text))
        + u8::from(QUESTION.is_match(text));
    score >= 2
}

/// The text is probably not English. It needs positive evidence: mostly
/// non-Latin script, or function words of another language outnumbering
/// English ones, or accented letters with no English function words. Jargon
/// without filler words ("idempotent operation identifiers") stays English.
pub fn looks_foreign(text: &str) -> bool {
    let letters: Vec<char> = text.chars().filter(|ch| ch.is_alphabetic()).collect();
    if letters.len() < 2 {
        return false;
    }
    let non_latin = letters
        .iter()
        .filter(|ch| !ch.is_ascii() && !matches!(ch, 'À'..='ɏ'))
        .count();
    if non_latin * 10 >= letters.len() * 3 {
        return true;
    }
    const ENGLISH: [&str; 32] = [
        "the", "and", "is", "are", "to", "of", "a", "an", "in", "for", "on", "with", "you", "it",
        "this", "that", "we", "i", "be", "at", "by", "or", "not", "have", "will", "can", "my",
        "your", "our", "from", "was", "do",
    ];
    // French, Spanish, German, Italian, Portuguese and Dutch function words
    // that are not also common English words.
    const OTHER: [&str; 60] = [
        "le", "la", "les", "des", "du", "et", "est", "une", "nous", "vous", "pour", "avec", "dans",
        "sur", "pas", "qui", "el", "los", "las", "que", "y", "es", "una", "por", "con", "para",
        "como", "pero", "der", "die", "das", "und", "ist", "nicht", "ein", "eine", "mit", "für",
        "zu", "auf", "sie", "wir", "il", "di", "che", "sono", "della", "per", "um", "uma", "não",
        "het", "een", "van", "niet", "ik", "je", "ze", "uns", "morgen",
    ];
    let words: Vec<String> = text
        .split(|ch: char| !ch.is_alphanumeric() && ch != '\'')
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect();
    let english = words
        .iter()
        .filter(|word| ENGLISH.contains(&word.as_str()))
        .count();
    let other = words
        .iter()
        .filter(|word| OTHER.contains(&word.as_str()))
        .count();
    let accented = letters.iter().any(|ch| !ch.is_ascii());
    (other > english) || (accented && english == 0 && words.len() >= 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_need_both_an_occasion_and_a_time() {
        assert!(mentions_event("Let's meet Tuesday at 3 PM"));
        assert!(!mentions_event("Meeting agenda"));
        assert!(!mentions_event("Invoice dated 2026-11-30"));
        assert!(mentions_event(
            "Basic GitHub Workshop 14 APR 2027 (18:00 - 22:00)"
        ));
        assert!(mentions_event("Dry Run #1 02 APR 2027"));
        assert!(mentions_event("Team meeting April 3, 2027 at 9am"));
        // A schedule needs no event word.
        assert!(mentions_event(
            "| 1 | OBS setup | 02 APR 2027 (18:00 - 22:00) |\n| 2 | Run-through | 6 APR 2027 (18:00 - 22:00) |"
        ));
        assert!(!mentions_event("Version 2.17 released on 02 APR 2027"));
    }

    #[test]
    fn requests_to_an_assistant_are_told_from_notes_to_self() {
        for request in [
            "Write a poem about rain in spring",
            "Can you help me fix this login bug?",
            "explain how DNS works in simple terms for a beginner",
            "I need a python script that renames all files in a folder by date",
            "Summarize this article for me please",
            "refactor the auth module to use the new token service and add tests",
            "> fix the failing tests in the auth module",
            "Act as a strict reviewer and go through my cover letter",
        ] {
            assert!(reads_like_request(request), "{request}");
        }
        for note in [
            "Buy milk, eggs and bread tomorrow",
            "Fix the sink before Friday",
            "Call the dentist about the appointment on Friday",
            "Meeting notes: discussed budget, next steps are hiring and the Q3 plan",
            "The quarterly report is due Friday and needs a summary of sales",
            "git commit -m 'fix login bug'",
            "fn main() {\n    let x = vec![1, 2];\n    println!(\"{x:?}\");\n}",
            "write it",
        ] {
            assert!(!reads_like_request(note), "{note}");
        }
    }

    #[test]
    fn ai_chats_are_known_by_app_and_site() {
        assert!(ai_chat("Claude.exe", "", &[]));
        assert!(ai_chat("chrome.exe", "claude.ai/new", &[]));
        assert!(ai_chat("msedge.exe", "chatgpt.com/c/123", &[]));
        assert!(ai_chat("chrome.exe", "huggingface.co/chat/abc", &[]));
        assert!(!ai_chat("chrome.exe", "huggingface.co/models", &[]));
        assert!(!ai_chat("chrome.exe", "mail.google.com/mail", &[]));
        assert!(!ai_chat("notepad.exe", "", &[]));
        let extra = ["chat.example.test".to_owned(), "MyAssistant.exe".to_owned()];
        assert!(ai_chat("chrome.exe", "chat.example.test/x", &extra));
        assert!(ai_chat("myassistant.exe", "", &extra));
        assert!(!ai_chat("chrome.exe", "example.test", &extra));
    }

    #[test]
    fn code_is_told_from_prose() {
        assert!(code_like("fn main() {\n    let x = vec![1, 2];\n    println!(\"{x:?}\");\n}"));
        assert!(code_like("<div class=\"a\"><span>{x}</span></div>"));
        assert!(!code_like("Can we move the review to Thursday? I need more time."));
        assert!(!code_like(""));
    }

    #[test]
    fn foreign_text_is_detected_without_flagging_short_english() {
        assert!(looks_foreign("Nous devons réviser le budget avant jeudi."));
        assert!(looks_foreign("会議は金曜日の午後です"));
        assert!(!looks_foreign("Lunch with Sam on Friday"));
        assert!(!looks_foreign("Settings page"));
        assert!(!looks_foreign(
            "deployment pipeline uses idempotent operation identifiers."
        ));
        assert!(!looks_foreign("Die Hard is on tonight at the cinema"));
        assert!(looks_foreign(
            "Wir treffen uns morgen und besprechen das Budget"
        ));
        assert!(looks_foreign("réviser budget"));
        assert!(!looks_foreign("x"));
    }
}

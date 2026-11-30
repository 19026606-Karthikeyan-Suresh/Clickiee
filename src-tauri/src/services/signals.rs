//! Cheap, local text heuristics used to rank suggestions instantly, before
//! (or instead of) asking a model.

use regex::Regex;
use std::sync::LazyLock;

/// The text proposes a concrete meeting: an event word plus a date or time.
pub fn mentions_event(text: &str) -> bool {
    static EVENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(lets meet|let['’]s meet|meet(?:ing)?|appointment|schedule|reschedule|book|interview|calendar invite|call|lunch|dinner|sync)\b").unwrap()
    });
    static WHEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?ix)\b(today|tomorrow|(?:mon|tues|wednes|thurs|fri|satur|sun)day|\d{4}-\d{2}-\d{2}|\d{1,2}/\d{1,2}(?:/\d{2,4})?|(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?\s+\d{1,2}|\d{1,2}:\d{2}(?:\s*[ap]\.?m\.?)?|\d{1,2}\s*[ap]\.?m\.?|noon|midnight)\b").unwrap()
    });
    EVENT.is_match(text) && WHEN.is_match(text)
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
    let english = words.iter().filter(|word| ENGLISH.contains(&word.as_str())).count();
    let other = words.iter().filter(|word| OTHER.contains(&word.as_str())).count();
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
    }

    #[test]
    fn foreign_text_is_detected_without_flagging_short_english() {
        assert!(looks_foreign("Nous devons réviser le budget avant jeudi."));
        assert!(looks_foreign("会議は金曜日の午後です"));
        assert!(!looks_foreign("Lunch with Sam on Friday"));
        assert!(!looks_foreign("Settings page"));
        assert!(!looks_foreign("deployment pipeline uses idempotent operation identifiers."));
        assert!(!looks_foreign("Die Hard is on tonight at the cinema"));
        assert!(looks_foreign("Wir treffen uns morgen und besprechen das Budget"));
        assert!(looks_foreign("réviser budget"));
        assert!(!looks_foreign("x"));
    }
}

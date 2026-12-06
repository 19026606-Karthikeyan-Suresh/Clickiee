//! A single assignment detail page commonly places its title and due time in separate cards.
use super::{calendar::{Draft, wall}, privacy};
use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, NaiveTime, Offset, TimeZone, Utc};
use chrono_tz::Tz;
use regex::Regex;
use std::sync::LazyLock;

static HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:graded |practice |peer[- ]graded )?(?:assignment|quiz|assessment|homework)$").unwrap()
});
static DUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        // An icon glyph before the word may be read by OCR as one or two characters.
        r"(?ix)^(?:\W*|\S{1,2}\s+)due(?:\s+date)?\s*:?\s+(?:on\s+)?",
        // ASCII digits only: the offset is sliced by byte position below.
        r"(?<day>[a-z]+\s+[0-9]{1,2}|[0-9]{1,2}\s+[a-z]+)(?:,?\s+(?<year>[0-9]{4}))?",
        r"[,\s]+(?:at\s+)?(?<clock>[0-9]{1,2}(?::[0-9]{2})?\s*(?:am|pm)|[0-9]{1,2}:[0-9]{2})",
        r"(?:\s*(?:UTC|GMT)?(?<offset>[+-][0-9]{2}(?::?[0-9]{2})?))?\s*$"
    )).unwrap()
});
static ICON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:\W+|\S{1,2}\s+)").unwrap());
/// Lines that are safe to copy into the event notes, in the order they are listed here.
static DETAILS: LazyLock<[Regex; 4]> = LazyLock::new(|| {
    [
        r"(?i)^(?:unlimited|[0-9]{1,2}) attempts?$",
        r"(?i)^you must complete this .{0,40} to pass the course\.?$",
        r"(?i)^(?:time limit:?\s*)?[0-9]{1,3}\s*(?:min|mins|minutes|h|hours?)$",
        r"(?i)^[0-9]{1,3}(?:\.[0-9]+)?%\s+of\s+(?:your\s+)?(?:final\s+)?grade$",
    ].map(|pattern| Regex::new(pattern).unwrap())
});

/// An assignment deadline read from a page, before page context is added.
#[derive(Clone, Debug)]
pub struct Deadline {
    /// The event as read, with the local reminder offered.
    pub draft: Draft,
    /// The assignment's name without " due".
    pub name: String,
    /// The page's kind line, such as "Graded Assignment".
    pub kind: String,
    /// Recognized detail lines (attempts, requirement, time limit, weight).
    pub details: Vec<String>,
}

fn details(lines: &[&str]) -> Vec<String> {
    let mut found = Vec::new();
    for (index, pattern) in DETAILS.iter().enumerate() {
        // OCR reads an icon beside a line as one or two stray characters.
        let Some(line) = lines.iter().find_map(|line| {
            let bare = ICON.replace(line, "");
            [*line, bare.as_ref()].into_iter().find(|text| pattern.is_match(text)).map(str::to_owned)
        }) else { continue };
        let text = if index == 1 { "Required to pass" } else { line.as_str() };
        let text: String = privacy::scrub(text).0.chars().take(80).collect();
        if !found.contains(&text) { found.push(text); }
    }
    found.truncate(4);
    found
}

/// Only take this shortcut for an identifiable detail page with a single deadline.
/// Other layouts and date expressions go through the normal model extraction.
pub fn from_page(text: &str, zone: Tz, now: DateTime<Utc>) -> Option<Deadline> {
    let lines: Vec<_> = text.lines().map(str::trim).filter(|s| !s.is_empty()).collect();
    let mut headers = lines.iter().enumerate().filter(|(_, s)| HEADER.is_match(s));
    let (index, kind) = headers.next()?;
    let title = *lines.get(index + 1)?;
    if headers.next().is_some() || title.len() > 300 || !title.chars().any(char::is_alphabetic)
        || title.eq_ignore_ascii_case("Start assignment") || DUE.is_match(title) {
        return None;
    }
    let mut dates = lines.iter().filter_map(|s| DUE.captures(s));
    let date = dates.next()?;
    if dates.next().is_some() { return None; }
    let offset = if let Some(raw) = date.name("offset") {
        let compact = raw.as_str().replace(':', "");
        let hours: i32 = compact.get(1..3)?.parse().ok()?;
        let minutes: i32 = compact.get(3..).filter(|m| !m.is_empty()).unwrap_or("0").parse().ok()?;
        if minutes >= 60 || hours > 14 { return None; }
        let sign = if compact.starts_with('-') { -1 } else { 1 };
        Some(FixedOffset::east_opt(sign * (hours * 3600 + minutes * 60))?)
    } else { None };
    let today = now.with_timezone(&offset.unwrap_or_else(|| now.with_timezone(&zone).offset().fix())).date_naive();
    let clock = date["clock"].replace(' ', "").to_ascii_uppercase();
    let time = ["%I:%M%p", "%I%p", "%H:%M"].iter().find_map(|fmt| NaiveTime::parse_from_str(&clock, fmt).ok())?;
    let printed_year = date.name("year").map(|m| m.as_str().parse::<i32>()).transpose().ok()?;
    let parse_day = |year| {
        let value = format!("{} {year}", &date["day"]);
        ["%b %d %Y", "%B %d %Y", "%d %b %Y", "%d %B %Y"].iter()
            .find_map(|fmt| NaiveDate::parse_from_str(&value, fmt).ok())
    };
    let day = if let Some(year) = printed_year { parse_day(year)? } else {
        (today.year()..=today.year()+8).filter_map(parse_day).find(|d| *d >= today)?
    };
    let local = day.and_time(time);
    let start = match offset {
        Some(offset) => offset.from_local_datetime(&local).single()?.to_utc(),
        None => zone.from_local_datetime(&local).single()?.to_utc(),
    };
    let name = title.strip_suffix(" due").or_else(|| title.strip_suffix(" Due")).unwrap_or(title).trim().to_owned();
    if name.is_empty() { return None; }
    Some(Deadline {
        draft: Draft {
            title: format!("{name} due"), start: wall(start, zone, false),
            end: wall(start + Duration::minutes(1), zone, false),
            all_day: false, time_zone: zone.name().into(), location: String::new(), notes: String::new(),
            assignment_reminder: Some(true), assumptions: Default::default(),
        },
        name,
        kind: (*kind).to_owned(),
        details: details(&lines),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARD: &str = "Graded Assignment\nTopic 1 checklist\nAssessment monitored for academic integrity and AI-usage. Privacy Notice\nStart assignment\nYou must complete this assignment in order to pass the course.\nReport an issue\nWhat to expect\nDue Dec 14, 10:00 PM +08\nUnlimited attempts";
    const SINGAPORE: Tz = chrono_tz::Asia::Singapore;

    fn now(text: &str) -> DateTime<Utc> { text.parse().unwrap() }

    #[test]
    fn reads_the_coursera_card() {
        let found = from_page(CARD, SINGAPORE, now("2026-12-06T00:00:00Z")).unwrap();
        assert_eq!(found.draft.title, "Topic 1 checklist due");
        assert_eq!(found.draft.start, "2026-12-14T22:00");
        assert_eq!(found.draft.end, "2026-12-14T22:01");
        assert_eq!(found.draft.assignment_reminder, Some(true));
        assert_eq!(found.name, "Topic 1 checklist");
        assert_eq!(found.kind, "Graded Assignment");
        assert_eq!(found.details, ["Unlimited attempts", "Required to pass"]);
    }

    #[test]
    fn icon_glyph_before_due_is_tolerated() {
        let text = CARD.replace("Due Dec 14", "E Due Dec 14");
        let found = from_page(&text, SINGAPORE, now("2026-12-06T00:00:00Z")).unwrap();
        assert_eq!(found.draft.start, "2026-12-14T22:00");
    }

    #[test]
    fn an_icon_before_a_detail_is_ignored() {
        let text = CARD.replace("Unlimited attempts", "@ Unlimited attempts");
        let found = from_page(&text, SINGAPORE, now("2026-12-06T00:00:00Z")).unwrap();
        assert_eq!(found.details, ["Unlimited attempts", "Required to pass"]);
    }

    #[test]
    fn yearless_date_rolls_to_next_year() {
        let found = from_page(CARD, SINGAPORE, now("2026-12-20T00:00:00Z")).unwrap();
        assert_eq!(found.draft.start, "2027-12-14T22:00");
    }

    #[test]
    fn printed_offset_overrides_zone() {
        let york = from_page(CARD, chrono_tz::America::New_York, now("2026-12-06T00:00:00Z")).unwrap();
        let (start, _) = york.draft.bounds().unwrap();
        assert_eq!(start, now("2026-12-14T14:00:00Z"));
    }

    #[test]
    fn rejects_two_due_lines() {
        let text = format!("{CARD}\nDue Dec 15, 10:00 PM +08");
        assert!(from_page(&text, SINGAPORE, now("2026-12-06T00:00:00Z")).is_none());
    }

    #[test]
    fn rejects_missing_header() {
        let text = CARD.replacen("Graded Assignment\n", "", 1);
        assert!(from_page(&text, SINGAPORE, now("2026-12-06T00:00:00Z")).is_none());
    }

    #[test]
    fn rejects_bad_offset_minutes() {
        let text = CARD.replace("+08", "+08:75");
        assert!(from_page(&text, SINGAPORE, now("2026-12-06T00:00:00Z")).is_none());
    }

    #[test]
    fn rejects_a_nonexistent_local_time() {
        let text = "Quiz\nWeek 1\nDue Mar 29, 1:30 AM";
        assert!(from_page(text, chrono_tz::Europe::London, now("2026-03-01T00:00:00Z")).is_none());
    }

    #[test]
    fn non_ascii_digits_are_rejected_without_panicking() {
        let offset = CARD.replace("+08", "+0\u{0668}");
        assert!(from_page(&offset, SINGAPORE, now("2026-12-06T00:00:00Z")).is_none());
        let day = CARD.replace("Dec 14", "Dec \u{0661}\u{0664}");
        assert!(from_page(&day, SINGAPORE, now("2026-12-06T00:00:00Z")).is_none());
    }

    #[test]
    fn rejects_the_start_button_as_a_title() {
        let text = CARD.replace("Topic 1 checklist", "Start assignment");
        assert!(from_page(&text, SINGAPORE, now("2026-12-06T00:00:00Z")).is_none());
    }
}

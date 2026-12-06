//! Recognize dated activity tables locally. A row's fields never use evidence
//! from another row. Other table shapes still go through general extraction.
use super::{
    ai::MAX_EVENTS,
    calendar::{Assumptions, Draft},
    privacy,
};
use crate::platform::{Rect, layout::GridCell};
use chrono::{NaiveDate, NaiveTime};
use regex::Regex;
use std::sync::LazyLock;

static DATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:\d{1,2}\s+[a-z]{3,9}\s+\d{4}|\d{4}-\d{2}-\d{2})\b").unwrap()
});
static CLOCK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(\d{1,2}):?(\d{2})\s*(AM|PM)?\b").unwrap());
static OR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\s+\bor\b\s+").unwrap());

#[derive(Clone, Debug)]
pub struct ScheduleRow {
    pub title: String,
    pub notes: String,
    pub when: String,
    pub venue: String,
    pub warning: String,
    evidence: Vec<(&'static str, String)>,
}

fn day(text: &str) -> Option<(NaiveDate, usize)> {
    let date = DATE.find(text)?;
    let parsed = ["%d %b %Y", "%d %B %Y", "%Y-%m-%d"]
        .iter()
        .find_map(|fmt| NaiveDate::parse_from_str(date.as_str(), fmt).ok())?;
    Some((parsed, date.end()))
}

impl ScheduleRow {
    pub fn draft(&self, zone: &str) -> Draft {
        let mut draft = Draft {
            title: self.title.clone(),
            notes: self.notes.clone(),
            assignment_reminder: None,
            start: String::new(),
            end: String::new(),
            all_day: false,
            time_zone: zone.into(),
            location: String::new(),
            assumptions: Assumptions::default(),
        };
        let venues: Vec<_> = OR
            .split(&self.venue)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        if venues.len() > 1 {
            draft.assumptions.alternative_venues = venues;
        } else {
            draft.location.clone_from(&self.venue);
        }
        if let Some((date, offset)) = day(&self.when) {
            draft.start = date.to_string();
            let times: Vec<_> = CLOCK
                .captures_iter(&self.when[offset..])
                .map(|m| {
                    let mut hour = m[1].parse::<u32>().ok()?;
                    if let Some(period) = m.get(3) {
                        if !(1..=12).contains(&hour) {
                            return None;
                        }
                        hour = hour % 12
                            + if period.as_str().eq_ignore_ascii_case("pm") {
                                12
                            } else {
                                0
                            };
                    }
                    NaiveTime::from_hms_opt(hour, m[2].parse().ok()?, 0)
                })
                .collect();
            if let [Some(start), Some(end)] = times.as_slice()
                && end > start
            {
                draft.start = date.and_time(*start).format("%Y-%m-%dT%H:%M").to_string();
                draft.end = date.and_time(*end).format("%Y-%m-%dT%H:%M").to_string();
            }
        }
        draft
    }

    pub fn warning(&self, draft: &Draft) -> String {
        let mut issues = Vec::new();
        if self.title.is_empty() {
            issues.push("Check the activity title.");
        }
        if draft.end.is_empty() {
            issues.push("Check the printed date and time.");
        }
        if !self.warning.is_empty() {
            issues.push(&self.warning);
        }
        issues.join(" ")
    }

    pub fn text(&self) -> String {
        let alternatives: Vec<_> = self
            .evidence
            .iter()
            .map(|(field, value)| format!("{field}: {value}"))
            .collect();
        format!(
            "Activity: {}\nDetails: {}\nDate and time: {}\nVenue: {}\nOther OCR readings: {}",
            self.title,
            self.notes,
            self.when,
            self.venue,
            alternatives.join("\n")
        )
    }

    /// Keep every legible source field on a model retry. An alternative
    /// spelling of a room or activity must come from this cell's OCR.
    pub fn reconcile(&self, mut proposed: Draft, zone: &str) -> Draft {
        let source = self.draft(zone);
        if !source.title.is_empty()
            && !self.evidence.iter().any(|(field, value)| {
                *field == "activity title" && value.eq_ignore_ascii_case(&proposed.title)
            })
        {
            proposed.title = source.title;
        }
        if !source.notes.is_empty() {
            proposed.notes = source.notes;
        }
        if !source.end.is_empty() {
            proposed.start = source.start;
            proposed.end = source.end;
            proposed.all_day = false;
            proposed.assumptions.assumed_end = false;
            proposed.assumptions.ambiguous_date.clear();
        } else if !source.start.is_empty() && !proposed.start.starts_with(&source.start) {
            proposed.start = source.start;
            proposed.end.clear();
            proposed.all_day = false;
        }
        let options = &proposed.assumptions.alternative_venues;
        let venue_reading = if options.is_empty() {
            proposed.location.clone()
        } else {
            options.join(" or ")
        };
        if !self.evidence.iter().any(|(field, value)| {
            *field == "room code" && value.eq_ignore_ascii_case(&venue_reading)
        }) {
            proposed.location = source.location;
            proposed.assumptions.alternative_venues = source.assumptions.alternative_venues;
        }
        proposed
    }
}

pub fn read(
    grid: &[Vec<GridCell>],
    mut reread: impl FnMut(Rect, i32) -> Option<String>,
    progress: &mut impl FnMut(&ScheduleRow) -> bool,
) -> Vec<ScheduleRow> {
    let Some(first) = grid.first() else {
        return vec![];
    };
    let header = |names: &[&str]| {
        first.iter().position(|c| {
            names.iter().any(|n| {
                c.text
                    .to_lowercase()
                    .split_whitespace()
                    .next()
                    .is_some_and(|word| word.trim_end_matches(':') == *n)
            })
        })
    };
    let date_header = header(&["date", "date/time", "when"]);
    let date_col = date_header.or_else(|| {
        (0..first.len()).find(|&i| grid.iter().filter(|r| day(&r[i].text).is_some()).count() >= 2)
    });
    let Some(date_col) = date_col else {
        return vec![];
    };
    let numbered = grid.iter().any(|r| r[0].text.parse::<u32>().is_ok());
    let title_header = header(&["activity", "event", "title", "session"]);
    let title = title_header.unwrap_or(usize::from(numbered));
    let details = header(&["details", "description", "notes"])
        .or_else(|| (date_col == title + 2).then_some(title + 1));
    let time_col = header(&["time", "hours"]).filter(|&i| i != date_col);
    let after_time = time_col.unwrap_or(date_col) + 1;
    let venue = header(&["venue", "location", "room"])
        .or_else(|| (after_time < first.len()).then_some(after_time));
    let timed = grid.iter().any(|r| {
        day(&r[date_col].text).is_some_and(|(_, end)| CLOCK.is_match(&r[date_col].text[end..]))
    });
    if title >= first.len() || title == date_col || !(title_header.is_some() || numbered && timed) {
        return vec![];
    }
    let mut rows = Vec::new();
    for row in grid.iter().skip(usize::from(date_header.is_some())) {
        if row.iter().all(|cell| cell.text.is_empty()) {
            continue;
        }
        let mut uncertain = Vec::new();
        let mut evidence = Vec::new();
        let mut inspect = |index: usize, field: &'static str, scale: i32| {
            let cell = &row[index];
            let original = privacy::scrub(&cell.text).0;
            if original.contains(privacy::MASK) {
                return original;
            }
            let Some(large) = reread(cell.area, scale).filter(|s| !s.trim().is_empty()) else {
                return original;
            };
            let large = privacy::scrub(large.trim()).0;
            if !original.eq_ignore_ascii_case(&large) {
                let other = reread(cell.area, 5 - scale).map(|s| privacy::scrub(s.trim()).0);
                if !other
                    .as_ref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(&large))
                {
                    uncertain.push(format!("Check the {field} against the screenshot."));
                    evidence.push((field, original));
                }
            }
            large
        };
        let activity = inspect(title, "activity title", 2);
        let mut when = inspect(date_col, "date and time", 3);
        if let Some(index) = time_col {
            when.push(' ');
            when.push_str(&inspect(index, "time range", 3));
        }
        let place = venue
            .map(|v| inspect(v, "room code", 3))
            .unwrap_or_default();
        let notes = details
            .map(|index| {
                let value = &row[index].text;
                if value.is_empty() || value.contains(char::REPLACEMENT_CHARACTER) {
                    inspect(index, "description", 2)
                } else {
                    privacy::scrub(value).0
                }
            })
            .unwrap_or_default();
        let row = ScheduleRow {
            title: activity,
            notes,
            when,
            venue: place,
            warning: uncertain.join(" "),
            evidence,
        };
        if !progress(&row) {
            break;
        }
        rows.push(row);
        if rows.len() == MAX_EVENTS {
            break;
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_keeps_printed_fields_and_only_accepts_a_room_read_from_the_row() {
        let row = ScheduleRow {
            title: "Workshop".into(),
            notes: "Bring a laptop.".into(),
            when: "8 Jan 2026 (06:00 PM - 10:00 PM)".into(),
            venue: "SR B5.07/08 Or SR B5.11/12".into(),
            warning: String::new(),
            evidence: vec![("room code", "SR B5.07/08 Or SR B5.11/13".into())],
        };
        let expected = row.draft("Asia/Singapore");
        let mut guessed = expected.clone();
        guessed.start = "2027-01-08T18:00".into();
        guessed.notes.clear();
        guessed.title = "Something else".into();
        guessed.location = "Other campus".into();
        guessed.assumptions.alternative_venues.clear();
        assert_eq!(row.reconcile(guessed, "Asia/Singapore"), expected);
        let mut alternative = expected;
        alternative.assumptions.alternative_venues[1] = "SR B5.11/13".into();
        assert_eq!(
            row.reconcile(alternative.clone(), "Asia/Singapore"),
            alternative
        );
    }
}

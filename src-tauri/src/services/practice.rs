//! Suggests practice sessions in free calendar time before a deadline. The
//! result is only a proposal: nothing is saved until the user adds it.

use super::calendar::{Draft, overlaps, wall};
use chrono::{DateTime, Duration, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;

pub struct Prefs {
    pub sessions: u8,
    pub minutes: u16,
    pub day_start: NaiveTime,
    pub day_end: NaiveTime,
    /// How long before the deadline the last session must end.
    pub buffer: Duration,
}

type Slot = (DateTime<Utc>, DateTime<Utc>);

/// Space kept around every busy interval and between sessions on one day.
const MARGIN: i64 = 15;
const SESSION_GAP: i64 = 60;
const STEP: i64 = 30;

/// Every free slot between `first` and `latest_end`, grouped by local day.
fn free_slots(first: DateTime<Utc>, latest_end: DateTime<Utc>, busy: &[Slot], zone: Tz, prefs: &Prefs) -> Vec<Vec<Slot>> {
    let length = Duration::minutes(i64::from(prefs.minutes));
    let margin = Duration::minutes(MARGIN);
    let mut days = Vec::new();
    let mut date = first.with_timezone(&zone).date_naive();
    let last = latest_end.with_timezone(&zone).date_naive();
    while date <= last {
        let mut slots = Vec::new();
        let mut clock = date.and_time(prefs.day_start);
        let close = date.and_time(prefs.day_end);
        while clock + length <= close {
            // A time skipped or repeated by a clock change cannot be planned.
            if let Some(start) = zone.from_local_datetime(&clock).single().map(|time| time.to_utc()) {
                let end = start + length;
                if start >= first && end <= latest_end
                    && !busy.iter().any(|&(a, b)| overlaps(start, end, a - margin, b + margin)) {
                    slots.push((start, end));
                }
            }
            clock += Duration::minutes(STEP);
        }
        if !slots.is_empty() { days.push(slots); }
        let Some(next) = date.succ_opt() else { break };
        date = next;
    }
    days
}

fn apart(candidate: Slot, chosen: &[Slot]) -> bool {
    let gap = Duration::minutes(SESSION_GAP);
    chosen.iter().all(|&(start, end)| candidate.0 >= end + gap || candidate.1 + gap <= start)
}

fn pick(days: &[Vec<Slot>], sessions: usize) -> Vec<Slot> {
    let count = days.len();
    if count == 0 || sessions == 0 { return Vec::new(); }
    let mut chosen: Vec<Slot> = if count >= sessions {
        (0..sessions).map(|i| {
            let day = if sessions == 1 { (count - 1) / 2 } else {
                (i as f64 * (count - 1) as f64 / (sessions - 1) as f64).round() as usize
            };
            days[day][0]
        }).collect()
    } else {
        days.iter().map(|slots| slots[0]).collect()
    };
    for slot in days.iter().flatten() {
        if chosen.len() >= sessions { break; }
        if !chosen.contains(slot) && apart(*slot, &chosen) { chosen.push(*slot); }
    }
    chosen.sort_unstable();
    chosen
}

/// Practice sessions spread over the days before `due`, around `busy` time.
pub fn plan(title: &str, due: DateTime<Utc>, now: DateTime<Utc>, busy: &[Slot], zone: Tz, prefs: &Prefs) -> Vec<Draft> {
    let latest_end = due - prefs.buffer;
    if prefs.sessions == 0 || prefs.minutes == 0 || latest_end <= now + Duration::minutes(i64::from(prefs.minutes)) {
        return Vec::new();
    }
    let rounded = (now.timestamp() + STEP * 60 - 1) / (STEP * 60) * (STEP * 60);
    let Some(rounded) = DateTime::from_timestamp(rounded, 0) else { return Vec::new() };
    let first = rounded + Duration::minutes(STEP);
    let days = free_slots(first, latest_end, busy, zone, prefs);
    let base = title.trim();
    let base = base.strip_suffix(" due").or_else(|| base.strip_suffix(" Due")).unwrap_or(base).trim();
    let notes = format!("Before {base} (due {})", due.with_timezone(&zone).format("%a %b %e, %H:%M"));
    pick(&days, usize::from(prefs.sessions)).into_iter().map(|(start, end)| Draft {
        title: format!("Practice: {base}"),
        start: wall(start, zone, false),
        end: wall(end, zone, false),
        all_day: false,
        time_zone: zone.name().into(),
        location: String::new(),
        notes: notes.clone(),
        assignment_reminder: None,
        assumptions: Default::default(),
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Timelike;

    fn at(text: &str) -> DateTime<Utc> { text.parse().unwrap() }

    fn prefs(sessions: u8) -> Prefs {
        Prefs {
            sessions,
            minutes: 60,
            day_start: NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
            day_end: NaiveTime::from_hms_opt(22, 0, 0).unwrap(),
            buffer: Duration::hours(12),
        }
    }

    fn day_busy(day: &str) -> Slot { (at(&format!("{day}T00:00:00Z")), at(&format!("{day}T23:59:59Z"))) }

    fn starts(drafts: &[Draft]) -> Vec<chrono::NaiveDateTime> {
        drafts.iter().map(|d| chrono::NaiveDateTime::parse_from_str(&d.start, "%Y-%m-%dT%H:%M").unwrap()).collect()
    }

    #[test]
    fn an_empty_calendar_spreads_sessions_over_different_days() {
        let drafts = plan("Topic 1 checklist due", at("2026-12-13T12:00:00Z"), at("2026-12-06T00:00:00Z"), &[], Tz::UTC, &prefs(2));
        assert_eq!(drafts.len(), 2);
        let found = starts(&drafts);
        assert_ne!(found[0].date(), found[1].date());
        assert!(found.iter().all(|time| (9..=21).contains(&time.hour())));
        assert_eq!(drafts[0].title, "Practice: Topic 1 checklist");
        assert_eq!(drafts[0].notes, "Before Topic 1 checklist (due Sun Dec 13, 12:00)");
        assert_eq!(drafts[0].assignment_reminder, None);
    }

    #[test]
    fn one_free_day_holds_all_sessions_apart() {
        let busy: Vec<_> = ["2026-12-06", "2026-12-07", "2026-12-08", "2026-12-10", "2026-12-11", "2026-12-12"].map(day_busy).into();
        let drafts = plan("Quiz", at("2026-12-13T12:00:00Z"), at("2026-12-06T00:00:00Z"), &busy, Tz::UTC, &prefs(2));
        let found = starts(&drafts);
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|time| time.date().to_string() == "2026-12-09"));
        assert!(found[1] - found[0] >= Duration::minutes(120));
    }

    #[test]
    fn a_deadline_inside_the_buffer_gets_no_practice() {
        assert!(plan("Quiz", at("2026-12-06T10:00:00Z"), at("2026-12-06T00:00:00Z"), &[], Tz::UTC, &prefs(2)).is_empty());
    }

    #[test]
    fn a_fully_busy_window_gets_no_practice() {
        let busy = [(at("2026-12-05T00:00:00Z"), at("2026-12-14T00:00:00Z"))];
        assert!(plan("Quiz", at("2026-12-13T12:00:00Z"), at("2026-12-06T00:00:00Z"), &busy, Tz::UTC, &prefs(2)).is_empty());
    }

    #[test]
    fn zero_sessions_plan_nothing() {
        assert!(plan("Quiz", at("2026-12-13T12:00:00Z"), at("2026-12-06T00:00:00Z"), &[], Tz::UTC, &prefs(0)).is_empty());
    }

    #[test]
    fn slots_skip_times_a_clock_change_removes() {
        let zone: Tz = "Europe/London".parse().unwrap();
        let window = Prefs { minutes: 30, day_start: NaiveTime::from_hms_opt(0, 0, 0).unwrap(), day_end: NaiveTime::from_hms_opt(4, 0, 0).unwrap(), ..prefs(2) };
        // Clocks go forward at 01:00 on 28 March 2027, so 01:00–01:59 does not exist.
        let days = free_slots(at("2027-03-28T00:00:00Z"), at("2027-03-28T12:00:00Z"), &[], zone, &window);
        let hours: Vec<_> = days.concat().iter().map(|(start, _)| start.with_timezone(&zone).hour()).collect();
        assert!(!hours.is_empty());
        assert!(!hours.contains(&1));
        assert_eq!(hours.iter().filter(|hour| **hour == 0).count(), 2);
    }
}

use crate::services::privacy;
use chrono::{DateTime, Datelike, Duration, LocalResult, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use reqwest::{Method, StatusCode, Url};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, net::IpAddr};
use uuid::Uuid;

#[derive(Clone, Deserialize, Serialize)]
pub struct Calendar {
    pub id: String,
    pub name: String,
    pub writable: bool,
    pub primary: bool,
    #[serde(default)]
    pub grants: Option<Vec<String>>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Draft {
    pub title: String,
    pub start: String,
    pub end: String,
    pub all_day: bool,
    #[serde(default)]
    pub time_zone: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub notes: String,
    /// Local Windows reminder choice for assignment deadlines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment_reminder: Option<bool>,
    #[serde(default, skip_serializing_if = "Assumptions::is_empty")]
    pub assumptions: Assumptions,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Assumptions {
    #[serde(default)]
    pub assumed_end: bool,
    #[serde(default)]
    pub ambiguous_date: String,
    #[serde(default)]
    pub alternative_venues: Vec<String>,
}

impl Assumptions {
    fn is_empty(&self) -> bool {
        !self.assumed_end && self.ambiguous_date.is_empty() && self.alternative_venues.is_empty()
    }
}

#[derive(Clone, Deserialize)]
pub struct Event {
    pub id: String,
    pub calendar_id: String,
    pub version: String,
    #[serde(default)]
    pub html_link: Option<String>,
    #[serde(default)]
    busy: Option<bool>,
    #[serde(default)]
    declined: bool,
    #[serde(flatten)]
    pub draft: Draft,
}

#[derive(Clone, Deserialize)]
struct Interval {
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

/// Scheduley answers at most this many days per query.
const QUERY_DAYS: i64 = 120;
/// Up to this many weeks the review shows every week between the first and
/// last event; beyond it, only the weeks that have events.
const CONTIGUOUS_WEEKS: i64 = 26;

/// Something already on the calendars: a titled event, or a free/busy block
/// from a calendar Clickiee can only see as busy.
#[derive(Clone, Debug)]
pub struct Item {
    pub id: String,
    pub calendar_id: String,
    pub calendar_name: String,
    pub title: String,
    pub location: String,
    pub link: Option<String>,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub all_day: bool,
    pub busy: bool,
    pub event: bool,
}

/// Everything on the calendars in a date range.
#[derive(Clone, Debug, Default)]
pub struct Schedule {
    pub items: Vec<Item>,
    /// Free/busy intervals, which decide availability.
    pub busy: Vec<(DateTime<Utc>, DateTime<Utc>)>,
    /// Free/busy covered every calendar.
    pub complete: bool,
    pub unavailable: Vec<String>,
}

impl Schedule {
    fn availability(&self, start: DateTime<Utc>, end: DateTime<Utc>) -> &'static str {
        if self.busy.iter().any(|&(a, b)| overlaps(start, end, a, b)) {
            "Busy"
        } else if self.complete {
            "Free"
        } else {
            "Unknown"
        }
    }

    fn availability_key(&self, start: DateTime<Utc>, end: DateTime<Utc>) -> String {
        let mut intervals: Vec<_> = self.busy.iter().filter_map(|&(a, b)|
            overlaps(start, end, a, b).then_some((a.max(start), b.min(end)))
        ).collect();
        intervals.sort_unstable();
        intervals.dedup();
        let mut digest = Sha256::new();
        digest.update(self.availability(start, end));
        for (a, b) in intervals {
            digest.update(a.timestamp().to_be_bytes());
            digest.update(b.timestamp().to_be_bytes());
        }
        format!("{:x}", digest.finalize())
    }

    pub fn extend(&mut self, other: Schedule) {
        self.items.extend(other.items);
        self.items.sort_by(|a,b| (&a.calendar_id,&a.id).cmp(&(&b.calendar_id,&b.id)));
        self.items.dedup_by(|a,b| a.calendar_id == b.calendar_id && a.id == b.id);
        self.busy.extend(other.busy);
        self.complete &= other.complete;
        self.unavailable.extend(other.unavailable);
        self.unavailable.sort();
        self.unavailable.dedup();
    }
}

#[derive(Serialize)]
pub struct Preview {
    pub state: &'static str,
    pub key: String,
}

impl Preview {
    pub fn needs_review(&self, previous: &str, key: &str) -> bool {
        if previous == "Unknown" && self.state == "Free" {
            return false;
        }
        self.state != previous || (!key.is_empty() && self.key != key)
    }
}

/// A proposed event as the review sees it.
#[derive(Clone, Deserialize)]
pub struct Candidate {
    pub event: Draft,
    #[serde(default = "selected")]
    pub selected: bool,
}

fn selected() -> bool {
    true
}

/// A finding for a single draft, using local wall times for display.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Issue {
    Conflict { with: String, calendar: String, block: String, start: String, end: String, minutes: i64 },
    Overlap { with: usize, start: String, end: String, minutes: i64 },
    Duplicate { with: String, calendar: String, block: String, day: String, link: Option<String> },
    Transition { with: String, calendar: String, block: String, day: String, minutes: i64,
                 before: bool, from: String, to: String },
    Past,
    Invalid { field: &'static str, message: String },
    Assumption { field: &'static str, message: String },
}

#[derive(Debug, Serialize)]
pub struct Shown {
    pub key: String,
    pub calendar_id: String,
    pub calendar_name: String,
    pub title: String,
    pub location: String,
    pub start: String,
    pub end: String,
    pub all_day: bool,
    pub busy: bool,
    pub event: bool,
}

#[derive(Debug, Serialize)]
pub struct Checked {
    pub start: String,
    pub end: String,
    pub availability: &'static str,
    pub availability_key: String,
    pub issues: Vec<Issue>,
}

#[derive(Debug, Serialize)]
pub struct Review {
    pub weeks: Vec<String>,
    pub existing: Vec<Shown>,
    pub drafts: Vec<Checked>,
    pub complete: bool,
    pub unavailable: Vec<String>,
    pub notice: Option<String>,
    pub now: String,
}

pub(super) fn wall(time: DateTime<Utc>, zone: Tz, all_day: bool) -> String {
    let local = time.with_timezone(&zone);
    if all_day {
        local.format("%Y-%m-%d").to_string()
    } else {
        local.format("%Y-%m-%dT%H:%M").to_string()
    }
}

pub(super) fn monday(date: NaiveDate) -> NaiveDate {
    date - Duration::days(i64::from(date.weekday().num_days_from_monday()))
}

/// A proposal's UTC start and end, or why its time can't be used.
pub type Span = Result<(DateTime<Utc>, DateTime<Utc>), String>;

/// Each candidate's UTC span, or why it can't be used.
pub fn spans_of(candidates: &[Candidate]) -> Vec<Span> {
    candidates
        .iter()
        .map(|candidate| candidate.event.bounds())
        .collect()
}

/// The weeks (Mondays) the review shows for these spans.
pub fn proposal_days(candidate: &Candidate, span: &Span, zone: Tz) -> Option<(NaiveDate, NaiveDate)> {
    if let Ok((start, end)) = span {
        return Some((start.with_timezone(&zone).date_naive(),
                     (*end - Duration::nanoseconds(1)).with_timezone(&zone).date_naive()));
    }
    [&candidate.event.start, &candidate.event.end].into_iter()
        .find_map(|value| NaiveDate::parse_from_str(value.get(..10)?, "%Y-%m-%d").ok())
        .map(|day| (day, day))
}

pub fn weeks(candidates: &[Candidate], spans: &[Span], zone: Tz, now: DateTime<Utc>) -> Vec<NaiveDate> {
    let mut found: Vec<NaiveDate> = Vec::new();
    for (first, last) in candidates.iter().zip(spans).filter_map(|(candidate, span)| proposal_days(candidate, span, zone)) {
        let mut week = monday(first);
        let last = monday(last);
        while week <= last && found.len() < 64 {
            found.push(week);
            week += Duration::days(7);
        }
        found.push(last);
    }
    found.sort_unstable();
    found.dedup();
    match (found.first(), found.last()) {
        (None, _) | (_, None) => vec![monday(now.with_timezone(&zone).date_naive())],
        (Some(&first), Some(&last)) if (last - first).num_days() / 7 < CONTIGUOUS_WEEKS => (0
            ..=(last - first).num_days() / 7)
            .map(|n| first + Duration::days(7 * n))
            .collect(),
        _ => found,
    }
}

/// Contiguous date ranges (end exclusive) covering `weeks`, each within one
/// Scheduley query.
pub fn ranges(weeks: &[NaiveDate]) -> Vec<(NaiveDate, NaiveDate)> {
    let mut ranges: Vec<(NaiveDate, NaiveDate)> = Vec::new();
    for &week in weeks {
        let end = week + Duration::days(7);
        match ranges.last_mut() {
            Some(range) if range.1 == week && (end - range.0).num_days() <= QUERY_DAYS - 2 => {
                range.1 = end;
            }
            _ => ranges.push((week, end)),
        }
    }
    ranges.into_iter()
        .map(|(first, end)| (first - Duration::days(1), end + Duration::days(1)))
        .collect()
}

/// Checks each proposed event against the calendar and the other selected
/// proposals. Pure: everything it needs is passed in.
pub fn review(
    candidates: &[Candidate],
    spans: &[Span],
    weeks: &[NaiveDate],
    schedule: &Schedule,
    zone: Tz,
    now: DateTime<Utc>,
) -> Review {
    let drafts = candidates.iter().zip(spans).enumerate().map(|(index, (candidate, span))| {
        let event = &candidate.event;
        let mut issues = Vec::new();
        if event.title.trim().is_empty() {
            issues.push(Issue::Invalid { field: "title", message: "Enter a title.".into() });
        }
        let assumptions = &event.assumptions;
        if !assumptions.ambiguous_date.is_empty() {
            issues.push(Issue::Assumption { field: "start",
                message: format!("Confirm the date for “{}”.", assumptions.ambiguous_date) });
        }
        if assumptions.assumed_end {
            issues.push(Issue::Assumption { field: "end", message: "Confirm the assumed 30-minute duration.".into() });
        }
        if !assumptions.alternative_venues.is_empty() {
            issues.push(Issue::Assumption { field: "location", message: format!("Confirm the venue: {}.",
                assumptions.alternative_venues.join(" or ")) });
        }
        let (start, end) = match span {
            Ok(span) => *span,
            Err(message) => {
                let field = if event.parse_time(&event.start, event.zone().unwrap_or(zone)).is_err() { "start" } else { "end" };
                issues.insert(0, Issue::Invalid { field, message: message.clone() });
                return Checked { start: String::new(), end: String::new(), availability: "Unknown",
                    availability_key: String::new(), issues };
            }
        };
        if start < now {
            issues.push(Issue::Past);
        }
        if candidate.selected {
            let normalized = |title: &str| title.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
            let title = normalized(&event.title);
            for item in &schedule.items {
                if item.event && !title.is_empty() && title == normalized(&item.title)
                    && (item.start - start).num_seconds().abs() <= 5 * 60
                    && (item.end - end).num_seconds().abs() <= 5 * 60
                {
                    issues.push(Issue::Duplicate { with: item.title.clone(), calendar: item.calendar_name.clone(),
                        block: item.key(), day: wall(item.start, zone, true), link: item.link.clone() });
                    // A likely duplicate is not also a clash with itself.
                    continue;
                }
                if item.busy && overlaps(start, end, item.start, item.end) {
                    let (a, b) = (start.max(item.start), end.min(item.end));
                    issues.push(Issue::Conflict { with: item.title.clone(), calendar: item.calendar_name.clone(),
                        block: item.key(), start: wall(a, zone, false), end: wall(b, zone, false),
                        minutes: (b - a).num_minutes() });
                }
            }
            for (other, (peer, peer_span)) in candidates.iter().zip(spans).enumerate() {
                if let Ok((a, b)) = peer_span && other != index && peer.selected && overlaps(start, end, *a, *b) {
                    let (a, b) = (start.max(*a), end.min(*b));
                    issues.push(Issue::Overlap { with: other, start: wall(a, zone, false),
                        end: wall(b, zone, false), minutes: (b - a).num_minutes() });
                }
            }
            if !event.all_day {
                let commitments = || schedule.items.iter().filter(|item| item.busy && !item.all_day);
                let previous_end = commitments().map(|item| item.end).filter(|time| *time <= start).max();
                let next_start = commitments().map(|item| item.start).filter(|time| *time >= end).min();
                for item in commitments().filter(|item| Some(item.end) == previous_end || Some(item.start) == next_start) {
                    let before = Some(item.end) == previous_end;
                    let gap = if before { start - item.end } else { item.start - end };
                    let venue = event.location.trim();
                    let other = item.location.trim();
                    let different = !venue.is_empty() && !other.is_empty() && !venue.eq_ignore_ascii_case(other);
                    if gap < Duration::minutes(if different { 30 } else { 15 }) {
                        let (from, to) = if before { (other, venue) } else { (venue, other) };
                        issues.push(Issue::Transition { with: item.title.clone(), calendar: item.calendar_name.clone(),
                            block: item.key(), day: wall(item.start, zone, true), minutes: gap.num_minutes(),
                            before, from: from.into(), to: to.into() });
                    }
                }
            }
        }
        Checked { start: wall(start, zone, event.all_day), end: wall(end, zone, event.all_day),
            availability: schedule.availability(start, end), availability_key: schedule.availability_key(start, end), issues }
    }).collect();

    let mut existing: Vec<Shown> = schedule.items.iter().map(|item| Shown {
        key: item.key(), calendar_id: item.calendar_id.clone(), calendar_name: item.calendar_name.clone(),
        title: item.title.clone(), location: item.location.clone(), start: wall(item.start, zone, item.all_day),
        end: wall(item.end, zone, item.all_day), all_day: item.all_day, busy: item.busy, event: item.event,
    }).collect();
    existing.sort_by(|a, b| a.start.cmp(&b.start));
    Review { weeks: weeks.iter().map(ToString::to_string).collect(), existing, drafts,
        complete: schedule.complete, unavailable: schedule.unavailable.clone(), notice: None, now: wall(now, zone, false) }
}

impl Item {
    fn key(&self) -> String {
        format!("{}:{}{}", self.calendar_id.len(), self.calendar_id, self.id)
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Mutation {
    pub operation_id: Uuid,
    pub calendar_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<Draft>,
}

#[derive(Deserialize)]
struct Receipt {
    status: String,
    event: Option<Event>,
}

#[derive(Clone, Debug)]
pub struct Error {
    pub message: &'static str,
    pub retryable: bool,
    pub(super) code: Option<StatusCode>,
}

impl Error {
    fn from_status(status: StatusCode) -> Self {
        let message = match status.as_u16() {
            401 => "Scheduley rejected this credential. Check it in Settings.",
            403 => "Scheduley denied access for this calendar.",
            404 => "The Scheduley endpoint or calendar could not be found.",
            409 => "Scheduley reported an operation conflict.",
            422 => "Scheduley rejected these event details.",
            429 | 500..=599 => "Scheduley is temporarily unavailable.",
            _ => "Scheduley could not complete the request.",
        };
        Self {
            message,
            retryable: status.is_server_error() || status.as_u16() == 429,
            code: Some(status),
        }
    }

    pub(super) fn temporary(message: &'static str) -> Self {
        Self {
            message,
            retryable: true,
            code: None,
        }
    }
}

pub fn endpoint(value: &str) -> Result<Url, String> {
    let mut url = Url::parse(value.trim()).map_err(|_| "Enter the Scheduley API URL.")?;
    let loopback = url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    if url.host().is_none()
        || !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Use an HTTPS API URL, or loopback HTTP for the demo.".into());
    }
    let path = format!("{}/", url.path().trim_end_matches('/'));
    url.set_path(&path);
    Ok(url)
}

pub fn app_token(value: &str) -> bool {
    value.strip_prefix("sch_").is_some_and(|part| {
        part.len() == 43
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    })
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    pub(super) url: Url,
    token: String,
}

impl Client {
    pub fn with_token(url: Url, token: String) -> Result<Self, String> {
        if !app_token(&token) {
            return Err("Enter a connected-app credential issued by Scheduley.".into());
        }
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(std::time::Duration::from_secs(5))
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .map_err(|_| "Could not initialize the Scheduley connection.")?;
        Ok(Self { http, url, token })
    }

    async fn request<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<serde_json::Value>,
    ) -> Result<T, Error> {
        let url = self.url.join(path).expect("valid API path");
        self.request_url(method, url, query, body).await
    }

    pub(super) async fn request_url<T: DeserializeOwned>(
        &self, method: Method, url: Url, query: &[(&str, String)], body: Option<serde_json::Value>,
    ) -> Result<T, Error> {
        let mut request = self.http.request(method, url)
            .bearer_auth(&self.token)
            .query(query);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request
            .send()
            .await
            .map_err(|_| Error::temporary("Could not reach Scheduley."))?;
        if !response.status().is_success() {
            return Err(Error::from_status(response.status()));
        }
        response
            .json()
            .await
            .map_err(|_| Error::temporary("Scheduley returned an unreadable response."))
    }

    pub async fn calendars(&self) -> Result<Vec<Calendar>, Error> {
        let mut calendars: Vec<Calendar> =
            self.request(Method::GET, "v1/calendars", &[], None).await?;
        for calendar in &mut calendars {
            calendar.name = privacy::scrub(&calendar.name).0;
        }
        Ok(calendars)
    }

    /// Everything on the connected calendars from `first` to `last`
    /// (exclusive), queried in windows Scheduley accepts. Calendars that
    /// refuse free/busy or event access are left out and make it incomplete.
    pub async fn schedule(
        &self,
        zone: Tz,
        first: NaiveDate,
        last: NaiveDate,
    ) -> Result<Schedule, String> {
        let calendars = self.calendars().await.map_err(|err| err.message)?;
        let mut schedule = Schedule { complete: !calendars.is_empty(), ..Schedule::default() };
        for batch in calendars.chunks(8) {
            let mut jobs = tokio::task::JoinSet::new();
            for calendar in batch.iter().cloned() {
                let client = self.clone();
                jobs.spawn(async move { client.read_calendar(calendar, zone, first, last).await });
            }
            while let Some(result) = jobs.join_next().await {
                match result {
                    Ok(part) => schedule.extend(part),
                    Err(_) => { schedule.complete = false; }
                }
            }
        }
        Ok(schedule)
    }

    async fn read_calendar(&self, calendar: Calendar, zone: Tz, first: NaiveDate, last: NaiveDate) -> Schedule {
        let mut schedule = Schedule { complete: true, ..Schedule::default() };
        let grants = |ability: &str| calendar.grants.as_ref().is_none_or(|grants| grants.iter().any(|value| value == ability));
        let legacy = calendar.grants.is_none();
        let mut from = first;
        while from < last {
            let to = (from + Duration::days(QUERY_DAYS)).min(last);
            let query = [("start", from.to_string()), ("end", to.to_string()),
                ("time_zone", zone.to_string()), ("calendar_id", calendar.id.clone())];
            let (free, events) = tokio::join!(
                async { if grants("free_busy") { Some(self.request::<HashMap<String, Vec<Interval>>>(Method::GET, "v1/free-busy", &query, None).await) } else { None } },
                async { if grants("read") { Some(self.request::<Vec<Event>>(Method::GET, "v1/events", &query, None).await) } else { None } }
            );
            let failed = |response: Option<&Error>| response.is_some_and(|error| !(legacy && error.code == Some(StatusCode::FORBIDDEN)));
            let failed_details = failed(events.as_ref().and_then(|result| result.as_ref().err()));
            let failed_free = failed(free.as_ref().and_then(|result| result.as_ref().err()));
            let intervals = free.and_then(Result::ok).and_then(|mut result| result.remove(&calendar.id));
            let details = events.and_then(Result::ok);
            if intervals.is_none() && details.is_none() || failed_details || failed_free || (grants("free_busy") && !legacy && intervals.is_none()) {
                schedule.complete = false;
                schedule.unavailable.push(calendar.name.clone());
            }
            let mut items: Vec<Item> = details.into_iter().flatten().filter(|event| event.calendar_id == calendar.id)
                .filter_map(|event| {
                    let event_zone = if event.draft.all_day { zone } else { event.draft.zone().unwrap_or(zone) };
                    let Ok((start, end)) = event.draft.bounds_in(event_zone) else {
                        schedule.complete = false;
                        schedule.unavailable.push(calendar.name.clone());
                        return None;
                    };
                    let busy = event.busy.unwrap_or_else(|| !event.declined && intervals.as_ref().is_none_or(|busy|
                        busy.iter().any(|interval| overlaps(start, end, interval.start, interval.end))));
                    Some(Item { id: event.id, calendar_id: calendar.id.clone(), calendar_name: calendar.name.clone(),
                        title: privacy::scrub(&event.draft.title).0, location: privacy::scrub(&event.draft.location).0,
                        link: event.html_link.filter(|link| super::booking::safe_link(link)), start, end,
                        all_day: event.draft.all_day, busy, event: true })
                }).collect();
            if let Some(intervals) = intervals {
                for interval in intervals {
                    schedule.busy.push((interval.start, interval.end));
                    let mut uncovered = vec![(interval.start, interval.end)];
                    for item in items.iter().filter(|item| item.event && item.busy) {
                        uncovered = uncovered.into_iter().flat_map(|(start, end)| {
                            if !overlaps(start, end, item.start, item.end) { return vec![(start, end)]; }
                            [(start, item.start), (item.end, end)].into_iter().filter(|(a, b)| a < b).collect()
                        }).collect();
                    }
                    for (start, end) in uncovered {
                        items.push(Item { id: format!("busy:{start}:{end}"), calendar_id: calendar.id.clone(),
                            calendar_name: calendar.name.clone(), title: "Busy".into(), location: String::new(),
                            link: None, start, end, all_day: false, busy: true, event: false });
                    }
                }
            } else {
                schedule.busy.extend(items.iter().filter(|item| item.busy).map(|item| (item.start, item.end)));
            }
            schedule.items.extend(items);
            from = to;
        }
        schedule.items.sort_by(|a, b| a.id.cmp(&b.id));
        schedule.items.dedup_by(|a, b| a.id == b.id);
        schedule
    }

    pub async fn preview(&self, event: &Draft) -> Result<Preview, String> {
        let (start, end) = event.bounds()?;
        let zone = event.zone()?;
        let first = (start - Duration::hours(12))
            .with_timezone(&zone)
            .date_naive();
        let last = (end + Duration::hours(12))
            .with_timezone(&zone)
            .date_naive()
            .succ_opt()
            .ok_or("The proposed time is out of range.")?;
        if (last - first).num_days() > QUERY_DAYS {
            return Err("The preview exceeds Scheduley’s 120-day query range.".into());
        }
        let schedule = self.schedule(zone, first, last).await?;
        Ok(Preview {
            state: schedule.availability(start, end),
            key: schedule.availability_key(start, end),
        })
    }

    pub async fn mutate(&self, mutation: &Mutation) -> Result<Option<Event>, Error> {
        let method = if mutation.event.is_some() {
            Method::POST
        } else {
            Method::DELETE
        };
        let receipt: Receipt = self
            .request(method.clone(), "v1/events", &[], Some(serde_json::to_value(mutation).expect("serializable mutation")))
            .await?;
        match receipt.status.as_str() {
            "applied" if method == Method::DELETE || receipt.event.is_some() => Ok(receipt.event),
            "conflict" => Err(Error {
                message: "Scheduley reports that the event changed or was removed.",
                retryable: false,
                code: None,
            }),
            _ => Err(Error::temporary(
                "Scheduley returned an incomplete operation result.",
            )),
        }
    }
}

pub(crate) fn overlaps(a: DateTime<Utc>, b: DateTime<Utc>, c: DateTime<Utc>, d: DateTime<Utc>) -> bool {
    a < d && c < b
}

impl Draft {
    pub fn zone(&self) -> Result<Tz, String> {
        self.time_zone
            .parse()
            .map_err(|_| "Enter a valid IANA time zone.".into())
    }

    fn parse_time(&self, value: &str, zone: Tz) -> Result<DateTime<Utc>, String> {
            let time = if self.all_day {
                NaiveDate::parse_from_str(value, "%Y-%m-%d")
                    .ok()
                    .and_then(|date| date.and_hms_opt(0, 0, 0))
            } else if let Ok(time) = DateTime::parse_from_rfc3339(value) {
                return Ok(time.to_utc());
            } else {
                ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M"]
                    .iter()
                    .find_map(|format| NaiveDateTime::parse_from_str(value, format).ok())
            }
            .ok_or("Enter a valid start and end.")?;
            match zone.from_local_datetime(&time) {
                LocalResult::Single(value) => Ok(value.to_utc()),
                LocalResult::Ambiguous(_, _) => {
                    Err("This time occurs twice. Add a UTC offset to disambiguate.".into())
                }
                LocalResult::None => {
                    Err("This local time does not exist because the clock changes.".into())
                }
            }
    }

    fn bounds_in(&self, zone: Tz) -> Result<(DateTime<Utc>, DateTime<Utc>), String> {
        let (start, end) = (self.parse_time(&self.start, zone)?, self.parse_time(&self.end, zone)?);
        if end <= start {
            return Err("The event must end after it starts.".into());
        }
        Ok((start, end))
    }

    pub fn bounds(&self) -> Result<(DateTime<Utc>, DateTime<Utc>), String> {
        self.bounds_in(self.zone()?)
    }

    pub fn normalized(mut self) -> Result<Self, String> {
        let (start, end) = self.bounds()?;
        self.title = privacy::scrub(self.title.trim()).0;
        self.location = privacy::scrub(&self.location).0;
        self.notes = privacy::scrub(&self.notes).0;
        if self.title.is_empty()
            || self.title.chars().count() > 1024
            || self.location.chars().count() > 1024
            || self.notes.chars().count() > 16000
        {
            return Err(
                "Enter a title and keep the event details within Scheduley’s limits.".into(),
            );
        }
        if !self.all_day {
            let zone = self.zone()?;
            self.start = start.with_timezone(&zone).to_rfc3339();
            self.end = end.with_timezone(&zone).to_rfc3339();
        }
        self.assumptions = Assumptions::default();
        self.assignment_reminder = None;
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_endpoint_and_prevents_credential_in_url() {
        assert!(endpoint("http://127.0.0.1:8000/").is_ok());
        assert!(endpoint("https://scheduley.example/api").unwrap().as_str().ends_with("/api/"));
        assert!(endpoint("http://scheduley.example").is_err());
        assert!(endpoint("https://user:pass@scheduley.example").is_err());
    }

    fn draft(title: &str, start: &str, end: &str) -> Draft {
        Draft {
            title: title.into(),
            start: start.into(),
            end: end.into(),
            all_day: false,
            time_zone: "Asia/Singapore".into(),
            location: String::new(),
            notes: String::new(),
            assignment_reminder: None,
            assumptions: Assumptions::default(),
        }
    }

    #[test]
    fn handles_dst_and_adjacent_events() {
        let mut draft = Draft {
            time_zone: "America/New_York".into(),
            ..draft("Meeting", "2025-11-02T01:30", "2025-11-02T02:30")
        };
        assert!(draft.bounds().is_err());
        draft.start = "2025-11-02T01:30:00-05:00".into();
        let (start, end) = draft.bounds().unwrap();
        assert_eq!(end - start, Duration::hours(1));
        assert!(!overlaps(start, end, end, end + Duration::hours(1)));
        draft.start = "2025-03-09T02:30".into();
        assert!(draft.bounds().is_err());
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().to_utc()
    }

    fn candidate(title: &str, start: &str, end: &str) -> Candidate {
        Candidate { event: draft(title, start, end), selected: true }
    }

    fn item(title: &str, start: &str, end: &str, event: bool) -> Item {
        Item {
            id: title.into(),
            calendar_id: "work".into(),
            calendar_name: "Work".into(),
            title: title.into(),
            location: String::new(),
            link: None,
            start: at(start),
            end: at(end),
            all_day: false,
            busy: true,
            event,
        }
    }

    fn schedule(items: Vec<Item>) -> Schedule {
        let busy = items.iter().map(|item| (item.start, item.end)).collect();
        Schedule { items, busy, complete: true, unavailable: Vec::new() }
    }

    fn zone() -> Tz {
        "Asia/Singapore".parse().unwrap()
    }

    #[test]
    fn review_flags_conflicts_overlaps_duplicates_transitions_and_past_events() {
        let now = at("2027-04-05T12:00:00+08:00");
        let mut candidates = vec![
            candidate("Dry Run #1", "2027-04-02T18:00", "2027-04-02T22:00"),
            candidate("Dry Run #2", "2027-04-06T18:00", "2027-04-06T22:00"),
            candidate("Facilitator Training", "2027-04-09T15:00", "2027-04-09T21:00"),
            candidate("Office hours", "2027-04-09T20:00", "2027-04-09T21:30"),
            candidate("Basic GitHub Workshop", "2027-04-14T18:00", "2027-04-14T22:00"),
            candidate("No time", "", ""),
            candidate("Lab", "2027-04-14T22:00", "2027-04-14T23:00"),
        ];
        let mut lab = item("CS2040 Lab", "2027-04-06T17:00:00+08:00", "2027-04-06T19:00:00+08:00", true);
        lab.calendar_id = "school".into();
        lab.calendar_name = "School".into();
        let schedule = schedule(vec![
            lab,
            item("Busy", "2027-04-09T14:00:00+08:00", "2027-04-09T15:00:00+08:00", false),
            item("basic github workshop", "2027-04-14T18:00:00+08:00", "2027-04-14T22:00:00+08:00", true),
        ]);
        let spans = spans_of(&candidates);
        let shown = weeks(&candidates, &spans, zone(), now);
        assert_eq!(
            shown.iter().map(ToString::to_string).collect::<Vec<_>>(),
            ["2027-03-29", "2027-04-05", "2027-04-12"]
        );
        let result = review(&candidates, &spans, &shown, &schedule, zone(), now);
        let issues = |index: usize| result.drafts[index].issues.clone();
        assert_eq!(issues(0), [Issue::Past]);
        // A partial overlap names the source calendar and the clashing interval.
        assert_eq!(issues(1), [Issue::Conflict {
            with: "CS2040 Lab".into(), calendar: "School".into(), block: "6:schoolCS2040 Lab".into(),
            start: "2027-04-06T18:00".into(), end: "2027-04-06T19:00".into(), minutes: 60,
        }]);
        assert_eq!(result.drafts[1].availability, "Busy");
        // Touching a busy block is not a clash, but back-to-back is a transition.
        assert_eq!(issues(2), [
            Issue::Overlap { with: 3, start: "2027-04-09T20:00".into(), end: "2027-04-09T21:00".into(), minutes: 60 },
            Issue::Transition {
                with: "Busy".into(), calendar: "Work".into(), block: "4:workBusy".into(), day: "2027-04-09".into(),
                minutes: 0, before: true, from: String::new(), to: String::new(),
            },
        ]);
        assert_eq!(result.drafts[2].availability, "Free");
        // A likely duplicate is not also reported as a clash with itself.
        assert!(matches!(&issues(4)[..], [Issue::Duplicate { with, calendar, day, .. }]
            if with == "basic github workshop" && calendar == "Work" && day == "2027-04-14"));
        assert_eq!(issues(5), [Issue::Invalid { field: "start", message: "Enter a valid start and end.".into() }]);
        assert_eq!(result.drafts[5].start, "");
        assert!(matches!(&issues(6)[..], [Issue::Transition { minutes: 0, before: true, .. }]));
        assert_eq!(result.drafts[1].start, "2027-04-06T18:00");
        assert_eq!(result.existing.len(), 3);
        // Unselected proposals don't count as overlaps.
        candidates[3].selected = false;
        let result = review(&candidates, &spans, &shown, &schedule, zone(), now);
        assert!(!result.drafts[2].issues.iter().any(|issue| matches!(issue, Issue::Overlap { .. })));
        assert!(result.drafts[3].issues.is_empty(), "unselected proposals are not checked");
    }

    #[test]
    fn an_exact_overlap_and_free_busy_only_blocks_are_conflicts() {
        let now = at("2027-01-01T00:00:00+08:00");
        let candidates = [candidate("Design review", "2027-04-09T14:00", "2027-04-09T15:00")];
        let spans = spans_of(&candidates);
        let result = review(&candidates, &spans, &[], &schedule(vec![
            item("Busy", "2027-04-09T14:00:00+08:00", "2027-04-09T15:00:00+08:00", false),
        ]), zone(), now);
        assert!(matches!(&result.drafts[0].issues[..], [Issue::Conflict { with, minutes: 60, .. }] if with == "Busy"));
        assert_eq!(result.drafts[0].availability, "Busy");
    }

    #[test]
    fn transitions_use_venues_and_cross_week_and_year_boundaries() {
        let now = at("2026-01-01T00:00:00+08:00");
        // Monday 4 January 2027, 00:20, right after a Sunday-night commitment in 2026's last week.
        let mut proposal = candidate("Early sync", "2027-01-04T00:20", "2027-01-04T01:00");
        proposal.event.location = "Office".into();
        let mut late = item("Late call", "2027-01-03T23:00:00+08:00", "2027-01-04T00:00:00+08:00", true);
        late.location = "Home".into();
        let mut after = item("Breakfast", "2027-01-04T01:20:00+08:00", "2027-01-04T02:00:00+08:00", true);
        after.location = "office".into();
        let candidates = [proposal];
        let spans = spans_of(&candidates);
        let result = review(&candidates, &spans, &[], &schedule(vec![late, after]), zone(), now);
        // 20 minutes is enough in one place, but not when the venues differ.
        assert_eq!(result.drafts[0].issues, [Issue::Transition {
            with: "Late call".into(), calendar: "Work".into(), block: "4:workLate call".into(), day: "2027-01-03".into(),
            minutes: 20, before: true, from: "Home".into(), to: "Office".into(),
        }]);
        // Without venues the 15-minute buffer applies.
        let mut candidates = candidates;
        candidates[0].event.location.clear();
        let result = review(&candidates, &spans, &[], &schedule(vec![
            item("Late call", "2026-12-31T23:50:00+08:00", "2027-01-01T00:10:00+08:00", true),
        ]), zone(), now);
        assert!(result.drafts[0].issues.is_empty(), "far-away commitments are fine");
        let year_end = [candidate("New year", "2027-01-01T00:05", "2027-01-01T01:00")];
        let result = review(&year_end, &spans_of(&year_end), &[], &schedule(vec![
            item("Countdown", "2026-12-31T23:00:00+08:00", "2026-12-31T23:55:00+08:00", true),
        ]), zone(), now);
        assert!(matches!(&result.drafts[0].issues[..], [Issue::Transition { minutes: 10, before: true, .. }]));
    }

    #[test]
    fn simultaneous_commitments_do_not_hide_a_venue_change() {
        let mut proposal = candidate("Review", "2027-01-04T14:20", "2027-01-04T15:00");
        proposal.event.location = "Studio".into();
        let mut remote = item("Client visit", "2027-01-04T13:30:00+08:00", "2027-01-04T14:00:00+08:00", true);
        remote.location = "Client office".into();
        let busy = item("Busy", "2027-01-04T13:45:00+08:00", "2027-01-04T14:00:00+08:00", false);
        let drafts = [proposal];
        let review = review(&drafts, &spans_of(&drafts), &[], &schedule(vec![remote, busy]), zone(), at("2027-01-01T00:00:00Z"));
        assert!(matches!(&review.drafts[0].issues[..], [Issue::Transition { minutes: 20, from, to, .. }]
            if from == "Client office" && to == "Studio"));
    }

    #[test]
    fn assumptions_are_findings_on_their_field() {
        let now = at("2027-01-01T00:00:00+08:00");
        let mut proposal = candidate("Lunch", "2027-04-09T12:00", "2027-04-09T12:30");
        proposal.event.assumptions = Assumptions {
            assumed_end: true,
            ambiguous_date: "next Friday".into(),
            alternative_venues: vec!["Cafe".into(), "Canteen".into()],
        };
        let candidates = [proposal];
        let result = review(&candidates, &spans_of(&candidates), &[], &schedule(Vec::new()), zone(), now);
        let fields: Vec<_> = result.drafts[0].issues.iter().map(|issue| match issue {
            Issue::Assumption { field, .. } => *field,
            _ => panic!("unexpected {issue:?}"),
        }).collect();
        assert_eq!(fields, ["start", "end", "location"]);
        assert!(matches!(&result.drafts[0].issues[2], Issue::Assumption { message, .. } if message.contains("Cafe or Canteen")));
        // An invalid range comes first, and names the end when the start is fine.
        let backwards = [candidate("Backwards", "2027-04-09T12:00", "2027-04-09T11:00")];
        let result = review(&backwards, &spans_of(&backwards), &[], &schedule(Vec::new()), zone(), now);
        assert!(matches!(&result.drafts[0].issues[..], [Issue::Invalid { field: "end", .. }]));
        // Saving drops assumptions, which are review-only.
        assert_eq!(candidates[0].event.clone().normalized().unwrap().assumptions, Assumptions::default());
    }

    #[test]
    fn incomplete_coverage_is_never_free() {
        let (start, end) = (at("2027-04-09T14:00:00+08:00"), at("2027-04-09T15:00:00+08:00"));
        let mut partial = schedule(Vec::new());
        partial.complete = false;
        assert_eq!(partial.availability(start, end), "Unknown");
        assert_eq!(schedule(Vec::new()).availability(start, end), "Free");
        // A changed busy interval changes the key even when the state stays Busy.
        let one = schedule(vec![item("A", "2027-04-09T14:00:00+08:00", "2027-04-09T14:30:00+08:00", true)]);
        let two = schedule(vec![item("A", "2027-04-09T14:00:00+08:00", "2027-04-09T14:45:00+08:00", true)]);
        let preview = Preview { state: one.availability(start, end), key: one.availability_key(start, end) };
        assert!(!preview.needs_review("Busy", &one.availability_key(start, end)));
        assert!(preview.needs_review("Busy", &two.availability_key(start, end)));
        assert!(!Preview { state: "Free", key: String::new() }.needs_review("Unknown", ""));
    }

    #[test]
    fn far_apart_events_show_only_their_weeks_in_query_sized_ranges() {
        let now = at("2027-01-01T00:00:00+08:00");
        let candidates = [
            candidate("A", "2027-04-02T18:00", "2027-04-02T22:00"),
            candidate("B", "2028-04-02T18:00", "2028-04-02T22:00"),
        ];
        let shown = weeks(&candidates, &spans_of(&candidates), zone(), now);
        assert_eq!(shown.len(), 2);
        assert_eq!(ranges(&shown).len(), 2);
        let none = [candidate("x", "", "")];
        assert_eq!(weeks(&none, &spans_of(&none), zone(), now)[0].to_string(), "2026-12-28");
        // A partial draft with only a date still shows its week.
        let dated = [candidate("Dated", "2027-04-09", "")];
        assert_eq!(weeks(&dated, &spans_of(&dated), zone(), now)[0].to_string(), "2027-04-05");
        let long: Vec<NaiveDate> = (0..30)
            .map(|n| NaiveDate::from_ymd_opt(2027, 1, 4).unwrap() + Duration::days(7 * n))
            .collect();
        let split = ranges(&long);
        assert_eq!(split.len(), 2);
        assert!(split.iter().all(|(a, b)| (*b - *a).num_days() <= QUERY_DAYS));
    }

    #[tokio::test]
    #[ignore = "requires a disposable Scheduley demo and scoped credentials"]
    async fn scheduley_demo_contract() {
        let url = endpoint(&std::env::var("CLICKIEE_TEST_SCHEDULEY_URL").unwrap()).unwrap();
        let revoked = std::env::var("CLICKIEE_TEST_REVOKED_TOKEN").unwrap();
        let token = std::env::var("CLICKIEE_TEST_SCHEDULEY_TOKEN").unwrap();
        let dead = Client::with_token(url.clone(), revoked).unwrap();
        assert_eq!(dead.calendars().await.err().unwrap().code, Some(StatusCode::UNAUTHORIZED));
        let client = Client::with_token(url, token).unwrap();
        // Every shared calendar is listed with its grants; only one accepts writes.
        let calendars = client.calendars().await.unwrap();
        assert_eq!(calendars.len(), 3);
        assert!(calendars.iter().all(|calendar| calendar.grants.is_some()));
        assert_eq!(
            calendars.iter().filter(|calendar| calendar.writable).map(|calendar| calendar.id.as_str()).collect::<Vec<_>>(),
            ["personal"]
        );
        let draft = draft("Contract test", "2030-01-03T16:00", "2030-01-03T16:30").normalized().unwrap();
        let before = client.preview(&draft).await.unwrap().state;
        assert_ne!(before, "Busy");
        let mut body = Mutation {
            operation_id: Uuid::new_v4(),
            calendar_id: "work".into(),
            event_id: None,
            version: None,
            event: Some(draft.clone()),
        };
        assert_eq!(client.mutate(&body).await.err().unwrap().code, Some(StatusCode::FORBIDDEN));
        body.calendar_id = "personal".into();
        let first = client.mutate(&body).await.unwrap().unwrap();
        let second = client.mutate(&body).await.unwrap().unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(first.version, second.version);
        assert_eq!(client.preview(&draft).await.unwrap().state, "Busy");
        let zone: Tz = "Asia/Singapore".parse().unwrap();
        let day = NaiveDate::from_ymd_opt(2030, 1, 3).unwrap();
        let schedule = client.schedule(zone, day, day.succ_opt().unwrap()).await.unwrap();
        assert_eq!(
            schedule.items.iter().filter(|item| item.event && item.title == "Contract test").count(),
            1
        );
        // The review flags a proposal on top of it, and the same event as a duplicate.
        let overlapping = Draft {
            title: "Workshop".into(),
            start: "2030-01-03T16:15".into(),
            end: "2030-01-03T17:00".into(),
            ..draft.clone()
        };
        let candidates = [
            Candidate { event: overlapping, selected: true },
            Candidate { event: draft.clone(), selected: true },
        ];
        let spans = spans_of(&candidates);
        let shown = weeks(&candidates, &spans, zone, Utc::now());
        let result = review(&candidates, &spans, &shown, &schedule, zone, Utc::now());
        assert!(matches!(&result.drafts[0].issues[0],
            Issue::Conflict { with, minutes: 15, .. } if with == "Contract test"));
        assert!(matches!(result.drafts[1].issues[0], Issue::Duplicate { .. }));
        let mut undo = Mutation {
            operation_id: Uuid::new_v4(),
            calendar_id: first.calendar_id,
            event_id: Some(first.id),
            version: Some("an-old-version".into()),
            event: None,
        };
        assert!(!client.mutate(&undo).await.err().unwrap().retryable);
        undo.operation_id = Uuid::new_v4();
        undo.version = Some(first.version);
        assert!(client.mutate(&undo).await.unwrap().is_none());
        assert_eq!(client.preview(&draft).await.unwrap().state, before);
    }
}

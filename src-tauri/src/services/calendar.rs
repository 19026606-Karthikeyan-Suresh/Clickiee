use crate::services::privacy;
use chrono::{DateTime, Datelike, Duration, LocalResult, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use reqwest::{Method, StatusCode, Url};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{collections::HashMap, net::IpAddr};
use uuid::Uuid;

#[derive(Clone, Deserialize, Serialize)]
pub struct Calendar {
    pub id: String,
    pub name: String,
    pub writable: bool,
    pub primary: bool,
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
}

#[derive(Clone, Deserialize)]
pub struct Event {
    pub id: String,
    pub calendar_id: String,
    pub version: String,
    #[serde(default)]
    pub html_link: Option<String>,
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
    pub calendar_id: String,
    pub title: String,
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

    pub fn extend(&mut self, other: Schedule) {
        self.items.extend(other.items);
        self.busy.extend(other.busy);
        self.complete &= other.complete;
    }
}

#[derive(Serialize)]
pub struct Preview {
    pub state: &'static str,
}

impl Preview {
    pub fn needs_review(&self, previous: &str) -> bool {
        matches!(
            (previous, self.state),
            ("Free" | "Unknown", "Busy") | ("Free" | "Busy", "Unknown")
        )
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

/// A problem with one proposed event. Times are local wall times.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Issue {
    /// Overlaps something already on the calendar.
    Conflict {
        with: String,
        busy_only: bool,
        start: String,
        end: String,
    },
    /// Overlaps another selected proposed event (by index).
    Overlap {
        with: usize,
        start: String,
        end: String,
    },
    /// An event with the same title and times is already on the calendar.
    Duplicate { with: String },
    /// It ends before now.
    Past,
    /// The time can't be used as entered.
    Invalid { message: String },
}

#[derive(Debug, Serialize)]
pub struct Shown {
    pub calendar_id: String,
    pub title: String,
    pub start: String,
    pub end: String,
    pub all_day: bool,
    pub busy: bool,
    pub event: bool,
}

#[derive(Debug, Serialize)]
pub struct Checked {
    /// Local wall time (`YYYY-MM-DDTHH:MM`, or a date when all-day); empty
    /// when the entered time is invalid.
    pub start: String,
    pub end: String,
    pub availability: &'static str,
    pub issues: Vec<Issue>,
}

#[derive(Debug, Serialize)]
pub struct Review {
    /// Mondays of the weeks to show, in order.
    pub weeks: Vec<String>,
    pub existing: Vec<Shown>,
    pub drafts: Vec<Checked>,
    /// Every calendar's free/busy could be read.
    pub complete: bool,
    /// Why the calendar could not be read at all, if so.
    pub notice: Option<String>,
    /// Now, as local wall time.
    pub now: String,
}

fn wall(time: DateTime<Utc>, zone: Tz, all_day: bool) -> String {
    let local = time.with_timezone(&zone);
    if all_day {
        local.format("%Y-%m-%d").to_string()
    } else {
        local.format("%Y-%m-%dT%H:%M").to_string()
    }
}

fn monday(date: NaiveDate) -> NaiveDate {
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
pub fn weeks(spans: &[Span], zone: Tz, now: DateTime<Utc>) -> Vec<NaiveDate> {
    let mut found: Vec<NaiveDate> = Vec::new();
    for (start, end) in spans.iter().flatten() {
        let first = monday(start.with_timezone(&zone).date_naive());
        let last = monday(
            (*end - Duration::seconds(1))
                .with_timezone(&zone)
                .date_naive(),
        );
        let mut week = first;
        while week <= last && found.len() < 64 {
            found.push(week);
            week += Duration::days(7);
        }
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
            Some(range) if range.1 == week && (end - range.0).num_days() <= QUERY_DAYS => {
                range.1 = end;
            }
            _ => ranges.push((week, end)),
        }
    }
    ranges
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
    let first = weeks.first().copied();
    let last = weeks.last().map(|week| *week + Duration::days(7));
    let shown = |item: &Item| {
        let (Some(first), Some(last)) = (first, last) else {
            return false;
        };
        let start = item.start.with_timezone(&zone).date_naive();
        let end = item.end.with_timezone(&zone).date_naive();
        start < last && end >= first
    };
    let drafts = candidates
        .iter()
        .zip(spans)
        .enumerate()
        .map(|(index, (candidate, span))| {
            let all_day = candidate.event.all_day;
            let (start, end) = match span {
                Ok(span) => *span,
                Err(message) => {
                    return Checked {
                        start: String::new(),
                        end: String::new(),
                        availability: "Unknown",
                        issues: vec![Issue::Invalid {
                            message: message.clone(),
                        }],
                    };
                }
            };
            let mut issues = Vec::new();
            let title = candidate.event.title.trim();
            let duplicate = schedule.items.iter().find(|item| {
                item.event
                    && item.start == start
                    && item.end == end
                    && item.title.trim().eq_ignore_ascii_case(title)
            });
            if let Some(item) = duplicate {
                issues.push(Issue::Duplicate {
                    with: item.title.clone(),
                });
            }
            for item in &schedule.items {
                if issues.len() >= 4 {
                    break;
                }
                let same = duplicate.is_some_and(|found| std::ptr::eq(found, item));
                if !same
                    && overlaps(start, end, item.start, item.end)
                    && (all_day == item.all_day || !item.event)
                {
                    issues.push(Issue::Conflict {
                        with: item.title.clone(),
                        busy_only: !item.event,
                        start: wall(start.max(item.start), zone, all_day && item.all_day),
                        end: wall(end.min(item.end), zone, all_day && item.all_day),
                    });
                }
            }
            if candidate.selected {
                for (other, (peer, peer_span)) in candidates.iter().zip(spans).enumerate() {
                    if let Ok((a, b)) = peer_span
                        && other != index
                        && peer.selected
                        && peer.event.all_day == all_day
                        && overlaps(start, end, *a, *b)
                    {
                        issues.push(Issue::Overlap {
                            with: other,
                            start: wall(start.max(*a), zone, all_day),
                            end: wall(end.min(*b), zone, all_day),
                        });
                    }
                }
            }
            if end <= now {
                issues.push(Issue::Past);
            }
            Checked {
                start: wall(start, zone, all_day),
                end: wall(end, zone, all_day),
                availability: schedule.availability(start, end),
                issues,
            }
        })
        .collect();
    let mut existing: Vec<Shown> = schedule
        .items
        .iter()
        .filter(|item| shown(item))
        .map(|item| Shown {
            calendar_id: item.calendar_id.clone(),
            title: item.title.clone(),
            start: wall(item.start, zone, item.all_day),
            end: wall(item.end, zone, item.all_day),
            all_day: item.all_day,
            busy: item.busy,
            event: item.event,
        })
        .collect();
    existing.sort_by(|a, b| a.start.cmp(&b.start));
    Review {
        weeks: weeks.iter().map(ToString::to_string).collect(),
        existing,
        drafts,
        complete: schedule.complete,
        notice: None,
        now: wall(now, zone, false),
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
    code: Option<StatusCode>,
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

    fn temporary(message: &'static str) -> Self {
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

pub struct Client {
    http: reqwest::Client,
    url: Url,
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
        body: Option<&Mutation>,
    ) -> Result<T, Error> {
        let mut request = self
            .http
            .request(method, self.url.join(path).expect("static API path"))
            .bearer_auth(&self.token)
            .query(query);
        if let Some(body) = body {
            request = request.json(body);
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
        let mut availability: HashMap<String, Vec<Interval>> = HashMap::new();
        let mut covered: HashMap<String, usize> = HashMap::new();
        let mut details: Vec<Event> = Vec::new();
        let mut windows = 0;
        let mut from = first;
        while from < last {
            let to = (from + Duration::days(QUERY_DAYS)).min(last);
            let query = [
                ("start", from.to_string()),
                ("end", to.to_string()),
                ("time_zone", zone.to_string()),
            ];
            let (free, events) = tokio::join!(
                self.request::<HashMap<String, Vec<Interval>>>(
                    Method::GET,
                    "v1/free-busy",
                    &query,
                    None
                ),
                self.request::<Vec<Event>>(Method::GET, "v1/events", &query, None)
            );
            windows += 1;
            match free {
                Ok(map) => {
                    for (id, intervals) in map {
                        *covered.entry(id.clone()).or_default() += 1;
                        availability.entry(id).or_default().extend(intervals);
                    }
                }
                Err(err) if err.code == Some(StatusCode::FORBIDDEN) || err.retryable => {}
                Err(err) => return Err(err.message.into()),
            }
            match events {
                Ok(events) => details.extend(events),
                Err(err) if err.code == Some(StatusCode::FORBIDDEN) || err.retryable => {}
                Err(err) => return Err(err.message.into()),
            }
            from = to;
        }
        let complete = !calendars.is_empty()
            && calendars
                .iter()
                .all(|calendar| covered.get(&calendar.id) == Some(&windows));
        details.sort_by(|a, b| (&a.calendar_id, &a.id).cmp(&(&b.calendar_id, &b.id)));
        details.dedup_by(|a, b| a.calendar_id == b.calendar_id && a.id == b.id);
        let busy_in = |calendar: &str, start, end| {
            availability.get(calendar).is_some_and(|intervals| {
                intervals
                    .iter()
                    .any(|interval| overlaps(start, end, interval.start, interval.end))
            })
        };
        let mut items: Vec<Item> = details
            .into_iter()
            .filter_map(|item| {
                let event_zone = if item.draft.all_day {
                    zone
                } else {
                    item.draft.zone().unwrap_or(zone)
                };
                let (start, end) = item.draft.bounds_in(event_zone).ok()?;
                Some(Item {
                    busy: busy_in(&item.calendar_id, start, end),
                    title: privacy::scrub(&item.draft.title).0,
                    all_day: item.draft.all_day,
                    calendar_id: item.calendar_id,
                    start,
                    end,
                    event: true,
                })
            })
            .collect();
        let mut busy = Vec::new();
        for (calendar_id, intervals) in &availability {
            for interval in intervals {
                busy.push((interval.start, interval.end));
                if !items.iter().any(|item| {
                    item.calendar_id == *calendar_id
                        && item.start == interval.start
                        && item.end == interval.end
                }) {
                    items.push(Item {
                        calendar_id: calendar_id.clone(),
                        title: "Busy".into(),
                        start: interval.start,
                        end: interval.end,
                        all_day: false,
                        busy: true,
                        event: false,
                    });
                }
            }
        }
        items.sort_by_key(|item| item.start);
        Ok(Schedule {
            items,
            busy,
            complete,
        })
    }

    /// Whether `event`'s time is free, busy or unknown right now.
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
        })
    }

    pub async fn mutate(&self, mutation: &Mutation) -> Result<Option<Event>, Error> {
        let method = if mutation.event.is_some() {
            Method::POST
        } else {
            Method::DELETE
        };
        let receipt: Receipt = self
            .request(method.clone(), "v1/events", &[], Some(mutation))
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

fn overlaps(a: DateTime<Utc>, b: DateTime<Utc>, c: DateTime<Utc>, d: DateTime<Utc>) -> bool {
    a < d && c < b
}

impl Draft {
    pub fn zone(&self) -> Result<Tz, String> {
        self.time_zone
            .parse()
            .map_err(|_| "Enter a valid IANA time zone.".into())
    }

    fn bounds_in(&self, zone: Tz) -> Result<(DateTime<Utc>, DateTime<Utc>), String> {
        let parse = |value: &str| -> Result<DateTime<Utc>, String> {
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
        };
        let (start, end) = (parse(&self.start)?, parse(&self.end)?);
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
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_endpoint_and_prevents_credential_in_url() {
        assert!(endpoint("http://127.0.0.1:8000/").is_ok());
        assert!(
            endpoint("https://scheduley.example/api")
                .unwrap()
                .as_str()
                .ends_with("/api/")
        );
        assert!(endpoint("http://scheduley.example").is_err());
        assert!(endpoint("https://user:pass@scheduley.example").is_err());
    }

    #[test]
    fn handles_dst_and_adjacent_events() {
        let mut draft = Draft {
            title: "Meeting".into(),
            start: "2025-11-02T01:30".into(),
            end: "2025-11-02T02:30".into(),
            all_day: false,
            time_zone: "America/New_York".into(),
            location: String::new(),
            notes: String::new(),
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
        Candidate {
            event: Draft {
                title: title.into(),
                start: start.into(),
                end: end.into(),
                all_day: false,
                time_zone: "Asia/Singapore".into(),
                location: String::new(),
                notes: String::new(),
            },
            selected: true,
        }
    }

    fn item(title: &str, start: &str, end: &str, event: bool) -> Item {
        Item {
            calendar_id: "personal".into(),
            title: title.into(),
            start: at(start),
            end: at(end),
            all_day: false,
            busy: true,
            event,
        }
    }

    #[test]
    fn review_flags_conflicts_overlaps_duplicates_and_past_events() {
        let zone: Tz = "Asia/Singapore".parse().unwrap();
        let now = at("2027-04-05T12:00:00+08:00");
        let mut candidates = vec![
            candidate("Dry Run #1", "2027-04-02T18:00", "2027-04-02T22:00"),
            candidate("Dry Run #2", "2027-04-06T18:00", "2027-04-06T22:00"),
            candidate(
                "Facilitator Training",
                "2027-04-09T15:00",
                "2027-04-09T21:00",
            ),
            candidate("Office hours", "2027-04-09T20:00", "2027-04-09T21:30"),
            candidate(
                "Basic GitHub Workshop",
                "2027-04-14T18:00",
                "2027-04-14T22:00",
            ),
            candidate("No time", "", ""),
            candidate("Lab", "2027-04-14T22:00", "2027-04-14T23:00"),
        ];
        let schedule = Schedule {
            items: vec![
                item(
                    "CS2040 Lab",
                    "2027-04-06T17:00:00+08:00",
                    "2027-04-06T19:00:00+08:00",
                    true,
                ),
                item(
                    "Busy",
                    "2027-04-09T14:00:00+08:00",
                    "2027-04-09T15:00:00+08:00",
                    false,
                ),
                item(
                    "basic github workshop",
                    "2027-04-14T18:00:00+08:00",
                    "2027-04-14T22:00:00+08:00",
                    true,
                ),
            ],
            busy: vec![(
                at("2027-04-06T17:00:00+08:00"),
                at("2027-04-06T19:00:00+08:00"),
            )],
            complete: true,
        };
        let spans = spans_of(&candidates);
        let shown = weeks(&spans, zone, now);
        assert_eq!(
            shown.iter().map(ToString::to_string).collect::<Vec<_>>(),
            ["2027-03-29", "2027-04-05", "2027-04-12"]
        );
        let result = review(&candidates, &spans, &shown, &schedule, zone, now);
        let issues = |index: usize| result.drafts[index].issues.clone();
        assert_eq!(issues(0), [Issue::Past]);
        assert_eq!(
            issues(1),
            [Issue::Conflict {
                with: "CS2040 Lab".into(),
                busy_only: false,
                start: "2027-04-06T18:00".into(),
                end: "2027-04-06T19:00".into(),
            }]
        );
        assert_eq!(result.drafts[1].availability, "Busy");
        // Touching the busy block at 15:00 is not a conflict.
        assert_eq!(
            issues(2),
            [Issue::Overlap {
                with: 3,
                start: "2027-04-09T20:00".into(),
                end: "2027-04-09T21:00".into(),
            }]
        );
        assert_eq!(result.drafts[2].availability, "Free");
        assert_eq!(
            issues(4),
            [Issue::Duplicate {
                with: "basic github workshop".into()
            }]
        );
        assert!(matches!(&issues(5)[..], [Issue::Invalid { .. }]));
        assert_eq!(result.drafts[5].start, "");
        assert!(issues(6).is_empty(), "touching the end is fine");
        assert_eq!(result.drafts[1].start, "2027-04-06T18:00");
        assert_eq!(result.existing.len(), 3);
        // Unselected events don't count as overlaps.
        candidates[3].selected = false;
        let result = review(&candidates, &spans, &shown, &schedule, zone, now);
        assert!(result.drafts[2].issues.is_empty());
    }

    #[test]
    fn far_apart_events_show_only_their_weeks_in_query_sized_ranges() {
        let zone: Tz = "Asia/Singapore".parse().unwrap();
        let now = at("2027-01-01T00:00:00+08:00");
        let candidates = [
            candidate("A", "2027-04-02T18:00", "2027-04-02T22:00"),
            candidate("B", "2028-04-02T18:00", "2028-04-02T22:00"),
        ];
        let shown = weeks(&spans_of(&candidates), zone, now);
        assert_eq!(shown.len(), 2);
        assert_eq!(ranges(&shown).len(), 2);
        let none = weeks(&spans_of(&[candidate("x", "", "")]), zone, now);
        assert_eq!(none[0].to_string(), "2026-12-28");
        let long: Vec<NaiveDate> = (0..30)
            .map(|n| NaiveDate::from_ymd_opt(2027, 1, 4).unwrap() + Duration::days(7 * n))
            .collect();
        let split = ranges(&long);
        assert_eq!(split.len(), 2);
        assert!(
            split
                .iter()
                .all(|(a, b)| (*b - *a).num_days() <= QUERY_DAYS)
        );
    }

    #[tokio::test]
    #[ignore = "requires a disposable Scheduley demo and scoped credentials"]
    async fn scheduley_demo_contract() {
        let url = endpoint(&std::env::var("CLICKIEE_TEST_SCHEDULEY_URL").unwrap()).unwrap();
        let revoked = std::env::var("CLICKIEE_TEST_REVOKED_TOKEN").unwrap();
        let token = std::env::var("CLICKIEE_TEST_SCHEDULEY_TOKEN").unwrap();
        let dead = Client::with_token(url.clone(), revoked).unwrap();
        assert_eq!(
            dead.calendars().await.err().unwrap().code,
            Some(StatusCode::UNAUTHORIZED)
        );
        let client = Client::with_token(url, token).unwrap();
        assert_eq!(client.calendars().await.unwrap().len(), 3);
        let draft = Draft {
            title: "Contract test".into(),
            start: "2030-01-03T16:00".into(),
            end: "2030-01-03T16:30".into(),
            all_day: false,
            time_zone: "Asia/Singapore".into(),
            location: String::new(),
            notes: String::new(),
        }
        .normalized()
        .unwrap();
        assert_eq!(client.preview(&draft).await.unwrap().state, "Unknown");
        let mut body = Mutation {
            operation_id: Uuid::new_v4(),
            calendar_id: "work".into(),
            event_id: None,
            version: None,
            event: Some(draft.clone()),
        };
        assert_eq!(
            client.mutate(&body).await.err().unwrap().code,
            Some(StatusCode::FORBIDDEN)
        );
        body.calendar_id = "personal".into();
        let first = client.mutate(&body).await.unwrap().unwrap();
        let second = client.mutate(&body).await.unwrap().unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(first.version, second.version);
        assert_eq!(client.preview(&draft).await.unwrap().state, "Busy");
        let zone: Tz = "Asia/Singapore".parse().unwrap();
        let day = NaiveDate::from_ymd_opt(2030, 1, 3).unwrap();
        let schedule = client
            .schedule(zone, day, day.succ_opt().unwrap())
            .await
            .unwrap();
        assert_eq!(
            schedule
                .items
                .iter()
                .filter(|item| item.event && item.title == "Contract test")
                .count(),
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
            Candidate {
                event: overlapping,
                selected: true,
            },
            Candidate {
                event: draft.clone(),
                selected: true,
            },
        ];
        let spans = spans_of(&candidates);
        let shown = weeks(&spans, zone, Utc::now());
        let result = review(&candidates, &spans, &shown, &schedule, zone, Utc::now());
        assert!(
            matches!(result.drafts[0].issues[0], Issue::Conflict { ref with, .. } if with == "Contract test")
        );
        assert!(matches!(
            result.drafts[1].issues[0],
            Issue::Duplicate { .. }
        ));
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
        assert_eq!(client.preview(&draft).await.unwrap().state, "Unknown");
    }
}

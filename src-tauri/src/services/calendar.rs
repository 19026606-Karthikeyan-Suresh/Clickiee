use crate::services::{privacy, settings};
use chrono::{DateTime, Duration, LocalResult, NaiveDate, NaiveDateTime, TimeZone, Utc};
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

#[derive(Serialize)]
pub struct TimelineItem {
    calendar_id: String,
    title: String,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    busy: bool,
}

#[derive(Serialize)]
pub struct Preview {
    state: &'static str,
    timeline: Vec<TimelineItem>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    candidate_start: DateTime<Utc>,
    candidate_end: DateTime<Utc>,
}

impl Preview {
    pub fn needs_review(&self, previous: &str) -> bool {
        matches!(
            (previous, self.state),
            ("Free" | "Unknown", "Busy") | ("Free" | "Busy", "Unknown")
        )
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
    pub fn new(settings: &settings::Settings) -> Result<Self, String> {
        let url = endpoint(&settings.scheduley_url)?;
        let token = settings::credential(url.as_str())?;
        Self::with_token(url, token)
    }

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

    pub async fn preview(&self, event: &Draft) -> Result<Preview, String> {
        let (start, end) = event.bounds()?;
        let zone = event.zone()?;
        let left = start - Duration::hours(12);
        let right = end + Duration::hours(12);
        let date_start = left.with_timezone(&zone).date_naive();
        let date_end = (right - Duration::nanoseconds(1))
            .with_timezone(&zone)
            .date_naive()
            .succ_opt()
            .ok_or("The proposed time is out of range.")?;
        if (date_end - date_start).num_days() > 120 {
            return Err("The preview exceeds Scheduley’s 120-day query range.".into());
        }
        let query = [
            ("start", date_start.to_string()),
            ("end", date_end.to_string()),
            ("time_zone", zone.to_string()),
        ];
        let (calendars, availability, details) = tokio::join!(
            self.calendars(),
            self.request::<HashMap<String, Vec<Interval>>>(
                Method::GET,
                "v1/free-busy",
                &query,
                None
            ),
            self.request::<Vec<Event>>(Method::GET, "v1/events", &query, None)
        );
        let calendars = calendars.map_err(|err| err.message)?;
        let availability = match availability {
            Ok(map) => map,
            Err(err) if err.code == Some(StatusCode::FORBIDDEN) || err.retryable => HashMap::new(),
            Err(err) => return Err(err.message.into()),
        };
        let details = match details {
            Ok(events) => events,
            Err(err) if err.code == Some(StatusCode::FORBIDDEN) || err.retryable => Vec::new(),
            Err(err) => return Err(err.message.into()),
        };
        let busy = availability
            .values()
            .flatten()
            .any(|interval| overlaps(start, end, interval.start, interval.end));
        let complete = !calendars.is_empty()
            && calendars
                .iter()
                .all(|cal| availability.contains_key(&cal.id));
        let mut timeline: Vec<_> = details
            .into_iter()
            .filter_map(|item| {
                let event_zone = if item.draft.all_day {
                    zone
                } else {
                    item.draft.zone().ok()?
                };
                let (start, end) = item.draft.bounds_in(event_zone).ok()?;
                overlaps(left, right, start, end).then(|| TimelineItem {
                    busy: availability
                        .get(&item.calendar_id)
                        .is_some_and(|intervals| {
                            intervals
                                .iter()
                                .any(|interval| overlaps(start, end, interval.start, interval.end))
                        }),
                    calendar_id: item.calendar_id,
                    title: privacy::scrub(&item.draft.title).0,
                    start,
                    end,
                })
            })
            .collect();
        for (calendar_id, intervals) in availability {
            for interval in intervals {
                if overlaps(left, right, interval.start, interval.end)
                    && !timeline.iter().any(|item| {
                        item.calendar_id == calendar_id
                            && item.start == interval.start
                            && item.end == interval.end
                    })
                {
                    timeline.push(TimelineItem {
                        calendar_id: calendar_id.clone(),
                        title: "Busy".into(),
                        start: interval.start,
                        end: interval.end,
                        busy: true,
                    });
                }
            }
        }
        timeline.sort_by_key(|item| item.start);
        Ok(Preview {
            state: if busy {
                "Busy"
            } else if complete {
                "Free"
            } else {
                "Unknown"
            },
            timeline,
            start: left,
            end: right,
            candidate_start: start,
            candidate_end: end,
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
    fn zone(&self) -> Result<Tz, String> {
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

    fn bounds(&self) -> Result<(DateTime<Utc>, DateTime<Utc>), String> {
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
        let preview = client.preview(&draft).await.unwrap();
        assert_eq!(preview.state, "Busy");
        assert_eq!(
            preview
                .timeline
                .iter()
                .filter(|event| event.title == "Contract test")
                .count(),
            1
        );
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

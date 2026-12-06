use crate::{
    app::{self, AppState},
    platform::win::reminder,
    services::{
        ai::MAX_EVENTS,
        calendar::{self, Candidate, Client, Draft, Mutation, Schedule},
        practice,
        settings,
    },
};
use chrono::{NaiveDate, NaiveTime, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    sync::{Mutex, atomic::{AtomicU64, Ordering}},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, WebviewWindow};
use uuid::Uuid;

#[derive(Deserialize)]
pub struct Chosen {
    key: String,
    calendar_id: String,
    event: Draft,
    availability: String,
    #[serde(default)]
    availability_key: String,
}

#[derive(Serialize)]
pub struct CalendarList {
    connection: [u8; 32],
    calendars: Vec<calendar::Calendar>,
}

#[derive(Clone, Serialize)]
pub struct ResultRow {
    key: String,
    title: String,
    status: &'static str,
    message: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    link: Option<String>,
}

struct Entry {
    mutation: Mutation,
    assignment_reminder: bool,
    result: ResultRow,
    undo: Option<Mutation>,
}

struct Batch {
    id: Uuid,
    identity: [u8; 32],
    rows: Vec<Entry>,
    undo_until: Instant,
}

#[derive(Default)]
pub struct Bookings(Mutex<Vec<Batch>>);

impl Batch {
    fn pending(&self) -> bool {
        self.rows.iter().any(|entry| matches!(entry.result.status, "retry" | "reminder_retry" | "cancel_retry"))
    }
}

impl Bookings {
    fn remember(&self, batch: Batch) {
        let mut history = self.0.lock().unwrap();
        let old = history.len().saturating_sub(4);
        let mut index = 0;
        history.retain(|item| {
            let keep = index >= old || item.pending() || item.undo_until > Instant::now();
            index += 1;
            keep
        });
        history.push(batch);
    }
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Outcome {
    Review {
        changed: Vec<String>,
    },
    Results {
        id: Uuid,
        rows: Vec<ResultRow>,
        undo_ms: u64,
    },
}

pub(super) fn connection(app: &AppHandle) -> Result<(Client, [u8; 32]), String> {
    let config = settings::load(app)?;
    let url = calendar::endpoint(&config.scheduley_url)?;
    let token = settings::credential(url.as_str())?;
    let mut hash = Sha256::new();
    hash.update(url.as_str());
    hash.update([0]);
    hash.update(&token);
    Ok((Client::with_token(url, token)?, hash.finalize().into()))
}

fn result(rows: &[Entry], id: Uuid, until: Instant) -> Outcome {
    Outcome::Results {
        id,
        rows: rows.iter().map(|entry| entry.result.clone()).collect(),
        undo_ms: until.saturating_duration_since(Instant::now()).as_millis() as u64,
    }
}

#[tauri::command]
pub async fn calendars(app: AppHandle, window: WebviewWindow) -> Result<CalendarList, String> {
    app::allow(&window, &["panel", "settings"])?;
    let (client, connection) = connection(&app)?;
    let calendars = client.calendars().await.map_err(|err| err.message)?;
    Ok(CalendarList {
        connection,
        calendars,
    })
}

/// How long a fetched calendar range is reused while the user edits.
const SCHEDULE_TTL: Duration = Duration::from_secs(60);

type RangeKey = ([u8; 32], String, NaiveDate, NaiveDate);

/// Recently fetched calendar ranges (scrubbed titles and times only), so
/// re-checking edits doesn't query Scheduley every time. Cleared on writes.
static SCHEDULES: Mutex<Vec<(RangeKey, Instant, Schedule)>> = Mutex::new(Vec::new());
static SCHEDULE_REVISION: AtomicU64 = AtomicU64::new(0);

fn forget_schedules() {
    let mut cache = SCHEDULES.lock().unwrap();
    SCHEDULE_REVISION.fetch_add(1, Ordering::Relaxed);
    cache.clear();
}

async fn schedule(
    client: &Client,
    identity: [u8; 32],
    zone: Tz,
    first: NaiveDate,
    last: NaiveDate,
) -> Result<Schedule, String> {
    let key = (identity, zone.to_string(), first, last);
    let revision = {
        let mut cache = SCHEDULES.lock().unwrap();
        cache.retain(|(_, at, _)| at.elapsed() < SCHEDULE_TTL);
        if let Some((_, _, found)) = cache.iter().find(|(prior, _, _)| *prior == key) {
            return Ok(found.clone());
        }
        SCHEDULE_REVISION.load(Ordering::Relaxed)
    };
    let fetched = client.schedule(zone, first, last).await?;
    let mut cache = SCHEDULES.lock().unwrap();
    if fetched.complete && SCHEDULE_REVISION.load(Ordering::Relaxed) == revision {
        cache.retain(|(prior, _, _)| *prior != key);
        if cache.len() >= 8 { cache.remove(0); }
        cache.push((key, Instant::now(), fetched.clone()));
    }
    Ok(fetched)
}

/// The proposed events on a week grid with everything already on the
/// calendars, and the problems each one would cause. Works without a
/// Scheduley connection too: the grid then shows only the proposals.
#[tauri::command]
pub async fn calendar_review(
    app: AppHandle,
    window: WebviewWindow,
    session: u64,
    drafts: Vec<Candidate>,
    view_week: Option<NaiveDate>,
    refresh: bool,
) -> Result<calendar::Review, String> {
    app::allow(&window, &["panel"])?;
    if drafts.len() > MAX_EVENTS {
        return Err(format!("Review up to {MAX_EVENTS} events at a time."));
    }
    let zone: Tz = settings::load(&app)?
        .time_zone
        .parse()
        .map_err(|_| "The configured time zone is invalid.")?;
    app.state::<AppState>().check(session)?;
    if refresh { forget_schedules(); }
    let now = Utc::now();
    let spans = calendar::spans_of(&drafts);
    let weeks = calendar::weeks(&drafts, &spans, zone, now);
    let mut visible = weeks.clone();
    if let Some(week) = view_week {
        visible.push(calendar::monday(week));
        visible.sort_unstable();
        visible.dedup();
    }
    let mut notice = None;
    let mut found = Schedule {
        complete: true,
        ..Schedule::default()
    };
    match connection(&app) {
        Ok((client, identity)) => {
            for (first, last) in calendar::ranges(&visible) {
                match schedule(&client, identity, zone, first, last).await {
                    Ok(part) => found.extend(part),
                    Err(error) => {
                        notice = Some(error);
                        found.complete = false;
                    }
                }
            }
        }
        Err(_) => {
            notice = Some("Connect Scheduley in Settings to see your calendar here.".into());
            found.complete = false;
        }
    }
    let mut review = calendar::review(&drafts, &spans, &weeks, &found, zone, now);
    review.notice = notice;
    app.state::<AppState>().check(session)?;
    Ok(review)
}

#[derive(Serialize)]
pub struct PracticePlan {
    pub drafts: Vec<Draft>,
    pub notice: Option<String>,
}

/// Practice sessions in free time before a deadline. Nothing is written: the
/// panel shows them as proposals the user may add.
#[tauri::command]
pub async fn plan_practice(
    app: AppHandle,
    window: WebviewWindow,
    session: u64,
    due: Draft,
) -> Result<PracticePlan, String> {
    app::allow(&window, &["panel"])?;
    let state = app.state::<AppState>();
    state.check(session)?;
    let mut config = settings::load(&app)?;
    config.sanitize_deadlines();
    let none = PracticePlan { drafts: Vec::new(), notice: None };
    if !config.practice.enabled || config.practice.sessions == 0 { return Ok(none); }
    let zone: Tz = config.time_zone.parse().map_err(|_| "The configured time zone is invalid.")?;
    let due = due.normalized()?;
    let (deadline, _) = due.bounds()?;
    let now = Utc::now();
    if deadline <= now { return Ok(none); }
    let time = |text: &str| NaiveTime::parse_from_str(text, "%H:%M").map_err(|_| "The practice hours are invalid.");
    let prefs = practice::Prefs {
        sessions: config.practice.sessions,
        minutes: config.practice.minutes,
        day_start: time(&config.practice.day_start)?,
        day_end: time(&config.practice.day_end)?,
        buffer: chrono::Duration::hours(i64::from(config.practice.buffer_hours)),
    };
    // Calendars are read at most this far back from the deadline.
    let from = now.max(deadline - chrono::Duration::days(120));
    let first = from.with_timezone(&zone).date_naive();
    let last = deadline.with_timezone(&zone).date_naive() + chrono::Duration::days(1);
    let mut busy = Vec::new();
    let mut notice = None;
    let unconnected = "Connect Scheduley to fit practice around your calendar.";
    match connection(&app) {
        Ok((client, identity)) => match schedule(&client, identity, zone, first, last).await {
            Ok(found) => {
                if !found.complete {
                    notice = Some("Couldn\u{2019}t see every calendar. Check these times.".to_owned());
                }
                busy = found.busy;
            }
            Err(_) => notice = Some(unconnected.to_owned()),
        },
        Err(_) => notice = Some(unconnected.to_owned()),
    }
    let drafts = practice::plan(&due.title, deadline, from, &busy, zone, &prefs);
    if drafts.is_empty() && notice.is_none() {
        notice = Some("No free time fits before the deadline.".into());
    }
    state.check(session)?;
    Ok(PracticePlan { drafts, notice })
}

#[tauri::command]
pub async fn add_selected(
    app: AppHandle,
    window: WebviewWindow,
    session: u64,
    chosen: Vec<Chosen>,
    approved_connection: [u8; 32],
) -> Result<Outcome, String> {
    app::allow(&window, &["panel"])?;
    let state = app.state::<AppState>();
    state.check(session)?;
    let _active = state
        .calendar_lock
        .try_lock()
        .map_err(|_| "A calendar change is already in progress.")?;
    if chosen.is_empty() || chosen.len() > MAX_EVENTS {
        return Err(format!("Select up to {MAX_EVENTS} events to add."));
    }
    let (client, identity) = connection(&app)?;
    let leads = reminder_leads(&app)?;
    if identity != approved_connection {
        return Err(
            "The Scheduley connection changed. Refresh the calendar list before adding events."
                .into(),
        );
    }
    let mut changed = Vec::new();
    let mut entries = Vec::new();
    for selected in chosen {
        if entries
            .iter()
            .any(|entry: &Entry| entry.result.key == selected.key)
        {
            return Err("Each selected event must be unique.".into());
        }
        let assignment_reminder = selected.event.assignment_reminder == Some(true);
        let event = selected.event.normalized()?;
        let title = event.title.clone();
        let current = client.preview(&event).await?;
        if current.needs_review(&selected.availability, &selected.availability_key) {
            changed.push(selected.key.clone());
        }
        entries.push(Entry {
            assignment_reminder,
            mutation: Mutation {
                operation_id: Uuid::new_v4(),
                calendar_id: selected.calendar_id,
                event_id: None,
                version: None,
                event: Some(event),
            },
            result: ResultRow {
                key: selected.key,
                title,
                status: "pending",
                message: "",
                link: None,
            },
            undo: None,
        });
    }
    if !changed.is_empty() {
        return Ok(Outcome::Review { changed });
    }
    state.check(session)?;
    let id = Uuid::new_v4();
    apply(&client, &mut entries, &app.config().identifier, &leads).await;
    forget_schedules();
    let undo_until = Instant::now() + Duration::from_secs(4);
    let output = result(&entries, id, undo_until);
    state.bookings.remember(Batch {
        id,
        identity,
        rows: entries,
        undo_until,
    });
    Ok(output)
}

#[tauri::command]
pub fn pending_batch(app: AppHandle, window: WebviewWindow) -> Result<Option<Outcome>, String> {
    app::allow(&window, &["panel"])?;
    let Ok((_, identity)) = connection(&app) else {
        return Ok(None);
    };
    let state = app.state::<AppState>();
    let lock = state.bookings.0.lock().unwrap();
    Ok(lock
        .iter()
        .find(|batch| batch.identity == identity && batch.pending())
        .map(|batch| result(&batch.rows, batch.id, batch.undo_until)))
}

pub(super) fn safe_link(link: &str) -> bool {
    reqwest::Url::parse(link).is_ok_and(|url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && matches!(
                url.host_str(),
                Some(
                    "calendar.google.com"
                        | "outlook.office.com"
                        | "outlook.live.com"
                        | "outlook.office365.com"
                )
            )
            || (url.scheme() == "https"
                && url.username().is_empty()
                && url.password().is_none()
                && url.host_str() == Some("www.google.com")
                && url.path().starts_with("/calendar/"))
    })
}

fn reminder_leads(app: &AppHandle) -> Result<Vec<u32>, String> {
    let mut config = settings::load(app)?;
    config.sanitize_deadlines();
    Ok(config.deadline_reminders)
}

fn schedule_reminder(entry: &mut Entry, app_id: &str, leads: &[u32]) {
    let event = entry.mutation.event.as_ref().expect("create mutation");
    let (due, _) = event.bounds().expect("validated before save");
    entry.result.status = "added";
    if leads.is_empty() {
        entry.result.message = "Added. Reminders are off in Settings.";
        return;
    }
    let at = reminder::deliveries(due, Utc::now(), leads);
    if at.is_empty() {
        entry.result.message = "Added. The deadline has passed.";
        return;
    }
    let local = due.with_timezone(&event.zone().expect("validated before save"));
    let date = format!("Due {} ({})", local.format("%b %e at %H:%M"), event.time_zone);
    match reminder::schedule(app_id, entry.mutation.operation_id, &at, &event.title, &date) {
        Ok(()) => entry.result.message = "Added with a Windows reminder.",
        Err(_) => {
            entry.result.status = "reminder_retry";
            entry.result.message = "Event added. Windows could not schedule the reminder. Check Clickiee’s notification settings and retry.";
        }
    }
}

fn cancel_reminder(entry: &mut Entry, app_id: &str) {
    if entry.assignment_reminder && reminder::cancel(app_id, entry.mutation.operation_id).is_err() {
        entry.result.status = "cancel_retry";
        entry.result.message = "Event removed. Retry to clear its Windows reminder.";
    } else {
        entry.result.status = "undone";
        entry.result.message = "Undone";
    }
}

async fn apply(client: &Client, entries: &mut [Entry], app_id: &str, leads: &[u32]) {
    for entry in entries.iter_mut() {
        match entry.result.status {
            "reminder_retry" => schedule_reminder(entry, app_id, leads),
            "cancel_retry" => cancel_reminder(entry, app_id),
            _ => {}
        }
    }
    for entry in entries
        .iter_mut()
        .filter(|entry| matches!(entry.result.status, "pending" | "retry"))
    {
        match client.mutate(&entry.mutation).await {
            Ok(Some(event)) => {
                entry.result.status = "added";
                entry.result.message = "Added";
                entry.result.link = event.html_link.filter(|link| safe_link(link));
                entry.undo = Some(Mutation {
                    operation_id: Uuid::new_v4(),
                    calendar_id: event.calendar_id,
                    event_id: Some(event.id),
                    version: Some(event.version),
                    event: None,
                });
                if entry.assignment_reminder { schedule_reminder(entry, app_id, leads); }
            }
            Ok(None) => unreachable!("create requires an event receipt"),
            Err(err) => {
                entry.result.status = if err.retryable { "retry" } else { "failed" };
                entry.result.message = err.message;
            }
        }
    }
}

#[tauri::command]
pub async fn finish_batch(
    app: AppHandle,
    window: WebviewWindow,
    id: Uuid,
    undo: bool,
) -> Result<Outcome, String> {
    app::allow(&window, &["panel"])?;
    let state = app.state::<AppState>();
    let _active = state
        .calendar_lock
        .try_lock()
        .map_err(|_| "A calendar change is already in progress.")?;
    let (client, identity) = connection(&app)?;
    let leads = reminder_leads(&app)?;
    let mut batch = {
        let mut lock = state.bookings.0.lock().unwrap();
        let index = lock
            .iter()
            .position(|batch| batch.id == id && batch.identity == identity)
            .ok_or("This calendar batch is no longer available for this connection.")?;
        if undo && Instant::now() > lock[index].undo_until {
            return Err("The Undo period has ended.".into());
        }
        lock.remove(index)
    };
    if undo {
        let calls: Vec<_> = batch
            .rows
            .iter_mut()
            .filter_map(|entry| entry.undo.take().map(|mutation| (entry, mutation)))
            .collect();
        for (entry, mutation) in calls {
            match client.mutate(&mutation).await {
                Ok(_) => {
                    entry.result.link = None;
                    cancel_reminder(entry, &app.config().identifier);
                }
                Err(err) => {
                    entry.result.status = "undo_failed";
                    entry.result.message = err.message;
                }
            }
        }
    } else {
        apply(&client, &mut batch.rows, &app.config().identifier, &leads).await;
        if batch.rows.iter().any(|entry| entry.undo.is_some()) {
            batch.undo_until = Instant::now() + Duration::from_secs(4);
        }
    }
    forget_schedules();
    let output = result(&batch.rows, batch.id, batch.undo_until);
    state.bookings.remember(batch);
    Ok(output)
}

#[tauri::command]
pub fn open_existing(app: AppHandle, window: WebviewWindow, session: u64, link: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    app::allow(&window, &["panel"])?;
    app.state::<AppState>().check(session)?;
    if !safe_link(&link) { return Err("This calendar link is unavailable.".into()); }
    app.opener().open_url(link, None::<&str>).map_err(|_| "Could not open the event.".into())
}

#[tauri::command]
pub fn open_event(
    app: AppHandle,
    window: WebviewWindow,
    id: Uuid,
    key: String,
) -> Result<(), String> {
    app::allow(&window, &["panel"])?;
    use tauri_plugin_opener::OpenerExt;
    let state = app.state::<AppState>();
    let link = state
        .bookings
        .0
        .lock()
        .unwrap()
        .iter()
        .find(|batch| batch.id == id)
        .and_then(|batch| batch.rows.iter().find(|entry| entry.result.key == key))
        .and_then(|entry| entry.result.link.clone())
        .ok_or("Scheduley did not return a calendar link for this event.")?;
    app.opener()
        .open_url(link, None::<&str>)
        .map_err(|_| "Could not open this calendar event.".into())
}

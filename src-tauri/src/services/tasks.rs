//! Scheduley task access and planned-day workload for the calendar review.

use super::{booking, calendar::{self, Candidate, Client, Error}, privacy, settings};
use crate::app::{self, AppState};
use chrono::{Datelike, Duration, NaiveDate, Utc};
use chrono_tz::Tz;
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use std::{collections::{BTreeMap, BTreeSet}, sync::{Mutex, atomic::{AtomicU64, Ordering}}, time::Instant};
use tauri::{AppHandle, Manager, WebviewWindow};
use uuid::Uuid;

#[derive(Clone, Deserialize, Serialize)]
pub struct Task {
    id: String,
    list_id: String,
    list_name: String,
    title: String,
    planned_date: Option<NaiveDate>,
    version: String,
    completed: bool,
    assigned: bool,
    writable: bool,
}

impl Task {
    fn scrub(&mut self) {
        self.title = privacy::scrub(&self.title).0;
        self.list_name = privacy::scrub(&self.list_name).0;
    }
}

#[derive(Clone, Default, Deserialize)]
struct Year {
    tasks: Vec<Task>,
    unavailable: Vec<String>,
}

#[derive(Debug, Serialize)]
struct Workload {
    /// Proposal index in this review revision.
    draft: usize,
    start: NaiveDate,
    end: NaiveDate,
    count: usize,
    weekly: bool,
}

#[derive(Serialize)]
pub struct Review {
    connection: Option<[u8; 32]>,
    tasks: Vec<Task>,
    workload: Vec<Workload>,
    days: BTreeMap<NaiveDate, usize>,
    weeks: BTreeMap<NaiveDate, usize>,
    unavailable: Vec<String>,
    today: NaiveDate,
}

#[derive(Deserialize, Serialize)]
pub struct Move {
    operation_id: Uuid,
    planned_date: NaiveDate,
    version: String,
}

#[derive(Deserialize, Serialize)]
pub struct MoveResult {
    status: String,
    task: Option<Task>,
    #[serde(default)]
    message: String,
    #[serde(default)]
    retryable: bool,
}

impl Client {
    async fn task_year(&self, year: i32) -> Result<Year, Error> {
        let url = self.url.join("v1/tasks").expect("static task route");
        let mut result: Year = self.request_url(Method::GET, url, &[("year", year.to_string())], None).await?;
        result.tasks.iter_mut().for_each(Task::scrub);
        result.unavailable.iter_mut().for_each(|name| *name = privacy::scrub(name).0);
        Ok(result)
    }

    async fn reschedule(&self, list: &str, task: &str, change: &Move) -> Result<MoveResult, Error> {
        let mut url = self.url.join("v1/").expect("static task route");
        url.path_segments_mut().expect("HTTP URL").pop_if_empty()
            .extend(["task-lists", list, "tasks", task, "planned-date"]);
        let mut result: MoveResult = self.request_url(Method::PATCH, url, &[],
            Some(serde_json::to_value(change).expect("serializable date change"))).await?;
        if let Some(task) = &mut result.task { task.scrub(); }
        Ok(result)
    }
}

type TaskCacheKey = ([u8; 32], i32);
static YEARS: Mutex<Vec<(TaskCacheKey, Instant, Year)>> = Mutex::new(Vec::new());
static TASK_REVISION: AtomicU64 = AtomicU64::new(0);

async fn read_year(client: &Client, identity: [u8; 32], year: i32, refresh: bool) -> Result<Year, Error> {
    let key = (identity, year);
    let revision = TASK_REVISION.load(Ordering::Relaxed);
    if !refresh {
        let mut cache = YEARS.lock().unwrap();
        cache.retain(|(_, at, _)| at.elapsed().as_secs() < 60);
        if let Some((_, _, prior)) = cache.iter().find(|(entry, _, _)| *entry == key) {
            return Ok(prior.clone());
        }
    }
    let started = Instant::now();
    let result = client.task_year(year).await?;
    if result.unavailable.is_empty() {
        let mut cache = YEARS.lock().unwrap();
        if TASK_REVISION.load(Ordering::Relaxed) == revision
            && !cache.iter().any(|(prior, at, _)| *prior == key && *at > started) {
            cache.retain(|(prior, _, _)| *prior != key);
            if cache.len() >= 32 { cache.remove(0); }
            cache.push((key, started, result.clone()));
        }
    }
    Ok(result)
}

fn counts(tasks: &[Task]) -> (BTreeMap<NaiveDate, usize>, BTreeMap<NaiveDate, usize>) {
    let mut days = BTreeMap::new();
    let mut weeks = BTreeMap::new();
    for day in tasks.iter().filter(|task| !task.completed).filter_map(|task| task.planned_date) {
        *days.entry(day).or_default() += 1;
        *weeks.entry(calendar::monday(day)).or_default() += 1;
    }
    (days, weeks)
}

fn workloads(
    drafts: &[Candidate],
    bounds: &[Option<(NaiveDate, NaiveDate)>],
    days: &BTreeMap<NaiveDate, usize>,
    weeks: &BTreeMap<NaiveDate, usize>,
) -> Vec<Workload> {
    let mut result = Vec::new();
    for (draft, (candidate, bounds)) in drafts.iter().zip(bounds).enumerate() {
        if !candidate.selected { continue; }
        let Some((start, end)) = *bounds else { continue; };
        for (&day, &count) in days.range(start..=end) {
            result.push(Workload { draft, start: day, end: day, count, weekly: false });
        }
        for (&monday, &count) in weeks.range(calendar::monday(start)..=calendar::monday(end)) {
            if count >= 10 {
                result.push(Workload { draft, start: monday, end: monday + Duration::days(6), count, weekly: true });
            }
        }
    }
    result
}

#[tauri::command]
pub async fn task_review(
    app: AppHandle, window: WebviewWindow, session: u64, drafts: Vec<Candidate>,
    extra_years: Vec<i32>, refresh: bool,
) -> Result<Review, String> {
    app::allow(&window, &["panel"])?;
    app.state::<AppState>().check(session)?;
    if drafts.len() > super::ai::MAX_EVENTS || extra_years.len() > 64 {
        return Err("Too many proposals or task years.".into());
    }
    let zone: Tz = settings::load(&app)?.time_zone.parse().map_err(|_| "The configured time zone is invalid.")?;
    let now = Utc::now();
    let today = now.with_timezone(&zone).date_naive();
    let spans = calendar::spans_of(&drafts);
    let bounds: Vec<_> = drafts.iter().zip(&spans)
        .map(|(draft, span)| calendar::proposal_days(draft, span, zone)).collect();
    let mut years: BTreeSet<_> = extra_years.into_iter().filter(|year| (1..9999).contains(year)).collect();
    for days in &bounds {
        let (start, end) = days.unwrap_or((today, today));
        let first = calendar::monday(start).year();
        let last = (calendar::monday(end) + Duration::days(6)).year();
        years.extend((first.max(1)..=last.min(9998)).take(120));
        if last - first >= 120 { return Err("The proposed dates span too many task years.".into()); }
    }
    if years.is_empty() { years.insert(today.year()); }
    let mut tasks = Vec::new();
    let mut unavailable = Vec::new();
    let connection = match booking::connection(&app) {
        Ok((client, identity)) => {
            let mut jobs = tokio::task::JoinSet::new();
            let mut years = years.into_iter();
            loop {
                while jobs.len() < 4 {
                    let Some(year) = years.next() else { break; };
                    let client = client.clone();
                    jobs.spawn(async move { (year, read_year(&client, identity, year, refresh).await) });
                }
                let Some(result) = jobs.join_next().await else { break; };
                match result {
                    Ok((year, Ok(result))) => {
                        tasks.extend(result.tasks);
                        unavailable.extend(result.unavailable.into_iter().map(|name| format!("{name} ({year})")));
                    }
                    Ok((_, Err(error))) if error.code == Some(StatusCode::NOT_FOUND) => {
                        unavailable.push("This Scheduley server does not support Google Tasks.".into());
                    }
                    Ok((_, Err(error))) if error.code == Some(StatusCode::FORBIDDEN) => {
                        unavailable.push("Check Google Tasks permissions in Scheduley’s Connected Apps.".into());
                    }
                    Ok((year, Err(_))) => unavailable.push(format!("Google Tasks for {year}")),
                    Err(_) => unavailable.push("Google Tasks".into()),
                }
            }
            Some(identity)
        }
        Err(_) => {
            unavailable.push("Connect Scheduley in Settings to check Google Tasks.".into());
            None
        }
    };
    tasks.sort_by(|a,b| (a.planned_date,&a.list_id,&a.id).cmp(&(b.planned_date,&b.list_id,&b.id)));
    tasks.dedup_by(|a,b| a.list_id == b.list_id && a.id == b.id);
    unavailable.sort();
    unavailable.dedup();
    let (days, weeks) = counts(&tasks);
    let workload = workloads(&drafts, &bounds, &days, &weeks);
    app.state::<AppState>().check(session)?;
    Ok(Review { connection, tasks, workload, days, weeks, unavailable, today })
}

#[tauri::command]
pub async fn move_task(
    app: AppHandle, window: WebviewWindow, session: u64, list: String, task: String,
    change: Move, approved_connection: [u8; 32],
) -> Result<MoveResult, String> {
    app::allow(&window, &["panel"])?;
    let state = app.state::<AppState>();
    state.check(session)?;
    let (client, identity) = booking::connection(&app)?;
    if identity != approved_connection {
        return Err("The Scheduley connection changed. Reload tasks before changing the date.".into());
    }
    if list.is_empty() || list.len() > 1024 || task.is_empty() || task.len() > 1024
        || [list.as_str(), task.as_str()].iter().any(|id| matches!(*id, "." | ".."))
    {
        return Err("The task reference is invalid.".into());
    }
    let result = match client.reschedule(&list, &task, &change).await {
        Ok(result) => {
            let mut years = YEARS.lock().unwrap();
            TASK_REVISION.fetch_add(1, Ordering::Relaxed);
            years.retain(|((key, _), _, _)| *key != identity);
            result
        }
        Err(error) => MoveResult { status: "failed".into(), task: None,
            message: if error.code == Some(StatusCode::FORBIDDEN) {
                "Scheduley denied permission to change the task date.".into()
            } else { error.message.into() }, retryable: error.retryable },
    };
    state.check(session)?;
    Ok(result)
}

#[tauri::command]
pub fn task_drag(app: AppHandle, window: WebviewWindow, session: u64, active: bool) -> Result<(), String> {
    app::allow(&window, &["panel"])?;
    let state = app.state::<AppState>();
    state.check(session)?;
    *state.task_drag.lock().unwrap() = active.then_some(session);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::calendar::{Assumptions, Draft, endpoint};

    fn task(id: &str, day: &str, completed: bool) -> Task {
        Task {
            id: id.into(), list_id: "work".into(), list_name: "Work".into(), title: id.into(),
            planned_date: Some(day.parse().unwrap()), version: "1".into(), completed, assigned: false, writable: true,
        }
    }

    fn proposal(start: &str, end: &str) -> Candidate {
        Candidate {
            event: Draft {
                title: "Design review".into(), start: start.into(), end: end.into(), all_day: false,
                time_zone: "Asia/Singapore".into(), location: String::new(), notes: String::new(),
                assignment_reminder: None,
                assumptions: Assumptions::default(),
            },
            selected: true,
        }
    }

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    #[test]
    fn workload_counts_open_tasks_by_day_and_monday_week() {
        let mut tasks: Vec<_> = ["a", "b", "c"].iter().map(|id| task(id, "2026-12-04", false)).collect();
        tasks.push(task("done", "2026-12-04", true));
        tasks.push(task("monday", "2026-12-07", false));
        tasks.extend((0..6).map(|n| task(&format!("week{n}"), "2026-12-01", false)));
        let (days, weeks) = counts(&tasks);
        assert_eq!(days[&day("2026-12-04")], 3, "completed tasks are excluded");
        assert_eq!(weeks[&day("2026-11-30")], 9);
        assert_eq!(weeks[&day("2026-12-07")], 1);

        let drafts = [proposal("2026-12-04T14:15", "2026-12-04T14:45")];
        let zone: Tz = "Asia/Singapore".parse().unwrap();
        let spans = calendar::spans_of(&drafts);
        let bounds: Vec<_> = drafts.iter().zip(&spans).map(|(d, s)| calendar::proposal_days(d, s, zone)).collect();
        let found = workloads(&drafts, &bounds, &days, &weeks);
        assert_eq!(found.len(), 1, "nine tasks in a week is under the weekly threshold");
        assert_eq!((found[0].count, found[0].weekly), (3, false));

        // The tenth open task in the week crosses the weekly threshold.
        tasks.push(task("tenth", "2026-12-06", false));
        let (days, weeks) = counts(&tasks);
        let found = workloads(&drafts, &bounds, &days, &weeks);
        assert!(found.iter().any(|item| item.weekly && item.count == 10
            && item.start == day("2026-11-30") && item.end == day("2026-12-06")));

        // Unselected proposals and drafts without dates have no workload.
        let mut unselected = drafts.clone();
        unselected[0].selected = false;
        assert!(workloads(&unselected, &bounds, &days, &weeks).is_empty());
        assert!(workloads(&drafts, &[None], &days, &weeks).is_empty());
    }

    #[test]
    fn move_requests_send_only_the_date_change() {
        let change = Move { operation_id: Uuid::nil(), planned_date: day("2026-12-07"), version: "etag".into() };
        assert_eq!(
            serde_json::to_value(&change).unwrap(),
            serde_json::json!({"operation_id": Uuid::nil(), "planned_date": "2026-12-07", "version": "etag"})
        );
    }

    #[tokio::test]
    #[ignore = "requires a disposable Scheduley demo and scoped credentials"]
    async fn scheduley_task_demo_contract() {
        let url = endpoint(&std::env::var("CLICKIEE_TEST_SCHEDULEY_URL").unwrap()).unwrap();
        // A credential issued before task sharing keeps calendar access but not tasks.
        let legacy = Client::with_token(url.clone(), std::env::var("CLICKIEE_TEST_SCHEDULEY_TOKEN").unwrap()).unwrap();
        let year = chrono::Local::now().year();
        assert_eq!(legacy.task_year(year).await.err().unwrap().code, Some(StatusCode::FORBIDDEN));
        assert_eq!(legacy.calendars().await.unwrap().len(), 3);

        let client = Client::with_token(url, std::env::var("CLICKIEE_TEST_TASKS_TOKEN").unwrap()).unwrap();
        let read = client.task_year(year).await.unwrap();
        assert!(read.unavailable.is_empty());
        let find = |tasks: &[Task], title: &str| tasks.iter().find(|task| task.title == title).cloned();
        let mut titles: Vec<_> = read.tasks.iter().map(|task| task.title.as_str()).collect();
        titles.sort_unstable();
        // Assigned and completed tasks are read; the unshared list is not.
        assert_eq!(titles, ["Confirm venue", "Prepare slides", "Review brief", "Send invoice", "Send proposal"]);
        let proposal = find(&read.tasks, "Send proposal").unwrap();
        assert!(proposal.writable && !proposal.completed);
        assert!(find(&read.tasks, "Review brief").unwrap().assigned);
        let done = find(&read.tasks, "Confirm venue").unwrap();
        assert!(done.completed && !done.writable);
        let slides = find(&read.tasks, "Prepare slides").unwrap();
        assert!(!slides.writable, "a read-only list grants no reschedule");

        let friday = NaiveDate::from_ymd_opt(year, 12, 4).unwrap();
        let monday = NaiveDate::from_ymd_opt(year, 12, 7).unwrap();
        let (days, _) = counts(&read.tasks);
        assert_eq!((days[&friday], days[&monday]), (3, 1));

        // Moving a task changes only its planned date, and a retry is idempotent.
        let change = Move { operation_id: Uuid::new_v4(), planned_date: monday, version: proposal.version.clone() };
        let moved = client.reschedule(&proposal.list_id, &proposal.id, &change).await.unwrap();
        assert_eq!(moved.status, "applied");
        let saved = moved.task.clone().unwrap();
        assert_eq!((saved.planned_date, saved.title.as_str(), saved.completed), (Some(monday), "Send proposal", false));
        assert_ne!(saved.version, proposal.version);
        let again = client.reschedule(&proposal.list_id, &proposal.id, &change).await.unwrap();
        assert_eq!((again.status.as_str(), again.task.unwrap().version), ("applied", saved.version.clone()));
        let reused = Move { planned_date: friday, ..change };
        assert_eq!(
            client.reschedule(&proposal.list_id, &proposal.id, &reused).await.err().unwrap().code,
            Some(StatusCode::CONFLICT)
        );
        let (days, _) = counts(&client.task_year(year).await.unwrap().tasks);
        assert_eq!((days[&friday], days[&monday]), (2, 2));

        // A stale version reports the latest confirmed date instead of overwriting it.
        let stale = Move { operation_id: Uuid::new_v4(), planned_date: friday, version: proposal.version.clone() };
        let conflict = client.reschedule(&proposal.list_id, &proposal.id, &stale).await.unwrap();
        assert_eq!(conflict.status, "conflict");
        assert_eq!(conflict.task.unwrap().planned_date, Some(monday));

        // Read-only lists refuse moves.
        let refuse = Move { operation_id: Uuid::new_v4(), planned_date: monday, version: slides.version.clone() };
        assert_eq!(
            client.reschedule(&slides.list_id, &slides.id, &refuse).await.err().unwrap().code,
            Some(StatusCode::FORBIDDEN)
        );

        // A move into the next year shows up in that year's read.
        let invoice = find(&read.tasks, "Send invoice").unwrap();
        let next = NaiveDate::from_ymd_opt(year + 1, 1, 5).unwrap();
        let across = Move { operation_id: Uuid::new_v4(), planned_date: next, version: invoice.version.clone() };
        assert_eq!(client.reschedule(&invoice.list_id, &invoice.id, &across).await.unwrap().status, "applied");
        assert!(find(&client.task_year(year).await.unwrap().tasks, "Send invoice").is_none());
        assert_eq!(find(&client.task_year(year + 1).await.unwrap().tasks, "Send invoice").unwrap().planned_date, Some(next));
    }
}

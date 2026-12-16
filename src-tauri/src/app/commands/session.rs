//! Commands for working with the active session: running actions in the
//! panel, approving results, guide steps, calendar badges and tool plans.

use crate::{
    analysis::{ActionId, Outcome, Style, pipeline},
    app::{
        allow,
        entry::Mode,
        flows::{self, dispatch, run_action},
        status,
        state::{AppState, Badge, Overlay, OverlayKind, View},
        surfaces::{CARD, OVERLAY, PANEL, SETTINGS},
    },
    interaction::Event,
    platform::{Displays, Native, TextAccess, accessibility},
    services::{ai::PromptAnswer, mcp, page::{self, PageInfo}, privacy, settings},
};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use uuid::Uuid;

#[tauri::command]
pub fn current_capture(app: AppHandle, window: WebviewWindow) -> Result<Option<View>, String> {
    allow(&window, &[PANEL])?;
    Ok(app
        .state::<AppState>()
        .session
        .lock()
        .unwrap()
        .as_ref()
        .map(|session| session.view.clone()))
}

/// Most answers to a prompt rewrite's questions, and their longest length.
const MAX_ANSWERS: usize = 3;
const MAX_ANSWER: usize = 300;

/// Scrubs the answers to a prompt rewrite's questions and checks their size.
fn checked_answers(answers: Option<Vec<PromptAnswer>>) -> Result<Option<Vec<PromptAnswer>>, String> {
    let Some(answers) = answers else { return Ok(None) };
    if answers.len() > MAX_ANSWERS {
        return Err("Answer at most three questions.".into());
    }
    answers
        .into_iter()
        .map(|answer| {
            let (question, reply, detail) = (answer.question.trim(), answer.answer.trim(), answer.detail.trim());
            if [question, reply, detail].iter().any(|text| text.chars().count() > MAX_ANSWER) {
                return Err(format!("Keep each answer under {MAX_ANSWER} characters."));
            }
            Ok(PromptAnswer {
                question: privacy::scrub(question).0,
                answer: privacy::scrub(reply).0,
                detail: privacy::scrub(detail).0,
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

/// Runs `action` (or the model's pick for `request`) for the panel.
/// `answers` answers the questions a prompt rewrite asked.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn process(
    app: AppHandle,
    window: WebviewWindow,
    session: u64,
    request: String,
    action: Option<ActionId>,
    style: Option<Style>,
    request_id: Option<u64>,
    answers: Option<Vec<PromptAnswer>>,
) -> Result<Outcome, String> {
    allow(&window, &[PANEL])?;
    let request = privacy::scrub(request.trim()).0;
    if request.len() > 8000 {
        return Err("Keep the request under 8 KB.".into());
    }
    let answers = checked_answers(answers)?;
    let state = app.state::<AppState>();
    let (settings, context, job) = state
        .with_session(session, |active| {
            if !active.view.ready {
                return Err("The capture has expired.".to_owned());
            }
            if active.running {
                return Err("An approved action is running.".to_owned());
            }
            active.model_job += 1;
            active.view.calendar_pending = false;
            active.view.automatic_calendar = false;
            active.view.scan_warnings.clear();
            if action != Some(ActionId::Press) {
                active.view.activation = None;
            }
            Ok((
                active.config.clone(),
                Arc::clone(&active.context),
                active.model_job,
            ))
        })
        .ok_or("The capture has expired.")??;
    clear_overlay(&app, session);
    // "Thinking…" while the request is classified; `run_action` takes over.
    let _working = status::begin(&app, None);
    let chosen = action;
    let (action, implied) = pipeline::resolve(action, &settings, &context, &request).await?;
    // A style only applies to the action the user picked, not one the model
    // chose; a request such as "improve my prompt" implies its own.
    let style = style.filter(|_| chosen.is_some()).or(implied);
    if style.is_some_and(|style| style.action() != action) {
        return Err("That style doesn't apply here.".into());
    }
    let outcome = run_action(&app, session, job, action, style, request, answers, PANEL, request_id).await?;
    let used = match &outcome {
        Outcome::Summary { style, .. } => Some(*style),
        Outcome::Answer { style: used, .. } => used.or(style),
        _ => style,
    };
    state.with_session(session, |active| {
        if active.model_job != job { return; }
        active.view.chosen = Some(action);
        active.view.outcome = Some(outcome.clone());
        active.view.style = used;
    });
    Ok(outcome)
}

fn clear_overlay(app: &AppHandle, session: u64) {
    let state = app.state::<AppState>();
    let mut overlay = state.overlay.lock().unwrap();
    if overlay.session == session && overlay.kind != OverlayKind::Notice {
        *overlay = Overlay::default();
        drop(overlay);
        state.surfaces.render_overlay(app);
    }
}

/// Retry only the scrubbed source row. The webview merges this proposal into
/// the existing editor row, keeping the user's changes and selection.
#[tauri::command]
pub async fn retry_schedule_row(
    app: AppHandle,
    window: WebviewWindow,
    session: u64,
    index: usize,
) -> Result<crate::services::calendar::Draft, String> {
    allow(&window, &[PANEL])?;
    let state = app.state::<AppState>();
    let (row, config, job) = state
        .with_session(session, |active| {
            if active.running || active.view.calendar_pending {
                return None;
            }
            let row = active.image.as_ref()?.schedule.get(index)?;
            Some((row.clone(), active.config.clone(), active.model_job))
        })
        .flatten()
        .ok_or("That scanned row is unavailable.")?;
    let _working = status::begin(&app, Some(ActionId::Calendar));
    let context = crate::platform::Context {
        text: row.text(),
        ..Default::default()
    };
    let proposals = crate::services::ai::drafts(&config, &context,
        "Read this single schedule row. Keep the printed title, notes, explicit year and room alternatives. Use only the supplied OCR readings.", |_| {}).await?;
    let [proposed] = proposals
        .try_into()
        .map_err(|_: Vec<_>| "Could not resolve this row. You can edit its details.")?;
    state.check(session)?;
    if state.with_session(session, |active| active.model_job) != Some(job) {
        return Err("The scan was replaced.".into());
    }
    Ok(row.reconcile(proposed, &config.time_zone))
}

/// Applies a name and notes the user entered for an assignment page, and
/// remembers them for the site when asked. Returns the updated event.
#[tauri::command]
pub fn apply_page_context(
    app: AppHandle,
    window: WebviewWindow,
    session: u64,
    name: String,
    about: String,
    remember: bool,
) -> Result<(crate::services::calendar::Draft, PageInfo), String> {
    allow(&window, &[PANEL])?;
    let state = app.state::<AppState>();
    state.check(session)?;
    let clip = |text: &str, max: usize| -> String {
        privacy::scrub(text.trim()).0.chars().take(max).collect::<String>().trim().to_owned()
    };
    let (deadline, site) = state
        .with_session(session, |active| (active.deadline.clone(), active.context.site.clone()))
        .ok_or("The capture has expired.")?;
    let deadline = deadline.ok_or("This page has no deadline to update.")?;
    let site = if site.contains(privacy::MASK) { String::new() } else { site };
    let remember = remember && !site.is_empty();
    let page = PageInfo { site, name: clip(&name, 60), about: clip(&about, 500), remembered: remember };
    if remember {
        let mut config = settings::load(&app)?;
        config.remember_site(&page.site, &page.name, &page.about)?;
        settings::save(&app, &config)?;
        state.with_session(session, |active| active.config.sites.clone_from(&config.sites));
        // Keep an open Settings form in step, so saving it does not drop this site.
        if let Some(profile) = config.sites.iter().find(|profile| profile.site == page.site) {
            let _ = app.emit_to(SETTINGS, "site-remembered", profile);
        }
    }
    let draft = page::decorate(&deadline, &page);
    state.check(session)?;
    state.with_session(session, |active| {
        if let Some(Outcome::Calendar { page: slot, .. }) = &mut active.view.outcome {
            *slot = Some(page.clone());
        }
    });
    Ok((draft, page))
}

#[tauri::command]
pub fn calendar_badges(
    app: AppHandle,
    window: WebviewWindow,
    session: u64,
    badges: Vec<Badge>,
) -> Result<(), String> {
    allow(&window, &[PANEL])?;
    let state = app.state::<AppState>();
    let area = state
        .with_session(session, |active| {
            (active.view.mode == Mode::Snip)
                .then(|| active.image.as_ref().map(|image| image.rect))
                .flatten()
        })
        .flatten()
        .ok_or("This capture cannot display calendar badges.")?;
    let badges: Vec<_> = badges
        .into_iter()
        .take(12)
        .filter(|badge| {
            matches!(badge.label.as_str(), "Free" | "Busy" | "Unknown")
                && area.intersection(badge.rect).is_some()
        })
        .collect();
    let next = if badges.is_empty() {
        Overlay::default()
    } else {
        Overlay {
            session,
            kind: OverlayKind::Badges,
            bounds: Some(Native::virtual_bounds()),
            badges,
            ..Default::default()
        }
    };
    {
        let mut overlay = state.overlay.lock().unwrap();
        let unchanged = overlay.kind == next.kind
            && overlay.session == next.session
            && overlay.badges.len() == next.badges.len()
            && overlay
                .badges
                .iter()
                .zip(&next.badges)
                .all(|(a, b)| a.rect == b.rect && a.label == b.label);
        if unchanged {
            return Ok(());
        }
        if overlay.kind == OverlayKind::Notice {
            return Ok(());
        }
        *overlay = next;
    }
    state.surfaces.render_overlay(&app);
    Ok(())
}

#[tauri::command]
pub fn dismiss(app: AppHandle, window: WebviewWindow, session: u64) -> Result<(), String> {
    allow(&window, &[PANEL, CARD, OVERLAY])?;
    dispatch(&app, Event::Dismissed { session });
    Ok(())
}

/// Copies the answer, or pastes it over the original selection after
/// re-verifying that the selection has not changed.
#[tauri::command]
pub async fn use_answer(
    app: AppHandle,
    window: WebviewWindow,
    session: u64,
    replace: bool,
) -> Result<(), String> {
    allow(&window, &[PANEL, CARD])?;
    let state = app.state::<AppState>();
    let (text, target) = state
        .with_session(session, |active| {
            if active.last_answer.is_empty() {
                return Err("The answer is no longer available.".to_owned());
            }
            let target = if replace {
                Some((
                    active
                        .source
                        .clone()
                        .ok_or("The original window is unavailable.")?,
                    active
                        .fingerprint
                        .ok_or("There is no selection to replace.")?,
                    active.config.blocklist.clone(),
                    active.pointer_generation,
                ))
            } else {
                None
            };
            Ok((active.last_answer.clone(), target))
        })
        .ok_or("The answer is no longer available.")??;
    let owner = window
        .hwnd()
        .map_err(|_| "The Clickiee window is unavailable.")?
        .0 as isize;
    let Some((source, fingerprint, blocklist, pointer_generation)) = target else {
        Native::copy(&text, owner)?;
        if window.label() == CARD {
            dispatch(&app, Event::Finished { session });
        }
        return Ok(());
    };
    dispatch(&app, Event::Approved { session });
    state.with_session(session, |active| active.running = true);
    window.hide().ok();
    let worker = app
        .state::<AppState>()
        .driver
        .get()
        .map(|driver| driver.accessibility());
    let handle = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<AppState>();
        let _serial = state.capture_lock.lock().unwrap();
        state.check(session)?;
        Native::replace(&source, &text, owner, || {
            if let Some(generation) = pointer_generation {
                verify_cursor_selection(worker, generation, blocklist)?;
            } else {
                let (_, current, editable) = Native::selection(&source, &blocklist)?;
                if !editable || current != fingerprint {
                    return Err("The selection changed. Capture editable text again before replacing it.".into());
                }
            }
            state.check(session)
        })
    })
    .await
    .map_err(|_| "Could not replace the selection.")?;
    state.with_session(session, |active| active.running = false);
    match &result {
        Ok(()) => dispatch(&app, Event::Finished { session }),
        Err(_) => {
            if state.check(session).is_ok() {
                window.show().ok();
            }
            dispatch(&app, Event::Settled { session });
        }
    }
    result
}

fn verify_cursor_selection(
    worker: Option<std::sync::mpsc::Sender<accessibility::Request>>,
    generation: u64,
    blocklist: Vec<String>,
) -> Result<(), String> {
    let (reply, result) = std::sync::mpsc::sync_channel(1);
    worker
        .ok_or(accessibility::STALE)?
        .send(accessibility::Request::VerifySelection {
            generation,
            blocklist,
            reply,
        })
        .map_err(|_| accessibility::STALE.to_owned())?;
    result
        .recv_timeout(Duration::from_secs(4))
        .map_err(|_| accessibility::STALE.to_owned())?
}

/// Presses the control the user approved, after the UIA worker re-verifies it.
#[tauri::command]
pub async fn approve_cursor(
    app: AppHandle,
    window: WebviewWindow,
    session: u64,
    id: Uuid,
) -> Result<(), String> {
    allow(&window, &[PANEL, CARD])?;
    let state = app.state::<AppState>();
    let (generation, cancelled, blocklist) = state
        .with_session(session, |active| {
            let matches = !active.running
                && active
                    .view
                    .activation
                    .as_ref()
                    .is_some_and(|preview| preview.id == id);
            if !matches {
                return None;
            }
            active.view.activation = None;
            Some((
                active.pointer_generation?,
                Arc::clone(&active.cancellation),
                active.config.blocklist.clone(),
            ))
        })
        .flatten()
        .ok_or(accessibility::STALE)?;
    dispatch(&app, Event::Approved { session });
    let (reply, result) = tokio::sync::oneshot::channel();
    let sent = state
        .driver
        .get()
        .ok_or(accessibility::STALE)?
        .accessibility()
        .send(accessibility::Request::Approve {
            generation,
            id,
            blocklist,
            cancelled,
            reply,
        });
    let result = match sent {
        Ok(()) => result
            .await
            .map_err(|_| accessibility::STALE.to_owned())
            .and_then(|result| result),
        Err(_) => Err(accessibility::STALE.to_owned()),
    };
    dispatch(
        &app,
        if result.is_ok() {
            Event::Finished { session }
        } else {
            Event::Settled { session }
        },
    );
    result
}

#[derive(Serialize, Clone)]
struct ToolProgress {
    session: u64,
    index: usize,
    state: &'static str,
    message: String,
}

async fn wait_cancel(cancelled: &AtomicBool) {
    while !cancelled.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Runs the approved tool plan, one call at a time, stoppable with Esc.
#[tauri::command]
pub async fn run_agent(
    app: AppHandle,
    window: WebviewWindow,
    session: u64,
    id: Uuid,
) -> Result<(), String> {
    allow(&window, &[PANEL])?;
    let state = app.state::<AppState>();
    let (plan, servers, cancelled) = state
        .with_session(session, |active| {
            if active.running || active.agent.as_ref().is_none_or(|(current, _, _)| *current != id) {
                return None;
            }
            let (_, plan, servers) = active.agent.take()?;
            active.running = true;
            active.cancellation.store(false, Ordering::Release);
            Some((plan, servers, Arc::clone(&active.cancellation)))
        })
        .flatten()
        .ok_or("The tool plan expired.")?;
    dispatch(&app, Event::Approved { session });
    let result = execute_plan(&app, session, plan, servers, &cancelled).await;
    let forgotten = {
        let mut active = state.session.lock().unwrap();
        match active.as_mut().filter(|s| s.view.session == session) {
            Some(current) => {
                current.running = false;
                current.cancel_on_mouse = false;
                // Dismissed while running: forget it now that it has stopped.
                flows::snapshot(&app).session != session
            }
            None => false,
        }
    };
    if forgotten {
        *state.session.lock().unwrap() = None;
    } else {
        dispatch(&app, Event::Settled { session });
    }
    result
}

async fn execute_plan(
    app: &AppHandle,
    session: u64,
    plan: mcp::Plan,
    servers: Vec<settings::Server>,
    cancelled: &AtomicBool,
) -> Result<(), String> {
    let mut connections = HashMap::<String, mcp::Session>::new();
    for (index, step) in plan.steps.into_iter().enumerate() {
        let progress = |state, message| {
            let _ = app.emit_to(
                PANEL,
                "agent-progress",
                ToolProgress {
                    session,
                    index,
                    state,
                    message,
                },
            );
        };
        progress("running", String::new());
        if !connections.contains_key(&step.server) {
            let server = servers
                .iter()
                .find(|s| s.name == step.server)
                .ok_or("The tool server is unavailable.")?;
            let client = tokio::select! {
                biased;
                _ = wait_cancel(cancelled) => return Err("Stopped.".into()),
                result = mcp::Session::start(server) => result?,
            };
            connections.insert(step.server.clone(), client);
        }
        let client = connections.get_mut(&step.server).unwrap();
        app.state::<AppState>().with_session(session, |active| {
            active.cancel_on_mouse = servers
                .iter()
                .any(|server| server.name == step.server && server.gui);
        });
        let result = tokio::select! {
            biased;
            _ = wait_cancel(cancelled) => None,
            result = client.call(&step) => Some(result),
        };
        match result {
            Some(Ok(output)) => progress("done", output),
            Some(Err(error)) => {
                progress("failed", error.clone());
                return Err(error);
            }
            None => {
                client.cancel().await;
                progress("cancelled", "Stopped.".into());
                return Err("Stopped.".into());
            }
        }
    }
    Ok(())
}

#[tauri::command]
pub fn stop_agent(app: AppHandle, window: WebviewWindow, session: u64) -> Result<(), String> {
    allow(&window, &[PANEL])?;
    app.state::<AppState>().with_session(session, |active| {
        if active.running {
            active.cancel();
        }
    });
    Ok(())
}

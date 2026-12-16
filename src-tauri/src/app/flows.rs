//! Runs the interaction machine's effects and the session flows behind them:
//! hotkey captures, Snap Mode regions, hover suggestions and card actions.

use super::{
    entry::Mode,
    state::{AppState, CardStatus, ModelStatus, OverlayKind, Peek, Session},
    status, voice, walkthrough,
    surfaces::{CARD, OVERLAY, PANEL, PEEK, SETTINGS},
    toggle::TOGGLE,
};
use crate::{
    analysis::{
        ActionId, Job, JobHost, Offer, Outcome, Payload, Style,
        actions::{calendar as calendar_action, prompt},
        pipeline::{self, AppFuture, Controls, FocusApp, Recapture, Selection},
    },
    interaction::{Effect, Event, Phase, Snapshot, Surface, driver::Host},
    platform::{
        BLOCKED, Context, Displays, InputEvent, InputKind, Native, Point, Rect, ScreenCapture, Source, TextAccess,
        TextRecognition, WindowInspector,
        accessibility::{Observation, Request, Suggestion},
        win::window::describe,
    },
    services::{ai, calendar::Draft, page, settings},
    walkthrough::{AppInfo, PlannedStep, matching::{self, ControlList}},
};
use serde::Serialize;
use std::{
    sync::{Arc, Mutex, atomic::Ordering},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::watch;

/// Feeds `event` into the machine, then runs the resulting effects with no
/// locks held (so effects may freely show windows or dispatch again).
pub fn dispatch(app: &AppHandle, event: Event) {
    let state = app.state::<AppState>();
    let (effects, snapshot) = {
        let mut machine = state.machine.lock().unwrap();
        if let Event::CalendarSuggested { generation } = event
            && !state.pending_highlight.lock().unwrap().as_ref().is_some_and(|p| p.generation == generation)
        {
            return;
        }
        let effects = machine.step(event, Instant::now());
        (effects, machine.snapshot())
    };
    for effect in effects {
        apply(app, effect, snapshot);
    }
}

pub fn snapshot(app: &AppHandle) -> Snapshot {
    app.state::<AppState>().machine.lock().unwrap().snapshot()
}

fn apply(app: &AppHandle, effect: Effect, snapshot: Snapshot) {
    let state = app.state::<AppState>();
    match effect {
        Effect::ShowPeek => {
            let peek = state
                .hover
                .lock()
                .unwrap()
                .as_ref()
                .map(|(peek, observation)| (peek.clone(), observation.clone()));
            if let Some((peek, observation)) = peek {
                let _ = app.emit_to(PEEK, "peek", &peek);
                // The offer to improve a draft sits beside its chat box.
                let avoid = (observation.kind == Suggestion::Draft).then_some(observation.bounds);
                state.surfaces.present_peek(app, Some(observation.source.cursor), avoid);
                if observation.kind == Suggestion::Highlight
                    && let Some(digest) = observation.selection_digest
                {
                    observe_calendar(app, peek.id, observation, digest);
                } else {
                    warm(app);
                }
            }
        }
        Effect::HidePeek => state.surfaces.dismiss(app, PEEK),
        Effect::EnterSnap => {
            state.surfaces.dismiss(app, PEEK);
            state.surfaces.enter_snap(app);
        }
        Effect::SnapRect(rect) => state.surfaces.snap_rect(app, rect),
        Effect::ExitSnap => state.surfaces.exit_snap(app),
        Effect::CaptureRegion {
            session,
            rect,
            anchor,
        } => capture_region(app, session, rect, anchor),
        Effect::Begin { session, .. } => {
            let (mode, source) = state
                .requested
                .lock()
                .unwrap()
                .take()
                .unwrap_or((Mode::Palette, None));
            begin(app, session, mode, source);
        }
        Effect::AnalyzeHover { session } => analyze_hover(app, session),
        Effect::AnalyzeCalendar { session, generation } => analyze_calendar(app, session, generation),
        Effect::Show { session, surface } => show(app, session, surface),
        Effect::Track(on) => state.surfaces.follow(app, on),
        Effect::Cancel { session } => cancel(app, session),
        Effect::HideSurfaces => {
            walkthrough::stop_any(app);
            state.surfaces.dismiss(app, CARD);
            state.surfaces.dismiss(app, PANEL);
            let mut overlay = state.overlay.lock().unwrap();
            if overlay.kind == OverlayKind::Badges {
                *overlay = Default::default();
                drop(overlay);
                state.surfaces.render_overlay(app);
            }
        }
        Effect::Publish => {
            for label in [PANEL, CARD, PEEK, OVERLAY, TOGGLE, SETTINGS] {
                let _ = app.emit_to(label, "interaction", snapshot);
            }
        }
    }
}

/// Loads the local model in the background so the next answer starts fast.
/// The cursor button shows a ring while it loads, and a short notice beside
/// the pointer says when it is ready.
pub fn warm(app: &AppHandle) {
    let Ok(settings) = settings::load(app) else {
        return;
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let outcome = ai::warm(&settings, || set_model_status(&app, ModelStatus::Loading)).await;
        match outcome {
            ai::Warm::Loaded => {
                set_model_status(&app, ModelStatus::Ready);
                app.state::<AppState>().surfaces.ready_notice(&app);
            }
            ai::Warm::Failed => set_model_status(&app, ModelStatus::Idle),
            ai::Warm::Skipped => {}
        }
    });
}

fn set_model_status(app: &AppHandle, status: ModelStatus) {
    *app.state::<AppState>().model.lock().unwrap() = status;
    let _ = app.emit_to(TOGGLE, "model-status", status);
}

/// Starts a capture from a hotkey, the tray or a deep link.
pub fn trigger(app: &AppHandle, mode: Mode) {
    trigger_from(app, mode, None);
}

pub fn trigger_from(app: &AppHandle, mode: Mode, source: Option<Source>) {
    let state = app.state::<AppState>();
    if mode == Mode::Selection
        && app.get_webview_window(PANEL).is_some_and(|window| window.is_focused().unwrap_or(false))
        && state.session.lock().unwrap().as_ref().is_some_and(|active| {
            active.view.calendar_pending || active.view.automatic_calendar
        })
    {
        return;
    }
    state.pending_highlight.lock().unwrap().take();
    if mode == Mode::Snip {
        dispatch(app, Event::SnapRequested);
        return;
    }
    *state.requested.lock().unwrap() = Some((mode, source));
    dispatch(app, Event::CaptureRequested(Surface::Panel));
}

fn show(app: &AppHandle, session: u64, surface: Surface) {
    let state = app.state::<AppState>();
    let found = state.with_session(session, |active| {
        (
            active.view.clone(),
            active.card.clone(),
            active.anchor,
            active.source.is_some(),
        )
    });
    let Some((view, card, anchor, anchored)) = found else {
        return;
    };
    match surface {
        Surface::Card => {
            let _ = app.emit_to(CARD, "card", card);
            state.surfaces.present(app, CARD, Some(anchor), false);
        }
        Surface::Panel => {
            if !view.automatic_calendar || view.mode != Mode::Snip { warm(app); }
            state.surfaces.dismiss(app, CARD);
            let _ = app.emit_to(PANEL, "capture", view);
            state
                .surfaces
                .present(app, PANEL, anchored.then_some(anchor), true);
        }
    }
}

/// Stops work for `session` and forgets it, unless an approved action is
/// still winding down (it cleans up when it finishes).
fn cancel(app: &AppHandle, session: u64) {
    // Model calls run on after a cancel; the badge must not wait for them.
    status::reset(app);
    let state = app.state::<AppState>();
    walkthrough::stop(app, session);
    voice::session_ended(app, session);
    *state.task_drag.lock().unwrap() = None;
    let mut active = state.session.lock().unwrap();
    if let Some(current) = active.as_ref().filter(|s| s.view.session == session) {
        current.cancel();
        if !current.running {
            *active = None;
        }
    }
    drop(active);
    let mut overlay = state.overlay.lock().unwrap();
    if overlay.session == session && overlay.kind != OverlayKind::Notice {
        *overlay = Default::default();
        drop(overlay);
        state.surfaces.render_overlay(app);
    }
}

/// Reports a failure. Privacy pauses and card flows show a short notice and
/// return to idle; panel flows show the message in the panel instead.
pub fn report(app: &AppHandle, session: u64, error: String) {
    let state = app.state::<AppState>();
    let panel = snapshot(app).surface == Surface::Panel;
    if panel && !error.starts_with("Capture paused") {
        let shown = state.with_session(session, |active| {
            active.view.message = error.clone();
        });
        if shown.is_some() {
            dispatch(
                app,
                Event::Ready {
                    session,
                    surface: Surface::Panel,
                },
            );
            return;
        }
    }
    state.surfaces.notice(app, &error);
    dispatch(app, Event::Failed { session });
}

fn offers(app: &AppHandle, session: &Session) -> Vec<Offer> {
    app.state::<AppState>().registry.offers(&Payload {
        context: &session.context,
        request: "",
        replaceable: session.fingerprint.is_some(),
        press: session.view.activation.as_ref(),
        tools: !session.config.servers.is_empty(),
        highlight: session.view.suggestion == Some(Suggestion::Highlight) || session.view.selection && session.view.mode == Mode::Selection,
        ocr: session.view.mode == Mode::Snip && session.image.is_some(),
        place: prompt::place(&session.context, &session.config),
    })
}

fn store(app: &AppHandle, mut session: Session) {
    session.view.offers = offers(app, &session);
    let state = app.state::<AppState>();
    let previous = state.session.lock().unwrap().replace(session);
    if let Some(previous) = previous {
        previous.cancel();
        voice::session_ended(app, previous.view.session);
    }
}

/// Panel captures: selection, guide and command bar.
fn begin(app: &AppHandle, session: u64, mode: Mode, source: Option<Source>) {
    let config = settings::load(app).unwrap_or_default();
    let mut source = source.map_or_else(Native::foreground, Ok);
    // A voice question asked while Clickiee's panel is in front is about the
    // app behind it: bring that app back, then guard it as usual.
    let mut refocus = false;
    if mode == Mode::Voice
        && source.is_err()
        && app.get_webview_window(PANEL).is_some_and(|window| window.is_focused().unwrap_or(false))
        && let Some(previous) = app
            .state::<AppState>()
            .session
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|active| active.source.clone())
    {
        source = Ok(previous);
        refocus = true;
    }
    let anchor = source
        .as_ref()
        .map(|source| source.cursor)
        .ok()
        .or_else(Native::cursor_position)
        .unwrap_or_default();
    let mut fresh = Session::new(session, mode, config.clone(), anchor);
    fresh.source = source.as_ref().ok().cloned();
    store(app, fresh);
    let source = match source {
        Ok(source) => Some(source),
        // Nothing to guard: the question is about no app in particular.
        Err(_) if matches!(mode, Mode::Palette | Mode::Voice) => None,
        Err(error) => {
            report(app, session, error);
            return;
        }
    };
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let _serial = state.capture_lock.lock().unwrap();
        if state.check(session).is_err() {
            return;
        }
        let source = match source {
            Some(previous) if refocus => match previous.refresh() {
                Ok(again) if again.focused_again() => {
                    state.with_session(session, |active| active.source = Some(again.clone()));
                    Some(again)
                }
                _ => {
                    drop(_serial);
                    report(&app, session, "Switch to the app you want to ask about, then press the voice key again.".into());
                    return;
                }
            },
            source => source,
        };
        let captured = (|| {
            let Some(source) = source.as_ref() else {
                return Ok((Default::default(), None, None));
            };
            match mode {
                Mode::Selection => {
                    let (context, hash, editable) = Native::selection(source, &config.blocklist)?;
                    Ok((context, Some((hash, editable)), None))
                }
                _ => {
                    if let Err(error) = source.guard(&config.blocklist) {
                        // The microphone never opens over a private window.
                        if mode == Mode::Voice {
                            return Err(error);
                        }
                        return Ok((Default::default(), None, None));
                    }
                    Ok((describe(source), None, None))
                }
            }
        })();
        let (context, hash, image) = match captured {
            Ok(captured) => captured,
            Err(error) => {
                drop(_serial);
                report(&app, session, error);
                return;
            }
        };
        let probe = if mode == Mode::Selection
            && let (Some((digest, _)), Some(source)) = (hash, source.as_ref())
            && context.text.chars().any(char::is_alphanumeric)
        {
            Some(calendar_probe(&app, source, digest, &config, Arc::new(context.clone()), None))
        } else {
            None
        };
        let ready = state.with_session(session, |active| {
            active.view.calendar_pending = probe.is_some();
            active.view.selection = hash.is_some();
            active.view.redactions = context.redactions;
            active.view.ready = true;
            active.context = Arc::new(context);
            active.fingerprint = hash.and_then(|(hash, editable)| editable.then_some(hash));
            active.image = image;
        });
        drop(_serial);
        if ready.is_some() {
            let offers = state
                .with_session(session, |active| offers(&app, active))
                .unwrap_or_default();
            state.with_session(session, |active| active.view.offers = offers);
            dispatch(
                &app,
                Event::Ready {
                    session,
                    surface: Surface::Panel,
                },
            );
            if mode == Mode::Voice {
                voice::guarded(&app, session);
            }
            if let Some(probe) = probe {
                tauri::async_runtime::spawn(async move { follow_calendar(&app, session, probe).await; });
            }
        }
    });
}

/// Snap Mode: capture the released region across apps, then show the card.
fn capture_region(app: &AppHandle, session: u64, rect: Rect, anchor: Point) {
    let config = settings::load(app).unwrap_or_default();
    store(
        app,
        Session::new(session, Mode::Snip, config.clone(), anchor),
    );
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let captured = {
            let _serial = state.capture_lock.lock().unwrap();
            // Let the compositor drop the selection overlays before reading pixels.
            Native::wait_for_frame();
            Native::wait_for_frame();
            state.check(session).and_then(|()| {
                let (frame, front) = Native::capture_region(rect, &config.blocklist)?;
                let mut context = describe(&front);
                let mut drafts = Vec::new();
                let mut warnings = Vec::new();
                let image = crate::platform::win::ocr::scan(frame, false, |row| {
                    let draft = row.draft(&config.time_zone);
                    warnings.push(row.warning(&draft));
                    drafts.push(draft);
                    if drafts.len() == 1 {
                        state.with_session(session, |active| {
                            active.source = Some(front.clone());
                            active.view.ready = true;
                            active.context = Arc::new(context.clone());
                        });
                    }
                    let outcome = calendar_action::selection_outcome(&config, &context, drafts.clone());
                    publish_calendar(&app, session, 0, &outcome, &warnings, true)
                })?;
                // Tables keep their rows and columns, so each event's date stays with it.
                context
                    .text
                    .clone_from(image.layout.as_ref().unwrap_or(&image.text));
                context.redactions += image.redactions;
                if !context.text.chars().any(char::is_alphanumeric) {
                    return Err("No text was found there. Try selecting a larger area.".into());
                }
                Ok((front, context, image))
            })
        };
        let (front, context, image) = match captured {
            Ok(captured) => captured,
            Err(error) => {
                report(&app, session, error);
                return;
            }
        };
        let scanned = !image.schedule.is_empty();
        let found = if scanned { None } else {
            config.time_zone.parse().ok().and_then(|zone|
                crate::services::deadline::from_page(&image.text, zone, chrono::Utc::now()))
        };
        let deadline = found.as_ref().map(|found| {
            let page = page::suggest(&config, &context);
            let mut outcome = calendar_action::selection_outcome(&config, &context, vec![page::decorate(found, &page)]);
            if let Outcome::Calendar { page: slot, .. } = &mut outcome { *slot = Some(page); }
            outcome
        });
        let top = state.with_session(session, |active| {
            active.view.ready = true;
            active.view.redactions = context.redactions;
            active.card.app = context.exe.clone();
            active.card.redactions = context.redactions;
            active.source = Some(front);
            active.context = Arc::new(context);
            active.image = Some(Arc::new(image));
            active.deadline = found;
            let offers = offers(&app, active);
            active.view.offers = offers.clone();
            if scanned && active.model_job == 0 {
                active.view.calendar_pending = false;
                if let Some(Outcome::Calendar { lines, .. }) = &mut active.view.outcome {
                    *lines = active.image.as_ref().unwrap().lines.clone();
                }
            }
            offers.first().map(|offer| (offer.action, offer.style))
        });
        if let Some(outcome) = deadline {
            publish_calendar(&app, session, 0, &outcome, &[], false);
            return;
        }
        if scanned {
            if let Some(view) = state.with_session(session, |active| active.view.clone()) {
                let _ = app.emit_to(PANEL, "capture", view);
            }
            return;
        }
        let Some(top) = top else {
            return;
        };
        match top {
            Some((action, style)) => {
                start_card(&app, session, action, style);
                dispatch(
                    &app,
                    Event::Ready {
                        session,
                        surface: Surface::Card,
                    },
                );
                run_card_action(&app, session, action, style);
            }
            None => report(
                &app,
                session,
                "There is nothing Clickiee can do with that area.".into(),
            ),
        }
    });
}

/// One extraction can feed the highlight peek and the selection shortcut.
pub struct CalendarProbe {
    source: isize,
    digest: [u8; 32],
    model: String,
    zone: String,
    peek: Option<u64>,
    started: Instant,
    drafts: watch::Receiver<Vec<Draft>>,
}

fn calendar_probe(
    app: &AppHandle,
    source: &Source,
    digest: [u8; 32],
    config: &settings::Settings,
    context: Arc<Context>,
    peek: Option<u64>,
) -> watch::Receiver<Vec<Draft>> {
    let state = app.state::<AppState>();
    let mut cached = state.calendar_probe.lock().unwrap();
    let source = source.hwnd() as isize;
    if let Some(probe) = cached.as_ref()
        && probe.source == source && probe.digest == digest
        && probe.model == config.text_model && probe.zone == config.time_zone
        && (probe.drafts.has_changed().is_ok() || probe.started.elapsed() < Duration::from_secs(120))
        && probe.peek.is_some()
        && (peek.is_none() || probe.peek == peek)
    {
        return probe.drafts.clone();
    }
    let (send, drafts) = watch::channel(Vec::new());
    *cached = Some(CalendarProbe {
        source, digest, model: config.text_model.clone(), zone: config.time_zone.clone(),
        peek, started: Instant::now(), drafts: drafts.clone(),
    });
    let app = app.clone();
    let config = config.clone();
    tauri::async_runtime::spawn(async move {
        let _working = status::begin(&app, Some(ActionId::Calendar));
        tokio::select! {
            _ = send.closed() => {}
            _ = calendar_action::read_selection(&config, &context, |drafts| {
                send.send_replace(drafts);
            }) => {}
        }
    });
    drafts
}

fn observe_calendar(app: &AppHandle, id: u64, observation: Observation, digest: [u8; 32]) {
    let config = settings::load(app).unwrap_or_default();
    if !observation.context.text.chars().any(char::is_alphanumeric) {
        return;
    }
    let state = app.state::<AppState>();
    *state.pending_highlight.lock().unwrap() = Some(observation.clone());
    let mut probe = calendar_probe(app, &observation.source, digest, &config,
        Arc::new(observation.context), Some(id));
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        while probe.borrow_and_update().is_empty() {
            if probe.changed().await.is_err() { return; }
        }
        if observation.source.context_unchanged() {
            dispatch(&app, Event::CalendarSuggested { generation: id });
        }
    });
}

async fn follow_calendar(app: &AppHandle, session: u64, mut probe: watch::Receiver<Vec<Draft>>) {
    loop {
        let closed = probe.has_changed().is_err();
        let drafts = probe.borrow_and_update().clone();
        let state = app.state::<AppState>();
        if state.check(session).is_err() { break; }
        let view = state.with_session(session, |active| {
            if active.model_job != 0 || active.cancellation.load(Ordering::Acquire) {
                return None;
            }
            let extracting = !closed;
            let changed = active.view.calendar_pending != extracting
                || match &active.view.outcome {
                    Some(Outcome::Calendar { drafts: previous, .. }) => previous.len() < drafts.len(),
                    _ => !drafts.is_empty(),
                };
            if !changed { return None; }
            active.view.calendar_pending = extracting;
            if !drafts.is_empty() || (closed && active.view.chosen == Some(ActionId::Calendar)) {
                active.view.chosen = Some(ActionId::Calendar);
                active.view.automatic_calendar = true;
                active.view.outcome = Some(calendar_action::selection_outcome(&active.config, &active.context, drafts));
            }
            Some(active.view.clone())
        });
        match view {
            Some(Some(view)) => { let _ = app.emit_to(PANEL, "capture", view); }
            Some(None) => {}
            None => break,
        }
        if closed { break; }
        let _ = probe.changed().await;
    }
}

fn analyze_calendar(app: &AppHandle, session: u64, generation: u64) {
    let state = app.state::<AppState>();
    let observation = state.pending_highlight.lock().unwrap().take_if(|p| p.generation == generation);
    let probe = observation.as_ref().and_then(|observation| {
        state.calendar_probe.lock().unwrap().as_ref()
            .filter(|probe| probe.peek == Some(observation.generation))
            .map(|probe| probe.drafts.clone())
    });
    if let (Some(observation), Some(probe)) = (observation, probe) {
        let drafts = probe.borrow().clone();
        if !drafts.is_empty() && observation.source.context_unchanged() {
            let config = settings::load(app).unwrap_or_default();
            let mut active = Session::from_observation(session, observation, config);
            active.view.chosen = Some(ActionId::Calendar);
            active.view.automatic_calendar = true;
            active.view.calendar_pending = probe.has_changed().is_ok();
            active.view.outcome = Some(calendar_action::selection_outcome(&active.config, &active.context, drafts));
            store(app, active);
            dispatch(app, Event::Ready { session, surface: Surface::Panel });
            let app = app.clone();
            tauri::async_runtime::spawn(async move { follow_calendar(&app, session, probe).await; });
            return;
        }
    }
    dispatch(app, Event::Failed { session });
}

/// The user picked a suggestion in the peek (or asked for the panel).
fn analyze_hover(app: &AppHandle, session: u64) {
    let state = app.state::<AppState>();
    let chosen = state.chosen.lock().unwrap().take();
    let Some((_, observation)) = state.hover.lock().unwrap().take() else {
        dispatch(app, Event::Failed { session });
        return;
    };
    let config = settings::load(app).unwrap_or_default();
    state.pending_highlight.lock().unwrap().take();
    if chosen == Some(ActionId::Calendar) && observation.kind == Suggestion::Highlight
        && let Some(digest) = observation.selection_digest
    {
        let probe = calendar_probe(app, &observation.source, digest, &config,
            Arc::new(observation.context.clone()), Some(observation.generation));
        let mut active = Session::from_observation(session, observation, config);
        active.view.calendar_pending = true;
        active.view.chosen = chosen;
        store(app, active);
        dispatch(app, Event::Ready { session, surface: Surface::Panel });
        let app = app.clone();
        tauri::async_runtime::spawn(async move { follow_calendar(&app, session, probe).await; });
        return;
    }
    store(app, Session::from_observation(session, observation, config));
    match chosen {
        Some(action) => {
            start_card(app, session, action, None);
            dispatch(
                app,
                Event::Ready {
                    session,
                    surface: Surface::Card,
                },
            );
            run_card_action(app, session, action, None);
        }
        None => dispatch(
            app,
            Event::Ready {
                session,
                surface: Surface::Panel,
            },
        ),
    }
}

/// Shows `action` on the card and returns the style it runs with: the one
/// asked for, else the style the offer carries.
fn start_card(app: &AppHandle, session: u64, action: ActionId, style: Option<Style>) -> Option<Style> {
    app.state::<AppState>().with_session(session, |active| {
        let (picked, mut others): (Vec<_>, Vec<_>) = active
            .view
            .offers
            .iter()
            .cloned()
            .partition(|offer| offer.action == action);
        active.card.offer = picked.into_iter().next();
        let style = style
            .filter(|style| style.action() == action)
            .or_else(|| active.card.offer.as_ref().and_then(|offer| offer.style));
        active.card.style = style;
        active.view.style = style;
        // The card has space for three alternatives. Keep the OCR rewrite
        // reachable even when calendar, translation and summary all apply.
        if active.view.mode == Mode::Snip {
            others.sort_by_key(|offer| offer.action != ActionId::Rewrite);
        }
        active.card.others = others;
        active.card.status = CardStatus::Working;
        active.card.outcome = None;
        active.card.message.clear();
        active.view.calendar_pending = false;
        active.view.automatic_calendar = false;
        active.view.scan_warnings.clear();
        active.view.chosen = Some(action);
        style
    })
    .flatten()
}

pub fn emit_card(app: &AppHandle, session: u64) {
    if let Some(card) = app
        .state::<AppState>()
        .with_session(session, |active| active.card.clone())
    {
        let _ = app.emit_to(CARD, "card", card);
    }
}

/// Runs `action` for the card, streaming text into it as it arrives.
pub fn run_card_action(app: &AppHandle, session: u64, action: ActionId, style: Option<Style>) {
    let state = app.state::<AppState>();
    let Some(job) = state.with_session(session, |active| {
        active.model_job += 1;
        active.model_job
    }) else {
        return;
    };
    let style = start_card(app, session, action, style);
    emit_card(app, session);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let result = run_action(&app, session, job, action, style, String::new(), None, CARD, None).await;
        let state = app.state::<AppState>();
        let updated = state.with_session(session, |active| {
            if active.model_job != job || active.cancellation.load(Ordering::Acquire) {
                return None;
            }
            active.view.calendar_pending = false;
            match result {
                Ok(Outcome::Calendar { ref drafts, .. }) if drafts.is_empty() => {
                    active.card.status = CardStatus::Failed;
                    active.card.message = "No scheduled events were found in this selection.".into();
                }
                Ok(outcome) => {
                    active.card.status = CardStatus::Ready;
                    active.card.outcome = Some(outcome.clone());
                    active.view.outcome = Some(outcome);
                }
                Err(error) => {
                    active.card.status = CardStatus::Failed;
                    if active.view.automatic_calendar { active.view.message.clone_from(&error); }
                    active.card.message = error;
                }
            }
            Some(active.view.clone())
        });
        if let Some(Some(view)) = updated {
            if view.automatic_calendar {
                let _ = app.emit_to(PANEL, "capture", view);
            } else {
                emit_card(&app, session);
            }
        }
    });
}

#[derive(Clone, Serialize)]
struct Delta<'a> {
    session: u64,
    request_id: Option<u64>,
    offset: usize,
    text: &'a str,
}

/// Desktop services for one running action.
struct ActionHost {
    app: AppHandle,
    session: u64,
    job: u64,
    target: &'static str,
    request_id: Option<u64>,
    sent: Mutex<usize>,
}

fn publish_calendar(
    app: &AppHandle,
    session: u64,
    job: u64,
    outcome: &Outcome,
    warnings: &[String],
    extracting: bool,
) -> bool {
    let state = app.state::<AppState>();
    let updated = state
        .with_session(session, |active| {
            if active.model_job != job || active.cancellation.load(Ordering::Acquire) {
                return None;
            }
            let first = !active.view.automatic_calendar;
            active.view.chosen = Some(ActionId::Calendar);
            active.view.automatic_calendar = true;
            active.view.calendar_pending = extracting;
            active.view.outcome = Some(outcome.clone());
            active.view.scan_warnings = warnings.to_vec();
            Some((first, active.view.clone()))
        })
        .flatten();
    if let Some((first, view)) = updated {
        if first {
            dispatch(
                app,
                Event::Ready {
                    session,
                    surface: Surface::Panel,
                },
            );
        } else {
            let _ = app.emit_to(PANEL, "capture", view);
        }
        return true;
    }
    false
}

impl JobHost for ActionHost {
    fn calendar_progress(&self, outcome: &Outcome, warnings: &[String]) {
        if self.target == CARD {
            publish_calendar(&self.app, self.session, self.job, outcome, warnings, true);
        }
    }
    fn stream(&self, text: &str) {
        let current = self
            .app
            .state::<AppState>()
            .with_session(self.session, |active| active.model_job == self.job)
            .unwrap_or(false);
        if !current {
            return;
        }
        let mut sent = self.sent.lock().unwrap();
        let offset = (*sent).min(text.len());
        if !text.is_char_boundary(offset) || offset == text.len() {
            return;
        }
        *sent = text.len();
        drop(sent);
        status::streaming(&self.app);
        voice::answer(&self.app, self.session, self.job, text);
        let _ = self.app.emit_to(
            self.target,
            "answer-stream",
            Delta {
                session: self.session,
                request_id: self.request_id,
                offset,
                text: &text[offset..],
            },
        );
    }

    fn current(&self) -> bool {
        self.app.state::<AppState>().with_session(self.session, |active| {
            active.model_job == self.job && !active.cancellation.load(Ordering::Acquire)
        }).unwrap_or(false)
    }

    fn recapture(&self, restore_panel: bool) -> Recapture<'_> {
        Box::pin(async move {
            let state = self.app.state::<AppState>();
            let (source, blocklist) = state
                .with_session(self.session, |active| {
                    (active.source.clone(), active.config.blocklist.clone())
                })
                .ok_or("This capture has expired.")?;
            let source = source.ok_or("Open the guide from the app you want help with.")?;
            let panel = self.app.get_webview_window(PANEL);
            if let Some(panel) = &panel {
                panel.hide().ok();
            }
            let app = self.app.clone();
            let captured = tauri::async_runtime::spawn_blocking(move || {
                let state = app.state::<AppState>();
                let _serial = state.capture_lock.lock().unwrap();
                // Re-read the window so a move or resize since the panel opened is seen.
                let source = source.refresh()?;
                if !source.focused_again() {
                    return Err("Could not refocus the original app.".into());
                }
                let frame = Native::capture_app(&source, &blocklist)?;
                Native::mask_scaled(frame, crate::walkthrough::VISION_MAX_EDGE)
            })
            .await;
            // Even when the capture task itself failed, the panel comes back.
            if restore_panel
                && self.current()
                && let Some(panel) = &panel
            {
                panel.show().ok();
                panel.set_focus().ok();
            }
            let masked = captured.map_err(|_| "The guide capture did not complete.")?;
            Ok(Arc::new(masked?))
        })
    }

    fn app(&self) -> AppFuture<'_> {
        Box::pin(async move {
            let source = self
                .app
                .state::<AppState>()
                .with_session(self.session, |active| active.source.clone())
                .flatten();
            let Some(source) = source else {
                return AppInfo::default();
            };
            tauri::async_runtime::spawn_blocking(move || AppInfo { site: source.web_place(), ..source.app_info() })
                .await.unwrap_or_default()
        })
    }

    fn selection(&self) -> Selection<'_> {
        Box::pin(async move {
            let state = self.app.state::<AppState>();
            let found = state.with_session(self.session, |active| {
                (active.source.clone(), active.config.blocklist.clone())
            });
            let (Some((Some(source), blocklist)), Some(worker)) =
                (found, state.driver.get().map(|driver| driver.accessibility()))
            else {
                return None;
            };
            let pid = source.pid();
            let roots = tauri::async_runtime::spawn_blocking(move || {
                source.guided_windows().0.iter().map(Source::hwnd_isize).collect::<Vec<_>>()
            })
            .await
            .ok()?;
            let (reply, answer) = tokio::sync::oneshot::channel();
            worker.send(Request::WalkSelection { pid, roots, blocklist, reply }).ok()?;
            tokio::time::timeout(CONTROLS_WAIT, answer).await.ok()?.ok()?
        })
    }

    fn focus_app(&self) -> FocusApp<'_> {
        Box::pin(async move {
            let source = self
                .app
                .state::<AppState>()
                .with_session(self.session, |active| active.source.clone())
                .flatten()
                .ok_or("Open the guide from the app you want help with.")?;
            let panel = self.app.get_webview_window(PANEL);
            if let Some(panel) = &panel {
                panel.hide().ok();
            }
            let refocused = tauri::async_runtime::spawn_blocking(move || {
                source.refresh().is_ok_and(|source| source.focused_again())
            })
            .await
            .unwrap_or(false);
            if refocused {
                return Ok(());
            }
            if let Some(panel) = &panel {
                panel.show().ok();
                panel.set_focus().ok();
            }
            Err("Could not refocus the original app.".into())
        })
    }

    fn walkthrough(&self, steps: Vec<PlannedStep>, model_calls: u8) {
        self.app
            .state::<AppState>()
            .with_session(self.session, |active| active.walk_steps = Some((steps, model_calls)));
    }

    fn controls(&self) -> Controls<'_> {
        Box::pin(async move {
            let state = self.app.state::<AppState>();
            let found = state.with_session(self.session, |active| {
                (active.source.clone(), active.config.blocklist.clone())
            });
            let Some((Some(source), blocklist)) = found else {
                return Err("Open the guide from the app you want help with.".to_owned());
            };
            let Some(worker) = state.driver.get().map(|driver| driver.accessibility()) else {
                return Ok(ControlList::default());
            };
            let pid = source.pid();
            let Ok((elevated, site, roots)) = tauri::async_runtime::spawn_blocking(move || {
                (
                    source.elevated_mismatch(),
                    !source.web_place().is_empty(),
                    source.guided_windows().0.iter().map(Source::hwnd_isize).collect::<Vec<_>>(),
                )
            })
            .await
            else {
                return Ok(ControlList::default());
            };
            if elevated {
                return Err(pipeline::ELEVATED.into());
            }
            let mut found_list = ControlList::default();
            // A browser builds its accessibility tree when first asked, so a thin
            // answer gets one more try.
            for attempt in 0..2 {
                if attempt == 1 {
                    tokio::time::sleep(CONTROLS_RETRY).await;
                }
                let (reply, answer) = tokio::sync::oneshot::channel();
                let request = Request::Controls { pid, roots: roots.clone(), blocklist: blocklist.clone(), reply };
                if worker.send(request).is_err() {
                    return Ok(found_list);
                }
                match tokio::time::timeout(CONTROLS_WAIT, answer).await {
                    Ok(Ok(Ok(found))) => found_list = found,
                    Ok(Ok(Err(message))) if message == BLOCKED => return Err(BLOCKED.into()),
                    _ => return Ok(found_list),
                }
                if matching::usable(&found_list.controls, site) >= ai::PLAN_FROM_CONTROLS {
                    break;
                }
            }
            Ok(found_list)
        })
    }
}

/// How long planning waits for the app's control labels.
const CONTROLS_WAIT: Duration = Duration::from_millis(2500);
/// Before the one retry when few labels came back.
const CONTROLS_RETRY: Duration = Duration::from_millis(700);

/// Runs one action for `session` and records what it needs for approval.
#[allow(clippy::too_many_arguments)]
pub async fn run_action(
    app: &AppHandle,
    session: u64,
    job: u64,
    action: ActionId,
    style: Option<Style>,
    request: String,
    answers: Option<Vec<ai::PromptAnswer>>,
    target: &'static str,
    request_id: Option<u64>,
) -> Result<Outcome, String> {
    // Shows the status badge until this run ends, however it ends.
    let _working = status::begin(app, Some(action));
    let state = app.state::<AppState>();
    let (settings, context, image, replaceable, preview) = state
        .with_session(session, |active| {
            active.agent = None;
            active.last_answer.clear();
            active.walk_steps = None;
            (
                active.config.clone(),
                Arc::clone(&active.context),
                active.image.clone(),
                active.fingerprint.is_some(),
                active.view.activation.clone(),
            )
        })
        .ok_or("The capture has expired.")?;
    let host = ActionHost {
        app: app.clone(),
        session,
        job,
        target,
        request_id,
        sent: Mutex::new(0),
    };
    let outcome = pipeline::run(
        &state.registry,
        action,
        Job {
            host: &host,
            settings: &settings,
            context: &context,
            request: &request,
            image,
            replaceable,
            preview,
            style,
            answers: answers.as_deref(),
        },
    )
    .await;
    if cfg!(debug_assertions) {
        let ended = match &outcome {
            Ok(outcome) => serde_json::to_value(outcome)
                .ok()
                .and_then(|value| value["kind"].as_str().map(str::to_owned))
                .unwrap_or_default(),
            Err(error) => format!("error: {error}"),
        };
        eprintln!("[clickiee] session {session} job {job}: {action:?} -> {ended}");
    }
    let outcome = outcome?;
    if let Some(note) = ai::take_notice() {
        state.surfaces.notice(app, &note);
    }
    state
        .with_session(session, |active| {
            if active.model_job != job {
                return Err("This request was superseded.".to_owned());
            }
            match &outcome {
                Outcome::Answer { text, .. } | Outcome::Summary { text, .. } => {
                    active.last_answer.clone_from(text);
                }
                Outcome::Agent { id, plan } => {
                    active.agent = Some((*id, plan.clone(), settings.servers.clone()));
                }
                // Questions come before a prompt rewrite: nothing to copy yet.
                Outcome::Calendar { .. } | Outcome::Press { .. } | Outcome::Guide { .. } | Outcome::Questions { .. } => {}
            }
            Ok(())
        })
        .ok_or("The capture has expired.")??;
    voice::finished(app, session, job, &outcome);
    if matches!(outcome, Outcome::Guide { .. }) {
        walkthrough::start(app, session, request);
    }
    Ok(outcome)
}

/// The driver's view of the app.
pub struct AppHost(pub AppHandle);

impl Host for AppHost {
    fn dispatch(&self, event: Event) {
        dispatch(&self.0, event);
    }

    fn snapshot(&self) -> Snapshot {
        snapshot(&self.0)
    }

    fn observed(&self, observation: Observation) -> bool {
        let app = &self.0;
        let state = app.state::<AppState>();
        let config = settings::load(app).unwrap_or_default();
        let offers = state.registry.offers(&Payload {
            context: &observation.context,
            request: "",
            replaceable: observation.fingerprint.is_some(),
            press: observation.preview.as_ref(),
            tools: false,
            highlight: observation.kind == Suggestion::Highlight,
            ocr: false,
            place: prompt::place(&observation.context, &config),
        });
        // A pause while typing in a chat box offers only to improve the prompt.
        let draft = observation.kind == Suggestion::Draft;
        let offers: Vec<Offer> = if draft {
            offers.into_iter().filter(|offer| offer.style == Some(Style::Prompt)).collect()
        } else {
            offers
        };
        if offers.is_empty() && (draft || !observation.copy && observation.kind != Suggestion::Highlight) {
            return false;
        }
        let phrase = if draft {
            String::new()
        } else if observation.copy {
            "Highlighted text".to_owned()
        } else if observation.phrase.trim().is_empty() {
            observation.context.text.chars().take(80).collect()
        } else {
            observation.phrase.clone()
        };
        let peek = Peek {
            id: observation.generation,
            phrase,
            app: observation.context.exe.clone(),
            offers: offers.into_iter().take(4).collect(),
            copy: observation.copy,
            draft,
        };
        *state.hover.lock().unwrap() = Some((peek, observation));
        true
    }

    fn consume_escape(&self) -> bool {
        let app = &self.0;
        let state = app.state::<AppState>();
        // Esc first stops listening or reading aloud, keeping the panel open.
        if voice::escape(app) {
            return true;
        }
        // The first Esc pauses a walkthrough (and still reaches the app, which
        // may be closing a menu with it). A paused one is left to the machine,
        // which cancels the session, so the second Esc ends it.
        if let Some(handle) = state.walk.lock().unwrap().as_ref()
            && !handle.paused()
        {
            handle.send(walkthrough::Inbound::Escape);
            return true;
        }
        if let Some(session) = state.task_drag.lock().unwrap().take() {
            let _ = app.emit_to(PANEL, "task-drag-cancelled", session);
            return true;
        }
        app.get_webview_window(TOGGLE).is_some_and(|window| window.is_focused().unwrap_or(false))
    }

    fn peek_rect(&self) -> Option<Rect> {
        self.0.state::<AppState>().surfaces.rect(PEEK)
    }

    fn pointer(&self, event: InputEvent) {
        let app = &self.0;
        let state = app.state::<AppState>();
        if matches!(event.kind, InputKind::Down(_) | InputKind::Up(_) | InputKind::Wheel | InputKind::Commit)
            && let Some(handle) = state.walk.lock().unwrap().as_ref()
        {
            handle.send(walkthrough::Inbound::Input(event));
        }
        if matches!(event.kind, InputKind::Down(_) | InputKind::Escape) {
            state.pending_highlight.lock().unwrap().take();
            if event.kind == InputKind::Escape || !state.surfaces.rect(PEEK)
                .is_some_and(|rect| rect.contains(event.point.0, event.point.1))
            {
                state.calendar_probe.lock().unwrap().take();
            }
        }
        if event.kind == InputKind::Down(crate::platform::Button::Left)
            && !state.surfaces.rect(PANEL).is_some_and(|rect| rect.contains(event.point.0, event.point.1))
            && let Some(session) = state.session.lock().unwrap().as_ref()
                .filter(|active| active.view.calendar_pending && !active.view.automatic_calendar).map(|active| active.view.session)
        {
            // The user started interacting outside the pending selection review.
            let app = app.clone();
            tauri::async_runtime::spawn(async move { dispatch(&app, Event::Dismissed { session }); });
        }
        let mut active = state.session.lock().unwrap();
        if let Some(session) = active.as_mut()
            && event.kind == InputKind::Move
            && session.running
            && session.cancel_on_mouse
        {
            session.cancel();
        }
    }

    fn cursor_mode_changed(&self, result: Result<bool, String>) {
        let app = &self.0;
        let state = app.state::<AppState>();
        let on = matches!(result, Ok(true));
        if let Some(item) = state.cursor_item.get() {
            let _ = item.set_text(if on {
                "Turn off Clickiee cursor"
            } else {
                "Turn on Clickiee cursor"
            });
        }
        if let Some(tray) = app.tray_by_id("clickiee") {
            let _ = tray.set_tooltip(Some(if on {
                "Clickiee is listening"
            } else {
                "Clickiee"
            }));
        }
        if on {
            warm(app);
        }
        if let Err(error) = result {
            state.surfaces.notice(app, &error);
        }
        if !on && snapshot(app).phase == Phase::DecisionPending {
            // Cards opened from the cursor close with it, as before.
            let cursor_session = state
                .session
                .lock()
                .unwrap()
                .as_ref()
                .filter(|active| active.view.mode == Mode::Cursor && !active.running)
                .map(|active| active.view.session);
            if let Some(session) = cursor_session {
                dispatch(app, Event::Dismissed { session });
            }
        }
    }
}

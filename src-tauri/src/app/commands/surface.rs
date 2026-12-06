//! Commands behind the surface handshake, the peek and the card.

use crate::{
    analysis::{ActionId, Style},
    app::{
        allow,
        flows::{self, dispatch},
        state::{AppState, Card, Overlay, Peek},
        surfaces::{CARD, COACH, OVERLAY, PANEL, PEEK, Placement, SETTINGS, WALK_PREFIX},
        toggle::TOGGLE,
    },
    interaction::{Event, Snapshot},
};
use tauri::{AppHandle, Manager, WebviewWindow};

fn surface(window: &WebviewWindow) -> Result<(), String> {
    let label = window.label();
    if [PANEL, PEEK, CARD, OVERLAY, COACH].contains(&label)
        || label.starts_with("snap-")
        || label.starts_with(WALK_PREFIX)
    {
        Ok(())
    } else {
        Err("This window cannot perform that action.".into())
    }
}

/// The webview rendered its new content at `width`×`height` DIP.
#[tauri::command]
pub fn surface_ready(
    app: AppHandle,
    window: WebviewWindow,
    seq: u64,
    width: f64,
    height: f64,
) -> Result<Placement, String> {
    surface(&window)?;
    app.state::<AppState>()
        .surfaces
        .ready(&app, window.label(), seq, (width, height))
}

#[tauri::command]
pub fn surface_exited(app: AppHandle, window: WebviewWindow, seq: u64) -> Result<(), String> {
    surface(&window)?;
    app.state::<AppState>()
        .surfaces
        .exited(&app, window.label(), seq);
    Ok(())
}

#[tauri::command]
pub fn surface_resize(
    app: AppHandle,
    window: WebviewWindow,
    width: f64,
    height: f64,
) -> Result<(), String> {
    surface(&window)?;
    app.state::<AppState>()
        .surfaces
        .resize(&app, window.label(), (width, height))
}

#[tauri::command]
pub fn interaction_state(app: AppHandle, window: WebviewWindow) -> Result<Snapshot, String> {
    if ![TOGGLE, SETTINGS].contains(&window.label()) {
        surface(&window)?;
    }
    Ok(flows::snapshot(&app))
}

#[tauri::command]
pub fn current_overlay(app: AppHandle, window: WebviewWindow) -> Result<Overlay, String> {
    allow(&window, &[OVERLAY])?;
    Ok(app.state::<AppState>().overlay.lock().unwrap().clone())
}

#[tauri::command]
pub fn current_peek(app: AppHandle, window: WebviewWindow) -> Result<Option<Peek>, String> {
    allow(&window, &[PEEK])?;
    Ok(app
        .state::<AppState>()
        .hover
        .lock()
        .unwrap()
        .as_ref()
        .map(|(peek, _)| peek.clone()))
}

/// The user picked `action` in the peek `peek` (or `None` for the panel).
#[tauri::command]
pub fn choose_offer(
    app: AppHandle,
    window: WebviewWindow,
    peek: u64,
    action: Option<ActionId>,
) -> Result<(), String> {
    allow(&window, &[PEEK])?;
    let state = app.state::<AppState>();
    let current = state
        .hover
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|(shown, _)| shown.id == peek);
    if !current {
        return Err("Those suggestions are out of date.".into());
    }
    state.pending_highlight.lock().unwrap().take();
    *state.chosen.lock().unwrap() = action;
    dispatch(&app, Event::ActionChosen);
    Ok(())
}

/// "Use the highlighted text": read a highlight UI Automation couldn't see by
/// copying it (as the selection hotkey does), then open the panel for it.
#[tauri::command]
pub fn use_highlight(app: AppHandle, window: WebviewWindow, peek: u64) -> Result<(), String> {
    allow(&window, &[PEEK])?;
    let state = app.state::<AppState>();
    let current = state
        .hover
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|(shown, _)| shown.id == peek && shown.copy);
    if !current {
        return Err("Those suggestions are out of date.".into());
    }
    state.hover.lock().unwrap().take();
    crate::app::flows::trigger(&app, crate::app::entry::Mode::Selection);
    Ok(())
}

#[tauri::command]
pub fn current_card(app: AppHandle, window: WebviewWindow) -> Result<Option<Card>, String> {
    allow(&window, &[CARD])?;
    Ok(app
        .state::<AppState>()
        .session
        .lock()
        .unwrap()
        .as_ref()
        .map(|session| session.card.clone()))
}

/// Runs a different suggestion on the card.
#[tauri::command]
pub fn card_choose(
    app: AppHandle,
    window: WebviewWindow,
    session: u64,
    action: ActionId,
    style: Option<Style>,
) -> Result<(), String> {
    allow(&window, &[CARD])?;
    if style.is_some_and(|style| style.action() != action) {
        return Err("That style doesn't apply here.".into());
    }
    let offered = app
        .state::<AppState>()
        .with_session(session, |active| {
            !active.running
                && active
                    .view
                    .offers
                    .iter()
                    .any(|offer| offer.action == action)
        })
        .unwrap_or(false);
    if !offered {
        return Err("That suggestion is no longer available.".into());
    }
    flows::run_card_action(&app, session, action, style);
    Ok(())
}

/// Moves the card's result into the panel for review and editing.
#[tauri::command]
pub fn expand(app: AppHandle, window: WebviewWindow, session: u64) -> Result<(), String> {
    allow(&window, &[CARD])?;
    app.state::<AppState>().check(session)?;
    dispatch(&app, Event::Expand { session });
    Ok(())
}

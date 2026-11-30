//! Global hotkeys: the configurable selection and snip keys, plus the fixed
//! cursor-mode keys (Alt+Shift+X toggles, Alt+Shift+C opens or focuses).

use super::{
    entry::Mode,
    flows::{self, dispatch, trigger},
    state::AppState,
    surfaces::CARD,
};
use crate::{
    interaction::{Event, Phase, Surface, driver::Command},
    services::settings::Settings,
};
use tauri::{AppHandle, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutEvent, ShortcutState};

pub const TOGGLE_CURSOR: &str = "Alt+Shift+X";
pub const OPEN_CURSOR: &str = "Alt+Shift+C";

pub fn cursor_shortcuts() -> [Shortcut; 2] {
    [
        TOGGLE_CURSOR.parse().unwrap(),
        OPEN_CURSOR.parse().unwrap(),
    ]
}

/// Registers the configured hotkeys, replacing the previous ones. Rejects
/// keys reserved for cursor mode, including on the first registration.
pub fn register(app: &AppHandle, config: &Settings) -> Result<(), String> {
    let selection = config
        .selection_hotkey
        .parse::<Shortcut>()
        .map_err(|_| "The selection hotkey is invalid.")?;
    let snip = config
        .snip_hotkey
        .parse::<Shortcut>()
        .map_err(|_| "The snip hotkey is invalid.")?;
    if selection == snip {
        return Err("Choose different hotkeys for selection and snip.".into());
    }
    let wanted = [selection, snip];
    if wanted.iter().any(|key| cursor_shortcuts().contains(key)) {
        return Err(format!(
            "{TOGGLE_CURSOR} and {OPEN_CURSOR} are reserved for Clickiee cursor mode."
        ));
    }
    let state = app.state::<AppState>();
    let previous = *state.hotkeys.lock().unwrap();
    let plugin = app.global_shortcut();
    let existing = previous.map_or_else(Vec::new, |(a, b)| vec![a, b]);
    let mut registered = Vec::new();
    for key in wanted.iter().copied().filter(|key| !existing.contains(key)) {
        if plugin.register(key).is_err() {
            for key in registered {
                plugin.unregister(key).ok();
            }
            return Err(
                "Windows could not register one of the hotkeys. It may already be in use.".into(),
            );
        }
        registered.push(key);
    }
    *state.hotkeys.lock().unwrap() = Some((selection, snip));
    for key in existing.into_iter().filter(|key| !wanted.contains(key)) {
        plugin.unregister(key).ok();
    }
    Ok(())
}

/// Registers the fixed cursor-mode keys. Returns the ones Windows refused.
pub fn register_cursor(app: &AppHandle) -> Vec<&'static str> {
    cursor_shortcuts()
        .into_iter()
        .zip([TOGGLE_CURSOR, OPEN_CURSOR])
        .filter(|(key, _)| app.global_shortcut().register(*key).is_err())
        .map(|(_, label)| label)
        .collect()
}

pub fn toggle_cursor(app: &AppHandle) {
    if let Some(driver) = app.state::<AppState>().driver.get() {
        driver.send(Command::ToggleCursor);
    }
}

/// Alt+Shift+C: open the panel for the current suggestions, or move focus to
/// the card so Enter approves it.
fn open_cursor(app: &AppHandle) {
    let state = app.state::<AppState>();
    let snapshot = flows::snapshot(app);
    match (snapshot.phase, snapshot.surface) {
        (Phase::HoverPeek, _) => {
            *state.chosen.lock().unwrap() = None;
            dispatch(app, Event::ActionChosen);
        }
        (Phase::DecisionPending, Surface::Card) => {
            if let Some(card) = app.get_webview_window(CARD) {
                let _ = card.set_focus();
            }
        }
        _ => {}
    }
}

pub fn handle(app: &AppHandle, shortcut: &Shortcut, event: ShortcutEvent) {
    if event.state != ShortcutState::Pressed {
        return;
    }
    let keys = *app.state::<AppState>().hotkeys.lock().unwrap();
    if let Some((selection, snip)) = keys {
        if *shortcut == selection {
            trigger(app, Mode::Selection);
            return;
        }
        if *shortcut == snip {
            trigger(app, Mode::Snip);
            return;
        }
    }
    let [toggle, open] = cursor_shortcuts();
    if *shortcut == toggle {
        toggle_cursor(app);
    } else if *shortcut == open {
        open_cursor(app);
    }
}

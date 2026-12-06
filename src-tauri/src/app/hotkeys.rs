//! Global hotkeys: the configurable selection and snip keys, the voice
//! key, plus the fixed cursor-mode keys (Alt+Shift+X toggles,
//! Alt+Shift+C opens or focuses; the latter can be switched off in Settings or
//! the panel).

use super::{
    entry::Mode,
    flows::{self, dispatch, trigger},
    state::AppState,
    surfaces::{CARD, PANEL, SETTINGS},
    toggle::TOGGLE,
    voice,
};
use crate::{
    interaction::{Event, Phase, Surface, driver::Command},
    services::{
        settings::{self, Settings},
        voice_model,
    },
};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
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
    // The voice key is only taken once the speech model is installed.
    let voice = voice_shortcut(config, selection, snip)?.filter(|_| {
        voice_model::model(&config.voice_model).is_ok_and(|model| {
            voice_model::models_dir(app).is_ok_and(|dir| voice_model::installed(&dir, model))
        })
    });
    let wanted: Vec<Shortcut> = wanted.into_iter().chain(voice).collect();
    let state = app.state::<AppState>();
    let previous = *state.hotkeys.lock().unwrap();
    let plugin = app.global_shortcut();
    let existing: Vec<Shortcut> = previous
        .map_or_else(Vec::new, |(a, b)| vec![a, b])
        .into_iter()
        .chain(*state.voice_key.lock().unwrap())
        .collect();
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
    *state.voice_key.lock().unwrap() = voice;
    for key in existing.into_iter().filter(|key| !wanted.contains(key)) {
        plugin.unregister(key).ok();
    }
    Ok(())
}

/// The voice key when voice questions are on. It must parse and must
/// not clash with the selection, snip or cursor-mode keys.
pub fn voice_shortcut(
    config: &Settings,
    selection: Shortcut,
    snip: Shortcut,
) -> Result<Option<Shortcut>, String> {
    if !config.voice_enabled {
        return Ok(None);
    }
    let voice = config
        .voice_hotkey
        .parse::<Shortcut>()
        .map_err(|_| "The voice hotkey is invalid.")?;
    if voice == selection || voice == snip {
        return Err("Choose a voice hotkey different from the selection and snip hotkeys.".into());
    }
    if cursor_shortcuts().contains(&voice) {
        return Err(format!(
            "{TOGGLE_CURSOR} and {OPEN_CURSOR} are reserved for Clickiee cursor mode."
        ));
    }
    Ok(Some(voice))
}

/// Registers the fixed cursor-mode keys (Alt+Shift+C only while its switch
/// is on). Returns the ones Windows refused.
pub fn register_cursor(app: &AppHandle) -> Vec<&'static str> {
    let open = settings::load(app).map_or(true, |config| config.open_hotkey);
    cursor_shortcuts()
        .into_iter()
        .zip([TOGGLE_CURSOR, OPEN_CURSOR])
        .filter(|(_, label)| open || *label != OPEN_CURSOR)
        .filter(|(key, _)| app.global_shortcut().register(*key).is_err())
        .map(|(_, label)| label)
        .collect()
}

/// Whether Alt+Shift+C is on, for the switches in the panel and Settings.
#[tauri::command]
pub fn open_hotkey(app: AppHandle, window: WebviewWindow) -> Result<bool, String> {
    super::allow(&window, &[PANEL, SETTINGS, TOGGLE])?;
    Ok(settings::load(&app)?.open_hotkey)
}

/// Turns Alt+Shift+C on or off: registers or releases the key, saves the
/// choice and tells both switches.
#[tauri::command]
pub fn set_open_hotkey(app: AppHandle, window: WebviewWindow, on: bool) -> Result<(), String> {
    super::allow(&window, &[PANEL, SETTINGS, TOGGLE])?;
    let mut config = settings::load(&app)?;
    let [_, open] = cursor_shortcuts();
    let plugin = app.global_shortcut();
    if on && !plugin.is_registered(open) {
        plugin.register(open).map_err(|_| {
            format!("Windows could not register {OPEN_CURSOR}. It may already be in use.")
        })?;
    } else if !on && plugin.is_registered(open) {
        plugin.unregister(open).ok();
    }
    if config.open_hotkey != on {
        config.open_hotkey = on;
        settings::save(&app, &config)?;
    }
    for label in [PANEL, SETTINGS, TOGGLE] {
        let _ = app.emit_to(label, "open-hotkey", on);
    }
    Ok(())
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
        (Phase::Idle, _) => {
            if let Some(launcher) = app.get_webview_window(TOGGLE)
                && launcher.is_visible().unwrap_or(false)
                && launcher.set_focus().is_ok()
            {
                let _ = app.emit_to(TOGGLE, "open-launcher-menu", ());
            }
        }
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
    // The voice key starts listening; pressed again while listening, it stops.
    if *app.state::<AppState>().voice_key.lock().unwrap() == Some(*shortcut) {
        if event.state != ShortcutState::Pressed {
            return;
        }
        if voice::listening(app) {
            voice::stop(app, None);
        } else {
            voice::key_down(app);
            trigger(app, Mode::Voice);
        }
        return;
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alt_shift_c_starts_on() {
        assert!(Settings::default().open_hotkey);
    }

    fn keys(config: &Settings) -> (Shortcut, Shortcut) {
        (config.selection_hotkey.parse().unwrap(), config.snip_hotkey.parse().unwrap())
    }

    fn voice(hotkey: &str) -> Settings {
        Settings { voice_enabled: true, voice_hotkey: hotkey.into(), ..Settings::default() }
    }

    #[test]
    fn the_voice_key_is_ignored_while_voice_is_off() {
        let config = Settings { voice_hotkey: "not a key".into(), ..Settings::default() };
        let (selection, snip) = keys(&config);
        assert_eq!(voice_shortcut(&config, selection, snip), Ok(None));
    }

    #[test]
    fn the_default_voice_key_is_accepted() {
        let config = voice("Alt+Shift+V");
        let (selection, snip) = keys(&config);
        assert_eq!(voice_shortcut(&config, selection, snip), Ok(Some("Alt+Shift+V".parse().unwrap())));
    }

    #[test]
    fn the_voice_key_cannot_clash_or_be_invalid() {
        for hotkey in ["Alt+Shift+Space", "Alt+Shift+S", TOGGLE_CURSOR, OPEN_CURSOR, "not a key"] {
            let config = voice(hotkey);
            let (selection, snip) = keys(&config);
            assert!(voice_shortcut(&config, selection, snip).is_err(), "{hotkey} was accepted");
        }
    }

    #[test]
    fn settings_saved_before_the_switch_keep_alt_shift_c_on() {
        let config: Settings = serde_json::from_str(r#"{"show_toggle": false}"#).unwrap();
        assert!(config.open_hotkey);
        assert!(!config.show_toggle);
    }
}

//! Settings window commands.

use crate::{
    app::{
        allow, hotkeys,
        state::AppState,
        toggle::{self, TOGGLE},
        surfaces::{self, CARD, PANEL, SETTINGS},
    },
    interaction::driver::Command,
    services::{
        ai, calendar, mcp,
        settings::{self, Settings},
    },
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

/// The settings the floating button's radial menu can flip.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QuickSetting {
    PeekEnabled,
    HighlightPeek,
    SnapOnDoubleClick,
}

/// Their current values, sent to the menu and the Settings form.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub struct QuickSettings {
    pub peek_enabled: bool,
    pub highlight_peek: bool,
    pub snap_on_double_click: bool,
}

impl From<&Settings> for QuickSettings {
    fn from(config: &Settings) -> Self {
        Self {
            peek_enabled: config.peek_enabled,
            highlight_peek: config.highlight_peek,
            snap_on_double_click: config.snap_on_double_click,
        }
    }
}

fn quick_field(config: &mut Settings, key: QuickSetting) -> &mut bool {
    match key {
        QuickSetting::PeekEnabled => &mut config.peek_enabled,
        QuickSetting::HighlightPeek => &mut config.highlight_peek,
        QuickSetting::SnapOnDoubleClick => &mut config.snap_on_double_click,
    }
}

#[tauri::command]
pub fn quick_settings(app: AppHandle, window: WebviewWindow) -> Result<QuickSettings, String> {
    allow(&window, &[TOGGLE, SETTINGS])?;
    Ok(QuickSettings::from(&settings::load(&app)?))
}

/// Flips one quick setting, saves it, hands the driver the new settings and
/// tells the menu and the Settings form, so they stay in sync.
#[tauri::command]
pub fn set_quick_setting(
    app: AppHandle,
    window: WebviewWindow,
    key: QuickSetting,
    on: bool,
) -> Result<(), String> {
    allow(&window, &[TOGGLE, SETTINGS])?;
    let mut config = settings::load(&app)?;
    let field = quick_field(&mut config, key);
    if *field != on {
        *field = on;
        settings::save(&app, &config)?;
        if let Some(driver) = app.state::<AppState>().driver.get() {
            driver.send(Command::Settings(Box::new(config.clone())));
        }
    }
    let current = QuickSettings::from(&config);
    for label in [TOGGLE, SETTINGS] {
        let _ = app.emit_to(label, "quick-settings", current);
    }
    Ok(())
}

#[tauri::command]
pub async fn open_settings(app: AppHandle, window: WebviewWindow) -> Result<(), String> {
    allow(&window, &[PANEL, CARD, TOGGLE])?;
    settings_window(&app)
}

pub fn settings_window(app: &AppHandle) -> Result<(), String> {
    let window = surfaces::window(app, SETTINGS).map_err(|_| "Could not open Settings.")?;
    if let Some(panel) = app.get_webview_window(PANEL) {
        let _ = panel.set_always_on_top(false);
    }
    window
        .show()
        .and_then(|_| window.set_focus())
        .map_err(|_| "Could not focus Settings.".into())
}

#[tauri::command]
pub fn read_settings(app: AppHandle, window: WebviewWindow) -> Result<(Settings, bool), String> {
    allow(&window, &[SETTINGS])?;
    let config = settings::load(&app)?;
    let paired = calendar::endpoint(&config.scheduley_url)
        .ok()
        .is_some_and(|url| settings::credential(url.as_str()).is_ok());
    Ok((config, paired))
}

#[tauri::command]
pub async fn save_settings(
    app: AppHandle,
    window: WebviewWindow,
    mut config: Settings,
    token: String,
    disconnect: bool,
) -> Result<(), String> {
    allow(&window, &[SETTINGS])?;
    let prior = settings::load(&app)?;
    config
        .time_zone
        .parse::<chrono_tz::Tz>()
        .map_err(|_| "Enter a valid IANA time zone.")?;
    if config.text_model.trim().is_empty() || config.vision_model.trim().is_empty() {
        return Err("Enter names for both Ollama models.".into());
    }
    if config.servers.len() > 12 {
        return Err("Connect up to 12 tool servers.".into());
    }
    let mut names = std::collections::HashSet::new();
    for server in &config.servers {
        mcp::validate(server)?;
        if !names.insert(&server.name) {
            return Err("Tool server names must be unique.".into());
        }
    }
    config.peek_delay_ms = config.peek_delay_ms.clamp(250, 3000);
    config.keep_model_minutes = config.keep_model_minutes.min(24 * 60);
    config.sanitize_deadlines();
    config.sanitize_voice();
    config.sanitize_prompts();
    // The button position is saved by dragging, not by this form.
    config.toggle_position = prior.toggle_position;
    // Alt+Shift+C is turned on and off by its switch, not by this form.
    config.open_hotkey = prior.open_hotkey;
    if disconnect {
        config.scheduley_url.clear();
    } else if !config.scheduley_url.trim().is_empty() || !token.trim().is_empty() {
        let url = calendar::endpoint(&config.scheduley_url)?;
        config.scheduley_url = url.to_string();
        if !token.trim().is_empty() {
            let client = calendar::Client::with_token(url, token.trim().to_owned())?;
            client.calendars().await.map_err(|err| err.message)?;
        }
    }
    hotkeys::register(&app, &config)?;
    if !token.trim().is_empty()
        && !disconnect
        && let Err(error) = settings::store_credential(&config.scheduley_url, token.trim())
    {
        hotkeys::register(&app, &prior).ok();
        return Err(error);
    }
    if let Err(error) = settings::save(&app, &config) {
        hotkeys::register(&app, &prior).ok();
        return Err(error);
    }
    if !prior.scheduley_url.is_empty() && prior.scheduley_url != config.scheduley_url {
        settings::forget_credential(&prior.scheduley_url)?;
    }
    let quick = QuickSettings::from(&config);
    if let Some(driver) = app.state::<AppState>().driver.get() {
        driver.send(Command::Settings(Box::new(config)));
    }
    crate::app::voice::reload(&app);
    toggle::update(&app);
    let _ = app.emit_to(TOGGLE, "quick-settings", quick);
    Ok(())
}

/// What the calendar review needs from the deadline settings.
#[derive(Serialize)]
pub struct DeadlinePreferences {
    pub reminders: Vec<u32>,
    pub practice: settings::Practice,
}

#[tauri::command]
pub fn deadline_preferences(app: AppHandle, window: WebviewWindow) -> Result<DeadlinePreferences, String> {
    allow(&window, &[PANEL])?;
    let mut config = settings::load(&app)?;
    config.sanitize_deadlines();
    Ok(DeadlinePreferences { reminders: config.deadline_reminders, practice: config.practice })
}

#[tauri::command]
pub async fn ollama_models(window: WebviewWindow) -> Result<Vec<String>, String> {
    allow(&window, &[SETTINGS])?;
    ai::models().await
}

/// Whether the local models run on the GPU. `warm` first loads the text model,
/// so the answer is about the model as it will be used.
#[tauri::command]
pub async fn local_ai_status(app: AppHandle, window: WebviewWindow, warm: bool) -> Result<ai::LocalAiStatus, String> {
    allow(&window, &[SETTINGS])?;
    let config = settings::load(&app)?;
    if warm {
        let _ = ai::warm(&config, || {}).await;
    }
    ai::local_ai_status(&config).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_settings_use_the_settings_field_names() {
        let keys: Vec<QuickSetting> =
            serde_json::from_str(r#"["peek_enabled","highlight_peek","snap_on_double_click"]"#)
                .unwrap();
        let mut config = Settings::default();
        for key in keys {
            let field = quick_field(&mut config, key);
            *field = !*field;
        }
        let flipped = QuickSettings::from(&config);
        let defaults = QuickSettings::from(&Settings::default());
        assert_eq!(flipped.peek_enabled, !defaults.peek_enabled);
        assert_eq!(flipped.highlight_peek, !defaults.highlight_peek);
        assert_eq!(flipped.snap_on_double_click, !defaults.snap_on_double_click);
        assert_eq!(
            serde_json::to_value(defaults).unwrap().as_object().unwrap().len(),
            3
        );
    }
}

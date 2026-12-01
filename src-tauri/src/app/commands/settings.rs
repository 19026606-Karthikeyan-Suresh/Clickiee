//! Settings window commands.

use crate::{
    app::{
        allow, hotkeys,
        state::AppState,
        toggle,
        surfaces::{self, CARD, PANEL, SETTINGS},
    },
    interaction::driver::Command,
    services::{
        ai, calendar, mcp,
        settings::{self, Settings},
    },
};
use tauri::{AppHandle, Manager, WebviewWindow};

#[tauri::command]
pub async fn open_settings(app: AppHandle, window: WebviewWindow) -> Result<(), String> {
    allow(&window, &[PANEL, CARD])?;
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
    if let Some(driver) = app.state::<AppState>().driver.get() {
        driver.send(Command::Settings(Box::new(config)));
    }
    toggle::update(&app);
    Ok(())
}

#[tauri::command]
pub async fn ollama_models(window: WebviewWindow) -> Result<Vec<String>, String> {
    allow(&window, &[SETTINGS])?;
    ai::models().await
}

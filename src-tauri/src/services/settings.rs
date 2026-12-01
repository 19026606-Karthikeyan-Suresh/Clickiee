//! User settings (JSON in the app config directory, cached in memory) and the
//! Scheduley credential (kept in the OS secret store, never in the JSON).

use crate::platform::{Native, SecretStore};
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf, sync::Mutex};
use tauri::{AppHandle, Manager};

#[derive(Clone, Serialize, Deserialize)]
pub struct Skill {
    pub executable: String,
    pub keyword: String,
    pub instructions: String,
    #[serde(default)]
    pub calendar_id: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Server {
    pub name: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub gui: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub scheduley_url: String,
    pub text_model: String,
    pub vision_model: String,
    pub time_zone: String,
    pub selection_hotkey: String,
    pub snip_hotkey: String,
    pub blocklist: Vec<String>,
    pub skills: Vec<Skill>,
    pub servers: Vec<Server>,
    /// Show suggestions after resting the pointer on text (cursor mode only).
    pub peek_enabled: bool,
    /// In cursor mode, highlighting text shows suggestions about it right away.
    pub highlight_peek: bool,
    /// How long the pointer must rest before suggestions appear.
    pub peek_delay_ms: u64,
    /// Double-click empty space to start selecting an area (cursor mode only).
    pub snap_on_double_click: bool,
    /// Minutes Ollama keeps the model loaded after an answer; 0 unloads at once.
    pub keep_model_minutes: u64,
    /// Show the floating cursor-mode button.
    pub show_toggle: bool,
    /// Alt+Shift+C opens the current suggestion (or focuses the card). When
    /// off, the key is released for other apps. Saved by its switch.
    pub open_hotkey: bool,
    /// Where the floating button was last dragged to (physical pixels).
    pub toggle_position: Option<[i32; 2]>,
    /// Install signed updates from `update_dir` when Clickiee is idle.
    pub auto_update: bool,
    /// Folder holding `latest.json` and installers; empty uses the build default.
    pub update_dir: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            scheduley_url: String::new(),
            text_model: "qwen3:8b".into(),
            vision_model: "qwen2.5vl:7b".into(),
            time_zone: iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".into()),
            selection_hotkey: "Alt+Shift+Space".into(),
            snip_hotkey: "Alt+Shift+S".into(),
            blocklist: vec![],
            skills: vec![],
            servers: vec![],
            peek_enabled: true,
            highlight_peek: true,
            peek_delay_ms: 600,
            snap_on_double_click: true,
            keep_model_minutes: 15,
            show_toggle: true,
            open_hotkey: true,
            toggle_position: None,
            auto_update: true,
            update_dir: String::new(),
        }
    }
}

impl Settings {
    /// Clamped hover delay, so a hand-edited file cannot make peeks instant or unreachable.
    pub fn peek_delay(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.peek_delay_ms.clamp(250, 3000))
    }
}

static CACHE: Mutex<Option<Settings>> = Mutex::new(None);

fn path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_config_dir()
        .map_err(|_| "Settings directory is unavailable.")?
        .join("settings.json"))
}

/// The current settings. The file is read once and then served from memory;
/// `save` keeps the cache in step.
pub fn load(app: &AppHandle) -> Result<Settings, String> {
    if let Some(settings) = CACHE.lock().unwrap().clone() {
        return Ok(settings);
    }
    let settings = match fs::read(path(app)?) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| "Clickiee settings are invalid.".to_owned())?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Settings::default(),
        Err(_) => return Err("Clickiee settings could not be read.".into()),
    };
    *CACHE.lock().unwrap() = Some(settings.clone());
    Ok(settings)
}

pub fn save(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    let path = path(app)?;
    fs::create_dir_all(path.parent().unwrap())
        .map_err(|_| "Could not create the settings directory.")?;
    let bytes = serde_json::to_vec_pretty(settings).map_err(|_| "Could not encode settings.")?;
    let staging = path.with_extension("tmp");
    fs::write(&staging, bytes)
        .and_then(|_| fs::rename(&staging, &path))
        .map_err(|_| "Could not save settings.".to_owned())?;
    *CACHE.lock().unwrap() = Some(settings.clone());
    Ok(())
}

fn credential_key(url: &str) -> String {
    format!("Clickiee/Scheduley/{url}")
}

pub fn credential(url: &str) -> Result<String, String> {
    Native::read(&credential_key(url))
}

pub fn store_credential(url: &str, token: &str) -> Result<(), String> {
    Native::write(&credential_key(url), token)
}

pub fn forget_credential(url: &str) -> Result<(), String> {
    Native::delete(&credential_key(url))
}

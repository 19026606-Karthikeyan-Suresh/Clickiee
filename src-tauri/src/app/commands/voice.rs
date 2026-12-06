//! Commands for voice questions: the speech model and the Windows voices for
//! Settings, and Stop for the panel. No command records or plays audio; only
//! the voice hotkey opens the microphone.

use crate::{
    app::{allow, hotkeys, state::AppState, surfaces::{PANEL, SETTINGS}, voice},
    platform::{Native, Speech, VoiceInfo},
    services::{settings, voice_model},
};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

static DOWNLOADING: AtomicBool = AtomicBool::new(false);

#[derive(Serialize)]
pub struct VoiceStatus {
    /// The model file is present with the expected size.
    pub installed: bool,
    /// Download size in bytes.
    pub size: u64,
    /// The voice key is registered right now.
    pub active: bool,
    pub downloading: bool,
}

#[derive(Clone, Serialize)]
struct Progress<'a> {
    model: &'a str,
    received: u64,
    total: u64,
}

/// Whether `model` (a name from Settings) is installed, and whether the
/// voice hotkey is live.
#[tauri::command]
pub fn voice_status(app: AppHandle, window: WebviewWindow, model: String) -> Result<VoiceStatus, String> {
    allow(&window, &[SETTINGS])?;
    let model = voice_model::model(&model)?;
    let dir = voice_model::models_dir(&app)?;
    Ok(VoiceStatus {
        installed: voice_model::installed(&dir, model),
        size: model.size,
        active: app.state::<AppState>().voice_key.lock().unwrap().is_some(),
        downloading: DOWNLOADING.load(Ordering::Acquire),
    })
}

/// Downloads and verifies `model`, reporting progress with the `voice-model`
/// event, then turns the voice hotkey on if voice questions are enabled.
#[tauri::command]
pub async fn download_voice_model(app: AppHandle, window: WebviewWindow, model: String) -> Result<(), String> {
    allow(&window, &[SETTINGS])?;
    let model = voice_model::model(&model)?;
    if DOWNLOADING.swap(true, Ordering::AcqRel) {
        return Err("The voice model is already downloading.".into());
    }
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            DOWNLOADING.store(false, Ordering::Release);
        }
    }
    let _done = Done;
    let dir = voice_model::models_dir(&app)?;
    let last = std::sync::atomic::AtomicU64::new(u64::MAX);
    voice_model::download(&dir, model, |received, total| {
        // About one event per percent.
        let percent = received.saturating_mul(100) / total.max(1);
        if last.swap(percent, Ordering::Relaxed) != percent {
            let _ = app.emit_to(SETTINGS, "voice-model", Progress { model: model.name, received, total });
        }
    })
    .await?;
    let config = settings::load(&app)?;
    hotkeys::register(&app, &config)?;
    voice::reload(&app);
    Ok(())
}

/// The installed Windows voices for the voice picker.
#[tauri::command]
pub async fn voices(window: WebviewWindow) -> Result<Vec<VoiceInfo>, String> {
    allow(&window, &[SETTINGS])?;
    tauri::async_runtime::spawn_blocking(Native::voices)
        .await
        .map_err(|_| "Windows speech is unavailable.".to_owned())?
}

/// The panel's Stop button: stop listening for `session` and transcribe.
#[tauri::command]
pub fn stop_listening(app: AppHandle, window: WebviewWindow, session: u64) -> Result<(), String> {
    allow(&window, &[PANEL])?;
    voice::stop(&app, Some(session));
    Ok(())
}

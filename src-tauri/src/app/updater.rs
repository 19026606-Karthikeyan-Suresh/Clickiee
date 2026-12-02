//! Checks for updates at startup and every
//! minute, and installs a verified update once Clickiee is idle (or right away
//! when the user asks from the tray or Settings).

use super::{allow, flows, state::AppState, surfaces::SETTINGS};
use crate::{
    interaction::Phase,
    services::{
        settings,
        updates::{self, CURRENT, PUBKEY, Source, Status, Verified},
    },
};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tauri::{AppHandle, Manager, WebviewWindow};

const FIRST_CHECK: Duration = Duration::from_secs(8);
const INTERVAL: Duration = Duration::from_secs(60);
const IDLE_POLL: Duration = Duration::from_secs(3);

static STATUS: Mutex<Option<Status>> = Mutex::new(None);
static INSTALLING: AtomicBool = AtomicBool::new(false);
static CHECKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub fn start(app: &AppHandle) {
    refresh_tray(app, &status(app));
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK).await;
        if !cfg!(debug_assertions)
            && let Ok(data) = app.path().app_local_data_dir()
        {
            let _ = tauri::async_runtime::spawn_blocking(move || {
                updates::prune_installed(&data.join("updates"), CURRENT);
            })
            .await;
        }
        loop {
            check(&app, false).await;
            tokio::time::sleep(INTERVAL).await;
        }
    });
}

fn base_status(source: &Source) -> Status {
    let mut status = Status {
        current: CURRENT.to_owned(),
        enabled: PUBKEY.is_some(),
        ..Default::default()
    };
    match source {
        Source::Folder(folder) => status.folder = folder.display().to_string(),
        Source::GitHub(repository) => status.repository = Some((*repository).to_owned()),
    };
    status
}

fn status(app: &AppHandle) -> Status {
    STATUS.lock().unwrap().clone().unwrap_or_else(|| {
        let config = settings::load(app).unwrap_or_default();
        base_status(&updates::source(&config.update_dir))
    })
}

/// Looks for a newer verified release. `by_user` installs it right away
/// (once idle) even when automatic installs are off.
pub async fn check(app: &AppHandle, by_user: bool) -> Status {
    let _serial = CHECKING.lock().await;
    if INSTALLING.load(Ordering::Acquire) {
        return status(app);
    }
    let config = settings::load(app).unwrap_or_default();
    let source = updates::source(&config.update_dir);
    let mut status = base_status(&source);
    let should_install = config.auto_update || by_user;
    let found = match (PUBKEY, source) {
        (None, _) => Err("This build has no update key. Install a signed Clickiee release.".into()),
        (Some(key), Source::Folder(folder)) => {
            tauri::async_runtime::spawn_blocking(move || updates::check(&folder, CURRENT, key))
                .await
                .unwrap_or_else(|_| Err("The update check did not finish.".into()))
        }
        (Some(key), Source::GitHub(repository)) => {
            match updates::github_release(repository, CURRENT).await {
                Ok(Some(release)) if should_install => {
                    release.download(repository, key).await.map(Some)
                }
                Ok(Some(release)) => {
                    status.available = Some(release.version.to_string());
                    status.notes = release.notes();
                    Ok(None)
                }
                other => other.map(|_| None),
            }
        }
    };
    match found {
        Ok(Some(update)) => {
            status.available = Some(update.version.to_string());
            status.notes.clone_from(&update.notes);
            if should_install {
                install(app, update);
            }
        }
        Ok(None) => {}
        Err(error) => {
            eprintln!("[clickiee] update check: {error}");
            status.message = error;
        }
    }
    *STATUS.lock().unwrap() = Some(status.clone());
    refresh_tray(app, &status);
    status
}

/// Nothing is on screen and nothing is running.
fn idle(app: &AppHandle) -> bool {
    let snapshot = flows::snapshot(app);
    snapshot.phase == Phase::Idle
        && !snapshot.running
        && app
            .state::<AppState>()
            .session
            .lock()
            .unwrap()
            .as_ref()
            .is_none_or(|session| !session.running)
}

fn install(app: &AppHandle, update: Verified) {
    if INSTALLING.swap(true, Ordering::AcqRel) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        while !idle(&app) {
            tokio::time::sleep(IDLE_POLL).await;
        }
        let state = app.state::<AppState>();
        if cfg!(debug_assertions) {
            state.surfaces.notice(
                &app,
                &format!(
                    "Clickiee {} is ready. Development builds don't install updates.",
                    update.version
                ),
            );
            INSTALLING.store(false, Ordering::Release);
            return;
        }
        state
            .surfaces
            .notice(&app, &format!("Updating Clickiee to {}…", update.version));
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let launched = app
            .path()
            .app_local_data_dir()
            .map_err(|_| "Could not find Clickiee's data folder.".to_owned())
            .and_then(|data| {
                let exe = std::env::current_exe()
                    .map_err(|_| "Could not find Clickiee's program file.".to_owned())?;
                updates::launch(&update, &data.join("updates"), &exe)
            });
        match launched {
            Ok(()) => {
                eprintln!("[clickiee] installing {}", update.version);
                app.exit(0);
            }
            Err(error) => {
                state.surfaces.notice(&app, &error);
                INSTALLING.store(false, Ordering::Release);
            }
        }
    });
}

fn refresh_tray(app: &AppHandle, status: &Status) {
    let state = app.state::<AppState>();
    let Some(item) = state.update_item.get() else {
        return;
    };
    let text = match &status.available {
        Some(version) => format!("Update to {version} now"),
        None => format!("Check for updates (version {})", status.current),
    };
    let _ = item.set_text(text);
}

/// The tray's "Check for updates" item.
pub fn check_from_tray(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let status = check(&app, true).await;
        if status.available.is_none() {
            let text = if status.message.is_empty() {
                format!("Clickiee {} is up to date.", status.current)
            } else {
                status.message
            };
            app.state::<AppState>().surfaces.notice(&app, &text);
        }
    });
}

#[tauri::command]
pub fn update_status(app: AppHandle, window: WebviewWindow) -> Result<Status, String> {
    allow(&window, &[SETTINGS])?;
    Ok(status(&app))
}

#[tauri::command]
pub async fn check_updates(app: AppHandle, window: WebviewWindow) -> Result<Status, String> {
    allow(&window, &[SETTINGS])?;
    Ok(check(&app, true).await)
}

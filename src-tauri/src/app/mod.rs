//! The application shell: startup, managed state, surfaces, hotkeys, tray
//! and the Tauri commands the webviews call.

pub mod commands;
pub mod entry;
pub mod flows;
pub mod hotkeys;
pub mod state;
pub mod status;
pub mod walkthrough;
pub mod surfaces;
pub mod toggle;
pub mod tray;
pub mod updater;
pub mod voice;

pub use state::AppState;

use crate::{
    interaction::driver::{self, Command},
    services::{booking, settings},
};
use entry::Mode;
use std::time::Duration;
use tauri::{AppHandle, Manager, WebviewWindow};
use tauri_plugin_deep_link::DeepLinkExt;

/// Rejects commands from windows that should not call them.
pub fn allow(window: &WebviewWindow, labels: &[&str]) -> Result<(), String> {
    labels
        .contains(&window.label())
        .then_some(())
        .ok_or_else(|| "This window cannot perform that action.".into())
}

fn notice(app: &AppHandle, text: &str) {
    if let Some(tray) = app.tray_by_id("clickiee") {
        let _ = tray.set_tooltip(Some(text));
    }
    eprintln!("{text}");
}

pub fn run() {
    use commands::{session::*, settings::*, surface::*, voice::*, walk::*};
    tauri::Builder::default()
        .manage(AppState::default())
        .plugin(tauri_plugin_single_instance::init(|app, argv, _| {
            flows::trigger(app, Mode::from_args(&argv).unwrap_or(Mode::Palette));
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(hotkeys::handle)
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            current_capture,
            process,
            calendar_badges,
            retry_schedule_row,
            dismiss,
            use_answer,
            approve_cursor,
            run_agent,
            stop_agent,
            surface_ready,
            surface_exited,
            surface_resize,
            interaction_state,
            current_overlay,
            current_peek,
            choose_offer,
            use_highlight,
            current_card,
            walk_control,
            walk_presented,
            current_walk_frame,
            current_coach,
            card_choose,
            expand,
            open_settings,
            read_settings,
            save_settings,
            deadline_preferences,
            apply_page_context,
            ollama_models,
            local_ai_status,
            voice_status,
            download_voice_model,
            stop_listening,
            voices,
            toggle::set_cursor_mode,
            toggle::model_status,
            toggle::toggle_menu,
            toggle::toggle_snip,
            quick_settings,
            set_quick_setting,
            status::generation,
            hotkeys::open_hotkey,
            hotkeys::set_open_hotkey,
            updater::update_status,
            updater::check_updates,
            booking::calendars,
            booking::calendar_review,
            crate::services::tasks::task_review,
            crate::services::tasks::move_task,
            crate::services::tasks::task_drag,
            booking::plan_practice,
            booking::add_selected,
            booking::finish_batch,
            booking::open_event,
            booking::open_existing,
            booking::pending_batch
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            let config = settings::load(&handle).unwrap_or_default();
            if let Err(error) = hotkeys::register(&handle, &config) {
                notice(&handle, &error);
            }
            tray::build(app)?;
            surfaces::prewarm(&handle);
            toggle::update(&handle);
            updater::start(&handle);
            let driver = driver::start(flows::AppHost(handle.clone()), config)
                .map_err(std::io::Error::other)?;
            let _ = app.state::<AppState>().driver.set(driver);
            let unavailable = hotkeys::register_cursor(&handle);
            if !unavailable.is_empty() {
                notice(
                    &handle,
                    &format!("Cursor shortcut unavailable ({})", unavailable.join(", ")),
                );
            }
            if cfg!(debug_assertions) {
                app.deep_link().register_all().ok();
            }
            let args: Vec<_> = std::env::args().collect();
            if let Some(mode) = Mode::from_args(&args) {
                let app = handle.clone();
                let _ = handle.run_on_main_thread(move || flows::trigger(&app, mode));
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Could not initialize Clickiee")
        .run(|app, event| match event {
            tauri::RunEvent::ExitRequested {
                code: None, api, ..
            } => api.prevent_exit(),
            tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit => {
                // Restore the system cursors before the process goes away.
                if let Some(driver) = app.state::<AppState>().driver.get() {
                    let (done, wait) = std::sync::mpsc::sync_channel(1);
                    driver.send(Command::Shutdown(done));
                    let _ = wait.recv_timeout(Duration::from_secs(3));
                }
            }
            _ => {}
        });
}

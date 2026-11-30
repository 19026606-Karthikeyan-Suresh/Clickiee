//! The notification-area icon and its menu.

use super::{
    commands::settings::settings_window, entry::Mode, flows::trigger, hotkeys, state::AppState,
    updater,
};
use tauri::{
    App, Manager,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

pub fn build(app: &App) -> tauri::Result<()> {
    let cursor = MenuItem::with_id(app, "cursor", "Turn on Clickiee cursor", true, None::<&str>)?;
    let palette = MenuItem::with_id(app, "palette", "Ask Clickiee\u{2026}", true, None::<&str>)?;
    let selection = MenuItem::with_id(
        app,
        "selection",
        "Use my selected text",
        true,
        None::<&str>,
    )?;
    let snip = MenuItem::with_id(app, "snip", "Select an area of the screen", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", "Settings", true, None::<&str>)?;
    let update = MenuItem::with_id(
        app,
        "update",
        format!("Check for updates (version {})", env!("CARGO_PKG_VERSION")),
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, "quit", "Quit Clickiee", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[&cursor, &palette, &selection, &snip, &settings, &update, &quit],
    )?;
    let _ = app.state::<AppState>().cursor_item.set(cursor);
    let _ = app.state::<AppState>().update_item.set(update);
    TrayIconBuilder::with_id("clickiee")
        .tooltip("Clickiee")
        .icon(tauri::image::Image::from_bytes(include_bytes!(
            "../../icons/icon.ico"
        ))?)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "cursor" => hotkeys::toggle_cursor(app),
            "palette" => trigger(app, Mode::Palette),
            "selection" => trigger(app, Mode::Selection),
            "snip" => trigger(app, Mode::Snip),
            "settings" => {
                let _ = settings_window(app);
            }
            "update" => updater::check_from_tray(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                trigger(tray.app_handle(), Mode::Palette);
            }
        })
        .build(app)?;
    Ok(())
}

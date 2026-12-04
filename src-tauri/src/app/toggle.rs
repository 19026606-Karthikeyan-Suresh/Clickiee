//! The floating cursor-mode button: a small always-on-top paper plane that
//! turns cursor mode on and off. It can be dragged anywhere; its position is
//! saved and clamped back onto a monitor at startup.
//!
//! The Menu button opens Snip and Settings above or below the launcher,
//! depending on the monitor work area. Closing restores the saved position.

use super::{
    entry::Mode,
    flows,
    hotkeys,
    state::{AppState, ModelStatus},
    surfaces::{self, PANEL, SETTINGS},
};
use crate::{
    interaction::Phase,
    platform::{Displays, Monitor, Native, Point},
    services::settings,
};
use serde::Serialize;
use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewWindow};

pub const TOGGLE: &str = "toggle";
pub const WIDTH: f64 = 183.;
pub const HEIGHT: f64 = 54.;
const MENU_HEIGHT: f64 = 151.;
const SAVE_AFTER: Duration = Duration::from_millis(500);

static PLACED: Mutex<Option<Point>> = Mutex::new(None);
static MOVES: AtomicU64 = AtomicU64::new(0);
static COLLAPSED: Mutex<Option<Point>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, Serialize)]
pub struct MenuLayout {
    above: bool,
    launcher_top: f64,
}

/// Keeps a saved position on screen: unchanged when the whole button fits in
/// some monitor's work area, otherwise pulled into the nearest work area.
pub fn clamp_onto(position: Point, monitors: &[Monitor]) -> Option<Point> {
    let fits = |monitor: &Monitor| {
        let width = (WIDTH * monitor.scale).round() as i32;
        let height = (HEIGHT * monitor.scale).round() as i32;
        let work = monitor.work;
        (
            (width, height),
            position.0 >= work.x
                && position.1 >= work.y
                && position.0 + width <= work.right()
                && position.1 + height <= work.bottom(),
        )
    };
    if monitors.iter().any(|monitor| fits(monitor).1) {
        return Some(position);
    }
    let nearest = monitors.iter().min_by_key(|monitor| {
        monitor
            .work
            .distance_to(position)
    })?;
    let (width, height) = fits(nearest).0;
    let work = nearest.work;
    Some((
        position.0.clamp(work.x, (work.right() - width).max(work.x)),
        position.1.clamp(work.y, (work.bottom() - height).max(work.y)),
    ))
}

/// The first position: the right edge of the primary monitor, a little below
/// the middle.
fn default_position(monitors: &[Monitor]) -> Option<Point> {
    let primary = monitors
        .iter()
        .find(|monitor| monitor.bounds.x == 0 && monitor.bounds.y == 0)
        .or_else(|| monitors.first())?;
    let width = (WIDTH * primary.scale).round() as i32;
    let work = primary.work;
    Some((
        work.right() - width - (8. * primary.scale).round() as i32,
        work.y + work.h * 3 / 5,
    ))
}

fn place(window: &WebviewWindow, position: Point) -> tauri::Result<()> {
    let scale = Native::monitor_at(position).map_or(1., |monitor| monitor.scale);
    let width = (WIDTH * scale).round() as u32;
    let height = (HEIGHT * scale).round() as u32;
    *PLACED.lock().unwrap() = Some(position);
    window.set_position(PhysicalPosition::new(position.0, position.1))?;
    window.set_size(PhysicalSize::new(width, height))?;
    window.set_position(PhysicalPosition::new(position.0, position.1))
}

/// Shows or hides the button to match settings.
pub fn update(app: &AppHandle) {
    forget_menu(app);
    let config = settings::load(app).unwrap_or_default();
    if !config.show_toggle {
        if let Some(window) = app.get_webview_window(TOGGLE) {
            let _ = window.hide();
        }
        return;
    }
    let Ok(window) = surfaces::window(app, TOGGLE) else {
        return;
    };
    let monitors = Native::monitors();
    let position = config
        .toggle_position
        .and_then(|[x, y]| clamp_onto((x, y), &monitors))
        .or_else(|| default_position(&monitors));
    if let Some(position) = position
        && place(&window, position).is_ok()
    {
        let _ = window.show();
    }
}

/// Hides the button while Snap Mode covers the screen.
pub fn hide_for_snap(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(TOGGLE) {
        collapse(&window);
        let _ = app.emit_to(TOGGLE, "toggle-menu-close", ());
        let _ = window.hide();
    }
}

pub fn restore_after_snap(app: &AppHandle) {
    if settings::load(app).is_ok_and(|config| config.show_toggle)
        && let Some(window) = app.get_webview_window(TOGGLE)
    {
        let _ = window.show();
    }
}

/// Saves the position a moment after the user stops dragging the button.
pub fn watch_moves(app: &AppHandle, window: &WebviewWindow) {
    let app = app.clone();
    window.on_window_event(move |event| {
        let tauri::WindowEvent::Moved(position) = event else {
            return;
        };
        let position = (position.x, position.y);
        if *PLACED.lock().unwrap() == Some(position) {
            return;
        }
        let seq = MOVES.fetch_add(1, Ordering::Relaxed) + 1;
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(SAVE_AFTER).await;
            if MOVES.load(Ordering::Relaxed) != seq {
                return;
            }
            let Some(window) = app.get_webview_window(TOGGLE) else {
                return;
            };
            let Ok(position) = window.outer_position() else {
                return;
            };
            let position = (position.x, position.y);
            if COLLAPSED.lock().unwrap().is_some() {
                // The menu opened since; its window is not a saved position.
                return;
            }
            // Re-fit the window to the DPI of the monitor it was dropped on.
            let position = clamp_onto(position, &Native::monitors()).unwrap_or(position);
            let _ = place(&window, position);
            let Ok(mut config) = settings::load(&app) else {
                return;
            };
            config.toggle_position = Some([position.0, position.1]);
            if let Err(error) = settings::save(&app, &config) {
                eprintln!("{error}");
            }
        });
    });
}

/// Turns cursor mode on or off from the button, the panel or Settings.
#[tauri::command]
pub fn set_cursor_mode(app: AppHandle, window: WebviewWindow, on: bool) -> Result<(), String> {
    super::allow(&window, &[TOGGLE, PANEL, SETTINGS])?;
    let snapshot = flows::snapshot(&app);
    if snapshot.cursor_mode == on {
        let _ = app.emit_to(window.label(), "interaction", snapshot);
        return Ok(());
    }
    if app.state::<AppState>().driver.get().is_none() {
        return Err("Clickiee is still starting.".into());
    }
    hotkeys::toggle_cursor(&app);
    Ok(())
}

/// Opens or closes the launcher menu, without saving its expanded position.
#[tauri::command]
pub fn toggle_menu(
    window: WebviewWindow,
    open: bool,
) -> Result<Option<MenuLayout>, String> {
    super::allow(&window, &[TOGGLE])?;
    if !open {
        collapse(&window);
        return Ok(None);
    }
    expand(&window).map(Some)
}

/// The menu's scissors: closes the menu and starts Snap Mode. The region goes
/// through the usual capture, privacy guard and OCR masking before the model
/// sees it.
#[tauri::command]
pub fn toggle_snip(app: AppHandle, window: WebviewWindow) -> Result<(), String> {
    super::allow(&window, &[TOGGLE])?;
    collapse(&window);
    flows::trigger(&app, Mode::Snip);
    // Snap Mode only starts when nothing is running or waiting on a decision
    // it can't replace; say so rather than closing the menu silently.
    if flows::snapshot(&app).phase != Phase::SnapSelecting {
        app.state::<AppState>()
            .surfaces
            .notice(&app, "Finish or dismiss the current result, then snip.");
    }
    Ok(())
}

fn expand(window: &WebviewWindow) -> Result<MenuLayout, String> {
    let mut collapsed = COLLAPSED.lock().unwrap();
    let origin = match *collapsed {
        Some(origin) => origin,
        None => {
            let position = window
                .outer_position()
                .map_err(|_| "The button is unavailable.")?;
            (position.x, position.y)
        }
    };
    // A drag can leave part of the collapsed launcher beyond a scaled screen edge.
    let origin = clamp_onto(origin, &Native::monitors()).ok_or("No monitor is available.")?;
    let monitor = Native::monitor_at(origin).ok_or("No monitor is available.")?;
    let scale = monitor.scale;
    let width = (WIDTH * scale).round() as i32;
    let closed_height = (HEIGHT * scale).round() as i32;
    let height = ((MENU_HEIGHT * scale).round() as i32).min(monitor.work.h);
    let above = origin.1 + height > monitor.work.bottom();
    let y = if above { origin.1 + closed_height - height } else { origin.1 }
        .clamp(monitor.work.y, monitor.work.bottom() - height);
    *collapsed = Some(origin);
    *PLACED.lock().unwrap() = Some((origin.0, y));
    if window
        .set_position(PhysicalPosition::new(origin.0, y))
        .and_then(|()| window.set_size(PhysicalSize::new(width as u32, height as u32)))
        .and_then(|()| window.set_position(PhysicalPosition::new(origin.0, y)))
        .is_err()
    {
        *collapsed = None;
        let _ = place(window, origin);
        return Err("Could not open the menu.".into());
    }
    Ok(MenuLayout { above, launcher_top: f64::from(origin.1 - y) / scale })
}

fn collapse(window: &WebviewWindow) {
    if let Some(origin) = COLLAPSED.lock().unwrap().take() {
        let _ = place(window, origin);
    }
}

fn forget_menu(app: &AppHandle) {
    if COLLAPSED.lock().unwrap().take().is_some() {
        let _ = app.emit_to(TOGGLE, "toggle-menu-close", ());
    }
}

/// The local model's load state, so the button can show its ring after a
/// reload without waiting for the next `model-status` event.
#[tauri::command]
pub fn model_status(app: AppHandle, window: WebviewWindow) -> Result<ModelStatus, String> {
    super::allow(&window, &[TOGGLE])?;
    Ok(*app.state::<AppState>().model.lock().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Rect;

    fn monitor(x: i32, scale: f64) -> Monitor {
        Monitor {
            bounds: Rect::new(x, 0, 1920, 1080),
            work: Rect::new(x, 0, 1920, 1040),
            scale,
        }
    }

    #[test]
    fn saved_positions_are_kept_on_screen() {
        let monitors = [monitor(0, 1.), monitor(1920, 1.5)];
        assert_eq!(clamp_onto((100, 200), &monitors), Some((100, 200)));
        assert_eq!(clamp_onto((3000, 500), &monitors), Some((3000, 500)));
        // Off the right edge of the second monitor: pulled back fully inside.
        assert_eq!(clamp_onto((3900, 500), &monitors), Some((3840 - 275, 500)));
        // A monitor that was unplugged: moved onto the nearest one.
        assert_eq!(clamp_onto((-900, 1200), &monitors), Some((0, 1040 - 54)));
        assert_eq!(clamp_onto((10, 10), &[]), None);
    }

    #[test]
    fn the_button_starts_on_the_primary_right_edge() {
        let monitors = [monitor(-1920, 1.), monitor(0, 1.)];
        assert_eq!(default_position(&monitors), Some((1920 - 183 - 8, 624)));
    }
}

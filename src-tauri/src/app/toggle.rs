//! The floating cursor-mode button: a small always-on-top paper plane that
//! turns cursor mode on and off. It can be dragged anywhere; its position is
//! saved and clamped back onto a monitor at startup.
//!
//! Resting the pointer on it opens a radial menu (snip plus quick settings).
//! While the menu is open the window grows to [`MENU_SIZE`] around the same
//! button center, clamped onto the work area, and shrinks back when it closes.

use super::{
    entry::Mode,
    flows,
    hotkeys,
    state::{AppState, ModelStatus},
    surfaces::{self, PANEL, SETTINGS},
};
use crate::{
    interaction::Phase,
    platform::{Displays, Monitor, Native, Point, Rect},
    services::settings,
};
use serde::Serialize;
use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewWindow};

pub const TOGGLE: &str = "toggle";
/// The button window's size in DIP: the 44 DIP button plus 10 DIP on each
/// side, which holds its ring, glow and shadow (see `toggle.css`).
pub const SIZE: f64 = 64.;
/// How long the button must rest after a drag before its position is saved.
const SAVE_AFTER: Duration = Duration::from_millis(500);

/// Where Clickiee last put the button itself, so only user drags are saved.
static PLACED: Mutex<Option<Point>> = Mutex::new(None);
static MOVES: AtomicU64 = AtomicU64::new(0);

/// The open menu's window size in DIP. A full ring needs 180 (six 36 DIP
/// buttons on a 66 DIP ring); the extra room lets the items fan out on a
/// wider arc when the button sits in a corner of the work area.
pub const MENU_SIZE: f64 = 240.;
/// How often the open menu checks that the pointer is still on it, as a
/// fallback for a `pointerleave` the webview never saw.
const MENU_POLL: Duration = Duration::from_millis(200);
/// How long the pointer may stay off the open menu before Rust asks it to close.
const MENU_LEAVE: Duration = Duration::from_millis(400);
/// How long the webview gets to play its exit before Rust collapses anyway.
const MENU_EXIT: Duration = Duration::from_millis(600);
/// The collapsed window's origin while the menu is open.
static COLLAPSED: Mutex<Option<Point>> = Mutex::new(None);
/// Bumped on every open and close, so a stale menu watcher stops.
static MENUS: AtomicU64 = AtomicU64::new(0);

/// How the webview should lay out the open menu.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct MenuLayout {
    /// The button's center inside the window, in DIP.
    pub center: [f64; 2],
    /// The window's side in DIP.
    pub size: f64,
    /// Whether the whole ring fits. When it does not (the button sits at a
    /// work-area edge), the items fan out toward `facing` instead.
    pub full: bool,
    /// Degrees clockwise from pointing right: the direction with the most room.
    pub facing: f64,
}

/// The open menu's window: `side` pixels square around `center`, pulled onto
/// `work`. Also returns whether it stayed centered (the full ring fits).
pub fn expanded_rect(center: Point, work: Rect, side: i32) -> (Rect, bool) {
    let half = side / 2;
    let x = (center.0 - half).clamp(work.x, (work.right() - side).max(work.x));
    let y = (center.1 - half).clamp(work.y, (work.bottom() - side).max(work.y));
    (
        Rect::new(x, y, side, side),
        (x, y) == (center.0 - half, center.1 - half),
    )
}

/// Keeps a saved position on screen: unchanged when the whole button fits in
/// some monitor's work area, otherwise pulled into the nearest work area.
pub fn clamp_onto(position: Point, monitors: &[Monitor]) -> Option<Point> {
    let fits = |monitor: &Monitor| {
        let side = (SIZE * monitor.scale).round() as i32;
        let work = monitor.work;
        (
            side,
            position.0 >= work.x
                && position.1 >= work.y
                && position.0 + side <= work.right()
                && position.1 + side <= work.bottom(),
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
    let side = fits(nearest).0;
    let work = nearest.work;
    Some((
        position.0.clamp(work.x, (work.right() - side).max(work.x)),
        position.1.clamp(work.y, (work.bottom() - side).max(work.y)),
    ))
}

/// The first position: the right edge of the primary monitor, a little below
/// the middle.
fn default_position(monitors: &[Monitor]) -> Option<Point> {
    let primary = monitors
        .iter()
        .find(|monitor| monitor.bounds.x == 0 && monitor.bounds.y == 0)
        .or_else(|| monitors.first())?;
    let side = (SIZE * primary.scale).round() as i32;
    let work = primary.work;
    Some((
        work.right() - side - (8. * primary.scale).round() as i32,
        work.y + work.h * 3 / 5,
    ))
}

fn place(window: &WebviewWindow, position: Point) -> tauri::Result<()> {
    let scale = Native::monitor_at(position).map_or(1., |monitor| monitor.scale);
    let side = (SIZE * scale).round() as u32;
    *PLACED.lock().unwrap() = Some(position);
    window.set_position(PhysicalPosition::new(position.0, position.1))?;
    window.set_size(PhysicalSize::new(side, side))?;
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

/// Opens the radial menu (grows the window, returns the layout) or closes it
/// (shrinks the window back). The webview calls it after its hover-intent
/// delay, and again after its exit animation.
#[tauri::command]
pub fn toggle_menu(
    app: AppHandle,
    window: WebviewWindow,
    open: bool,
) -> Result<Option<MenuLayout>, String> {
    super::allow(&window, &[TOGGLE])?;
    if !open {
        collapse(&window);
        return Ok(None);
    }
    let layout = expand(&window)?;
    watch_menu(&app, &window);
    Ok(Some(layout))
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
    let scale = Native::monitor_at(origin).map_or(1., |monitor| monitor.scale);
    let small = (SIZE * scale).round() as i32;
    let center = (origin.0 + small / 2, origin.1 + small / 2);
    let monitor = Native::monitor_at(center).ok_or("No monitor is available.")?;
    let side = (MENU_SIZE * scale).round() as i32;
    let (rect, full) = expanded_rect(center, monitor.work, side);
    *collapsed = Some(origin);
    *PLACED.lock().unwrap() = Some((rect.x, rect.y));
    window
        .set_position(PhysicalPosition::new(rect.x, rect.y))
        .and_then(|()| window.set_size(PhysicalSize::new(side as u32, side as u32)))
        .and_then(|()| window.set_position(PhysicalPosition::new(rect.x, rect.y)))
        .map_err(|_| "Could not open the menu.")?;
    let inside = (
        f64::from(center.0 - rect.x) / scale,
        f64::from(center.1 - rect.y) / scale,
    );
    let middle = MENU_SIZE / 2.;
    Ok(MenuLayout {
        center: [inside.0, inside.1],
        size: MENU_SIZE,
        full,
        facing: (middle - inside.1).atan2(middle - inside.0).to_degrees(),
    })
}

/// Shrinks the window back around the button. Does nothing when closed.
fn collapse(window: &WebviewWindow) {
    MENUS.fetch_add(1, Ordering::AcqRel);
    let origin = COLLAPSED.lock().unwrap().take();
    if let Some(origin) = origin {
        let _ = place(window, origin);
    }
}

/// Forgets an open menu without moving the window (the caller is about to
/// place it) and tells the webview, so its state resets.
fn forget_menu(app: &AppHandle) {
    MENUS.fetch_add(1, Ordering::AcqRel);
    if COLLAPSED.lock().unwrap().take().is_some() {
        let _ = app.emit_to(TOGGLE, "toggle-menu-close", ());
    }
}

/// Fallback for a missed `pointerleave`: when the pointer stays off the open
/// menu, ask the webview to close it, then collapse it here if the webview
/// never answers.
fn watch_menu(app: &AppHandle, window: &WebviewWindow) {
    let seq = MENUS.fetch_add(1, Ordering::AcqRel) + 1;
    let app = app.clone();
    let window = window.clone();
    tauri::async_runtime::spawn(async move {
        let mut away: Option<Instant> = None;
        loop {
            tokio::time::sleep(MENU_POLL).await;
            if MENUS.load(Ordering::Acquire) != seq {
                return;
            }
            let rect = window
                .outer_position()
                .ok()
                .zip(window.outer_size().ok())
                .map(|(at, size)| Rect::new(at.x, at.y, size.width as i32, size.height as i32));
            let on_menu = rect
                .zip(Native::cursor_position())
                .is_some_and(|(rect, (x, y))| rect.contains(x, y));
            if on_menu {
                away = None;
            } else if away.get_or_insert_with(Instant::now).elapsed() >= MENU_LEAVE {
                break;
            }
        }
        let _ = app.emit_to(TOGGLE, "toggle-menu-close", ());
        tokio::time::sleep(MENU_EXIT).await;
        if MENUS.load(Ordering::Acquire) == seq {
            collapse(&window);
        }
    });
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
        assert_eq!(clamp_onto((3900, 500), &monitors), Some((3840 - 96, 500)));
        // A monitor that was unplugged: moved onto the nearest one.
        assert_eq!(clamp_onto((-900, 1200), &monitors), Some((0, 1040 - 64)));
        assert_eq!(clamp_onto((10, 10), &[]), None);
    }

    #[test]
    fn the_menu_grows_around_the_button_and_stays_on_screen() {
        let work = Rect::new(0, 0, 1920, 1040);
        // Room on every side: centered, full ring.
        let (rect, full) = expanded_rect((960, 500), work, 200);
        assert_eq!((rect, full), (Rect::new(860, 400, 200, 200), true));
        // The default spot on the right edge: pulled left, so it fans out.
        let (rect, full) = expanded_rect((1920 - 8 - 32, 624), work, 200);
        assert_eq!((rect, full), (Rect::new(1720, 524, 200, 200), false));
        // A work area smaller than the menu pins it to the top left.
        let (rect, _) = expanded_rect((50, 50), Rect::new(0, 0, 100, 100), 200);
        assert_eq!((rect.x, rect.y), (0, 0));
    }

    #[test]
    fn the_menu_layout_reaches_the_webview_as_plain_numbers() {
        let layout = MenuLayout {
            center: [100., 100.],
            size: 200.,
            full: true,
            facing: 0.,
        };
        assert_eq!(
            serde_json::to_string(&layout).unwrap(),
            r#"{"center":[100.0,100.0],"size":200.0,"full":true,"facing":0.0}"#
        );
    }

    #[test]
    fn the_button_starts_on_the_primary_right_edge() {
        let monitors = [monitor(-1920, 1.), monitor(0, 1.)];
        assert_eq!(default_position(&monitors), Some((1920 - 64 - 8, 624)));
    }
}

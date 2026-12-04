//! Clickiee's windows ("surfaces") and how they appear and disappear.
//!
//! Every surface is created once at startup (hidden) and reused, so showing
//! one never cold-starts a webview. Showing follows a handshake so the old
//! content never flashes and the entrance can grow out of the pointer:
//!
//! 1. Rust emits the new content, then a `surface` event with `state: "enter"`.
//! 2. The webview renders, measures itself and calls `surface_ready(seq, w, h)`.
//! 3. Rust places the window beside the anchor, shows it, and returns the
//!    placement (including which corner faces the pointer).
//! 4. The webview plays its entrance from that corner.
//!
//! Hiding is the reverse: an `exit` event, the webview plays its exit and
//! calls `surface_exited`, then Rust hides the window. Timers cover webviews
//! that never answer, so a surface can never get stuck on screen.

use super::{
    state::{AppState, OverlayKind},
    status::{self, STATUS},
    toggle::{self, TOGGLE},
};
use crate::{
    interaction::{
        driver::{Command, Follow},
        placement::{origin, place},
        tracker,
    },
    platform::{Displays, Monitor, Native, OverlayStyle, Overlays, Point, Rect},
};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};

pub const PANEL: &str = "panel";
pub const PEEK: &str = "peek";
pub const CARD: &str = "card";
pub const OVERLAY: &str = "overlay";
pub const SETTINGS: &str = "settings";
const SNAP_PREFIX: &str = "snap-";

/// Fallback when a webview never reports its size.
const READY_TIMEOUT: Duration = Duration::from_millis(450);
/// Fallback when a webview never reports that its exit finished.
const EXIT_TIMEOUT: Duration = Duration::from_millis(380);
const NOTICE_TIME: Duration = Duration::from_secs(3);

#[derive(Clone, Copy)]
struct Pending {
    seq: u64,
    anchor: Option<Point>,
    focus: bool,
}

#[derive(Default)]
pub struct Surfaces {
    seq: AtomicU64,
    pending: Mutex<HashMap<String, Pending>>,
    hiding: Mutex<HashMap<String, u64>>,
    placed: Mutex<HashMap<String, (Rect, Option<Point>)>>,
    snap: Mutex<Vec<(String, Monitor)>>,
    follow_card: AtomicBool,
}

#[derive(Clone, Serialize)]
struct Signal {
    seq: u64,
    state: &'static str,
    work_size: Option<(f64, f64)>,
}

/// Where a surface ended up, returned to the webview for its entrance.
#[derive(Clone, Serialize)]
pub struct Placement {
    pub rect: Rect,
    pub origin: &'static str,
    pub scale: f64,
}

#[derive(Clone, Serialize)]
struct SnapSignal {
    state: &'static str,
    bounds: Rect,
    scale: f64,
}

fn gap(label: &str) -> f64 {
    if label == CARD { tracker::GAP } else { 12. }
}

fn default_size(label: &str) -> (f64, f64) {
    match label {
        PEEK => (300., 150.),
        CARD => (360., 220.),
        TOGGLE => (toggle::WIDTH, toggle::HEIGHT),
        STATUS => status::SIZE,
        _ => (420., 520.),
    }
}

fn bounded_size(label: &str, size: (f64, f64), monitor: Monitor) -> (f64, f64) {
    let width = size.0.clamp(120., if label == PANEL { 1200. } else { 900. });
    (width.min(f64::from(monitor.work.w) / monitor.scale),
     size.1.clamp(48., 900.).min(f64::from(monitor.work.h) / monitor.scale))
}

/// Creates (or returns) a surface window. All start hidden.
pub fn window(app: &AppHandle, label: &str) -> tauri::Result<WebviewWindow> {
    if let Some(window) = app.get_webview_window(label) {
        return Ok(window);
    }
    let query = match label.strip_prefix(SNAP_PREFIX) {
        Some(index) => format!("view=snap&monitor={index}"),
        None => format!("view={label}"),
    };
    let url = WebviewUrl::App(format!("index.html?{query}").into());
    let builder = WebviewWindowBuilder::new(app, label, url)
        .title("Clickiee")
        .visible(false);
    if label == SETTINGS {
        let window = builder
            .title("Clickiee Settings")
            .inner_size(620.0, 700.0)
            .min_inner_size(450.0, 460.0)
            .center()
            .build()?;
        let app = app.clone();
        window.on_window_event(move |event| {
            if matches!(event, tauri::WindowEvent::Destroyed)
                && let Some(panel) = app.get_webview_window(PANEL)
            {
                let _ = panel.set_always_on_top(true);
            }
        });
        return Ok(window);
    }
    let (w, h) = default_size(label);
    // WebView2 must deliver HTML drag events to the task rows and day headers.
    let builder = if label == PANEL { builder.disable_drag_drop_handler() } else { builder };
    let window = builder
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .resizable(false)
        .focused(label == PANEL)
        .inner_size(w, h)
        .build()?;
    if label != PANEL {
        let hwnd = window.hwnd()?.0 as isize;
        // Debug builds can opt out of capture exclusion so screenshot-based
        // UI tests can see the surfaces. Release builds always exclude them.
        let visible_to_capture =
            cfg!(debug_assertions) && std::env::var_os("CLICKIEE_SHOW_IN_CAPTURE").is_some();
        let style = OverlayStyle {
            no_activate: label != TOGGLE,
            exclude_from_capture: !visible_to_capture,
        };
        if let Err(error) = Native::style(hwnd, style) {
            eprintln!("{error}");
        }
    }
    if label == TOGGLE {
        toggle::watch_moves(app, &window);
    }
    if label == STATUS {
        window.set_ignore_cursor_events(true)?;
    }
    Ok(window)
}

/// Builds every surface up front so the first gesture is as fast as the rest.
pub fn prewarm(app: &AppHandle) {
    for label in [PANEL, PEEK, CARD, OVERLAY, STATUS] {
        if let Err(error) = window(app, label) {
            eprintln!("Could not prepare the {label} surface: {error}");
        }
    }
    for index in 0..Native::monitors().len() {
        let _ = window(app, &format!("{SNAP_PREFIX}{index}"));
    }
}

fn set_rect(window: &WebviewWindow, rect: Rect) -> tauri::Result<()> {
    // Moving first lets Windows apply the target monitor's DPI before sizing;
    // moving again undoes any DPI-change adjustment of the origin.
    window.set_position(PhysicalPosition::new(rect.x, rect.y))?;
    window.set_size(PhysicalSize::new(
        rect.w.max(1) as u32,
        rect.h.max(1) as u32,
    ))?;
    window.set_position(PhysicalPosition::new(rect.x, rect.y))
}

/// The model-ready notice may replace another notice or an empty overlay,
/// never a guide or calendar badges the user is looking at.
fn ready_notice_allowed(kind: OverlayKind) -> bool {
    matches!(kind, OverlayKind::None | OverlayKind::Notice)
}

fn monitor_for(anchor: Option<Point>) -> Option<Monitor> {
    anchor
        .or_else(Native::cursor_position)
        .and_then(Native::monitor_at)
}

impl Surfaces {
    fn next(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Asks `label` to render its latest content and appear beside `anchor`
    /// (centered on the pointer's monitor when there is no anchor).
    pub fn present(&self, app: &AppHandle, label: &str, anchor: Option<Point>, focus: bool) {
        let seq = self.next();
        self.hiding.lock().unwrap().remove(label);
        self.pending
            .lock()
            .unwrap()
            .insert(label.to_owned(), Pending { seq, anchor, focus });
        if let Err(error) = window(app, label) {
            eprintln!("Could not open the {label} surface: {error}");
            return;
        }
        let _ = app.emit_to(
            label,
            "surface",
            Signal {
                seq,
                state: "enter",
                work_size: monitor_for(anchor).map(|m| (f64::from(m.work.w) / m.scale, f64::from(m.work.h) / m.scale)),
            },
        );
        let app = app.clone();
        let label = label.to_owned();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(READY_TIMEOUT).await;
            let size = default_size(&label);
            let _ = app
                .state::<AppState>()
                .surfaces
                .ready(&app, &label, seq, size);
        });
    }

    /// Completes the handshake for `label`: place, show, and start following
    /// if it is the card.
    pub fn ready(
        &self,
        app: &AppHandle,
        label: &str,
        seq: u64,
        size: (f64, f64),
    ) -> Result<Placement, String> {
        let pending = {
            let mut pending = self.pending.lock().unwrap();
            match pending.get(label) {
                Some(entry) if entry.seq == seq => pending.remove(label).unwrap(),
                _ => return Err("This surface update is out of date.".into()),
            }
        };
        let monitor = monitor_for(pending.anchor).ok_or("No monitor is available.")?;
        let size = bounded_size(label, size, monitor);
        let rect = match pending.anchor {
            Some(anchor) if label != PANEL || size.0 <= 440. => {
                place(monitor.work, anchor, size, monitor.scale, gap(label))
            }
            _ => {
                let w = (size.0 * monitor.scale).round() as i32;
                let h = (size.1 * monitor.scale).round() as i32;
                Rect::new(
                    monitor.work.x + (monitor.work.w - w) / 2,
                    monitor.work.y + (monitor.work.h - h) / 3,
                    w,
                    h,
                )
            }
        };
        let window = window(app, label).map_err(|_| "The surface is unavailable.")?;
        let shown = set_rect(&window, rect)
            .and_then(|()| {
                if label == PANEL {
                    window.set_always_on_top(app.get_webview_window(SETTINGS).is_none())?;
                }
                window.show()
            })
            .and_then(|()| {
                if pending.focus {
                    window.set_focus()
                } else {
                    Ok(())
                }
            });
        shown.map_err(|_| "Could not show the surface.")?;
        self.placed
            .lock()
            .unwrap()
            .insert(label.to_owned(), (rect, pending.anchor));
        if label == CARD && self.follow_card.load(Ordering::Acquire) {
            self.start_following(app, &window, rect, size);
        }
        Ok(Placement {
            rect,
            origin: pending
                .anchor
                .map_or("top left", |anchor| origin(rect, anchor)),
            scale: monitor.scale,
        })
    }

    fn start_following(
        &self,
        app: &AppHandle,
        window: &WebviewWindow,
        rect: Rect,
        size: (f64, f64),
    ) {
        if let (Ok(hwnd), Some(driver)) = (window.hwnd(), app.state::<AppState>().driver.get()) {
            driver.send(Command::Follow(Some(Follow {
                window: hwnd.0 as isize,
                start: rect,
                size,
            })));
        }
    }

    /// Turns card following on or off. When on, it starts as soon as the
    /// card has been placed.
    pub fn follow(&self, app: &AppHandle, on: bool) {
        self.follow_card.store(on, Ordering::Release);
        if let Some(driver) = app.state::<AppState>().driver.get() {
            if !on {
                driver.send(Command::Follow(None));
                return;
            }
            let placed = self.placed.lock().unwrap().get(CARD).copied();
            if let (Some((rect, _)), Some(window)) = (placed, app.get_webview_window(CARD)) {
                let scale = monitor_for(Some(rect.center())).map_or(1., |m| m.scale);
                let size = (f64::from(rect.w) / scale, f64::from(rect.h) / scale);
                self.start_following(app, &window, rect, size);
            }
        }
    }

    /// The webview's content changed size (DIP).
    pub fn resize(&self, app: &AppHandle, label: &str, size: (f64, f64)) -> Result<(), String> {
        let Some((rect, anchor)) = self.placed.lock().unwrap().get(label).copied() else {
            return Ok(());
        };
        let monitor = monitor_for(anchor.or(Some(rect.center()))).ok_or("No monitor.")?;
        let size = bounded_size(label, size, monitor);
        if label == CARD
            && self.follow_card.load(Ordering::Acquire)
            && let Some(driver) = app.state::<AppState>().driver.get()
        {
            driver.send(Command::ResizeCard(size));
        }
        let next = match anchor {
            Some(anchor) if label != PANEL => {
                place(monitor.work, anchor, size, monitor.scale, gap(label))
            }
            _ => {
                let w = (size.0 * monitor.scale).round() as i32;
                let h = (size.1 * monitor.scale).round() as i32;
                // Keep x, unless growing (the wide calendar review) would run
                // off the right edge; then slide left onto the work area.
                Rect::new(
                    rect.x.min(monitor.work.right() - w).max(monitor.work.x),
                    rect.y.min(monitor.work.bottom() - h).max(monitor.work.y),
                    w,
                    h,
                )
            }
        };
        if let Some(window) = app.get_webview_window(label) {
            set_rect(&window, next).map_err(|_| "Could not resize the surface.")?;
        }
        self.placed
            .lock()
            .unwrap()
            .insert(label.to_owned(), (next, anchor));
        Ok(())
    }

    /// Where `label` currently sits, if shown.
    pub fn rect(&self, label: &str) -> Option<Rect> {
        self.placed
            .lock()
            .unwrap()
            .get(label)
            .map(|(rect, _)| *rect)
    }

    /// Plays the exit animation, then hides `label`.
    pub fn dismiss(&self, app: &AppHandle, label: &str) {
        self.pending.lock().unwrap().remove(label);
        self.placed.lock().unwrap().remove(label);
        let Some(window) = app.get_webview_window(label) else {
            return;
        };
        if !window.is_visible().unwrap_or(false) {
            return;
        }
        let seq = self.next();
        self.hiding.lock().unwrap().insert(label.to_owned(), seq);
        let _ = app.emit_to(label, "surface", Signal { seq, state: "exit", work_size: None });
        let app = app.clone();
        let label = label.to_owned();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(EXIT_TIMEOUT).await;
            app.state::<AppState>().surfaces.exited(&app, &label, seq);
        });
    }

    /// The exit animation for `label` finished (or timed out).
    pub fn exited(&self, app: &AppHandle, label: &str, seq: u64) {
        let mut hiding = self.hiding.lock().unwrap();
        if hiding.get(label) != Some(&seq) {
            return;
        }
        hiding.remove(label);
        drop(hiding);
        if let Some(window) = app.get_webview_window(label) {
            let _ = window.hide();
        }
    }

    // ── Snap Mode ───────────────────────────────────────────────────────

    /// Covers every monitor with its own selection overlay, so each one
    /// renders at its own DPI.
    pub fn enter_snap(&self, app: &AppHandle) {
        toggle::hide_for_snap(app);
        let monitors = Native::monitors();
        let mut active = Vec::new();
        for (index, monitor) in monitors.iter().enumerate() {
            let label = format!("{SNAP_PREFIX}{index}");
            let Ok(window) = window(app, &label) else {
                continue;
            };
            let _ = app.emit_to(
                label.as_str(),
                "snap",
                SnapSignal {
                    state: "enter",
                    bounds: monitor.bounds,
                    scale: monitor.scale,
                },
            );
            let _ = window.set_ignore_cursor_events(false);
            if set_rect(&window, monitor.bounds)
                .and_then(|()| window.show())
                .is_ok()
            {
                active.push((label, *monitor));
            }
        }
        // Hide overlays left over from a monitor that was disconnected.
        for window in app.webview_windows().into_values() {
            if window.label().starts_with(SNAP_PREFIX)
                && !active.iter().any(|(label, _)| label == window.label())
            {
                let _ = window.hide();
            }
        }
        *self.snap.lock().unwrap() = active;
    }

    pub fn snap_rect(&self, app: &AppHandle, rect: Rect) {
        for (label, _) in self.snap.lock().unwrap().iter() {
            let _ = app.emit_to(label.as_str(), "snap-rect", rect);
        }
    }

    pub fn exit_snap(&self, app: &AppHandle) {
        let active = std::mem::take(&mut *self.snap.lock().unwrap());
        for (label, monitor) in &active {
            let _ = app.emit_to(
                label.as_str(),
                "snap",
                SnapSignal {
                    state: "exit",
                    bounds: monitor.bounds,
                    scale: monitor.scale,
                },
            );
            // The selection is captured right after this, so the overlays
            // must be gone now rather than after a fade.
            if let Some(window) = app.get_webview_window(label) {
                let _ = window.set_ignore_cursor_events(true);
                let _ = window.hide();
            }
        }
        toggle::restore_after_snap(app);
    }

    // ── Overlay (guide steps, calendar badges, notices) ─────────────────

    /// Shows the overlay's current content, or hides it when empty.
    pub fn render_overlay(&self, app: &AppHandle) {
        let overlay = app.state::<AppState>().overlay.lock().unwrap().clone();
        let Some(bounds) = overlay.bounds.filter(|_| overlay.kind != OverlayKind::None) else {
            if let Some(window) = app.get_webview_window(OVERLAY) {
                let _ = window.hide();
            }
            return;
        };
        let Ok(window) = window(app, OVERLAY) else {
            return;
        };
        let _ = app.emit_to(OVERLAY, "overlay", &overlay);
        let _ = window
            .set_ignore_cursor_events(true)
            .and_then(|()| set_rect(&window, bounds))
            .and_then(|()| window.show());
    }

    /// Shows a short notice on the pointer's monitor for a few seconds.
    pub fn notice(&self, app: &AppHandle, message: &str) {
        self.show_notice(app, message, None);
    }

    /// Says beside the pointer that the local model is ready. Skipped while
    /// the overlay shows a guide or calendar badges, so it never replaces them.
    pub fn ready_notice(&self, app: &AppHandle) {
        let kind = app.state::<AppState>().overlay.lock().unwrap().kind;
        if !ready_notice_allowed(kind) {
            return;
        }
        let Some(cursor) = Native::cursor_position() else {
            return;
        };
        self.show_notice(app, "Clickiee is ready", Some(cursor));
    }

    /// Shows `message` for a few seconds: beside `cursor` when given,
    /// otherwise at the top of the pointer's monitor.
    fn show_notice(&self, app: &AppHandle, message: &str, cursor: Option<Point>) {
        let state = app.state::<AppState>();
        let Some(monitor) = monitor_for(cursor) else {
            return;
        };
        let seq = self.next();
        *state.overlay.lock().unwrap() = super::state::Overlay {
            session: seq,
            kind: OverlayKind::Notice,
            bounds: Some(monitor.work),
            cursor,
            message: message.to_owned(),
            ..Default::default()
        };
        self.render_overlay(app);
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(NOTICE_TIME).await;
            let state = app.state::<AppState>();
            let mut overlay = state.overlay.lock().unwrap();
            if overlay.kind == OverlayKind::Notice && overlay.session == seq {
                *overlay = Default::default();
                drop(overlay);
                state.surfaces.render_overlay(&app);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::state::ModelStatus;

    #[test]
    fn a_wide_review_fits_the_scaled_work_area() {
        let work = Rect::new(-1920, 0, 1920, 1040);
        let mut monitor = Monitor { bounds: work, work, scale: 1. };
        assert_eq!(bounded_size(PANEL, (1120., 830.), monitor), (1120., 830.));
        monitor.scale = 2.;
        assert_eq!(bounded_size(PANEL, (1120., 830.), monitor), (960., 520.));
    }

    #[test]
    fn the_ready_notice_never_replaces_a_guide_or_badges() {
        assert!(ready_notice_allowed(OverlayKind::None));
        assert!(ready_notice_allowed(OverlayKind::Notice));
        assert!(!ready_notice_allowed(OverlayKind::Guide));
        assert!(!ready_notice_allowed(OverlayKind::Badges));
    }

    #[test]
    fn model_status_reaches_the_webview_in_lowercase() {
        let names: Vec<String> = [ModelStatus::Idle, ModelStatus::Loading, ModelStatus::Ready]
            .iter()
            .map(|status| serde_json::to_string(status).unwrap())
            .collect();
        assert_eq!(names, [r#""idle""#, r#""loading""#, r#""ready""#]);
    }
}

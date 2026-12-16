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
        placement::{beside, origin, place},
        tracker,
    },
    platform::{Displays, Monitor, Native, OverlayStyle, Overlays, Point, Rect},
    walkthrough::{CoachPayload, WalkFrame},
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
/// The walkthrough's instruction card.
pub const COACH: &str = "coach";
/// One click-through highlight overlay per monitor: `walk-0`, `walk-1`, ...
pub const WALK_PREFIX: &str = "walk-";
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
    /// Keep the surface off this rectangle (the walkthrough target).
    avoid: Option<Rect>,
}

#[derive(Default)]
pub struct Surfaces {
    seq: AtomicU64,
    pending: Mutex<HashMap<String, Pending>>,
    hiding: Mutex<HashMap<String, u64>>,
    placed: Mutex<HashMap<String, (Rect, Option<Point>)>>,
    snap: Mutex<Vec<(String, Monitor)>>,
    walk: Mutex<Vec<(String, Monitor)>>,
    walk_last: Mutex<HashMap<String, WalkFrame>>,
    coach_last: Mutex<Option<CoachPayload>>,
    coach_avoid: Mutex<Option<Rect>>,
    /// The chat box an offer to improve a prompt sits beside, never over.
    peek_avoid: Mutex<Option<Rect>>,
    /// The card's size in DIP as its webview last reported it.
    coach_size: Mutex<Option<(f64, f64)>>,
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
        COACH => (320., 150.),
        _ => (420., 520.),
    }
}

/// How a surface's native window is styled. The walkthrough surfaces never
/// take focus from the app being guided and never appear in screen captures
/// (unless a debug build opts out so UI tests can see them).
fn surface_style(label: &str, visible_to_capture: bool) -> OverlayStyle {
    OverlayStyle {
        no_activate: label != TOGGLE,
        exclude_from_capture: !visible_to_capture,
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
    let query = match (label.strip_prefix(SNAP_PREFIX), label.strip_prefix(WALK_PREFIX)) {
        (Some(index), _) => format!("view=snap&monitor={index}"),
        (_, Some(index)) => format!("view=walk&monitor={index}"),
        _ => format!("view={label}"),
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
        if let Err(error) = Native::style(hwnd, surface_style(label, visible_to_capture)) {
            eprintln!("{error}");
        }
    }
    if label == TOGGLE {
        toggle::watch_moves(app, &window);
    }
    if label == STATUS || label.starts_with(WALK_PREFIX) {
        window.set_ignore_cursor_events(true)?;
    }
    Ok(window)
}

/// Builds every surface up front so the first gesture is as fast as the rest.
pub fn prewarm(app: &AppHandle) {
    for label in [PANEL, PEEK, CARD, OVERLAY, STATUS, COACH] {
        if let Err(error) = window(app, label) {
            eprintln!("Could not prepare the {label} surface: {error}");
        }
    }
    for index in 0..Native::monitors().len() {
        let _ = window(app, &format!("{SNAP_PREFIX}{index}"));
        let _ = window(app, &format!("{WALK_PREFIX}{index}"));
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
/// never calendar badges the user is looking at.
fn ready_notice_allowed(kind: OverlayKind) -> bool {
    matches!(kind, OverlayKind::None | OverlayKind::Notice)
}

/// The monitor `point` is on, or the nearest one.
fn monitor_containing(monitors: &[Monitor], (x, y): Point) -> Option<Monitor> {
    monitors
        .iter()
        .copied()
        .find(|monitor| monitor.bounds.contains(x, y))
        .or_else(|| monitors.iter().copied().min_by_key(|monitor| monitor.bounds.distance_to((x, y))))
}

/// Where the coach card goes beside `avoid`: on the monitor the target is on,
/// at its own scale, from the card's size in DIP (never from pixels, which
/// would change every time the card crossed to a monitor with another scale).
fn coach_rect(monitors: &[Monitor], avoid: Rect, size: (f64, f64)) -> Option<Rect> {
    let monitor = monitor_containing(monitors, avoid.center())?;
    let size = bounded_size(COACH, size, monitor);
    Some(beside(monitor.work, avoid, size, monitor.scale, gap(COACH)))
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
        self.present_beside(app, label, anchor, focus, None);
    }

    /// Shows the peek at `anchor`, or beside `avoid` (the chat box a prompt is
    /// typed in) without covering it.
    pub fn present_peek(&self, app: &AppHandle, anchor: Option<Point>, avoid: Option<Rect>) {
        *self.peek_avoid.lock().unwrap() = avoid;
        self.present_beside(app, PEEK, anchor, false, avoid);
    }

    fn present_beside(
        &self,
        app: &AppHandle,
        label: &str,
        anchor: Option<Point>,
        focus: bool,
        avoid: Option<Rect>,
    ) {
        let seq = self.next();
        self.hiding.lock().unwrap().remove(label);
        self.pending
            .lock()
            .unwrap()
            .insert(label.to_owned(), Pending { seq, anchor, focus, avoid });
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
        // The coach may have been told where the target is since it was presented.
        let avoid = pending
            .avoid
            .or_else(|| if label == COACH { *self.coach_avoid.lock().unwrap() } else { None });
        if label == COACH {
            *self.coach_size.lock().unwrap() = Some(size);
        }
        // A surface beside a target goes on the monitor the target is on.
        let on = avoid.map(|rect| rect.center());
        let monitor = monitor_for(on.or(pending.anchor)).ok_or("No monitor is available.")?;
        let dip = size;
        let size = bounded_size(label, size, monitor);
        let rect = match pending.anchor {
            _ if avoid.is_some() => coach_rect(&Native::monitors(), avoid.unwrap_or_default(), dip)
                .unwrap_or_else(|| beside(monitor.work, avoid.unwrap_or_default(), size, monitor.scale, gap(label))),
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
        let avoid = match label {
            COACH => *self.coach_avoid.lock().unwrap(),
            PEEK => *self.peek_avoid.lock().unwrap(),
            _ => None,
        };
        if label == COACH {
            *self.coach_size.lock().unwrap() = Some(size);
        }
        let monitor = monitor_for(avoid.map(|rect| rect.center()).or(anchor).or(Some(rect.center()))).ok_or("No monitor.")?;
        let dip = size;
        let size = bounded_size(label, size, monitor);
        if label == CARD
            && self.follow_card.load(Ordering::Acquire)
            && let Some(driver) = app.state::<AppState>().driver.get()
        {
            driver.send(Command::ResizeCard(size));
        }
        let next = match anchor {
            _ if avoid.is_some() => coach_rect(&Native::monitors(), avoid.unwrap_or_default(), dip)
                .unwrap_or_else(|| beside(monitor.work, avoid.unwrap_or_default(), size, monitor.scale, gap(label))),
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

    // ── Walkthrough ─────────────────────────────────────────────────────

    /// Makes sure there is one `walk-N` overlay per monitor, covering exactly
    /// that monitor, and hides overlays left over from a removed one. Overlays
    /// stay hidden until a frame says they have something to draw.
    pub fn sync_walk(&self, app: &AppHandle) {
        let mut active = Vec::new();
        for (index, monitor) in Native::monitors().iter().enumerate() {
            let label = format!("{WALK_PREFIX}{index}");
            let Ok(window) = window(app, &label) else {
                continue;
            };
            if set_rect(&window, monitor.bounds).is_ok() {
                active.push((label, *monitor));
            }
        }
        for window in app.webview_windows().into_values() {
            if window.label().starts_with(WALK_PREFIX)
                && !active.iter().any(|(label, _)| label == window.label())
            {
                self.walk_last.lock().unwrap().remove(window.label());
                let _ = window.hide();
            }
        }
        *self.walk.lock().unwrap() = active;
    }

    /// Sends each overlay its frame and shows the ones that draw something.
    /// An overlay is never hidden here (hiding and showing a WebView2 window
    /// flashes its old content); a frame with `visible: false` clears it.
    pub fn walk_frames(&self, app: &AppHandle, frames: Vec<(String, WalkFrame)>) {
        for (label, frame) in frames {
            self.walk_last.lock().unwrap().insert(label.clone(), frame);
            let _ = app.emit_to(label.as_str(), "walk", frame);
            if frame.visible
                && let Some(window) = app.get_webview_window(&label)
            {
                let _ = window.show();
            }
        }
    }

    /// The latest frame sent to `label`, for an overlay that just loaded.
    pub fn walk_frame(&self, label: &str) -> Option<WalkFrame> {
        self.walk_last.lock().unwrap().get(label).copied()
    }

    /// Hides every walkthrough overlay and forgets their frames.
    pub fn hide_walk(&self, app: &AppHandle) {
        self.walk_last.lock().unwrap().clear();
        for window in app.webview_windows().into_values() {
            if window.label().starts_with(WALK_PREFIX) {
                let _ = window.hide();
            }
        }
    }

    /// Shows the coach card beside `avoid` (the highlighted target). Without a
    /// target (analyzing, paused, an error) it stays where it was.
    pub fn present_coach(&self, app: &AppHandle, avoid: Option<Rect>) {
        let avoid = {
            let mut stored = self.coach_avoid.lock().unwrap();
            if avoid.is_some() {
                *stored = avoid;
            }
            *stored
        };
        let anchor = avoid.map(|rect| rect.center()).or_else(|| self.rect(COACH).map(|rect| rect.center()));
        self.present_beside(app, COACH, anchor, false, avoid);
    }

    /// Moves the already shown coach card beside a new target position.
    pub fn place_coach(&self, app: &AppHandle, avoid: Rect) {
        *self.coach_avoid.lock().unwrap() = Some(avoid);
        if !self.placed.lock().unwrap().contains_key(COACH) {
            return;
        }
        let size = self.coach_size.lock().unwrap().unwrap_or_else(|| default_size(COACH));
        let _ = self.resize(app, COACH, size);
    }

    /// Updates what the coach card shows.
    pub fn set_coach(&self, app: &AppHandle, payload: CoachPayload) {
        *self.coach_last.lock().unwrap() = Some(payload.clone());
        let _ = app.emit_to(COACH, "coach", payload);
    }

    /// What the coach card shows now, for a card that just loaded.
    pub fn coach(&self) -> Option<CoachPayload> {
        self.coach_last.lock().unwrap().clone()
    }

    /// Forgets the coach content and placement and plays its exit.
    pub fn dismiss_coach(&self, app: &AppHandle) {
        *self.coach_last.lock().unwrap() = None;
        *self.coach_avoid.lock().unwrap() = None;
        self.dismiss(app, COACH);
    }

    // ── Overlay (calendar badges, notices) ─────────────────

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
    /// the overlay shows calendar badges, so it never replaces them.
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

    fn two_scales() -> [Monitor; 2] {
        let left = Rect::new(-1920, 0, 1920, 1080);
        let right = Rect::new(0, 0, 2880, 1620);
        [
            Monitor { bounds: left, work: Rect::new(-1920, 0, 1920, 1040), scale: 1. },
            Monitor { bounds: right, work: Rect::new(0, 0, 2880, 1560), scale: 1.5 },
        ]
    }

    #[test]
    fn the_card_keeps_its_size_across_scales() {
        let monitors = two_scales();
        let (on_left, on_right) = (Rect::new(-1500, 300, 100, 30), Rect::new(600, 300, 150, 45));
        let size = (320., 150.);
        let first = (coach_rect(&monitors, on_left, size).unwrap(), coach_rect(&monitors, on_right, size).unwrap());
        assert_eq!((first.0.w, first.0.h), (320, 150));
        assert_eq!((first.1.w, first.1.h), (480, 225));
        for _ in 0..100 {
            assert_eq!(coach_rect(&monitors, on_left, size), Some(first.0));
            assert_eq!(coach_rect(&monitors, on_right, size), Some(first.1));
        }
    }

    #[test]
    fn the_card_follows_the_target_to_its_monitor() {
        let monitors = two_scales();
        let size = (320., 150.);
        let left = coach_rect(&monitors, Rect::new(-300, 500, 100, 30), size).unwrap();
        let right = coach_rect(&monitors, Rect::new(100, 500, 150, 45), size).unwrap();
        assert!(monitors[0].work.intersection(left).is_some_and(|part| part == left));
        assert!(monitors[1].work.intersection(right).is_some_and(|part| part == right));
        // A target past every monitor still gets a card on the nearest one.
        let off = coach_rect(&monitors, Rect::new(5000, 100, 100, 30), size).unwrap();
        assert!(monitors[1].work.intersection(off).is_some_and(|part| part == off));
        assert_eq!(coach_rect(&[], Rect::new(0, 0, 10, 10), size), None);
    }

    #[test]
    fn a_wide_review_fits_the_scaled_work_area() {
        let work = Rect::new(-1920, 0, 1920, 1040);
        let mut monitor = Monitor { bounds: work, work, scale: 1. };
        assert_eq!(bounded_size(PANEL, (1120., 830.), monitor), (1120., 830.));
        monitor.scale = 2.;
        assert_eq!(bounded_size(PANEL, (1120., 830.), monitor), (960., 520.));
    }

    #[test]
    fn the_ready_notice_never_replaces_badges() {
        assert!(ready_notice_allowed(OverlayKind::None));
        assert!(ready_notice_allowed(OverlayKind::Notice));
        assert!(!ready_notice_allowed(OverlayKind::Badges));
    }

    #[test]
    fn walkthrough_surfaces_never_take_focus_or_appear_in_captures() {
        for label in [COACH, "walk-0", "walk-3"] {
            let style = surface_style(label, false);
            assert!(style.no_activate && style.exclude_from_capture, "{label}");
        }
        // A debug build can opt out of capture exclusion to see them in screenshots.
        assert!(!surface_style(COACH, true).exclude_from_capture);
        // Only the draggable toggle takes focus.
        assert!(!surface_style(TOGGLE, false).no_activate);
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

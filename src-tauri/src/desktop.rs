use crate::{
    ai, booking, calendar,
    capture::{self, Context, Image, Masked, Rect, Source},
    cursor::{self, Controller},
    cursor_uia::{self, Observation, Preview, Suggestion},
    mcp, privacy,
    settings::{self, Settings},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};
use tauri_plugin_deep_link::DeepLinkExt;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        Input::KeyboardAndMouse::VK_ESCAPE,
        WindowsAndMessaging::*,
    },
};

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Selection,
    Snip,
    Guide,
    Palette,
    Cursor,
}

impl Mode {
    fn from_args(args: &[String]) -> Option<Self> {
        args.iter().find_map(|arg| {
            if let Some(value) = arg.strip_prefix("--mode=") {
                match value {
                    "selection" => Some(Self::Selection),
                    "snip" => Some(Self::Snip),
                    "guide" => Some(Self::Guide),
                    "palette" => Some(Self::Palette),
                    _ => None,
                }
            } else {
                Self::from_uri(arg)
            }
        })
    }

    fn from_uri(raw: &str) -> Option<Self> {
        match raw.trim_end_matches('/') {
            "desktopai://capture-selection" => Some(Self::Selection),
            "desktopai://snip" => Some(Self::Snip),
            "desktopai://guide" => Some(Self::Guide),
            "desktopai://palette" => Some(Self::Palette),
            _ => None,
        }
    }
}

#[derive(Clone, Serialize)]
pub struct View {
    session: u64,
    mode: Mode,
    redactions: usize,
    selection: bool,
    ready: bool,
    message: String,
    time_zone: String,
    suggestion: Option<Suggestion>,
    activation: Option<Preview>,
}

#[derive(Clone, Default, Serialize)]
pub struct Overlay {
    session: u64,
    kind: &'static str,
    bounds: Option<Rect>,
    frame: Option<Rect>,
    step: Option<ai::Step>,
    cursor: Option<(i32, i32)>,
    index: usize,
    count: usize,
    badges: Vec<Badge>,
    message: String,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Badge {
    rect: Rect,
    label: String,
}

struct Capture {
    view: View,
    source: Option<Source>,
    config: Settings,
    context: Arc<Context>,
    fingerprint: Option<[u8; 32]>,
    pending_image: Option<Image>,
    image: Option<Arc<Masked>>,
    guide: Vec<ai::Step>,
    index: usize,
    overlay: Overlay,
    last_answer: String,
    agent: Option<(Uuid, mcp::Plan, Vec<settings::Server>)>,
    cancellation: Arc<AtomicBool>,
    running: bool,
    cancel_on_mouse: bool,
    model_job: u64,
    pointer_generation: Option<u64>,
}

#[derive(Default)]
pub struct AppState {
    active: Mutex<Option<Capture>>,
    next: std::sync::atomic::AtomicU64,
    pub bookings: booking::Bookings,
    pub calendar_lock: tokio::sync::Mutex<()>,
    hotkeys: Mutex<Option<(Shortcut, Shortcut)>>,
    capture_lock: Mutex<()>,
    cursor: Mutex<Option<Controller>>,
}

impl AppState {
    pub fn check(&self, session: u64) -> Result<(), String> {
        self.active
            .lock()
            .unwrap()
            .as_ref()
            .filter(|state| state.view.session == session)
            .map(|_| ())
            .ok_or_else(|| "This capture has expired.".into())
    }
}

pub fn allow(window: &WebviewWindow, labels: &[&str]) -> Result<(), String> {
    labels
        .contains(&window.label())
        .then_some(())
        .ok_or_else(|| "This window cannot perform that action.".into())
}

fn window(app: &AppHandle, label: &str) -> tauri::Result<WebviewWindow> {
    if let Some(window) = app.get_webview_window(label) {
        return Ok(window);
    }
    let url = WebviewUrl::App(format!("index.html?view={label}").into());
    let builder = WebviewWindowBuilder::new(app, label, url)
        .title("Clickiee")
        .visible(false);
    match label {
        "settings" => {
            let window = builder
                .title("Clickiee Settings")
                .inner_size(620.0, 670.0)
                .min_inner_size(450.0, 460.0)
                .center()
                .build()?;
            let app = app.clone();
            window.on_window_event(move |event| {
                if matches!(event, tauri::WindowEvent::Destroyed)
                    && let Some(popover) = app.get_webview_window("popover")
                {
                    let _ = popover.set_always_on_top(true);
                }
            });
            Ok(window)
        }
        "overlay" => builder
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .skip_taskbar(true)
            .focused(false)
            .always_on_top(true)
            .resizable(false)
            .build(),
        _ => builder
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .skip_taskbar(true)
            .always_on_top(true)
            .resizable(false)
            .inner_size(420.0, 520.0)
            .build(),
    }
}

fn show_popover(app: &AppHandle, source: Option<&Source>) -> tauri::Result<()> {
    let window = window(app, "popover")?;
    window.set_always_on_top(app.get_webview_window("settings").is_none())?;
    if let Some(source) = source {
        let placement = cursor::place(
            source.work,
            source.cursor,
            (420., 520.),
            cursor::monitor_scale(app, source.cursor),
        );
        window.set_position(PhysicalPosition::new(placement.x, placement.y))?;
        window.set_size(PhysicalSize::new(placement.w as u32, placement.h as u32))?;
        window.set_position(PhysicalPosition::new(placement.x, placement.y))?;
    } else {
        window.center()?;
    }
    window.show()?;
    window.set_focus()
}

fn show_overlay(app: &AppHandle, overlay: &Overlay) -> tauri::Result<()> {
    let handle = app.clone();
    let overlay = overlay.clone();
    app.run_on_main_thread(move || {
        let state = handle.state::<AppState>();
        let current = state.active.try_lock().ok().and_then(|active| {
            active
                .as_ref()
                .filter(|capture| {
                    capture.overlay.session == overlay.session
                        && capture.overlay.kind == overlay.kind
                })
                .map(|capture| capture.overlay.clone())
        });
        if let Some(current) = current {
            let _ = render_overlay(&handle, &current);
        }
    })
}

fn render_overlay(app: &AppHandle, overlay: &Overlay) -> tauri::Result<()> {
    let Some(bounds) = overlay.bounds else {
        return hide(app, "overlay");
    };
    let window = window(app, "overlay")?;
    window.set_ignore_cursor_events(overlay.kind != "snip")?;
    window.set_position(PhysicalPosition::new(bounds.x, bounds.y))?;
    window.set_size(PhysicalSize::new(
        bounds.w.max(1) as u32,
        bounds.h.max(1) as u32,
    ))?;
    window.show()?;
    window.emit("overlay", overlay)?;
    if overlay.kind == "snip" {
        window.set_focus()?;
    }
    Ok(())
}

fn hide(app: &AppHandle, label: &str) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window(label) {
        window.hide()?;
    }
    Ok(())
}

fn present(app: &AppHandle, session: u64) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Err(error) = render_capture(&handle, session) {
            eprintln!("Could not show Clickiee: {error}");
        }
    });
}

fn render_capture(app: &AppHandle, session: u64) -> tauri::Result<()> {
    let state = app.state::<AppState>();
    let presentation = state
        .active
        .lock()
        .unwrap()
        .as_ref()
        .filter(|captured| captured.view.session == session)
        .map(|capture| (capture.source.clone(), capture.view.clone()));
    if let Some((source, view)) = presentation {
        show_popover(app, source.as_ref())?;
        app.emit_to("popover", "capture", view)?;
    }
    Ok(())
}

fn report(app: &AppHandle, session: u64, error: String) {
    let state = app.state::<AppState>();
    let mut active = state.active.lock().unwrap();
    let Some(captured) = active
        .as_mut()
        .filter(|captured| captured.view.session == session)
    else {
        return;
    };
    if error.starts_with("Capture paused") {
        captured.overlay = Overlay {
            session,
            kind: "notice",
            bounds: captured.source.as_ref().map(|source| source.work),
            message: error.clone(),
            ..Default::default()
        };
        let _ = show_overlay(app, &captured.overlay);
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let state = app.state::<AppState>();
            let mut lock = state.active.lock().unwrap();
            if let Some(capture) = lock
                .as_mut()
                .filter(|c| c.view.session == session && c.overlay.kind == "notice")
            {
                if capture.view.ready {
                    capture.overlay = Overlay::default();
                } else {
                    *lock = None;
                }
                drop(lock);
                let _ = hide(&app, "overlay");
            }
        });
    } else {
        captured.view.message = error;
        drop(active);
        present(app, session);
    }
}

fn trigger(app: &AppHandle, mode: Mode) {
    let source = Source::foreground();
    let config = settings::load(app).unwrap_or_default();
    let state = app.state::<AppState>();
    let session = state.next.fetch_add(1, Ordering::Relaxed) + 1;
    {
        let mut lock = state.active.lock().unwrap();
        if let Some(prior) = lock.as_ref() {
            if prior.running {
                return;
            }
            prior.cancellation.store(true, Ordering::Release);
        }
        *lock = Some(Capture {
            view: View {
                session,
                mode,
                ready: false,
                selection: false,
                redactions: 0,
                message: String::new(),
                time_zone: config.time_zone.clone(),
                suggestion: None,
                activation: None,
            },
            source: source.as_ref().ok().cloned(),
            context: Arc::new(Context::default()),
            config: config.clone(),
            fingerprint: None,
            pending_image: None,
            image: None,
            guide: vec![],
            index: 0,
            overlay: Overlay::default(),
            last_answer: String::new(),
            agent: None,
            cancellation: Arc::new(AtomicBool::new(false)),
            running: false,
            cancel_on_mouse: false,
            model_job: 0,
            pointer_generation: None,
        });
    }
    sync_cursor_pause(app);
    let _ = hide(app, "overlay");
    let _ = hide(app, "popover");
    let source = match source {
        Ok(source) => Some(source),
        Err(_) if mode == Mode::Palette => None,
        Err(error) => {
            report(app, session, error);
            return;
        }
    };
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let _serial = state.capture_lock.lock().unwrap();
        if state.check(session).is_err() {
            return;
        }
        let data: Result<_, String> = (|| {
            let Some(source) = source.as_ref() else {
                return Ok((Context::default(), None, None, None));
            };
            match mode {
                Mode::Selection => {
                    let (context, hash) = capture::selection(source, &config.blocklist)?;
                    Ok((context, Some(hash), None, None))
                }
                Mode::Snip => {
                    let image = capture::snapshot(source, &config.blocklist)?;
                    Ok((capture::describe(source), None, Some(image), None))
                }
                Mode::Guide => {
                    let image = capture::snapshot(source, &config.blocklist)?.mask(true)?;
                    let mut context = capture::describe(source);
                    context.text.clone_from(&image.text);
                    context.redactions += image.redactions;
                    Ok((context, None, None, Some(Arc::new(image))))
                }
                Mode::Palette => {
                    if source.guard(&config.blocklist).is_err() {
                        return Ok((Context::default(), None, None, None));
                    }
                    Ok((capture::describe(source), None, None, None))
                }
                Mode::Cursor => unreachable!("cursor opens from a UI Automation observation"),
            }
        })();
        let (context, hash, pending, image) = match data {
            Ok(data) => data,
            Err(error) => {
                report(&app, session, error);
                return;
            }
        };
        {
            let mut lock = state.active.lock().unwrap();
            let Some(captured) = lock.as_mut().filter(|c| c.view.session == session) else {
                return;
            };
            captured.view.selection = hash.is_some();
            captured.view.redactions = context.redactions;
            captured.view.ready = true;
            captured.context = Arc::new(context);
            captured.fingerprint = hash;
            captured.image = image;
            captured.pending_image = pending;
            if mode == Mode::Snip {
                captured.overlay = Overlay {
                    session,
                    kind: "snip",
                    bounds: Some(capture::desktop_bounds()),
                    frame: captured.pending_image.as_ref().map(|image| image.rect),
                    ..Default::default()
                };
                let _ = show_overlay(&app, &captured.overlay);
                return;
            }
        }
        present(&app, session);
    });
}

#[tauri::command]
fn current_capture(app: AppHandle, window: WebviewWindow) -> Result<Option<View>, String> {
    allow(&window, &["popover"])?;
    Ok(app
        .state::<AppState>()
        .active
        .lock()
        .unwrap()
        .as_ref()
        .map(|c| c.view.clone()))
}

#[tauri::command]
fn current_overlay(app: AppHandle, window: WebviewWindow) -> Result<Overlay, String> {
    allow(&window, &["overlay"])?;
    Ok(app
        .state::<AppState>()
        .active
        .lock()
        .unwrap()
        .as_ref()
        .map(|c| c.overlay.clone())
        .unwrap_or_default())
}

#[tauri::command]
async fn finish_snip(
    app: AppHandle,
    window: WebviewWindow,
    session: u64,
    rect: Rect,
) -> Result<(), String> {
    allow(&window, &["overlay"])?;
    let state = app.state::<AppState>();
    let image = {
        let mut lock = state.active.lock().unwrap();
        let captured = lock
            .as_mut()
            .filter(|c| c.view.session == session && c.overlay.kind == "snip")
            .ok_or("The region capture has expired.")?;
        captured.overlay = Overlay::default();
        captured
            .pending_image
            .take()
            .ok_or("The region image is unavailable.")?
    };
    hide(&app, "overlay").map_err(|_| "Could not hide the region overlay.")?;
    let masked = tauri::async_runtime::spawn_blocking(move || image.crop(rect)?.mask(false))
        .await
        .map_err(|_| "The region capture could not complete.")?;
    let image = match masked {
        Ok(image) => image,
        Err(error) => {
            report(&app, session, error);
            return Ok(());
        }
    };
    {
        let mut lock = state.active.lock().unwrap();
        let captured = lock
            .as_mut()
            .filter(|c| c.view.session == session)
            .ok_or("The capture expired.")?;
        let context =
            Arc::get_mut(&mut captured.context).ok_or("The capture is already in use.")?;
        context.text = image.text.clone();
        context.redactions += image.redactions;
        captured.view.redactions = context.redactions;
        captured.image = Some(Arc::new(image));
    }
    present(&app, session);
    Ok(())
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Response {
    Calendar {
        drafts: Vec<calendar::Draft>,
        preferred_calendar: String,
        lines: Vec<capture::OcrLine>,
    },
    Answer {
        text: String,
        replace: bool,
    },
    Guide {
        steps: Vec<ai::Step>,
    },
    Agent {
        id: Uuid,
        plan: mcp::Plan,
    },
}

#[tauri::command]
async fn process(
    app: AppHandle,
    window: WebviewWindow,
    session: u64,
    request: String,
    intent: Option<ai::Intent>,
    request_id: Option<u64>,
) -> Result<Response, String> {
    allow(&window, &["popover"])?;
    let request = privacy::scrub(request.trim()).0;
    if request.len() > 8000 {
        return Err("Keep the request under 8 KB.".into());
    }
    let state = app.state::<AppState>();
    let (settings, context, image, source, can_replace, job) = {
        let mut lock = state.active.lock().unwrap();
        let capture = lock
            .as_mut()
            .filter(|c| c.view.session == session && c.view.ready)
            .ok_or("The capture has expired.")?;
        if capture.running {
            return Err("An approved action is running.".into());
        }
        capture.model_job += 1;
        capture.agent = None;
        capture.view.activation = None;
        capture.last_answer.clear();
        capture.guide.clear();
        capture.overlay = Overlay::default();
        (
            capture.config.clone(),
            Arc::clone(&capture.context),
            capture.image.clone(),
            capture.source.clone(),
            capture.fingerprint.is_some(),
            capture.model_job,
        )
    };
    hide(&app, "overlay").ok();
    let intent = match intent {
        Some(intent) => intent,
        None => ai::classify(&settings, &context, &request).await?,
    };
    let response = match intent {
        ai::Intent::Calendar => {
            let drafts = ai::drafts(&settings, &context, &request).await?;
            let (_, preferred_calendar) = ai::skill_context(&settings, &context, &request);
            Response::Calendar {
                drafts,
                preferred_calendar,
                lines: image.map(|image| image.lines.clone()).unwrap_or_default(),
            }
        }
        ai::Intent::Answer => {
            let prompt = if request.is_empty() {
                "Summarize or explain the selected content."
            } else {
                &request
            };
            let text = ai::answer(&settings, &context, prompt, |partial| {
                if state
                    .active
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|capture| {
                        capture.view.session == session && capture.model_job == job
                    })
                {
                    let _ = app.emit_to("popover", "answer-stream", (session, request_id, partial));
                }
            })
            .await?;
            Response::Answer {
                text,
                replace: can_replace,
            }
        }
        ai::Intent::Guide => {
            if request.is_empty() {
                return Err("Describe what you want to do in the original window.".into());
            }
            let image = match image.filter(|image| !image.png.is_empty()) {
                Some(image) => image,
                None => {
                    let source = source.ok_or("Open the guide from the app you want help with.")?;
                    let blocklist = settings.blocklist.clone();
                    window.hide().ok();
                    let masked = tauri::async_runtime::spawn_blocking(move || {
                        if !source.focused_again() {
                            return Err("Could not refocus the original app.".into());
                        }
                        capture::snapshot(&source, &blocklist)?.mask(true)
                    })
                    .await
                    .map_err(|_| "The guide capture did not complete.")?;
                    if state.check(session).is_ok() {
                        window.show().ok();
                        window.set_focus().ok();
                    }
                    Arc::new(masked?)
                }
            };
            let steps = ai::guide(&settings, &context, &image, &request).await?;
            Response::Guide { steps }
        }
        ai::Intent::Agent => {
            if request.is_empty() {
                return Err("Describe the task you want the agent to perform.".into());
            }
            if settings.servers.is_empty() {
                return Err("Add an MCP server in Settings first.".into());
            }
            let mut tools = Vec::new();
            for server in &settings.servers {
                state.check(session)?;
                let mut client = mcp::Session::start(server).await?;
                tools.extend(client.list(&server.name).await?);
            }
            tools.truncate(80);
            let result = ai::plan(&settings, &context, &request, &json!(tools)).await?;
            let mut plan: mcp::Plan = serde_json::from_value(result)
                .map_err(|_| "Ollama returned an invalid tool plan.")?;
            if plan.steps.is_empty() || plan.steps.len() > 6 {
                return Err("Ollama did not propose an actionable plan.".into());
            }
            for step in &mut plan.steps {
                if !step.arguments.is_object()
                    || !tools
                        .iter()
                        .any(|tool| tool.server == step.server && tool.tool == step.tool)
                {
                    return Err(
                        "The plan references an unregistered tool or malformed arguments.".into(),
                    );
                }
                step.arguments = mcp::scrub_value(std::mem::take(&mut step.arguments));
            }
            Response::Agent {
                id: Uuid::new_v4(),
                plan,
            }
        }
    };
    let mut lock = state.active.lock().unwrap();
    let capture = lock
        .as_mut()
        .filter(|c| c.view.session == session && c.model_job == job)
        .ok_or("This request was superseded.")?;
    match &response {
        Response::Answer { text, .. } => capture.last_answer.clone_from(text),
        Response::Agent { id, plan } => capture.agent = Some((*id, plan.clone(), settings.servers)),
        Response::Guide { steps } => {
            capture.guide.clone_from(steps);
            capture.index = 0;
            update_guide(&app, capture);
        }
        Response::Calendar { .. } => {}
    }
    Ok(response)
}

fn update_guide(app: &AppHandle, capture: &mut Capture) {
    capture.overlay = if let Some(step) = capture.guide.get(capture.index).cloned() {
        Overlay {
            session: capture.view.session,
            kind: "guide",
            bounds: Some(capture::desktop_bounds()),
            step: Some(step),
            cursor: capture.source.as_ref().map(|source| source.cursor),
            index: capture.index,
            count: capture.guide.len(),
            ..Default::default()
        }
    } else {
        Overlay::default()
    };
    let _ = show_overlay(app, &capture.overlay);
    let _ = app.emit_to(
        "popover",
        "guide-index",
        (capture.view.session, capture.index),
    );
}

#[tauri::command]
async fn guide_step(
    app: AppHandle,
    window: WebviewWindow,
    session: u64,
    delta: i32,
) -> Result<(), String> {
    allow(&window, &["popover"])?;
    let state = app.state::<AppState>();
    let mut lock = state.active.lock().unwrap();
    let captured = lock
        .as_mut()
        .filter(|c| c.view.session == session)
        .ok_or("The guide has expired.")?;
    captured.index = (captured.index as i32)
        .saturating_add(delta)
        .clamp(0, captured.guide.len() as i32) as usize;
    update_guide(&app, captured);
    Ok(())
}

#[tauri::command]
async fn calendar_badges(
    app: AppHandle,
    window: WebviewWindow,
    session: u64,
    badges: Vec<Badge>,
) -> Result<(), String> {
    allow(&window, &["popover"])?;
    let state = app.state::<AppState>();
    let mut lock = state.active.lock().unwrap();
    let captured = lock
        .as_mut()
        .filter(|c| c.view.session == session && c.view.mode == Mode::Snip)
        .ok_or("This capture cannot display calendar badges.")?;
    let image = captured.image.as_ref().ok_or("No region is available.")?;
    let badges: Vec<_> = badges
        .into_iter()
        .take(12)
        .filter(|b| {
            matches!(b.label.as_str(), "Free" | "Busy" | "Unknown")
                && image.rect.intersection(b.rect).is_some()
        })
        .collect();
    captured.overlay = if badges.is_empty() {
        Overlay::default()
    } else {
        Overlay {
            session,
            kind: "badges",
            bounds: Some(capture::desktop_bounds()),
            badges,
            ..Default::default()
        }
    };
    show_overlay(&app, &captured.overlay)
        .map_err(|_| "Could not display the calendar badges.".into())
}

fn cancel(app: &AppHandle, session: Option<u64>) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || cancel_capture(&handle, session));
}

fn cancel_capture(app: &AppHandle, session: Option<u64>) {
    let state = app.state::<AppState>();
    let mut lock = state.active.lock().unwrap();
    if let Some(capture) = lock
        .as_mut()
        .filter(|c| session.is_none_or(|id| id == c.view.session))
    {
        capture.cancellation.store(true, Ordering::Release);
        if capture.running {
            return;
        }
        *lock = None;
        drop(lock);
        for label in ["overlay", "popover"] {
            if let Some(window) = app.get_webview_window(label) {
                let _ = window.destroy();
            }
        }
        sync_cursor_pause(app);
    }
}

#[tauri::command]
fn dismiss(app: AppHandle, window: WebviewWindow, session: u64) -> Result<(), String> {
    allow(&window, &["popover", "overlay"])?;
    cancel(&app, Some(session));
    Ok(())
}

#[tauri::command]
async fn use_answer(
    app: AppHandle,
    window: WebviewWindow,
    session: u64,
    replace: bool,
) -> Result<(), String> {
    allow(&window, &["popover"])?;
    let (text, target) = {
        let state = app.state::<AppState>();
        let lock = state.active.lock().unwrap();
        let capture = lock
            .as_ref()
            .filter(|c| c.view.session == session && !c.last_answer.is_empty())
            .ok_or("The answer is no longer available.")?;
        let target = if replace {
            Some((
                capture
                    .source
                    .clone()
                    .ok_or("The original window is unavailable.")?,
                capture
                    .fingerprint
                    .ok_or("There is no selection to replace.")?,
                capture.config.blocklist.clone(),
                capture.pointer_generation,
            ))
        } else {
            None
        };
        (capture.last_answer.clone(), target)
    };
    if let Some((source, fingerprint, blocklist, pointer_generation)) = target {
        let clipboard_owner = window
            .hwnd()
            .map_err(|_| "The Clickiee window is unavailable.")?
            .0 as isize;
        window.hide().ok();
        let app_for_replace = app.clone();
        let result = tauri::async_runtime::spawn_blocking(move || {
            let state = app_for_replace.state::<AppState>();
            let _serial = state.capture_lock.lock().unwrap();
            state.check(session)?;
            capture::replace(&source, &text, clipboard_owner, || {
                if let Some(generation) = pointer_generation {
                    verify_cursor_selection(&app_for_replace, generation)?;
                } else if capture::selection(&source, &blocklist)?.1 != fingerprint {
                    return Err(
                        "The selection changed. Capture it again before replacing it.".into(),
                    );
                }
                state.check(session)
            })
        })
        .await
        .map_err(|_| "Could not replace the selection.")?;
        if result.is_err() && app.state::<AppState>().check(session).is_ok() {
            window.show().ok();
            window.set_focus().ok();
        }
        if result.is_ok() {
            cancel(&app, Some(session));
        }
        result
    } else {
        let hwnd = window
            .hwnd()
            .map_err(|_| "The Clickiee window is unavailable.")?;
        capture::copy(&text, hwnd.0)
    }
}

async fn wait_cancel(cancelled: &AtomicBool) {
    while !cancelled.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[derive(Serialize, Clone)]
struct AgentProgress {
    session: u64,
    index: usize,
    state: &'static str,
    message: String,
}

#[tauri::command]
async fn run_agent(
    app: AppHandle,
    window: WebviewWindow,
    session: u64,
    id: Uuid,
) -> Result<(), String> {
    allow(&window, &["popover"])?;
    let state = app.state::<AppState>();
    let (plan, servers, cancelled) = {
        let mut lock = state.active.lock().unwrap();
        let captured = lock
            .as_mut()
            .filter(|c| c.view.session == session && !c.running)
            .ok_or("The tool plan expired.")?;
        if captured
            .agent
            .as_ref()
            .is_none_or(|(current, _, _)| *current != id)
        {
            return Err("The tool plan expired.".into());
        }
        let (_, plan, servers) = captured.agent.take().unwrap();
        captured.running = true;
        captured.cancellation.store(false, Ordering::Release);
        (plan, servers, Arc::clone(&captured.cancellation))
    };
    let result = execute_plan(&app, session, plan, servers, &cancelled).await;
    if let Some(active) = state
        .active
        .lock()
        .unwrap()
        .as_mut()
        .filter(|c| c.view.session == session)
    {
        active.running = false;
        active.cancel_on_mouse = false;
    }
    result
}

async fn execute_plan(
    app: &AppHandle,
    session: u64,
    plan: mcp::Plan,
    servers: Vec<settings::Server>,
    cancelled: &AtomicBool,
) -> Result<(), String> {
    let mut connections = HashMap::<String, mcp::Session>::new();
    for (index, step) in plan.steps.into_iter().enumerate() {
        let progress = |state, message| {
            let _ = app.emit_to(
                "popover",
                "agent-progress",
                AgentProgress {
                    session,
                    index,
                    state,
                    message,
                },
            );
        };
        progress("running", String::new());
        if !connections.contains_key(&step.server) {
            let server = servers
                .iter()
                .find(|s| s.name == step.server)
                .ok_or("The MCP server is unavailable.")?;
            let client = tokio::select! {
                biased;
                _ = wait_cancel(cancelled) => return Err("Agent stopped.".into()),
                result = mcp::Session::start(server) => result?,
            };
            connections.insert(step.server.clone(), client);
        }
        let client = connections.get_mut(&step.server).unwrap();
        if let Some(active) = app
            .state::<AppState>()
            .active
            .lock()
            .unwrap()
            .as_mut()
            .filter(|capture| capture.view.session == session)
        {
            active.cancel_on_mouse = servers
                .iter()
                .any(|server| server.name == step.server && server.gui);
        }
        let result = tokio::select! {
            biased;
            _ = wait_cancel(cancelled) => None,
            result = client.call(&step) => Some(result),
        };
        match result {
            Some(Ok(output)) => progress("done", output),
            Some(Err(error)) => {
                progress("failed", error.clone());
                return Err(error);
            }
            None => {
                client.cancel().await;
                progress("cancelled", "Agent stopped.".into());
                return Err("Agent stopped.".into());
            }
        }
    }
    Ok(())
}

#[tauri::command]
fn stop_agent(app: AppHandle, window: WebviewWindow, session: u64) -> Result<(), String> {
    allow(&window, &["popover"])?;
    if let Some(capture) = app
        .state::<AppState>()
        .active
        .lock()
        .unwrap()
        .as_ref()
        .filter(|c| c.view.session == session && c.running)
    {
        capture.cancellation.store(true, Ordering::Release);
    }
    Ok(())
}

#[tauri::command]
async fn open_settings(app: AppHandle, window: WebviewWindow) -> Result<(), String> {
    allow(&window, &["popover"])?;
    settings_window(&app)
}

fn settings_window(app: &AppHandle) -> Result<(), String> {
    let window = window(app, "settings").map_err(|_| "Could not open Settings.")?;
    if let Some(popover) = app.get_webview_window("popover") {
        let _ = popover.set_always_on_top(false);
    }
    window
        .show()
        .and_then(|_| window.set_focus())
        .map_err(|_| "Could not focus Settings.".into())
}

#[tauri::command]
fn read_settings(app: AppHandle, window: WebviewWindow) -> Result<(Settings, bool), String> {
    allow(&window, &["settings"])?;
    let config = settings::load(&app)?;
    let paired = calendar::endpoint(&config.scheduley_url)
        .ok()
        .is_some_and(|url| settings::credential(url.as_str()).is_ok());
    Ok((config, paired))
}

#[tauri::command]
async fn save_settings(
    app: AppHandle,
    window: WebviewWindow,
    mut config: Settings,
    token: String,
    disconnect: bool,
) -> Result<(), String> {
    allow(&window, &["settings"])?;
    let prior = settings::load(&app)?;
    config
        .time_zone
        .parse::<chrono_tz::Tz>()
        .map_err(|_| "Enter a valid IANA time zone.")?;
    if config.text_model.trim().is_empty() || config.vision_model.trim().is_empty() {
        return Err("Enter names for both Ollama models.".into());
    }
    if config.servers.len() > 12 {
        return Err("Configure up to 12 MCP servers.".into());
    }
    let mut names = std::collections::HashSet::new();
    for server in &config.servers {
        mcp::validate(server)?;
        if !names.insert(&server.name) {
            return Err("MCP server names must be unique.".into());
        }
    }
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
    hotkeys(&app, &config)?;
    if !token.trim().is_empty()
        && !disconnect
        && let Err(error) = settings::store_credential(&config.scheduley_url, token.trim())
    {
        hotkeys(&app, &prior).ok();
        return Err(error);
    }
    if let Err(error) = settings::save(&app, &config) {
        hotkeys(&app, &prior).ok();
        return Err(error);
    }
    if !prior.scheduley_url.is_empty() && prior.scheduley_url != config.scheduley_url {
        settings::forget_credential(&prior.scheduley_url)?;
    }
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(cursor) = handle.state::<AppState>().cursor.lock().unwrap().as_mut() {
            cursor.update_blocklist(config.blocklist);
        }
    });
    Ok(())
}

#[tauri::command]
async fn ollama_models(window: WebviewWindow) -> Result<Vec<String>, String> {
    allow(&window, &["settings"])?;
    ai::models().await
}

fn hotkeys(app: &AppHandle, config: &Settings) -> Result<(), String> {
    let selection = config
        .selection_hotkey
        .parse::<Shortcut>()
        .map_err(|_| "The selection hotkey is invalid.")?;
    let snip = config
        .snip_hotkey
        .parse::<Shortcut>()
        .map_err(|_| "The snip hotkey is invalid.")?;
    if selection == snip {
        return Err("Choose different hotkeys for selection and snip.".into());
    }
    let state = app.state::<AppState>();
    let previous = *state.hotkeys.lock().unwrap();
    let plugin = app.global_shortcut();
    let wanted = [selection, snip];
    let existing = previous.map_or_else(Vec::new, |(a, b)| vec![a, b]);
    if previous.is_some()
        && wanted
            .iter()
            .any(|key| cursor_shortcuts().contains(key) && !existing.contains(key))
    {
        return Err("Alt+Shift+X and Alt+Shift+C are reserved for Clickiee cursor mode.".into());
    }
    let add = wanted.iter().copied().filter(|key| !existing.contains(key));
    let mut registered = Vec::new();
    for key in add {
        if plugin.register(key).is_err() {
            for key in registered {
                plugin.unregister(key).ok();
            }
            return Err(
                "Windows could not register one of the hotkeys. It may already be in use.".into(),
            );
        }
        registered.push(key);
    }
    *state.hotkeys.lock().unwrap() = Some((selection, snip));
    for key in existing.into_iter().filter(|key| !wanted.contains(key)) {
        plugin.unregister(key).ok();
    }
    Ok(())
}

fn cursor_shortcuts() -> [Shortcut; 2] {
    [
        "Alt+Shift+X".parse().unwrap(),
        "Alt+Shift+C".parse().unwrap(),
    ]
}

fn sync_cursor_pause(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let state = handle.state::<AppState>();
        let paused = state.active.lock().unwrap().is_some();
        if let Some(cursor) = state.cursor.lock().unwrap().as_mut() {
            cursor.set_blocked(paused);
        }
    });
}

fn cursor_notice(app: &AppHandle, text: &str) {
    if let Some(tray) = app.tray_by_id("clickiee") {
        let _ = tray.set_tooltip(Some(text));
    }
    eprintln!("{text}");
}

fn disable_cursor_panel(app: &AppHandle) {
    let state = app.state::<AppState>();
    let session = state
        .active
        .lock()
        .unwrap()
        .as_ref()
        .filter(|capture| capture.view.mode == Mode::Cursor)
        .map(|capture| capture.view.session);
    if let Some(session) = session {
        cancel(app, Some(session));
    }
}

fn toggle_cursor(app: &AppHandle) {
    let state = app.state::<AppState>();
    let result = state
        .cursor
        .lock()
        .unwrap()
        .as_mut()
        .ok_or_else(|| "Clickiee cursor is unavailable.".to_owned())
        .and_then(Controller::toggle);
    match result {
        Ok(on) => {
            if !on {
                disable_cursor_panel(app);
            }
            if let Some(tray) = app.tray_by_id("clickiee") {
                let _ = tray.set_tooltip(Some(if on { "Clickiee cursor on" } else { "Clickiee" }));
            }
        }
        Err(error) => {
            disable_cursor_panel(app);
            cursor_notice(app, &error);
        }
    }
}

pub fn cursor_tick(app: &AppHandle) {
    let state = app.state::<AppState>();
    let failure = state
        .cursor
        .lock()
        .unwrap()
        .as_mut()
        .and_then(|cursor| cursor.tick(Instant::now()));
    if let Some(restored) = failure {
        disable_cursor_panel(app);
        cursor_notice(
            app,
            &restored
                .err()
                .unwrap_or_else(|| "Cursor mode stopped because the restore helper exited.".into()),
        );
    }
}

pub fn cursor_result(app: &AppHandle, generation: u64, observation: Option<Observation>) {
    pointer_input(app);
    if let Some(cursor) = app.state::<AppState>().cursor.lock().unwrap().as_mut() {
        cursor.result(app, generation, observation);
    }
}

pub fn open_cursor_panel(app: &AppHandle) {
    pointer_input(app);
    let state = app.state::<AppState>();
    if state.active.lock().unwrap().is_some() {
        return;
    }
    let Some(observation) = state
        .cursor
        .lock()
        .unwrap()
        .as_mut()
        .and_then(Controller::take_hint)
    else {
        return;
    };
    let config = match settings::load(app) {
        Ok(config) => config,
        Err(error) => {
            cursor_notice(app, &error);
            return;
        }
    };
    let session = state.next.fetch_add(1, Ordering::Relaxed) + 1;
    *state.active.lock().unwrap() = Some(Capture {
        view: View {
            session,
            mode: Mode::Cursor,
            redactions: observation.context.redactions,
            selection: observation.fingerprint.is_some(),
            ready: true,
            message: String::new(),
            time_zone: config.time_zone.clone(),
            suggestion: Some(observation.kind),
            activation: observation.preview,
        },
        source: Some(observation.source),
        config,
        context: Arc::new(observation.context),
        fingerprint: observation.fingerprint,
        pending_image: None,
        image: None,
        guide: Vec::new(),
        index: 0,
        overlay: Overlay::default(),
        last_answer: String::new(),
        agent: None,
        cancellation: Arc::new(AtomicBool::new(false)),
        running: false,
        cancel_on_mouse: false,
        model_job: 0,
        pointer_generation: Some(observation.generation),
    });
    sync_cursor_pause(app);
    if let Err(error) = render_capture(app, session) {
        cancel(app, Some(session));
        cursor_notice(app, &error.to_string());
    }
}

fn cursor_worker(app: &AppHandle) -> Result<std::sync::mpsc::Sender<cursor_uia::Request>, String> {
    app.state::<AppState>()
        .cursor
        .lock()
        .unwrap()
        .as_ref()
        .map(|cursor| cursor.worker.clone())
        .ok_or_else(|| cursor_uia::STALE.to_owned())
}

fn verify_cursor_selection(app: &AppHandle, generation: u64) -> Result<(), String> {
    let (reply, result) = std::sync::mpsc::sync_channel(1);
    cursor_worker(app)?
        .send(cursor_uia::Request::VerifySelection {
            generation,
            blocklist: settings::load(app)?.blocklist,
            reply,
        })
        .map_err(|_| cursor_uia::STALE.to_owned())?;
    result
        .recv_timeout(Duration::from_secs(4))
        .map_err(|_| cursor_uia::STALE.to_owned())?
}

#[tauri::command]
async fn approve_cursor(
    app: AppHandle,
    window: WebviewWindow,
    session: u64,
    id: Uuid,
) -> Result<(), String> {
    allow(&window, &["popover"])?;
    let state = app.state::<AppState>();
    let (generation, cancelled) = {
        let mut active = state.active.lock().unwrap();
        let capture = active
            .as_mut()
            .filter(|capture| {
                capture.view.session == session
                    && !capture.running
                    && capture
                        .view
                        .activation
                        .as_ref()
                        .is_some_and(|preview| preview.id == id)
            })
            .ok_or(cursor_uia::STALE)?;
        capture.view.activation = None;
        (
            capture.pointer_generation.ok_or(cursor_uia::STALE)?,
            Arc::clone(&capture.cancellation),
        )
    };
    let (reply, result) = tokio::sync::oneshot::channel();
    cursor_worker(&app)?
        .send(cursor_uia::Request::Approve {
            generation,
            id,
            blocklist: settings::load(&app)?.blocklist,
            cancelled,
            reply,
        })
        .map_err(|_| cursor_uia::STALE.to_owned())?;
    result.await.map_err(|_| cursor_uia::STALE.to_owned())?
}

pub fn pointer_input(app: &AppHandle) {
    let state = app.state::<AppState>();
    let input = state
        .cursor
        .lock()
        .unwrap()
        .as_ref()
        .map_or_else(Vec::new, Controller::drain);
    for event in input {
        if event.kind == WM_KEYDOWN {
            if let Some(cursor) = state.cursor.lock().unwrap().as_mut() {
                cursor.escape();
            }
            let session = state
                .active
                .lock()
                .unwrap()
                .as_ref()
                .filter(|capture| {
                    capture.running
                        || capture.view.mode == Mode::Cursor
                        || matches!(capture.overlay.kind, "guide" | "snip" | "badges")
                })
                .map(|capture| capture.view.session);
            if let Some(session) = session {
                cancel(app, Some(session));
            }
            continue;
        }
        if let Some(cursor) = state.cursor.lock().unwrap().as_mut() {
            cursor.event(event);
        }
        if event.injected {
            continue;
        }
        let mut active = state.active.lock().unwrap();
        let Some(capture) = active.as_mut() else {
            continue;
        };
        if event.kind == WM_MOUSEMOVE && capture.running && capture.cancel_on_mouse {
            capture.cancellation.store(true, Ordering::Release);
        } else if event.kind == WM_LBUTTONUP
            && capture
                .guide
                .get(capture.index)
                .is_some_and(|step| step.rect.contains(event.point.0, event.point.1))
            && capture.source.as_ref().is_some_and(Source::current)
        {
            capture.index += 1;
            let app = app.clone();
            let session = capture.view.session;
            tauri::async_runtime::spawn(async move {
                let state = app.state::<AppState>();
                if let Some(capture) = state
                    .active
                    .lock()
                    .unwrap()
                    .as_mut()
                    .filter(|capture| capture.view.session == session)
                {
                    update_guide(&app, capture);
                }
            });
        }
    }
}

unsafe extern "system" fn mouse(code: i32, kind: WPARAM, data: LPARAM) -> LRESULT {
    if code >= 0 {
        let mouse = unsafe { &*(data as *const MSLLHOOKSTRUCT) };
        cursor::record(
            kind as u32,
            (mouse.pt.x, mouse.pt.y),
            mouse.flags & LLMHF_INJECTED != 0,
        );
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, kind, data) }
}

unsafe extern "system" fn keyboard(code: i32, kind: WPARAM, data: LPARAM) -> LRESULT {
    if code >= 0 && kind == WM_KEYDOWN as usize {
        let key = unsafe { &*(data as *const KBDLLHOOKSTRUCT) };
        if key.vkCode == u32::from(VK_ESCAPE) && key.flags & LLKHF_INJECTED == 0 {
            cursor::record(WM_KEYDOWN, (0, 0), false);
        }
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, kind, data) }
}
fn start_input_hooks() -> std::io::Result<()> {
    let (ready, result) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("clickiee-input".into())
        .spawn(move || unsafe {
            let mut message = MSG::default();
            let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), std::ptr::null_mut(), 0);
            let keyboard =
                SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), std::ptr::null_mut(), 0);
            let installed = !mouse.is_null() && !keyboard.is_null();
            if ready.send(installed).is_ok() && installed {
                while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            if !mouse.is_null() {
                UnhookWindowsHookEx(mouse);
            }
            if !keyboard.is_null() {
                UnhookWindowsHookEx(keyboard);
            }
        })?;
    if result.recv_timeout(Duration::from_secs(2)) == Ok(true) {
        Ok(())
    } else {
        Err(std::io::Error::other(
            "Windows could not initialize Clickiee input hooks.",
        ))
    }
}

pub fn run() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    tauri::Builder::default()
        .manage(AppState::default())
        .plugin(tauri_plugin_single_instance::init(|app, argv, _| {
            if let Some(mode) = Mode::from_args(&argv) {
                trigger(app, mode);
            } else {
                trigger(app, Mode::Palette);
            }
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state != ShortcutState::Pressed {
                        return;
                    }
                    let keys = *app.state::<AppState>().hotkeys.lock().unwrap();
                    if let Some((selection, snip)) = keys {
                        if *shortcut == selection {
                            trigger(app, Mode::Selection);
                            return;
                        } else if *shortcut == snip {
                            trigger(app, Mode::Snip);
                            return;
                        }
                    }
                    let [toggle, open] = cursor_shortcuts();
                    if *shortcut == toggle {
                        toggle_cursor(app);
                    } else if *shortcut == open {
                        open_cursor_panel(app);
                    }
                })
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            current_capture,
            current_overlay,
            finish_snip,
            process,
            guide_step,
            calendar_badges,
            dismiss,
            use_answer,
            approve_cursor,
            run_agent,
            stop_agent,
            open_settings,
            read_settings,
            save_settings,
            ollama_models,
            booking::calendars,
            booking::calendar_preview,
            booking::add_selected,
            booking::finish_batch,
            booking::open_event,
            booking::pending_batch
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            let config = settings::load(&handle).unwrap_or_default();
            hotkeys(&handle, &config).ok();
            let cursor_menu =
                MenuItem::with_id(app, "cursor", "Enable Clickiee cursor", true, None::<&str>)?;
            *app.state::<AppState>().cursor.lock().unwrap() = Some(
                Controller::new(&handle, cursor_menu.clone(), config.blocklist)
                    .map_err(std::io::Error::other)?,
            );
            start_input_hooks()?;
            let palette =
                MenuItem::with_id(app, "palette", "Open command bar", true, None::<&str>)?;
            let selection =
                MenuItem::with_id(app, "selection", "Capture selection", true, None::<&str>)?;
            let snip = MenuItem::with_id(app, "snip", "Snip region", true, None::<&str>)?;
            let settings = MenuItem::with_id(app, "settings", "Settings", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit Clickiee", true, None::<&str>)?;
            let menu = Menu::with_items(
                app,
                &[&cursor_menu, &palette, &selection, &snip, &settings, &quit],
            )?;
            TrayIconBuilder::with_id("clickiee")
                .tooltip("Clickiee")
                .icon(tauri::image::Image::from_bytes(include_bytes!(
                    "../icons/icon.ico"
                ))?)
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "cursor" => toggle_cursor(app),
                    "palette" => trigger(app, Mode::Palette),
                    "selection" => trigger(app, Mode::Selection),
                    "snip" => trigger(app, Mode::Snip),
                    "settings" => {
                        let _ = settings_window(app);
                    }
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
            let mut unavailable = Vec::new();
            for (key, label) in cursor_shortcuts()
                .into_iter()
                .zip(["Alt+Shift+X", "Alt+Shift+C"])
            {
                if app.global_shortcut().register(key).is_err() {
                    unavailable.push(label);
                }
            }
            if !unavailable.is_empty() {
                cursor_notice(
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
                let _ = handle.run_on_main_thread(move || trigger(&app, mode));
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
                if let Some(cursor) = app.state::<AppState>().cursor.lock().unwrap().as_mut()
                    && let Err(error) = cursor.disable()
                {
                    eprintln!("{error}");
                }
            }
            _ => {}
        });
}

use crate::{
    capture::Rect,
    cursor_theme::Theme,
    cursor_uia::{self, Observation, Request},
    desktop,
};
use std::{
    mem::size_of,
    ptr::{null, null_mut},
    sync::{OnceLock, mpsc},
    time::{Duration, Instant},
};
use tauri::{AppHandle, menu::MenuItem};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::*,
};

type Point = (i32, i32);
const HOVER: Duration = Duration::from_millis(700);
const AFTER_CLICK: Duration = Duration::from_millis(200);
const HINT_GRACE: Duration = Duration::from_millis(500);
const INPUT_MESSAGE: u32 = WM_APP + 1;
const OPEN_MESSAGE: u32 = WM_APP + 2;

#[derive(Clone, Copy)]
pub struct Input {
    pub kind: u32,
    pub point: Point,
    pub at: Instant,
    pub injected: bool,
}

static SIGNAL: OnceLock<(isize, mpsc::Sender<Input>)> = OnceLock::new();
static APP: OnceLock<AppHandle> = OnceLock::new();

pub fn record(kind: u32, point: Point, injected: bool) {
    if let Some((window, sender)) = SIGNAL.get() {
        let _ = sender.send(Input {
            kind,
            point,
            at: Instant::now(),
            injected,
        });
        unsafe { PostMessageW(*window as HWND, INPUT_MESSAGE, 0, 0) };
    }
}

#[derive(Default)]
struct Pointer {
    point: Point,
    generation: u64,
    due: Option<Instant>,
    pressed: u8,
    down_at: Point,
    dragged: bool,
}

impl Pointer {
    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.due = None;
    }

    fn schedule(&mut self, point: Point, now: Instant, delay: Duration) {
        self.invalidate();
        self.point = point;
        if self.pressed == 0 {
            self.due = Some(now + delay);
        }
    }

    fn input(&mut self, event: Input) {
        let button = match event.kind {
            WM_LBUTTONDOWN | WM_LBUTTONUP => 1,
            WM_RBUTTONDOWN | WM_RBUTTONUP => 2,
            WM_MBUTTONDOWN | WM_MBUTTONUP => 4,
            WM_XBUTTONDOWN | WM_XBUTTONUP => 8,
            _ => 0,
        };
        match event.kind {
            WM_MOUSEMOVE if event.point != self.point => {
                if self.pressed != 0
                    && (event.point.0.abs_diff(self.down_at.0) >= 4
                        || event.point.1.abs_diff(self.down_at.1) >= 4)
                {
                    self.dragged = true;
                }
                self.schedule(event.point, event.at, HOVER);
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
                if self.pressed == 0 {
                    self.down_at = event.point;
                    self.dragged = false;
                }
                self.pressed |= button;
                self.schedule(event.point, event.at, HOVER);
            }
            WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => {
                let click = self.pressed == button && !self.dragged;
                self.pressed &= !button;
                self.schedule(
                    event.point,
                    event.at,
                    if click { AFTER_CLICK } else { HOVER },
                );
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => self.schedule(event.point, event.at, HOVER),
            _ => {}
        }
    }

    fn accepts(&self, generation: u64) -> bool {
        self.generation == generation && self.pressed == 0
    }
}

struct Hint {
    observation: Observation,
    rect: Rect,
    leave_at: Option<Instant>,
}

impl Hint {
    fn reachable(&self, (x, y): Point) -> bool {
        let (anchor_x, anchor_y) = self.observation.source.cursor;
        self.rect.contains(x, y)
            || ((self.rect.x.min(anchor_x) - 4)..=(self.rect.x + self.rect.w).max(anchor_x) + 4)
                .contains(&x)
                && ((self.rect.y.min(anchor_y) - 4)..=(self.rect.y + self.rect.h).max(anchor_y) + 4)
                    .contains(&y)
    }
}

pub struct Controller {
    window: isize,
    input: mpsc::Receiver<Input>,
    pub worker: mpsc::Sender<Request>,
    tray: MenuItem<tauri::Wry>,
    theme: Option<Theme>,
    pointer: Pointer,
    hint: Option<Hint>,
    prior_bounds: Option<Rect>,
    in_flight: Option<u64>,
    blocked: bool,
    blocklist: Vec<String>,
}

impl Controller {
    pub fn new(
        app: &AppHandle,
        tray: MenuItem<tauri::Wry>,
        blocklist: Vec<String>,
    ) -> Result<Self, String> {
        let worker_app = app.clone();
        let worker = cursor_uia::start(move |generation, observation| {
            let app = worker_app.clone();
            let _ = worker_app
                .run_on_main_thread(move || desktop::cursor_result(&app, generation, observation));
        })
        .map_err(|error| error.to_string())?;
        let window = native_window()?;
        let (sender, input) = mpsc::channel();
        let _ = APP.set(app.clone());
        let _ = SIGNAL.set((window as isize, sender));
        Ok(Self {
            window: window as isize,
            input,
            worker,
            tray,
            theme: None,
            pointer: Pointer::default(),
            hint: None,
            prior_bounds: None,
            in_flight: None,
            blocked: false,
            blocklist,
        })
    }

    fn hwnd(&self) -> HWND {
        self.window as HWND
    }

    pub fn drain(&self) -> Vec<Input> {
        self.input.try_iter().collect()
    }

    pub fn toggle(&mut self) -> Result<bool, String> {
        if self.theme.is_some() {
            self.disable()?;
            return Ok(false);
        }
        self.theme = Some(Theme::enable()?);
        let _ = self.tray.set_text("Disable Clickiee cursor");
        self.resume();
        if unsafe { SetTimer(self.hwnd(), 1, 20, None) } == 0 {
            self.disable()?;
            return Err("Windows could not start the cursor controller timer.".into());
        }
        Ok(true)
    }

    pub fn disable(&mut self) -> Result<(), String> {
        let theme = self.theme.take();
        self.invalidate();
        self.prior_bounds = None;
        let _ = self.worker.send(Request::Reset);
        let _ = self.tray.set_text("Enable Clickiee cursor");
        unsafe { KillTimer(self.hwnd(), 1) };
        theme.map_or(Ok(()), |mut theme| theme.disable())
    }

    pub fn update_blocklist(&mut self, blocklist: Vec<String>) {
        self.blocklist = blocklist;
        self.invalidate();
        self.prior_bounds = None;
        let _ = self.worker.send(Request::Reset);
        self.resume();
    }

    pub fn invalidate(&mut self) {
        self.pointer.invalidate();
        self.hide();
    }

    fn hide(&mut self) {
        if self.hint.take().is_some() {
            unsafe {
                SetWindowLongPtrW(self.hwnd(), GWLP_USERDATA, 0);
                ShowWindow(self.hwnd(), SW_HIDE);
            }
        }
    }

    pub fn escape(&mut self) {
        self.invalidate();
    }

    fn resume(&mut self) {
        let mut point = windows_sys::Win32::Foundation::POINT::default();
        if unsafe { GetCursorPos(&mut point) } != 0 {
            self.pointer
                .schedule((point.x, point.y), Instant::now(), HOVER);
        }
    }

    pub fn set_blocked(&mut self, blocked: bool) {
        if self.blocked == blocked {
            return;
        }
        self.blocked = blocked;
        if blocked {
            self.invalidate();
        } else {
            self.resume();
        }
    }

    pub fn event(&mut self, event: Input) {
        if self.theme.is_none() {
            return;
        }
        self.pointer.input(event);
        let (x, y) = event.point;
        if self.blocked {
            return;
        }
        if let Some(hint) = &mut self.hint {
            if hint.reachable(event.point) && event.kind == WM_MOUSEMOVE
                || hint.rect.contains(x, y) && matches!(event.kind, WM_LBUTTONDOWN | WM_LBUTTONUP)
            {
                hint.leave_at = None;
                return;
            }
            if event.kind == WM_MOUSEMOVE {
                hint.leave_at.get_or_insert(event.at + HINT_GRACE);
                return;
            }
            self.hide();
        }
        if self
            .prior_bounds
            .is_some_and(|bounds| !bounds.contains(x, y))
        {
            self.prior_bounds = None;
        }
    }

    pub fn tick(&mut self, now: Instant) -> Option<Result<(), String>> {
        if !self.theme.as_mut()?.healthy() {
            return Some(self.disable());
        }
        if let Some(hint) = &self.hint {
            if hint.leave_at.is_some_and(|until| now >= until)
                || !hint.observation.source.still_at_point()
            {
                self.hide();
            }
        }
        if self.blocked
            || self.hint.is_some()
            || self.in_flight.is_some()
            || self.pointer.due.is_none_or(|due| now < due)
            || self.pointer.pressed != 0
        {
            return None;
        }
        self.pointer.due = None;
        let generation = self.pointer.generation;
        let sent = self.worker.send(Request::Inspect {
            generation,
            point: self.pointer.point,
            blocklist: self.blocklist.clone(),
        });
        if sent.is_ok() {
            self.in_flight = Some(generation);
        }
        None
    }

    pub fn result(&mut self, app: &AppHandle, generation: u64, observation: Option<Observation>) {
        if self.in_flight != Some(generation) {
            return;
        }
        self.in_flight = None;
        if self.theme.is_none() || self.blocked || !self.pointer.accepts(generation) {
            return;
        }
        let Some(observation) = observation else {
            self.prior_bounds = None;
            return;
        };
        let mut cursor = windows_sys::Win32::Foundation::POINT::default();
        if unsafe { GetCursorPos(&mut cursor) } == 0
            || (cursor.x, cursor.y) != observation.source.cursor
            || !observation.source.still_at_point()
            || observation.same_target && self.prior_bounds.is_some()
        {
            return;
        }
        let anchor = observation.source.cursor;
        let scale = monitor_scale(app, anchor);
        let rect = place(observation.source.work, anchor, (126., 34.), scale);
        let label = wide(observation.kind.label());
        self.prior_bounds = Some(observation.bounds);
        self.hint = Some(Hint {
            observation,
            rect,
            leave_at: None,
        });
        unsafe {
            SetWindowTextW(self.hwnd(), label.as_ptr());
            SetWindowPos(
                self.hwnd(),
                HWND_TOPMOST,
                rect.x,
                rect.y,
                rect.w,
                rect.h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            InvalidateRect(self.hwnd(), null(), 0);
        }
    }

    pub fn take_hint(&mut self) -> Option<Observation> {
        let hint = self.hint.take()?;
        unsafe { ShowWindow(self.hwnd(), SW_HIDE) };
        self.pointer.invalidate();
        if self.blocked || hint.leave_at.is_some() || !hint.observation.source.still_at_point() {
            return None;
        }
        Some(hint.observation)
    }
}

pub fn monitor_scale(app: &AppHandle, (x, y): Point) -> f64 {
    app.monitor_from_point(f64::from(x), f64::from(y))
        .ok()
        .flatten()
        .map_or(1., |monitor| monitor.scale_factor())
}

pub fn place(area: Rect, anchor: Point, size: (f64, f64), scale: f64) -> Rect {
    let dimension =
        |size: f64, extent: i32| ((size * scale).round() as i32).clamp(1, extent.max(1));
    let (mut w, mut h) = (dimension(size.0, area.w), dimension(size.1, area.h));
    let gap = (12. * scale).round() as i32;
    let room = |point: i32, start: i32, extent: i32| {
        (point - start).max(start + extent - point - 1).max(1)
    };
    let room_x = room(anchor.0, area.x, area.w);
    let room_y = room(anchor.1, area.y, area.h);
    if w > room_x && h > room_y {
        // Leave the original action point visible even on a small work area.
        if f64::from(room_x) / f64::from(w) >= f64::from(room_y) / f64::from(h) {
            w = room_x;
        } else {
            h = room_y;
        }
    }
    let axis = |point: i32, start: i32, extent: i32, size: i32| {
        let limit = start + extent.max(1) - size;
        let after = point.saturating_add(gap);
        let before = point.saturating_sub(gap).saturating_sub(size);
        let offset = if after <= limit {
            after
        } else if before >= start {
            before
        } else if point < limit {
            limit
        } else {
            start
        };
        offset.clamp(start, limit)
    };
    Rect {
        x: axis(anchor.0, area.x, area.w, w),
        y: axis(anchor.1, area.y, area.h, h),
        w,
        h,
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn native_window() -> Result<HWND, String> {
    let class = wide("ClickieeCursorHint");
    unsafe {
        let module = GetModuleHandleW(null());
        let registration = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: module,
            hCursor: LoadCursorW(null_mut(), IDC_HAND),
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        if RegisterClassW(&registration) == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let window = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.as_ptr(),
            null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            module,
            null(),
        );
        if window.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(window)
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_LBUTTONDOWN => {
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 1) };
            0
        }
        WM_LBUTTONUP => {
            if unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) } == 1 {
                unsafe { PostMessageW(hwnd, OPEN_MESSAGE, 0, 0) };
            }
            0
        }
        WM_CANCELMODE => {
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
            0
        }
        WM_TIMER | INPUT_MESSAGE | OPEN_MESSAGE => {
            if let Some(app) = APP.get() {
                match message {
                    WM_TIMER => desktop::cursor_tick(app),
                    INPUT_MESSAGE => desktop::pointer_input(app),
                    _ => desktop::open_cursor_panel(app),
                }
            }
            0
        }
        WM_PAINT => {
            unsafe { paint(hwnd) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, message, w, l) },
    }
}

unsafe fn paint(hwnd: HWND) {
    unsafe {
        let mut paint = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut paint);
        let mut rect = RECT::default();
        GetClientRect(hwnd, &mut rect);
        let background = CreateSolidBrush(0x0017_1a12);
        let accent = CreateSolidBrush(0x00c4_efa7);
        FillRect(dc, &rect, background);
        FrameRect(dc, &rect, accent);
        DeleteObject(background);
        DeleteObject(accent);
        let family = wide("Segoe UI");
        let font = CreateFontW(
            -((rect.bottom - rect.top) * 14 / 34),
            0,
            0,
            0,
            600,
            0,
            0,
            0,
            1,
            0,
            0,
            0,
            0,
            family.as_ptr(),
        );
        let old_font = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, 0x00c4_efa7);
        let mut text = [0u16; 32];
        let length = GetWindowTextW(hwnd, text.as_mut_ptr(), size_of::<[u16; 32]>() as i32 / 2);
        DrawTextW(
            dc,
            text.as_mut_ptr(),
            length,
            &mut rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(dc, old_font);
        DeleteObject(font);
        EndPaint(hwnd, &paint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_click_scroll_and_drag_deadlines_reject_previous_generations() {
        let mut pointer = Pointer::default();
        let now = Instant::now();
        let input = |kind, point, milliseconds| Input {
            kind,
            point,
            at: now + Duration::from_millis(milliseconds),
            injected: false,
        };
        pointer.input(input(WM_MOUSEMOVE, (5, 10), 0));
        let hover = pointer.generation;
        assert_eq!(pointer.due, Some(now + HOVER));
        pointer.input(input(WM_LBUTTONDOWN, (5, 10), 60));
        assert!(!pointer.accepts(hover));
        assert!(pointer.due.is_none());
        pointer.input(input(WM_LBUTTONUP, (5, 10), 100));
        assert_eq!(pointer.due, Some(now + Duration::from_millis(300)));
        let click = pointer.generation;
        pointer.input(input(WM_MOUSEWHEEL, (5, 10), 120));
        assert!(!pointer.accepts(click));
        assert_eq!(pointer.due, Some(now + Duration::from_millis(820)));
        pointer.input(input(WM_LBUTTONDOWN, (5, 10), 150));
        pointer.input(input(WM_MOUSEMOVE, (20, 10), 160));
        assert!(pointer.due.is_none());
        pointer.input(input(WM_LBUTTONUP, (20, 10), 200));
        assert_eq!(pointer.due, Some(now + Duration::from_millis(900)));
    }

    #[test]
    fn flips_at_negative_monitor_edges_and_shrinks_to_work_area() {
        let area = Rect {
            x: -1920,
            y: -100,
            w: 1920,
            h: 1000,
        };
        let rect = place(area, (-1, 899), (420., 520.), 1.5);
        assert_eq!((rect.x, rect.y, rect.w, rect.h), (-649, 101, 630, 780));
        let rect = place(area, (-960, 400), (2000., 2000.), 2.);
        assert!(!rect.contains(-960, 400));
        assert_eq!((rect.x, rect.y, rect.w, rect.h), (-1920, -100, 960, 1000));
    }
}

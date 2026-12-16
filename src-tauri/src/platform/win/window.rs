//! Window identity, staleness checks and the privacy guard.

use super::{display, rect_from};
use crate::{
    platform::{BLOCKED, Context, ForegroundScope, Point, Rect, WindowState},
    services::privacy,
    walkthrough::AppInfo,
};
use std::{
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    System::{Com::*, Ole::*},
    UI::Accessibility::*,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ACCESS_DENIED, GetLastError, HANDLE, HWND, LPARAM, POINT, RECT},
    Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
    Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
    Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW},
    System::Threading::*,
    UI::WindowsAndMessaging::*,
};

const BROWSERS: [&str; 7] = [
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "brave.exe",
    "opera.exe",
    "vivaldi.exe",
    "arc.exe",
];
const URL_CACHE: Duration = Duration::from_secs(1);

#[derive(Clone)]
pub struct Source {
    handle: isize,
    pid: u32,
    title: String,
    pub exe: String,
    pub bounds: Rect,
    pub cursor: Point,
}

impl Source {
    pub(crate) fn hwnd(&self) -> HWND {
        self.handle as HWND
    }

    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    /// The window title as read when this source was made (not yet scrubbed).
    #[cfg(test)]
    pub(crate) fn title(&self) -> &str {
        &self.title
    }

    fn is_browser(&self) -> bool {
        BROWSERS.iter().any(|name| self.exe.eq_ignore_ascii_case(name))
    }

    /// The extension supplies the active tab URL on an explicit rewrite click.
    pub(crate) fn guard_browser_tab(&self, url: &str, extra: &[String]) -> Result<(), String> {
        if !self.is_browser() || !self.context_unchanged() || self.password_focused()
            || privacy::blocked(&self.exe, &self.title, url, extra) {
            return Err(BLOCKED.into());
        }
        Ok(())
    }

    /// The website open in a browser window, for planning; "" for any other
    /// app and for the browser's own pages. Call it on a blocking thread.
    pub fn web_place(&self) -> String {
        if !self.is_browser() {
            return String::new();
        }
        cached_url(self)
            .or_else(|| with_uia(|uia| unsafe { browser_url(uia, self) }).inspect(|url| remember_url(self, url)))
            .map(|url| crate::walkthrough::web_place(&privacy::site(crate::walkthrough::address_start(&url))))
            .unwrap_or_default()
    }

    /// Which app this is: its name (scrubbed) and version, for planning. The
    /// program's path is read here and goes no further. The website is left
    /// out: see [`Self::web_place`].
    pub fn app_info(&self) -> AppInfo {
        let plain = |name: String| AppInfo { exe: self.exe.clone(), name, ..AppInfo::default() };
        let stem = self.exe.trim_end_matches(".exe").trim_end_matches(".EXE").to_owned();
        if self.exe.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
            // A packaged app drawn by the frame host: the title ends with its name.
            let name = self.title.rsplit(" - ").next().unwrap_or(&self.title).trim().to_owned();
            return AppInfo { name: privacy::scrub(&name).0, store: true, ..plain(String::new()) };
        }
        let Some(path) = process_path(self.pid) else {
            return plain(privacy::scrub(&stem).0);
        };
        if let Some((_, version)) = crate::walkthrough::store_package(&path) {
            return AppInfo { name: privacy::scrub(&stem).0, version, store: true, ..plain(String::new()) };
        }
        match file_version(&path) {
            Some((description, version)) => AppInfo {
                name: privacy::scrub(if description.is_empty() { &stem } else { &description }).0,
                version,
                ..plain(String::new())
            },
            None => plain(privacy::scrub(&stem).0),
        }
    }

    /// The window handle as an integer, for crossing into the UIA worker.
    pub(crate) fn hwnd_isize(&self) -> isize {
        self.handle
    }

    pub fn foreground() -> Result<Self, String> {
        let cursor = display::cursor().ok_or("The cursor position is unavailable.")?;
        Self::from_window(unsafe { GetForegroundWindow() }, cursor)
    }

    pub(crate) fn window_at((x, y): Point) -> HWND {
        unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) }
    }

    pub fn at_point(point: Point) -> Result<Self, String> {
        Self::from_window(Self::window_at(point), point)
    }

    pub(crate) fn from_window(hwnd: HWND, cursor: Point) -> Result<Self, String> {
        unsafe {
            if hwnd.is_null() {
                return Err("The foreground window is unavailable.".into());
            }
            let mut pid = 0;
            let _ = GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == 0 || pid == std::process::id() {
                return Err("Focus another app to capture its content.".into());
            }
            let exe = process_name(pid).ok_or("The foreground app could not be identified.")?;
            let title = window_title(hwnd);
            let mut bounds = RECT::default();
            if GetWindowRect(hwnd, &mut bounds) == 0 {
                return Err("The window position is unavailable.".into());
            }
            Ok(Self {
                handle: hwnd as isize,
                pid,
                title,
                exe,
                bounds: rect_from(bounds),
                cursor,
            })
        }
    }

    /// The window is still the foreground window of the same process.
    pub fn current(&self) -> bool {
        unsafe {
            let mut pid = 0;
            GetForegroundWindow() == self.hwnd()
                && GetWindowThreadProcessId(self.hwnd(), &mut pid) != 0
                && pid == self.pid
        }
    }

    pub(crate) fn context_unchanged(&self) -> bool {
        self.current() && self.title == window_title(self.hwnd())
    }

    /// The same window (process and title) is still under the anchor point.
    pub fn still_at_point(&self) -> bool {
        unsafe {
            let mut pid = 0;
            Self::window_at(self.cursor) == self.hwnd()
                && GetWindowThreadProcessId(self.hwnd(), &mut pid) != 0
                && pid == self.pid
                && self.title == window_title(self.hwnd())
        }
    }

    pub(crate) fn contains_point(&self, point: Point) -> bool {
        Self::window_at(point) == self.hwnd()
    }

    /// Brings the window back to the foreground and waits until it is.
    pub fn focused_again(&self) -> bool {
        unsafe {
            SetForegroundWindow(self.hwnd());
        }
        for _ in 0..10 {
            if self.current() {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// Privacy guard for the foreground window. Run before reading content.
    pub fn guard(&self, extra: &[String]) -> Result<(), String> {
        if !self.context_unchanged() {
            return Err("The foreground window changed.".into());
        }
        self.check_privacy(extra, |source| {
            with_uia(|uia| unsafe { browser_url(uia, source) })
        })?;
        if !self.context_unchanged() {
            return Err("The foreground window changed.".into());
        }
        Ok(())
    }

    /// Privacy guard for the window under the pointer, reusing a UIA client.
    pub(crate) fn guard_point(&self, uia: &IUIAutomation, extra: &[String]) -> Result<(), String> {
        if !self.still_at_point() {
            return Err("The window at the pointer changed.".into());
        }
        self.check_privacy(extra, |source| unsafe { browser_url(uia, source) })?;
        if !self.still_at_point() {
            return Err("The window at the pointer changed.".into());
        }
        Ok(())
    }

    /// Privacy guard for the foreground window, reusing a UIA client, before
    /// reading the text box that has keyboard focus.
    pub(crate) fn guard_focus(&self, uia: &IUIAutomation, extra: &[String]) -> Result<(), String> {
        if !self.context_unchanged() {
            return Err("The foreground window changed.".into());
        }
        self.check_privacy(extra, |source| unsafe { browser_url(uia, source) })?;
        if !self.context_unchanged() {
            return Err("The foreground window changed.".into());
        }
        Ok(())
    }

    /// Privacy guard for a window that is only partly covered by a region
    /// capture. It need not be focused or under the pointer.
    pub(crate) fn guard_visible(&self, uia: &IUIAutomation, extra: &[String]) -> Result<(), String> {
        if !self.still_present() {
            return Err("A window in the region changed.".into());
        }
        self.check_privacy(extra, |source| unsafe { browser_url(uia, source) })?;
        if !self.still_present() {
            return Err("A window in the region changed.".into());
        }
        Ok(())
    }

    fn still_present(&self) -> bool {
        unsafe {
            let mut pid = 0;
            IsWindowVisible(self.hwnd()) != 0
                && GetWindowThreadProcessId(self.hwnd(), &mut pid) != 0
                && pid == self.pid
                && self.title == window_title(self.hwnd())
        }
    }

    fn check_privacy(
        &self,
        extra: &[String],
        get_url: impl FnOnce(&Source) -> Option<String>,
    ) -> Result<(), String> {
        if privacy::blocked(&self.exe, &self.title, "", extra) {
            return Err(BLOCKED.into());
        }
        if self.is_browser() {
            let url = cached_url(self)
                .or_else(|| get_url(self).inspect(|url| remember_url(self, url)))
                .ok_or("Capture paused: Browser address could not be checked.")?;
            if privacy::blocked(&self.exe, &self.title, &url, extra) {
                return Err(BLOCKED.into());
            }
        }
        Ok(())
    }

    /// The handle still names a window of the same process.
    fn alive(&self) -> bool {
        unsafe {
            let mut pid = 0;
            IsWindow(self.hwnd()) != 0
                && GetWindowThreadProcessId(self.hwnd(), &mut pid) != 0
                && pid == self.pid
        }
    }

    /// The same window with its title and bounds re-read. Fails when the
    /// window is gone or its handle now belongs to another process.
    pub fn refresh(&self) -> Result<Source, String> {
        if !self.alive() {
            return Err("The app's window is gone.".into());
        }
        let mut bounds = RECT::default();
        if unsafe { GetWindowRect(self.hwnd(), &mut bounds) } == 0 {
            return Err("The window position is unavailable.".into());
        }
        Ok(Self {
            title: window_title(self.hwnd()),
            bounds: rect_from(bounds),
            ..self.clone()
        })
    }

    /// The visible frame (DWM extended bounds, without the invisible resize
    /// border), falling back to the window rectangle.
    pub fn frame(&self) -> Option<Rect> {
        window_frame(self.hwnd())
    }


    pub fn window_state(&self) -> WindowState {
        if !self.alive() {
            return WindowState {
                alive: false,
                minimized: false,
                cloaked: false,
                frame: self.bounds,
            };
        }
        WindowState {
            alive: true,
            minimized: unsafe { IsIconic(self.hwnd()) } != 0,
            cloaked: is_cloaked(self.hwnd()),
            frame: self.frame().unwrap_or(self.bounds),
        }
    }

    /// Who owns the foreground relative to this window. A foreground window of
    /// this app that fails the privacy guard or has a focused password field
    /// reports `Blocked`, as does one that cannot be checked.
    pub fn foreground_scope(&self, blocklist: &[String]) -> ForegroundScope {
        let foreground = unsafe { GetForegroundWindow() };
        if foreground.is_null() {
            return ForegroundScope::Secure;
        }
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(foreground, &mut pid) };
        if pid != self.pid {
            return ForegroundScope::Other;
        }
        let Ok(front) = Self::from_window(foreground, self.cursor) else {
            return ForegroundScope::Blocked;
        };
        let private = front
            .check_privacy(blocklist, |source| {
                with_uia(|uia| unsafe { browser_url(uia, source) })
            })
            .is_err()
            || front.password_focused();
        if private {
            ForegroundScope::Blocked
        } else if foreground == self.hwnd() {
            ForegroundScope::Source
        } else {
            ForegroundScope::SameProcess
        }
    }

    /// Visible, uncloaked, restored top-level windows of this process with a
    /// real size (popup menus and dialogs included), front to back, at most 16.
    pub fn app_windows(&self) -> Vec<Source> {
        struct Search {
            pid: u32,
            found: Vec<HWND>,
        }
        unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> i32 {
            let search = unsafe { &mut *(data as *mut Search) };
            unsafe {
                let mut pid = 0;
                GetWindowThreadProcessId(hwnd, &mut pid);
                if pid == search.pid
                    && IsWindowVisible(hwnd) != 0
                    && IsIconic(hwnd) == 0
                    && !is_cloaked(hwnd)
                    && window_frame(hwnd).is_some_and(|frame| frame.w > 0 && frame.h > 0)
                {
                    search.found.push(hwnd);
                }
            }
            i32::from(search.found.len() < 16)
        }
        let mut search = Search {
            pid: self.pid,
            found: Vec::new(),
        };
        unsafe {
            EnumWindows(Some(visit), (&mut search as *mut Search) as LPARAM);
        }
        search
            .found
            .into_iter()
            .filter_map(|hwnd| Self::from_window(hwnd, self.cursor).ok())
            .collect()
    }

    /// The window being guided with its menus and dialogs, then the app's
    /// other main windows. Both front to back. The guided window is the
    /// foreground one if it belongs to this process, otherwise this one.
    pub fn guided_windows(&self) -> (Vec<Source>, Vec<Source>) {
        let foreground = unsafe { GetForegroundWindow() };
        let mut pid = 0;
        if !foreground.is_null() {
            unsafe { GetWindowThreadProcessId(foreground, &mut pid) };
        }
        let anchor = if pid == self.pid { foreground } else { self.hwnd() };
        let owner = |hwnd: HWND| unsafe { GetAncestor(hwnd, GA_ROOTOWNER) };
        let anchor_owner = owner(anchor);
        self.app_windows().into_iter().partition(|window| {
            let hwnd = window.hwnd();
            let (style, extended) = unsafe {
                (
                    GetWindowLongPtrW(hwnd, GWL_STYLE) as u32,
                    GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32,
                )
            };
            let framed = style & WS_CAPTION == WS_CAPTION
                || style & WS_THICKFRAME != 0
                || extended & WS_EX_APPWINDOW != 0;
            belongs(hwnd == anchor, owner(hwnd) == anchor_owner, framed)
        })
    }

    /// True when another app's window covers the target: fewer than three of
    /// five sample points (center and the quarter points) lie on this app.
    /// Clickiee's own windows are ignored.
    pub fn occluded(&self, rect: Rect) -> bool {
        occluded_by(rect, &top_level_frames(), self.pid)
    }

    /// The window runs elevated while Clickiee does not, so Windows blocks
    /// reading it with UI Automation and watching its input.
    pub fn elevated_mismatch(&self) -> bool {
        process_elevated(self.pid) == Some(true)
            && process_elevated(std::process::id()) == Some(false)
    }

    pub(crate) fn password_focused(&self) -> bool {
        with_uia(|uia| unsafe {
            let focus = uia.GetFocusedElement().ok()?;
            Some(
                focus.CurrentProcessId().ok()? as u32 == self.pid
                    && focus.CurrentIsPassword().ok()?.as_bool(),
            )
        })
        .unwrap_or(false)
    }
}

/// Whether a window of the guided app is part of what is being guided: the
/// window itself, anything it owns (dialogs), and anything without a frame
/// (menus and pop-ups). A framed window of its own is another main window.
fn belongs(is_anchor: bool, same_root_owner: bool, framed: bool) -> bool {
    is_anchor || same_root_owner || !framed
}

/// Scrubbed title and executable name of a window, plus the page's host and
/// path when it is a browser whose address the privacy guard just read.
pub fn describe(source: &Source) -> Context {
    let (title, redactions) = privacy::scrub(&source.title);
    Context {
        title,
        redactions,
        exe: privacy::scrub(&source.exe).0,
        site: cached_url(source)
            .map(|url| privacy::site(&url))
            .unwrap_or_default(),
        ..Default::default()
    }
}

type UrlKey = (isize, u32, String);
static URLS: Mutex<Option<(UrlKey, Instant, String)>> = Mutex::new(None);

fn url_key(source: &Source) -> UrlKey {
    (source.handle, source.pid, source.title.clone())
}

/// Hover inspection re-checks the same browser tab many times per second. A
/// successful address read is reused for one second for the same window,
/// process and title; any identity change misses the cache and re-reads.
fn cached_url(source: &Source) -> Option<String> {
    let cache = URLS.lock().unwrap();
    let (key, at, url) = cache.as_ref()?;
    (*key == url_key(source) && at.elapsed() < URL_CACHE).then(|| url.clone())
}

fn remember_url(source: &Source, url: &str) {
    *URLS.lock().unwrap() = Some((url_key(source), Instant::now(), url.to_owned()));
}


fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    unsafe {
        DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, (&mut cloaked as *mut u32).cast(), 4) == 0
            && cloaked != 0
    }
}


fn window_frame(hwnd: HWND) -> Option<Rect> {
    unsafe {
        let mut bounds = RECT::default();
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&mut bounds as *mut RECT).cast(),
            std::mem::size_of::<RECT>() as u32,
        ) != 0
            && GetWindowRect(hwnd, &mut bounds) == 0
        {
            return None;
        }
        Some(rect_from(bounds))
    }
}

/// Frames and owners of every visible top-level window of other processes
/// (Clickiee's own are skipped), front to back.
fn top_level_frames() -> Vec<(Rect, u32)> {
    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> i32 {
        let found = unsafe { &mut *(data as *mut Vec<(Rect, u32)>) };
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != std::process::id()
                && IsWindowVisible(hwnd) != 0
                && IsIconic(hwnd) == 0
                && !is_cloaked(hwnd)
                && let Some(frame) = window_frame(hwnd)
            {
                found.push((frame, pid));
            }
        }
        1
    }
    let mut found = Vec::new();
    unsafe {
        EnumWindows(Some(visit), (&mut found as *mut Vec<(Rect, u32)>) as LPARAM);
    }
    found
}

/// The center and the four quarter points of `rect`.
fn sample_points(rect: Rect) -> [Point; 5] {
    let (x, y) = (rect.x, rect.y);
    let (a, b) = (rect.w / 4, rect.h / 4);
    [
        rect.center(),
        (x + a, y + b),
        (x + rect.w - a, y + b),
        (x + a, y + rect.h - b),
        (x + rect.w - a, y + rect.h - b),
    ]
}

/// Pure occlusion rule over top-level frames, front to back: a point counts
/// for the app only when the first window containing it belongs to `pid`.
fn occluded_by(rect: Rect, windows: &[(Rect, u32)], pid: u32) -> bool {
    let hits = sample_points(rect)
        .into_iter()
        .filter(|(x, y)| {
            windows
                .iter()
                .find(|(frame, _)| frame.contains(*x, *y))
                .is_some_and(|(_, owner)| *owner == pid)
        })
        .count();
    hits < 3
}

/// Whether a process runs elevated. `None` when it cannot be told; a token
/// that is closed to us is treated as a higher-privilege process.
fn process_elevated(pid: u32) -> Option<bool> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut token: HANDLE = std::ptr::null_mut();
        let opened = OpenProcessToken(process, TOKEN_QUERY, &mut token);
        CloseHandle(process);
        if opened == 0 {
            return (GetLastError() == ERROR_ACCESS_DENIED).then_some(true);
        }
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut size = 0;
        let read = GetTokenInformation(
            token,
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        );
        CloseHandle(token);
        (read != 0).then_some(elevation.TokenIsElevated != 0)
    }
}

pub(crate) fn window_title(hwnd: HWND) -> String {
    unsafe {
        let mut title = vec![0u16; (GetWindowTextLengthW(hwnd).max(0) as usize + 1).min(32768)];
        let size = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32).max(0) as usize;
        String::from_utf16_lossy(&title[..size])
    }
}

/// The full path of a process's program. It stays inside this module.
fn process_path(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut image = vec![0u16; 32768];
        let mut length = image.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, image.as_mut_ptr(), &mut length);
        CloseHandle(process);
        (ok != 0).then(|| String::from_utf16_lossy(&image[..length as usize]))
    }
}

fn process_name(pid: u32) -> Option<String> {
    process_path(pid).map(|path| path.rsplit('\\').next().unwrap_or("").to_string())
}

/// The file description and version a program's resources declare.
fn file_version(path: &str) -> Option<(String, String)> {
    let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
    unsafe {
        let size = GetFileVersionInfoSizeW(wide.as_ptr(), std::ptr::null_mut());
        if size == 0 {
            return None;
        }
        let mut block = vec![0u8; size as usize];
        if GetFileVersionInfoW(wide.as_ptr(), 0, size, block.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let query = |sub: &str| -> Option<(*mut std::ffi::c_void, u32)> {
            let sub: Vec<u16> = sub.encode_utf16().chain([0]).collect();
            let (mut data, mut length) = (std::ptr::null_mut(), 0u32);
            (VerQueryValueW(block.as_ptr().cast(), sub.as_ptr(), &mut data, &mut length) != 0 && !data.is_null())
                .then_some((data, length))
        };
        let (fixed, _) = query("\\")?;
        let fixed = &*fixed.cast::<VS_FIXEDFILEINFO>();
        let version = format!(
            "{}.{}.{}.{}",
            fixed.dwFileVersionMS >> 16,
            fixed.dwFileVersionMS & 0xFFFF,
            fixed.dwFileVersionLS >> 16,
            fixed.dwFileVersionLS & 0xFFFF
        );
        let description = query("\\VarFileInfo\\Translation")
            .filter(|(_, length)| *length >= 4)
            .and_then(|(translation, _)| {
                let pair = translation.cast::<u16>();
                let (language, page) = (*pair, *pair.add(1));
                let (text, length) = query(&format!("\\StringFileInfo\\{language:04x}{page:04x}\\FileDescription"))?;
                let text = std::slice::from_raw_parts(text.cast::<u16>(), length as usize);
                Some(String::from_utf16_lossy(text).trim_end_matches('\0').trim().to_owned())
            })
            .unwrap_or_default();
        Some((description, version))
    }
}

/// A visible top-level window intersecting a region, front to back.
pub(crate) enum Layer {
    /// Identified window from another app.
    App(Source),
    /// A window Clickiee cannot identify (for example an elevated process).
    Unknown(Rect),
}

/// Visible, uncloaked top-level windows of other processes that intersect
/// `region`, in z-order from front to back. Clickiee's own windows are skipped.
pub(crate) fn layers(region: Rect, limit: usize) -> Vec<Layer> {
    struct Search {
        region: Rect,
        found: Vec<(HWND, Rect)>,
        limit: usize,
    }
    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> i32 {
        let search = unsafe { &mut *(data as *mut Search) };
        unsafe {
            if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
                return 1;
            }
            let mut cloaked = 0u32;
            if DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED as u32,
                (&mut cloaked as *mut u32).cast(),
                4,
            ) == 0
                && cloaked != 0
            {
                return 1;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == std::process::id() {
                return 1;
            }
            let mut bounds = RECT::default();
            if GetWindowRect(hwnd, &mut bounds) == 0 {
                return 1;
            }
            if let Some(visible) = rect_from(bounds).intersection(search.region) {
                search.found.push((hwnd, visible));
            }
        }
        i32::from(search.found.len() < search.limit)
    }
    let mut search = Search {
        region,
        found: Vec::new(),
        limit,
    };
    unsafe {
        EnumWindows(Some(visit), (&mut search as *mut Search) as LPARAM);
    }
    search
        .found
        .into_iter()
        .map(|(hwnd, visible)| match Source::from_window(hwnd, visible.center()) {
            Ok(source) => Layer::App(source),
            Err(_) => Layer::Unknown(visible),
        })
        .collect()
}

struct OleSession;
impl OleSession {
    fn new() -> Option<Self> {
        unsafe { OleInitialize(None).ok().map(|_| Self) }
    }
}
impl Drop for OleSession {
    fn drop(&mut self) {
        unsafe {
            OleUninitialize();
        }
    }
}

/// Runs `run` with a UI Automation client on an OLE-initialized thread.
pub(crate) fn with_uia<T>(run: impl FnOnce(&IUIAutomation) -> Option<T>) -> Option<T> {
    let _ole = OleSession::new()?;
    let automation = unsafe {
        CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?
    };
    run(&automation)
}

/// Reads a browser's address bar through UI Automation (bounded breadth-first walk).
unsafe fn browser_url(uia: &IUIAutomation, source: &Source) -> Option<String> {
    unsafe {
        let root = uia
            .ElementFromHandle(windows::Win32::Foundation::HWND(source.hwnd()))
            .ok()?;
        let walker = uia.ControlViewWalker().ok()?;
        let mut queue = std::collections::VecDeque::from([(root, 0)]);
        for _ in 0..180 {
            let (element, depth) = queue.pop_front()?;
            let kind = element.CurrentControlType().ok();
            if kind == Some(UIA_EditControlTypeId) {
                if element.CurrentIsPassword().ok()?.as_bool() {
                    continue;
                }
                let name = element
                    .CurrentName()
                    .map(|s| s.to_string().to_lowercase())
                    .unwrap_or_default();
                let id = element
                    .CurrentAutomationId()
                    .map(|s| s.to_string().to_lowercase())
                    .unwrap_or_default();
                if name.contains("address")
                    || name.contains("url")
                    || id.contains("address")
                    || id.contains("urlbar")
                {
                    let value = element
                        .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                        .ok()?;
                    return value
                        .CurrentValue()
                        .ok()
                        .map(|s| s.to_string())
                        .filter(|address| !address.trim().is_empty());
                }
            }
            if depth >= 8 || kind == Some(UIA_DocumentControlTypeId) {
                continue;
            }
            let mut child = walker.GetFirstChildElement(&element).ok();
            for _ in 0..45 {
                let Some(next) = child else {
                    break;
                };
                child = walker.GetNextSiblingElement(&next).ok();
                queue.push_back((next, depth + 1));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_main_window_is_left_out_but_menus_and_dialogs_stay() {
        // (is_anchor, same_root_owner, framed)
        assert!(belongs(true, true, true), "the guided window itself");
        assert!(belongs(false, true, true), "a dialog it owns");
        assert!(belongs(false, false, false), "a menu or pop-up has no frame");
        assert!(!belongs(false, false, true), "a second main window of the same app");
    }

    #[test]
    fn sample_points_cover_the_center_and_quarters() {
        let points = sample_points(Rect::new(100, 200, 80, 40));
        assert_eq!(
            points,
            [(140, 220), (120, 210), (160, 210), (120, 230), (160, 230)]
        );
    }

    #[test]
    fn a_target_is_occluded_unless_three_samples_land_on_the_app() {
        const APP: u32 = 7;
        let target = Rect::new(100, 100, 80, 40);
        let app = (Rect::new(0, 0, 800, 600), APP);
        // Nothing covers it.
        assert!(!occluded_by(target, &[app], APP));
        // A dialog from another app covers the whole target.
        let cover = (Rect::new(90, 90, 120, 80), 9);
        assert!(occluded_by(target, &[cover, app], APP));
        // The same window behind the app does not matter.
        assert!(!occluded_by(target, &[app, cover], APP));
        // Covering only the right half leaves center and two left samples: three hits.
        let half = (Rect::new(141, 0, 400, 600), 9);
        assert!(!occluded_by(target, &[half, app], APP));
        // Covering the center and the right half leaves two.
        let most = (Rect::new(130, 0, 400, 600), 9);
        assert!(occluded_by(target, &[most, app], APP));
        // No windows at all: nothing shows the app.
        assert!(occluded_by(target, &[], APP));
    }
}

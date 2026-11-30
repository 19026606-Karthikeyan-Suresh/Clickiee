//! Window identity, staleness checks and the privacy guard.

use super::{display, rect_from};
use crate::{
    platform::{BLOCKED, Context, Point, Rect},
    services::privacy,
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
    Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT},
    Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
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
        if BROWSERS
            .iter()
            .any(|name| self.exe.eq_ignore_ascii_case(name))
        {
            let url = cached_url(self)
                .or_else(|| get_url(self).inspect(|url| remember_url(self, url)))
                .ok_or("Capture paused: Browser address could not be checked.")?;
            if privacy::blocked(&self.exe, &self.title, &url, extra) {
                return Err(BLOCKED.into());
            }
        }
        Ok(())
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

pub(crate) fn window_title(hwnd: HWND) -> String {
    unsafe {
        let mut title = vec![0u16; (GetWindowTextLengthW(hwnd).max(0) as usize + 1).min(32768)];
        let size = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32).max(0) as usize;
        String::from_utf16_lossy(&title[..size])
    }
}

fn process_name(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut image = vec![0u16; 32768];
        let mut length = image.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, image.as_mut_ptr(), &mut length);
        CloseHandle(process);
        (ok != 0).then(|| {
            String::from_utf16_lossy(&image[..length as usize])
                .rsplit('\\')
                .next()
                .unwrap_or("")
                .to_string()
        })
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

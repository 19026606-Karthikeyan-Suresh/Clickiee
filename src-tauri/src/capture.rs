use crate::privacy;
use serde::{Deserialize, Serialize};
use std::{mem::size_of, ptr::null_mut, thread, time::Duration};
use windows::{
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
    Win32::{
        System::{Com::*, Ole::*, WinRT::*},
        UI::Accessibility::*,
    },
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, GetLastError, GlobalFree, HANDLE, HWND, POINT, RECT, SetLastError},
    Graphics::Gdi::*,
    Storage::Xps::PrintWindow,
    System::{DataExchange::*, Memory::*, Threading::*},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    fn from(rect: RECT) -> Self {
        Self {
            x: rect.left,
            y: rect.top,
            w: rect.right - rect.left,
            h: rect.bottom - rect.top,
        }
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let w = self
            .x
            .saturating_add(self.w)
            .min(other.x.saturating_add(other.w))
            - x;
        let h = self
            .y
            .saturating_add(self.h)
            .min(other.y.saturating_add(other.h))
            - y;
        (w > 0 && h > 0).then_some(Self { x, y, w, h })
    }

    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

#[derive(Clone)]
pub struct Source {
    handle: isize,
    pid: u32,
    title: String,
    pub exe: String,
    pub bounds: Rect,
    pub work: Rect,
    pub cursor: (i32, i32),
}

impl Source {
    pub(crate) fn hwnd(&self) -> HWND {
        self.handle as HWND
    }

    pub fn foreground() -> Result<Self, String> {
        let mut cursor = POINT::default();
        if unsafe { GetCursorPos(&mut cursor) } == 0 {
            return Err("The cursor position is unavailable.".into());
        }
        Self::from_window(unsafe { GetForegroundWindow() }, (cursor.x, cursor.y))
    }

    pub fn window_at((x, y): (i32, i32)) -> HWND {
        unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) }
    }

    pub fn at_point(point: (i32, i32)) -> Result<Self, String> {
        Self::from_window(Self::window_at(point), point)
    }

    fn from_window(hwnd: HWND, cursor: (i32, i32)) -> Result<Self, String> {
        unsafe {
            if hwnd.is_null() {
                return Err("The foreground window is unavailable.".into());
            }
            let mut pid = 0;
            let _ = GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == 0 || pid == std::process::id() {
                return Err("Focus another app to capture its content.".into());
            }
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return Err("The foreground app could not be identified.".into());
            }
            let mut image = vec![0u16; 32768];
            let mut length = image.len() as u32;
            let ok = QueryFullProcessImageNameW(process, 0, image.as_mut_ptr(), &mut length);
            CloseHandle(process);
            if ok == 0 {
                return Err("The foreground app could not be identified.".into());
            }
            let exe = String::from_utf16_lossy(&image[..length as usize])
                .rsplit('\\')
                .next()
                .unwrap_or("")
                .to_string();
            let title = window_title(hwnd);
            let mut bounds = RECT::default();
            if GetWindowRect(hwnd, &mut bounds) == 0 {
                return Err("The window position is unavailable.".into());
            }
            let mut monitor = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(
                MonitorFromPoint(
                    POINT {
                        x: cursor.0,
                        y: cursor.1,
                    },
                    MONITOR_DEFAULTTONEAREST,
                ),
                &mut monitor,
            ) == 0
            {
                return Err("The monitor position is unavailable.".into());
            }
            Ok(Self {
                handle: hwnd as isize,
                pid,
                title,
                exe,
                bounds: Rect::from(bounds),
                work: Rect::from(monitor.rcWork),
                cursor,
            })
        }
    }

    pub fn current(&self) -> bool {
        unsafe {
            let mut pid = 0;
            GetForegroundWindow() == self.hwnd()
                && GetWindowThreadProcessId(self.hwnd(), &mut pid) != 0
                && pid == self.pid
        }
    }

    fn context_unchanged(&self) -> bool {
        self.current() && self.title == window_title(self.hwnd())
    }

    pub fn still_at_point(&self) -> bool {
        unsafe {
            let mut pid = 0;
            Self::window_at(self.cursor) == self.hwnd()
                && GetWindowThreadProcessId(self.hwnd(), &mut pid) != 0
                && pid == self.pid
                && self.title == window_title(self.hwnd())
        }
    }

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

    pub fn guard_point(&self, uia: &IUIAutomation, extra: &[String]) -> Result<(), String> {
        if !self.still_at_point() {
            return Err("The window at the pointer changed.".into());
        }
        self.check_privacy(extra, |source| unsafe { browser_url(uia, source) })?;
        if !self.still_at_point() {
            return Err("The window at the pointer changed.".into());
        }
        Ok(())
    }

    fn check_privacy(
        &self,
        extra: &[String],
        get_url: impl FnOnce(&Source) -> Option<String>,
    ) -> Result<(), String> {
        if privacy::blocked(&self.exe, &self.title, "", extra) {
            return Err(BLOCKED.into());
        }
        let browser = [
            "chrome.exe",
            "msedge.exe",
            "firefox.exe",
            "brave.exe",
            "opera.exe",
            "vivaldi.exe",
            "arc.exe",
        ];
        if browser
            .iter()
            .any(|name| self.exe.eq_ignore_ascii_case(name))
        {
            let url =
                get_url(self).ok_or("Capture paused: Browser address could not be checked.")?;
            if privacy::blocked(&self.exe, &self.title, &url, extra) {
                return Err(BLOCKED.into());
            }
        }
        Ok(())
    }
}

fn window_title(hwnd: HWND) -> String {
    unsafe {
        let mut title = vec![0u16; (GetWindowTextLengthW(hwnd).max(0) as usize + 1).min(32768)];
        let size = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32).max(0) as usize;
        String::from_utf16_lossy(&title[..size])
    }
}

pub const BLOCKED: &str = "Capture paused: Sensitive window detected";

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

struct WinRtSession;
impl WinRtSession {
    fn new() -> Option<Self> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED).ok().map(|_| Self) }
    }
}
impl Drop for WinRtSession {
    fn drop(&mut self) {
        unsafe {
            RoUninitialize();
        }
    }
}

fn with_uia<T>(run: impl FnOnce(&IUIAutomation) -> Option<T>) -> Option<T> {
    let _ole = OleSession::new()?;
    let automation = unsafe {
        CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?
    };
    run(&automation)
}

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

fn uia_selection(source: &Source) -> Option<(String, String)> {
    with_uia(|uia| unsafe {
        let focus = uia.GetFocusedElement().ok()?;
        if focus.CurrentProcessId().ok()? as u32 != source.pid
            || focus.CurrentIsPassword().ok()?.as_bool()
        {
            return None;
        }
        let text = focus
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .ok()?;
        let ranges = text.GetSelection().ok()?;
        if ranges.Length().ok()? != 1 {
            return None;
        }
        let range = ranges.GetElement(0).ok()?;
        let selected = range.GetText(16001).ok()?.to_string();
        let paragraph = range
            .Clone()
            .ok()
            .and_then(|paragraph| {
                paragraph.ExpandToEnclosingUnit(TextUnit_Paragraph).ok()?;
                paragraph.GetText(4000).ok().map(|text| text.to_string())
            })
            .unwrap_or_default();
        (!selected.trim().is_empty()).then_some((selected, paragraph))
    })
}

fn password_focused(source: &Source) -> bool {
    with_uia(|uia| unsafe {
        let focus = uia.GetFocusedElement().ok()?;
        Some(
            focus.CurrentProcessId().ok()? as u32 == source.pid
                && focus.CurrentIsPassword().ok()?.as_bool(),
        )
    })
    .unwrap_or(false)
}

unsafe fn clipboard_text(owner: HWND) -> Option<String> {
    unsafe {
        if OpenClipboard(owner) == 0 {
            return None;
        }
        let data = GetClipboardData(13);
        let mut result = None;
        if !data.is_null() {
            let pointer = GlobalLock(data);
            if !pointer.is_null() {
                let count = (GlobalSize(data) / 2).min(16002);
                let slice = std::slice::from_raw_parts(pointer.cast::<u16>(), count);
                result = slice
                    .iter()
                    .position(|&c| c == 0)
                    .map(|n| String::from_utf16_lossy(&slice[..n]));
                GlobalUnlock(data);
            }
        }
        CloseClipboard();
        result
    }
}

fn key(code: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: code,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send(inputs: &[INPUT]) -> bool {
    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        ) == inputs.len() as u32
    }
}

fn clipboard_selection(source: &Source) -> Option<String> {
    let _ole = OleSession::new()?;
    unsafe {
        for _ in 0..20 {
            let pressed = [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
                .into_iter()
                .any(|code| GetAsyncKeyState(i32::from(code)) < 0);
            if !pressed {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        if !source.current()
            || [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
                .into_iter()
                .any(|code| GetAsyncKeyState(i32::from(code)) < 0)
        {
            return None;
        }
        let previous = OleGetClipboard().ok();
        if previous.is_none() && CountClipboardFormats() > 0 {
            return None;
        }
        let before = GetClipboardSequenceNumber();
        if !send(&[
            key(VK_CONTROL, 0, 0),
            key(b'C' as u16, 0, 0),
            key(b'C' as u16, 0, KEYEVENTF_KEYUP),
            key(VK_CONTROL, 0, KEYEVENTF_KEYUP),
        ]) {
            return None;
        }
        for _ in 0..15 {
            thread::sleep(Duration::from_millis(20));
            let current = GetClipboardSequenceNumber();
            if current == before {
                continue;
            }
            let clipboard_owner = GetClipboardOwner();
            let mut pid = 0;
            GetWindowThreadProcessId(clipboard_owner, &mut pid);
            if pid != source.pid {
                return None;
            }
            let text = source
                .current()
                .then(|| clipboard_text(null_mut()))
                .flatten();
            if GetClipboardSequenceNumber() == current {
                OleSetClipboard(previous.as_ref()).ok()?;
                if previous.is_some() {
                    OleFlushClipboard().ok()?;
                }
            }
            return text.filter(|value| !value.trim().is_empty());
        }
        None
    }
}

#[derive(Default, Serialize)]
pub struct Context {
    pub text: String,
    pub paragraph: String,
    pub title: String,
    pub exe: String,
    pub redactions: usize,
}

pub fn describe(source: &Source) -> Context {
    let (title, redactions) = privacy::scrub(&source.title);
    Context {
        title,
        redactions,
        exe: privacy::scrub(&source.exe).0,
        ..Default::default()
    }
}

pub fn selection(source: &Source, blocklist: &[String]) -> Result<(Context, [u8; 32]), String> {
    source.guard(blocklist)?;
    if password_focused(source) {
        return Err(BLOCKED.into());
    }
    let (selected, paragraph) = uia_selection(source)
        .or_else(|| clipboard_selection(source).map(|text| (text, String::new())))
        .ok_or("No selected text was found. Highlight text and try again.")?;
    if !source.context_unchanged() || selected.len() > 16000 {
        return Err("The selection changed or exceeds 16 KB.".into());
    }
    use sha2::{Digest, Sha256};
    let fingerprint = Sha256::digest(selected.as_bytes()).into();
    let mut context = describe(source);
    let (text, text_count) = privacy::scrub(&selected);
    let (paragraph, paragraph_count) = privacy::scrub(&paragraph);
    context.text = text;
    context.paragraph = paragraph;
    context.redactions += text_count + paragraph_count;
    Ok((context, fingerprint))
}

pub fn replace(
    source: &Source,
    text: &str,
    clipboard_owner: isize,
    verify_selection: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if !source.focused_again() {
        return Err("The original window could not be focused.".into());
    }
    verify_selection()?;
    if !source.current() {
        return Err("The selection changed. Capture it again before replacing it.".into());
    }
    unsafe {
        let owner = clipboard_owner as HWND;
        let (previous, sequence) = read_clipboard_backup(owner)?;
        if !source.context_unchanged()
            || [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
                .into_iter()
                .any(|code| GetAsyncKeyState(i32::from(code)) < 0)
        {
            return Err("Release modifier keys and keep the original window focused.".into());
        }
        let copied = write_clipboard(text, owner, Some(sequence))?;
        let sent = source.context_unchanged()
            && send(&[
                key(VK_CONTROL, 0, 0),
                key(b'V' as u16, 0, 0),
                key(b'V' as u16, 0, KEYEVENTF_KEYUP),
                key(VK_CONTROL, 0, KEYEVENTF_KEYUP),
            ]);
        if sent {
            thread::sleep(Duration::from_millis(300));
        }
        restore_clipboard(owner, copied, previous).map_err(|error| {
            if sent {
                format!("Selection replaced. {error}")
            } else {
                error
            }
        })?;
        if !sent {
            return Err("Windows could not replace the selection.".into());
        }
        Ok(())
    }
}

struct ClipboardAccess;

impl ClipboardAccess {
    fn open(owner: HWND) -> Option<Self> {
        for _ in 0..10 {
            if unsafe { OpenClipboard(owner) } != 0 {
                return Some(Self);
            }
            thread::sleep(Duration::from_millis(10));
        }
        None
    }
}

impl Drop for ClipboardAccess {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

struct ClipboardFormat(u32, HANDLE);

impl Drop for ClipboardFormat {
    fn drop(&mut self) {
        if self.1.is_null() {
            return;
        }
        unsafe {
            match self.0 {
                2 | 9 => {
                    DeleteObject(self.1);
                }
                3 => {
                    let picture = GlobalLock(self.1).cast::<METAFILEPICT>();
                    if !picture.is_null() {
                        DeleteMetaFile((*picture).hMF);
                        GlobalUnlock(self.1);
                    }
                    GlobalFree(self.1);
                }
                14 => {
                    DeleteEnhMetaFile(self.1);
                }
                _ => {
                    GlobalFree(self.1);
                }
            }
        }
    }
}

fn read_clipboard_backup(owner: HWND) -> Result<(Vec<ClipboardFormat>, u32), String> {
    const ERROR: &str = "Could not preserve the clipboard for replacement.";
    let _clipboard = ClipboardAccess::open(owner).ok_or(ERROR)?;
    let mut backup = Vec::new();
    let mut format = 0;
    loop {
        unsafe {
            SetLastError(0);
            format = EnumClipboardFormats(format);
            if format == 0 {
                if GetLastError() == 0 {
                    return Ok((backup, GetClipboardSequenceNumber()));
                }
                return Err(ERROR.into());
            }
            // Owner-rendered display formats and private GDI formats require the original owner.
            if matches!(format, 0x80..=0x8e | 0x200..=0x3ff) {
                return Err(ERROR.into());
            }
            let source = GetClipboardData(format);
            if source.is_null() {
                return Err(ERROR.into());
            }
            let data = if format == 14 {
                CopyEnhMetaFileW(source, null_mut())
            } else if matches!(format, 2 | 3 | 9) || GlobalSize(source) != 0 {
                windows_sys::Win32::System::Ole::OleDuplicateData(
                    source,
                    format as u16,
                    GMEM_MOVEABLE,
                )
            } else {
                return Err(ERROR.into());
            };
            if data.is_null() {
                return Err(ERROR.into());
            }
            backup.push(ClipboardFormat(format, data));
        }
    }
}

fn restore_clipboard(
    owner: HWND,
    sequence: u32,
    backup: Vec<ClipboardFormat>,
) -> Result<(), String> {
    const ERROR: &str = "Could not restore the previous clipboard.";
    let _clipboard = ClipboardAccess::open(owner).ok_or(ERROR)?;
    unsafe {
        if GetClipboardSequenceNumber() != sequence || GetClipboardOwner() != owner {
            return Ok(());
        }
        if EmptyClipboard() == 0 {
            return Err(ERROR.into());
        }
        let mut restored = true;
        for mut entry in backup {
            if SetClipboardData(entry.0, entry.1).is_null() {
                restored = false;
            } else {
                entry.1 = null_mut();
            }
        }
        restored.then_some(()).ok_or_else(|| ERROR.into())
    }
}

pub fn copy(text: &str, owner: HWND) -> Result<(), String> {
    write_clipboard(text, owner, None).map(|_| ())
}

fn write_clipboard(text: &str, owner: HWND, sequence: Option<u32>) -> Result<u32, String> {
    let text: Vec<u16> = privacy::scrub(text).0.encode_utf16().chain([0]).collect();
    let clipboard = ClipboardAccess::open(owner).ok_or("Could not open the clipboard.")?;
    unsafe {
        if sequence.is_some_and(|sequence| GetClipboardSequenceNumber() != sequence) {
            return Err("The clipboard changed. Try replacing the selection again.".into());
        }
        let memory = GlobalAlloc(GMEM_MOVEABLE, text.len() * 2);
        if memory.is_null() {
            return Err("Could not allocate clipboard content.".into());
        }
        let pointer = GlobalLock(memory).cast::<u16>();
        if pointer.is_null() {
            GlobalFree(memory);
            return Err("Could not write to the clipboard.".into());
        }
        std::ptr::copy_nonoverlapping(text.as_ptr(), pointer, text.len());
        GlobalUnlock(memory);
        if EmptyClipboard() == 0 || SetClipboardData(13, memory).is_null() {
            GlobalFree(memory);
            return Err("Could not write to the clipboard.".into());
        }
        drop(clipboard);
        Ok(GetClipboardSequenceNumber())
    }
}

pub struct Image {
    pub rect: Rect,
    pixels: Vec<u8>,
}

pub fn snapshot(source: &Source, blocklist: &[String]) -> Result<Image, String> {
    source.guard(blocklist)?;
    if password_focused(source) {
        return Err(BLOCKED.into());
    }
    let rect = source.bounds;
    let (w, h) = (rect.w, rect.h);
    if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > 24_000_000 {
        return Err("This window is too large to capture safely.".into());
    }
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return Err("Could not initialize screen capture.".into());
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bitmap.is_null() || bits.is_null() {
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
            DeleteDC(dc);
            return Err("Could not allocate the window capture.".into());
        }
        let old = SelectObject(dc, bitmap);
        let ok =
            !old.is_null() && PrintWindow(source.hwnd(), dc, 2) != 0 && source.context_unchanged();
        let pixels = ok
            .then(|| std::slice::from_raw_parts(bits.cast::<u8>(), (w * h * 4) as usize).to_vec());
        if !old.is_null() {
            SelectObject(dc, old);
        }
        DeleteObject(bitmap);
        DeleteDC(dc);
        pixels
            .map(|pixels| Image { rect, pixels })
            .ok_or_else(|| "Windows could not capture this window.".into())
    }
}

pub fn desktop_bounds() -> Rect {
    unsafe {
        Rect {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            w: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            h: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

#[derive(Clone, Serialize)]
pub struct OcrLine {
    pub text: String,
    pub rect: Rect,
}

pub struct Masked {
    pub rect: Rect,
    pub text: String,
    pub lines: Vec<OcrLine>,
    pub redactions: usize,
    pub png: Vec<u8>,
}

impl Image {
    pub fn crop(self, selected: Rect) -> Result<Self, String> {
        let rect = self
            .rect
            .intersection(selected)
            .ok_or("Select an area within the original window.")?;
        let x = (rect.x - self.rect.x) as usize;
        let y = (rect.y - self.rect.y) as usize;
        let stride = self.rect.w as usize * 4;
        let mut pixels = Vec::with_capacity((rect.w * rect.h * 4) as usize);
        for row in y..y + rect.h as usize {
            let start = row * stride + x * 4;
            pixels.extend_from_slice(&self.pixels[start..start + rect.w as usize * 4]);
        }
        Ok(Self { rect, pixels })
    }

    pub fn mask(mut self, vision: bool) -> Result<Masked, String> {
        let error = |_| "Capture paused: Windows OCR could not verify the image.".to_owned();
        let _runtime = WinRtSession::new().ok_or("Windows OCR could not initialize.")?;
        let max = OcrEngine::MaxImageDimension().map_err(error)? as i32;
        if self.rect.w > max || self.rect.h > max {
            return Err(
                "This capture exceeds the Windows OCR size limit. Select a smaller region.".into(),
            );
        }
        let writer = DataWriter::new().map_err(error)?;
        for pixel in self.pixels.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        writer.WriteBytes(&self.pixels).map_err(error)?;
        let buffer = writer.DetachBuffer().map_err(error)?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &buffer,
            BitmapPixelFormat::Bgra8,
            self.rect.w,
            self.rect.h,
        )
        .map_err(error)?;
        let engine = OcrEngine::TryCreateFromUserProfileLanguages().map_err(error)?;
        let recognized = engine
            .RecognizeAsync(&bitmap)
            .and_then(|job| job.join())
            .map_err(error)?;
        let mut text = String::new();
        let mut words = Vec::new();
        let mut lines = Vec::new();
        for line in recognized.Lines().map_err(error)? {
            let line_start = text.len();
            let mut extents: Option<(i32, i32, i32, i32)> = None;
            for word in line.Words().map_err(error)? {
                let value = word.Text().map_err(error)?.to_string();
                let bounds = word.BoundingRect().map_err(error)?;
                let x = bounds.X.floor() as i32;
                let y = bounds.Y.floor() as i32;
                let right = (bounds.X + bounds.Width).ceil() as i32;
                let bottom = (bounds.Y + bounds.Height).ceil() as i32;
                if right <= x || bottom <= y {
                    return Err("OCR returned invalid masking coordinates.".into());
                }
                if let Some((_, _, previous_right, _)) = extents {
                    let punctuation = |ch: char| matches!(ch, '-' | '_' | '.' | '/' | '=');
                    let tightly_joined = x >= previous_right - 2
                        && x - previous_right <= (bottom - y) / 6
                        && (value.starts_with(punctuation) || text.ends_with(punctuation));
                    if !tightly_joined {
                        text.push(' ');
                    }
                }
                let start = text.len();
                text.push_str(&value);
                extents = Some(extents.map_or((x, y, right, bottom), |(a, b, c, d)| {
                    (a.min(x), b.min(y), c.max(right), d.max(bottom))
                }));
                words.push((
                    start..text.len(),
                    Rect {
                        x: x - 2,
                        y: y - 2,
                        w: right - x + 4,
                        h: bottom - y + 4,
                    },
                ));
            }
            if let Some((x, y, right, bottom)) = extents {
                lines.push((
                    line_start..text.len(),
                    Rect {
                        x: x + self.rect.x,
                        y: y + self.rect.y,
                        w: right - x,
                        h: bottom - y,
                    },
                ));
            }
            text.push('\n');
        }
        let spans = privacy::matches(&text);
        let mut png = Vec::new();
        if vision {
            if words.is_empty() {
                return Err("Capture paused: Windows OCR found no text to verify.".into());
            }
            let pixels = Rect {
                x: 0,
                y: 0,
                w: self.rect.w,
                h: self.rect.h,
            };
            for (word, rect) in words {
                if spans
                    .iter()
                    .any(|span| span.start < word.end && word.start < span.end)
                {
                    let area = rect
                        .intersection(pixels)
                        .ok_or("OCR masking coordinates are out of range.")?;
                    for row in area.y..area.y + area.h {
                        let start = (row * self.rect.w + area.x) as usize * 4;
                        for pixel in
                            self.pixels[start..start + area.w as usize * 4].chunks_exact_mut(4)
                        {
                            pixel[..3].fill(0);
                        }
                    }
                }
            }
            for pixel in self.pixels.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
            let mut encoder = png::Encoder::new(&mut png, self.rect.w as u32, self.rect.h as u32);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .and_then(|mut writer| writer.write_image_data(&self.pixels))
                .map_err(|_| "Could not prepare the masked image.")?;
        }
        let lines = lines
            .into_iter()
            .filter_map(|(line, rect)| {
                (!spans
                    .iter()
                    .any(|span| span.start < line.end && line.start < span.end))
                .then(|| OcrLine {
                    text: text[line].to_owned(),
                    rect,
                })
            })
            .collect();
        let (text, redactions) = privacy::scrub(&text);
        Ok(Masked {
            rect: self.rect,
            text,
            lines,
            png,
            redactions,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires an installed Windows OCR language pack"]
    fn windows_ocr_masks_secret_pixels() {
        let (width, height) = (760, 200);
        let pixels = unsafe {
            let dc = CreateCompatibleDC(null_mut());
            assert!(!dc.is_null());
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut pixels = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
            assert!(!pixels.is_null());
            let previous = SelectObject(dc, bitmap);
            let bytes =
                std::slice::from_raw_parts_mut(pixels.cast::<u8>(), (width * height * 4) as usize);
            bytes.fill(255);
            let face: Vec<u16> = "Consolas".encode_utf16().chain([0]).collect();
            let font = CreateFontW(-36, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 3, 0, face.as_ptr());
            let old_font = SelectObject(dc, font);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, 0);
            for (row, label) in ["Project review", "TOKEN=secret-test-value"]
                .into_iter()
                .enumerate()
            {
                let text: Vec<u16> = label.encode_utf16().collect();
                assert_ne!(
                    TextOutW(
                        dc,
                        40,
                        24 + row as i32 * 74,
                        text.as_ptr(),
                        text.len() as i32
                    ),
                    0
                );
            }
            GdiFlush();
            let copied = bytes.to_vec();
            SelectObject(dc, old_font);
            SelectObject(dc, previous);
            DeleteObject(font);
            DeleteObject(bitmap);
            DeleteDC(dc);
            copied
        };
        let black_before = pixels
            .chunks_exact(4)
            .filter(|pixel| pixel[..3] == [0; 3])
            .count();
        let masked = Image {
            rect: Rect {
                x: -100,
                y: 60,
                w: width,
                h: height,
            },
            pixels,
        }
        .mask(true)
        .unwrap();
        assert!(masked.text.contains("Project review"));
        assert!(masked.text.contains(privacy::MASK));
        assert!(!masked.text.contains("secret-test-value"));
        assert!(
            masked
                .lines
                .iter()
                .all(|line| line.rect.x >= -100 && line.rect.y >= 60)
        );
        let mut decoder = png::Decoder::new(std::io::Cursor::new(masked.png))
            .read_info()
            .unwrap();
        let mut rgb = vec![0; decoder.output_buffer_size().unwrap()];
        decoder.next_frame(&mut rgb).unwrap();
        assert!(
            rgb.chunks_exact(4)
                .filter(|pixel| pixel[..3] == [0; 3])
                .count()
                > black_before + 500
        );
    }
}

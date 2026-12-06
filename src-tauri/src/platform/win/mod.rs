//! Windows backend for the platform traits.

pub mod audio;
pub mod capture;
pub mod clipboard;
pub mod credentials;
pub mod cursor_shapes;
pub mod cursor_theme;
pub mod display;
pub mod hooks;
pub mod ocr;
pub mod overlay;
pub mod reminder;
pub mod speech;
pub mod uia;
pub mod window;

use super::*;
use windows_sys::Win32::Foundation::RECT;
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};

struct WinRtSession;
impl WinRtSession {
    fn new() -> Option<Self> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED).ok().map(|_| Self) }
    }
}
impl Drop for WinRtSession {
    fn drop(&mut self) {
        unsafe { RoUninitialize(); }
    }
}

pub(crate) fn rect_from(rect: RECT) -> Rect {
    Rect {
        x: rect.left,
        y: rect.top,
        w: rect.right - rect.left,
        h: rect.bottom - rect.top,
    }
}

/// Zero-sized marker that implements every platform trait for Windows.
pub struct Windows;

impl Displays for Windows {
    fn monitors() -> Vec<Monitor> {
        display::monitors()
    }
    fn monitor_at(point: Point) -> Option<Monitor> {
        display::monitor_at(point)
    }
    fn virtual_bounds() -> Rect {
        display::virtual_bounds()
    }
    fn cursor_position() -> Option<Point> {
        display::cursor()
    }
    fn double_click() -> (Duration, Point) {
        display::double_click()
    }
    fn animations_enabled() -> bool {
        display::animations_enabled()
    }
    fn wait_for_frame() {
        display::wait_for_frame()
    }
}

impl InputHooks for Windows {
    fn install(sink: fn(InputEvent)) -> Result<(), String> {
        hooks::install(sink)
    }
}

impl WindowInspector for Windows {
    fn foreground() -> Result<Source, String> {
        Source::foreground()
    }
}

impl ScreenCapture for Windows {
    fn capture_region(region: Rect, blocklist: &[String]) -> Result<(Frame, Source), String> {
        capture::region(region, blocklist)
    }
    fn capture_app(source: &Source, blocklist: &[String]) -> Result<Frame, String> {
        capture::app(source, blocklist)
    }
}

impl TextRecognition for Windows {
    fn mask_scaled(frame: Frame, max_edge: u32) -> Result<Masked, String> {
        ocr::mask_scaled(frame, max_edge)
    }
}

impl TextAccess for Windows {
    fn selection(source: &Source, blocklist: &[String]) -> Result<(Context, [u8; 32], bool), String> {
        clipboard::selection(source, blocklist)
    }
    fn copy(text: &str, owner: isize) -> Result<(), String> {
        clipboard::copy(text, owner)
    }
    fn replace(
        source: &Source,
        text: &str,
        owner: isize,
        verify: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        clipboard::replace(source, text, owner, verify)
    }
}

impl Overlays for Windows {
    fn style(window: isize, style: OverlayStyle) -> Result<(), String> {
        overlay::style(window, style)
    }
    fn move_to(window: isize, rect: Rect) {
        overlay::move_to(window, rect)
    }
}

impl SecretStore for Windows {
    fn read(key: &str) -> Result<String, String> {
        credentials::read(key)
    }
    fn write(key: &str, secret: &str) -> Result<(), String> {
        credentials::write(key, secret)
    }
    fn delete(key: &str) -> Result<(), String> {
        credentials::delete(key)
    }
}

impl Microphone for Windows {
    fn record(max: std::time::Duration) -> Result<Recorder, String> {
        Recorder::start(max)
    }
}

impl Speech for Windows {
    fn voices() -> Result<Vec<VoiceInfo>, String> {
        speech::voices()
    }
    fn speaker(voice: Option<&str>, on_idle: impl Fn() + Send + 'static) -> Result<Speaker, String> {
        Speaker::start(voice, on_idle)
    }
}

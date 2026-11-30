//! Window styles for Clickiee's own surfaces (peek, card, snap, overlay).

use crate::platform::{OverlayStyle, Rect};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};

const WDA_EXCLUDEFROMCAPTURE: u32 = 0x11;

pub fn style(window: isize, style: OverlayStyle) -> Result<(), String> {
    let hwnd = window as HWND;
    unsafe {
        if style.no_activate {
            let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(
                hwnd,
                GWL_EXSTYLE,
                current | (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW) as isize,
            );
        }
        if style.exclude_from_capture && SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) == 0
        {
            return Err("Windows could not exclude a Clickiee surface from capture.".into());
        }
    }
    Ok(())
}

pub fn move_to(window: isize, rect: Rect) {
    unsafe {
        SetWindowPos(
            window as HWND,
            HWND_TOPMOST,
            rect.x,
            rect.y,
            rect.w.max(1),
            rect.h.max(1),
            SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        );
    }
}

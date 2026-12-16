//! Monitors, per-monitor DPI, pointer position and motion preferences.

use super::rect_from;
use crate::platform::{Monitor, Point, Rect};
use std::{mem::size_of, ptr::null_mut, time::Duration};
use windows_sys::Win32::{
    Foundation::{LPARAM, POINT, RECT},
    Graphics::{Dwm::DwmFlush, Gdi::*},
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        Input::KeyboardAndMouse::GetDoubleClickTime,
        WindowsAndMessaging::*,
    },
};

pub fn cursor() -> Option<Point> {
    let mut point = POINT::default();
    (unsafe { GetCursorPos(&mut point) } != 0).then_some((point.x, point.y))
}

pub fn text_pointer_at(point: Point) -> bool {
    let mut info = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
    unsafe {
        GetCursorInfo(&mut info) != 0 && info.flags == CURSOR_SHOWING
            && (info.ptScreenPos.x, info.ptScreenPos.y) == point
            && !info.hCursor.is_null() && info.hCursor == LoadCursorW(null_mut(), IDC_IBEAM)
    }
}

fn describe(handle: HMONITOR) -> Option<Monitor> {
    unsafe {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(handle, &mut info) == 0 {
            return None;
        }
        let (mut dpi_x, mut dpi_y) = (96, 96);
        let scale = if GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) == 0 {
            f64::from(dpi_x) / 96.
        } else {
            1.
        };
        Some(Monitor {
            bounds: rect_from(info.rcMonitor),
            work: rect_from(info.rcWork),
            scale,
        })
    }
}

pub fn monitor_at((x, y): Point) -> Option<Monitor> {
    describe(unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) })
}

pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn visit(handle: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> i32 {
        let found = unsafe { &mut *(data as *mut Vec<Monitor>) };
        if let Some(monitor) = describe(handle) {
            found.push(monitor);
        }
        1
    }
    let mut found: Vec<Monitor> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            null_mut(),
            std::ptr::null(),
            Some(visit),
            (&mut found as *mut Vec<Monitor>) as LPARAM,
        );
    }
    found.sort_by_key(|monitor| (monitor.bounds.x, monitor.bounds.y));
    found
}

pub fn virtual_bounds() -> Rect {
    unsafe {
        Rect {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            w: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            h: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

pub fn double_click() -> (Duration, Point) {
    unsafe {
        (
            Duration::from_millis(u64::from(GetDoubleClickTime().clamp(100, 2000))),
            (
                GetSystemMetrics(SM_CXDOUBLECLK).max(2),
                GetSystemMetrics(SM_CYDOUBLECLK).max(2),
            ),
        )
    }
}

pub fn animations_enabled() -> bool {
    let mut enabled = 1i32;
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut enabled as *mut i32).cast(),
            0,
        )
    };
    ok == 0 || enabled != 0
}

pub fn wait_for_frame() {
    // DwmFlush returns after the next composition pass; fall back to ~120 Hz.
    if unsafe { DwmFlush() } != 0 {
        std::thread::sleep(Duration::from_millis(8));
    }
}

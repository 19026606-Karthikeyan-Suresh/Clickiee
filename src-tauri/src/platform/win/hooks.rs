//! Global low-level mouse and keyboard hooks. They only observe input: every
//! event is passed on to the next hook unchanged.

use crate::platform::{Button, InputEvent, InputKind};
use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN, VK_TAB},
        WindowsAndMessaging::*,
    },
};

static SINK: OnceLock<fn(InputEvent)> = OnceLock::new();

fn translate(message: u32) -> Option<InputKind> {
    Some(match message {
        WM_MOUSEMOVE => InputKind::Move,
        WM_LBUTTONDOWN => InputKind::Down(Button::Left),
        WM_RBUTTONDOWN => InputKind::Down(Button::Right),
        WM_MBUTTONDOWN => InputKind::Down(Button::Middle),
        WM_XBUTTONDOWN => InputKind::Down(Button::X),
        WM_LBUTTONUP => InputKind::Up(Button::Left),
        WM_RBUTTONUP => InputKind::Up(Button::Right),
        WM_MBUTTONUP => InputKind::Up(Button::Middle),
        WM_XBUTTONUP => InputKind::Up(Button::X),
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => InputKind::Wheel,
        _ => return None,
    })
}

unsafe extern "system" fn mouse(code: i32, kind: WPARAM, data: LPARAM) -> LRESULT {
    if code >= 0
        && let (Some(sink), Some(kind)) = (SINK.get(), translate(kind as u32))
    {
        let mouse = unsafe { &*(data as *const MSLLHOOKSTRUCT) };
        sink(InputEvent {
            kind,
            point: (mouse.pt.x, mouse.pt.y),
            at: Instant::now(),
            injected: mouse.flags & LLMHF_INJECTED != 0,
        });
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, kind, data) }
}

unsafe extern "system" fn keyboard(code: i32, kind: WPARAM, data: LPARAM) -> LRESULT {
    if code >= 0
        && kind == WM_KEYDOWN as usize
        && let Some(sink) = SINK.get()
    {
        let key = unsafe { &*(data as *const KBDLLHOOKSTRUCT) };
        if key.flags & LLKHF_INJECTED == 0 {
            // Only Esc, Enter and Tab are reported, and only as which kind
            // they are: no other key code or character leaves the hook.
            let kind = match key.vkCode {
                code if code == u32::from(VK_ESCAPE) => Some(InputKind::Escape),
                code if code == u32::from(VK_RETURN) || code == u32::from(VK_TAB) => {
                    Some(InputKind::Commit)
                }
                _ => None,
            };
            if let Some(kind) = kind {
                sink(InputEvent {
                    kind,
                    point: (0, 0),
                    at: Instant::now(),
                    injected: false,
                });
            }
        }
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, kind, data) }
}

/// Installs both hooks on a dedicated thread with its own message loop. The
/// sink runs on that thread and must return quickly (Windows drops hooks that
/// stall), so it should only forward events to a channel.
pub fn install(sink: fn(InputEvent)) -> Result<(), String> {
    if SINK.set(sink).is_err() {
        return Err("Clickiee input hooks are already installed.".into());
    }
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
        })
        .map_err(|error| error.to_string())?;
    if result.recv_timeout(Duration::from_secs(2)) == Ok(true) {
        Ok(())
    } else {
        Err("Windows could not initialize Clickiee input hooks.".into())
    }
}

use std::{
    mem::{size_of, zeroed},
    os::windows::process::CommandExt,
    process::{Child, Command},
    ptr::{null, null_mut},
};
use super::cursor_shapes::{SHAPES, Shape, render};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
    Graphics::Gdi::*,
    System::Threading::*,
    UI::WindowsAndMessaging::*,
};

const HELPER: &str = "--clickiee-cursor-restore";
const WAIT_MS: u32 = 2000;
const SYNCHRONIZE: u32 = 0x0010_0000;

struct Handle(isize);

impl Handle {
    fn new(raw: HANDLE) -> Result<Self, String> {
        if raw.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(Self(raw as isize))
    }

    fn raw(&self) -> HANDLE {
        self.0 as HANDLE
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.raw()) };
    }
}

fn event_name(token: Uuid, event: &str) -> Vec<u16> {
    format!("Local\\Clickiee.Cursor.{token}.{event}")
        .encode_utf16()
        .chain([0])
        .collect()
}

fn restore() -> Result<(), String> {
    if unsafe { SystemParametersInfoW(SPI_SETCURSORS, 0, null_mut(), 0) } != 0 {
        Ok(())
    } else {
        Err(format!(
            "Windows could not restore the cursor scheme. {}",
            std::io::Error::last_os_error()
        ))
    }
}

pub fn helper() -> Option<i32> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(HELPER) {
        return None;
    }
    let mut run = || -> Option<()> {
        let pid = args.next()?.parse::<u32>().ok()?;
        let token = args.next()?.parse::<Uuid>().ok()?;
        let ready = event_name(token, "ready");
        let stop = event_name(token, "stop");
        unsafe {
            let parent = Handle::new(OpenProcess(SYNCHRONIZE, 0, pid)).ok()?;
            let ready = Handle::new(OpenEventW(EVENT_MODIFY_STATE, 0, ready.as_ptr())).ok()?;
            let stop = Handle::new(OpenEventW(SYNCHRONIZE, 0, stop.as_ptr())).ok()?;
            if SetEvent(ready.raw()) == 0 {
                return None;
            }
            let events = [parent.raw(), stop.raw()];
            let observed = WaitForMultipleObjects(2, events.as_ptr(), 0, INFINITE);
            let restored = restore().is_ok();
            (observed <= WAIT_OBJECT_0 + 1 && restored).then_some(())
        }
    };
    Some(if run().is_some() { 0 } else { 1 })
}

pub struct Theme {
    child: Child,
    stop: Handle,
    /// Installed cursor size and the `SM_CXCURSOR` value it was derived from.
    size: (i32, i32),
    metric: i32,
}

impl Theme {
    pub fn enable() -> Result<Self, String> {
        let token = Uuid::new_v4();
        let ready = event_name(token, "ready");
        let stop = event_name(token, "stop");
        let ready = Handle::new(unsafe { CreateEventW(null(), 1, 0, ready.as_ptr()) })?;
        let stop = Handle::new(unsafe { CreateEventW(null(), 1, 0, stop.as_ptr()) })?;
        let mut child = Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
            .arg(HELPER)
            .arg(std::process::id().to_string())
            .arg(token.to_string())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Could not start cursor restoration. {e}"))?;
        use std::os::windows::io::AsRawHandle;
        let handles = [child.as_raw_handle() as HANDLE, ready.raw()];
        if unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, WAIT_MS) } != WAIT_OBJECT_0 + 1 {
            let _ = child.kill();
            let _ = child.wait();
            return Err("The cursor restore helper did not start.".into());
        }
        let mut theme = Self {
            child,
            stop,
            size: cursor_size(),
            metric: unsafe { GetSystemMetrics(SM_CXCURSOR) },
        };
        theme.install()?;
        Ok(theme)
    }

    fn install(&mut self) -> Result<(), String> {
        let size = self.size;
        install(
            self,
            SHAPES,
            |theme, shape| {
                if !theme.healthy() {
                    return Err("The cursor restore helper stopped.".into());
                }
                set_shape(shape, size)
            },
            Theme::disable,
        )
    }

    /// Re-rasterizes the shapes when the user changes the pointer size or the
    /// system DPI changes, so the plane stays crisp. Returns whether it changed.
    pub fn refresh(&mut self) -> Result<bool, String> {
        let metric = unsafe { GetSystemMetrics(SM_CXCURSOR) };
        if metric <= 0 || metric == self.metric {
            return Ok(false);
        }
        let scale = |value: i32| (value * metric / self.metric.max(1)).clamp(16, 256);
        self.size = (scale(self.size.0), scale(self.size.1));
        self.metric = metric;
        self.install().map(|()| true)
    }

    pub fn healthy(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    pub fn disable(&mut self) -> Result<(), String> {
        use std::os::windows::io::AsRawHandle;
        if self.healthy() {
            unsafe { SetEvent(self.stop.raw()) };
            let result =
                unsafe { WaitForSingleObject(self.child.as_raw_handle() as HANDLE, WAIT_MS) };
            if result == WAIT_OBJECT_0 && self.child.wait().is_ok_and(|exit| exit.success()) {
                return Ok(());
            }
            if self.healthy() {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
        restore()
    }
}

fn install<S, T>(
    state: &mut S,
    shapes: &[T],
    mut set: impl FnMut(&mut S, &T) -> Result<(), String>,
    rollback: impl FnOnce(&mut S) -> Result<(), String>,
) -> Result<(), String> {
    for shape in shapes {
        if let Err(error) = set(state, shape) {
            rollback(state).map_err(|restore| format!("{error} {restore}"))?;
            return Err(error);
        }
    }
    Ok(())
}

fn cursor_size() -> (i32, i32) {
    unsafe {
        let mut info: ICONINFO = zeroed();
        let cursor = LoadCursorW(null_mut(), IDC_ARROW);
        if !cursor.is_null() && GetIconInfo(cursor, &mut info) != 0 {
            let mut bitmap: BITMAP = zeroed();
            let color = !info.hbmColor.is_null();
            let handle = if color { info.hbmColor } else { info.hbmMask };
            let read = GetObjectW(
                handle,
                size_of::<BITMAP>() as i32,
                (&mut bitmap as *mut BITMAP).cast(),
            );
            DeleteObject(info.hbmMask);
            if color {
                DeleteObject(info.hbmColor);
            }
            if read != 0 && bitmap.bmWidth > 0 && bitmap.bmHeight > 1 {
                return (bitmap.bmWidth, bitmap.bmHeight / if color { 1 } else { 2 });
            }
        }
        (
            GetSystemMetrics(SM_CXCURSOR).max(32),
            GetSystemMetrics(SM_CYCURSOR).max(32),
        )
    }
}

fn set_shape(shape: &Shape, (width, height): (i32, i32)) -> Result<(), String> {
    let (sx, sy) = (width as f32 / 32., height as f32 / 32.);
    let hotspot = (
        (shape.hotspot.0 as f32 * sx).round() as u16,
        (shape.hotspot.1 as f32 * sy).round() as u16,
    );
    let pixels = render(shape.art, width, height);
    let mask_stride = (width as usize).div_ceil(32) * 4;
    let mut mask = vec![0u8; mask_stride * height as usize];
    // RT_CURSOR stores the hotspot before a bottom-up 32-bit DIB (straight
    // alpha) and its transparency mask.
    let mut resource = Vec::with_capacity(44 + pixels.len() * 4 + mask.len());
    resource.extend(hotspot.0.to_le_bytes());
    resource.extend(hotspot.1.to_le_bytes());
    resource.extend(40u32.to_le_bytes());
    resource.extend(width.to_le_bytes());
    resource.extend((height * 2).to_le_bytes());
    resource.extend(1u16.to_le_bytes());
    resource.extend(32u16.to_le_bytes());
    resource.extend([0; 24]);
    for row in 0..height as usize {
        let source = height as usize - 1 - row;
        for column in 0..width as usize {
            let pixel = pixels[source * width as usize + column];
            if pixel >> 24 == 0 {
                mask[row * mask_stride + column / 8] |= 0x80 >> (column % 8);
            }
            resource.extend(pixel.to_le_bytes());
        }
    }
    resource.extend(mask);
    unsafe {
        let cursor = CreateIconFromResourceEx(
            resource.as_ptr(),
            resource.len() as u32,
            0,
            0x0003_0000,
            width,
            height,
            LR_DEFAULTCOLOR,
        );
        if cursor.is_null() || SetSystemCursor(cursor, shape.role) == 0 {
            return Err(format!(
                "Windows could not install cursor role {}.",
                shape.role
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolls_back_partial_installation() {
        let mut restored = false;
        let mut installed = Vec::new();
        let result = install(
            &mut restored,
            &[1, 2, 3],
            |_, role| {
                if *role == 2 {
                    return Err("helper exited".into());
                }
                installed.push(*role);
                Ok(())
            },
            |restored| {
                *restored = true;
                Ok(())
            },
        );
        assert_eq!(installed, [1]);
        assert!(restored);
        assert_eq!(result.unwrap_err(), "helper exited");
    }
}

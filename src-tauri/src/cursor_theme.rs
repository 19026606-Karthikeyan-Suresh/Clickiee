use std::{
    mem::{size_of, zeroed},
    os::windows::process::CommandExt,
    process::{Child, Command},
    ptr::{null, null_mut},
};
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
        let mut theme = Self { child, stop };
        let size = cursor_size();
        let result = install(
            &mut theme,
            SHAPES,
            |theme, shape| {
                if !theme.healthy() {
                    return Err("The cursor restore helper stopped.".into());
                }
                set_shape(shape, size)
            },
            Theme::disable,
        );
        result?;
        Ok(theme)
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

type Stroke = &'static [(f32, f32)];
struct Shape(u32, (u32, u32), &'static [Stroke]);

const ARROW: Stroke = &[
    (2., 2.),
    (2., 23.),
    (7., 17.),
    (11., 25.),
    (15., 23.),
    (11., 15.),
    (19., 15.),
    (2., 2.),
];
const RING: Stroke = &[
    (15., 5.),
    (22., 8.),
    (25., 15.),
    (22., 22.),
    (15., 25.),
    (8., 22.),
    (5., 15.),
    (8., 8.),
    (15., 5.),
];
const HORIZONTAL: Stroke = &[
    (9., 8.),
    (2., 15.),
    (9., 22.),
    (2., 15.),
    (28., 15.),
    (21., 8.),
    (28., 15.),
    (21., 22.),
];
const VERTICAL: Stroke = &[
    (8., 9.),
    (15., 2.),
    (22., 9.),
    (15., 2.),
    (15., 28.),
    (8., 21.),
    (15., 28.),
    (22., 21.),
];
const SHAPES: &[Shape] = &[
    Shape(OCR_NORMAL, (2, 2), &[ARROW]),
    Shape(
        OCR_IBEAM,
        (15, 15),
        &[
            &[(10., 4.), (20., 4.)],
            &[(15., 4.), (15., 26.)],
            &[(10., 26.), (20., 26.)],
        ],
    ),
    Shape(
        OCR_WAIT,
        (15, 15),
        &[RING, &[(15., 8.), (15., 15.), (20., 18.)]],
    ),
    Shape(
        OCR_CROSS,
        (15, 15),
        &[
            &[(3., 15.), (11., 15.)],
            &[(19., 15.), (27., 15.)],
            &[(15., 3.), (15., 11.)],
            &[(15., 19.), (15., 27.)],
        ],
    ),
    Shape(
        OCR_UP,
        (15, 2),
        &[&[(8., 10.), (15., 2.), (22., 10.), (15., 2.), (15., 26.)]],
    ),
    Shape(
        OCR_SIZENWSE,
        (15, 15),
        &[&[
            (12., 5.),
            (5., 5.),
            (5., 12.),
            (5., 5.),
            (25., 25.),
            (25., 18.),
            (25., 25.),
            (18., 25.),
        ]],
    ),
    Shape(
        OCR_SIZENESW,
        (15, 15),
        &[&[
            (18., 5.),
            (25., 5.),
            (25., 12.),
            (25., 5.),
            (5., 25.),
            (5., 18.),
            (5., 25.),
            (12., 25.),
        ]],
    ),
    Shape(OCR_SIZEWE, (15, 15), &[HORIZONTAL]),
    Shape(OCR_SIZENS, (15, 15), &[VERTICAL]),
    Shape(OCR_SIZEALL, (15, 15), &[HORIZONTAL, VERTICAL]),
    Shape(OCR_NO, (15, 15), &[RING, &[(8., 8.), (22., 22.)]]),
    Shape(
        OCR_HAND,
        (11, 2),
        &[&[
            (11., 2.),
            (13., 4.),
            (13., 13.),
            (16., 12.),
            (19., 14.),
            (22., 14.),
            (25., 17.),
            (24., 24.),
            (21., 28.),
            (13., 28.),
            (6., 19.),
            (6., 16.),
            (9., 16.),
            (11., 19.),
            (11., 2.),
        ]],
    ),
    Shape(
        OCR_APPSTARTING,
        (2, 2),
        &[
            ARROW,
            &[
                (24., 14.),
                (29., 17.),
                (29., 24.),
                (24., 27.),
                (19., 24.),
                (19., 17.),
                (24., 14.),
            ],
        ],
    ),
];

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

fn distance_squared(x: f32, y: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let t = (((x - a.0) * dx + (y - a.1) * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
    (x - a.0 - t * dx).powi(2) + (y - a.1 - t * dy).powi(2)
}

fn inside(x: f32, y: f32, outline: Stroke) -> bool {
    outline.windows(2).fold(false, |inside, edge| {
        let [(ax, ay), (bx, by)] = [edge[0], edge[1]];
        inside ^ ((ay > y) != (by > y) && x < ax + (y - ay) * (bx - ax) / (by - ay))
    })
}

fn set_shape(shape: &Shape, (width, height): (i32, i32)) -> Result<(), String> {
    let (sx, sy) = (width as f32 / 32., height as f32 / 32.);
    let hotspot = (
        (shape.1.0 as f32 * sx).round() as u16,
        (shape.1.1 as f32 * sy).round() as u16,
    );
    let mask_stride = (width as usize).div_ceil(32) * 4;
    let mut mask = vec![0u8; mask_stride * height as usize];
    // RT_CURSOR stores the hotspot before a bottom-up DIB and its transparency mask.
    let mut resource = Vec::with_capacity(44 + ((width * height) as usize * 4) + mask.len());
    resource.extend(hotspot.0.to_le_bytes());
    resource.extend(hotspot.1.to_le_bytes());
    resource.extend(40u32.to_le_bytes());
    resource.extend(width.to_le_bytes());
    resource.extend((height * 2).to_le_bytes());
    resource.extend(1u16.to_le_bytes());
    resource.extend(32u16.to_le_bytes());
    resource.extend([0; 24]);
    for row in 0..height as usize {
        let y = (height as usize - 1 - row) as f32 / sy;
        for column in 0..width as usize {
            let x = column as f32 / sx;
            let distance = shape
                .2
                .iter()
                .flat_map(|stroke| stroke.windows(2))
                .map(|line| distance_squared(x, y, line[0], line[1]))
                .fold(f32::INFINITY, f32::min);
            let filled = matches!(shape.0, OCR_NORMAL | OCR_HAND | OCR_APPSTARTING)
                && inside(x, y, shape.2[0]);
            let pixel: u32 = if filled && distance > 0.85 {
                0xffa7efc4
            } else if distance <= 3.5 {
                if distance <= 0.85 && !matches!(shape.0, OCR_NORMAL | OCR_HAND) {
                    0xffa7efc4
                } else {
                    0xff101815
                }
            } else {
                mask[row * mask_stride + column / 8] |= 0x80 >> (column % 8);
                0
            };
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
        if cursor.is_null() || SetSystemCursor(cursor, shape.0) == 0 {
            return Err(format!(
                "Windows could not install cursor role {}.",
                shape.0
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

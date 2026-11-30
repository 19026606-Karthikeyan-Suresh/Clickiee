//! Pixel capture. Raw pixels exist only inside a [`Frame`], which is masked by
//! OCR before anything leaves Rust and wiped when dropped.

use super::window::{Layer, Source, layers, with_uia};
use crate::platform::{BLOCKED, Frame, Rect};
use std::{mem::size_of, ptr::null_mut};
use windows_sys::Win32::{Graphics::Gdi::*, Storage::Xps::PrintWindow};

const PIXEL_LIMIT: i64 = 24_000_000;
const LAYER_LIMIT: usize = 64;

/// A GDI bitmap that frees itself, plus a pointer to its pixels.
struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u8,
    rect: Rect,
}

impl Canvas {
    fn new(rect: Rect) -> Result<Self, String> {
        if rect.w <= 0 || rect.h <= 0 || rect.area() > PIXEL_LIMIT {
            return Err("This area is too large to capture safely.".into());
        }
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return Err("Could not initialize screen capture.".into());
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: rect.w,
                    biHeight: -rect.h,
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
                return Err("Could not allocate the capture.".into());
            }
            let previous = SelectObject(dc, bitmap);
            if previous.is_null() {
                DeleteObject(bitmap);
                DeleteDC(dc);
                return Err("Could not initialize screen capture.".into());
            }
            Ok(Self {
                dc,
                bitmap,
                previous,
                bits: bits.cast(),
                rect,
            })
        }
    }

    fn into_frame(self) -> Result<Frame, String> {
        let length = self.rect.area() as usize * 4;
        let pixels = unsafe { std::slice::from_raw_parts(self.bits, length).to_vec() };
        Frame::new(self.rect, pixels)
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            std::ptr::write_bytes(self.bits, 0, self.rect.area() as usize * 4);
            SelectObject(self.dc, self.previous);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

/// Captures one window's own pixels (even when partly covered).
pub fn window(source: &Source, blocklist: &[String]) -> Result<Frame, String> {
    source.guard(blocklist)?;
    if source.password_focused() {
        return Err(BLOCKED.into());
    }
    let canvas = Canvas::new(source.bounds)
        .map_err(|_| "This window is too large to capture safely.".to_owned())?;
    let rendered = unsafe { PrintWindow(source.hwnd(), canvas.dc, 2 /* PW_RENDERFULLCONTENT */) };
    if rendered == 0 || !source.context_unchanged() {
        return Err("Windows could not capture this window.".into());
    }
    canvas.into_frame()
}

/// What to do with each window that a region capture touches.
#[derive(Debug, PartialEq)]
pub(crate) enum Verdict {
    Keep,
    BlackOut(Rect),
    Fail(String),
}

/// Decides how a region capture treats each layer, front to back. Pure, so the
/// rules are unit-tested without real windows.
pub(crate) fn verdicts(
    layers: impl IntoIterator<Item = (Rect, Result<(), String>)>,
) -> Result<Vec<Rect>, String> {
    let mut blackouts = Vec::new();
    for (visible, checked) in layers {
        match verdict(visible, checked) {
            Verdict::Keep => {}
            Verdict::BlackOut(rect) => blackouts.push(rect),
            Verdict::Fail(message) => return Err(message),
        }
    }
    Ok(blackouts)
}

fn verdict(visible: Rect, checked: Result<(), String>) -> Verdict {
    match checked {
        Ok(()) => Verdict::Keep,
        // Sensitive windows are hidden; over-masking a covering window is acceptable.
        Err(message) if message == BLOCKED => Verdict::BlackOut(visible),
        // Anything that could not be verified stops the whole capture.
        Err(message) => Verdict::Fail(message),
    }
}

/// Captures a desktop region across apps. Every window touching the region is
/// privacy-checked first; blocked and unidentifiable windows are blacked out,
/// and an unverifiable one (for example a browser whose address cannot be read)
/// fails the capture closed. Returns the frame and the front-most app window,
/// which supplies the title and app name for context.
pub fn region(region: Rect, blocklist: &[String]) -> Result<(Frame, Source), String> {
    let layers = layers(region, LAYER_LIMIT);
    let front = layers
        .iter()
        .find_map(|layer| match layer {
            Layer::App(source) if source.bounds.contains(region.center().0, region.center().1) => {
                Some(source.clone())
            }
            _ => None,
        })
        .or_else(|| {
            layers.iter().find_map(|layer| match layer {
                Layer::App(source) => Some(source.clone()),
                Layer::Unknown(_) => None,
            })
        })
        .ok_or("Select an area that shows another app.")?;
    let checks = with_uia(|uia| {
        Some(
            layers
                .iter()
                .map(|layer| match layer {
                    Layer::App(source) => {
                        let visible = source.bounds.intersection(region).unwrap_or(region);
                        let checked = source.guard_visible(uia, blocklist).and_then(|()| {
                            if source.current() && source.password_focused() {
                                Err(BLOCKED.to_owned())
                            } else {
                                Ok(())
                            }
                        });
                        (visible, checked)
                    }
                    Layer::Unknown(visible) => (*visible, Err(BLOCKED.to_owned())),
                })
                .collect::<Vec<_>>(),
        )
    })
    .ok_or("Capture paused: Windows could not check the windows in this area.")?;
    let blackouts = verdicts(checks)?;
    let canvas = Canvas::new(region)?;
    unsafe {
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return Err("Could not initialize screen capture.".into());
        }
        let copied = BitBlt(
            canvas.dc,
            0,
            0,
            region.w,
            region.h,
            screen,
            region.x,
            region.y,
            SRCCOPY | CAPTUREBLT,
        );
        ReleaseDC(null_mut(), screen);
        if copied == 0 {
            return Err("Windows could not capture this area.".into());
        }
    }
    let mut frame = canvas.into_frame()?;
    for area in blackouts {
        frame.black_out(area);
    }
    Ok((frame, front))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_blacks_out_blocked_windows_and_fails_closed_when_unverifiable() {
        let a = Rect::new(0, 0, 10, 10);
        let b = Rect::new(5, 5, 10, 10);
        assert_eq!(verdicts([(a, Ok(())), (b, Ok(()))]), Ok(vec![]));
        assert_eq!(
            verdicts([(a, Ok(())), (b, Err(BLOCKED.into()))]),
            Ok(vec![b])
        );
        let unverifiable = "Capture paused: Browser address could not be checked.";
        assert_eq!(
            verdicts([(a, Err(BLOCKED.into())), (b, Err(unverifiable.into()))]),
            Err(unverifiable.to_owned())
        );
    }
}

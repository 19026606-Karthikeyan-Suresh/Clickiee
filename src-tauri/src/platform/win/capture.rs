//! Pixel capture. Raw pixels exist only inside a [`Frame`], which is masked by
//! OCR before anything leaves Rust and wiped when dropped.

use super::window::{Layer, Source, layers, with_uia};
use crate::platform::{BLOCKED, ForegroundScope, Frame, Rect};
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
    let mut frame = grab(region)?;
    for area in blackouts {
        frame.black_out(area);
    }
    Ok((frame, front))
}

/// Copies the screen pixels of `region` (BitBlt in a per-monitor DPI aware
/// process is physical, so one blit spans monitors of different scale).
fn grab(region: Rect) -> Result<Frame, String> {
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
    canvas.into_frame()
}

/// For each layer front to back: its area and whether its pixels may be kept.
/// `Some(check)` is a window of the guided app, kept when its privacy check
/// passes, hidden when it is blocked, and fatal when it cannot be verified.
/// `None` is anything else (another app, or a window Clickiee cannot
/// identify), which is always hidden. Pure, so the policy is unit-tested.
pub(crate) fn keep_areas(
    layers: impl IntoIterator<Item = (Rect, Option<Result<(), String>>)>,
) -> Result<Vec<(Rect, bool)>, String> {
    layers
        .into_iter()
        .map(|(area, check)| match check.map(|checked| verdict(area, checked)) {
            None | Some(Verdict::BlackOut(_)) => Ok((area, false)),
            Some(Verdict::Keep) => Ok((area, true)),
            Some(Verdict::Fail(message)) => Err(message),
        })
        .collect()
}

/// Blacks out every pixel of `frame` that is not shown by a kept layer. Layers
/// are painted back to front, so a window of another app in front of the
/// guided one hides only what it really covers, and one behind hides nothing.
pub(crate) fn black_out_unkept(frame: &mut Frame, layers: &[(Rect, bool)]) {
    let bounds = frame.rect;
    let mut keep = vec![false; bounds.area() as usize];
    for (area, kept) in layers.iter().rev() {
        let Some(area) = area.intersection(bounds) else {
            continue;
        };
        for y in area.y..area.bottom() {
            let start = ((y - bounds.y) * bounds.w + (area.x - bounds.x)) as usize;
            keep[start..start + area.w as usize].fill(*kept);
        }
    }
    for (pixel, kept) in frame.pixels.chunks_exact_mut(4).zip(keep) {
        if !kept {
            pixel.copy_from_slice(&[0, 0, 0, 255]);
        }
    }
}

/// Captures the guided app and nothing else: the joint bounds of its visible
/// windows (popup menus and dialogs included, which `PrintWindow` of the main
/// window would miss), with every pixel not shown by one of them blacked out.
/// The app must own the foreground, and each of its windows passes the
/// privacy guard first.
#[allow(dead_code)] // WALK-PHASE6: remove once the walkthrough actor uses it.
pub fn app(source: &Source, blocklist: &[String]) -> Result<Frame, String> {
    match source.foreground_scope(blocklist) {
        ForegroundScope::Source | ForegroundScope::SameProcess => {}
        ForegroundScope::Blocked => return Err(BLOCKED.into()),
        ForegroundScope::Other | ForegroundScope::Secure => {
            return Err("The app is not in the foreground.".into());
        }
    }
    let frames: Vec<Rect> = source
        .app_windows()
        .iter()
        .filter_map(Source::frame)
        .collect();
    let region = frames
        .iter()
        .copied()
        .reduce(|a, b| {
            let (x, y) = (a.x.min(b.x), a.y.min(b.y));
            Rect::new(x, y, a.right().max(b.right()) - x, a.bottom().max(b.bottom()) - y)
        })
        .and_then(|joint| joint.intersection(super::display::virtual_bounds()))
        .ok_or("The app has no visible window to capture.")?;
    let layers = layers(region, LAYER_LIMIT);
    let checks = with_uia(|uia| {
        Some(
            layers
                .iter()
                .filter_map(|layer| match layer {
                    Layer::App(window) if window.pid() == source.pid() => {
                        let area = window.frame().unwrap_or(window.bounds).intersection(region)?;
                        let checked = window.guard_visible(uia, blocklist).and_then(|()| {
                            if window.current() && window.password_focused() {
                                Err(BLOCKED.to_owned())
                            } else {
                                Ok(())
                            }
                        });
                        Some((area, Some(checked)))
                    }
                    Layer::App(window) => Some((window.bounds.intersection(region)?, None)),
                    Layer::Unknown(area) => Some((*area, None)),
                })
                .collect::<Vec<_>>(),
        )
    })
    .ok_or("Capture paused: Windows could not check the windows in this area.")?;
    let kept = keep_areas(checks)?;
    let mut frame = grab(region)?;
    black_out_unkept(&mut frame, &kept);
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes what a walkthrough would capture of the app you focus, for
    /// eyeballing: `CLICKIEE_APP_PNG=out.png cargo test capture_app_live --
    /// --ignored --nocapture`, then focus the app within five seconds. Open
    /// a menu first to check that popups are included and other apps are black.
    #[test]
    #[ignore = "needs a focused app and a person looking at the result"]
    fn capture_app_live() {
        let Ok(path) = std::env::var("CLICKIEE_APP_PNG") else {
            return;
        };
        std::thread::sleep(std::time::Duration::from_secs(5));
        let source = Source::foreground().unwrap();
        let frame = app(&source, &[]).unwrap();
        println!("captured {} of {}", frame.rect.w * frame.rect.h, source.exe);
        let mut rgba = frame.pixels.clone();
        for pixel in rgba.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        let mut encoder = png::Encoder::new(
            std::io::BufWriter::new(std::fs::File::create(path).unwrap()),
            frame.rect.w as u32,
            frame.rect.h as u32,
        );
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&rgba)
            .unwrap();
    }

    #[test]
    fn app_capture_keeps_only_the_guided_apps_verified_windows() {
        let own = Rect::new(0, 0, 8, 10);
        let other = Rect::new(5, 0, 5, 10);
        let kept = keep_areas([(other, None), (own, Some(Ok(())))]).unwrap();
        assert_eq!(kept, vec![(other, false), (own, true)]);
        // A blocked window of the app is hidden rather than failing the capture.
        let blocked = keep_areas([(own, Some(Err(BLOCKED.to_owned())))]).unwrap();
        assert_eq!(blocked, vec![(own, false)]);
        // One that cannot be verified fails it closed.
        let unverifiable = "Capture paused: Browser address could not be checked.";
        assert_eq!(
            keep_areas([(own, Some(Ok(()))), (own, Some(Err(unverifiable.to_owned())))]),
            Err(unverifiable.to_owned())
        );
    }

    fn white() -> Frame {
        Frame::new(Rect::new(0, 0, 10, 10), vec![255; 10 * 10 * 4]).unwrap()
    }

    #[test]
    fn a_window_in_front_hides_only_what_it_covers() {
        let (own, other) = (Rect::new(0, 0, 8, 10), Rect::new(5, 0, 5, 10));
        let mut frame = white();
        black_out_unkept(&mut frame, &[(other, false), (own, true)]);
        assert_eq!(frame.pixel(2, 3), [255; 4]);
        assert_eq!(frame.pixel(4, 3), [255; 4]);
        // Covered by the other app's window, and outside every window.
        assert_eq!(frame.pixel(6, 3), [0, 0, 0, 255]);
        assert_eq!(frame.pixel(9, 3), [0, 0, 0, 255]);
    }

    #[test]
    fn a_window_behind_the_guided_app_hides_nothing_of_it() {
        let (own, other) = (Rect::new(0, 0, 8, 10), Rect::new(5, 0, 5, 10));
        let mut frame = white();
        black_out_unkept(&mut frame, &[(own, true), (other, false)]);
        assert_eq!(frame.pixel(6, 3), [255; 4]);
        assert_eq!(frame.pixel(7, 9), [255; 4]);
        assert_eq!(frame.pixel(8, 3), [0, 0, 0, 255]);
    }

    #[test]
    fn a_blocked_window_is_hidden_even_when_it_is_the_guided_apps_own() {
        let mut frame = white();
        let popup = Rect::new(2, 2, 4, 4);
        black_out_unkept(
            &mut frame,
            &[(popup, false), (Rect::new(0, 0, 10, 10), true)],
        );
        assert_eq!(frame.pixel(3, 3), [0, 0, 0, 255]);
        assert_eq!(frame.pixel(8, 8), [255; 4]);
    }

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

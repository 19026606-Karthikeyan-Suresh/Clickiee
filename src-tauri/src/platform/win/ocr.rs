//! Windows OCR plus secret masking. This is the only path by which captured
//! pixels become text or images that leave the platform layer.

use crate::{
    platform::{Frame, Masked, OcrLine, Rect},
    services::privacy,
};
use windows::{
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
    Win32::System::WinRT::*,
};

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

pub fn mask(mut frame: Frame, vision: bool) -> Result<Masked, String> {
    let error = |_| "Capture paused: Windows OCR could not verify the image.".to_owned();
    let _runtime = WinRtSession::new().ok_or("Windows OCR could not initialize.")?;
    let max = OcrEngine::MaxImageDimension().map_err(error)? as i32;
    let rect = frame.rect;
    if rect.w > max || rect.h > max {
        return Err(
            "This capture exceeds the Windows OCR size limit. Select a smaller region.".into(),
        );
    }
    let writer = DataWriter::new().map_err(error)?;
    for pixel in frame.pixels.chunks_exact_mut(4) {
        pixel[3] = 255;
    }
    writer.WriteBytes(&frame.pixels).map_err(error)?;
    let buffer = writer.DetachBuffer().map_err(error)?;
    let bitmap =
        SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, rect.w, rect.h)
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
                Rect::new(x - 2, y - 2, right - x + 4, bottom - y + 4),
            ));
        }
        if let Some((x, y, right, bottom)) = extents {
            lines.push((
                line_start..text.len(),
                Rect::new(x + rect.x, y + rect.y, right - x, bottom - y),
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
        let local = Rect::new(0, 0, rect.w, rect.h);
        for (word, area) in words.iter().cloned() {
            if spans
                .iter()
                .any(|span| span.start < word.end && word.start < span.end)
            {
                let area = area
                    .intersection(local)
                    .ok_or("OCR masking coordinates are out of range.")?;
                frame.black_out(area.translated(rect.x, rect.y));
            }
        }
        for pixel in frame.pixels.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        let mut encoder = png::Encoder::new(&mut png, rect.w as u32, rect.h as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .and_then(|mut writer| writer.write_image_data(&frame.pixels))
            .map_err(|_| "Could not prepare the masked image.")?;
    }
    let secret = |range: &std::ops::Range<usize>| {
        spans
            .iter()
            .any(|span| span.start < range.end && range.start < span.end)
    };
    let layout = super::super::layout::table(
        &words
            .iter()
            .map(|(range, area)| super::super::layout::Word {
                text: if secret(range) {
                    privacy::MASK
                } else {
                    &text[range.clone()]
                },
                rect: *area,
            })
            .collect::<Vec<_>>(),
    )
    .map(|table| privacy::scrub(&table).0);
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
        rect,
        text,
        layout,
        lines,
        png,
        redactions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{mem::size_of, ptr::null_mut};
    use windows_sys::Win32::Graphics::Gdi::*;

    /// Prints how Snap reads a screenshot: `CLICKIEE_OCR_IMAGE=path.png
    /// cargo test ocr_reads_image -- --ignored --nocapture`.
    #[test]
    #[ignore = "requires an installed Windows OCR language pack and an image"]
    fn ocr_reads_image() {
        let Ok(path) = std::env::var("CLICKIEE_OCR_IMAGE") else {
            return;
        };
        let mut decoder =
            png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap()));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
        let mut reader = decoder.read_info().unwrap();
        let mut rgba = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut rgba).unwrap();
        let rgba = &rgba[..info.buffer_size()];
        let channels = info.color_type.samples();
        let mut bgra = Vec::with_capacity((info.width * info.height * 4) as usize);
        for pixel in rgba.chunks_exact(channels) {
            let (r, g, b) = if channels >= 3 {
                (pixel[0], pixel[1], pixel[2])
            } else {
                (pixel[0], pixel[0], pixel[0])
            };
            bgra.extend_from_slice(&[b, g, r, 255]);
        }
        let frame =
            Frame::new(Rect::new(0, 0, info.width as i32, info.height as i32), bgra).unwrap();
        let masked = mask(frame, false).unwrap();
        println!(
            "--- OCR text ---
{}
--- layout ---
{}",
            masked.text,
            masked.layout.unwrap_or_default()
        );
    }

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
        let frame = Frame::new(Rect::new(-100, 60, width, height), pixels).unwrap();
        let masked = mask(frame, true).unwrap();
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

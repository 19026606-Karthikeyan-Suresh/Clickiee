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
};
use super::WinRtSession;

/// The extent of dark ink inside this ruled cell, in frame-local coordinates.
fn text_bounds(frame: &Frame, area: Rect) -> Rect {
    let (mut left, mut right, mut top, mut bottom) = (area.right(), area.x, area.bottom(), area.y);
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let i = ((y * frame.rect.w + x) * 4) as usize;
            if frame.pixels[i..i + 3].iter().all(|&v| v < 140) {
                left = left.min(x);
                right = right.max(x + 1);
                top = top.min(y);
                bottom = bottom.max(y + 1);
            }
        }
    }
    if right <= left {
        return area;
    }
    Rect::new(left, top, right - left, bottom - top)
}

/// Enlarge a cell in memory, excluding the rules. Interpolation retains letter
/// shapes on small room codes that the full-page recognizer often confuses.
fn read_cell(
    engine: &OcrEngine,
    frame: &Frame,
    area: Rect,
    max: i32,
    scale: i32,
) -> Option<String> {
    let ink = text_bounds(frame, area);
    let (mut best, mut covered) = read_enlarged(engine, frame, area, max, scale)?;
    if covered + 3 >= ink.right() {
        return Some(best);
    }
    // A missed suffix is visible as ink beyond every recognized word. Try a
    // tighter crop at two sizes and keep the reading covering the most ink.
    let pad = (ink.h / 2).clamp(6, 16);
    let tight =
        Rect::new(ink.x - pad, ink.y - pad, ink.w + 2 * pad, ink.h + 2 * pad).intersection(area)?;
    let interior = Rect::new(area.x + 1, area.y + 1, area.w - 2, area.h - 2);
    for (crop, zoom) in [(interior, 2), (tight, 2), (tight, 4)] {
        if let Some((value, right)) = read_enlarged(engine, frame, crop, max, zoom)
            && right > covered
            && value.chars().count() >= best.chars().count()
        {
            best = value;
            covered = right;
        }
        if covered + 3 >= ink.right() {
            break;
        }
    }
    Some(best)
}

fn read_enlarged(
    engine: &OcrEngine,
    frame: &Frame,
    area: Rect,
    max: i32,
    scale: i32,
) -> Option<(String, i32)> {
    let scale = scale.min(max / area.w).min(max / area.h);
    if scale < 2 || area.area() * i64::from(scale * scale) > 3_000_000 {
        return None;
    }
    let w = area.w * scale;
    let h = area.h * scale;
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let y0 = area.y + y / scale;
        let y1 = (y0 + 1).min(area.bottom() - 1);
        for x in 0..w {
            let x0 = area.x + x / scale;
            let x1 = (x0 + 1).min(area.right() - 1);
            let gray = |x, y| {
                let i = ((y * frame.rect.w + x) * 4) as usize;
                (i32::from(frame.pixels[i])
                    + 2 * i32::from(frame.pixels[i + 1])
                    + i32::from(frame.pixels[i + 2]))
                    / 4
            };
            let dx = x % scale;
            let dy = y % scale;
            let top = gray(x0, y0) * (scale - dx) + gray(x1, y0) * dx;
            let bottom = gray(x0, y1) * (scale - dx) + gray(x1, y1) * dx;
            let v = ((top * (scale - dy) + bottom * dy) / (scale * scale)) as u8;
            pixels.extend_from_slice(&[v, v, v, 255]);
        }
    }
    let enlarged = Frame::new(Rect::new(0, 0, w, h), pixels).ok()?;
    let writer = DataWriter::new().ok()?;
    writer.WriteBytes(&enlarged.pixels).ok()?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &writer.DetachBuffer().ok()?,
        BitmapPixelFormat::Bgra8,
        w,
        h,
    )
    .ok()?;
    let result = engine.RecognizeAsync(&bitmap).ok()?.join().ok()?;
    let mut right = area.x;
    for line in result.Lines().ok()? {
        for word in line.Words().ok()? {
            let bounds = word.BoundingRect().ok()?;
            right = right.max(area.x + ((bounds.X + bounds.Width) / scale as f32).ceil() as i32);
        }
    }
    Some((
        result
            .Text()
            .ok()?
            .to_string()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        right,
    ))
}

pub fn mask(frame: Frame, vision: bool) -> Result<Masked, String> {
    scan(frame, vision, |_| true)
}

/// Vision masking for a walkthrough: OCR and secret blackout run on the
/// full-resolution pixels, and only the PNG sent to the model is downscaled.
pub fn mask_scaled(frame: Frame, max_edge: u32) -> Result<Masked, String> {
    scan_scaled(frame, true, max_edge, |_| true)
}

pub fn scan(
    frame: Frame,
    vision: bool,
    progress: impl FnMut(&crate::services::schedule::ScheduleRow) -> bool,
) -> Result<Masked, String> {
    scan_scaled(frame, vision, u32::MAX, progress)
}

fn scan_scaled(
    mut frame: Frame,
    vision: bool,
    max_edge: u32,
    mut progress: impl FnMut(&crate::services::schedule::ScheduleRow) -> bool,
) -> Result<Masked, String> {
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
    let mut png_size = (rect.w as u32, rect.h as u32);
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
        // Secrets are already black; only now is it safe to shrink the pixels.
        let (mut shrunk, width, height) =
            super::super::frame::downscale_rgba(&frame.pixels, rect.w as u32, rect.h as u32, max_edge);
        png_size = (width, height);
        for pixel in shrunk.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        let mut encoder = png::Encoder::new(&mut png, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let written = encoder
            .write_header()
            .and_then(|mut writer| writer.write_image_data(&shrunk))
            .map_err(|_| "Could not prepare the masked image.");
        shrunk.fill(0);
        written?;
    }
    let secret = |range: &std::ops::Range<usize>| {
        spans
            .iter()
            .any(|span| span.start < range.end && range.start < span.end)
    };
    let safe_words = words
        .iter()
        .map(|(range, area)| super::super::layout::Word {
            text: if secret(range) {
                privacy::MASK
            } else {
                &text[range.clone()]
            },
            rect: *area,
        })
        .collect::<Vec<_>>();
    let grid = (!vision)
        .then(|| super::super::layout::ruled_grid(&frame, &safe_words))
        .flatten();
    let schedule = grid
        .as_ref()
        .map(|rows| {
            crate::services::schedule::read(
                rows,
                |area, scale| read_cell(&engine, &frame, area, max, scale),
                &mut progress,
            )
        })
        .unwrap_or_default();
    let layout = grid
        .map(|rows| {
            rows.into_iter()
                .map(|row| {
                    format!(
                        "| {} |",
                        row.into_iter()
                            .map(|cell| cell.text.replace('|', "/"))
                            .collect::<Vec<_>>()
                            .join(" | ")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .or_else(|| super::super::layout::table(&safe_words))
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
        schedule,
        lines,
        png,
        png_size,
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
        let masked = mask(image_file(&path), false).unwrap();
        println!(
            "--- OCR text ---\n{}\n--- layout ---\n{}",
            masked.text,
            masked.layout.unwrap_or_default()
        );
    }

    fn image_file(path: &str) -> Frame {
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
        Frame::new(Rect::new(0, 0, info.width as i32, info.height as i32), bgra).unwrap()
    }

    #[test]
    #[ignore = "requires an installed English Windows OCR language pack"]
    fn windows_ocr_workshop_schedule_opens_once_with_nine_proposals() {
        use crate::interaction::{Effect, Event, Machine, Surface};
        use std::time::Instant;
        let mut machine = Machine::default();
        let now = Instant::now();
        machine.step(Event::SnapRequested, now);
        machine.step(Event::PointerDown((0, 0)), now);
        machine.step(Event::PointerUp((950, 1180)), now);
        let session = machine.snapshot().session;
        let mut shown = 0;
        let mut drafts = vec![];
        let frame = image_file(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/workshop-schedule.png"
        ));
        let image = scan(frame, false, |row| {
            drafts.push(row.draft("Asia/Singapore"));
            for effect in machine.step(
                Event::Ready {
                    session,
                    surface: Surface::Panel,
                },
                now,
            ) {
                if let Effect::Show {
                    surface: Surface::Panel,
                    ..
                } = effect
                {
                    assert_eq!(drafts.len(), 1);
                    shown += 1;
                }
            }
            true
        })
        .unwrap();
        assert_eq!((shown, image.schedule.len(), drafts.len()), (1, 9, 9));
        let dry_run = "Set up equipment, test workflow and projector; review setup for EXCOs.";
        let expected = [
            ("Dry Run #2", "2026-11-13", dry_run),
            (
                "Lesson 2: Version Control",
                "2026-11-18",
                "Collaborative development and workflow using GitHub.",
            ),
            ("Dry Run #3", "2026-01-08", dry_run),
            (
                "Lesson 3: Modern Frameworks (Part 1)",
                "2026-01-13",
                "Introduction to building applications with React and Next.js.",
            ),
            ("Dry Run #4", "2027-01-15", dry_run),
            (
                "Lesson 4: Modern Frameworks (Part 2) / Project Consultation",
                "2027-01-20",
                "Advanced React/Next.js concepts and live deployment with Vercel.",
            ),
            ("Dry Run #5", "2027-01-22", dry_run),
            (
                "Lesson 5: Backend & Support",
                "2027-01-27",
                "Database integration using Supabase and dedicated project consultation.",
            ),
            ("Dry Run #6", "2027-02-19", dry_run),
        ];
        for (draft, (title, day, notes)) in drafts.iter().zip(expected) {
            assert_eq!(draft.title, title);
            assert_eq!(draft.notes, notes);
            assert_eq!(draft.start, format!("{day}T18:00"));
            assert_eq!(draft.end, format!("{day}T22:00"));
            assert_eq!(
                draft.assumptions.alternative_venues,
                ["SR B5.07/08", "SR B5.11/12"]
            );
        }
    }

    #[test]
    #[ignore = "requires an installed English Windows OCR language pack"]
    fn windows_ocr_assignment_deadline_reads_one_deadline() {
        let frame = image_file(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/assignment-deadline.png"
        ));
        let image = scan(frame, false, |_| true).unwrap();
        assert!(image.schedule.is_empty());
        let now = "2026-12-06T00:00:00Z".parse().unwrap();
        let found =
            crate::services::deadline::from_page(&image.text, chrono_tz::Asia::Singapore, now)
                .expect("one deadline");
        assert_eq!(found.draft.title, "Topic 1 checklist due");
        assert_eq!(found.draft.start, "2026-12-14T22:00");
        assert!(found.details.iter().any(|detail| detail == "Unlimited attempts"));
    }

    #[test]
    #[ignore = "requires an installed Windows OCR language pack"]
    fn windows_ocr_masks_secret_pixels() {
        secret_pixels_are_masked(None);
    }

    #[test]
    #[ignore = "requires an installed Windows OCR language pack"]
    fn windows_ocr_masks_secret_pixels_before_downscaling() {
        secret_pixels_are_masked(Some(380));
    }

    fn secret_pixels_are_masked(scaled: Option<u32>) {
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
        let masked = match scaled {
            Some(edge) => mask_scaled(frame, edge).unwrap(),
            None => mask(frame, true).unwrap(),
        };
        if let Some(edge) = scaled {
            assert!(masked.png_size.0 <= edge && masked.png_size.1 <= edge);
            assert!(masked.png_size.0 < 760);
        } else {
            assert_eq!(masked.png_size, (760, 200));
        }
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
        let info = decoder.next_frame(&mut rgb).unwrap();
        assert_eq!((info.width, info.height), masked.png_size);
        let black_after = rgb
            .chunks_exact(4)
            .filter(|pixel| pixel[..3] == [0; 3])
            .count();
        if scaled.is_some() {
            // The solid box over the secret survives averaging.
            assert!(black_after > 500);
        } else {
            assert!(black_after > black_before + 500);
        }
    }
}

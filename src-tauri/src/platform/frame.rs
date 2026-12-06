//! Raw captured pixels. A `Frame` never leaves Rust: it is cropped, masked and
//! OCR-verified into a [`super::Masked`] value, and its buffer is zeroed on drop
//! so unmasked pixels do not linger in freed memory.

use super::Rect;

/// Top-down 32-bit BGRA pixels covering `rect` in virtual-desktop pixels.
pub struct Frame {
    pub rect: Rect,
    pub(crate) pixels: Vec<u8>,
}

impl Frame {
    pub fn new(rect: Rect, pixels: Vec<u8>) -> Result<Self, String> {
        if rect.w <= 0 || rect.h <= 0 || pixels.len() != rect.area() as usize * 4 {
            return Err("The captured image has an invalid size.".into());
        }
        Ok(Self { rect, pixels })
    }

    /// Paints `area` (virtual-desktop pixels) opaque black. Parts outside the
    /// frame are ignored. Returns whether any pixel was covered.
    pub fn black_out(&mut self, area: Rect) -> bool {
        let Some(area) = self.rect.intersection(area) else {
            return false;
        };
        let stride = self.rect.w as usize * 4;
        for row in (area.y - self.rect.y) as usize..(area.bottom() - self.rect.y) as usize {
            let start = row * stride + (area.x - self.rect.x) as usize * 4;
            for pixel in self.pixels[start..start + area.w as usize * 4].chunks_exact_mut(4) {
                pixel.copy_from_slice(&[0, 0, 0, 255]);
            }
        }
        true
    }

    #[cfg(test)]
    pub(crate) fn pixel(&self, x: i32, y: i32) -> [u8; 4] {
        let index = ((y - self.rect.y) * self.rect.w + (x - self.rect.x)) as usize * 4;
        self.pixels[index..index + 4].try_into().unwrap()
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        for byte in &mut self.pixels {
            // Volatile writes keep the optimizer from eliding the wipe of a dying buffer.
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
    }
}

/// Vision models read images in 28-pixel patches (Qwen2.5-VL).
const PATCH: u32 = 28;

/// The smallest picture Qwen2.5-VL works on. Ollama enlarges anything smaller
/// and answers in the enlarged picture's coordinates.
const MIN_PIXELS: f64 = 1024. * 784.;

/// The size to send so the model works on the picture as it is: both sides
/// multiples of 28, at least `MIN_PIXELS` in all, and no longer than `max_edge`
/// unless the minimum forces it.
pub fn vision_size(w: u32, h: u32, max_edge: u32) -> (u32, u32) {
    let patch = f64::from(PATCH);
    let scale = (f64::from(max_edge) / f64::from(w.max(h).max(1))).min(1.);
    let (fw, fh) = ((f64::from(w) * scale).max(1.), (f64::from(h) * scale).max(1.));
    let near = |v: f64| (v / patch).round().max(1.) * patch;
    let (nw, nh) = (near(fw), near(fh));
    if nw * nh >= MIN_PIXELS {
        return (nw as u32, nh as u32);
    }
    let grow = (MIN_PIXELS / (fw * fh)).sqrt();
    let up = |v: f64| (v * grow / patch).ceil() * patch;
    (up(fw) as u32, up(fh) as u32)
}

/// Resizes 32-bit pixels to exactly `nw` x `nh`. Shrinking on both axes
/// box-filters; anything else samples bilinearly at `(d + 0.5) * from / to - 0.5`,
/// clamped to the edges. Every channel, alpha included, is blended, so
/// black-out regions stay black away from their edge.
pub fn resize_rgba(px: &[u8], w: u32, h: u32, nw: u32, nh: u32) -> Vec<u8> {
    if w == 0 || h == 0 || nw == 0 || nh == 0 || px.len() != (w as usize) * (h as usize) * 4 {
        return px.to_vec();
    }
    let mut out = Vec::with_capacity(nw as usize * nh as usize * 4);
    if nw <= w && nh <= h {
        for dy in 0..nh {
            let y0 = (u64::from(dy) * u64::from(h) / u64::from(nh)) as u32;
            let y1 = ((u64::from(dy + 1) * u64::from(h) / u64::from(nh)) as u32).max(y0 + 1);
            for dx in 0..nw {
                let x0 = (u64::from(dx) * u64::from(w) / u64::from(nw)) as u32;
                let x1 = ((u64::from(dx + 1) * u64::from(w) / u64::from(nw)) as u32).max(x0 + 1);
                let mut sum = [0u32; 4];
                for y in y0..y1.min(h) {
                    let row = y as usize * w as usize * 4;
                    for x in x0..x1.min(w) {
                        let at = row + x as usize * 4;
                        for (channel, total) in sum.iter_mut().enumerate() {
                            *total += u32::from(px[at + channel]);
                        }
                    }
                }
                let count = (y1.min(h) - y0) * (x1.min(w) - x0);
                out.extend(sum.map(|total| ((total + count / 2) / count) as u8));
            }
        }
        return out;
    }
    // For each output column or row: the two source indices and the weight of the second.
    let taps = |from: u32, to: u32| {
        (0..to)
            .map(|d| {
                let at = ((f64::from(d) + 0.5) * f64::from(from) / f64::from(to) - 0.5).clamp(0., f64::from(from - 1));
                let first = at.floor() as u32;
                (first, (first + 1).min(from - 1), at - f64::from(first))
            })
            .collect::<Vec<_>>()
    };
    let (columns, rows) = (taps(w, nw), taps(h, nh));
    for &(y0, y1, fy) in &rows {
        for &(x0, x1, fx) in &columns {
            let at = |x: u32, y: u32, channel: usize| f64::from(px[(y as usize * w as usize + x as usize) * 4 + channel]);
            for channel in 0..4 {
                let top = at(x0, y0, channel) * (1. - fx) + at(x1, y0, channel) * fx;
                let bottom = at(x0, y1, channel) * (1. - fx) + at(x1, y1, channel) * fx;
                out.push((top * (1. - fy) + bottom * fy).round() as u8);
            }
        }
    }
    out
}

/// The picture to send a vision model: resized to the size the model will
/// work on (see [`vision_size`]), so the boxes it gives are in the pixels we
/// know. `max_edge == u32::MAX` leaves the pixels alone (the normal scan path).
pub fn for_vision(px: &[u8], w: u32, h: u32, max_edge: u32) -> (Vec<u8>, u32, u32) {
    if max_edge == u32::MAX || w == 0 || h == 0 || px.len() != (w as usize) * (h as usize) * 4 {
        return (px.to_vec(), w, h);
    }
    let (nw, nh) = vision_size(w, h, max_edge);
    (resize_rgba(px, w, h, nw, nh), nw, nh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrinking_averages_blocks_and_keeps_alpha() {
        // 2x2 down to 1x1 averages every channel.
        let px = [
            0, 0, 0, 255, //
            100, 100, 100, 255, //
            200, 200, 200, 255, //
            100, 0, 100, 255,
        ];
        assert_eq!(resize_rgba(&px, 2, 2, 1, 1), vec![100, 75, 100, 255]);
    }

    #[test]
    fn the_same_size_is_left_alone() {
        let px: Vec<u8> = (0..4 * 3 * 4).map(|n| n as u8).collect();
        assert_eq!(resize_rgba(&px, 4, 3, 4, 3), px);
        let (out, w, h) = for_vision(&px, 4, 3, u32::MAX);
        assert_eq!((w, h), (4, 3));
        assert_eq!(out, px);
    }

    #[test]
    fn enlarging_blends_neighbours_and_holds_the_edges() {
        // 2x1: black then white, enlarged to 4x1: the ends stay, the middle blends.
        let px = [0, 0, 0, 255, 255, 255, 255, 255];
        let out = resize_rgba(&px, 2, 1, 4, 1);
        let reds: Vec<u8> = out.chunks_exact(4).map(|p| p[0]).collect();
        assert_eq!(reds, vec![0, 64, 191, 255]);
        assert!(out.chunks_exact(4).all(|p| p[3] == 255));
    }

    #[test]
    fn vision_pictures_have_the_size_the_model_will_use() {
        let px = vec![255u8; 1366 * 768 * 4];
        let (out, w, h) = for_vision(&px, 1366, 768, 1344);
        assert_eq!((w, h), vision_size(1366, 768, 1344));
        assert_eq!((w, h), (1344, 756));
        assert_eq!(out.len(), w as usize * h as usize * 4);
        assert!(out.iter().all(|byte| *byte == 255));
        // A small window is enlarged to the size the model would enlarge it to.
        let small = vec![9u8; 420 * 300 * 4];
        let (out, w, h) = for_vision(&small, 420, 300, 1344);
        assert_eq!((w, h), (1064, 784));
        assert_eq!(out.len(), w as usize * h as usize * 4);
        // A thin strip keeps a positive height.
        let strip = vec![0u8; 4000 * 10 * 4];
        let (out, w, h) = for_vision(&strip, 4000, 10, 1344);
        assert!(w % 28 == 0 && h >= 1);
        assert_eq!(out.len(), w as usize * h as usize * 4);
    }

    #[test]
    fn vision_size_matches_what_ollama_does() {
        for (from, to) in [
            ((1344, 952), (1344, 952)),
            ((1000, 700), (1092, 756)),
            ((815, 610), (1036, 784)),
            ((420, 300), (1064, 784)),
            ((2560, 1600), (1344, 840)),
            ((1920, 1080), (1344, 756)),
        ] {
            assert_eq!(vision_size(from.0, from.1, 1344), to, "{from:?}");
        }
    }

    #[test]
    fn a_black_out_survives_downscaling() {
        let mut frame = Frame::new(Rect::new(0, 0, 2800, 1960), vec![255; 2800 * 1960 * 4]).unwrap();
        frame.black_out(Rect::new(0, 0, 2800, 1960));
        let (out, ..) = for_vision(&frame.pixels, 2800, 1960, 1344);
        assert!(out.chunks_exact(4).all(|px| px == [0, 0, 0, 255]));
    }

    #[test]
    fn a_black_out_survives_enlarging() {
        let (w, h) = (420u32, 300u32);
        let mut frame = Frame::new(Rect::new(0, 0, w as i32, h as i32), vec![255; (w * h * 4) as usize]).unwrap();
        let hidden = Rect::new(100, 80, 120, 40);
        frame.black_out(hidden);
        let (out, nw, nh) = for_vision(&frame.pixels, w, h, 1344);
        let (sx, sy) = (f64::from(nw) / f64::from(w), f64::from(nh) / f64::from(h));
        // Ignore one source pixel at the edge, where blending with the page is expected.
        let (x0, x1) = (((hidden.x + 1) as f64 * sx).ceil() as u32, ((hidden.right() - 1) as f64 * sx).floor() as u32);
        let (y0, y1) = (((hidden.y + 1) as f64 * sy).ceil() as u32, ((hidden.bottom() - 1) as f64 * sy).floor() as u32);
        for y in y0..y1 {
            for x in x0..x1 {
                let at = (y * nw + x) as usize * 4;
                assert_eq!(out[at..at + 4], [0, 0, 0, 255], "({x}, {y})");
            }
        }
    }

    fn white(rect: Rect) -> Frame {
        Frame::new(rect, vec![255; rect.area() as usize * 4]).unwrap()
    }

    #[test]
    fn black_out_clips_to_the_frame_in_desktop_coordinates() {
        let mut frame = white(Rect::new(-20, 10, 40, 20));
        assert!(frame.black_out(Rect::new(-30, 0, 15, 15)));
        assert_eq!(frame.pixel(-20, 10), [0, 0, 0, 255]);
        assert_eq!(frame.pixel(-16, 14), [0, 0, 0, 255]);
        assert_eq!(frame.pixel(-15, 14), [255; 4]);
        assert_eq!(frame.pixel(-20, 15), [255; 4]);
        assert!(!frame.black_out(Rect::new(100, 100, 5, 5)));
    }

    #[test]
    fn rejects_mismatched_buffers() {
        assert!(Frame::new(Rect::new(0, 0, 2, 2), vec![0; 15]).is_err());
    }
}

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
#[cfg_attr(not(test), allow(dead_code))]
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

/// Box-filters 32-bit pixels down so the longest edge is at most `max_edge`,
/// with both output sides rounded down to a multiple of 28 (never below one
/// pixel). Returns the input unchanged when it already fits. Every channel,
/// alpha included, is averaged, so black-out regions stay black.
pub fn downscale_rgba(px: &[u8], w: u32, h: u32, max_edge: u32) -> (Vec<u8>, u32, u32) {
    if w == 0 || h == 0 || w.max(h) <= max_edge || px.len() != (w as usize) * (h as usize) * 4 {
        return (px.to_vec(), w, h);
    }
    let scale = f64::from(max_edge) / f64::from(w.max(h));
    let side = |extent: u32| {
        let scaled = (f64::from(extent) * scale).floor() as u32;
        match scaled / PATCH * PATCH {
            0 => scaled.max(1),
            rounded => rounded,
        }
    };
    let (nw, nh) = (side(w), side(h));
    let mut out = Vec::with_capacity(nw as usize * nh as usize * 4);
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
    (out, nw, nh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downscale_averages_blocks_and_keeps_alpha() {
        // 2x2 down to 1x1 averages every channel.
        let px = [
            0, 0, 0, 255, //
            100, 100, 100, 255, //
            200, 200, 200, 255, //
            100, 0, 100, 255,
        ];
        let (out, w, h) = downscale_rgba(&px, 2, 2, 1);
        assert_eq!((w, h), (1, 1));
        assert_eq!(out, vec![100, 75, 100, 255]);
    }

    #[test]
    fn downscale_is_a_no_op_when_the_image_fits() {
        let px = vec![7u8; 4 * 3 * 4];
        let (out, w, h) = downscale_rgba(&px, 4, 3, 4);
        assert_eq!((w, h), (4, 3));
        assert_eq!(out, px);
    }

    #[test]
    fn downscaled_sides_are_multiples_of_the_patch_size() {
        let px = vec![255u8; 1366 * 768 * 4];
        let (out, w, h) = downscale_rgba(&px, 1366, 768, 1344);
        assert!(w <= 1344 && w % 28 == 0);
        assert_eq!(h, 728);
        assert_eq!(out.len(), w as usize * h as usize * 4);
        assert!(out.iter().all(|byte| *byte == 255));
        // A thin strip keeps a positive height.
        let strip = vec![0u8; 4000 * 10 * 4];
        let (out, w, h) = downscale_rgba(&strip, 4000, 10, 1344);
        assert!(w <= 1344 && w % 28 == 0);
        assert_eq!(h, 3);
        assert_eq!(out.len(), w as usize * 3 * 4);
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
        let mut frame = Frame::new(Rect::new(0, 0, 100, 56), vec![255; 100 * 56 * 4]).unwrap();
        frame.black_out(Rect::new(0, 0, 100, 56));
        let (out, ..) = downscale_rgba(&frame.pixels, 100, 56, 28);
        assert!(out.chunks_exact(4).all(|px| px == [0, 0, 0, 255]));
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

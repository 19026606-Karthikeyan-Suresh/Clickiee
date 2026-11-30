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

#[cfg(test)]
mod tests {
    use super::*;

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

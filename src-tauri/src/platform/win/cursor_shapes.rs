//! Cursor artwork, rasterized per DPI. Shapes are defined on a 32×32 grid and
//! scaled to the system cursor size, so they stay crisp at 100–300% scaling.
//!
//! The arrow roles use Clickiee's paper plane (nose = hotspot). Text, resize
//! and busy roles keep simple stroked glyphs so their meaning stays familiar.

pub type Stroke = &'static [(f32, f32)];

/// Paper-plane outline, clockwise from the nose. Mirrors `src/assets/paper-plane.svg`.
pub const PLANE_BODY: Stroke = &[(2., 2.), (29., 11.), (15., 15.), (11., 29.)];
/// The folded lower wing, drawn darker for depth.
pub const PLANE_LOWER_WING: Stroke = &[(2., 2.), (15., 15.), (11., 29.)];
/// Center crease from the nose to the tail notch.
pub const PLANE_CREASE: Stroke = &[(2., 2.), (15., 15.)];

const MINT: [f32; 3] = [167., 239., 196.];
const MINT_SHADE: [f32; 3] = [98., 193., 147.];
const CREASE: [f32; 3] = [30., 58., 46.];
const INK: [f32; 3] = [16., 24., 21.];

#[derive(Clone, Copy)]
pub enum Art {
    /// The paper plane, optionally with a small badge behind its tail.
    Plane(Badge),
    /// Stroked glyph; `filled` fills the first stroke as a closed outline.
    Strokes(&'static [Stroke]),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Badge {
    None,
    /// Link/clickable: a solid dot.
    Dot,
    /// Working in background: an open ring.
    Ring,
}

const ARROW_UP: Stroke = &[(8., 10.), (15., 2.), (22., 10.), (15., 2.), (15., 26.)];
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

pub struct Shape {
    pub role: u32,
    pub hotspot: (u32, u32),
    pub art: Art,
}

use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const SHAPES: &[Shape] = &[
    Shape {
        role: OCR_NORMAL,
        hotspot: (2, 2),
        art: Art::Plane(Badge::None),
    },
    Shape {
        role: OCR_HAND,
        hotspot: (2, 2),
        art: Art::Plane(Badge::Dot),
    },
    Shape {
        role: OCR_APPSTARTING,
        hotspot: (2, 2),
        art: Art::Plane(Badge::Ring),
    },
    Shape {
        role: OCR_IBEAM,
        hotspot: (15, 15),
        art: Art::Strokes(&[
            &[(10., 4.), (20., 4.)],
            &[(15., 4.), (15., 26.)],
            &[(10., 26.), (20., 26.)],
        ]),
    },
    Shape {
        role: OCR_WAIT,
        hotspot: (15, 15),
        art: Art::Strokes(&[RING, &[(15., 8.), (15., 15.), (20., 18.)]]),
    },
    Shape {
        role: OCR_CROSS,
        hotspot: (15, 15),
        art: Art::Strokes(&[
            &[(3., 15.), (11., 15.)],
            &[(19., 15.), (27., 15.)],
            &[(15., 3.), (15., 11.)],
            &[(15., 19.), (15., 27.)],
        ]),
    },
    Shape {
        role: OCR_UP,
        hotspot: (15, 2),
        art: Art::Strokes(&[ARROW_UP]),
    },
    Shape {
        role: OCR_SIZENWSE,
        hotspot: (15, 15),
        art: Art::Strokes(&[&[
            (12., 5.),
            (5., 5.),
            (5., 12.),
            (5., 5.),
            (25., 25.),
            (25., 18.),
            (25., 25.),
            (18., 25.),
        ]]),
    },
    Shape {
        role: OCR_SIZENESW,
        hotspot: (15, 15),
        art: Art::Strokes(&[&[
            (18., 5.),
            (25., 5.),
            (25., 12.),
            (25., 5.),
            (5., 25.),
            (5., 18.),
            (5., 25.),
            (12., 25.),
        ]]),
    },
    Shape {
        role: OCR_SIZEWE,
        hotspot: (15, 15),
        art: Art::Strokes(&[HORIZONTAL]),
    },
    Shape {
        role: OCR_SIZENS,
        hotspot: (15, 15),
        art: Art::Strokes(&[VERTICAL]),
    },
    Shape {
        role: OCR_SIZEALL,
        hotspot: (15, 15),
        art: Art::Strokes(&[HORIZONTAL, VERTICAL]),
    },
    Shape {
        role: OCR_NO,
        hotspot: (15, 15),
        art: Art::Strokes(&[RING, &[(8., 8.), (22., 22.)]]),
    },
];

fn distance_squared(x: f32, y: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let t = (((x - a.0) * dx + (y - a.1) * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
    (x - a.0 - t * dx).powi(2) + (y - a.1 - t * dy).powi(2)
}

fn closed_edges(outline: Stroke) -> impl Iterator<Item = ((f32, f32), (f32, f32))> {
    outline
        .iter()
        .copied()
        .zip(outline.iter().copied().cycle().skip(1))
}

fn inside(x: f32, y: f32, outline: Stroke) -> bool {
    closed_edges(outline).fold(false, |inside, ((ax, ay), (bx, by))| {
        inside ^ ((ay > y) != (by > y) && x < ax + (y - ay) * (bx - ax) / (by - ay))
    })
}

fn edge_distance(x: f32, y: f32, outline: Stroke) -> f32 {
    closed_edges(outline)
        .map(|(a, b)| distance_squared(x, y, a, b))
        .fold(f32::INFINITY, f32::min)
        .sqrt()
}

fn stroke_distance(x: f32, y: f32, strokes: &[Stroke]) -> f32 {
    strokes
        .iter()
        .flat_map(|stroke| stroke.windows(2))
        .map(|line| distance_squared(x, y, line[0], line[1]))
        .fold(f32::INFINITY, f32::min)
        .sqrt()
}

/// The color of one sample point in grid units, or `None` when transparent.
fn sample(art: Art, x: f32, y: f32) -> Option<[f32; 3]> {
    match art {
        Art::Plane(badge) => {
            let badge_center = (24.5, 24.5);
            let badge_distance =
                ((x - badge_center.0).powi(2) + (y - badge_center.1).powi(2)).sqrt();
            match badge {
                Badge::Dot if badge_distance <= 3.2 => return Some(MINT),
                Badge::Dot if badge_distance <= 4.6 => return Some(INK),
                Badge::Ring if (badge_distance - 4.).abs() <= 0.9 => return Some(MINT),
                Badge::Ring if (badge_distance - 4.).abs() <= 2. => return Some(INK),
                _ => {}
            }
            let edge = edge_distance(x, y, PLANE_BODY);
            let within = inside(x, y, PLANE_BODY);
            if edge <= 0.8 || (!within && edge <= 1.6) {
                Some(INK)
            } else if !within {
                None
            } else if stroke_distance(x, y, &[PLANE_CREASE]) <= 0.55 {
                Some(CREASE)
            } else if inside(x, y, PLANE_LOWER_WING) {
                Some(MINT_SHADE)
            } else {
                Some(MINT)
            }
        }
        Art::Strokes(strokes) => {
            let distance = stroke_distance(x, y, strokes);
            if distance <= 0.85 {
                Some(MINT)
            } else if distance <= 3.0 {
                Some(INK)
            } else {
                None
            }
        }
    }
}

/// Rasterizes `art` to `width`×`height` straight-alpha ARGB pixels, top row
/// first, with 4×4 supersampling for smooth edges.
pub fn render(art: Art, width: i32, height: i32) -> Vec<u32> {
    const SAMPLES: i32 = 4;
    let (sx, sy) = (32. / width as f32, 32. / height as f32);
    let mut pixels = Vec::with_capacity((width * height) as usize);
    for row in 0..height {
        for column in 0..width {
            let mut color = [0f32; 3];
            let mut coverage = 0f32;
            for i in 0..SAMPLES {
                for j in 0..SAMPLES {
                    let x = (column as f32 + (i as f32 + 0.5) / SAMPLES as f32) * sx;
                    let y = (row as f32 + (j as f32 + 0.5) / SAMPLES as f32) * sy;
                    if let Some(sampled) = sample(art, x, y) {
                        coverage += 1.;
                        for (total, channel) in color.iter_mut().zip(sampled) {
                            *total += channel;
                        }
                    }
                }
            }
            let pixel = if coverage == 0. {
                0
            } else {
                let alpha = (coverage / (SAMPLES * SAMPLES) as f32 * 255.).round() as u32;
                let [r, g, b] = color.map(|total| (total / coverage).round() as u32);
                alpha << 24 | r << 16 | g << 8 | b
            };
            pixels.push(pixel);
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svg_points(id: &str) -> Vec<(f32, f32)> {
        let svg = include_str!("../../../../src/assets/paper-plane.svg");
        let tag = svg
            .split('<')
            .find(|tag| tag.contains(&format!("id=\"{id}\"")))
            .unwrap();
        let points = tag.split("points=\"").nth(1).unwrap().split('"').next().unwrap();
        points
            .split_whitespace()
            .map(|pair| {
                let (x, y) = pair.split_once(',').unwrap();
                (x.parse().unwrap(), y.parse().unwrap())
            })
            .collect()
    }

    #[test]
    fn paper_plane_matches_the_svg_used_by_the_webviews() {
        assert_eq!(svg_points("body"), PLANE_BODY);
        assert_eq!(svg_points("lower-wing"), PLANE_LOWER_WING);
        assert_eq!(svg_points("crease"), PLANE_CREASE);
    }

    #[test]
    fn plane_renders_opaque_at_the_hotspot_and_transparent_outside() {
        for size in [32, 48, 64, 96] {
            let pixels = render(Art::Plane(Badge::None), size, size);
            let at = |x: f32, y: f32| {
                let column = (x * size as f32 / 32.) as i32;
                let row = (y * size as f32 / 32.) as i32;
                pixels[(row * size + column) as usize]
            };
            assert!(at(3., 3.) >> 24 > 0, "nose visible at {size}px");
            assert_eq!(at(28., 28.) >> 24, 0, "tail corner clear at {size}px");
            assert_eq!(at(9., 15.) >> 24, 255, "lower wing solid at {size}px");
            assert_eq!(at(20., 11.) & 0x00ff_ffff, 0x00a7_efc4, "upper wing mint");
        }
    }
}

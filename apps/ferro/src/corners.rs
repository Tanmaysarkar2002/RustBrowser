//! Rounded corners for the page card.
//!
//! CEF cannot clip a browser view to a rounded shape, but it can draw
//! translucent overlays above it. So each corner of the page gets a small
//! overlay that paints the window background outside a quarter circle and
//! leaves the inside clear. This module computes those masks; `shell.rs`
//! turns each run into a solid panel.

/// Which corner of a rectangle a mask covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    pub const ALL: [Self; 4] = [
        Self::TopLeft,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomRight,
    ];
}

/// A horizontal run of pixels painted with the same opacity, in the mask's
/// own `radius × radius` coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    /// How much of each pixel lies outside the curve (255: all of it).
    pub alpha: u8,
}

/// Samples per pixel side for anti-aliasing.
const SAMPLES: i32 = 4;

/// The runs that mask one corner of radius `radius`: what lies outside the
/// quarter circle, with partly covered pixels at partial opacity.
pub fn mask(radius: i32, corner: Corner) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for y in 0..radius {
        for x in 0..radius {
            let alpha = outside(radius, x, y);
            if alpha == 0 {
                continue;
            }
            // Mirror the top-left mask into the requested corner.
            let (mx, my) = match corner {
                Corner::TopLeft => (x, y),
                Corner::TopRight => (radius - 1 - x, y),
                Corner::BottomLeft => (x, radius - 1 - y),
                Corner::BottomRight => (radius - 1 - x, radius - 1 - y),
            };
            runs.push(Run {
                x: mx,
                y: my,
                width: 1,
                alpha,
            });
        }
    }
    runs.sort_by_key(|r| (r.y, r.x));
    // Merge neighbours with the same opacity into one run.
    let mut merged: Vec<Run> = Vec::with_capacity(runs.len());
    for run in runs {
        match merged.last_mut() {
            Some(last)
                if last.y == run.y && last.x + last.width == run.x && last.alpha == run.alpha =>
            {
                last.width += 1;
            }
            _ => merged.push(run),
        }
    }
    merged
}

/// Opacity of the top-left mask's pixel (x, y): the share of it outside the
/// circle centred on (radius, radius).
fn outside(radius: i32, x: i32, y: i32) -> u8 {
    let r = f64::from(radius);
    let mut hits = 0;
    for sy in 0..SAMPLES {
        for sx in 0..SAMPLES {
            let px = f64::from(x) + (f64::from(sx) + 0.5) / f64::from(SAMPLES);
            let py = f64::from(y) + (f64::from(sy) + 0.5) / f64::from(SAMPLES);
            if (r - px).hypot(r - py) > r {
                hits += 1;
            }
        }
    }
    u8::try_from(hits * 255 / (SAMPLES * SAMPLES)).unwrap_or(u8::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha_at(runs: &[Run], x: i32, y: i32) -> u8 {
        runs.iter()
            .find(|r| r.y == y && (r.x..r.x + r.width).contains(&x))
            .map_or(0, |r| r.alpha)
    }

    #[test]
    fn the_corner_pixel_is_masked_and_the_inside_is_clear() {
        let runs = mask(10, Corner::TopLeft);
        assert_eq!(alpha_at(&runs, 0, 0), 255);
        assert_eq!(alpha_at(&runs, 9, 9), 0);
        assert_eq!(alpha_at(&runs, 9, 0), 0, "the edge row ends at the curve");
        // Some pixels on the curve are partly covered (anti-aliasing).
        assert!(runs.iter().any(|r| r.alpha > 0 && r.alpha < 255));
    }

    #[test]
    fn corners_are_mirror_images() {
        let r = 10;
        let tl = mask(r, Corner::TopLeft);
        let br = mask(r, Corner::BottomRight);
        let tr = mask(r, Corner::TopRight);
        for y in 0..r {
            for x in 0..r {
                let a = alpha_at(&tl, x, y);
                assert_eq!(a, alpha_at(&br, r - 1 - x, r - 1 - y));
                assert_eq!(a, alpha_at(&tr, r - 1 - x, y));
            }
        }
    }

    #[test]
    fn runs_are_merged_and_stay_inside_the_mask() {
        let runs = mask(12, Corner::BottomLeft);
        // Row 11 (the bottom edge) starts with a solid run several pixels long.
        assert!(
            runs.iter()
                .any(|r| r.y == 11 && r.x == 0 && r.width > 1 && r.alpha == 255)
        );
        for r in &runs {
            assert!(r.x >= 0 && r.y >= 0 && r.x + r.width <= 12 && r.y < 12);
        }
        assert!(runs.len() < 12 * 12 / 2, "{} runs", runs.len());
    }
}

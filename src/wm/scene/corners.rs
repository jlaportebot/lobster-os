//! Anti-aliased rounded corners: coverage of each pixel of a corner square.

/// Corner radius of a floating window.
pub const RADIUS: usize = 10;
/// Samples per pixel along each axis when measuring coverage.
const SAMPLES: usize = 8;
const FULL: usize = 255;

/// Coverage of the pixels of one corner square, `[row][column]`, for the
/// top-left corner (mirror the indices for the other three).
pub type Corner = [[u8; RADIUS]; RADIUS];

/// How much of each pixel lies inside the rounded window.
pub const FILL: Corner = quarter_disc(RADIUS);

/// How much of each pixel lies strictly inside the one-pixel border ring.
pub const INNER: Corner = quarter_disc(RADIUS - 1);

/// How much of each pixel lies in the one-pixel line along the rounded edge.
pub const EDGE: Corner = ring();

/// Coverage of a quarter disc of `radius` pixels centred on the square's
/// bottom-right corner, sampled on a regular grid.
const fn quarter_disc(radius: usize) -> Corner {
    let mut mask = [[0u8; RADIUS]; RADIUS];
    // Work in half-sample units so that sample centres are integers.
    let unit = 2 * SAMPLES;
    let centre = RADIUS * unit;
    let limit = (radius * unit) * (radius * unit);
    let mut row = 0;
    while row < RADIUS {
        let mut col = 0;
        while col < RADIUS {
            let mut inside = 0;
            let mut sample = 0;
            while sample < SAMPLES * SAMPLES {
                let dx = centre - (col * unit + 2 * (sample % SAMPLES) + 1);
                let dy = centre - (row * unit + 2 * (sample / SAMPLES) + 1);
                if dx * dx + dy * dy <= limit {
                    inside += 1;
                }
                sample += 1;
            }
            let total = SAMPLES * SAMPLES;
            mask[row][col] = ((inside * FULL + total / 2) / total) as u8;
            col += 1;
        }
        row += 1;
    }
    mask
}

/// The outer disc minus the disc one pixel smaller.
const fn ring() -> Corner {
    let outer = quarter_disc(RADIUS);
    let inner = quarter_disc(RADIUS - 1);
    let mut mask = [[0u8; RADIUS]; RADIUS];
    let mut row = 0;
    while row < RADIUS {
        let mut col = 0;
        while col < RADIUS {
            mask[row][col] = outer[row][col] - inner[row][col];
            col += 1;
        }
        row += 1;
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_corner_tip_is_empty_and_the_inside_is_full() {
        assert_eq!(FILL[0][0], 0);
        assert_eq!(FILL[RADIUS - 1][RADIUS - 1], 255);
    }

    #[test]
    fn coverage_is_symmetric_and_grows_towards_the_centre() {
        for row in 0..RADIUS {
            for col in 0..RADIUS {
                assert_eq!(FILL[row][col], FILL[col][row]);
                if col > 0 {
                    assert!(FILL[row][col] >= FILL[row][col - 1]);
                }
            }
        }
    }

    #[test]
    fn the_curve_is_anti_aliased() {
        let partial = FILL.iter().flatten().filter(|&&c| c > 0 && c < 255);
        assert!(partial.count() >= RADIUS);
    }

    #[test]
    fn the_covered_area_is_that_of_a_quarter_disc() {
        let sum: usize = FILL.iter().flatten().map(|&c| usize::from(c)).sum();
        // pi/4 * r^2 = 78.5 pixels.
        assert!((77 * FULL..=80 * FULL).contains(&sum), "{sum}");
    }

    #[test]
    fn the_edge_line_meets_the_straight_edges() {
        assert_eq!(EDGE[0][RADIUS - 1], 255);
        assert_eq!(EDGE[RADIUS - 1][0], 255);
        assert_eq!(EDGE[1][RADIUS - 1], 0);
    }

    #[test]
    fn inner_plus_edge_equals_fill() {
        for r in 0..RADIUS {
            for c in 0..RADIUS {
                assert_eq!(
                    u16::from(INNER[r][c]) + u16::from(EDGE[r][c]),
                    u16::from(FILL[r][c]),
                    "corner ({r},{c})"
                );
            }
        }
    }
}

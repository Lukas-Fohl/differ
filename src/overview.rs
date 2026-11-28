//! Geometry for the clickable change-overview strip beside the diff.

use crate::view::DisplayRow;

/// Scroll offset that centres the viewport on a click at `fraction` (0 = top,
/// 1 = bottom) of the overview strip, clamped to the scrollable range.
pub fn scroll_offset_for(fraction: f32, viewport_height: f32, content_height: f32) -> f32 {
    if !fraction.is_finite() || !viewport_height.is_finite() || !content_height.is_finite() {
        return 0.0;
    }
    let max = (content_height - viewport_height).max(0.0);
    (fraction.clamp(0.0, 1.0) * content_height - viewport_height / 2.0).clamp(0.0, max)
}

/// The part of the strip (as top/bottom fractions) that is currently visible.
pub fn visible_fraction(offset: f32, viewport_height: f32, content_height: f32) -> (f32, f32) {
    if content_height <= 0.0 || !content_height.is_finite() {
        return (0.0, 1.0);
    }
    let top = (offset / content_height).clamp(0.0, 1.0);
    let bottom = ((offset + viewport_height) / content_height).clamp(top, 1.0);
    (top, bottom)
}

/// First diff line shown at or below a vertical scroll offset, given the
/// height of one display row including spacing.
pub fn top_line(rows: &[DisplayRow], offset: f32, row_pitch: f32) -> Option<usize> {
    let first = if offset.is_finite() && row_pitch > 0.0 {
        (offset.max(0.0) / row_pitch) as usize
    } else {
        0
    };
    rows.get(first..)?
        .iter()
        .find_map(|row| row.left.or(row.right))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_line_skips_gap_rows() {
        let row = |left, gap| DisplayRow {
            left,
            right: None,
            gap,
        };
        let rows = [row(Some(0), None), row(None, Some(9)), row(Some(12), None)];
        assert_eq!(top_line(&rows, 0.0, 20.0), Some(0));
        assert_eq!(top_line(&rows, 25.0, 20.0), Some(12));
        assert_eq!(top_line(&rows, 500.0, 20.0), None);
        assert_eq!(top_line(&rows, f32::NAN, 20.0), Some(0));
    }

    #[test]
    fn clicks_centre_the_viewport_and_clamp_at_both_ends() {
        assert_eq!(scroll_offset_for(0.5, 100.0, 1000.0), 450.0);
        assert_eq!(scroll_offset_for(0.0, 100.0, 1000.0), 0.0);
        assert_eq!(scroll_offset_for(1.0, 100.0, 1000.0), 900.0);
        assert_eq!(scroll_offset_for(2.0, 100.0, 1000.0), 900.0);
        assert_eq!(scroll_offset_for(0.5, 100.0, 50.0), 0.0);
        assert_eq!(scroll_offset_for(f32::NAN, 100.0, 1000.0), 0.0);
    }

    #[test]
    fn visible_fraction_tracks_the_viewport() {
        assert_eq!(visible_fraction(450.0, 100.0, 1000.0), (0.45, 0.55));
        assert_eq!(visible_fraction(0.0, 100.0, 0.0), (0.0, 1.0));
        assert_eq!(visible_fraction(950.0, 100.0, 1000.0), (0.95, 1.0));
    }
}

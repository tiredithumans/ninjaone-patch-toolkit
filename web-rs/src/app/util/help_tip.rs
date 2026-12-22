//! Where the definition box (`help_tip::HelpTip`) goes: beside its term and inside
//! the window.

/// The widest the box gets; a sentence or two wraps to a few lines.
const MAX_WIDTH: f64 = 340.0;
/// Between the box and the window's edge.
const MARGIN: f64 = 8.0;
/// Between the box and its term.
const GAP: f64 = 6.0;

/// The box's inline style, from its term's edges and the window's size: under the
/// term, or over it once the term is in the lower part of the window.
pub(crate) fn help_tip_style(
    left: f64,
    top: f64,
    bottom: f64,
    window_width: f64,
    window_height: f64,
) -> String {
    let width = MAX_WIDTH.min((window_width - 2.0 * MARGIN).max(0.0));
    let x = left.min(window_width - width - MARGIN).max(MARGIN);
    let y = if bottom > window_height * 0.6 {
        format!("bottom:{:.0}px", window_height - top + GAP)
    } else {
        format!("top:{:.0}px", bottom + GAP)
    };
    format!("left:{x:.0}px;{y};max-width:{width:.0}px")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_box_sits_by_its_term_and_inside_the_window() {
        assert_eq!(
            help_tip_style(200.0, 100.0, 120.0, 1360.0, 1000.0),
            "left:200px;top:126px;max-width:340px"
        );
        // At the right edge it moves left, not out of the window.
        assert_eq!(
            help_tip_style(1300.0, 100.0, 120.0, 1360.0, 1000.0),
            "left:1012px;top:126px;max-width:340px"
        );
        // Low in the window it opens upward.
        assert_eq!(
            help_tip_style(200.0, 900.0, 920.0, 1360.0, 1000.0),
            "left:200px;bottom:106px;max-width:340px"
        );
        // A phone narrower than the box, and a term scrolled off to the left.
        assert_eq!(
            help_tip_style(-40.0, 100.0, 120.0, 320.0, 700.0),
            "left:8px;top:126px;max-width:304px"
        );
    }
}

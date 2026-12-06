//! Color math for the highlight (accent) color (RD-01). Colors are `0xRRGGBB` values; core has no GPUI.

/// WCAG 2.x relative luminance, 0.0 (black) to 1.0 (white).
pub fn relative_luminance(rgb: u32) -> f64 {
    let linear = |shift: u32| {
        let c = channel(rgb, shift) as f64 / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * linear(16) + 0.7152 * linear(8) + 0.0722 * linear(0)
}

/// WCAG 2.x contrast ratio, 1.0 (same luminance) to 21.0 (black on white). The order of `a` and `b` does not matter.
pub fn contrast_ratio(a: u32, b: u32) -> f64 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// `fg` laid over `bg` with opacity `alpha` (0.0 gives `bg`, 1.0 gives `fg`), per channel, rounded.
pub fn blend(fg: u32, bg: u32, alpha: f64) -> u32 {
    [16, 8, 0].into_iter().fold(0, |rgb, shift| {
        let mixed = channel(fg, shift) as f64 * alpha + channel(bg, shift) as f64 * (1.0 - alpha);
        rgb | (mixed.round() as u32) << shift
    })
}

/// The text color for a `bg` fill: `light` or `dark`, whichever contrasts more (`light` on a tie).
pub fn text_on(bg: u32, light: u32, dark: u32) -> u32 {
    if contrast_ratio(bg, light) >= contrast_ratio(bg, dark) { light } else { dark }
}

fn channel(rgb: u32, shift: u32) -> u32 {
    (rgb >> shift) & 0xff
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: u32 = 0xffffff;
    const BLACK: u32 = 0x000000;
    const DARK_TEXT: u32 = 0x15181d;

    fn assert_near(actual: f64, expected: f64, tolerance: f64) {
        assert!((actual - expected).abs() <= tolerance, "expected {expected} ± {tolerance}, got {actual}");
    }

    #[test]
    fn luminance_spans_black_to_white() {
        assert_near(relative_luminance(BLACK), 0.0, 1e-12);
        assert_near(relative_luminance(WHITE), 1.0, 1e-12);
        // Green weighs most, blue least.
        assert!(relative_luminance(0x00ff00) > relative_luminance(0xff0000));
        assert!(relative_luminance(0xff0000) > relative_luminance(0x0000ff));
    }

    #[test]
    fn contrast_of_known_pairs() {
        assert_near(contrast_ratio(WHITE, BLACK), 21.0, 1e-9);
        assert_near(contrast_ratio(WHITE, 0x2563c9), 5.67, 0.01);
        assert_near(contrast_ratio(0x2563c9, 0x2563c9), 1.0, 1e-12);
    }

    #[test]
    fn blend_at_the_ends_and_the_middle() {
        assert_eq!(blend(0x2563c9, WHITE, 0.0), WHITE);
        assert_eq!(blend(0x2563c9, WHITE, 1.0), 0x2563c9);
        // 0x25 = 37 → (37 + 255) / 2 = 146 = 0x92; 0x63 = 99 → 177 = 0xb1; 0xc9 = 201 → 228 = 0xe4.
        assert_eq!(blend(0x2563c9, WHITE, 0.5), 0x92b1e4);
        // Halves round up: (255 + 0) / 2 = 127.5 → 128 per channel, no carry into the next channel.
        assert_eq!(blend(WHITE, BLACK, 0.5), 0x808080);
    }

    #[test]
    fn text_on_picks_the_more_readable_candidate() {
        assert_eq!(text_on(0x2563c9, WHITE, DARK_TEXT), WHITE);
        assert_eq!(text_on(0xf2cf4a, WHITE, DARK_TEXT), DARK_TEXT);
    }
}

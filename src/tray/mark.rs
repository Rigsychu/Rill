use crate::model::ThemeColors;

pub(super) type Rgb = [u8; 3];

fn luminance(color: Rgb) -> f64 {
    let [r, g, b] = color.map(|channel| {
        let v = f64::from(channel) / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055_f64).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

// Preserve the theme's ink when it reads clearly. A custom accent may
// otherwise make the arrow disappear on a tray-only launch.
pub(super) fn readable(fill: Rgb, ink: Rgb) -> Rgb {
    let a = luminance(fill) + 0.05;
    let b = luminance(ink) + 0.05;
    if a.max(b) >= 4.5 * a.min(b) {
        ink
    } else if 1.05 / a > a / 0.05 {
        [255; 3]
    } else {
        [0; 3]
    }
}

/// Apply the colors to the sidebar artwork. scripts/icons.cjs stores the
/// accent, arrow and highlight weights as the three channels of this mask.
pub fn icon_pixels(theme: ThemeColors) -> Vec<u8> {
    const MASK: &[u8; 64 * 64 * 4] = include_bytes!("../../extension/mark.rgba");
    let ink = readable(theme.accent, theme.ink);
    let mut rgba = MASK.to_vec();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let [body, arrow, shine] = [pixel[0], pixel[1], pixel[2]].map(u32::from);
        for (i, channel) in pixel[..3].iter_mut().enumerate() {
            let mix = body * u32::from(theme.accent[i]) + arrow * u32::from(ink[i]);
            *channel = (shine + (mix + 127) / 255).min(255) as u8;
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Settings;

    #[test]
    fn artwork_keeps_the_accent_arrow_and_transparency() {
        let ember = ThemeColors::from_hex("#100e0c", "#FF7a1F", "#1f0d00").unwrap();
        let rgba = icon_pixels(ember);
        let pixel = |x: usize, y: usize| &rgba[4 * (64 * y + x)..][..4];
        assert_eq!(pixel(0, 0), [0; 4]);
        assert_eq!(pixel(32, 17), [31, 13, 0, 255]);
        assert_eq!(pixel(11, 12), [255, 149, 76, 255]);
        let paper = Settings {
            theme: "paper".into(),
            ..Settings::default()
        };
        let light = icon_pixels(paper.theme_colors(false).unwrap());
        assert_ne!(rgba, light);
        assert!(
            rgba.iter()
                .skip(3)
                .step_by(4)
                .eq(light.iter().skip(3).step_by(4))
        );
    }

    #[test]
    fn invalid_colors_are_rejected_and_invisible_arrows_are_corrected() {
        for s in [
            "abc",
            "#123",
            "#ff00008a",
            "#+12345",
            "#00000g",
            "red",
            "#éffff",
        ] {
            assert!(ThemeColors::from_hex("#ff0033", s, "#000000").is_none());
        }
        assert_eq!(readable([0; 3], [0; 3]), [255; 3]);
        assert_eq!(readable([255; 3], [255; 3]), [0; 3]);
    }
}

//! Dunkle Noten für die Bühne: Hell und Dunkel tauschen, der Farbton bleibt.

/// Aus Weiß wird Schwarz, aus Rot aber nicht Türkis, sondern Rot in anderer
/// Helligkeit. Zweimal angewandt entsteht wieder die alte Farbe.
pub fn swap(color: [u8; 3]) -> [u8; 3] {
    let [a, b, c] = color;
    let shift = 255 - i16::from(a.min(b).min(c)) - i16::from(a.max(b).max(c));
    // Bleibt immer zwischen 0 und 255.
    color.map(|channel| (i16::from(channel) + shift) as u8)
}

/// Tauscht in allen Pixeln, 4 Byte je Pixel, die Deckkraft hinten.
pub fn swap_all(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let [a, b, c, alpha] = *pixel;
        *pixel = if a == b && b == c {
            // Dasselbe Ergebnis, nur schneller. Fast alle Pixel sind grau.
            (u32::from_le_bytes(*pixel) ^ 0x00ff_ffff).to_le_bytes()
        } else {
            let [a, b, c] = swap([a, b, c]);
            [a, b, c, alpha]
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swaps_light_and_dark_but_keeps_the_hue() {
        assert_eq!(swap([255, 255, 255]), [0, 0, 0]);
        assert_eq!(swap([0, 0, 0]), [255, 255, 255]);
        assert_eq!(swap([200, 200, 200]), [55, 55, 55]);
        assert_eq!(swap([255, 0, 0]), [255, 0, 0]);
        // Dunkelblau wird hellblau.
        assert_eq!(swap([0, 0, 100]), [155, 155, 255]);
    }

    #[test]
    fn twice_gives_the_old_color() {
        let steps = || (0..=255).step_by(15);
        for r in steps() {
            for g in steps() {
                for b in steps() {
                    assert_eq!(swap(swap([r, g, b])), [r, g, b]);
                }
            }
        }
    }

    #[test]
    fn opacity_stays() {
        let mut pixels = [255, 255, 255, 255, 0, 0, 0, 255];
        swap_all(&mut pixels);
        assert_eq!(pixels, [0, 0, 0, 255, 255, 255, 255, 255]);
    }

    #[test]
    fn whole_pages_match_single_colors() {
        for color in [[0; 3], [90; 3], [255; 3], [90, 90, 91], [200, 10, 10]] {
            let mut pixel = [color[0], color[1], color[2], 255];
            swap_all(&mut pixel);
            assert_eq!(pixel[..3], swap(color));
        }
    }
}

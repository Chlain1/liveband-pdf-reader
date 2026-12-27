//! Findet die weißen Ränder einer Seite und wählt den Ausschnitt ohne sie.
//! Bewusst ohne GTK und Poppler, damit beides testbar bleibt.

use crate::annotations::Area;
use crate::renderer::Viewport;

/// So viel Rand bleibt stehen, als Anteil der längsten Kante. Auf A4 3 mm.
const PADDING: f64 = 0.01;
/// Höchstens so viel fällt je Seite weg, als Anteil von Breite oder Höhe.
const MOST: f64 = 0.2;
/// Kleinere Flecken sind Staub vom Scannen, in Pixeln des Probebilds.
const DUST: usize = 3;

/// Rechteck auf der Seite in Punkt.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Part {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl Part {
    pub fn whole((right, bottom): (f64, f64)) -> Self {
        Self {
            left: 0.0,
            top: 0.0,
            right,
            bottom,
        }
    }

    /// `area` ist in Pixeln, `scale` sind Pixel je Punkt.
    pub fn from_pixels(area: Area, scale: f64) -> Self {
        let points = |pixels: usize| pixels as f64 / scale;
        Self {
            left: points(area.left),
            top: points(area.top),
            right: points(area.right),
            bottom: points(area.bottom),
        }
    }

    fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    fn intersection(self, other: Self) -> Self {
        Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }
}

/// Rechteck um alles, was sich vom Papier abhebt. `gray` ist ein kleines
/// Probebild der Seite, ein Byte je Pixel.
pub fn content(gray: &[u8], width: usize) -> Option<Area> {
    let mut counts = [0_usize; 256];
    for value in gray {
        counts[usize::from(*value)] += 1;
    }
    let paper = (0..=255_u8).max_by_key(|value| counts[usize::from(*value)])?;
    // Papier in Scans ist ungleichmäßig, sonst zählt auch Blasses.
    let is_scan = counts[usize::from(paper)] * 2 < gray.len();
    let tolerance = if is_scan { 40 } else { 16 };
    let mut ink: Vec<bool> = gray
        .iter()
        .map(|value| value.abs_diff(paper) > tolerance)
        .collect();

    let mut content: Option<Area> = None;
    let mut open = Vec::new();
    for start in 0..ink.len() {
        if !std::mem::take(&mut ink[start]) {
            continue;
        }
        // Zusammenhängender Fleck ab hier.
        let pixel = |index: usize| Area {
            left: index % width,
            top: index / width,
            right: index % width + 1,
            bottom: index / width + 1,
        };
        let mut spot = pixel(start);
        open.push(start);
        while let Some(index) = open.pop() {
            let at = pixel(index);
            spot = spot.union(at);
            for y in at.top.saturating_sub(1)..=at.bottom {
                for x in at.left.saturating_sub(1)..=at.right.min(width - 1) {
                    if let Some(ink) = ink.get_mut(y * width + x)
                        && std::mem::take(ink)
                    {
                        open.push(y * width + x);
                    }
                }
            }
        }
        if (spot.right - spot.left).max(spot.bottom - spot.top) >= DUST {
            content = Some(content.map_or(spot, |content| content.union(spot)));
        }
    }
    content
}

/// Was von der Seite übrig bleibt, wenn die Ränder um `content` wegfallen.
pub fn trim(page: (f64, f64), content: Part) -> Part {
    let padding = PADDING * page.0.max(page.1);
    let cut = |margin: f64, length: f64| (margin - padding).clamp(0.0, MOST * length);
    let left = cut(content.left, page.0);
    let right = cut(page.0 - content.right, page.0);
    let top = cut(content.top, page.1);
    // Eine halb leere letzte Seite soll nicht größer erscheinen als die anderen.
    let bottom = cut(page.1 - content.bottom, page.1).min(left.max(right).max(top));
    Part {
        left,
        top,
        right: page.0 - right,
        bottom: page.1 - bottom,
    }
}

/// Sichtbarer Ausschnitt einer Seite in Pixeln.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    /// Pixel je Punkt.
    pub scale: f64,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

/// Zeigt `trimmed` so groß wie möglich. Beschriftetes im Rand bleibt sichtbar,
/// und wo Platz ist, auch der Rand selbst.
pub fn view(
    page: (f64, f64),
    trimmed: Part,
    written: Option<Part>,
    viewport: Viewport,
) -> Option<View> {
    if !(page.0 > 0.0 && page.1 > 0.0 && viewport.width > 0 && viewport.height > 0) {
        return None;
    }
    let needed = written.map_or(trimmed, |written| {
        trimmed.union(written.intersection(Part::whole(page)))
    });
    let (width, height) = (f64::from(viewport.width), f64::from(viewport.height));
    let scale = (width / (needed.right - needed.left)).min(height / (needed.bottom - needed.top));
    // Anfang und Länge des Ausschnitts in einer Richtung.
    let along = |page: f64, space: f64, trimmed: (f64, f64), needed: (f64, f64)| {
        let page = (page * scale).round().max(1.0);
        let length = page.min(space);
        let centered = ((trimmed.0 + trimmed.1) * scale - length) / 2.0;
        // Nur so weit verschieben, bis alles Beschriftete zu sehen ist.
        let start = centered
            .min(needed.0 * scale)
            .max(needed.1 * scale - length)
            .round()
            .clamp(0.0, page - length);
        (start as i32, length as i32)
    };
    let (left, width) = along(
        page.0,
        width,
        (trimmed.left, trimmed.right),
        (needed.left, needed.right),
    );
    let (top, height) = along(
        page.1,
        height,
        (trimmed.top, trimmed.bottom),
        (needed.top, needed.bottom),
    );
    Some(View {
        scale,
        left,
        top,
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: usize = 100;
    const A4: (f64, f64) = (595.0, 842.0);
    const PORTRAIT: Viewport = Viewport {
        width: 1280,
        height: 1920,
    };
    const LANDSCAPE: Viewport = Viewport {
        width: 1920,
        height: 1280,
    };

    fn area(left: usize, top: usize, right: usize, bottom: usize) -> Area {
        Area {
            left,
            top,
            right,
            bottom,
        }
    }

    fn part(left: f64, top: f64, right: f64, bottom: f64) -> Part {
        Part {
            left,
            top,
            right,
            bottom,
        }
    }

    fn fill(gray: &mut [u8], area: Area, value: u8) {
        for y in area.top..area.bottom {
            gray[y * WIDTH + area.left..y * WIDTH + area.right].fill(value);
        }
    }

    #[test]
    fn finds_notes_but_not_dust() {
        let mut gray = vec![255; WIDTH * 140];
        assert_eq!(content(&gray, WIDTH), None);
        // Eine blasse Linie, ein Strich nach oben und zwei Staubkörner.
        fill(&mut gray, area(10, 50, 90, 51), 230);
        fill(&mut gray, area(70, 30, 71, 50), 0);
        fill(&mut gray, area(2, 2, 4, 4), 0);
        fill(&mut gray, area(98, 130, 99, 131), 0);
        assert_eq!(content(&gray, WIDTH), Some(area(10, 30, 90, 51)));
    }

    #[test]
    fn finds_notes_on_uneven_paper() {
        // Graues Papier, dessen Helligkeit um 20 Stufen schwankt.
        let noise = |index: usize| 210 + (index * 7919 % 41) as u8 - 20;
        let mut gray: Vec<u8> = (0..WIDTH * 140).map(noise).collect();
        assert_eq!(content(&gray, WIDTH), None);
        fill(&mut gray, area(12, 20, 88, 22), 60);
        assert_eq!(content(&gray, WIDTH), Some(area(12, 20, 88, 22)));
    }

    #[test]
    fn content_may_touch_every_edge() {
        let mut gray = vec![255; WIDTH * 140];
        fill(&mut gray, area(0, 0, 1, 140), 0);
        fill(&mut gray, area(0, 139, WIDTH, 140), 0);
        assert_eq!(content(&gray, WIDTH), Some(area(0, 0, WIDTH, 140)));
    }

    #[test]
    fn trims_margins_with_limits() {
        // Rundum 60 Punkt Rand, 8,42 davon bleiben stehen.
        let trimmed = trim(A4, part(60.0, 60.0, 535.0, 782.0));
        let cut = 60.0 - 8.42;
        let expected = part(cut, cut, 595.0 - cut, 842.0 - cut);
        for (is, should) in [
            (trimmed.left, expected.left),
            (trimmed.top, expected.top),
            (trimmed.right, expected.right),
            (trimmed.bottom, expected.bottom),
        ] {
            assert!((is - should).abs() < 0.001, "{trimmed:?}");
        }

        // Halb leere Seite: unten fällt nicht mehr weg als an den anderen Rändern.
        let half = trim(A4, part(60.0, 60.0, 535.0, 400.0));
        assert_eq!(half, trimmed);
        // Ein einzelnes Wort füllt nicht den Bildschirm.
        let word = trim(A4, part(290.0, 400.0, 310.0, 410.0));
        assert!(word.right - word.left >= 0.59 * A4.0);
        // Ohne Rand bleibt alles.
        assert_eq!(trim(A4, Part::whole(A4)), Part::whole(A4));
    }

    #[test]
    fn whole_page_fits_the_viewport() {
        let all = Part::whole(A4);
        let view_of = |viewport| view(A4, all, None, viewport).unwrap();
        let portrait = view_of(PORTRAIT);
        assert_eq!((portrait.left, portrait.top), (0, 0));
        assert_eq!((portrait.width, portrait.height), (1280, 1811));
        let landscape = view_of(LANDSCAPE);
        assert_eq!((landscape.width, landscape.height), (905, 1280));

        let nothing = Viewport {
            width: 0,
            height: 100,
        };
        assert_eq!(view(A4, all, None, nothing), None);
        assert_eq!(view((0.0, 842.0), all, None, PORTRAIT), None);
    }

    /// Alles aus `part` liegt im Ausschnitt.
    fn shows(view: View, part: Part) -> bool {
        let inside = |from: f64, to: f64, start: i32, length: i32| {
            from * view.scale >= f64::from(start) - 1.0
                && to * view.scale <= f64::from(start + length) + 1.0
        };
        inside(part.left, part.right, view.left, view.width)
            && inside(part.top, part.bottom, view.top, view.height)
    }

    #[test]
    fn trimmed_page_is_larger_and_uses_the_free_space() {
        let trimmed = part(50.0, 50.0, 545.0, 792.0);
        for viewport in [PORTRAIT, LANDSCAPE] {
            let whole = view(A4, Part::whole(A4), None, viewport).unwrap();
            let view = view(A4, trimmed, None, viewport).unwrap();
            assert!(view.scale > 1.1 * whole.scale);
            assert!(shows(view, trimmed));
        }
        // Hochformat: Oben und unten ist Platz, da bleibt der Rand sichtbar.
        let portrait = view(A4, trimmed, None, PORTRAIT).unwrap();
        assert_eq!((portrait.width, portrait.height), (1280, 1920));
        assert!(f64::from(portrait.top) < 50.0 * portrait.scale);
    }

    #[test]
    fn notes_in_the_margin_stay_visible() {
        let trimmed = part(50.0, 50.0, 545.0, 792.0);
        let written = part(10.0, 300.0, 40.0, 320.0);
        for viewport in [PORTRAIT, LANDSCAPE] {
            let view = view(A4, trimmed, Some(written), viewport).unwrap();
            assert!(shows(view, trimmed) && shows(view, written));
        }
    }

    #[test]
    fn writing_does_not_move_the_page() {
        let trimmed = part(50.0, 50.0, 545.0, 792.0);
        let before = view(A4, trimmed, None, PORTRAIT).unwrap();
        // Ganz oben und unten im sichtbaren Rand beschriftet.
        let points = |pixels: i32| f64::from(pixels) / before.scale;
        let written = part(
            100.0,
            points(before.top),
            200.0,
            points(before.top + before.height),
        );
        assert_eq!(view(A4, trimmed, Some(written), PORTRAIT), Some(before));
    }
}

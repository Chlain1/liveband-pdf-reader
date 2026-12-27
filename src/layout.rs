//! Wo die sichtbaren Seiten auf der Anzeigefläche liegen. Bewusst ohne GTK,
//! damit die Rechnung testbar bleibt.

use crate::navigation::{Position, View};
use crate::renderer::{Crop, Viewport};
use crate::zoom::{Placement, Zoom};

/// Rechteck auf der Anzeigefläche in Gerätepixeln.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl Spot {
    const EVERYWHERE: Self = Self {
        left: f64::NEG_INFINITY,
        top: f64::NEG_INFINITY,
        right: f64::INFINITY,
        bottom: f64::INFINITY,
    };

    pub fn contains(self, other: Self) -> bool {
        self.left <= other.left
            && self.top <= other.top
            && self.right >= other.right
            && self.bottom >= other.bottom
    }

    pub fn has(self, x: f64, y: f64) -> bool {
        (self.left..self.right).contains(&x) && (self.top..self.bottom).contains(&y)
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let both = Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        (both.left < both.right && both.top < both.bottom).then_some(both)
    }

    /// Ringsum so viel größer.
    pub fn grown(self, by: f64) -> Self {
        Self {
            left: self.left - by,
            top: self.top - by,
            right: self.right + by,
            bottom: self.bottom + by,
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
}

/// Platz für eine Seite.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Slot {
    pub position: Position,
    /// Linke Kante. Oben beginnt jeder Platz am Rand.
    pub left: i32,
    /// So viel Fläche darf die Seite füllen.
    pub viewport: Viewport,
    /// Nur hier ist die Seite zu sehen. Nach außen ohne Grenze.
    pub clip: Spot,
}

/// Lohnen sich zwei Seiten nebeneinander? Bei fast quadratischen Fenstern wären
/// sie kleiner als eine allein.
pub fn has_pairs(viewport: Viewport) -> bool {
    viewport.width * 3 >= viewport.height * 4
}

/// Plätze der Seiten einer Ansicht. `cut` trennt obere und untere Hälfte.
pub fn slots(view: View, viewport: Viewport, cut: f64) -> Vec<Slot> {
    let whole = |position, clip| Slot {
        position,
        left: 0,
        viewport,
        clip,
    };
    match view {
        View::One(page) => vec![whole(page, Spot::EVERYWHERE)],
        View::Halves { top, bottom } => vec![
            whole(
                top,
                Spot {
                    bottom: cut,
                    ..Spot::EVERYWHERE
                },
            ),
            whole(
                bottom,
                Spot {
                    top: cut,
                    ..Spot::EVERYWHERE
                },
            ),
        ],
        View::Pair(left, right) => {
            let width = viewport.width / 2;
            let middle = f64::from(viewport.width) / 2.0;
            let half = |position, left, clip| Slot {
                position,
                left,
                viewport: Viewport { width, ..viewport },
                clip,
            };
            let Some(right) = right else {
                return vec![half(left, 0, Spot::EVERYWHERE)];
            };
            vec![
                half(
                    left,
                    0,
                    Spot {
                        right: middle,
                        ..Spot::EVERYWHERE
                    },
                ),
                half(
                    right,
                    viewport.width - width,
                    Spot {
                        left: middle,
                        ..Spot::EVERYWHERE
                    },
                ),
            ]
        }
    }
}

/// Eine Seite an ihrem Platz, noch ohne Zoom.
#[derive(Debug, Clone, Copy)]
pub struct Unzoomed {
    /// Lage der ganzen Seite samt abgeschnittenem Rand.
    pub place: Placement,
    /// Ihre Größe in Gerätepixeln.
    pub size: (f64, f64),
    /// So breit ist der Platz, der rechts neben ihr frei bleibt.
    pub free: f64,
    pub clip: Spot,
}

/// Eine Seite, wie sie gerade zu sehen ist.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    pub place: Placement,
    /// Der sichtbare Teil ihres Platzes. `None`, wenn sie herausgeschoben ist.
    pub seen: Option<Spot>,
    /// Grenze zur anderen Seite, ohne Rücksicht auf die Anzeigefläche.
    pub clip: Spot,
}

/// Mehrere Seiten werden zusammen vergrößert und verschoben. Das Erste im
/// Ergebnis ist die Lage von allen zusammen.
pub fn arrange(pages: &[Unzoomed], zoom: Zoom, viewport: Viewport) -> (Placement, Vec<Placed>) {
    let window = Spot {
        left: 0.0,
        top: 0.0,
        right: f64::from(viewport.width),
        bottom: f64::from(viewport.height),
    };
    let bounds = pages
        .iter()
        .map(|page| Spot {
            left: page.place.left,
            top: page.place.top,
            right: page.place.left + page.size.0 + page.free,
            bottom: page.place.top + page.size.1,
        })
        .reduce(Spot::union)
        .unwrap_or(window);
    let size = (bounds.right - bounds.left, bounds.bottom - bounds.top);
    let all = if zoom.is_active() {
        zoom.placement(size, viewport)
    } else {
        Placement {
            left: bounds.left,
            top: bounds.top,
            fit: 1.0,
        }
    };
    let x = |x: f64| all.left + (x - bounds.left) * all.fit;
    let y = |y: f64| all.top + (y - bounds.top) * all.fit;
    let placed = pages.iter().map(|page| {
        let clip = Spot {
            left: x(page.clip.left).round(),
            top: y(page.clip.top).round(),
            right: x(page.clip.right).round(),
            bottom: y(page.clip.bottom).round(),
        };
        Placed {
            // Ganze Pixel, damit die Seite scharf bleibt.
            place: Placement {
                left: x(page.place.left).round(),
                top: y(page.place.top).round(),
                fit: page.place.fit * all.fit,
            },
            seen: clip.intersection(window),
            clip,
        }
    });
    (all, placed.collect())
}

/// Der sichtbare Ausschnitt einer vergrößerten Seite. `size` ist ihre Größe in
/// Gerätepixeln mit Zoom. `None`, wenn nichts von ihr zu sehen ist.
pub fn crop(placed: &Placed, size: (f64, f64), zoom: Zoom) -> Option<Crop> {
    let page = Spot {
        left: placed.place.left,
        top: placed.place.top,
        right: placed.place.left + size.0.round(),
        bottom: placed.place.top + size.1.round(),
    };
    let seen = placed.seen?.intersection(page)?;
    Some(Crop {
        zoom: zoom.steps(),
        left: (seen.left - page.left) as i32,
        top: (seen.top - page.top) as i32,
        width: (seen.right - seen.left) as i32,
        height: (seen.bottom - seen.top) as i32,
    })
}

/// Die Zeile mit der wenigsten Tinte in ihrer Nähe, bei gleich wenig die nächste
/// zur Mitte. So trennt die Grenze zwischen zwei Hälften möglichst keine Zeile
/// der Noten.
pub fn calm_row(ink: &[u32]) -> usize {
    /// So viele Zeilen darüber und darunter zählen mit.
    const REACH: usize = 6;
    let middle = ink.len() / 2;
    let near = |row: usize| -> u32 { ink[row - REACH..=row + REACH].iter().sum() };
    // Am Rand fehlen Nachbarn, dort sähe es immer nach wenig Tinte aus.
    (REACH..ink.len().saturating_sub(REACH))
        .min_by_key(|row| (near(*row), row.abs_diff(middle)))
        .unwrap_or(middle)
}

/// Punkte in gleichem Abstand entlang einer Linie, damit sie gepunktet aussieht.
pub fn dots(line: &[(f64, f64)], gap: f64) -> Vec<(f64, f64)> {
    let mut dots: Vec<_> = line.first().copied().into_iter().collect();
    // So weit ist es noch bis zum nächsten Punkt.
    let mut left = gap;
    for (from, to) in line.iter().zip(line.iter().skip(1)) {
        let (x, y) = (to.0 - from.0, to.1 - from.1);
        let length = x.hypot(y);
        let mut at = left;
        while at <= length {
            dots.push((from.0 + x * at / length, from.1 + y * at / length));
            at += gap;
        }
        left = at - length;
    }
    dots
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: Viewport = Viewport {
        width: 1920,
        height: 1280,
    };
    const TALL: Viewport = Viewport {
        width: 1280,
        height: 1920,
    };

    fn page(page: usize) -> Position {
        Position { song: 0, page }
    }

    /// Zwei Seiten zu 900 × 1300, von denen links 20 und oben 10 Pixel Rand
    /// abgeschnitten sind.
    fn pair() -> Vec<Unzoomed> {
        slots(View::Pair(page(0), Some(page(1))), WIDE, 0.0)
            .into_iter()
            .map(|slot| Unzoomed {
                place: Placement {
                    left: f64::from(slot.left) + 30.0 - 20.0,
                    top: -10.0,
                    fit: 1.0,
                },
                size: (900.0, 1300.0),
                free: 0.0,
                clip: slot.clip,
            })
            .collect()
    }

    #[test]
    fn two_pages_only_where_they_fit() {
        assert!(has_pairs(WIDE));
        assert!(!has_pairs(TALL));
        assert!(!has_pairs(Viewport {
            width: 1300,
            height: 1280
        }));
    }

    #[test]
    fn every_point_belongs_to_one_page() {
        let views = [
            (View::One(page(0)), 1),
            (View::Pair(page(0), None), 1),
            (View::Pair(page(0), Some(page(1))), 2),
            (
                View::Halves {
                    top: page(1),
                    bottom: page(0),
                },
                2,
            ),
        ];
        for (view, count) in views {
            let slots = slots(view, WIDE, 700.0);
            assert_eq!(slots.len(), count);
            for (x, y) in [(0.0, 0.0), (959.0, 699.0), (960.0, 700.0), (1919.0, 1279.0)] {
                let owners = slots.iter().filter(|slot| slot.clip.has(x, y)).count();
                assert_eq!(owners, 1, "{view:?} bei {x}/{y}");
            }
        }
    }

    #[test]
    fn pages_share_the_width() {
        let slots = slots(View::Pair(page(0), Some(page(1))), WIDE, 0.0);
        assert_eq!((slots[0].left, slots[1].left), (0, 960));
        assert!(slots.iter().all(|slot| slot.viewport.width == 960));
        // Eine einzelne letzte Seite bleibt links stehen.
        let last = super::slots(View::Pair(page(2), None), WIDE, 0.0);
        assert_eq!((last[0].left, last[0].viewport), (0, slots[0].viewport));
    }

    #[test]
    fn nothing_moves_without_zoom() {
        let pages = pair();
        let (_, placed) = arrange(&pages, Zoom::default(), WIDE);
        for (placed, page) in placed.iter().zip(&pages) {
            assert_eq!(placed.place, page.place);
        }
        assert_eq!(placed[0].seen.unwrap().right, 960.0);
        assert_eq!(placed[1].seen.unwrap().left, 960.0);
    }

    #[test]
    fn both_pages_zoom_together() {
        let pages = pair();
        let (start, before) = arrange(&pages, Zoom::default(), WIDE);
        // In der Mitte der rechten Seite aufziehen.
        let at = (1400.0, 600.0);
        let zoom = Zoom::pinched(start, 2.0, at, at);
        let (all, after) = arrange(&pages, zoom, WIDE);
        assert_eq!(all.fit, 2.0);
        for (before, after) in before.iter().zip(&after) {
            // Was unter den Fingern lag, liegt noch dort.
            let under = |place: Placement| (at.0 - place.left) / place.fit;
            assert!((under(before.place) - under(after.place)).abs() <= 1.0);
        }
        // Die Grenze wandert mit, der Rand dazwischen bleibt verborgen.
        assert_eq!(after[0].clip.right, after[1].clip.left);
        assert_eq!(after[0].clip.right, 520.0);
    }

    #[test]
    fn last_single_page_stays_left_when_zooming() {
        let pages = &mut pair()[..1];
        pages[0].free = 960.0;
        let (start, before) = arrange(pages, Zoom::default(), WIDE);
        let at = (400.0, 600.0);
        let zoom = Zoom::pinched(start, 1.05, at, at);
        let (_, after) = arrange(pages, zoom, WIDE);
        let shift = after[0].place.left - before[0].place.left;
        assert!(shift.abs() < 30.0, "{shift}");
    }

    #[test]
    fn crops_never_exceed_the_window() {
        let pages = pair();
        let (start, _) = arrange(&pages, Zoom::default(), WIDE);
        for (x, y) in [(0.0, 0.0), (960.0, 640.0), (1919.0, 1279.0)] {
            let zoom = Zoom::pinched(start, 3.0, (x, y), (x, y));
            let (_, placed) = arrange(&pages, zoom, WIDE);
            let crops: Vec<_> = placed
                .iter()
                .filter_map(|placed| crop(placed, (2700.0, 3900.0), zoom))
                .collect();
            let area: i32 = crops.iter().map(|crop| crop.width * crop.height).sum();
            assert!(area > 0 && area <= WIDE.width * WIDE.height, "{crops:?}");
            for crop in crops {
                assert!(crop.left >= 0 && crop.left + crop.width <= 2700);
                assert!(crop.top >= 0 && crop.top + crop.height <= 3900);
            }
        }
    }

    #[test]
    fn halves_are_cut_between_the_systems() {
        // Drei Notenzeilen, die mittlere genau in der Mitte.
        let mut ink = vec![0; 300];
        for system in [40..80, 130..170, 220..260] {
            ink[system].fill(500);
        }
        let row = calm_row(&ink);
        // Mit etwas Abstand zur Zeile, aber so nah an der Mitte wie möglich.
        assert!(
            (123..=124).contains(&row) || (176..=177).contains(&row),
            "{row}"
        );
        // Überall gleich viel: die Mitte.
        assert_eq!(calm_row(&[7; 101]), 50);
        assert_eq!(calm_row(&[]), 0);
    }

    #[test]
    fn dots_keep_their_distance_around_corners() {
        assert!(dots(&[], 5.0).is_empty());
        assert_eq!(dots(&[(1.0, 2.0)], 5.0), [(1.0, 2.0)]);
        let line = [(0.0, 0.0), (7.0, 0.0), (7.0, 0.0), (7.0, 9.0)];
        let expected = [(0.0, 0.0), (5.0, 0.0), (7.0, 3.0), (7.0, 8.0)];
        assert_eq!(dots(&line, 5.0), expected);
    }
}

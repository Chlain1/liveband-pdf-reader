//! Vergrößerung und Lage der Seite auf der Anzeigefläche. Bewusst ohne GTK,
//! damit die Rechnung testbar bleibt.

use crate::renderer::{Crop, Viewport};

const MAX: f64 = 4.0;
/// Darunter springt die Seite nach dem Zoomen auf ganze Größe zurück.
const SNAP: f64 = 1.1;

/// Wo die Seite liegt, in Gerätepixeln. Außerhalb der Fläche ist sie negativ.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub left: f64,
    pub top: f64,
    /// Vergrößerung gegenüber der ganzen Seite in der Anzeigefläche.
    pub fit: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Zoom {
    /// In Schritten von 1/`Crop::UNIT`, damit Rendern und Anzeigen gleich rechnen.
    steps: i32,
    /// Gewünschte Lage. Gilt nur, soweit die Seite die Fläche dann noch füllt.
    left: f64,
    top: f64,
}

impl Default for Zoom {
    fn default() -> Self {
        Self {
            steps: Crop::UNIT,
            left: 0.0,
            top: 0.0,
        }
    }
}

impl Zoom {
    pub fn is_active(self) -> bool {
        self.steps > Crop::UNIT
    }

    /// `page` ist die Größe der ganzen Seite in der Anzeigefläche.
    pub fn placement(self, page: (f64, f64), viewport: Viewport) -> Placement {
        let fit = f64::from(self.steps) / f64::from(Crop::UNIT);
        // Ganze Pixel, damit die Seite scharf bleibt.
        let place = |wanted: f64, page: f64, space: i32| {
            let room = f64::from(space) - (page * fit).round();
            if room >= 0.0 {
                (room / 2.0).floor()
            } else {
                wanted.round().clamp(room, 0.0)
            }
        };
        Placement {
            left: place(self.left, page.0, viewport.width),
            top: place(self.top, page.1, viewport.height),
            fit,
        }
    }

    /// Zoomt so, dass der Punkt der Seite, der in `start` unter `from` lag, jetzt
    /// unter `to` liegt.
    pub fn pinched(start: Placement, factor: f64, from: (f64, f64), to: (f64, f64)) -> Self {
        let steps = (start.fit * factor).clamp(1.0, MAX) * f64::from(Crop::UNIT);
        let steps = steps.round() as i32;
        let grown = f64::from(steps) / f64::from(Crop::UNIT) / start.fit;
        Self {
            steps,
            left: to.0 - (from.0 - start.left) * grown,
            top: to.1 - (from.1 - start.top) * grown,
        }
    }

    /// Verschiebt die Seite gegenüber `start`.
    pub fn moved(self, start: Placement, by: (f64, f64)) -> Self {
        Self {
            left: start.left + by.0,
            top: start.top + by.1,
            ..self
        }
    }

    /// Nach dem Loslassen: Fast ganze Größe wird ganze Größe.
    pub fn settled(self) -> Self {
        if f64::from(self.steps) < SNAP * f64::from(Crop::UNIT) {
            Self::default()
        } else {
            self
        }
    }

    /// Der sichtbare Ausschnitt. `None`, wenn die ganze Seite zu sehen ist.
    pub fn crop(self, page: (f64, f64), viewport: Viewport) -> Option<Crop> {
        let place = self.placement(page, viewport);
        self.is_active().then(|| Crop {
            zoom: self.steps,
            left: (-place.left).max(0.0) as i32,
            top: (-place.top).max(0.0) as i32,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEWPORT: Viewport = Viewport {
        width: 1280,
        height: 1920,
    };
    const PAGE: (f64, f64) = (1280.0, 1811.0);

    fn whole() -> Placement {
        Zoom::default().placement(PAGE, VIEWPORT)
    }

    /// Punkt der Seite unter einer Stelle der Anzeige, als Anteil der Seite.
    fn under(place: Placement, at: (f64, f64)) -> (f64, f64) {
        (
            (at.0 - place.left) / place.fit / PAGE.0,
            (at.1 - place.top) / place.fit / PAGE.1,
        )
    }

    #[test]
    fn whole_page_is_centered() {
        let expected = Placement {
            left: 0.0,
            top: 54.0,
            fit: 1.0,
        };
        assert_eq!(whole(), expected);
        assert_eq!(Zoom::default().crop(PAGE, VIEWPORT), None);
    }

    #[test]
    fn point_stays_under_the_fingers() {
        let (from, to) = ((700.0, 900.0), (640.0, 1000.0));
        let zoom = Zoom::pinched(whole(), 2.3, from, to);
        let place = zoom.placement(PAGE, VIEWPORT);
        let (before, after) = (under(whole(), from), under(place, to));
        assert!((before.0 - after.0).abs() < 0.001, "{before:?} {after:?}");
        assert!((before.1 - after.1).abs() < 0.001, "{before:?} {after:?}");

        // Weiter zoomen und zurück führt wieder an dieselbe Stelle.
        let more = Zoom::pinched(place, 1.5, to, to).placement(PAGE, VIEWPORT);
        let back = Zoom::pinched(more, 1.0 / 1.5, to, to).placement(PAGE, VIEWPORT);
        assert!((back.left - place.left).abs() <= 3.0);
        assert!((back.top - place.top).abs() <= 3.0);
    }

    #[test]
    fn page_never_leaves_the_viewport() {
        let zoom = Zoom::pinched(whole(), 2.0, (640.0, 960.0), (640.0, 960.0));
        let start = zoom.placement(PAGE, VIEWPORT);
        let far = zoom.moved(start, (9999.0, 9999.0));
        let place = far.placement(PAGE, VIEWPORT);
        assert_eq!((place.left, place.top), (0.0, 0.0));
        let far = zoom.moved(start, (-9999.0, -9999.0));
        let place = far.placement(PAGE, VIEWPORT);
        assert_eq!((place.left, place.top), (-1280.0, 1920.0 - 3622.0));

        let crop = far.crop(PAGE, VIEWPORT).unwrap();
        assert_eq!((crop.left, crop.top), (1280, 1702));
    }

    #[test]
    fn narrow_page_stays_centered_while_it_fits() {
        // Querformat: Die Seite ist schmaler als die Fläche.
        let viewport = Viewport {
            width: 1920,
            height: 1280,
        };
        let page = (905.0, 1280.0);
        let start = Zoom::default().placement(page, viewport);
        let zoom = Zoom::pinched(start, 1.5, (0.0, 0.0), (0.0, 0.0));
        let place = zoom.placement(page, viewport);
        assert_eq!(place.left, 281.0);
        assert_eq!(zoom.crop(page, viewport).unwrap().left, 0);
    }

    #[test]
    fn zoom_has_limits() {
        let at = (640.0, 960.0);
        let huge = Zoom::pinched(whole(), 50.0, at, at);
        assert_eq!(huge.placement(PAGE, VIEWPORT).fit, MAX);
        let tiny = Zoom::pinched(whole(), 0.1, at, at);
        assert_eq!(tiny.placement(PAGE, VIEWPORT), whole());
        assert!(!Zoom::pinched(whole(), 1.05, at, at).settled().is_active());
        assert!(Zoom::pinched(whole(), 1.5, at, at).settled().is_active());
    }
}

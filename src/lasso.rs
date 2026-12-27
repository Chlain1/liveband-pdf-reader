//! Findet, was mit dem Lasso eingekreist ist. Bewusst ohne GTK, damit alles
//! testbar bleibt.
//!
//! Stempel und Striche sind nur Tinte in einer Maske. Was darin zusammenhängt,
//! wird deshalb als Ganzes behandelt: Ein Zeichen, das ein wenig aus der Schlinge
//! ragt, kommt ganz mit, und eine Linie, die nur hindurchläuft, bleibt liegen.

use crate::annotations::Area;

/// Ab dieser Deckung ist Tinte auf der Seite zu sehen.
const VISIBLE: u8 = 128;

/// Die Fläche in einer Schlinge.
pub struct Loop {
    area: Area,
    inside: Vec<bool>,
}

impl Loop {
    /// Schließt die Linie und füllt sie. `None`, wenn sie auf der Seite nichts
    /// umschließt.
    pub fn new(line: &[(f64, f64)], page: Area) -> Option<Self> {
        let (first, rest) = line.split_first()?;
        let mut corners = (*first, *first);
        for (x, y) in rest {
            corners.0 = (corners.0.0.min(*x), corners.0.1.min(*y));
            corners.1 = (corners.1.0.max(*x), corners.1.1.max(*y));
        }
        // Negatives wird beim Wandeln 0.
        let area = page.intersection(Area {
            left: corners.0.0 as usize,
            top: corners.0.1 as usize,
            right: corners.1.0.ceil() as usize,
            bottom: corners.1.1.ceil() as usize,
        })?;
        let width = area.right - area.left;
        let mut inside = vec![false; width * (area.bottom - area.top)];
        let mut crossings = Vec::new();
        for (row, y) in inside.chunks_exact_mut(width).zip(area.top..) {
            let y = y as f64 + 0.5;
            crossings.clear();
            for (from, to) in line.iter().zip(rest.iter().chain([first])) {
                if (from.1 <= y) != (to.1 <= y) {
                    let x = from.0 + (y - from.1) / (to.1 - from.1) * (to.0 - from.0);
                    crossings.push((x, if from.1 < to.1 { 1 } else { -1 }));
                }
            }
            crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
            // Windungen zählen: Wo sich Anfang und Ende überlappen, ist auch innen.
            let mut turns = 0;
            for pair in crossings.windows(2) {
                turns += pair[0].1;
                if turns != 0 {
                    let pixel = |x: f64| ((x - 0.5).ceil() as usize).clamp(area.left, area.right);
                    row[pixel(pair[0].0) - area.left..pixel(pair[1].0) - area.left].fill(true);
                }
            }
        }
        inside.contains(&true).then_some(Self { area, inside })
    }

    fn has(&self, x: usize, y: usize) -> bool {
        let area = self.area;
        (area.left..area.right).contains(&x)
            && (area.top..area.bottom).contains(&y)
            && self.inside[(y - area.top) * (area.right - area.left) + x - area.left]
    }

    /// Alle Stellen in der Schlinge, an denen Tinte ist. `ink` ist die Maske der
    /// ganzen Seite.
    fn inked<'a>(&'a self, ink: &'a [u8], width: usize) -> impl Iterator<Item = usize> + 'a {
        let area = self.area;
        (area.top..area.bottom)
            .flat_map(move |y| (area.left..area.right).map(move |x| (x, y)))
            .filter(|(x, y)| self.has(*x, *y))
            .map(move |(x, y)| y * width + x)
            .filter(|at| ink[*at] > 0)
    }

    /// Zusammenhängende Tinte, die mindestens zur Hälfte in der Schlinge liegt.
    pub fn whole(&self, ink: &[u8], width: usize) -> Vec<usize> {
        let height = ink.len() / width;
        let mut seen = vec![false; ink.len()];
        let mut found = Vec::new();
        for start in self.inked(ink, width) {
            if std::mem::replace(&mut seen[start], true) {
                continue;
            }
            // Der neue Teil von `found` ist zugleich die Warteschlange.
            let first = found.len();
            found.push(start);
            let (mut next, mut within, mut visible) = (first, 0, false);
            while let Some(&at) = found.get(next) {
                next += 1;
                let (x, y) = (at % width, at / width);
                within += usize::from(self.has(x, y));
                visible |= ink[at] >= VISIBLE;
                for y in y.saturating_sub(1)..(y + 2).min(height) {
                    for x in x.saturating_sub(1)..(x + 2).min(width) {
                        let near = y * width + x;
                        if ink[near] > 0 && !std::mem::replace(&mut seen[near], true) {
                            found.push(near);
                        }
                    }
                }
            }
            if !visible || within * 2 < found.len() - first {
                found.truncate(first);
            }
        }
        found
    }

    /// Genau das, was in der Schlinge liegt, auch wenn es weitergeht.
    pub fn part(&self, ink: &[u8], width: usize) -> Vec<usize> {
        let found: Vec<_> = self.inked(ink, width).collect();
        if found.iter().any(|at| ink[*at] >= VISIBLE) {
            found
        } else {
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: Area = Area {
        left: 0,
        top: 0,
        right: 20,
        bottom: 10,
    };

    fn square(left: f64, top: f64, right: f64, bottom: f64) -> Vec<(f64, f64)> {
        vec![(left, top), (right, top), (right, bottom), (left, bottom)]
    }

    /// Maske mit Tinte in diesen Rechtecken.
    fn ink(areas: &[Area]) -> Vec<u8> {
        let mut ink = vec![0; PAGE.right * PAGE.bottom];
        for area in areas {
            for y in area.top..area.bottom {
                ink[y * PAGE.right..][area.left..area.right].fill(255);
            }
        }
        ink
    }

    fn block(left: usize, top: usize, right: usize, bottom: usize) -> Area {
        Area {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn fills_the_line() {
        let area = Loop::new(&square(2.0, 1.0, 6.0, 4.0), PAGE).unwrap();
        assert_eq!(area.inside.iter().filter(|inside| **inside).count(), 12);
        assert!(area.has(2, 1) && area.has(5, 3));
        assert!(!area.has(1, 1) && !area.has(6, 3) && !area.has(5, 4));
        // Über den Rand hinaus zählt nur, was auf der Seite liegt.
        let area = Loop::new(&square(-5.0, -5.0, 50.0, 50.0), PAGE).unwrap();
        assert!(area.inside.iter().all(|inside| *inside));
        // Punkt, Strich und eine Schlinge neben der Seite.
        assert!(Loop::new(&[], PAGE).is_none());
        assert!(Loop::new(&[(3.0, 3.0)], PAGE).is_none());
        assert!(Loop::new(&[(3.0, 3.0), (9.0, 3.0)], PAGE).is_none());
        assert!(Loop::new(&square(30.0, 1.0, 40.0, 4.0), PAGE).is_none());
    }

    #[test]
    fn overlapping_ends_are_inside() {
        // Zweimal ganz herum.
        let line = square(2.0, 1.0, 6.0, 4.0).repeat(2);
        let area = Loop::new(&line, PAGE).unwrap();
        assert!(area.inside.iter().all(|inside| *inside));
    }

    #[test]
    fn takes_or_leaves_connected_ink() {
        // Links ein Zeichen, das etwas herausragt, rechts eine lange Linie.
        let ink = ink(&[block(2, 2, 6, 5), block(7, 7, 20, 8)]);
        let area = Loop::new(&square(1.0, 1.0, 5.0, 9.0), PAGE).unwrap();
        assert_eq!(area.whole(&ink, PAGE.right).len(), 12);
        let area = Loop::new(&square(6.0, 1.0, 11.0, 9.0), PAGE).unwrap();
        assert!(area.whole(&ink, PAGE.right).is_empty());
        assert_eq!(area.part(&ink, PAGE.right), [147, 148, 149, 150]);
    }

    #[test]
    fn invisible_remains_do_not_count() {
        // So etwas lässt der Radierer am Rand stehen.
        let ink: Vec<u8> = ink(&[block(2, 2, 6, 5)])
            .iter()
            .map(|ink| ink / 4)
            .collect();
        let area = Loop::new(&square(0.0, 0.0, 20.0, 10.0), PAGE).unwrap();
        assert!(area.whole(&ink, PAGE.right).is_empty());
        assert!(area.part(&ink, PAGE.right).is_empty());
    }
}

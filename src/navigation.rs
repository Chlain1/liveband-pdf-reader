//! Ablauf einer Folge von Songs. Bewusst ohne GTK, damit er testbar bleibt.

use std::rc::Rc;

/// Eine Seite im PDF eines Songs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Position {
    pub song: usize,
    pub page: usize,
}

/// Eine Stelle im Ablauf. Dieselbe Seite kann an mehreren Stellen stehen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Step {
    pub song: usize,
    /// Die wievielte aufgeschlagene Seite des Songs, ab 0.
    pub index: usize,
}

/// Ein einzelner Song ist eine Folge mit einem Eintrag.
#[derive(Debug, Clone, Default)]
pub struct Navigation {
    /// Seitenfolge je Song.
    orders: Rc<Vec<Vec<usize>>>,
    current: Option<Step>,
}

impl Navigation {
    /// Beginnt am Anfang von `start` oder des nächsten Songs mit Seiten.
    pub fn new(orders: Vec<Vec<usize>>, start: usize) -> Self {
        let mut navigation = Self {
            orders: Rc::new(orders),
            current: None,
        };
        navigation.current = navigation.first_step_from(start);
        navigation
    }

    /// `None`, wenn nichts geöffnet ist.
    pub fn current(&self) -> Option<Step> {
        self.current
    }

    /// Seitenfolge des aktuellen Songs.
    pub fn order(&self) -> &[usize] {
        self.current.map_or(&[], |at| &self.orders[at.song])
    }

    /// Die aufgeschlagene Seite.
    pub fn page(&self) -> Option<Position> {
        self.current.map(|at| self.page_at(at))
    }

    /// Die Seite nach dem Weiterblättern.
    pub fn upcoming_page(&self) -> Option<Position> {
        self.upcoming().map(|at| self.page_at(at))
    }

    fn page_at(&self, at: Step) -> Position {
        Position {
            song: at.song,
            page: self.orders[at.song][at.index],
        }
    }

    /// Einen Schritt weiter, am Songende der Anfang des nächsten Songs.
    pub fn upcoming(&self) -> Option<Step> {
        let at = self.current?;
        if at.index + 1 < self.orders[at.song].len() {
            Some(Step {
                index: at.index + 1,
                ..at
            })
        } else {
            self.next_song()
        }
    }

    /// Einen Schritt zurück, am Songanfang das Ende des vorigen Songs.
    pub fn preceding(&self) -> Option<Step> {
        let at = self.current?;
        if at.index > 0 {
            Some(Step {
                index: at.index - 1,
                ..at
            })
        } else {
            self.previous_song().map(|previous| Step {
                index: self.orders[previous.song].len() - 1,
                ..previous
            })
        }
    }

    pub fn next_song(&self) -> Option<Step> {
        self.first_step_from(self.current?.song + 1)
    }

    pub fn previous_song(&self) -> Option<Step> {
        let song = (0..self.current?.song)
            .rev()
            .find(|song| !self.orders[*song].is_empty())?;
        Some(Step { song, index: 0 })
    }

    /// Springt zu einer Stelle aus den Methoden oben. `false` bei `None`.
    pub fn go(&mut self, target: Option<Step>) -> bool {
        if target.is_some() {
            self.current = target;
        }
        target.is_some()
    }

    /// Geht im aktuellen Song an diese Stelle, wenn es sie gibt.
    pub fn open(&mut self, index: usize) {
        if index < self.order().len()
            && let Some(at) = &mut self.current
        {
            at.index = index;
        }
    }

    fn first_step_from(&self, song: usize) -> Option<Step> {
        let song = (song..self.orders.len()).find(|song| !self.orders[*song].is_empty())?;
        Some(Step { song, index: 0 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page_order::plain;

    fn at(song: usize, index: usize) -> Option<Step> {
        Some(Step { song, index })
    }

    /// Songs mit so vielen Seiten, alle der Reihe nach.
    fn songs(pages: &[usize], start: usize) -> Navigation {
        Navigation::new(pages.iter().map(|pages| plain(*pages)).collect(), start)
    }

    /// Alle Seiten, die man mit wiederholtem `step` sieht.
    fn walk(
        navigation: &mut Navigation,
        step: fn(&Navigation) -> Option<Step>,
    ) -> Vec<(usize, usize)> {
        let mut seen = Vec::new();
        loop {
            let page = navigation.page().unwrap();
            seen.push((page.song, page.page));
            let target = step(navigation);
            if !navigation.go(target) {
                return seen;
            }
        }
    }

    #[test]
    fn single_song_stops_at_both_ends() {
        let mut nav = songs(&[2], 0);
        assert_eq!(nav.preceding(), None);
        assert_eq!(walk(&mut nav, Navigation::upcoming), [(0, 0), (0, 1)]);
        assert_eq!(nav.current(), at(0, 1));
        assert_eq!(nav.upcoming_page(), None);
        assert_eq!(nav.next_song(), None);
        assert_eq!(nav.previous_song(), None);
    }

    #[test]
    fn whole_setlist_forward_and_back() {
        let mut nav = songs(&[2, 1, 3], 0);
        let mut order = vec![(0, 0), (0, 1), (1, 0), (2, 0), (2, 1), (2, 2)];
        assert_eq!(walk(&mut nav, Navigation::upcoming), order);
        order.reverse();
        assert_eq!(walk(&mut nav, Navigation::preceding), order);
    }

    #[test]
    fn repeats_play_through_forward_and_back() {
        // 1-2-1-3, dann ein Song, von dem nur Seite 2 gespielt wird.
        let mut nav = Navigation::new(vec![vec![0, 1, 0, 2], vec![1], vec![0]], 0);
        let mut order = vec![(0, 0), (0, 1), (0, 0), (0, 2), (1, 1), (2, 0)];
        assert_eq!(walk(&mut nav, Navigation::upcoming), order);
        order.reverse();
        assert_eq!(walk(&mut nav, Navigation::preceding), order);

        // Beim zweiten Mal Seite 1 geht es mit Seite 3 weiter.
        nav.open(2);
        assert_eq!(nav.page(), Some(Position { song: 0, page: 0 }));
        assert_eq!(nav.upcoming_page(), Some(Position { song: 0, page: 2 }));
        assert_eq!(nav.next_song(), at(1, 0));
    }

    #[test]
    fn song_change_goes_to_first_page() {
        let mut nav = songs(&[2, 3, 1], 1);
        assert_eq!(nav.current(), at(1, 0));
        assert_eq!(nav.order(), [0, 1, 2]);
        nav.go(nav.upcoming());
        assert_eq!(nav.previous_song(), at(0, 0));
        assert_eq!(nav.next_song(), at(2, 0));
    }

    #[test]
    fn songs_without_pages_are_skipped() {
        let mut nav = songs(&[0, 1, 0, 2], 0);
        assert_eq!(
            walk(&mut nav, Navigation::upcoming),
            [(1, 0), (3, 0), (3, 1)]
        );
        nav.go(nav.previous_song());
        assert_eq!(nav.current(), at(1, 0));
        assert_eq!(nav.preceding(), None);
    }

    #[test]
    fn nothing_open() {
        for mut nav in [Navigation::default(), Navigation::new(vec![], 0)] {
            nav.open(0);
            assert_eq!(nav.current(), None);
            assert_eq!(nav.page(), None);
            assert_eq!(nav.upcoming(), None);
            assert_eq!(nav.preceding(), None);
            assert!(nav.order().is_empty());
        }
    }

    #[test]
    fn opens_only_existing_places() {
        let mut nav = songs(&[2, 3], 1);
        nav.open(2);
        assert_eq!(nav.current(), at(1, 2));
        nav.open(3);
        assert_eq!(nav.current(), at(1, 2));
    }
}

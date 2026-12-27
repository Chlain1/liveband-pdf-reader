//! Position in einer Folge von Songs. Bewusst ohne GTK, damit sie testbar bleibt.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Position {
    pub song: usize,
    pub page: usize,
}

/// Ein einzelner Song ist eine Folge mit einem Eintrag.
#[derive(Debug, Clone, Default)]
pub struct Navigation {
    /// Seitenzahl je Song.
    pages: Vec<usize>,
    current: Option<Position>,
}

impl Navigation {
    /// Beginnt auf der ersten Seite von `start` oder des nächsten Songs mit Seiten.
    pub fn new(pages: Vec<usize>, start: usize) -> Self {
        let mut navigation = Self {
            pages,
            current: None,
        };
        navigation.current = navigation.first_page_from(start);
        navigation
    }

    /// `None`, wenn nichts geöffnet ist.
    pub fn current(&self) -> Option<Position> {
        self.current
    }

    /// Seitenzahl des aktuellen Songs.
    pub fn page_count(&self) -> usize {
        self.current.map_or(0, |at| self.pages[at.song])
    }

    /// Nächste Seite, am Songende die erste des nächsten Songs.
    pub fn upcoming(&self) -> Option<Position> {
        let at = self.current?;
        if at.page + 1 < self.pages[at.song] {
            Some(Position {
                page: at.page + 1,
                ..at
            })
        } else {
            self.next_song()
        }
    }

    /// Vorige Seite, am Songanfang die letzte des vorigen Songs.
    pub fn preceding(&self) -> Option<Position> {
        let at = self.current?;
        if at.page > 0 {
            Some(Position {
                page: at.page - 1,
                ..at
            })
        } else {
            self.previous_song().map(|previous| Position {
                page: self.pages[previous.song] - 1,
                ..previous
            })
        }
    }

    pub fn next_song(&self) -> Option<Position> {
        self.first_page_from(self.current?.song + 1)
    }

    pub fn previous_song(&self) -> Option<Position> {
        let song = (0..self.current?.song)
            .rev()
            .find(|song| self.pages[*song] > 0)?;
        Some(Position { song, page: 0 })
    }

    /// Springt zu einer Position aus den Methoden oben. `false` bei `None`.
    pub fn go(&mut self, target: Option<Position>) -> bool {
        if target.is_some() {
            self.current = target;
        }
        target.is_some()
    }

    /// Schlägt im aktuellen Song diese Seite auf, wenn es sie gibt.
    pub fn open_page(&mut self, page: usize) {
        if page < self.page_count()
            && let Some(at) = &mut self.current
        {
            at.page = page;
        }
    }

    fn first_page_from(&self, song: usize) -> Option<Position> {
        let song = (song..self.pages.len()).find(|song| self.pages[*song] > 0)?;
        Some(Position { song, page: 0 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(song: usize, page: usize) -> Option<Position> {
        Some(Position { song, page })
    }

    /// Alle Positionen, die man mit wiederholtem `step` erreicht.
    fn walk(
        navigation: &mut Navigation,
        step: fn(&Navigation) -> Option<Position>,
    ) -> Vec<(usize, usize)> {
        let mut seen = Vec::new();
        loop {
            let position = navigation.current().unwrap();
            seen.push((position.song, position.page));
            let target = step(navigation);
            if !navigation.go(target) {
                return seen;
            }
        }
    }

    #[test]
    fn single_song_stops_at_both_ends() {
        let mut nav = Navigation::new(vec![2], 0);
        assert_eq!(nav.preceding(), None);
        assert_eq!(walk(&mut nav, Navigation::upcoming), [(0, 0), (0, 1)]);
        assert_eq!(nav.current(), at(0, 1));
        assert_eq!(nav.next_song(), None);
        assert_eq!(nav.previous_song(), None);
    }

    #[test]
    fn whole_setlist_forward_and_back() {
        let mut nav = Navigation::new(vec![2, 1, 3], 0);
        let mut order = vec![(0, 0), (0, 1), (1, 0), (2, 0), (2, 1), (2, 2)];
        assert_eq!(walk(&mut nav, Navigation::upcoming), order);
        order.reverse();
        assert_eq!(walk(&mut nav, Navigation::preceding), order);
    }

    #[test]
    fn song_change_goes_to_first_page() {
        let mut nav = Navigation::new(vec![2, 3, 1], 1);
        assert_eq!(nav.current(), at(1, 0));
        assert_eq!(nav.page_count(), 3);
        nav.go(nav.upcoming());
        assert_eq!(nav.previous_song(), at(0, 0));
        assert_eq!(nav.next_song(), at(2, 0));
    }

    #[test]
    fn songs_without_pages_are_skipped() {
        let mut nav = Navigation::new(vec![0, 1, 0, 2], 0);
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
            nav.open_page(0);
            assert_eq!(nav.current(), None);
            assert_eq!(nav.upcoming(), None);
            assert_eq!(nav.preceding(), None);
            assert_eq!(nav.page_count(), 0);
        }
    }

    #[test]
    fn opens_only_existing_pages() {
        let mut nav = Navigation::new(vec![2, 3], 1);
        nav.open_page(2);
        assert_eq!(nav.current(), at(1, 2));
        nav.open_page(3);
        assert_eq!(nav.current(), at(1, 2));
    }
}

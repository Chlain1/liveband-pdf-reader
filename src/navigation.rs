//! Ablauf einer Folge von Songs. Bewusst ohne GTK, damit er testbar bleibt.

use std::collections::BTreeSet;
use std::ops::Range;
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

/// Was gleichzeitig zu sehen ist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    One(Position),
    /// Zwei Seiten nebeneinander. Rechts fehlt eine, wenn der Song vorher endet.
    Pair(Position, Option<Position>),
    /// Oben schon die nächste Seite, unten noch die aktuelle.
    Halves {
        top: Position,
        bottom: Position,
    },
}

impl View {
    pub fn positions(self) -> impl Iterator<Item = Position> {
        let (first, second) = match self {
            Self::One(page) => (page, None),
            Self::Pair(left, right) => (left, right),
            Self::Halves { top, bottom } => (top, Some(bottom)),
        };
        std::iter::once(first).chain(second)
    }
}

/// Ein einzelner Song ist eine Folge mit einem Eintrag.
#[derive(Debug, Clone, Default)]
pub struct Navigation {
    /// Seitenfolge je Song.
    orders: Rc<Vec<Vec<usize>>>,
    current: Option<Step>,
    /// Zwei Seiten nebeneinander haben Platz.
    pairs: bool,
    /// Songs mit Seiten im Querformat. Davon passt immer nur eine.
    wide: Rc<BTreeSet<usize>>,
    /// Weiter geht es in halben Schritten.
    halves: bool,
    /// Die erste Hälfte ist schon umgeblättert.
    turned: bool,
}

impl Navigation {
    /// Beginnt am Anfang von `start` oder des nächsten Songs mit Seiten.
    pub fn new(orders: Vec<Vec<usize>>, start: usize) -> Self {
        let mut navigation = Self {
            orders: Rc::new(orders),
            ..Self::default()
        };
        navigation.current = navigation.first_step_from(start);
        navigation
    }

    /// `None`, wenn nichts geöffnet ist.
    pub fn current(&self) -> Option<Step> {
        self.current
    }

    /// Seitenfolgen aller Songs.
    pub fn orders(&self) -> &[Vec<usize>] {
        &self.orders
    }

    /// Seitenfolge des aktuellen Songs.
    pub fn order(&self) -> &[usize] {
        self.current.map_or(&[], |at| &self.orders[at.song])
    }

    /// Stellen in der Seitenfolge, die an der aktuellen Stelle zu sehen sind.
    pub fn range(&self) -> Range<usize> {
        self.current.map_or(0..0, |at| self.range_at(at))
    }

    fn range_at(&self, at: Step) -> Range<usize> {
        if self.is_paired(at.song) {
            // Immer dieselben Paare, egal woher man kommt.
            let left = at.index - at.index % 2;
            left..(left + 2).min(self.orders[at.song].len())
        } else {
            at.index..at.index + 1
        }
    }

    fn is_paired(&self, song: usize) -> bool {
        self.pairs && self.orders[song].len() > 1 && !self.wide.contains(&song)
    }

    /// Was gerade zu sehen ist.
    pub fn view(&self) -> Option<View> {
        let view = self.view_at(self.current?);
        if self.turned {
            Some(self.half_view().unwrap_or(view))
        } else {
            Some(view)
        }
    }

    /// Was nach dem Weiterblättern zu sehen ist, ohne halben Schritt.
    pub fn upcoming_view(&self) -> Option<View> {
        self.upcoming().map(|at| self.view_at(at))
    }

    fn view_at(&self, at: Step) -> View {
        let page = |index: usize| Position {
            song: at.song,
            page: self.orders[at.song][index],
        };
        let range = self.range_at(at);
        if self.is_paired(at.song) {
            let right = Some(range.start + 1).filter(|right| range.contains(right));
            View::Pair(page(range.start), right.map(page))
        } else {
            View::One(page(range.start))
        }
    }

    /// Die Ansicht zwischen dieser und der nächsten Stelle. `None`, wenn der Song
    /// hier endet oder sich dabei nichts ändern würde.
    fn half_view(&self) -> Option<View> {
        let at = self.current?;
        let next = self.upcoming().filter(|next| next.song == at.song)?;
        let (now, then) = (self.view_at(at), self.view_at(next));
        let half = match (now, then) {
            (View::One(bottom), View::One(top)) if top != bottom => View::Halves { top, bottom },
            (View::Pair(_, right), View::Pair(left, _)) => View::Pair(left, right),
            _ => return None,
        };
        (half != now && half != then).then_some(half)
    }

    /// Eine Stelle weiter, am Songende der Anfang des nächsten Songs.
    pub fn upcoming(&self) -> Option<Step> {
        let at = self.current?;
        let index = self.range_at(at).end;
        if index < self.orders[at.song].len() {
            Some(Step { index, ..at })
        } else {
            self.next_song()
        }
    }

    /// Eine Stelle zurück, am Songanfang das Ende des vorigen Songs.
    pub fn preceding(&self) -> Option<Step> {
        let at = self.current?;
        match self.range_at(at).start {
            // Die letzte Seite, nicht der Anfang ihres Paars: Ob der Song dafür zu
            // breit ist, zeigt sich vielleicht erst beim Rendern.
            0 => {
                let song = self.previous_song()?.song;
                let index = self.orders[song].len() - 1;
                Some(Step { song, index })
            }
            start => {
                let index = start - 1;
                let index = self.range_at(Step { index, ..at }).start;
                Some(Step { index, ..at })
            }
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

    /// Anfang eines Songs. `None`, wenn es ihn nicht gibt oder er leer ist.
    pub fn song(&self, song: usize) -> Option<Step> {
        self.first_step_from(song).filter(|at| at.song == song)
    }

    /// Blättert weiter, auf Wunsch erst zur Hälfte. `false` am Ende.
    pub fn forward(&mut self) -> bool {
        if self.halves && !self.turned && self.half_view().is_some() {
            self.turned = true;
            return true;
        }
        self.go(self.upcoming())
    }

    /// Nimmt das letzte `forward` zurück. `false` am Anfang.
    pub fn back(&mut self) -> bool {
        if self.turned {
            self.turned = false;
            return true;
        }
        let went = self.go(self.preceding());
        self.turned = went && self.halves && self.half_view().is_some();
        went
    }

    /// Springt zu einer Stelle aus den Methoden oben. `false` bei `None`.
    pub fn go(&mut self, target: Option<Step>) -> bool {
        if target.is_some() {
            self.current = target;
            self.turned = false;
        }
        target.is_some()
    }

    /// Geht im aktuellen Song an diese Stelle, wenn es sie gibt.
    pub fn open(&mut self, index: usize) {
        if index < self.order().len()
            && let Some(at) = &mut self.current
        {
            at.index = index;
            self.turned = false;
        }
    }

    /// Schaltet halbe Schritte ein oder aus.
    pub fn set_halves(&mut self, halves: bool) {
        self.halves = halves;
        self.turned = false;
    }

    /// Haben zwei Seiten nebeneinander Platz? `true`, wenn das neu ist.
    pub fn set_pairs(&mut self, pairs: bool) -> bool {
        let changed = std::mem::replace(&mut self.pairs, pairs) != pairs;
        self.turned &= !changed;
        changed
    }

    /// Dieser Song hat eine Seite im Querformat. `true`, wenn das neu ist.
    pub fn set_wide(&mut self, song: usize) -> bool {
        let new = !self.wide.contains(&song);
        if new {
            // Einen halben Schritt nimmt das nur zurück, wenn hier zwei Seiten standen.
            let halved = self.pairs && self.current.is_some_and(|at| at.song == song);
            self.turned &= !halved;
            Rc::make_mut(&mut self.wide).insert(song);
        }
        new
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

    /// Alle Ansichten, die man mit wiederholtem `step` sieht.
    fn views(navigation: &mut Navigation, step: fn(&mut Navigation) -> bool) -> Vec<View> {
        let mut seen = Vec::new();
        loop {
            seen.push(navigation.view().unwrap());
            if !step(navigation) {
                return seen;
            }
        }
    }

    /// Dasselbe, wenn immer nur eine Seite zu sehen ist.
    fn walk(navigation: &mut Navigation, step: fn(&mut Navigation) -> bool) -> Vec<(usize, usize)> {
        let page = |view: View| match view {
            View::One(page) => (page.song, page.page),
            other => panic!("{other:?}"),
        };
        views(navigation, step).into_iter().map(page).collect()
    }

    fn page(song: usize, page: usize) -> Position {
        Position { song, page }
    }

    fn one(song: usize, number: usize) -> View {
        View::One(page(song, number))
    }

    fn pair(left: usize, right: usize) -> View {
        View::Pair(page(0, left), Some(page(0, right)))
    }

    fn halves(top: usize, bottom: usize) -> View {
        View::Halves {
            top: page(0, top),
            bottom: page(0, bottom),
        }
    }

    /// Vorwärts bis zum Ende, und zurück kommt genau dasselbe.
    fn there_and_back(navigation: &mut Navigation) -> Vec<View> {
        let forward = views(navigation, Navigation::forward);
        let mut back = views(navigation, Navigation::back);
        back.reverse();
        assert_eq!(back, forward);
        forward
    }

    #[test]
    fn single_song_stops_at_both_ends() {
        let mut nav = songs(&[2], 0);
        assert_eq!(nav.preceding(), None);
        assert_eq!(walk(&mut nav, Navigation::forward), [(0, 0), (0, 1)]);
        assert_eq!(nav.current(), at(0, 1));
        assert_eq!(nav.upcoming_view(), None);
        assert_eq!(nav.next_song(), None);
        assert_eq!(nav.previous_song(), None);
    }

    #[test]
    fn whole_setlist_forward_and_back() {
        let mut nav = songs(&[2, 1, 3], 0);
        let mut order = vec![(0, 0), (0, 1), (1, 0), (2, 0), (2, 1), (2, 2)];
        assert_eq!(walk(&mut nav, Navigation::forward), order);
        order.reverse();
        assert_eq!(walk(&mut nav, Navigation::back), order);
    }

    #[test]
    fn repeats_play_through_forward_and_back() {
        // 1-2-1-3, dann ein Song, von dem nur Seite 2 gespielt wird.
        let mut nav = Navigation::new(vec![vec![0, 1, 0, 2], vec![1], vec![0]], 0);
        let mut order = vec![(0, 0), (0, 1), (0, 0), (0, 2), (1, 1), (2, 0)];
        assert_eq!(walk(&mut nav, Navigation::forward), order);
        order.reverse();
        assert_eq!(walk(&mut nav, Navigation::back), order);

        // Beim zweiten Mal Seite 1 geht es mit Seite 3 weiter.
        nav.open(2);
        assert_eq!(nav.view(), Some(one(0, 0)));
        assert_eq!(nav.upcoming_view(), Some(one(0, 2)));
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
    fn jumps_to_the_start_of_any_song() {
        let mut nav = Navigation::new(vec![vec![0, 1], vec![], vec![2, 0, 2]], 0);
        assert!(nav.go(nav.song(2)));
        assert_eq!(nav.view(), Some(one(2, 2)));
        // Im selben Song geht es zurück an den Anfang.
        nav.open(2);
        assert!(nav.go(nav.song(2)));
        assert_eq!(nav.current(), at(2, 0));
        assert!(nav.go(nav.song(0)));
        assert_eq!(nav.current(), at(0, 0));
        assert_eq!(nav.song(1), None);
        assert_eq!(nav.song(3), None);
    }

    #[test]
    fn songs_without_pages_are_skipped() {
        let mut nav = songs(&[0, 1, 0, 2], 0);
        assert_eq!(
            walk(&mut nav, Navigation::forward),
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
            assert_eq!(nav.view(), None);
            assert!(!nav.forward() && !nav.back());
            assert_eq!(nav.range(), 0..0);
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

    #[test]
    fn pairs_stay_within_a_song() {
        // Drei Seiten, eine, zwei.
        let mut nav = songs(&[3, 1, 2], 0);
        assert!(nav.set_pairs(true));
        assert!(!nav.set_pairs(true));
        let expected = [
            pair(0, 1),
            View::Pair(page(0, 2), None),
            one(1, 0),
            View::Pair(page(2, 0), Some(page(2, 1))),
        ];
        assert_eq!(there_and_back(&mut nav), expected);

        // Quer sind es feste Paare, zurück im Hochformat dieselbe Seite.
        nav.open(1);
        assert_eq!((nav.view(), nav.range()), (Some(pair(0, 1)), 0..2));
        nav.set_pairs(false);
        assert_eq!((nav.view(), nav.range()), (Some(one(0, 1)), 1..2));
    }

    #[test]
    fn wide_pages_are_shown_alone() {
        let mut nav = songs(&[2, 2], 0);
        nav.set_pairs(true);
        assert!(nav.set_wide(0));
        assert!(!nav.set_wide(0));
        let last = View::Pair(page(1, 0), Some(page(1, 1)));
        assert_eq!(there_and_back(&mut nav), [one(0, 0), one(0, 1), last]);
    }

    /// Ob ein Song zu breit für Paare ist, zeigt sich erst beim Rendern.
    #[test]
    fn going_back_into_a_wide_song_ends_on_its_last_page() {
        let mut nav = songs(&[2, 1], 1);
        nav.set_pairs(true);
        assert!(nav.back());
        assert_eq!(nav.view(), Some(pair(0, 1)));
        nav.set_wide(0);
        assert_eq!(nav.view(), Some(one(0, 1)));
    }

    #[test]
    fn wide_pages_do_not_undo_a_half_step() {
        let mut nav = songs(&[2, 1], 0);
        nav.set_halves(true);
        nav.forward();
        nav.set_wide(0);
        nav.set_wide(1);
        assert_eq!(nav.view(), Some(halves(1, 0)));

        // Zu zweit nebeneinander gibt es ihn danach nicht mehr.
        let mut nav = songs(&[4], 0);
        nav.set_halves(true);
        nav.set_pairs(true);
        nav.forward();
        nav.set_wide(0);
        assert_eq!(nav.view(), Some(one(0, 0)));
    }

    #[test]
    fn half_steps_show_the_next_page_on_top() {
        // Am Songende geht es ganz weiter.
        let mut nav = songs(&[3, 1], 0);
        nav.set_halves(true);
        let expected = [
            one(0, 0),
            halves(1, 0),
            one(0, 1),
            halves(2, 1),
            one(0, 2),
            one(1, 0),
        ];
        assert_eq!(there_and_back(&mut nav), expected);

        // Gemerkt wird die Seite, die unten noch zu sehen ist.
        nav.forward();
        assert_eq!((nav.view(), nav.current()), (Some(halves(1, 0)), at(0, 0)));
        assert_eq!(nav.upcoming_view(), Some(one(0, 1)));
        // Ein Sprung und das Ausschalten zeigen wieder ganze Seiten.
        assert!(nav.go(nav.song(0)));
        assert_eq!(nav.view(), Some(one(0, 0)));
        nav.forward();
        nav.set_halves(false);
        assert_eq!(nav.view(), Some(one(0, 0)));
    }

    #[test]
    fn half_steps_turn_the_left_page_first() {
        let mut nav = songs(&[5], 0);
        nav.set_halves(true);
        nav.set_pairs(true);
        let last = View::Pair(page(0, 4), None);
        let expected = [pair(0, 1), pair(2, 1), pair(2, 3), pair(4, 3), last];
        assert_eq!(there_and_back(&mut nav), expected);
    }

    #[test]
    fn no_half_step_without_a_visible_change() {
        let order = |order: &[usize]| {
            let mut nav = Navigation::new(vec![order.to_vec()], 0);
            nav.set_halves(true);
            nav
        };
        // Dieselbe Seite noch einmal.
        let mut nav = order(&[0, 0, 1]);
        assert_eq!(
            there_and_back(&mut nav),
            [one(0, 0), one(0, 0), halves(1, 0), one(0, 1)]
        );
        // Links oder rechts bleibt gleich.
        let mut nav = order(&[0, 1, 0, 2, 3, 2]);
        nav.set_pairs(true);
        assert_eq!(
            there_and_back(&mut nav),
            [pair(0, 1), pair(0, 2), pair(3, 2)]
        );
    }
}

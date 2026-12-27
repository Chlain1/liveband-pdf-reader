//! Hält gerenderte Seiten: nur was gerade und was als Nächstes zu sehen ist.

use crate::navigation::Position;
use crate::renderer::PageKey;

#[derive(Debug)]
pub struct PageCache<T> {
    entries: Vec<(PageKey, T)>,
}

impl<T> Default for PageCache<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<T> PageCache<T> {
    /// Gibt alles frei, was nicht zu den gewünschten Seiten gehört. Seiten in
    /// alter Größe bleiben als Übergang, bis `insert` sie ersetzt.
    pub fn retain_pages(&mut self, wanted: &[PageKey]) {
        self.entries
            .retain(|(key, _)| wanted.iter().any(|w| w.position == key.position));
    }

    /// Gewünschte Seiten, die in genau dieser Größe noch fehlen.
    pub fn missing(&self, wanted: &[PageKey]) -> Vec<PageKey> {
        wanted
            .iter()
            .filter(|w| !self.entries.iter().any(|(key, _)| key == *w))
            .copied()
            .collect()
    }

    pub fn insert(&mut self, key: PageKey, image: T) {
        self.entries.retain(|(k, _)| k.position != key.position);
        self.entries.push((key, image));
    }

    pub fn get(&self, position: Position) -> Option<&T> {
        self.entries
            .iter()
            .find(|(key, _)| key.position == position)
            .map(|(_, image)| image)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::Viewport;

    fn at(page: usize) -> Position {
        Position { song: 0, page }
    }

    fn key(page: usize, width: i32) -> PageKey {
        PageKey {
            position: at(page),
            viewport: Viewport { width, height: 100 },
            crop: None,
            written: None,
            dark: false,
        }
    }

    #[test]
    fn keeps_only_wanted_pages() {
        let mut cache = PageCache::default();
        cache.insert(key(0, 50), 'a');
        cache.insert(key(1, 50), 'b');

        let wanted = [key(1, 50), key(2, 50)];
        cache.retain_pages(&wanted);
        assert_eq!(cache.get(at(0)), None);
        assert_eq!(cache.get(at(1)), Some(&'b'));
        assert_eq!(cache.missing(&wanted), vec![key(2, 50)]);
    }

    #[test]
    fn old_size_is_shown_until_replaced() {
        let mut cache = PageCache::default();
        cache.insert(key(0, 50), "alt");

        let wanted = [key(0, 80)];
        cache.retain_pages(&wanted);
        assert_eq!(cache.get(at(0)), Some(&"alt"));
        assert_eq!(cache.missing(&wanted), wanted.to_vec());

        cache.insert(key(0, 80), "neu");
        assert_eq!(cache.get(at(0)), Some(&"neu"));
        assert_eq!(cache.entries.len(), 1);
    }
}

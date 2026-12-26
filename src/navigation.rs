//! Position im Dokument. Bewusst ohne GTK, damit sie testbar bleibt.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Navigation {
    current: usize,
    count: usize,
}

impl Navigation {
    pub fn new(count: usize) -> Self {
        Self { current: 0, count }
    }

    /// Aktuelle Seite (ab 0) oder `None`, wenn kein Dokument geladen ist.
    pub fn current(&self) -> Option<usize> {
        (self.count > 0).then_some(self.current)
    }

    pub fn count(&self) -> usize {
        self.count
    }

    /// Seite, die nach der aktuellen kommt und vorab gerendert wird.
    pub fn upcoming(&self) -> Option<usize> {
        let next = self.current + 1;
        (next < self.count).then_some(next)
    }

    /// Blättert vor. `false`, wenn es keine weitere Seite gibt.
    pub fn forward(&mut self) -> bool {
        match self.upcoming() {
            Some(next) => {
                self.current = next;
                true
            }
            None => false,
        }
    }

    /// Blättert zurück. `false` auf der ersten Seite.
    pub fn back(&mut self) -> bool {
        match self.current.checked_sub(1) {
            Some(previous) => {
                self.current = previous;
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_at_both_ends() {
        let mut nav = Navigation::new(2);
        assert!(!nav.back());
        assert!(nav.forward());
        assert_eq!(nav.current(), Some(1));
        assert_eq!(nav.upcoming(), None);
        assert!(!nav.forward());
        assert_eq!(nav.current(), Some(1));
        assert!(nav.back());
        assert_eq!(nav.current(), Some(0));
    }

    #[test]
    fn empty_document_has_no_page() {
        let mut nav = Navigation::default();
        assert_eq!(nav.current(), None);
        assert_eq!(nav.upcoming(), None);
        assert!(!nav.forward());
        assert!(!nav.back());
    }
}

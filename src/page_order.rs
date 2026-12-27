//! Eigene Seitenfolge eines Songs, z. B. „1-2-1-3“ für eine Wiederholung.
//! Im Text zählen Seiten ab 1, in der Folge ab 0.

use std::ops::Range;

/// Alle Seiten der Reihe nach.
pub fn plain(pages: usize) -> Vec<usize> {
    (0..pages).collect()
}

/// `None`, wenn etwas anderes als Zahlen darin steht oder es die Seite nicht gibt.
/// Ohne Zahlen kommen alle Seiten der Reihe nach.
pub fn parse(text: &str, pages: usize) -> Option<Vec<usize>> {
    let order: Option<Vec<usize>> = text
        .split(|c: char| c.is_whitespace() || "-–,.;".contains(c))
        .filter(|part| !part.is_empty())
        .map(|part| {
            let page: usize = part.parse().ok()?;
            page.checked_sub(1).filter(|page| *page < pages)
        })
        .collect();
    order.map(|order| {
        if order.is_empty() {
            plain(pages)
        } else {
            order
        }
    })
}

/// Leer, wenn alle Seiten der Reihe nach kommen.
pub fn text(order: &[usize], pages: usize) -> String {
    if order == plain(pages) {
        return String::new();
    }
    let pages: Vec<String> = order.iter().map(|page| (page + 1).to_string()).collect();
    pages.join("-")
}

/// „Seite 1 von 3“ oder, mit eigener Seitenfolge, „Seite 1 (3 von 4)“. `range`
/// sind die sichtbaren Stellen der Folge.
pub fn place(order: &[usize], range: Range<usize>) -> String {
    let (first, last, length) = (range.start + 1, range.end, order.len());
    let (name, place) = if first < last {
        ("Seiten", format!("{first}–{last} von {length}"))
    } else {
        ("Seite", format!("{first} von {length}"))
    };
    if order == plain(length) {
        return format!("{name} {place}");
    }
    let pages: Vec<String> = order[range]
        .iter()
        .map(|page| (page + 1).to_string())
        .collect();
    format!("{name} {} ({place})", pages.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_visible_pages() {
        assert_eq!(place(&[0, 1, 2], 1..2), "Seite 2 von 3");
        assert_eq!(place(&[0, 1, 2], 0..2), "Seiten 1–2 von 3");
        assert_eq!(place(&[0, 1, 0, 2], 2..3), "Seite 1 (3 von 4)");
        assert_eq!(place(&[0, 1, 0, 2], 2..4), "Seiten 1, 3 (3–4 von 4)");
    }

    #[test]
    fn reads_pages_with_any_separator() {
        for text in [
            "1-2-1-3",
            " 1, 2, 1, 3 ",
            "1 2 1 3",
            "1.2.1.3",
            "1 – 2 – 1 – 3-",
        ] {
            assert_eq!(parse(text, 3), Some(vec![0, 1, 0, 2]), "{text}");
        }
        // Seiten dürfen auch fehlen.
        assert_eq!(parse("2-3", 3), Some(vec![1, 2]));
        assert_eq!(parse("12", 12), Some(vec![11]));
    }

    #[test]
    fn nothing_means_all_pages() {
        for text in ["", "  ", "-"] {
            assert_eq!(parse(text, 3), Some(vec![0, 1, 2]));
        }
    }

    #[test]
    fn rejects_what_is_not_in_the_pdf() {
        for text in ["0", "4", "1-4", "1-a", "1x2", "99999999999999999999999"] {
            assert_eq!(parse(text, 3), None, "{text}");
        }
        assert_eq!(parse("1", 0), None);
    }

    #[test]
    fn text_can_be_read_again() {
        assert_eq!(text(&[0, 1, 0, 2], 3), "1-2-1-3");
        assert_eq!(text(&[0, 1], 3), "1-2");
        assert_eq!(text(&[0, 1, 2], 3), "");
        for order in [vec![0, 1, 0, 2], vec![2], vec![0, 1, 2]] {
            assert_eq!(parse(&text(&order, 3), 3), Some(order));
        }
    }
}

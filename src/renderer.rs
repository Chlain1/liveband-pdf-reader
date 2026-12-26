//! Rendert PDF-Seiten in einem eigenen Thread, damit die Bedienung nie wartet.
//!
//! Poppler-Objekte verlassen diesen Thread nicht, nur fertige Pixel.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use gtk::{cairo, gio, glib, prelude::*};

/// Verfügbare Fläche in Gerätepixeln.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Viewport {
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageKey {
    pub page: usize,
    pub viewport: Viewport,
}

/// Fertige Seite im Format BGRX, 4 Byte je Pixel.
pub struct PageImage {
    pub width: i32,
    pub height: i32,
    pub stride: usize,
    pub data: glib::Bytes,
}

pub enum Event {
    Opened {
        pages: usize,
    },
    OpenFailed(String),
    Rendered {
        key: PageKey,
        image: PageImage,
        took: Duration,
    },
    RenderFailed {
        key: PageKey,
        message: String,
    },
}

/// Beim Verwerfen endet der Thread und gibt das Dokument frei.
pub struct Renderer {
    requests: Sender<Vec<PageKey>>,
}

impl Renderer {
    /// Öffnet die Datei. `notify` läuft im Render-Thread.
    pub fn open(path: PathBuf, notify: impl Fn(Event) + Send + 'static) -> Self {
        let (requests, inbox) = mpsc::channel();
        thread::spawn(move || run(path, &inbox, notify));
        Self { requests }
    }

    /// Bestellt Seiten in dieser Reihenfolge. Ersetzt die vorige Bestellung.
    pub fn request(&self, pages: Vec<PageKey>) {
        // Schlägt nur fehl, wenn das Öffnen scheiterte. Das ist schon gemeldet.
        let _ = self.requests.send(pages);
    }
}

fn run(path: PathBuf, inbox: &Receiver<Vec<PageKey>>, notify: impl Fn(Event)) {
    let uri = gio::File::for_path(path).uri();
    let document = match poppler::Document::from_file(&uri, None) {
        Ok(document) => document,
        Err(error) => return notify(Event::OpenFailed(error.message().to_owned())),
    };
    let pages = usize::try_from(document.n_pages()).unwrap_or(0);
    if pages == 0 {
        return notify(Event::OpenFailed("Das PDF enthält keine Seiten".into()));
    }
    notify(Event::Opened { pages });

    let mut order = Vec::new();
    loop {
        if order.is_empty() {
            match inbox.recv() {
                Ok(new) => order = new,
                Err(_) => return,
            }
        }
        if !take_latest(inbox, &mut order) {
            return;
        }
        if order.is_empty() {
            continue;
        }

        let key = order.remove(0);
        let start = Instant::now();
        let result = render(&document, key);

        // Kam währenddessen eine neue Bestellung, zählt die fertige Seite mit.
        if !take_latest(inbox, &mut order) {
            return;
        }
        order.retain(|k| *k != key);

        notify(match result {
            Ok(image) => Event::Rendered {
                key,
                image,
                took: start.elapsed(),
            },
            Err(message) => Event::RenderFailed { key, message },
        });
    }
}

/// Übernimmt die neueste wartende Bestellung. `false`, wenn niemand mehr zuhört.
fn take_latest(inbox: &Receiver<Vec<PageKey>>, order: &mut Vec<PageKey>) -> bool {
    loop {
        match inbox.try_recv() {
            Ok(new) => *order = new,
            Err(TryRecvError::Empty) => return true,
            Err(TryRecvError::Disconnected) => return false,
        }
    }
}

fn render(document: &poppler::Document, key: PageKey) -> Result<PageImage, String> {
    let page = i32::try_from(key.page)
        .ok()
        .filter(|index| *index < document.n_pages())
        .and_then(|index| document.page(index))
        .ok_or("Seite nicht lesbar")?;
    let (page_width, page_height) = page.size();
    let (width, height, scale) =
        fit(page_width, page_height, key.viewport).ok_or("Ungültige Seitengröße")?;

    let surface = cairo::ImageSurface::create(cairo::Format::Rgb24, width, height)
        .map_err(|e| e.to_string())?;
    {
        let cr = cairo::Context::new(&surface).map_err(|e| e.to_string())?;
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.paint().map_err(|e| e.to_string())?;
        cr.scale(scale, scale);
        page.render(&cr);
        cr.status().map_err(|e| e.to_string())?;
    }

    let stride = surface.stride() as usize;
    let data = surface.take_data().map_err(|e| e.to_string())?;
    Ok(PageImage {
        width,
        height,
        stride,
        data: glib::Bytes::from_owned(data),
    })
}

/// Größte Bildgröße mit dem Seitenverhältnis der Seite, die in die Fläche passt.
fn fit(page_width: f64, page_height: f64, viewport: Viewport) -> Option<(i32, i32, f64)> {
    if !(page_width > 0.0 && page_height > 0.0 && viewport.width > 0 && viewport.height > 0) {
        return None;
    }
    let (max_width, max_height) = (f64::from(viewport.width), f64::from(viewport.height));
    let scale = (max_width / page_width).min(max_height / page_height);
    let width = (page_width * scale).round().clamp(1.0, max_width) as i32;
    let height = (page_height * scale).round().clamp(1.0, max_height) as i32;
    Some((width, height, scale))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIMEOUT: Duration = Duration::from_secs(20);

    /// PDF, dessen Seiten vollflächig in je einem Grauton gefüllt sind.
    fn sample_pdf(name: &str, pages: usize) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("liveband-test-{}-{name}.pdf", std::process::id()));
        let surface = cairo::PdfSurface::new(200.0, 400.0, &path).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        for page in 0..pages {
            let gray = page as f64 * 0.2;
            cr.set_source_rgb(gray, gray, gray);
            cr.paint().unwrap();
            cr.show_page().unwrap();
        }
        surface.finish();
        path
    }

    fn key(page: usize) -> PageKey {
        PageKey {
            page,
            viewport: Viewport {
                width: 100,
                height: 100,
            },
        }
    }

    fn open(path: PathBuf) -> (Renderer, Receiver<Event>) {
        let (tx, rx) = mpsc::channel();
        let renderer = Renderer::open(path, move |event| {
            let _ = tx.send(event);
        });
        (renderer, rx)
    }

    #[test]
    fn fits_page_into_viewport() {
        let viewport = Viewport {
            width: 1600,
            height: 1000,
        };
        assert_eq!(fit(100.0, 200.0, viewport), Some((500, 1000, 5.0)));
        assert_eq!(fit(400.0, 100.0, viewport), Some((1600, 400, 4.0)));
        assert_eq!(fit(0.0, 100.0, viewport), None);
        assert_eq!(fit(100.0, 100.0, Viewport::default()), None);
    }

    #[test]
    fn renders_requested_pages_in_order() {
        let path = sample_pdf("order", 3);
        let (renderer, events) = open(path.clone());
        assert!(matches!(
            events.recv_timeout(TIMEOUT),
            Ok(Event::Opened { pages: 3 })
        ));

        renderer.request(vec![key(2), key(1)]);
        for (page, gray) in [(2, 102), (1, 51)] {
            let Ok(Event::Rendered { key, image, .. }) = events.recv_timeout(TIMEOUT) else {
                panic!("Seite {page} fehlt");
            };
            assert_eq!(key.page, page);
            assert_eq!((image.width, image.height), (50, 100));
            let center = 50 * image.stride + 25 * 4;
            assert_eq!(image.data[center], gray);
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn reports_missing_page_and_carries_on() {
        let path = sample_pdf("missing", 1);
        let (renderer, events) = open(path.clone());
        renderer.request(vec![key(7), key(0)]);
        assert!(matches!(
            events.recv_timeout(TIMEOUT),
            Ok(Event::Opened { .. })
        ));
        assert!(matches!(
            events.recv_timeout(TIMEOUT),
            Ok(Event::RenderFailed { .. })
        ));
        assert!(matches!(
            events.recv_timeout(TIMEOUT),
            Ok(Event::Rendered { .. })
        ));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn reports_unreadable_file() {
        let (_renderer, events) = open("/gibt/es/nicht.pdf".into());
        assert!(matches!(
            events.recv_timeout(TIMEOUT),
            Ok(Event::OpenFailed(_))
        ));
    }

    #[test]
    fn newest_order_wins() {
        let (tx, rx) = mpsc::channel();
        tx.send(vec![key(1)]).unwrap();
        tx.send(vec![key(5)]).unwrap();
        let mut order = vec![key(0)];
        assert!(take_latest(&rx, &mut order));
        assert_eq!(order, vec![key(5)]);
        drop(tx);
        assert!(!take_latest(&rx, &mut order));
    }
}

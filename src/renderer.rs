//! Rendert PDF-Seiten in einem eigenen Thread, damit die Bedienung nie wartet.
//!
//! Poppler-Objekte verlassen diesen Thread nicht, nur fertige Pixel.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use gtk::{cairo, gio, glib, prelude::*};

use crate::annotations::{Area, resolution};
use crate::dark;
use crate::margins::{self, Part};
use crate::navigation::Position;

/// So viele PDFs bleiben offen: der aktuelle und der nächste Song.
const OPEN_DOCUMENTS: usize = 2;
/// Längste Kante des Probebilds, auf dem die Ränder gesucht werden.
const SAMPLE: f64 = 600.0;

/// Verfügbare Fläche in Gerätepixeln. Im Querformat bekommt jede von zwei Seiten
/// eine halbe.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Viewport {
    pub width: i32,
    pub height: i32,
}

/// Ausschnitt einer weiter vergrößerten Seite, höchstens so groß wie die
/// Anzeigefläche.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crop {
    /// Vergrößerung in Schritten von 1/`UNIT`.
    pub zoom: i32,
    /// Linke obere Ecke in Pixeln der vergrößerten Seite.
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

impl Crop {
    pub const UNIT: i32 = 1024;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageKey {
    pub position: Position,
    pub viewport: Viewport,
    /// `None`: die Seite ohne ihre weißen Ränder.
    pub crop: Option<Crop>,
    /// Beschriftete Fläche in Maskenpixeln. Sie bleibt auch im Rand sichtbar.
    pub written: Option<Area>,
    /// Helle Noten auf schwarzem Grund.
    pub dark: bool,
}

/// Fertige Seite oder ein Ausschnitt davon im Format BGRA, 4 Byte je Pixel, überall deckend.
pub struct PageImage {
    pub width: i32,
    pub height: i32,
    pub stride: usize,
    pub data: glib::Bytes,
    /// Seitengröße in Punkt.
    pub size: (f64, f64),
    /// Pixel je Punkt.
    pub scale: f64,
    /// Linke obere Ecke des Bilds in Pixeln der ganzen Seite.
    pub origin: (usize, usize),
    pub written: Option<Area>,
    pub dark: bool,
    /// Hat der Song irgendwo eine Seite im Querformat?
    pub wide: bool,
}

pub enum Event {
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

/// Beim Verwerfen endet der Thread und gibt die Dokumente frei.
pub struct Renderer {
    requests: Sender<Vec<PageKey>>,
}

impl Renderer {
    /// Rendert aus den PDFs der Songs mit ihren Seitenfolgen, geöffnet wird erst bei
    /// Bedarf. `notify` läuft im Render-Thread.
    pub fn new(songs: Vec<(PathBuf, Vec<usize>)>, notify: impl Fn(Event) + Send + 'static) -> Self {
        let (requests, inbox) = mpsc::channel();
        thread::spawn(move || run(songs, &inbox, notify));
        Self { requests }
    }

    /// Bestellt Seiten in dieser Reihenfolge. Ersetzt die vorige Bestellung.
    pub fn request(&self, pages: Vec<PageKey>) {
        // Der Thread endet erst, wenn dieser Sender verschwindet.
        let _ = self.requests.send(pages);
    }
}

/// Seitenzahl eines PDFs. Fehler, wenn es sich nicht öffnen lässt oder leer ist.
pub fn page_count(path: &Path) -> Result<usize, String> {
    match usize::try_from(open_document(path)?.n_pages()) {
        Ok(pages) if pages > 0 => Ok(pages),
        _ => Err("Das PDF enthält keine Seiten".into()),
    }
}

pub fn open_document(path: &Path) -> Result<poppler::Document, String> {
    let uri = gio::File::for_path(path).uri();
    poppler::Document::from_file(&uri, None).map_err(|error| error.message().to_owned())
}

/// Zuletzt benutzte Dokumente, das neueste hinten.
struct Documents {
    songs: Vec<(PathBuf, Vec<usize>)>,
    open: Vec<Open>,
}

struct Open {
    song: usize,
    document: poppler::Document,
    /// Eine der gespielten Seiten ist im Querformat.
    wide: bool,
}

impl Documents {
    fn get(&mut self, song: usize) -> Result<&Open, String> {
        let entry = match self.open.iter().position(|open| open.song == song) {
            Some(index) => self.open.remove(index),
            None => {
                let (path, order) = self.songs.get(song).ok_or("Song nicht gefunden")?;
                let document = open_document(path)?;
                let is_wide = |index: &usize| {
                    page(&document, *index).is_ok_and(|page| page.size().0 > page.size().1)
                };
                let wide = order.iter().any(is_wide);
                if self.open.len() >= OPEN_DOCUMENTS {
                    self.open.remove(0);
                }
                Open {
                    song,
                    document,
                    wide,
                }
            }
        };
        self.open.push(entry);
        Ok(&self.open[self.open.len() - 1])
    }
}

fn run(songs: Vec<(PathBuf, Vec<usize>)>, inbox: &Receiver<Vec<PageKey>>, notify: impl Fn(Event)) {
    let mut documents = Documents {
        songs,
        open: Vec::new(),
    };
    // Die Ränder jeder Seite müssen nur einmal gesucht werden.
    let mut trimmed = HashMap::new();
    let mut order: Vec<PageKey> = Vec::new();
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

        let key = order[0];
        let start = Instant::now();
        let trimmed = documents
            .get(key.position.song)
            .and_then(|open| Ok((trim_once(&open.document, key.position, &mut trimmed)?, open)));
        // Die Ränder zu suchen dauert fast so lange wie das Malen. Ist die Seite schon
        // überholt, geht es gleich mit der neuen Bestellung weiter.
        if !take_latest(inbox, &mut order) {
            return;
        }
        if order.first() != Some(&key) {
            continue;
        }
        let result =
            trimmed.and_then(|((page, trimmed), open)| render(&page, trimmed, key, open.wide));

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

fn page(document: &poppler::Document, index: usize) -> Result<poppler::Page, String> {
    i32::try_from(index)
        .ok()
        .filter(|index| *index < document.n_pages())
        .and_then(|index| document.page(index))
        .ok_or("Seite nicht lesbar".into())
}

/// Eine Seite und ihr Teil ohne weiße Ränder.
fn trim_once(
    document: &poppler::Document,
    position: Position,
    trimmed: &mut HashMap<Position, Part>,
) -> Result<(poppler::Page, Part), String> {
    let page = page(document, position.page)?;
    let part = match trimmed.get(&position) {
        Some(part) => *part,
        None => {
            let found = trim(&page, page.size())?;
            trimmed.insert(position, found);
            found
        }
    };
    Ok((page, part))
}

fn render(
    page: &poppler::Page,
    trimmed: Part,
    key: PageKey,
    wide: bool,
) -> Result<PageImage, String> {
    let size = page.size();
    let written = key
        .written
        .map(|area| Part::from_pixels(area, resolution(size)));
    let view =
        margins::view(size, trimmed, written, key.viewport).ok_or("Ungültige Seitengröße")?;
    let (mut width, mut height, mut scale) = (view.width, view.height, view.scale);
    let mut origin = (view.left as usize, view.top as usize);
    if let Some(crop) = key.crop {
        scale *= f64::from(crop.zoom) / f64::from(Crop::UNIT);
        let visible = |page: f64, start: i32, space: i32| {
            Some((page * scale).round() as i32 - start)
                .filter(|rest| *rest > 0 && start >= 0)
                .map(|rest| rest.min(space))
        };
        width = visible(size.0, crop.left, crop.width).ok_or("Leerer Ausschnitt")?;
        height = visible(size.1, crop.top, crop.height).ok_or("Leerer Ausschnitt")?;
        origin = (crop.left as usize, crop.top as usize);
    }

    let mut surface = paint(page, (width, height), scale, origin)?;
    if key.dark {
        dark::swap_all(&mut surface.data().map_err(|e| e.to_string())?);
    }
    let stride = surface.stride() as usize;
    let data = surface.take_data().map_err(|e| e.to_string())?;
    Ok(PageImage {
        width,
        height,
        stride,
        data: glib::Bytes::from_owned(data),
        size,
        scale,
        origin,
        written: key.written,
        dark: key.dark,
        wide,
    })
}

/// Malt die Seite ab der Ecke `origin` auf weißen Grund.
fn paint(
    page: &poppler::Page,
    (width, height): (i32, i32),
    scale: f64,
    origin: (usize, usize),
) -> Result<cairo::ImageSurface, String> {
    // Mit Deckkraft, obwohl sie überall voll ist: Ohne sie wandelt GTK die Seite
    // bei jedem Bild um, und Schreiben kostet ein Vielfaches.
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, width, height)
        .map_err(|e| e.to_string())?;
    let cr = cairo::Context::new(&surface).map_err(|e| e.to_string())?;
    cr.set_source_rgb(1.0, 1.0, 1.0);
    cr.paint().map_err(|e| e.to_string())?;
    cr.translate(-(origin.0 as f64), -(origin.1 as f64));
    cr.scale(scale, scale);
    page.render(&cr);
    cr.status().map_err(|e| e.to_string())?;
    drop(cr);
    Ok(surface)
}

/// Die Seite ohne ihre weißen Ränder.
fn trim(page: &poppler::Page, size: (f64, f64)) -> Result<Part, String> {
    let scale = SAMPLE / size.0.max(size.1);
    let pixels = |length: f64| (length * scale).ceil().max(1.0) as i32;
    let (width, height) = (pixels(size.0), pixels(size.1));
    let mut surface = paint(page, (width, height), scale, (0, 0))?;
    let data = surface.data().map_err(|e| e.to_string())?;
    let gray: Vec<u8> = data
        .as_chunks::<4>()
        .0
        .iter()
        .map(|[blue, green, red, _]| {
            ((u16::from(*blue) + 2 * u16::from(*green) + u16::from(*red)) / 4) as u8
        })
        .collect();
    let content = margins::content(&gray, width as usize);
    Ok(content.map_or(Part::whole(size), |content| {
        margins::trim(size, Part::from_pixels(content, scale))
    }))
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

    fn key(song: usize, page: usize) -> PageKey {
        PageKey {
            position: Position { song, page },
            viewport: Viewport {
                width: 100,
                height: 100,
            },
            crop: None,
            written: None,
            dark: false,
        }
    }

    fn start(songs: Vec<PathBuf>) -> (Renderer, Receiver<Event>) {
        let (tx, rx) = mpsc::channel();
        let songs = songs.into_iter().map(|song| (song, vec![0, 1])).collect();
        let renderer = Renderer::new(songs, move |event| {
            let _ = tx.send(event);
        });
        (renderer, rx)
    }

    #[test]
    fn white_margins_are_trimmed() {
        // Ein graues Feld mit 40 Punkt Rand auf 200 × 400 Punkt.
        let path =
            std::env::temp_dir().join(format!("liveband-test-{}-margins.pdf", std::process::id()));
        let surface = cairo::PdfSurface::new(200.0, 400.0, &path).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        cr.set_source_rgb(0.4, 0.4, 0.4);
        cr.rectangle(40.0, 40.0, 120.0, 320.0);
        cr.fill().unwrap();
        surface.finish();

        let (renderer, events) = start(vec![path.clone()]);
        let wide = PageKey {
            viewport: Viewport {
                width: 400,
                height: 1000,
            },
            ..key(0, 0)
        };
        // Zusätzlich eine Anmerkung im linken Rand, 4 Maskenpixel sind ein Punkt.
        let written = PageKey {
            written: Some(Area {
                left: 0,
                top: 800,
                right: 40,
                bottom: 840,
            }),
            ..wide
        };
        renderer.request(vec![wide, written]);
        let mut scales = Vec::new();
        for key in [wide, written] {
            let Ok(Event::Rendered { image, .. }) = events.recv_timeout(TIMEOUT) else {
                panic!("Seite fehlt");
            };
            // Die Kanten des Felds liegen dort, wo Maßstab und Lage es sagen.
            let gray = |x: f64| {
                let x = (x * image.scale) as usize - image.origin.0;
                image.data[500 * image.stride + x * 4]
            };
            assert_eq!([gray(38.0), gray(42.0)], [255, 102]);
            assert_eq!([gray(158.0), gray(162.0)], [102, 255]);
            assert_eq!(image.origin.0 == 0, key.written.is_some());
            scales.push(image.scale);
        }
        let whole = 2.0;
        assert!(scales[0] > 1.15 * whole, "{scales:?}");
        assert!((whole..scales[0]).contains(&scales[1]), "{scales:?}");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn renders_across_songs_in_order() {
        let songs: Vec<_> = (0..3)
            .map(|song| sample_pdf(&format!("order{song}"), 3))
            .collect();
        let (renderer, events) = start(songs.clone());

        // Mehr Songs, als gleichzeitig offen bleiben, und wieder zurück.
        let order = [(0, 2), (1, 0), (2, 1), (0, 1)];
        renderer.request(order.iter().map(|(song, page)| key(*song, *page)).collect());
        for (song, page) in order {
            let Ok(Event::Rendered {
                key: done, image, ..
            }) = events.recv_timeout(TIMEOUT)
            else {
                panic!("Song {song}, Seite {page} fehlt");
            };
            assert_eq!(done, key(song, page));
            assert_eq!((image.width, image.height), (50, 100));
            let center = 50 * image.stride + 25 * 4;
            assert_eq!(usize::from(image.data[center]), page * 51);
        }
        for song in songs {
            std::fs::remove_file(song).unwrap();
        }
    }

    #[test]
    fn crop_shows_the_right_part() {
        // Links weiß, rechts schwarz, Grenze in der Mitte der 200 Punkt.
        let path =
            std::env::temp_dir().join(format!("liveband-test-{}-crop.pdf", std::process::id()));
        let surface = cairo::PdfSurface::new(200.0, 400.0, &path).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        cr.rectangle(100.0, 0.0, 100.0, 400.0);
        cr.fill().unwrap();
        surface.finish();

        // Vierfach vergrößert ist die Seite 200×400 Pixel groß.
        let (renderer, events) = start(vec![path.clone()]);
        let crop = |left, top| PageKey {
            crop: Some(Crop {
                zoom: 4 * Crop::UNIT,
                left,
                top,
                width: 100,
                height: 100,
            }),
            ..key(0, 0)
        };
        let dark = PageKey {
            dark: true,
            ..crop(40, 0)
        };
        renderer.request(vec![crop(40, 0), dark, crop(150, 330), crop(200, 0)]);
        for (left, right) in [([255; 4], [0, 0, 0, 255]), ([0, 0, 0, 255], [255; 4])] {
            let Ok(Event::Rendered { image, .. }) = events.recv_timeout(TIMEOUT) else {
                panic!("Ausschnitt fehlt");
            };
            assert_eq!((image.width, image.height), (100, 100));
            assert_eq!((image.origin, image.scale), ((40, 0), 1.0));
            assert_eq!(image.data[59 * 4..61 * 4], [left, right].concat());
        }
        // Am Rand endet der Ausschnitt mit der Seite, dahinter gibt es keinen.
        let Ok(Event::Rendered { image, .. }) = events.recv_timeout(TIMEOUT) else {
            panic!("Ausschnitt am Rand fehlt");
        };
        assert_eq!((image.width, image.height), (50, 70));
        assert!(matches!(
            events.recv_timeout(TIMEOUT),
            Ok(Event::RenderFailed { .. })
        ));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn broken_song_does_not_stop_the_next() {
        let path = sample_pdf("broken", 1);
        let (renderer, events) = start(vec!["/gibt/es/nicht.pdf".into(), path.clone()]);
        renderer.request(vec![key(0, 0), key(1, 7), key(1, 0)]);
        for _ in 0..2 {
            assert!(matches!(
                events.recv_timeout(TIMEOUT),
                Ok(Event::RenderFailed { .. })
            ));
        }
        assert!(matches!(
            events.recv_timeout(TIMEOUT),
            Ok(Event::Rendered { .. })
        ));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn wide_pages_are_known_from_the_start() {
        let path =
            std::env::temp_dir().join(format!("liveband-test-{}-wide.pdf", std::process::id()));
        let surface = cairo::PdfSurface::new(200.0, 400.0, &path).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        cr.show_page().unwrap();
        surface.set_size(400.0, 200.0).unwrap();
        cr.show_page().unwrap();
        drop(cr);
        surface.finish();

        // Einmal wird die breite Seite gespielt, einmal nicht.
        let (tx, events) = mpsc::channel();
        let songs = vec![(path.clone(), vec![0, 1]), (path.clone(), vec![0])];
        let renderer = Renderer::new(songs, move |event| {
            let _ = tx.send(event);
        });
        renderer.request(vec![key(0, 0), key(1, 0)]);
        for wide in [true, false] {
            let Ok(Event::Rendered { image, .. }) = events.recv_timeout(TIMEOUT) else {
                panic!("Seite fehlt");
            };
            assert_eq!(image.wide, wide);
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn counts_pages() {
        let path = sample_pdf("count", 4);
        assert_eq!(page_count(&path), Ok(4));
        std::fs::remove_file(path).unwrap();
        assert!(page_count(Path::new("/gibt/es/nicht.pdf")).is_err());
    }

    #[test]
    fn newest_order_wins() {
        let (tx, rx) = mpsc::channel();
        tx.send(vec![key(0, 1)]).unwrap();
        tx.send(vec![key(0, 5)]).unwrap();
        let mut order = vec![key(0, 0)];
        assert!(take_latest(&rx, &mut order));
        assert_eq!(order, vec![key(0, 5)]);
        drop(tx);
        assert!(!take_latest(&rx, &mut order));
    }
}

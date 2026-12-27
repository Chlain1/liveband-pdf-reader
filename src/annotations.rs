//! Anmerkungen einer Seite: je Farbe eine Alpha-Maske in Kacheln.
//!
//! Striche werden sofort in die Kacheln gezeichnet und nicht aufgehoben. Der
//! Speicherbedarf hängt deshalb von der bemalten Fläche ab, nicht von der Zahl
//! der Striche. Bewusst ohne GTK, damit alles testbar bleibt.

use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::ops::Range;

use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};

use crate::dark;

/// Kantenlänge einer Kachel.
const TILE: usize = 256;
/// Auflösung der Masken: So lang ist die längste Kante jeder Seite.
const LONGEST_EDGE: f64 = 1600.0;
const UNDO_STEPS: usize = 10;

/// Eine Farbe mit eigener Maske. Die Reihenfolge ist die Zeichenreihenfolge,
/// die Zahlen stehen so in der Datenbank.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    Marker = 0,
    Red = 1,
    Blue = 2,
    Green = 3,
    Black = 4,
}

impl Layer {
    pub const ALL: [Self; 5] = [
        Self::Marker,
        Self::Red,
        Self::Blue,
        Self::Green,
        Self::Black,
    ];

    pub fn from_number(number: i64) -> Option<Self> {
        Self::ALL.into_iter().find(|layer| *layer as i64 == number)
    }

    /// Rot, Grün, Blau.
    pub fn color(self) -> [u8; 3] {
        match self {
            Self::Marker => [255, 225, 40],
            Self::Red => [214, 26, 38],
            Self::Blue => [22, 88, 214],
            Self::Green => [20, 134, 62],
            Self::Black => [0, 0, 0],
        }
    }

    /// Dieselbe Farbe auf dunklen Noten.
    pub fn color_on_dark(self) -> [u8; 3] {
        match self {
            // Gedämpft, damit helle Noten darauf lesbar bleiben.
            Self::Marker => [90, 75, 0],
            _ => dark::swap(self.color()),
        }
    }
}

/// Stärke der Farbstifte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Width {
    Fine,
    Medium,
    Bold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Pen(Layer, Width),
    Marker,
    Eraser,
}

impl Tool {
    /// Halbe Strichbreite in Maskenpixeln, auf A4 sind 5,4 davon ein Millimeter.
    fn radius(self, pressure: f64) -> f32 {
        let pressure = pressure.clamp(0.0, 1.0) as f32;
        match self {
            Self::Pen(_, Width::Fine) => 0.9 + 0.9 * pressure,
            Self::Pen(_, Width::Medium) => 0.9 + 2.2 * pressure,
            Self::Pen(_, Width::Bold) => 1.8 + 4.2 * pressure,
            Self::Marker => 13.0,
            Self::Eraser => 16.0,
        }
    }

    /// `None`: Das Werkzeug wirkt auf alle Ebenen.
    fn layer(self) -> Option<Layer> {
        match self {
            Self::Pen(layer, _) => Some(layer),
            Self::Marker => Some(Layer::Marker),
            Self::Eraser => None,
        }
    }
}

/// Eine Kachel innerhalb der Seite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    pub layer: Layer,
    pub x: usize,
    pub y: usize,
}

/// Neuer Inhalt einer Kachel, komprimiert. `None`: Die Kachel ist leer.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub key: Key,
    pub mask: Option<Vec<u8>>,
}

/// Rechteck in Pixeln, rechte und untere Kante gehören nicht dazu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub left: usize,
    pub top: usize,
    pub right: usize,
    pub bottom: usize,
}

impl Area {
    fn tile(x: usize, y: usize) -> Self {
        Self {
            left: x * TILE,
            top: y * TILE,
            right: (x + 1) * TILE,
            bottom: (y + 1) * TILE,
        }
    }

    fn intersection(self, other: Self) -> Option<Self> {
        let both = Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        (both.left < both.right && both.top < both.bottom).then_some(both)
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }
}

fn join(a: Option<Area>, b: Option<Area>) -> Option<Area> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.union(b)),
        (a, b) => a.or(b),
    }
}

/// Punkt eines Strichs in Maskenpixeln.
#[derive(Debug, Clone, Copy)]
struct Dot {
    x: f32,
    y: f32,
    radius: f32,
}

impl Dot {
    fn mix(self, other: Self, t: f32) -> Self {
        let mix = |a: f32, b: f32| a + (b - a) * t;
        Self {
            x: mix(self.x, other.x),
            y: mix(self.y, other.y),
            radius: mix(self.radius, other.radius),
        }
    }

    fn distance(self, other: Self) -> f32 {
        ((self.x - other.x).powi(2) + (self.y - other.y).powi(2)).sqrt()
    }
}

/// Der laufende Strich. Er lebt nur, bis der Stift abhebt.
struct Stroke {
    tool: Tool,
    /// Letzter gemeldeter Punkt.
    last: Dot,
    /// Bis hierhin ist gezeichnet.
    drawn: Dot,
    /// Kacheln, die der Strich verändert hat, im Zustand davor.
    before: BTreeMap<Key, Option<Vec<u8>>>,
}

/// Alle Anmerkungen einer Seite.
pub struct Sheet {
    area: Area,
    /// Nur bemalte Kacheln, je Pixel ein Byte Deckung.
    tiles: BTreeMap<Key, Box<[u8]>>,
    stroke: Option<Stroke>,
    /// Die letzten Schritte: veränderte Kacheln im Zustand davor.
    undo: VecDeque<Vec<Change>>,
}

/// Gerenderte Seite oder ein Ausschnitt davon, auf den Anmerkungen kommen.
pub struct Pixels<'a> {
    /// Im Format BGRA.
    pub data: &'a [u8],
    pub stride: usize,
    /// Linke obere Ecke auf der ganzen Seite, in denselben Pixeln.
    pub origin: (usize, usize),
    /// Maskenpixel je Pixel.
    pub step: f64,
    pub dark: bool,
}

/// Maskenpixel je Punkt für eine Seite dieser Größe.
pub fn resolution((width, height): (f64, f64)) -> f64 {
    LONGEST_EDGE / width.max(height)
}

/// Rechteck um alle gespeicherten Anmerkungen einer Seite, in Maskenpixeln.
pub fn written(stored: &[(Key, Vec<u8>)]) -> Result<Option<Area>, String> {
    let mut written = None;
    for (key, mask) in stored {
        let place = Area::tile(key.x, key.y);
        let tile = unpack(mask)?;
        for (y, row) in tile.as_chunks::<TILE>().0.iter().enumerate() {
            let is_ink = |alpha: &u8| *alpha > 127;
            if let Some(first) = row.iter().position(is_ink)
                && let Some(last) = row.iter().rposition(is_ink)
            {
                let line = Area {
                    left: place.left + first,
                    top: place.top + y,
                    right: place.left + last + 1,
                    bottom: place.top + y + 1,
                };
                written = join(written, Some(line));
            }
        }
    }
    Ok(written)
}

impl Sheet {
    /// `size` ist die Seitengröße, `stored` sind die gespeicherten Kacheln.
    pub fn new(size: (f64, f64), stored: Vec<(Key, Vec<u8>)>) -> Result<Self, String> {
        let pixels = |length: f64| (length * resolution(size)).ceil().max(1.0) as usize;
        let mut tiles = BTreeMap::new();
        for (key, mask) in stored {
            tiles.insert(key, unpack(&mask)?);
        }
        Ok(Self {
            area: Area {
                left: 0,
                top: 0,
                right: pixels(size.0),
                bottom: pixels(size.1),
            },
            tiles,
            stroke: None,
            undo: VecDeque::new(),
        })
    }

    /// Beginnt einen Strich. Alle Positionen sind Maskenpixel, das Ergebnis ist
    /// der veränderte Bereich.
    pub fn pen_down(&mut self, tool: Tool, x: f64, y: f64, pressure: f64) -> Option<Area> {
        let dot = Dot {
            x: x as f32,
            y: y as f32,
            radius: tool.radius(pressure),
        };
        let mut stroke = Stroke {
            tool,
            last: dot,
            drawn: dot,
            before: BTreeMap::new(),
        };
        let changed = self.line(&mut stroke, dot);
        self.stroke = Some(stroke);
        changed
    }

    /// Führt den Strich weiter. Ohne `pen_down` davor passiert nichts.
    pub fn pen_move(&mut self, x: f64, y: f64, pressure: f64) -> Option<Area> {
        let mut stroke = self.stroke.take()?;
        let dot = Dot {
            x: x as f32,
            y: y as f32,
            radius: stroke.tool.radius(pressure),
        };
        // Bogen von Mitte zu Mitte, damit schnelle Striche nicht eckig werden.
        let (start, control) = (stroke.drawn, stroke.last);
        let end = control.mix(dot, 0.5);
        let length = start.distance(control) + control.distance(end);
        let steps = (length / 4.0).ceil().clamp(1.0, 32.0);
        let mut changed = None;
        for step in 1..=steps as usize {
            let t = step as f32 / steps;
            let next = start.mix(control, t).mix(control.mix(end, t), t);
            changed = join(changed, self.line(&mut stroke, next));
        }
        stroke.last = dot;
        self.stroke = Some(stroke);
        changed
    }

    /// Beendet den Strich und liefert, was zu speichern ist.
    pub fn pen_up(&mut self) -> (Option<Area>, Vec<Change>) {
        let Some(mut stroke) = self.stroke.take() else {
            return (None, Vec::new());
        };
        let last = stroke.last;
        let area = self.line(&mut stroke, last);
        let mut changes = Vec::new();
        let mut step = Vec::new();
        for (key, before) in stroke.before {
            if self.tiles[&key].iter().all(|pixel| *pixel == 0) {
                self.tiles.remove(&key);
            }
            let mask = self.tiles.get(&key).map(|tile| pack(tile));
            if mask != before {
                changes.push(Change { key, mask });
                step.push(Change { key, mask: before });
            }
        }
        if !step.is_empty() {
            if self.undo.len() == UNDO_STEPS {
                self.undo.pop_front();
            }
            self.undo.push_back(step);
        }
        (area, changes)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// Nimmt den letzten Strich zurück. Ergebnis wie bei `pen_up`.
    pub fn undo(&mut self) -> Result<(Option<Area>, Vec<Change>), String> {
        let changes = self.undo.pop_back().unwrap_or_default();
        let mut area = None;
        for Change { key, mask } in &changes {
            match mask {
                Some(mask) => self.tiles.insert(*key, unpack(mask)?),
                None => self.tiles.remove(key),
            };
            area = join(area, Some(Area::tile(key.x, key.y)));
        }
        Ok((area, changes))
    }

    /// Zeichnet oder radiert vom Strichende bis `to`.
    fn line(&mut self, stroke: &mut Stroke, to: Dot) -> Option<Area> {
        let from = std::mem::replace(&mut stroke.drawn, to);
        // Ein Pixel Rand für die weiche Kante. Negatives wird beim Wandeln 0.
        let reach = from.radius.max(to.radius) + 1.0;
        let bounds = self.area.intersection(Area {
            left: (from.x.min(to.x) - reach) as usize,
            top: (from.y.min(to.y) - reach) as usize,
            right: (from.x.max(to.x) + reach).ceil() as usize,
            bottom: (from.y.max(to.y) + reach).ceil() as usize,
        })?;

        let layer = stroke.tool.layer();
        let layers = Layer::ALL
            .into_iter()
            .filter(|each| layer.is_none_or(|layer| layer == *each));
        let mut changed = None;
        for y in bounds.top / TILE..=(bounds.bottom - 1) / TILE {
            for x in bounds.left / TILE..=(bounds.right - 1) / TILE {
                let Some(part) = bounds.intersection(Area::tile(x, y)) else {
                    continue;
                };
                for layer in layers.clone() {
                    if self.line_in_tile(stroke, Key { layer, x, y }, part, from, to) {
                        changed = join(changed, Some(part));
                    }
                }
            }
        }
        changed
    }

    /// `true`, wenn sich in der Kachel etwas geändert hat.
    fn line_in_tile(
        &mut self,
        stroke: &mut Stroke,
        key: Key,
        part: Area,
        from: Dot,
        to: Dot,
    ) -> bool {
        let erase = stroke.tool.layer().is_none();
        let existing = self.tiles.remove(&key);
        let existed = existing.is_some();
        if erase && !existed {
            return false;
        }
        let mut tile = existing.unwrap_or_else(|| vec![0; TILE * TILE].into());
        let mut changed = false;
        for y in part.top..part.bottom {
            let row = (y - key.y * TILE) * TILE;
            for x in part.left..part.right {
                let covered = coverage(from, to, x as f32 + 0.5, y as f32 + 0.5);
                let index = row + x - key.x * TILE;
                let old = tile[index];
                // Das Maximum lässt sich kreuzende Striche verschmelzen.
                let new = if erase {
                    old.min(255 - covered)
                } else {
                    old.max(covered)
                };
                if new != old {
                    if !changed {
                        changed = true;
                        stroke
                            .before
                            .entry(key)
                            .or_insert_with(|| existed.then(|| pack(&tile)));
                    }
                    tile[index] = new;
                }
            }
        }
        if existed || changed {
            self.tiles.insert(key, tile);
        }
        changed
    }

    /// Legt die Anmerkungen über einen Ausschnitt der gerenderten Seite.
    ///
    /// `None`, wenn dort nichts steht.
    pub fn compose(&self, page: &Pixels, cut: Area) -> Option<Vec<u8>> {
        let (x, y) = page.origin;
        let columns = Samples::new(x + cut.left..x + cut.right, page.step, self.area.right);
        let rows = Samples::new(y + cut.top..y + cut.bottom, page.step, self.area.bottom);
        let source = Area {
            left: columns.start,
            top: rows.start,
            right: columns.end,
            bottom: rows.end,
        };

        // Macht aus der Rampe von zwei Maskenpixeln eine von einem Seitenpixel,
        // sonst wären vergrößerte Striche unscharf. In 1/256.
        let sharpness = ((2.0 / page.step).max(1.0) * 256.0) as i32;

        let row_length = (cut.right - cut.left) * 4;
        let mut result: Option<Vec<u8>> = None;
        for layer in Layer::ALL {
            let Some(mask) = self.patch(layer, source) else {
                continue;
            };
            let color = if page.dark {
                layer.color_on_dark()
            } else {
                layer.color()
            };
            let [red, green, blue] = color.map(u32::from);
            // Der Marker färbt den Grund, die Noten behalten ihre Farbe. Auf
            // dunklen Seiten geschieht dasselbe mit umgekehrten Werten.
            let flip = if page.dark { 255 } else { 0 };
            let width = source.right - source.left;
            for (index, &(top, bottom, fy)) in rows.at.iter().enumerate() {
                let upper = &mask[top * width..][..width];
                let lower = &mask[bottom * width..][..width];
                // Das meiste ist leer.
                if upper.iter().chain(lower).all(|alpha| *alpha == 0) {
                    continue;
                }
                let pixels = result.get_or_insert_with(|| {
                    let mut pixels = Vec::with_capacity(row_length * rows.at.len());
                    for y in cut.top..cut.bottom {
                        let start = y * page.stride + cut.left * 4;
                        pixels.extend_from_slice(&page.data[start..start + row_length]);
                    }
                    pixels
                });
                let line = &mut pixels[index * row_length..][..row_length];
                let (line, _) = line.as_chunks_mut::<4>();
                for (pixel, &(left, right, fx)) in line.iter_mut().zip(&columns.at) {
                    let mix = |a: u8, b: u8, f: u32| u32::from(a) * (256 - f) + u32::from(b) * f;
                    let mixed = (mix(upper[left], upper[right], fx) * (256 - fy)
                        + mix(lower[left], lower[right], fx) * fy)
                        >> 8;
                    let half = 255 * 128;
                    let sharp = (((mixed as i32 - half) * sharpness) >> 8) + half;
                    let alpha = (sharp >> 8).clamp(0, 255) as u32;
                    if alpha == 0 {
                        continue;
                    }
                    for (channel, color) in pixel.iter_mut().zip([blue, green, red]) {
                        let old = u32::from(*channel);
                        let new = if layer == Layer::Marker {
                            let tint = 255 - (color ^ flip);
                            ((old ^ flip) * (255 * 255 - alpha * tint) / (255 * 255)) ^ flip
                        } else {
                            (old * (255 - alpha) + color * alpha + 127) / 255
                        };
                        *channel = new as u8;
                    }
                }
            }
        }
        result
    }

    /// Zusammenhängender Ausschnitt einer Maske. `None`, wenn dort nichts steht.
    fn patch(&self, layer: Layer, area: Area) -> Option<Vec<u8>> {
        let width = area.right - area.left;
        let mut patch: Option<Vec<u8>> = None;
        for (key, tile) in self.tiles.iter().filter(|(key, _)| key.layer == layer) {
            let whole = Area::tile(key.x, key.y);
            let Some(part) = whole.intersection(area) else {
                continue;
            };
            let patch = patch.get_or_insert_with(|| vec![0; width * (area.bottom - area.top)]);
            let length = part.right - part.left;
            for y in part.top..part.bottom {
                let to = (y - area.top) * width + part.left - area.left;
                let from = (y - whole.top) * TILE + part.left - whole.left;
                patch[to..to + length].copy_from_slice(&tile[from..from + length]);
            }
        }
        patch
    }
}

/// Welche Maskenpixel zu einer Reihe von Seitenpixeln gehören.
struct Samples {
    /// Benötigter Bereich der Maske.
    start: usize,
    end: usize,
    /// Je Seitenpixel die zwei Nachbarn ab `start` und das Gewicht des zweiten.
    at: Vec<(usize, usize, u32)>,
}

impl Samples {
    fn new(pixels: Range<usize>, step: f64, size: usize) -> Self {
        let at = |pixel: usize| {
            let position = ((pixel as f64 + 0.5) * step - 0.5).clamp(0.0, (size - 1) as f64);
            let low = position as usize;
            let weight = ((position - low as f64) * 256.0) as u32;
            (low, (low + 1).min(size - 1), weight)
        };
        let start = at(pixels.start).0;
        Self {
            start,
            end: at(pixels.end - 1).1 + 1,
            at: pixels
                .map(at)
                .map(|(low, high, weight)| (low - start, high - start, weight))
                .collect(),
        }
    }
}

/// Deckung eines Pixels durch eine Linie mit runden Enden, 0 bis 255.
///
/// Der Strich endet bei der halben Deckung. Die Rampe ist zwei Pixel breit statt
/// einem, damit `compose` daraus in jeder Größe eine glatte Kante machen kann.
fn coverage(from: Dot, to: Dot, x: f32, y: f32) -> u8 {
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    let length = dx * dx + dy * dy;
    let along = if length > 0.0 {
        (((x - from.x) * dx + (y - from.y) * dy) / length).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let nearest = from.mix(to, along);
    let distance = ((x - nearest.x).powi(2) + (y - nearest.y).powi(2)).sqrt();
    (((nearest.radius - distance) / 2.0 + 0.5).clamp(0.0, 1.0) * 255.0) as u8
}

fn pack(tile: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder
        .write_all(tile)
        .and_then(|()| encoder.finish())
        .expect("Schreiben in den Arbeitsspeicher schlägt nicht fehl")
}

fn unpack(mask: &[u8]) -> Result<Box<[u8]>, String> {
    let mut tile = Vec::with_capacity(TILE * TILE);
    // Ein Byte mehr zulassen, damit zu große Kacheln auffallen.
    let read = ZlibDecoder::new(mask)
        .take((TILE * TILE + 1) as u64)
        .read_to_end(&mut tile);
    if read.is_ok() && tile.len() == TILE * TILE {
        Ok(tile.into())
    } else {
        Err("Gespeicherte Anmerkung ist beschädigt".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A4: (f64, f64) = (595.0, 842.0);
    const RED: Tool = Tool::Pen(Layer::Red, Width::Medium);

    fn sheet() -> Sheet {
        Sheet::new(A4, Vec::new()).unwrap()
    }

    fn draw(sheet: &mut Sheet, tool: Tool, points: &[(f64, f64)]) -> Vec<Change> {
        sheet.pen_down(tool, points[0].0, points[0].1, 0.5);
        for (x, y) in &points[1..] {
            sheet.pen_move(*x, *y, 0.5);
        }
        sheet.pen_up().1
    }

    fn pixel(sheet: &Sheet, layer: Layer, x: usize, y: usize) -> u8 {
        let key = Key {
            layer,
            x: x / TILE,
            y: y / TILE,
        };
        let tile = sheet.tiles.get(&key);
        tile.map_or(0, |tile| tile[y % TILE * TILE + x % TILE])
    }

    /// Was nach dem Speichern der Änderungen in der Datenbank stünde.
    fn store(stored: &mut BTreeMap<Key, Vec<u8>>, changes: Vec<Change>) {
        for Change { key, mask } in changes {
            match mask {
                Some(mask) => stored.insert(key, mask),
                None => stored.remove(&key),
            };
        }
    }

    #[test]
    fn longest_edge_has_fixed_resolution() {
        let portrait = sheet().area;
        assert_eq!((portrait.right, portrait.bottom), (1131, 1600));
        let landscape = Sheet::new((842.0, 595.0), Vec::new()).unwrap().area;
        assert_eq!((landscape.right, landscape.bottom), (1600, 1131));
    }

    #[test]
    fn only_painted_tiles_exist() {
        let mut sheet = sheet();
        let changes = draw(&mut sheet, RED, &[(100.0, 100.0), (120.0, 110.0)]);
        assert_eq!(changes.len(), 1);
        assert_eq!(sheet.tiles.len(), 1);
        assert_eq!(pixel(&sheet, Layer::Red, 100, 100), 255);
        assert_eq!(pixel(&sheet, Layer::Red, 100, 140), 0);

        // Über eine Kachelgrenze, ohne Lücke.
        draw(&mut sheet, RED, &[(240.0, 50.0), (270.0, 50.0)]);
        assert_eq!(sheet.tiles.len(), 2);
        assert!((240..270).all(|x| pixel(&sheet, Layer::Red, x, 50) == 255));
    }

    #[test]
    fn many_strokes_on_one_spot_cost_nothing() {
        let mut sheet = sheet();
        let line = [(20.0, 20.0), (120.0, 90.0), (200.0, 40.0)];
        let first = draw(&mut sheet, RED, &line);
        let size = first[0].mask.as_ref().unwrap().len();
        for _ in 0..500 {
            // Nichts Neues: kein Schreiben, kein Schritt zum Rückgängigmachen.
            assert!(draw(&mut sheet, RED, &line).is_empty());
        }
        assert_eq!(sheet.tiles.len(), 1);
        assert_eq!(sheet.undo.len(), 1);
        assert_eq!(pack(sheet.tiles.values().next().unwrap()).len(), size);
        assert!(size < 2000, "{size} Byte");
    }

    #[test]
    fn eraser_removes_all_colors_and_empty_tiles() {
        let mut sheet = sheet();
        let line = [(50.0, 50.0), (80.0, 50.0)];
        draw(&mut sheet, RED, &line);
        draw(&mut sheet, Tool::Marker, &line);
        draw(&mut sheet, RED, &[(200.0, 200.0)]);
        let changes = draw(&mut sheet, Tool::Eraser, &line);

        assert_eq!(changes.len(), 2);
        // Die Markierung ist weg, bei Rot bleibt der entfernte Punkt.
        assert_eq!(changes[0].key.layer, Layer::Marker);
        assert_eq!(changes[0].mask, None);
        assert!(changes[1].mask.is_some());
        assert_eq!(pixel(&sheet, Layer::Red, 60, 50), 0);
        assert_eq!(pixel(&sheet, Layer::Red, 200, 200), 255);
        assert_eq!(sheet.tiles.len(), 1);

        // Ins Leere radieren ändert nichts.
        assert!(draw(&mut sheet, Tool::Eraser, &[(900.0, 900.0)]).is_empty());
    }

    #[test]
    fn undo_goes_back_ten_steps() {
        let mut sheet = sheet();
        let mut stored = BTreeMap::new();
        for step in 0..12 {
            let changes = draw(&mut sheet, RED, &[(20.0 + 40.0 * f64::from(step), 30.0)]);
            store(&mut stored, changes);
        }
        for _ in 0..10 {
            assert!(sheet.can_undo());
            let (area, changes) = sheet.undo().unwrap();
            assert!(area.is_some());
            store(&mut stored, changes);
        }
        assert!(!sheet.can_undo());
        assert_eq!(sheet.undo().unwrap(), (None, Vec::new()));

        let reloaded = Sheet::new(A4, stored.into_iter().collect()).unwrap();
        for sheet in [&sheet, &reloaded] {
            assert_eq!(pixel(sheet, Layer::Red, 60, 30), 255);
            assert_eq!(pixel(sheet, Layer::Red, 100, 30), 0);
        }
        assert_eq!(sheet.tiles, reloaded.tiles);
    }

    #[test]
    fn undo_brings_back_what_was_erased() {
        let mut sheet = sheet();
        draw(&mut sheet, RED, &[(50.0, 50.0), (300.0, 300.0)]);
        let before = sheet.tiles.clone();
        draw(&mut sheet, Tool::Eraser, &[(50.0, 50.0), (300.0, 300.0)]);
        assert!(sheet.tiles.is_empty());
        sheet.undo().unwrap();
        assert_eq!(sheet.tiles, before);
    }

    #[test]
    fn strokes_outside_the_page_are_cut_off() {
        let mut sheet = sheet();
        assert!(draw(&mut sheet, RED, &[(-50.0, -50.0), (-20.0, 700.0)]).is_empty());
        assert!(draw(&mut sheet, RED, &[(5000.0, 5000.0)]).is_empty());
        draw(&mut sheet, RED, &[(1100.0, 1590.0), (1200.0, 1700.0)]);
        assert!(sheet.tiles.keys().all(|key| key.x == 4 && key.y == 6));
        // Bewegen ohne Aufsetzen zeichnet nicht.
        assert_eq!(sheet.pen_move(10.0, 10.0, 1.0), None);
        assert_eq!(sheet.pen_up(), (None, Vec::new()));
    }

    #[test]
    fn width_follows_pen_and_pressure() {
        let width = |width, pressure| {
            let mut sheet = sheet();
            sheet.pen_down(Tool::Pen(Layer::Black, width), 100.5, 100.5, pressure);
            sheet.pen_up();
            let covered = |x| f64::from(pixel(&sheet, Layer::Black, x, 100));
            (80..120).map(covered).sum::<f64>() / 255.0
        };
        for pen in [Width::Fine, Width::Medium, Width::Bold] {
            assert!(width(pen, 0.0) > 1.5);
            assert!(width(pen, 1.0) > width(pen, 0.0));
        }
        assert!(width(Width::Fine, 0.5) < width(Width::Medium, 0.5));
        assert!(width(Width::Medium, 0.5) < width(Width::Bold, 0.5));
    }

    #[test]
    fn strokes_are_sharp_at_every_size() {
        let mut sheet = Sheet::new((500.0, 500.0), Vec::new()).unwrap();
        let line = [(20.0, 30.3), (300.0, 30.3)];
        draw(&mut sheet, Tool::Pen(Layer::Black, Width::Medium), &line);
        // Ein Pixel breiter Streifen quer über den Strich.
        for zoom in [1.0, 1.13, 2.0, 4.5] {
            let height = (60.0 * zoom) as usize;
            let page = vec![255; height * 4];
            let pixels = Pixels {
                data: &page,
                stride: 4,
                origin: ((100.0 * zoom) as usize, 0),
                step: 1.0 / zoom,
                dark: false,
            };
            let all = Area {
                left: 0,
                top: 0,
                right: 1,
                bottom: height,
            };
            let strip = sheet.compose(&pixels, all).unwrap();
            let dark: Vec<_> = strip.iter().step_by(4).map(|gray| 255 - gray).collect();
            // Je Kante nur ein bis zwei Übergangspixel, und die Breite stimmt.
            let soft = dark.iter().filter(|dark| (8..248).contains(*dark)).count();
            assert!(soft <= 3, "Zoom {zoom}: {dark:?}");
            let width = dark.iter().map(|dark| f64::from(*dark)).sum::<f64>() / 255.0;
            assert!((width - 4.0 * zoom).abs() < 0.25, "Zoom {zoom}: {width}");
        }
    }

    #[test]
    fn finds_what_is_written() {
        assert_eq!(written(&[]), Ok(None));
        let mut sheet = sheet();
        // Über mehrere Kacheln und in zwei Farben.
        let mut changes = draw(&mut sheet, RED, &[(100.0, 300.0), (700.0, 300.0)]);
        changes.extend(draw(&mut sheet, Tool::Marker, &[(400.0, 900.0)]));
        let stored: Vec<_> = changes
            .into_iter()
            .filter_map(|change| Some((change.key, change.mask?)))
            .collect();
        let area = written(&stored).unwrap().unwrap();
        let near = |is: usize, should: usize| is.abs_diff(should) <= 1;
        assert!(near(area.left, 98) && near(area.right, 702), "{area:?}");
        assert!(near(area.top, 298) && near(area.bottom, 913), "{area:?}");
    }

    #[test]
    fn damaged_tiles_are_reported() {
        let key = Key {
            layer: Layer::Red,
            x: 0,
            y: 0,
        };
        for mask in [b"kaputt".to_vec(), pack(&[0; 100]), pack(&[0; 70_000])] {
            assert!(Sheet::new(A4, vec![(key, mask)]).is_err());
        }
    }

    /// Ganze quadratische Seite in dieser Breite.
    fn pixels(data: &[u8], width: usize) -> Pixels<'_> {
        Pixels {
            data,
            stride: width * 4,
            origin: (0, 0),
            step: 1600.0 / width as f64,
            dark: false,
        }
    }

    /// Weiße Seite in dieser Breite mit allen Anmerkungen, je Pixel BGRA.
    fn composed(sheet: &Sheet, width: usize) -> Vec<u8> {
        let page = vec![255; width * width * 4];
        let all = Area {
            left: 0,
            top: 0,
            right: width,
            bottom: width,
        };
        sheet.compose(&pixels(&page, width), all).unwrap()
    }

    #[test]
    fn stays_in_place_at_every_size() {
        let mut sheet = Sheet::new((500.0, 500.0), Vec::new()).unwrap();
        // Waagerecht über eine Kachelgrenze, Mitte bei einem Viertel der Höhe.
        draw(&mut sheet, RED, &[(400.0, 400.0), (1200.0, 400.0)]);
        for width in [800, 1131, 1280, 1600, 1920] {
            let pixels = composed(&sheet, width);
            let blue = |x: f64, y: f64| {
                let at = |v: f64| (v * width as f64) as usize;
                pixels[(at(y) * width + at(x)) * 4]
            };
            assert!((26..74).all(|x| blue(f64::from(x) / 100.0, 0.25) < 70));
            for (x, y) in [(0.24, 0.25), (0.76, 0.25), (0.5, 0.245), (0.5, 0.255)] {
                assert_eq!(blue(x, y), 255, "Breite {width}, {x}/{y}");
            }
        }
    }

    #[test]
    fn cuts_fit_together_without_seams() {
        let mut sheet = Sheet::new((500.0, 500.0), Vec::new()).unwrap();
        draw(&mut sheet, RED, &[(100.0, 130.0), (1500.0, 1400.0)]);
        draw(&mut sheet, Tool::Marker, &[(700.0, 700.0)]);
        let width = 1280;
        let (whole, page) = (composed(&sheet, width), vec![255; width * width * 4]);
        for (left, top) in [(0, 0), (512, 512), (1024, 1024), (512, 256)] {
            let cut = Area {
                left,
                top,
                right: left + 256,
                bottom: top + 256,
            };
            let part = sheet.compose(&pixels(&page, width), cut).unwrap();
            for (y, row) in part.as_chunks::<{ 256 * 4 }>().0.iter().enumerate() {
                assert_eq!(row, &whole[((top + y) * width + left) * 4..][..256 * 4]);
            }

            // Genauso, wenn nur dieser Teil der Seite gerendert ist.
            let piece = Pixels {
                origin: (left, top),
                step: 1.25,
                ..pixels(&page, 256)
            };
            let start = Area {
                left: 0,
                top: 0,
                right: 256,
                bottom: 256,
            };
            assert_eq!(sheet.compose(&piece, start).unwrap(), part);
        }
        let empty = Area {
            left: 1024,
            top: 0,
            right: 1280,
            bottom: 256,
        };
        assert_eq!(sheet.compose(&pixels(&page, width), empty), None);
    }

    #[test]
    fn marker_keeps_notes_black() {
        let mut sheet = Sheet::new((500.0, 500.0), Vec::new()).unwrap();
        draw(&mut sheet, Tool::Marker, &[(8.0, 8.0)]);
        let cut = Area {
            left: 7,
            top: 7,
            right: 8,
            bottom: 8,
        };
        let on = |gray: u8| sheet.compose(&pixels(&[gray; 1600 * 4 * 8], 1600), cut);
        assert_eq!(on(0).unwrap()[..3], [0, 0, 0]);
        assert_eq!(on(255).unwrap()[..3], [40, 225, 255]);

        // Umgekehrt auf dunklen Seiten: Die Noten bleiben weiß.
        let on_dark = |gray: u8| {
            let page = [gray; 1600 * 4 * 8];
            let page = Pixels {
                dark: true,
                ..pixels(&page, 1600)
            };
            sheet.compose(&page, cut).unwrap()
        };
        assert_eq!(on_dark(255)[..3], [255, 255, 255]);
        assert_eq!(on_dark(0)[..3], [0, 75, 90]);
    }

    #[test]
    fn every_color_shows_on_dark_pages() {
        for layer in Layer::ALL {
            let brightest = layer.color_on_dark().into_iter().max();
            assert!(brightest >= Some(90), "{layer:?}");
        }
        assert_eq!(Layer::Black.color_on_dark(), [255, 255, 255]);
    }
}

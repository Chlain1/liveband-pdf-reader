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
use crate::lasso::Loop;
use crate::stamps::Print;

/// Kantenlänge einer Kachel.
const TILE: usize = 256;
/// Auflösung der Masken: So lang ist die längste Kante jeder Seite.
const LONGEST_EDGE: f64 = 1600.0;
const UNDO_STEPS: usize = 10;
/// Was der Radierer blasser zurückließe, nimmt er ganz weg.
const FAINT: u8 = 64;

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

/// Stärke der Farbstifte und Größe der Stempel.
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
    /// Text oder ein fertiges Zeichen.
    Stamp(Layer, Width),
    /// Wählt aus, was schon auf der Seite steht.
    Lasso,
}

impl Width {
    /// Schriftgröße in Maskenpixeln, auf A4 sind das 4, 6 und 10 Millimeter.
    pub fn letters(self) -> f64 {
        match self {
            Self::Fine => 24.0,
            Self::Medium => 34.0,
            Self::Bold => 52.0,
        }
    }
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
            Self::Stamp(..) | Self::Lasso => 0.0,
        }
    }

    /// `None`: Das Werkzeug wirkt auf alle Ebenen.
    fn layer(self) -> Option<Layer> {
        match self {
            Self::Pen(layer, _) | Self::Stamp(layer, _) => Some(layer),
            Self::Marker => Some(Layer::Marker),
            Self::Eraser | Self::Lasso => None,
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

    pub fn intersection(self, other: Self) -> Option<Self> {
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

/// Kacheln, die ein Strich verändert hat, im Zustand davor und komprimiert.
type Before = BTreeMap<Key, Option<Vec<u8>>>;

/// Der laufende Strich, Stempel oder Umzug. Er lebt nur, bis der Stift abhebt.
struct Stroke {
    tool: Tool,
    /// Letzter gemeldeter Punkt.
    last: Dot,
    /// Bis hierhin ist gezeichnet.
    drawn: Dot,
    before: Before,
}

impl Stroke {
    fn new(tool: Tool, dot: Dot) -> Self {
        Self {
            tool,
            last: dot,
            drawn: dot,
            before: Before::new(),
        }
    }
}

/// Ausgewählte Tinte einer Farbe.
struct Part {
    layer: Layer,
    /// Wo sie gerade liegt.
    area: Area,
    /// Nur das Ausgewählte, ein Byte Deckung je Pixel von `area`.
    ink: Vec<u8>,
    /// Was beim Ablegen schon darunter lag. Beim nächsten Umzug bleibt es dort.
    under: Vec<u8>,
}

/// Was das Lasso auf einer Seite gefunden hat.
pub struct Selection {
    parts: Vec<Part>,
}

impl Selection {
    /// Rechteck um alles Ausgewählte.
    pub fn area(&self) -> Area {
        let areas = self.parts.iter().map(|part| part.area);
        areas
            .reduce(Area::union)
            .expect("Leeres wird nicht ausgewählt")
    }

    /// Das Ausgewählte zum Zeigen beim Verschieben, so groß wie `area`: Rot, Grün,
    /// Blau und Deckung, die Farben schon mit ihr malgenommen.
    pub fn picture(&self, dark: bool) -> Vec<u8> {
        let whole = self.area();
        let width = whole.right - whole.left;
        let mut picture = vec![0; width * (whole.bottom - whole.top) * 4];
        for part in &self.parts {
            let (color, share) = match part.layer {
                // Durch den Marker bleiben die Noten sichtbar.
                Layer::Marker => (part.layer.color(), 110),
                layer if dark => (layer.color_on_dark(), 255),
                layer => (layer.color(), 255),
            };
            let (left, top) = (part.area.left - whole.left, part.area.top - whole.top);
            let rows = part.ink.chunks_exact(part.area.right - part.area.left);
            for (y, row) in rows.enumerate() {
                let line = &mut picture[((top + y) * width + left) * 4..];
                let (line, _) = line.as_chunks_mut::<4>();
                for (pixel, ink) in line.iter_mut().zip(row) {
                    let alpha = (i32::from(*ink) * 2 - 128).clamp(0, 255) as u32 * share / 255;
                    for (channel, color) in
                        pixel.iter_mut().zip([color[0], color[1], color[2], 255])
                    {
                        let mixed = u32::from(*channel) * (255 - alpha) + u32::from(color) * alpha;
                        *channel = (mixed / 255) as u8;
                    }
                }
            }
        }
        picture
    }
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
        // Liegt sie ganz innerhalb des Gefundenen, ändert sie nichts mehr.
        if written.is_some_and(|area: Area| area.union(place) == area) {
            continue;
        }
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
        let mut stroke = Stroke::new(tool, dot);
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
        let area = match stroke.tool {
            Tool::Stamp(..) | Tool::Lasso => None,
            _ => self.line(&mut stroke, last),
        };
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
            self.undo.push_back(step);
        }
        (area, changes)
    }

    /// Stempelt mittig auf diese Stelle. Bis `pen_up` lässt sich der Stempel mit
    /// weiteren Aufrufen verschieben.
    pub fn stamp(&mut self, layer: Layer, print: &Print, x: f64, y: f64) -> Option<Area> {
        let (earlier, before) = self.restore();
        let dot = Dot {
            x: x as f32,
            y: y as f32,
            radius: 0.0,
        };
        let mut stroke = Stroke::new(Tool::Stamp(layer, Width::Medium), dot);
        // Beim Verschieben muss nichts noch einmal gepackt werden.
        stroke.before = before;
        // Links oben, kann auch außerhalb der Seite liegen.
        let corner = |center: f64, length: usize| (center - length as f64 / 2.0).round() as i64;
        let (left, top) = (corner(x, print.width), corner(y, print.height()));
        let inside = |start: i64, length: usize, page: usize| {
            let edge = |at: i64| at.clamp(0, page as i64) as usize;
            edge(start)..edge(start + length as i64)
        };
        let columns = inside(left, print.width, self.area.right);
        let rows = inside(top, print.height(), self.area.bottom);
        let area = Area {
            left: columns.start,
            top: rows.start,
            right: columns.end,
            bottom: rows.end,
        };
        self.alter(&mut stroke, layer, area, |pixel, x, y| {
            let (x, y) = (x as i64 - left, y as i64 - top);
            *pixel = (*pixel).max(print.mask[y as usize * print.width + x as usize]);
        });
        stroke.before.retain(|key, _| {
            key.layer == layer && Area::tile(key.x, key.y).intersection(area).is_some()
        });
        self.stroke = Some(stroke);
        let stamped = (area.left < area.right && area.top < area.bottom).then_some(area);
        join(earlier, stamped)
    }

    /// Wählt aus, was in der Schlinge liegt. `None`, wenn dort nichts ist.
    pub fn select(&self, line: &[(f64, f64)]) -> Option<Selection> {
        let lasso = Loop::new(line, self.area)?;
        let find = |pick: fn(&Loop, &[u8], usize) -> Vec<usize>| {
            let part = |layer| {
                let ink = self.patch(layer, self.area)?;
                self.part(layer, &ink, &pick(&lasso, &ink, self.area.right))
            };
            let parts: Vec<_> = Layer::ALL.into_iter().filter_map(part).collect();
            (!parts.is_empty()).then_some(Selection { parts })
        };
        // Hängt alles mit Größerem zusammen, dann eben nur das Stück in der Schlinge.
        find(Loop::whole).or_else(|| find(Loop::part))
    }

    /// Schneidet diese Stellen aus der Maske der ganzen Seite aus.
    fn part(&self, layer: Layer, ink: &[u8], picked: &[usize]) -> Option<Part> {
        let width = self.area.right;
        let places = picked.iter().map(|at| (at % width, at / width));
        let area = places
            .clone()
            .map(|(x, y)| Area {
                left: x,
                top: y,
                right: x + 1,
                bottom: y + 1,
            })
            .reduce(Area::union)?;
        let length = area.right - area.left;
        let mut cut = vec![0; length * (area.bottom - area.top)];
        for ((x, y), at) in places.zip(picked) {
            cut[(y - area.top) * length + x - area.left] = ink[*at];
        }
        Some(Part {
            layer,
            area,
            under: vec![0; cut.len()],
            ink: cut,
        })
    }

    /// Nimmt das Ausgewählte von der Seite. Danach kommt `place` oder `pen_up`.
    pub fn lift(&mut self, selection: &Selection) -> Option<Area> {
        let dot = Dot {
            x: 0.0,
            y: 0.0,
            radius: 0.0,
        };
        let mut stroke = Stroke::new(Tool::Lasso, dot);
        for part in &selection.parts {
            let (area, width) = (part.area, part.area.right - part.area.left);
            self.alter(&mut stroke, part.layer, area, |pixel, x, y| {
                let at = (y - area.top) * width + x - area.left;
                if part.ink[at] > 0 {
                    *pixel = part.under[at];
                }
            });
        }
        self.stroke = Some(stroke);
        Some(selection.area())
    }

    /// Wie weit sich das Ausgewählte verschieben lässt, ohne die Seite zu verlassen.
    pub fn reach(&self, selection: &Selection, (x, y): (f64, f64)) -> (i64, i64) {
        let area = selection.area();
        let along = |by: f64, start: usize, end: usize, page: usize| {
            (by.round() as i64).clamp(-(start as i64), page as i64 - end as i64)
        };
        (
            along(x, area.left, area.right, self.area.right),
            along(y, area.top, area.bottom, self.area.bottom),
        )
    }

    /// Legt das Angehobene um so viel verschoben wieder hin. `by` kommt aus `reach`.
    pub fn place(&mut self, selection: &mut Selection, by: (i64, i64)) -> Option<Area> {
        let mut stroke = self.stroke.take()?;
        for part in &mut selection.parts {
            let moved = |at: usize, by: i64| (at as i64 + by) as usize;
            let area = Area {
                left: moved(part.area.left, by.0),
                top: moved(part.area.top, by.1),
                right: moved(part.area.right, by.0),
                bottom: moved(part.area.bottom, by.1),
            };
            part.area = area;
            let width = area.right - area.left;
            let (ink, under) = (&part.ink, &mut part.under);
            self.alter(&mut stroke, part.layer, area, |pixel, x, y| {
                let at = (y - area.top) * width + x - area.left;
                under[at] = *pixel;
                *pixel = (*pixel).max(ink[at]);
            });
        }
        self.stroke = Some(stroke);
        Some(selection.area())
    }

    /// Ändert jedes Pixel einer Fläche, die ganz auf der Seite liegt.
    fn alter(
        &mut self,
        stroke: &mut Stroke,
        layer: Layer,
        area: Area,
        mut change: impl FnMut(&mut u8, usize, usize),
    ) {
        for y in area.top / TILE..area.bottom.div_ceil(TILE) {
            for x in area.left / TILE..area.right.div_ceil(TILE) {
                let whole = Area::tile(x, y);
                let Some(part) = area.intersection(whole) else {
                    continue;
                };
                let key = Key { layer, x, y };
                let tile = self.tiles.get(&key);
                stroke
                    .before
                    .entry(key)
                    .or_insert_with(|| tile.map(|tile| pack(tile)));
                let tile = self
                    .tiles
                    .entry(key)
                    .or_insert_with(|| vec![0; TILE * TILE].into());
                for y in part.top..part.bottom {
                    for x in part.left..part.right {
                        let pixel = &mut tile[(y - whole.top) * TILE + x - whole.left];
                        change(pixel, x, y);
                    }
                }
            }
        }
    }

    /// Verwirft, was seit dem Aufsetzen des Stifts entstanden ist.
    pub fn cancel(&mut self) -> Option<Area> {
        self.restore().0
    }

    /// Wie `cancel`, liefert aber auch die Kacheln im Zustand davor.
    fn restore(&mut self) -> (Option<Area>, Before) {
        let before = self.stroke.take().map_or(Before::new(), |old| old.before);
        let mut area = None;
        for (key, mask) in &before {
            match mask.as_ref().and_then(|mask| unpack(mask).ok()) {
                Some(tile) => self.tiles.insert(*key, tile),
                None => self.tiles.remove(key),
            };
            area = join(area, Some(Area::tile(key.x, key.y)));
        }
        (area, before)
    }

    /// Nimmt den letzten Strich zurück. Ergebnis wie bei `pen_up`.
    fn undo(&mut self) -> Result<(Option<Area>, Vec<Change>), String> {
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
        // Hier kann sich nichts mehr ändern.
        let settled = if erase { 0 } else { 255 };
        let mut changed = false;
        for y in part.top..part.bottom {
            let row = (y - key.y * TILE) * TILE;
            for x in part.left..part.right {
                let index = row + x - key.x * TILE;
                let old = tile[index];
                if old == settled {
                    continue;
                }
                let covered = coverage(from, to, x as f32 + 0.5, y as f32 + 0.5);
                // Das Maximum lässt sich kreuzende Striche verschmelzen.
                let new = if erase {
                    match old.min(255 - covered) {
                        // Zu blass, um noch sichtbar zu sein. Bliebe das stehen, würde
                        // die Kachel nie leer.
                        left if covered > 0 && left < FAINT => 0,
                        left => left,
                    }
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

        let sharpness = sharpness(page.step);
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
            let empty = vec![0; width];
            for (index, &(top, bottom, fy)) in rows.at.iter().enumerate() {
                let upper = &mask[top * width..][..width];
                let lower = &mask[bottom * width..][..width];
                // Das meiste ist leer. Ganze Zeilen zu vergleichen geht am schnellsten.
                if upper == empty && lower == empty {
                    continue;
                }
                let Some(ink) = inked(upper, lower) else {
                    continue;
                };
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
                let start = columns.at.partition_point(|at| at.1 < ink.start);
                let end = columns.at.partition_point(|at| at.0 < ink.end);
                for (pixel, column) in line[start..end].iter_mut().zip(&columns.at[start..end]) {
                    let alpha = u32::from(sharp(upper, lower, column, fy, sharpness));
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

    /// Eine Farbe zum Drucken. `None`, wenn in ihr nichts geschrieben ist.
    pub fn print(&self, layer: Layer) -> Option<PrintedLayer> {
        const FINENESS: usize = 3;
        let tiles = self.tiles.keys().filter(|key| key.layer == layer);
        let area = tiles
            .map(|key| Area::tile(key.x, key.y))
            .reduce(Area::union)?
            .intersection(self.area)?;
        let mask = self.patch(layer, area)?;
        let step = 1.0 / FINENESS as f64;
        let samples =
            |start: usize, end: usize| Samples::new(start * FINENESS..end * FINENESS, step, end).at;
        // Die Gewichte zählen ab dem Rand der Fläche.
        let columns = samples(0, area.right - area.left);
        let rows = samples(0, area.bottom - area.top);
        let sharpness = sharpness(step);
        let width = area.right - area.left;
        let mut fine = Vec::with_capacity(columns.len() * rows.len());
        for (top, bottom, fy) in rows {
            let upper = &mask[top * width..][..width];
            let lower = &mask[bottom * width..][..width];
            fine.extend(
                columns
                    .iter()
                    .map(|column| sharp(upper, lower, column, fy, sharpness)),
            );
        }
        Some(PrintedLayer {
            left: area.left * FINENESS,
            top: area.top * FINENESS,
            width: columns.len(),
            mask: fine,
            fineness: FINENESS,
        })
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

/// Eine Farbe einer Seite, feiner als ihre Maske und mit scharfen Kanten.
pub struct PrintedLayer {
    /// Linke obere Ecke auf der Seite, in den feineren Pixeln.
    pub left: usize,
    pub top: usize,
    pub width: usize,
    /// Deckung, ein Byte je Pixel.
    pub mask: Vec<u8>,
    /// So viele Pixel kommen auf ein Maskenpixel.
    pub fineness: usize,
}

/// Macht aus der Rampe von zwei Maskenpixeln eine von einem Seitenpixel, sonst
/// wären vergrößerte Striche unscharf. In 1/256.
fn sharpness(step: f64) -> i32 {
    ((2.0 / step).max(1.0) * 256.0) as i32
}

/// Von der ersten bis zur letzten Spalte mit Tinte in zwei Zeilen einer Maske.
fn inked(upper: &[u8], lower: &[u8]) -> Option<Range<usize>> {
    let is_ink = |(a, b): (&u8, &u8)| *a | *b != 0;
    let mut columns = upper.iter().zip(lower);
    let start = columns.clone().position(is_ink)?;
    let last = columns.rposition(is_ink)?;
    Some(start..last + 1)
}

/// Deckung zwischen vier Maskenpixeln, zwei aus der oberen und zwei aus der
/// unteren Zeile.
fn sharp(
    upper: &[u8],
    lower: &[u8],
    &(left, right, fx): &(usize, usize, u32),
    fy: u32,
    sharpness: i32,
) -> u8 {
    let mix = |a: u8, b: u8, f: u32| u32::from(a) * (256 - f) + u32::from(b) * f;
    let mixed = (mix(upper[left], upper[right], fx) * (256 - fy)
        + mix(lower[left], lower[right], fx) * fy)
        >> 8;
    let half = 255 * 128;
    let sharp = (((mixed as i32 - half) * sharpness) >> 8) + half;
    (sharp >> 8).clamp(0, 255) as u8
}

/// Was an einer Seite geändert wurde.
#[derive(Debug, PartialEq)]
pub struct Edit {
    pub page: usize,
    pub area: Option<Area>,
    /// Zu speichern.
    pub changes: Vec<Change>,
}

/// Anmerkungen aller sichtbaren Seiten eines Songs. Rückgängig machen lassen sich
/// die letzten Schritte, egal auf welcher Seite sie waren.
#[derive(Default)]
pub struct Sheets {
    sheets: BTreeMap<usize, Sheet>,
    /// Die Seite zu jedem Schritt.
    steps: VecDeque<usize>,
}

impl Sheets {
    pub fn get(&self, page: usize) -> Option<&Sheet> {
        self.sheets.get(&page)
    }

    pub fn get_mut(&mut self, page: usize) -> Option<&mut Sheet> {
        self.sheets.get_mut(&page)
    }

    pub fn insert(&mut self, page: usize, sheet: Sheet) {
        self.sheets.insert(page, sheet);
    }

    /// Gibt alle anderen Seiten frei.
    pub fn retain(&mut self, keep: impl Fn(usize) -> bool) {
        self.sheets.retain(|page, _| keep(*page));
        self.steps.retain(|page| keep(*page));
    }

    /// Beendet den laufenden Strich. `None`, wenn es keinen gibt.
    pub fn pen_up(&mut self) -> Option<Edit> {
        let (&page, sheet) = self
            .sheets
            .iter_mut()
            .find(|(_, sheet)| sheet.stroke.is_some())?;
        let (area, changes) = sheet.pen_up();
        if !changes.is_empty() {
            self.steps.push_back(page);
        }
        if self.steps.len() > UNDO_STEPS
            && let Some(oldest) = self.steps.pop_front()
            && let Some(sheet) = self.sheets.get_mut(&oldest)
        {
            sheet.undo.pop_front();
        }
        Some(Edit {
            page,
            area,
            changes,
        })
    }

    pub fn can_undo(&self) -> bool {
        !self.steps.is_empty()
    }

    /// Nimmt den letzten Schritt zurück. `None`, wenn es keinen gibt.
    pub fn undo(&mut self) -> Option<Result<Edit, String>> {
        let page = self.steps.pop_back()?;
        let undone = self.sheets.get_mut(&page)?.undo();
        Some(undone.map(|(area, changes)| Edit {
            page,
            area,
            changes,
        }))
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
    use crate::stamps::Stamp;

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

    /// Zwischen zwei Zügen des Radierers bleibt kein Schleier, der die Kachel hält.
    #[test]
    fn eraser_leaves_nothing_invisible() {
        for gap in 28..34 {
            let mut sheet = sheet();
            draw(&mut sheet, Tool::Marker, &[(60.0, 100.0), (160.0, 100.0)]);
            for step in 0..5 {
                let y = 40.0 + f64::from(step * gap);
                draw(&mut sheet, Tool::Eraser, &[(20.0, y), (200.0, y)]);
            }
            let mut left = sheet.tiles.values().flat_map(|tile| tile.iter());
            assert!(left.all(|alpha| *alpha == 0 || *alpha >= FAINT), "{gap}");
            assert!(sheet.tiles.values().all(|tile| tile.iter().any(|a| *a > 0)));
        }
    }

    #[test]
    fn undo_goes_back_ten_steps() {
        let mut sheets = Sheets::default();
        sheets.insert(0, sheet());
        let mut stored = BTreeMap::new();
        for step in 0..12 {
            let x = 20.0 + 40.0 * f64::from(step);
            sheets.get_mut(0).unwrap().pen_down(RED, x, 30.0, 0.5);
            store(&mut stored, sheets.pen_up().unwrap().changes);
        }
        for _ in 0..10 {
            assert!(sheets.can_undo());
            let edit = sheets.undo().unwrap().unwrap();
            assert!(edit.area.is_some());
            store(&mut stored, edit.changes);
        }
        assert!(!sheets.can_undo());
        assert_eq!(sheets.undo(), None);

        let sheet = sheets.get(0).unwrap();
        assert!(sheet.undo.is_empty());
        let reloaded = Sheet::new(A4, stored.into_iter().collect()).unwrap();
        for sheet in [sheet, &reloaded] {
            assert_eq!(pixel(sheet, Layer::Red, 60, 30), 255);
            assert_eq!(pixel(sheet, Layer::Red, 100, 30), 0);
        }
        assert_eq!(sheet.tiles, reloaded.tiles);
    }

    #[test]
    fn undo_follows_the_order_across_pages() {
        let mut sheets = Sheets::default();
        for page in [3, 4] {
            sheets.insert(page, sheet());
        }
        assert_eq!(sheets.pen_up(), None);
        let mark = |sheets: &mut Sheets, page: usize, x: f64| {
            let sheet = sheets.get_mut(page).unwrap();
            sheet.pen_down(RED, x, 30.0, 0.5);
            assert_eq!(sheets.pen_up().unwrap().page, page);
        };
        // Zwölf Schritte, abwechselnd auf beiden Seiten.
        for step in 0..12_u32 {
            mark(
                &mut sheets,
                3 + step as usize % 2,
                20.0 + 40.0 * f64::from(step),
            );
        }
        let steps: Vec<_> = std::iter::from_fn(|| Some(sheets.undo()?.unwrap().page)).collect();
        assert_eq!(steps, [4, 3, 4, 3, 4, 3, 4, 3, 4, 3]);
        // Von jeder Seite ist der erste Schritt nicht mehr rückgängig zu machen.
        for (page, x) in [(3, 20), (4, 60)] {
            let sheet = sheets.get(page).unwrap();
            assert_eq!(pixel(sheet, Layer::Red, x, 30), 255);
            assert_eq!(pixel(sheet, Layer::Red, x + 80, 30), 0);
        }

        // Eine umgeblätterte Seite nimmt ihre Schritte mit.
        mark(&mut sheets, 3, 500.0);
        mark(&mut sheets, 4, 500.0);
        sheets.retain(|page| page == 3);
        assert_eq!(sheets.undo().unwrap().unwrap().page, 3);
        assert!(!sheets.can_undo() && sheets.get(4).is_none());
    }

    /// Volles Rechteck als Stempel.
    fn block(width: usize, height: usize) -> Print {
        Print {
            width,
            mask: vec![255; width * height],
        }
    }

    #[test]
    fn stamps_can_be_moved_until_the_pen_lifts() {
        let mut sheet = sheet();
        draw(&mut sheet, RED, &[(100.0, 100.0), (140.0, 100.0)]);
        let before = sheet.tiles.clone();
        let print = block(40, 20);
        // Über eine Kachelgrenze und wieder zurück auf den Strich.
        assert!(sheet.stamp(Layer::Red, &print, 256.0, 256.0).is_some());
        assert_eq!(sheet.tiles.len(), 4);
        assert!(sheet.stamp(Layer::Red, &print, 120.0, 100.0).is_some());
        let (_, changes) = sheet.pen_up();
        assert_eq!((changes.len(), sheet.tiles.len()), (1, 1));
        let red = |x, y| pixel(&sheet, Layer::Red, x, y);
        assert_eq!([red(100, 90), red(139, 109)], [255, 255]);
        assert_eq!([red(99, 90), red(140, 109), red(256, 256)], [0, 0, 0]);

        // Ein Schritt macht den ganzen Stempel rückgängig.
        sheet.undo().unwrap();
        assert_eq!(sheet.tiles, before);
        // Verworfen bleibt gar nichts.
        sheet.stamp(Layer::Blue, &print, 700.0, 700.0);
        assert!(sheet.cancel().is_some());
        assert_eq!(sheet.tiles, before);
        assert_eq!((sheet.cancel(), sheet.pen_up()), (None, (None, Vec::new())));
    }

    /// Über viele Kacheln geschoben steht am Ende nur der letzte Abdruck da.
    #[test]
    fn moving_a_stamp_leaves_no_trace() {
        let print = Stamp::text("Am7").print(52.0).unwrap();
        let line = [(200.0, 250.0), (300.0, 260.0)];
        let (mut moved, mut direct) = (sheet(), sheet());
        for sheet in [&mut moved, &mut direct] {
            draw(sheet, RED, &line);
        }
        for step in 0..60 {
            let step = f64::from(step);
            moved.stamp(Layer::Red, &print, 100.0 + 9.0 * step, 240.0 + 5.0 * step);
        }
        moved.stamp(Layer::Red, &print, 256.0, 256.0);
        direct.stamp(Layer::Red, &print, 256.0, 256.0);
        assert_eq!(moved.pen_up().1, direct.pen_up().1);
        assert!(moved.tiles == direct.tiles);

        moved.undo().unwrap();
        let mut clean = sheet();
        draw(&mut clean, RED, &line);
        assert!(moved.tiles == clean.tiles);
    }

    #[test]
    fn stamps_are_cut_off_at_the_edge() {
        let mut sheet = sheet();
        let print = block(40, 20);
        for (x, y) in [(-500.0, 100.0), (100.0, 9000.0)] {
            assert_eq!(sheet.stamp(Layer::Red, &print, x, y), None);
            assert!(sheet.pen_up().1.is_empty() && sheet.tiles.is_empty());
        }
        sheet.stamp(Layer::Red, &print, 0.0, 0.0);
        assert_eq!(sheet.pen_up().1.len(), 1);
        assert_eq!(pixel(&sheet, Layer::Red, 19, 9), 255);
        assert_eq!(pixel(&sheet, Layer::Red, 20, 10), 0);
        sheet.stamp(Layer::Red, &print, 1131.0, 1600.0);
        assert_eq!(sheet.pen_up().1.len(), 1);
    }

    /// Schlinge um ein Rechteck.
    fn around(left: f64, top: f64, right: f64, bottom: f64) -> [(f64, f64); 4] {
        [(left, top), (right, top), (right, bottom), (left, bottom)]
    }

    fn move_by(sheets: &mut Sheets, selection: &mut Selection, by: (f64, f64)) -> Edit {
        let sheet = sheets.get_mut(0).unwrap();
        let by = sheet.reach(selection, by);
        sheet.lift(selection);
        sheet.place(selection, by);
        sheets.pen_up().unwrap()
    }

    #[test]
    fn selected_ink_moves_in_one_step() {
        let mut sheets = Sheets::default();
        sheets.insert(0, sheet());
        let sheet = sheets.get_mut(0).unwrap();
        // Ein Zeichen über einer Kachelgrenze, daneben eine lange Linie und Marker.
        sheet.stamp(Layer::Red, &block(20, 10), 256.0, 100.0);
        sheets.pen_up();
        let sheet = sheets.get_mut(0).unwrap();
        draw(sheet, RED, &[(100.0, 130.0), (700.0, 130.0)]);
        draw(sheet, Tool::Marker, &[(100.0, 100.0), (700.0, 100.0)]);
        let before = sheet.tiles.clone();

        let mut selection = sheet.select(&around(240.0, 90.0, 280.0, 135.0)).unwrap();
        let area = selection.area();
        assert_eq!((area.left, area.right), (246, 266));
        assert_eq!((area.top, area.bottom), (95, 105));
        let edit = move_by(&mut sheets, &mut selection, (300.0, 200.0));
        // Beide alten und die neue Kachel, sonst nichts.
        assert_eq!(edit.changes.len(), 3);
        let sheet = sheets.get(0).unwrap();
        assert_eq!(pixel(sheet, Layer::Red, 256, 100), 0);
        assert_eq!(pixel(sheet, Layer::Red, 556, 300), 255);
        assert_eq!(pixel(sheet, Layer::Red, 256, 130), 255);
        assert_eq!(pixel(sheet, Layer::Marker, 256, 100), 255);

        assert!(sheets.undo().unwrap().is_ok());
        assert_eq!(sheets.get(0).unwrap().tiles, before);
    }

    #[test]
    fn moving_on_leaves_what_was_underneath() {
        let mut sheets = Sheets::default();
        sheets.insert(0, sheet());
        let sheet = sheets.get_mut(0).unwrap();
        draw(sheet, RED, &[(300.0, 100.0), (500.0, 100.0)]);
        let line = sheet.tiles.clone();
        sheet.stamp(Layer::Red, &block(30, 30), 100.0, 100.0);
        sheets.pen_up();
        let lasso = around(80.0, 80.0, 120.0, 120.0);
        let mut selection = sheets.get(0).unwrap().select(&lasso).unwrap();
        // Auf die Linie, weiter ins Freie und wieder weg.
        move_by(&mut sheets, &mut selection, (300.0, 0.0));
        assert_eq!(pixel(sheets.get(0).unwrap(), Layer::Red, 400, 90), 255);
        move_by(&mut sheets, &mut selection, (0.0, 300.0));
        assert_eq!(pixel(sheets.get(0).unwrap(), Layer::Red, 400, 90), 0);
        sheets.get_mut(0).unwrap().lift(&selection);
        assert!(!sheets.pen_up().unwrap().changes.is_empty());
        assert_eq!(sheets.get(0).unwrap().tiles, line);
        // Am selben Fleck abgelegt ist nichts passiert.
        let lasso = around(290.0, 90.0, 510.0, 110.0);
        let mut selection = sheets.get(0).unwrap().select(&lasso).unwrap();
        assert!(
            move_by(&mut sheets, &mut selection, (0.2, 0.0))
                .changes
                .is_empty()
        );
    }

    #[test]
    fn selection_stays_on_the_page() {
        let mut sheets = Sheets::default();
        sheets.insert(0, sheet());
        let sheet = sheets.get_mut(0).unwrap();
        sheet.stamp(Layer::Blue, &block(30, 20), 100.0, 100.0);
        sheets.pen_up();
        let lasso = around(50.0, 50.0, 150.0, 150.0);
        let mut selection = sheets.get(0).unwrap().select(&lasso).unwrap();
        move_by(&mut sheets, &mut selection, (9999.0, -9999.0));
        let area = selection.area();
        assert_eq!((area.left, area.right), (1101, 1131));
        assert_eq!((area.top, area.bottom), (0, 20));
        assert_eq!(pixel(sheets.get(0).unwrap(), Layer::Blue, 1130, 0), 255);
        assert!(sheets.get(0).unwrap().select(&lasso).is_none());
    }

    #[test]
    fn part_of_a_longer_line_can_be_cut_out() {
        let mut sheet = sheet();
        draw(&mut sheet, RED, &[(100.0, 100.0), (700.0, 100.0)]);
        let selection = sheet.select(&around(300.0, 80.0, 400.0, 120.0)).unwrap();
        sheet.lift(&selection);
        assert_eq!(sheet.pen_up().1.len(), 1);
        assert_eq!(pixel(&sheet, Layer::Red, 299, 100), 255);
        assert_eq!(pixel(&sheet, Layer::Red, 350, 100), 0);
        assert_eq!(pixel(&sheet, Layer::Red, 400, 100), 255);
    }

    #[test]
    fn picture_shows_the_selected_colors() {
        let mut sheet = sheet();
        sheet.stamp(Layer::Blue, &block(4, 4), 50.0, 50.0);
        sheet.pen_up();
        let selection = sheet.select(&around(30.0, 30.0, 70.0, 70.0)).unwrap();
        let picture = selection.picture(false);
        assert_eq!(picture.len(), 4 * 4 * 4);
        assert_eq!(picture[..4], [22, 88, 214, 255]);
        assert_eq!(selection.picture(true)[3], 255);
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

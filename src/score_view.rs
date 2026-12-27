//! Widget, das eine Notenseite so groß wie möglich zeigt und beschreiben lässt.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use gtk::{gdk, glib, glib::translate::IntoGlib, graphene, prelude::*, subclass::prelude::*};

use crate::annotations::{Area, Change, Key, Pixels, Sheet, Tool, resolution, written};
use crate::contact::{self, Contact};
use crate::library::Library;
use crate::navigation::{Navigation, Position, Step};
use crate::page_cache::PageCache;
use crate::renderer::{Event, PageImage, PageKey, Renderer, Viewport};
use crate::zoom::{Placement, Zoom};

/// Kantenlänge der Stücke, in denen die Seite angezeigt wird. Beim Schreiben
/// ändern sich nur wenige davon.
const CUT: usize = 256;

/// Meldungen an das Fenster.
pub enum Notice {
    PageChanged,
    /// Es gibt mehr oder weniger rückgängig zu machen.
    UndoChanged,
    Failed(String),
}

/// Ein Song zum Anzeigen.
pub struct Source {
    pub path: PathBuf,
    /// Kennung in der Bibliothek. Nur dort lassen sich Anmerkungen speichern.
    pub id: Option<i64>,
}

/// Anmerkungen der sichtbaren Seite.
struct Ink {
    song: i64,
    sheet: Sheet,
}

/// Gerenderte Seite oder ein Ausschnitt davon, zerlegt in Stücke.
struct Picture {
    image: Rc<PageImage>,
    /// Stücke samt Anmerkungen. Was fehlt, entsteht beim Anzeigen. Wo nichts
    /// steht, teilt sich ein Stück die Pixel mit `image`.
    cuts: BTreeMap<(usize, usize), gdk::Texture>,
}

impl Picture {
    fn new(image: Rc<PageImage>) -> Self {
        Self {
            image,
            cuts: BTreeMap::new(),
        }
    }

    /// Größe in Pixeln.
    fn size(&self) -> (usize, usize) {
        (self.image.width as usize, self.image.height as usize)
    }

    fn whole(&self) -> Area {
        let (right, bottom) = self.size();
        Area {
            left: 0,
            top: 0,
            right,
            bottom,
        }
    }

    /// Maskenpixel je Pixel.
    fn step(&self) -> f64 {
        resolution(self.image.size) / self.image.scale
    }

    /// Verwirft die Stücke, in denen sich die Masken geändert haben.
    fn forget(&mut self, area: Area) {
        let step = self.step();
        let origin = self.image.origin;
        // Ein Pixel Rand, weil benachbarte Maskenpixel gemischt werden.
        let changed = |from: usize, to: usize, origin: usize| {
            let first = (from as f64 / step - 1.0).max(0.0) as usize;
            let end = (to as f64 / step + 2.0) as usize;
            first.saturating_sub(origin) / CUT..end.saturating_sub(origin).div_ceil(CUT)
        };
        let columns = changed(area.left, area.right, origin.0);
        let rows = changed(area.top, area.bottom, origin.1);
        self.cuts
            .retain(|(x, y), _| !(columns.contains(x) && rows.contains(y)));
    }

    fn texture(&mut self, x: usize, y: usize, area: Area, ink: Option<&Ink>) -> &gdk::Texture {
        let step = self.step();
        self.cuts.entry((x, y)).or_insert_with(|| {
            let image = &self.image;
            let (width, height) = (area.right - area.left, area.bottom - area.top);
            let pixels = Pixels {
                data: &image.data,
                stride: image.stride,
                origin: image.origin,
                step,
                dark: image.dark,
            };
            match ink.and_then(|ink| ink.sheet.compose(&pixels, area)) {
                Some(pixels) => texture(&glib::Bytes::from_owned(pixels), width, height, width * 4),
                None => {
                    let start = area.top * image.stride + area.left * 4;
                    let end = start + (height - 1) * image.stride + width * 4;
                    let pixels = glib::Bytes::from_bytes(&image.data, start..end);
                    texture(&pixels, width, height, image.stride)
                }
            }
        })
    }

    /// Lage eines Teils auf der Anzeigefläche. `scale` sind Gerätepixel je Punkt.
    fn spot(&self, area: Area, place: Placement, scale: f64) -> Spot {
        let ratio = scale / self.image.scale;
        // Ganze Pixel, sonst blieben beim Zoomen Nähte zwischen den Stücken.
        let edge = |start: f64, pixel: usize| (start + pixel as f64 * ratio).round();
        let (x, y) = self.image.origin;
        Spot {
            left: edge(place.left, x + area.left),
            top: edge(place.top, y + area.top),
            right: edge(place.left, x + area.right),
            bottom: edge(place.top, y + area.bottom),
        }
    }
}

/// Rechteck auf der Anzeigefläche in Gerätepixeln.
#[derive(Clone, Copy)]
struct Spot {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Spot {
    fn contains(self, other: Self) -> bool {
        self.left <= other.left
            && self.top <= other.top
            && self.right >= other.right
            && self.bottom >= other.bottom
    }

    fn is_visible(self, viewport: Viewport) -> bool {
        self.right > 0.0
            && self.bottom > 0.0
            && self.left < f64::from(viewport.width)
            && self.top < f64::from(viewport.height)
    }
}

/// Was gerade zu sehen ist.
struct Shown {
    position: Position,
    /// Die Seite ohne ihre weißen Ränder. Vergrößert ist sie unscharf.
    page: Picture,
    /// Der vergrößerte Ausschnitt in voller Schärfe.
    detail: Option<(PageKey, Picture)>,
    zoom: Zoom,
    /// Lage beim Anfassen, solange Finger die Seite bewegen.
    grabbed: Option<Placement>,
    ink: Option<Ink>,
}

impl Shown {
    fn placement(&self, viewport: Viewport) -> Placement {
        let image = &self.page.image;
        let (width, height) = (f64::from(image.width), f64::from(image.height));
        let (max_width, max_height) = (f64::from(viewport.width), f64::from(viewport.height));
        // Nur Seiten in alter Größe werden bis zum Neurendern skaliert.
        let exact = width == max_width || height == max_height;
        let fit = (max_width / width).min(max_height / height);
        let fit = if exact && fit >= 1.0 { 1.0 } else { fit };
        if self.zoom.is_active() {
            // Vergrößert lässt sich die ganze Seite verschieben, auch zum Rand.
            let scale = image.scale * fit;
            let size = (image.size.0 * scale, image.size.1 * scale);
            let place = self.zoom.placement(size, viewport);
            return Placement {
                fit: place.fit * fit,
                ..place
            };
        }
        let start = |space: f64, length: f64, origin: usize| {
            ((space - length * fit) / 2.0).floor() - origin as f64 * fit
        };
        Placement {
            left: start(max_width, width, image.origin.0),
            top: start(max_height, height, image.origin.1),
            fit,
        }
    }

    /// Bestellung für den scharfen Ausschnitt, wenn einer nötig ist.
    fn wanted_detail(&self, viewport: Viewport, dark: bool) -> Option<PageKey> {
        if self.grabbed.is_some() {
            return None;
        }
        let image = &self.page.image;
        let size = (image.size.0 * image.scale, image.size.1 * image.scale);
        Some(PageKey {
            position: self.position,
            viewport,
            crop: Some(self.zoom.crop(size, viewport)?),
            written: image.written,
            dark,
        })
    }

    fn forget(&mut self, area: Area) {
        self.page.forget(area);
        if let Some((_, detail)) = &mut self.detail {
            detail.forget(area);
        }
    }

    /// Ruft `draw` für jedes sichtbare Stück auf, von unten nach oben.
    fn draw(&mut self, viewport: Viewport, mut draw: impl FnMut(&gdk::Texture, Spot)) {
        let place = self.placement(viewport);
        let scale = self.page.image.scale * place.fit;
        let covered = self
            .detail
            .as_ref()
            .map(|(_, detail)| detail.spot(detail.whole(), place, scale));
        let detail = self.detail.as_mut().map(|(_, detail)| (detail, None));
        for (picture, covered) in [Some((&mut self.page, covered)), detail]
            .into_iter()
            .flatten()
        {
            let (width, height) = picture.size();
            for y in 0..height.div_ceil(CUT) {
                for x in 0..width.div_ceil(CUT) {
                    let area = Area {
                        left: x * CUT,
                        top: y * CUT,
                        right: ((x + 1) * CUT).min(width),
                        bottom: ((y + 1) * CUT).min(height),
                    };
                    let spot = picture.spot(area, place, scale);
                    if spot.is_visible(viewport) && !covered.is_some_and(|c| c.contains(spot)) {
                        draw(picture.texture(x, y, area, self.ink.as_ref()), spot);
                    }
                }
            }
        }
    }
}

type Listener = Box<dyn Fn(Notice)>;
type Tiles = Vec<(Key, Vec<u8>)>;

#[derive(Default)]
pub struct Inner {
    renderer: RefCell<Option<Renderer>>,
    /// Zählt Öffnungen, damit späte Meldungen der vorigen nicht stören.
    generation: Cell<u64>,
    navigation: RefCell<Navigation>,
    cache: RefCell<PageCache<Rc<PageImage>>>,
    /// Bleibt stehen, bis die neue Seite fertig ist.
    shown: RefCell<Option<Shown>>,
    library: RefCell<Option<Rc<RefCell<Library>>>>,
    /// Beschriftete Fläche der gewünschten Seiten. Gilt, bis sie neu aufgeschlagen
    /// werden, damit sich die Seite beim Schreiben nicht bewegt.
    written: RefCell<HashMap<Position, Option<Area>>>,
    /// Kennungen der Songs in der Bibliothek.
    ids: RefCell<Vec<Option<i64>>>,
    /// Setzt die Werkzeugleiste.
    tool: Cell<Option<Tool>>,
    /// Der Stift, solange er als aufgesetzt gemeldet ist.
    pen: Cell<Option<(Tool, Contact)>>,
    /// Der Stift zeichnet nicht.
    locked: Cell<bool>,
    /// Helle Noten auf schwarzem Grund.
    dark: Cell<bool>,
    viewport: Cell<Viewport>,
    listener: RefCell<Option<Listener>>,
    log: Cell<bool>,
    turned_at: Cell<Option<Instant>>,
}

#[glib::object_subclass]
impl ObjectSubclass for Inner {
    const NAME: &'static str = "ScoreView";
    type Type = ScoreView;
    type ParentType = gtk::Widget;
}

impl ObjectImpl for Inner {}

impl WidgetImpl for Inner {
    fn realize(&self) {
        self.parent_realize();
        if let Some(surface) = self.obj().native().and_then(|n| n.surface()) {
            let view = self.obj().downgrade();
            surface.connect_scale_notify(move |_| {
                if let Some(view) = view.upgrade() {
                    view.update_viewport();
                }
            });
        }
    }

    fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
        self.parent_size_allocate(width, height, baseline);
        self.obj().update_viewport();
    }

    fn snapshot(&self, snapshot: &gtk::Snapshot) {
        let mut shown = self.shown.borrow_mut();
        let Some(shown) = shown.as_mut() else {
            return;
        };
        // In Gerätepixeln rechnen, damit die Seite 1:1 und scharf erscheint.
        let device_scale = self.obj().device_scale();
        let logical = |value: f64| (value / device_scale) as f32;
        if shown.page.image.dark {
            // Sonst leuchten die Ränder neben der Seite heller als sie selbst.
            let (width, height) = (self.obj().width(), self.obj().height());
            let all = graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
            snapshot.append_color(&gdk::RGBA::BLACK, &all);
        }
        // Nicht `append_scaled_texture`: Das rechnet bei 125 % und 150 % erst auf
        // logische Pixel herunter, und Notenlinien werden ungleichmäßig.
        shown.draw(self.viewport.get(), |texture, spot| {
            snapshot.append_texture(
                texture,
                &graphene::Rect::new(
                    logical(spot.left),
                    logical(spot.top),
                    logical(spot.right - spot.left),
                    logical(spot.bottom - spot.top),
                ),
            );
        });
    }
}

glib::wrapper! {
    pub struct ScoreView(ObjectSubclass<Inner>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl ScoreView {
    /// Im Entwicklungsmodus ersetzt die Maus den Stift, und Renderzeiten stehen
    /// auf der Konsole.
    pub fn new(dev: bool) -> Self {
        let view: Self = glib::Object::builder()
            .property("hexpand", true)
            .property("vexpand", true)
            .build();
        view.imp().log.set(dev);
        view.add_pen(dev);
        view
    }

    fn add_pen(&self, mouse: bool) {
        let pen = gtk::GestureStylus::new();
        // Ohne diese Einschränkung meldet die Geste auch die Maus.
        pen.set_stylus_only(!mouse);
        pen.connect_down(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |pen, x, y| {
                if !is_tip(pen) {
                    return;
                }
                view.finish_stroke();
                if view.imp().locked.get() {
                    return;
                }
                let turned_over = pen
                    .device_tool()
                    .is_some_and(|tool| tool.tool_type() == gdk::DeviceToolType::Eraser);
                let tool = if turned_over {
                    Some(Tool::Eraser)
                } else {
                    view.imp().tool.get()
                };
                let contact = tool.map(|tool| (tool, Contact::default()));
                view.imp().pen.set(contact);
                view.pen_point(x, y, pressure(pen.axis(gdk::AxisUse::Pressure)));
            }
        ));
        pen.connect_motion(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |pen, x, y| {
                // GTK meldet je Bild nur eine Bewegung, der Rest steht im Rückblick.
                for point in pen.backlog().unwrap_or_default() {
                    let axis = |axis: gdk::AxisUse| point.axes()[axis.into_glib() as usize];
                    let pressure = pressure(
                        point
                            .flags()
                            .contains(gdk::AxisFlags::PRESSURE)
                            .then(|| axis(gdk::AxisUse::Pressure)),
                    );
                    view.pen_point(axis(gdk::AxisUse::X), axis(gdk::AxisUse::Y), pressure);
                }
                view.pen_point(x, y, pressure(pen.axis(gdk::AxisUse::Pressure)));
            }
        ));
        // `cancel` zählt nicht: Das kommt auch, wenn beim Schreiben die Seitentaste
        // gedrückt wird, und dann geht der Strich weiter.
        pen.connect_up(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |pen, _, _| if is_tip(pen) {
                view.imp().pen.set(None);
                view.finish_stroke();
            }
        ));
        self.add_controller(pen);
    }

    fn pen_point(&self, x: f64, y: f64, pressure: f64) {
        let Some((tool, mut contact)) = self.imp().pen.get() else {
            return;
        };
        let step = contact.step(pressure);
        self.imp().pen.set(Some((tool, contact)));
        match step {
            contact::Step::Begin => {
                self.on_sheet(x, y, |sheet, x, y| sheet.pen_down(tool, x, y, pressure));
            }
            contact::Step::Continue => {
                self.on_sheet(x, y, |sheet, x, y| sheet.pen_move(x, y, pressure))
            }
            contact::Step::End => self.finish_stroke(),
            contact::Step::Skip => {}
        }
    }

    /// Hier werden Anmerkungen gelesen und gespeichert.
    pub fn set_library(&self, library: Rc<RefCell<Library>>) {
        self.imp().library.replace(Some(library));
    }

    pub fn set_tool(&self, tool: Tool) {
        self.imp().tool.set(Some(tool));
    }

    /// Gesperrt zeichnet und radiert der Stift nicht.
    pub fn set_locked(&self, locked: bool) {
        self.finish_stroke();
        self.imp().pen.set(None);
        self.imp().locked.set(locked);
    }

    pub fn set_dark(&self, dark: bool) {
        self.imp().dark.set(dark);
        self.refresh();
    }

    pub fn can_undo(&self) -> bool {
        let shown = self.imp().shown.borrow();
        let ink = shown.as_ref().and_then(|shown| shown.ink.as_ref());
        ink.is_some_and(|ink| ink.sheet.can_undo())
    }

    pub fn undo(&self) {
        self.finish_stroke();
        match self.change_sheet(Sheet::undo) {
            Some(Ok(changes)) => self.save(&changes),
            Some(Err(message)) => self.emit(Notice::Failed(message)),
            None => {}
        }
    }

    /// Ruft `change` mit der Position in Maskenpixeln auf.
    fn on_sheet(&self, x: f64, y: f64, change: impl FnOnce(&mut Sheet, f64, f64) -> Option<Area>) {
        let device_scale = self.device_scale();
        let viewport = self.imp().viewport.get();
        let mut shown = self.imp().shown.borrow_mut();
        let Some(shown) = shown.as_mut() else {
            return;
        };
        let place = shown.placement(viewport);
        let step = shown.page.step() / place.fit;
        let Some(ink) = &mut shown.ink else {
            return;
        };
        let x = (x * device_scale - place.left) * step;
        let y = (y * device_scale - place.top) * step;
        if let Some(area) = change(&mut ink.sheet, x, y) {
            shown.forget(area);
            self.queue_draw();
        }
    }

    pub fn is_zoomed(&self) -> bool {
        let shown = self.imp().shown.borrow();
        shown.as_ref().is_some_and(|shown| shown.zoom.is_active())
    }

    /// Finger haben die Seite angefasst.
    pub fn grab_page(&self) {
        let viewport = self.imp().viewport.get();
        if let Some(shown) = self.imp().shown.borrow_mut().as_mut() {
            shown.grabbed = Some(shown.placement(viewport));
        }
    }

    /// Verschiebt eine vergrößerte Seite seit dem Anfassen um so viel.
    pub fn move_page(&self, x: f64, y: f64) {
        let scale = self.device_scale();
        self.adjust_zoom(|zoom, start| {
            if zoom.is_active() {
                zoom.moved(start, (x * scale, y * scale))
            } else {
                zoom
            }
        });
    }

    /// Vergrößert seit dem Anfassen um `factor`. Was unter `from` lag, liegt
    /// danach unter `to`.
    pub fn zoom_page(&self, factor: f64, from: (f64, f64), to: (f64, f64)) {
        let scale = self.device_scale();
        let device = |(x, y): (f64, f64)| (x * scale, y * scale);
        self.adjust_zoom(|_, start| Zoom::pinched(start, factor, device(from), device(to)));
    }

    fn adjust_zoom(&self, change: impl FnOnce(Zoom, Placement) -> Zoom) {
        if let Some(shown) = self.imp().shown.borrow_mut().as_mut()
            && let Some(start) = shown.grabbed
        {
            let zoom = change(shown.zoom, start);
            if zoom != shown.zoom {
                shown.zoom = zoom;
                self.queue_draw();
            }
        }
    }

    /// Die Finger sind weg, jetzt lohnt sich ein scharfes Bild.
    pub fn release_page(&self) {
        if let Some(shown) = self.imp().shown.borrow_mut().as_mut() {
            shown.grabbed = None;
            let was_zoomed = shown.zoom.is_active();
            shown.zoom = shown.zoom.settled();
            if !shown.zoom.is_active() {
                shown.detail = None;
                if was_zoomed {
                    // Vergrößert lässt sich auch der Rand beschriften.
                    self.imp().written.borrow_mut().remove(&shown.position);
                }
            }
        }
        self.queue_draw();
        self.refresh();
    }

    /// Beendet den laufenden Strich und speichert ihn.
    fn finish_stroke(&self) {
        if let Some(Ok(changes)) = self.change_sheet(|sheet| Ok(sheet.pen_up())) {
            self.save(&changes);
        }
    }

    /// Ändert die sichtbaren Anmerkungen und liefert, was zu speichern ist.
    fn change_sheet(
        &self,
        change: impl FnOnce(&mut Sheet) -> Result<(Option<Area>, Vec<Change>), String>,
    ) -> Option<Result<Vec<Change>, String>> {
        let mut shown = self.imp().shown.borrow_mut();
        let shown = shown.as_mut()?;
        let result = change(&mut shown.ink.as_mut()?.sheet);
        Some(result.map(|(area, changes)| {
            if let Some(area) = area {
                shown.forget(area);
                self.queue_draw();
            }
            changes
        }))
    }

    fn save(&self, changes: &[Change]) {
        if changes.is_empty() {
            return;
        }
        let imp = self.imp();
        let start = Instant::now();
        let result = {
            let (shown, library) = (imp.shown.borrow(), imp.library.borrow());
            let (Some(shown), Some(library)) = (shown.as_ref(), library.as_ref()) else {
                return;
            };
            let Some(ink) = &shown.ink else {
                return;
            };
            // Kommt die Seite in der Setlist gleich noch einmal, gilt dort das Neue.
            let ids = imp.ids.borrow();
            imp.written.borrow_mut().retain(|position, _| {
                *position == shown.position
                    || position.page != shown.position.page
                    || ids.get(position.song) != Some(&Some(ink.song))
            });
            library
                .borrow_mut()
                .save_annotations(ink.song, shown.position.page, changes)
        };
        if imp.log.get() {
            eprintln!(
                "{} Kacheln in {:.1} ms gespeichert",
                changes.len(),
                start.elapsed().as_secs_f64() * 1000.0
            );
        }
        if let Err(message) = result {
            self.emit(Notice::Failed(format!(
                "Anmerkung nicht gespeichert: {message}"
            )));
        }
        self.emit(Notice::UndoChanged);
    }

    /// Anmerkungen einer Seite. `None`, wenn der Song nicht in der Bibliothek ist.
    fn load_ink(&self, position: Position, page: &PageImage) -> Result<Option<Ink>, String> {
        let Some((song, stored)) = self.stored(position)? else {
            return Ok(None);
        };
        let sheet = Sheet::new(page.size, stored)?;
        Ok(Some(Ink { song, sheet }))
    }

    /// Kennung des Songs und gespeicherte Kacheln der Seite.
    fn stored(&self, position: Position) -> Result<Option<(i64, Tiles)>, String> {
        let imp = self.imp();
        let song = imp.ids.borrow().get(position.song).copied().flatten();
        let library = imp.library.borrow();
        let (Some(song), Some(library)) = (song, library.as_ref()) else {
            return Ok(None);
        };
        let stored = library.borrow().annotations(song, position.page)?;
        Ok(Some((song, stored)))
    }

    fn written(&self, position: Position) -> Option<Area> {
        let mut known = self.imp().written.borrow_mut();
        *known.entry(position).or_insert_with(|| {
            // Fehler meldet schon das Anzeigen der Anmerkungen.
            let (_, stored) = self.stored(position).ok()??;
            written(&stored).ok()?
        })
    }

    pub fn set_listener(&self, listener: impl Fn(Notice) + 'static) {
        self.imp().listener.replace(Some(Box::new(listener)));
    }

    pub fn navigation(&self) -> Navigation {
        self.imp().navigation.borrow().clone()
    }

    /// Zeigt die Songs ab der Stelle in `navigation`.
    pub fn open(&self, songs: Vec<Source>, navigation: Navigation) {
        self.close();
        let (songs, ids) = songs.into_iter().map(|song| (song.path, song.id)).unzip();
        self.imp().ids.replace(ids);
        let generation = self.imp().generation.get();
        let view = glib::SendWeakRef::from(self.downgrade());
        let renderer = Renderer::new(songs, move |event| {
            let view = view.clone();
            glib::MainContext::default().invoke(move || {
                if let Some(view) = view.upgrade()
                    && view.imp().generation.get() == generation
                {
                    view.handle(event);
                }
            });
        });
        self.imp().renderer.replace(Some(renderer));
        self.imp().navigation.replace(navigation);
        self.refresh();
        self.emit(Notice::PageChanged);
    }

    /// Schließt alles und gibt die Seiten frei.
    pub fn close(&self) {
        self.finish_stroke();
        let imp = self.imp();
        imp.pen.set(None);
        imp.generation.set(imp.generation.get() + 1);
        imp.renderer.replace(None);
        imp.navigation.replace(Navigation::default());
        imp.cache.borrow_mut().clear();
        imp.written.borrow_mut().clear();
        imp.shown.replace(None);
        self.queue_draw();
    }

    pub fn forward(&self) -> bool {
        self.turn(Navigation::upcoming)
    }

    pub fn back(&self) -> bool {
        self.turn(Navigation::preceding)
    }

    pub fn next_song(&self) -> bool {
        self.turn(Navigation::next_song)
    }

    pub fn previous_song(&self) -> bool {
        self.turn(Navigation::previous_song)
    }

    fn turn(&self, target: impl Fn(&Navigation) -> Option<Step>) -> bool {
        let imp = self.imp();
        {
            let mut navigation = imp.navigation.borrow_mut();
            let left = navigation.page();
            let target = target(&navigation);
            if !navigation.go(target) {
                return false;
            }
            // Eine wiederholte Seite zeigt beim nächsten Mal auch neue Notizen
            // im Rand.
            if let Some(left) = left.filter(|left| navigation.page() != Some(*left)) {
                imp.written.borrow_mut().remove(&left);
            }
        }
        imp.turned_at.set(Some(Instant::now()));
        self.refresh();
        self.emit(Notice::PageChanged);
        true
    }

    fn handle(&self, event: Event) {
        let imp = self.imp();
        match event {
            Event::Rendered { key, image, took } => {
                if imp.log.get() {
                    eprintln!(
                        "Song {}, Seite {}: {}×{} in {:.1} ms gerendert",
                        key.position.song + 1,
                        key.position.page + 1,
                        image.width,
                        image.height,
                        took.as_secs_f64() * 1000.0
                    );
                }
                if key.crop.is_some() {
                    if self.wanted_detail() == Some(key)
                        && let Some(shown) = imp.shown.borrow_mut().as_mut()
                    {
                        shown.detail = Some((key, Picture::new(Rc::new(image))));
                        self.queue_draw();
                    }
                } else if self.wanted().contains(&key) {
                    imp.cache.borrow_mut().insert(key, Rc::new(image));
                    self.show_current();
                }
            }
            Event::RenderFailed { key, message } => {
                if Some(key.position) == self.navigation().page() {
                    if key.crop.is_none() {
                        // Lieber leer als eine falsche Seite.
                        self.finish_stroke();
                        imp.shown.replace(None);
                        self.queue_draw();
                    }
                    self.emit(Notice::Failed(format!(
                        "Seite {} lässt sich nicht anzeigen: {message}",
                        key.position.page + 1
                    )));
                }
            }
        }
    }

    /// Aktuelle Seite zuerst, dann die nächste.
    fn wanted(&self) -> Vec<PageKey> {
        let viewport = self.imp().viewport.get();
        if viewport.width <= 0 || viewport.height <= 0 {
            return Vec::new();
        }
        let navigation = self.navigation();
        let dark = self.imp().dark.get();
        let mut wanted: Vec<_> = navigation
            .page()
            .into_iter()
            .chain(navigation.upcoming_page())
            .map(|position| PageKey {
                position,
                viewport,
                crop: None,
                written: self.written(position),
                dark,
            })
            .collect();
        // Dieselbe Seite zweimal nacheinander.
        wanted.dedup();
        wanted
    }

    fn wanted_detail(&self) -> Option<PageKey> {
        let shown = self.imp().shown.borrow();
        shown
            .as_ref()
            .filter(|shown| Some(shown.position) == self.navigation().page())?
            .wanted_detail(self.imp().viewport.get(), self.imp().dark.get())
    }

    /// Gibt Überflüssiges frei, bestellt Fehlendes und zeigt, was da ist.
    fn refresh(&self) {
        let imp = self.imp();
        let wanted = self.wanted();
        if wanted.is_empty() {
            return;
        }
        imp.written
            .borrow_mut()
            .retain(|position, _| wanted.iter().any(|key| key.position == *position));
        let mut missing = {
            let mut cache = imp.cache.borrow_mut();
            cache.retain_pages(&wanted);
            cache.missing(&wanted)
        };
        let present = {
            let shown = imp.shown.borrow();
            let detail = shown.as_ref().and_then(|shown| shown.detail.as_ref());
            detail.map(|(key, _)| *key)
        };
        if let Some(detail) = self.wanted_detail().filter(|key| Some(*key) != present) {
            // Vor der nächsten Seite, die gerade niemand sieht.
            missing.insert(0, detail);
        }
        if let Some(renderer) = imp.renderer.borrow().as_ref() {
            renderer.request(missing);
        }
        self.show_current();
    }

    fn show_current(&self) {
        let imp = self.imp();
        let Some(position) = self.navigation().page() else {
            return;
        };
        let Some(page) = imp.cache.borrow().get(position).cloned() else {
            return;
        };
        if let Some(shown) = imp.shown.borrow_mut().as_mut()
            && shown.position == position
        {
            if !Rc::ptr_eq(&shown.page.image, &page) {
                // Dieselbe Seite in neuer Größe oder Farbe behält Anmerkungen
                // und Ausschnitt.
                shown.detail.take_if(|(key, _)| key.dark != page.dark);
                shown.page = Picture::new(page);
                self.queue_draw();
            }
            return;
        }
        self.finish_stroke();
        // Auf der neuen Seite schreibt der Stift erst nach neuem Aufsetzen.
        imp.pen.set(None);
        let ink = self.load_ink(position, &page).unwrap_or_else(|message| {
            self.emit(Notice::Failed(format!(
                "Anmerkungen lassen sich nicht laden: {message}"
            )));
            None
        });
        // Jede neue Seite ist zuerst ganz zu sehen.
        imp.shown.replace(Some(Shown {
            position,
            page: Picture::new(page),
            detail: None,
            zoom: Zoom::default(),
            grabbed: None,
            ink,
        }));
        self.emit(Notice::UndoChanged);
        self.queue_draw();
        if let Some(turned_at) = imp.turned_at.take()
            && imp.log.get()
        {
            eprintln!(
                "Geblättert nach {:.1} ms",
                turned_at.elapsed().as_secs_f64() * 1000.0
            );
        }
    }

    fn device_scale(&self) -> f64 {
        self.native()
            .and_then(|native| native.surface())
            .map_or(1.0, |surface| surface.scale())
    }

    fn update_viewport(&self) {
        let scale = self.device_scale();
        let pixels = |logical: i32| (f64::from(logical) * scale + 1e-6).floor() as i32;
        let viewport = Viewport {
            width: pixels(self.width()),
            height: pixels(self.height()),
        };
        if self.imp().viewport.replace(viewport) != viewport {
            // Gedreht passt der alte Ausschnitt nicht mehr.
            self.imp().written.borrow_mut().clear();
            if let Some(shown) = self.imp().shown.borrow_mut().as_mut() {
                shown.zoom = Zoom::default();
                shown.detail = None;
            }
            self.refresh();
        }
    }

    fn emit(&self, notice: Notice) {
        if let Some(listener) = self.imp().listener.borrow().as_ref() {
            listener(notice);
        }
    }
}

fn texture(pixels: &glib::Bytes, width: usize, height: usize, stride: usize) -> gdk::Texture {
    gdk::MemoryTexture::new(
        width as i32,
        height as i32,
        gdk::MemoryFormat::B8g8r8a8Premultiplied,
        pixels,
        stride,
    )
    .upcast()
}

/// Setzt gerade die Spitze auf oder ab? Es melden sich auch die Knöpfe am Stift
/// und im Entwicklungsmodus der Finger.
fn is_tip(pen: &gtk::GestureStylus) -> bool {
    !pen.current_event().is_some_and(|event| {
        matches!(
            event.event_type(),
            gdk::EventType::TouchBegin | gdk::EventType::TouchEnd
        ) || event
            .downcast_ref::<gdk::ButtonEvent>()
            .is_some_and(|event| event.button() != gdk::BUTTON_PRIMARY)
    })
}

/// Die Maus im Entwicklungsmodus hat keinen Druck.
fn pressure(axis: Option<f64>) -> f64 {
    axis.unwrap_or(0.5)
}

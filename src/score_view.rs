//! Widget, das ein oder zwei Notenseiten so groß wie möglich zeigt und beschreiben
//! lässt.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use gtk::{gdk, glib, glib::translate::IntoGlib, graphene, prelude::*, subclass::prelude::*};

use crate::annotations::{Area, Edit, Key, Pixels, Sheet, Sheets, Tool, resolution, written};
use crate::contact::{self, Contact};
use crate::layout::{self, Placed, Slot, Spot, Unzoomed};
use crate::library::Library;
use crate::navigation::{Navigation, Position, View};
use crate::page_cache::PageCache;
use crate::renderer::{Event, PageImage, PageKey, Renderer, Viewport};
use crate::stamps::{Print, Stamp};
use crate::zoom::{Placement, Zoom};

/// Kantenlänge der Stücke, in denen die Seite angezeigt wird. Beim Schreiben
/// ändern sich nur wenige davon.
const CUT: usize = 256;

/// Linie zwischen oberer und unterer Hälfte, auf hellem und dunklem Grund zu sehen.
const BORDER: gdk::RGBA = gdk::RGBA::new(0.21, 0.52, 0.89, 1.0);

/// Meldungen an das Fenster.
pub enum Notice {
    PageChanged,
    /// Dieselbe Stelle, aber es sind mehr oder weniger Seiten zu sehen.
    ViewChanged,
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

    fn texture(&mut self, x: usize, y: usize, area: Area, sheet: Option<&Sheet>) -> &gdk::Texture {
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
            match sheet.and_then(|sheet| sheet.compose(&pixels, area)) {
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

/// Eine sichtbare Seite an ihrem Platz.
struct Pane {
    slot: Slot,
    /// Die Seite ohne ihre weißen Ränder. Vergrößert ist sie unscharf.
    page: Picture,
    /// Der vergrößerte Ausschnitt in voller Schärfe.
    detail: Option<(PageKey, Picture)>,
}

impl Pane {
    fn unzoomed(&self) -> Unzoomed {
        let place = resting(&self.page.image, &self.slot);
        let image = &self.page.image;
        let scale = image.scale * place.fit;
        Unzoomed {
            place,
            size: (image.size.0 * scale, image.size.1 * scale),
            clip: self.slot.clip,
        }
    }

    fn forget(&mut self, area: Area) {
        self.page.forget(area);
        if let Some((_, detail)) = &mut self.detail {
            detail.forget(area);
        }
    }

    /// Ruft `draw` für jedes sichtbare Stück auf, von unten nach oben.
    fn draw(&mut self, placed: &Placed, sheet: Option<&Sheet>, draw: &mut impl FnMut(Draw)) {
        let Some(seen) = placed.seen else {
            return;
        };
        let place = placed.place;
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
                    let Some(visible) = spot.intersection(seen) else {
                        continue;
                    };
                    if !covered.is_some_and(|covered| covered.contains(visible)) {
                        draw(Draw::Piece(picture.texture(x, y, area, sheet), spot));
                    }
                }
            }
        }
    }
}

/// Lage der ganzen Seite an ihrem Platz ohne Zoom.
fn resting(image: &PageImage, slot: &Slot) -> Placement {
    let (width, height) = (f64::from(image.width), f64::from(image.height));
    let space = slot.viewport;
    let (max_width, max_height) = (f64::from(space.width), f64::from(space.height));
    // Nur Seiten in alter Größe werden bis zum Neurendern skaliert.
    let exact = width == max_width || height == max_height;
    let fit = (max_width / width).min(max_height / height);
    let fit = if exact && fit >= 1.0 { 1.0 } else { fit };
    let start = |space: f64, length: f64, origin: usize| {
        ((space - length * fit) / 2.0).floor() - origin as f64 * fit
    };
    Placement {
        left: f64::from(slot.left) + start(max_width, width, image.origin.0),
        top: start(max_height, height, image.origin.1),
        fit,
    }
}

/// Zeile der Anzeigefläche, an der sich obere und untere Hälfte treffen.
fn calm_cut(pages: [&PageImage; 2], slot: &Slot) -> f64 {
    let height = slot.viewport.height.max(0) as usize;
    let rows = height * 2 / 5..height * 3 / 5;
    let ink = |image: &PageImage, y: usize| -> u32 {
        let place = resting(image, slot);
        let row = (y as f64 - place.top) / place.fit - image.origin.1 as f64;
        if row < 0.0 || row >= f64::from(image.height) {
            return 0;
        }
        let row = &image.data[row as usize * image.stride..][..image.width as usize * 4];
        let is_ink = |green: u8| if image.dark { green > 64 } else { green < 191 };
        // Jedes zweite Pixel genügt.
        row.iter()
            .skip(1)
            .step_by(8)
            .filter(|green| is_ink(**green))
            .count() as u32
    };
    // Unten wird gerade gespielt, dort zählt eine zerschnittene Zeile mehr.
    let [top, bottom] = pages;
    let both: Vec<u32> = rows
        .clone()
        .map(|y| ink(top, y) + 4 * ink(bottom, y))
        .collect();
    (rows.start + layout::calm_row(&both)) as f64
}

/// Was zu zeichnen ist, in Gerätepixeln.
enum Draw<'a> {
    /// Alles bis zu `Unclip` ist nur hier zu sehen.
    Clip(Spot),
    Unclip,
    Piece(&'a gdk::Texture, Spot),
    /// Grenze zwischen oberer und unterer Hälfte.
    Line(Spot),
}

/// Was gerade zu sehen ist.
struct Shown {
    view: View,
    /// Eine Seite oder zwei desselben Songs.
    panes: Vec<Pane>,
    zoom: Zoom,
    /// Lage beim Anfassen, solange Finger die Seiten bewegen.
    grabbed: Option<Placement>,
    /// Kennung des Songs. Nur aus der Bibliothek lassen sich Songs beschriften.
    song: Option<i64>,
    sheets: Sheets,
    /// Die Seite, auf der der Stift gerade schreibt.
    writing: Option<usize>,
}

impl Shown {
    fn arrange(&self, viewport: Viewport) -> (Placement, Vec<Placed>) {
        let pages: Vec<_> = self.panes.iter().map(Pane::unzoomed).collect();
        layout::arrange(&pages, self.zoom, viewport)
    }

    /// Bestellungen für scharfe Ausschnitte, je Seite eine, wenn sie nötig ist.
    fn wanted_details(&self, viewport: Viewport, dark: bool) -> Vec<Option<PageKey>> {
        if self.grabbed.is_some() || !self.zoom.is_active() {
            return self.panes.iter().map(|_| None).collect();
        }
        let (_, placed) = self.arrange(viewport);
        let key = |(pane, placed): (&Pane, &Placed)| {
            let image = &pane.page.image;
            let scale = image.scale * placed.place.fit;
            let size = (image.size.0 * scale, image.size.1 * scale);
            Some(PageKey {
                position: pane.slot.position,
                viewport: pane.slot.viewport,
                crop: Some(layout::crop(placed, size, self.zoom)?),
                written: image.written,
                dark,
            })
        };
        self.panes.iter().zip(&placed).map(key).collect()
    }

    /// Verwirft Bilder einer Seite, auf denen sich Anmerkungen geändert haben.
    fn forget(&mut self, page: usize, area: Area) {
        for pane in &mut self.panes {
            if pane.slot.position.page == page {
                pane.forget(area);
            }
        }
    }

    fn draw(&mut self, viewport: Viewport, mut draw: impl FnMut(Draw)) {
        let (_, placed) = self.arrange(viewport);
        let is_split = self.panes.len() > 1;
        for (pane, placed) in self.panes.iter_mut().zip(&placed) {
            let sheet = self.sheets.get(pane.slot.position.page);
            if let Some(seen) = placed.seen.filter(|_| is_split) {
                draw(Draw::Clip(seen));
                pane.draw(placed, sheet, &mut draw);
                draw(Draw::Unclip);
            } else {
                pane.draw(placed, sheet, &mut draw);
            }
        }
        if let (View::Halves { .. }, [_, bottom]) = (self.view, &placed[..]) {
            draw(Draw::Line(Spot {
                left: 0.0,
                top: bottom.clip.top - 1.0,
                right: f64::from(viewport.width),
                bottom: bottom.clip.top + 1.0,
            }));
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
    /// Seiten, die sich zuletzt nicht rendern ließen.
    failed: RefCell<HashSet<Position>>,
    /// Bleibt stehen, bis die neuen Seiten fertig sind.
    shown: RefCell<Option<Shown>>,
    library: RefCell<Option<Rc<RefCell<Library>>>>,
    /// Beschriftete Fläche der gewünschten Seiten. Gilt, bis sie neu aufgeschlagen
    /// werden, damit sich die Seite beim Schreiben nicht bewegt.
    written: RefCell<HashMap<Position, Option<Area>>>,
    /// Kennungen der Songs in der Bibliothek.
    ids: RefCell<Vec<Option<i64>>>,
    /// Setzt die Werkzeugleiste.
    tool: Cell<Option<Tool>>,
    /// Was `Tool::Stamp` aufstempelt, in der passenden Größe.
    print: RefCell<Option<Print>>,
    /// Der Stift, solange er als aufgesetzt gemeldet ist.
    pen: Cell<Option<(Tool, Contact)>>,
    /// Der Stift zeichnet nicht.
    locked: Cell<bool>,
    /// Helle Noten auf schwarzem Grund.
    dark: Cell<bool>,
    /// Weiter geht es in halben Schritten.
    halves: Cell<bool>,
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
        if shown.panes.iter().any(|pane| pane.page.image.dark) {
            // Sonst leuchten die Ränder neben der Seite heller als sie selbst.
            let (width, height) = (self.obj().width(), self.obj().height());
            let all = graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
            snapshot.append_color(&gdk::RGBA::BLACK, &all);
        }
        let rect = |spot: Spot| {
            graphene::Rect::new(
                logical(spot.left),
                logical(spot.top),
                logical(spot.right - spot.left),
                logical(spot.bottom - spot.top),
            )
        };
        // Nicht `append_scaled_texture`: Das rechnet bei 125 % und 150 % erst auf
        // logische Pixel herunter, und Notenlinien werden ungleichmäßig.
        shown.draw(self.viewport.get(), |part| match part {
            Draw::Clip(spot) => snapshot.push_clip(&rect(spot)),
            Draw::Unclip => snapshot.pop(),
            Draw::Piece(texture, spot) => snapshot.append_texture(texture, &rect(spot)),
            Draw::Line(spot) => snapshot.append_color(&BORDER, &rect(spot)),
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
            contact::Step::Begin => self.begin_stroke(tool, x, y, pressure),
            contact::Step::Continue => {
                if self.is_under_pen(x, y) {
                    self.on_sheet(x, y, |sheet, x, y| match tool {
                        Tool::Stamp(..) => self.stamp(sheet, tool, x, y),
                        _ => sheet.pen_move(x, y, pressure),
                    });
                } else {
                    // Auf der anderen Seite geht es neu los.
                    if let Tool::Stamp(..) = tool {
                        self.cancel_stroke();
                    }
                    self.finish_stroke();
                    self.begin_stroke(tool, x, y, pressure);
                }
            }
            contact::Step::End => {
                self.finish_stroke();
                if let Tool::Stamp(..) = tool {
                    // Je Aufsetzen nur einmal, auch wenn der Druck schwankt.
                    self.imp().pen.set(None);
                }
            }
            contact::Step::Skip => {}
        }
    }

    fn begin_stroke(&self, tool: Tool, x: f64, y: f64, pressure: f64) {
        if let Some(shown) = self.imp().shown.borrow_mut().as_mut() {
            shown.writing = self.pane_at(shown, x, y);
        }
        self.on_sheet(x, y, |sheet, x, y| match tool {
            Tool::Stamp(..) => self.stamp(sheet, tool, x, y),
            _ => sheet.pen_down(tool, x, y, pressure),
        });
    }

    fn stamp(&self, sheet: &mut Sheet, tool: Tool, x: f64, y: f64) -> Option<Area> {
        let Tool::Stamp(layer, _) = tool else {
            return None;
        };
        sheet.stamp(layer, self.imp().print.borrow().as_ref()?, x, y)
    }

    /// Welche der sichtbaren Seiten an dieser Stelle liegt.
    fn pane_at(&self, shown: &Shown, x: f64, y: f64) -> Option<usize> {
        let scale = self.device_scale();
        let (_, placed) = shown.arrange(self.imp().viewport.get());
        placed
            .iter()
            .position(|placed| placed.clip.has(x * scale, y * scale))
    }

    /// Ist der Stift noch auf der Seite, auf der er angefangen hat?
    fn is_under_pen(&self, x: f64, y: f64) -> bool {
        let shown = self.imp().shown.borrow();
        shown
            .as_ref()
            .is_none_or(|shown| self.pane_at(shown, x, y) == shown.writing)
    }

    /// Hier werden Anmerkungen gelesen und gespeichert.
    pub fn set_library(&self, library: Rc<RefCell<Library>>) {
        self.imp().library.replace(Some(library));
    }

    pub fn set_tool(&self, tool: Tool) {
        self.imp().tool.set(Some(tool));
    }

    /// Legt fest, was `Tool::Stamp` aufstempelt. `size` ist die Schriftgröße in
    /// Maskenpixeln.
    pub fn set_stamp(&self, stamp: &Stamp, size: f64) {
        self.finish_stroke();
        match stamp.print(size) {
            Ok(print) => {
                self.imp().print.replace(Some(print));
            }
            Err(message) => self.emit(Notice::Failed(format!(
                "Stempel lässt sich nicht zeichnen: {message}"
            ))),
        }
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

    /// Mit halben Schritten zeigt „weiter“ erst oben die nächste Seite.
    pub fn set_halves(&self, halves: bool) {
        self.imp().halves.set(halves);
        self.imp().navigation.borrow_mut().set_halves(halves);
        self.refresh();
    }

    pub fn can_undo(&self) -> bool {
        let shown = self.imp().shown.borrow();
        shown.as_ref().is_some_and(|shown| shown.sheets.can_undo())
    }

    pub fn undo(&self) {
        self.finish_stroke();
        match self.change_sheets(Sheets::undo) {
            Some(Ok(edit)) => self.save(&edit),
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
        let (_, placed) = shown.arrange(viewport);
        let Some((pane, placed)) = shown
            .writing
            .and_then(|index| Some((shown.panes.get(index)?, placed.get(index)?)))
        else {
            return;
        };
        let place = placed.place;
        let step = pane.page.step() / place.fit;
        let page = pane.slot.position.page;
        let Some(sheet) = shown.sheets.get_mut(page) else {
            return;
        };
        let x = (x * device_scale - place.left) * step;
        let y = (y * device_scale - place.top) * step;
        if let Some(area) = change(sheet, x, y) {
            shown.forget(page, area);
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
            shown.grabbed = Some(shown.arrange(viewport).0);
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
                for pane in &mut shown.panes {
                    pane.detail = None;
                    if was_zoomed {
                        // Vergrößert lässt sich auch der Rand beschriften.
                        let mut written = self.imp().written.borrow_mut();
                        written.remove(&pane.slot.position);
                    }
                }
            }
        }
        self.queue_draw();
        self.refresh();
    }

    /// Beendet den laufenden Strich und speichert ihn.
    fn finish_stroke(&self) {
        if let Some(Ok(edit)) = self.change_sheets(|sheets| sheets.pen_up().map(Ok)) {
            self.save(&edit);
        }
    }

    /// Verwirft den laufenden Stempel.
    fn cancel_stroke(&self) {
        let mut shown = self.imp().shown.borrow_mut();
        let Some(shown) = shown.as_mut() else {
            return;
        };
        let page = shown
            .writing
            .and_then(|index| shown.panes.get(index))
            .map(|pane| pane.slot.position.page);
        if let Some(page) = page
            && let Some(area) = shown.sheets.get_mut(page).and_then(Sheet::cancel)
        {
            shown.forget(page, area);
            self.queue_draw();
        }
    }

    /// Ändert die sichtbaren Anmerkungen und liefert, was zu speichern ist.
    fn change_sheets(
        &self,
        change: impl FnOnce(&mut Sheets) -> Option<Result<Edit, String>>,
    ) -> Option<Result<Edit, String>> {
        let mut shown = self.imp().shown.borrow_mut();
        let shown = shown.as_mut()?;
        shown.writing = None;
        let result = change(&mut shown.sheets)?;
        if let Ok(edit) = &result
            && let Some(area) = edit.area
        {
            shown.forget(edit.page, area);
            self.queue_draw();
        }
        Some(result)
    }

    fn save(&self, edit: &Edit) {
        if edit.changes.is_empty() {
            return;
        }
        let imp = self.imp();
        let start = Instant::now();
        let result = {
            let (shown, library) = (imp.shown.borrow(), imp.library.borrow());
            let (Some(shown), Some(library)) = (shown.as_ref(), library.as_ref()) else {
                return;
            };
            let Some(song) = shown.song else {
                return;
            };
            // Kommt die Seite in der Setlist gleich noch einmal, gilt dort das Neue.
            let ids = imp.ids.borrow();
            let is_shown = |position: Position| shown.view.positions().any(|at| at == position);
            imp.written.borrow_mut().retain(|position, _| {
                is_shown(*position)
                    || position.page != edit.page
                    || ids.get(position.song) != Some(&Some(song))
            });
            library
                .borrow_mut()
                .save_annotations(song, edit.page, &edit.changes)
        };
        if imp.log.get() {
            eprintln!(
                "{} Kacheln in {:.1} ms gespeichert",
                edit.changes.len(),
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
    fn load_sheet(&self, position: Position, page: &PageImage) -> Result<Option<Sheet>, String> {
        let Some((_, stored)) = self.stored(position)? else {
            return Ok(None);
        };
        Sheet::new(page.size, stored).map(Some)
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
    pub fn open(&self, songs: Vec<Source>, mut navigation: Navigation) {
        self.close();
        navigation.set_halves(self.imp().halves.get());
        navigation.set_pairs(layout::has_pairs(self.imp().viewport.get()));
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
        imp.failed.borrow_mut().clear();
        imp.shown.replace(None);
        self.queue_draw();
    }

    pub fn forward(&self) -> bool {
        self.turn(Navigation::forward)
    }

    pub fn back(&self) -> bool {
        self.turn(Navigation::back)
    }

    pub fn next_song(&self) -> bool {
        self.turn(|navigation| navigation.go(navigation.next_song()))
    }

    pub fn previous_song(&self) -> bool {
        self.turn(|navigation| navigation.go(navigation.previous_song()))
    }

    /// Springt an den Anfang eines Songs.
    pub fn open_song(&self, song: usize) -> bool {
        self.turn(|navigation| navigation.go(navigation.song(song)))
    }

    fn turn(&self, turn: impl Fn(&mut Navigation) -> bool) -> bool {
        let imp = self.imp();
        {
            let mut navigation = imp.navigation.borrow_mut();
            let left = navigation.view();
            if !turn(&mut navigation) {
                return false;
            }
            // Eine wiederholte Seite zeigt beim nächsten Mal auch neue Notizen
            // im Rand.
            let pages = |view: Option<View>| view.into_iter().flat_map(View::positions);
            for left in pages(left) {
                if pages(navigation.view()).all(|page| page != left) {
                    imp.written.borrow_mut().remove(&left);
                }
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
                imp.failed.borrow_mut().remove(&key.position);
                if image.size.0 > image.size.1 {
                    let new = imp.navigation.borrow_mut().set_wide(key.position.song);
                    if new && layout::has_pairs(imp.viewport.get()) {
                        // Neben dieser Seite ist kein Platz für eine zweite.
                        self.refresh();
                        self.emit(Notice::ViewChanged);
                    }
                }
                if key.crop.is_some() {
                    let wanted = self.wanted_details();
                    if let Some(index) = wanted.iter().position(|wanted| *wanted == Some(key))
                        && let Some(shown) = imp.shown.borrow_mut().as_mut()
                    {
                        shown.panes[index].detail = Some((key, Picture::new(Rc::new(image))));
                        self.queue_draw();
                    }
                } else if self.wanted().contains(&key) {
                    imp.cache.borrow_mut().insert(key, Rc::new(image));
                    self.show_current();
                }
            }
            Event::RenderFailed { key, message } => {
                let view = self.navigation().view();
                let is_visible =
                    view.is_some_and(|view| view.positions().any(|at| at == key.position));
                if is_visible {
                    if key.crop.is_none() {
                        // Lieber leer als eine falsche Seite.
                        imp.failed.borrow_mut().insert(key.position);
                        self.show_current();
                    }
                    self.emit(Notice::Failed(format!(
                        "Seite {} lässt sich nicht anzeigen: {message}",
                        key.position.page + 1
                    )));
                }
            }
        }
    }

    /// Sichtbare Seiten zuerst, dann die nach dem Weiterblättern.
    fn wanted(&self) -> Vec<PageKey> {
        let viewport = self.imp().viewport.get();
        if viewport.width <= 0 || viewport.height <= 0 {
            return Vec::new();
        }
        let navigation = self.navigation();
        let dark = self.imp().dark.get();
        let mut wanted: Vec<PageKey> = Vec::new();
        for view in [navigation.view(), navigation.upcoming_view()]
            .into_iter()
            .flatten()
        {
            for slot in layout::slots(view, viewport, 0.0) {
                // Dieselbe Seite kommt vielleicht gleich noch einmal.
                if wanted.iter().all(|key| key.position != slot.position) {
                    wanted.push(PageKey {
                        position: slot.position,
                        viewport: slot.viewport,
                        crop: None,
                        written: self.written(slot.position),
                        dark,
                    });
                }
            }
        }
        wanted
    }

    /// Je sichtbarer Seite der gewünschte scharfe Ausschnitt.
    fn wanted_details(&self) -> Vec<Option<PageKey>> {
        let shown = self.imp().shown.borrow();
        shown
            .as_ref()
            .filter(|shown| Some(shown.view) == self.navigation().view())
            .map(|shown| shown.wanted_details(self.imp().viewport.get(), self.imp().dark.get()))
            .unwrap_or_default()
    }

    /// Gibt Überflüssiges frei, bestellt Fehlendes und zeigt, was da ist.
    fn refresh(&self) {
        let imp = self.imp();
        let wanted = self.wanted();
        if wanted.is_empty() {
            return;
        }
        let is_wanted = |position: &Position| wanted.iter().any(|key| key.position == *position);
        imp.written.borrow_mut().retain(|at, _| is_wanted(at));
        imp.failed.borrow_mut().retain(is_wanted);
        let missing = {
            let mut cache = imp.cache.borrow_mut();
            cache.retain_pages(&wanted);
            cache.missing(&wanted)
        };
        let present: Vec<_> = {
            let shown = imp.shown.borrow();
            let panes = shown.iter().flat_map(|shown| &shown.panes);
            panes
                .map(|pane| pane.detail.as_ref().map(|(key, _)| *key))
                .collect()
        };
        // Vor der nächsten Seite, die gerade niemand sieht.
        let mut order: Vec<_> = self
            .wanted_details()
            .into_iter()
            .zip(present)
            .filter(|(wanted, present)| wanted != present)
            .filter_map(|(wanted, _)| wanted)
            .collect();
        order.extend(missing);
        if let Some(renderer) = imp.renderer.borrow().as_ref() {
            renderer.request(order);
        }
        self.show_current();
    }

    fn show_current(&self) {
        let imp = self.imp();
        let Some(view) = self.navigation().view() else {
            return;
        };
        let pages: Option<Vec<_>> = {
            let (cache, failed) = (imp.cache.borrow(), imp.failed.borrow());
            view.positions()
                .filter(|position| !failed.contains(position))
                .map(|position| Some((position, cache.get(position)?.clone())))
                .collect()
        };
        // Erst wenn alles da ist, und nie eine helle neben einer dunklen Seite.
        let Some(pages) = pages else {
            return;
        };
        if pages.iter().any(|(_, page)| page.dark != pages[0].1.dark) {
            return;
        }
        let viewport = imp.viewport.get();
        let mut slots = layout::slots(view, viewport, 0.0);
        if let (View::Halves { .. }, [(_, top), (_, bottom)]) = (view, &pages[..]) {
            let cut = calm_cut([top, bottom], &slots[0]);
            slots = layout::slots(view, viewport, cut);
        }
        // Dieselbe Seite kann links und rechts stehen.
        let image = |position: Position| {
            let page = pages.iter().find(|(at, _)| *at == position);
            page.map(|(_, page)| page.clone())
        };
        let new: Vec<_> = slots
            .into_iter()
            .filter_map(|slot| Some((slot, image(slot.position)?)))
            .collect();

        let is_same_view = imp.shown.borrow().as_ref().map(|shown| shown.view) == Some(view);
        if is_same_view {
            let shown = imp.shown.borrow();
            let panes = shown.iter().flat_map(|shown| &shown.panes);
            let is_new = |(pane, (slot, page)): (&Pane, &(Slot, Rc<PageImage>))| {
                pane.slot != *slot || !Rc::ptr_eq(&pane.page.image, page)
            };
            let count = shown.as_ref().map_or(0, |shown| shown.panes.len());
            if count == new.len() && !panes.zip(&new).any(is_new) {
                return;
            }
        } else {
            self.finish_stroke();
            // Auf neuen Seiten schreibt der Stift erst nach neuem Aufsetzen.
            imp.pen.set(None);
        }

        let song = view.positions().next().map_or(0, |at| at.song);
        let mut old = imp.shown.take();
        // Was sichtbar bleibt, behält seine Anmerkungen und fertigen Stücke.
        let is_same_song = |shown: &Shown| shown.view.positions().all(|at| at.song == song);
        old.take_if(|shown| !is_same_song(shown));
        let (mut old_panes, mut sheets, zoom, grabbed, writing) = match old {
            Some(old) if is_same_view => {
                (old.panes, old.sheets, old.zoom, old.grabbed, old.writing)
            }
            Some(old) => (old.panes, old.sheets, Zoom::default(), None, None),
            // Jede neue Seite ist zuerst ganz zu sehen.
            None => (Vec::new(), Sheets::default(), Zoom::default(), None, None),
        };
        sheets.retain(|page| view.positions().any(|at| at.page == page));
        for (position, page) in &pages {
            if sheets.get(position.page).is_some() {
                continue;
            }
            match self.load_sheet(*position, page) {
                Ok(Some(sheet)) => sheets.insert(position.page, sheet),
                Ok(None) => {}
                Err(message) => self.emit(Notice::Failed(format!(
                    "Anmerkungen lassen sich nicht laden: {message}"
                ))),
            }
        }
        let panes = new
            .into_iter()
            .map(|(slot, page)| {
                let same = |pane: &Pane| pane.slot.position == slot.position;
                let old = old_panes.iter().position(same);
                let old = old.map(|index| old_panes.remove(index));
                let (picture, detail) = match old {
                    Some(old) => (Some(old.page), old.detail),
                    None => (None, None),
                };
                Pane {
                    slot,
                    // Dieselbe Seite in neuer Größe oder Farbe behält ihren Ausschnitt.
                    detail: detail.filter(|(key, _)| is_same_view && key.dark == page.dark),
                    page: picture
                        .filter(|picture| Rc::ptr_eq(&picture.image, &page))
                        .unwrap_or_else(|| Picture::new(page)),
                }
            })
            .collect();
        imp.shown.replace(Some(Shown {
            view,
            panes,
            zoom,
            grabbed,
            song: imp.ids.borrow().get(song).copied().flatten(),
            sheets,
            writing,
        }));
        self.queue_draw();
        if is_same_view {
            return;
        }
        self.emit(Notice::UndoChanged);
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
                for pane in &mut shown.panes {
                    pane.detail = None;
                }
            }
            let pairs = layout::has_pairs(viewport);
            if self.imp().navigation.borrow_mut().set_pairs(pairs) {
                // Nicht mitten in der Größenänderung, die Leisten hängen daran.
                glib::idle_add_local_once(glib::clone!(
                    #[weak(rename_to = view)]
                    self,
                    move || view.emit(Notice::ViewChanged)
                ));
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

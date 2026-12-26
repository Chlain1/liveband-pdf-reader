//! Widget, das eine Notenseite so groß wie möglich zeigt.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::time::Instant;

use gtk::{gdk, glib, graphene, gsk, prelude::*, subclass::prelude::*};

use crate::navigation::Navigation;
use crate::page_cache::PageCache;
use crate::renderer::{Event, PageImage, PageKey, Renderer, Viewport};

/// Meldungen an das Fenster.
pub enum Notice {
    Opened,
    PageChanged,
    OpenFailed(String),
    RenderFailed(String),
}

type Listener = Box<dyn Fn(Notice)>;

#[derive(Default)]
pub struct Inner {
    renderer: RefCell<Option<Renderer>>,
    /// Zählt Dokumente, damit späte Meldungen eines alten nicht stören.
    generation: Cell<u64>,
    navigation: Cell<Navigation>,
    cache: RefCell<PageCache<gdk::Texture>>,
    /// Was gerade zu sehen ist. Bleibt stehen, bis die neue Seite fertig ist.
    shown: RefCell<Option<gdk::Texture>>,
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
        let shown = self.shown.borrow();
        let Some(texture) = shown.as_ref() else {
            return;
        };
        // In Gerätepixeln rechnen, damit die Seite 1:1 und scharf erscheint.
        let device_scale = self.obj().device_scale();
        let viewport = self.viewport.get();
        let (width, height) = (f64::from(texture.width()), f64::from(texture.height()));
        let (max_width, max_height) = (f64::from(viewport.width), f64::from(viewport.height));
        let fit = (max_width / width).min(max_height / height);
        // Nur Seiten in alter Größe werden bis zum Neurendern skaliert.
        let exact = width as i32 == viewport.width || height as i32 == viewport.height;
        let (fit, filter) = if exact && fit >= 1.0 {
            (1.0, gsk::ScalingFilter::Nearest)
        } else {
            (fit, gsk::ScalingFilter::Linear)
        };
        let (width, height) = (width * fit, height * fit);
        let x = ((max_width - width) / 2.0).floor();
        let y = ((max_height - height) / 2.0).floor();
        let logical = |value: f64| (value / device_scale) as f32;
        snapshot.append_scaled_texture(
            texture,
            filter,
            &graphene::Rect::new(logical(x), logical(y), logical(width), logical(height)),
        );
    }
}

glib::wrapper! {
    pub struct ScoreView(ObjectSubclass<Inner>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl ScoreView {
    /// Mit `log` gibt die Ansicht Renderzeiten auf der Konsole aus.
    pub fn new(log: bool) -> Self {
        let view: Self = glib::Object::builder()
            .property("hexpand", true)
            .property("vexpand", true)
            .build();
        view.imp().log.set(log);
        view
    }

    pub fn set_listener(&self, listener: impl Fn(Notice) + 'static) {
        self.imp().listener.replace(Some(Box::new(listener)));
    }

    pub fn navigation(&self) -> Navigation {
        self.imp().navigation.get()
    }

    pub fn open(&self, path: PathBuf) {
        self.close();
        let generation = self.imp().generation.get();
        let view = glib::SendWeakRef::from(self.downgrade());
        let renderer = Renderer::open(path, move |event| {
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
    }

    /// Schließt das Dokument und gibt alle Seiten frei.
    pub fn close(&self) {
        let imp = self.imp();
        imp.generation.set(imp.generation.get() + 1);
        imp.renderer.replace(None);
        imp.navigation.set(Navigation::default());
        imp.cache.borrow_mut().clear();
        imp.shown.replace(None);
        self.queue_draw();
    }

    pub fn forward(&self) -> bool {
        self.turn(Navigation::forward)
    }

    pub fn back(&self) -> bool {
        self.turn(Navigation::back)
    }

    fn turn(&self, step: impl Fn(&mut Navigation) -> bool) -> bool {
        let imp = self.imp();
        let mut navigation = imp.navigation.get();
        if !step(&mut navigation) {
            return false;
        }
        imp.turned_at.set(Some(Instant::now()));
        imp.navigation.set(navigation);
        self.refresh();
        self.emit(Notice::PageChanged);
        true
    }

    fn handle(&self, event: Event) {
        let imp = self.imp();
        match event {
            Event::Opened { pages } => {
                imp.navigation.set(Navigation::new(pages));
                self.refresh();
                self.emit(Notice::Opened);
            }
            Event::OpenFailed(message) => {
                self.close();
                self.emit(Notice::OpenFailed(message));
            }
            Event::Rendered { key, image, took } => {
                if imp.log.get() {
                    eprintln!(
                        "Seite {}: {}×{} in {:.1} ms gerendert",
                        key.page + 1,
                        image.width,
                        image.height,
                        took.as_secs_f64() * 1000.0
                    );
                }
                if self.wanted().contains(&key) {
                    imp.cache.borrow_mut().insert(key, texture(image));
                    self.show_current();
                }
            }
            Event::RenderFailed { key, message } => {
                if Some(key.page) == self.navigation().current() {
                    // Lieber leer als eine falsche Seite.
                    imp.shown.replace(None);
                    self.queue_draw();
                    self.emit(Notice::RenderFailed(format!(
                        "Seite {} lässt sich nicht anzeigen: {message}",
                        key.page + 1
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
        navigation
            .current()
            .into_iter()
            .chain(navigation.upcoming())
            .map(|page| PageKey { page, viewport })
            .collect()
    }

    /// Gibt Überflüssiges frei, bestellt Fehlendes und zeigt, was da ist.
    fn refresh(&self) {
        let imp = self.imp();
        let wanted = self.wanted();
        if wanted.is_empty() {
            return;
        }
        let missing = {
            let mut cache = imp.cache.borrow_mut();
            cache.retain_pages(&wanted);
            cache.missing(&wanted)
        };
        if let Some(renderer) = imp.renderer.borrow().as_ref() {
            renderer.request(missing);
        }
        self.show_current();
    }

    fn show_current(&self) {
        let imp = self.imp();
        let current = self
            .navigation()
            .current()
            .and_then(|page| imp.cache.borrow().get(page).cloned());
        let Some(current) = current else {
            return;
        };
        if imp.shown.borrow().as_ref() == Some(&current) {
            return;
        }
        imp.shown.replace(Some(current));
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
            self.refresh();
        }
    }

    fn emit(&self, notice: Notice) {
        if let Some(listener) = self.imp().listener.borrow().as_ref() {
            listener(notice);
        }
    }
}

fn texture(image: PageImage) -> gdk::Texture {
    gdk::MemoryTexture::new(
        image.width,
        image.height,
        gdk::MemoryFormat::B8g8r8x8,
        &image.data,
        image.stride,
    )
    .upcast()
}

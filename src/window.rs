//! Hauptfenster: Bibliothek und Notenansicht.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::library::Library;
use crate::library_view::{LibraryView, TOUCH, Track, icon_button, show_toast};
use crate::navigation::Navigation;
use crate::renderer;
use crate::score_view::{Notice, ScoreView, Source};
use crate::tool_bar::ToolBar;

const LIBRARY: &str = "library";
const SCORE: &str = "score";
/// So weit muss ein Finger zum Blättern wischen.
const SWIPE: f64 = 60.0;
/// So weit darf er sich beim Tippen bewegen.
const TAP: f64 = 16.0;

pub struct Window {
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    stack: gtk::Stack,
    bars: adw::ToolbarView,
    title: adw::WindowTitle,
    tools: ToolBar,
    songs: gtk::CenterBox,
    previous: gtk::Button,
    next: gtk::Button,
    view: ScoreView,
    titles: RefCell<Vec<String>>,
    library: RefCell<Option<Rc<LibraryView>>>,
    /// Im Entwicklungsmodus bleibt das Fenster ein Fenster.
    dev: bool,
}

impl Window {
    pub fn new(app: &adw::Application, dev: bool) -> Rc<Self> {
        let view = ScoreView::new(dev);
        let title = adw::WindowTitle::new("", "");
        let close = icon_button("go-previous-symbolic", "Noten schließen");
        let header = adw::HeaderBar::builder().title_widget(&title).build();
        header.pack_start(&close);
        let tools = ToolBar::new(&view);
        header.pack_end(tools.widget());

        let previous = song_button("Voriger Song");
        let next = song_button("Nächster Song");
        let songs = gtk::CenterBox::builder()
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .start_widget(&previous)
            .end_widget(&next)
            .build();

        // Die Leisten liegen über den Noten, damit die Seite nie springt.
        let bars = adw::ToolbarView::builder()
            .content(&view)
            .extend_content_to_top_edge(true)
            .extend_content_to_bottom_edge(true)
            .top_bar_style(adw::ToolbarStyle::Raised)
            .bottom_bar_style(adw::ToolbarStyle::Raised)
            .build();
        bars.add_top_bar(&header);
        bars.add_bottom_bar(&songs);

        let stack = gtk::Stack::new();
        stack.add_named(&bars, Some(SCORE));
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&stack));
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Noten")
            .default_width(800)
            .default_height(1100)
            .content(&toasts)
            .build();

        let this = Rc::new(Self {
            window,
            toasts,
            stack,
            bars,
            title,
            tools,
            songs,
            previous,
            next,
            view,
            titles: RefCell::default(),
            library: RefCell::default(),
            dev,
        });
        this.add_library();

        close.connect_clicked(glib::clone!(
            #[weak]
            this,
            move |_| this.close_score()
        ));
        this.previous.connect_clicked(glib::clone!(
            #[weak]
            this,
            move |_| {
                this.view.previous_song();
            }
        ));
        this.next.connect_clicked(glib::clone!(
            #[weak]
            this,
            move |_| {
                this.view.next_song();
            }
        ));
        this.view.set_listener(glib::clone!(
            #[weak]
            this,
            move |notice| match notice {
                Notice::PageChanged => this.update_position(),
                Notice::UndoChanged => this.tools.set_can_undo(this.view.can_undo()),
                Notice::Failed(message) => show_toast(&this.toasts, &message),
            }
        ));
        // Sichert einen Strich, der beim Schließen noch läuft.
        this.window.connect_close_request(glib::clone!(
            #[weak]
            this,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                this.view.close();
                glib::Propagation::Proceed
            }
        ));
        this.add_tap();
        this.add_swipe();
        this.add_keys();
        this
    }

    fn add_library(self: &Rc<Self>) {
        let data = glib::user_data_dir().join(env!("CARGO_PKG_NAME"));
        match Library::open(&data) {
            Ok(library) => {
                let library = Rc::new(RefCell::new(library));
                self.view.set_library(library.clone());
                let view = LibraryView::new(
                    library,
                    &self.toasts,
                    Box::new(glib::clone!(
                        #[weak(rename_to = this)]
                        self,
                        move |tracks, start| this.play(tracks, start)
                    )),
                );
                self.stack.add_named(view.widget(), Some(LIBRARY));
                self.library.replace(Some(view));
            }
            Err(message) => {
                let error = adw::ToolbarView::builder()
                    .content(
                        &adw::StatusPage::builder()
                            .icon_name("dialog-error-symbolic")
                            .title("Bibliothek lässt sich nicht öffnen")
                            .description(glib::markup_escape_text(&message))
                            .build(),
                    )
                    .build();
                error.add_top_bar(&adw::HeaderBar::new());
                self.stack.add_named(&error, Some(LIBRARY));
            }
        }
        self.stack.set_visible_child_name(LIBRARY);
    }

    pub fn present(&self) {
        self.window.present();
    }

    /// Zeigt eine einzelne Datei, ohne sie zu importieren.
    pub fn open_file(self: &Rc<Self>, path: &Path) {
        let path: PathBuf = path.to_owned();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = this)]
            self,
            async move {
                let file = path.clone();
                let pages = gio::spawn_blocking(move || renderer::page_count(&file))
                    .await
                    .unwrap_or_else(|_| Err("Unerwarteter Fehler".into()));
                match pages {
                    Ok(pages) => {
                        let title = path.file_stem().unwrap_or_default().to_string_lossy();
                        let track = Track {
                            title: title.into_owned(),
                            source: Source { path, id: None },
                            pages,
                        };
                        this.play(vec![track], 0);
                    }
                    Err(message) => show_toast(
                        &this.toasts,
                        &format!("PDF lässt sich nicht öffnen: {message}"),
                    ),
                }
            }
        ));
    }

    fn play(&self, tracks: Vec<Track>, start: usize) {
        let navigation = Navigation::new(tracks.iter().map(|track| track.pages).collect(), start);
        if navigation.current().is_none() {
            return;
        }
        self.songs.set_visible(tracks.len() > 1);
        // Eine nur geöffnete Datei hat keinen Platz für Anmerkungen.
        let writable = tracks.iter().all(|track| track.source.id.is_some());
        self.tools.widget().set_visible(writable);
        let (titles, sources) = tracks
            .into_iter()
            .map(|track| (track.title, track.source))
            .unzip();
        self.titles.replace(titles);
        self.view.open(sources, navigation);
        self.show_bars(true);
        self.stack.set_visible_child_name(SCORE);
        if !self.dev {
            self.window.fullscreen();
        }
    }

    fn close_score(&self) {
        self.view.close();
        self.stack.set_visible_child_name(LIBRARY);
        if !self.dev {
            self.window.unfullscreen();
        }
    }

    fn show_bars(&self, show: bool) {
        self.bars.set_reveal_top_bars(show);
        self.bars.set_reveal_bottom_bars(show);
    }

    fn update_position(&self) {
        let navigation = self.view.navigation();
        let Some(at) = navigation.current() else {
            return;
        };
        let titles = self.titles.borrow();
        let page = format!("Seite {} von {}", at.page + 1, navigation.page_count());
        self.title.set_title(&titles[at.song]);
        self.title.set_subtitle(&if titles.len() > 1 {
            format!("Song {} von {} · {page}", at.song + 1, titles.len())
        } else {
            page
        });
        for (button, arrow_first, target) in [
            (&self.previous, true, navigation.previous_song()),
            (&self.next, false, navigation.next_song()),
        ] {
            button.set_visible(target.is_some());
            if let Some(target) = target {
                let title = &titles[target.song];
                button.set_label(&if arrow_first {
                    format!("‹  {title}")
                } else {
                    format!("{title}  ›")
                });
                // `set_label` legt die Beschriftung neu an.
                if let Some(label) = button.child().and_downcast::<gtk::Label>() {
                    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    label.set_max_width_chars(24);
                }
            }
        }
    }

    /// Tippen auf die Noten blendet die Leisten ein und aus.
    fn add_tap(self: &Rc<Self>) {
        let tap = gtk::GestureClick::new();
        if self.dev {
            // Links zeichnet die Maus.
            tap.set_button(gdk::BUTTON_SECONDARY);
        }
        tap.connect_released(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |tap, _, _, _| {
                // Der Stift zeichnet nur.
                let pen = tap.current_event().and_then(|event| event.device_tool());
                if pen.is_none() {
                    this.show_bars(!this.bars.reveals_top_bars());
                }
            }
        ));
        self.view.add_controller(tap);
    }

    /// Wischen mit dem Finger blättert.
    fn add_swipe(self: &Rc<Self>) {
        let swipe = gtk::GestureDrag::new();
        swipe.set_touch_only(true);
        swipe.connect_drag_update(|swipe, x, y| {
            if x.hypot(y) > TAP {
                // Damit es nicht zugleich als Tippen zählt.
                swipe.set_state(gtk::EventSequenceState::Claimed);
            }
        });
        swipe.connect_drag_end(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_, x, y| if is_swipe(x, y) {
                this.turn(x < 0.0);
            }
        ));
        self.view.add_controller(swipe);
    }

    fn turn(&self, forward: bool) {
        let turned = if forward {
            self.view.forward()
        } else {
            self.view.back()
        };
        if turned {
            self.show_bars(false);
        }
    }

    fn add_keys(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        // Vor den Knöpfen, sonst wandert mit den Pfeiltasten nur der Fokus.
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);

        // Gehaltene Taste (z. B. Fuß auf dem Pedal) blättert nur einmal.
        let held = Rc::new(RefCell::new(None::<gdk::Key>));

        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[strong]
            held,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                let forward = match key {
                    gdk::Key::Right | gdk::Key::Page_Down => true,
                    gdk::Key::Left | gdk::Key::Page_Up => false,
                    _ => return glib::Propagation::Proceed,
                };
                // In der Bibliothek gehören die Tasten den Listen und Textfeldern.
                if this.view.navigation().current().is_none() {
                    return glib::Propagation::Proceed;
                }
                if held.replace(Some(key)) != Some(key) {
                    this.turn(forward);
                }
                glib::Propagation::Stop
            }
        ));
        keys.connect_key_released(glib::clone!(
            #[strong]
            held,
            move |_, key, _, _| {
                if *held.borrow() == Some(key) {
                    held.replace(None);
                }
            }
        ));
        // Ohne Fokus kommt kein Loslassen an.
        self.window.connect_is_active_notify(move |_| {
            held.replace(None);
        });
        self.window.add_controller(keys);
    }
}

fn is_swipe(x: f64, y: f64) -> bool {
    x.abs() > SWIPE && x.abs() > 2.0 * y.abs()
}

fn song_button(tooltip: &str) -> gtk::Button {
    gtk::Button::builder()
        .tooltip_text(tooltip)
        .height_request(TOUCH)
        .css_classes(["flat"])
        .build()
}

//! Hauptfenster: Bibliothek und Notenansicht.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::library::{Library, Place, State};
use crate::library_view::{LibraryView, TOUCH, Track, dark_button, icon_button, show_toast};
use crate::navigation::{Navigation, Step};
use crate::page_order;
use crate::renderer;
use crate::score_view::{Notice, ScoreView, Source};
use crate::tool_bar::ToolBar;
use crate::touch;

const LIBRARY: &str = "library";
const SCORE: &str = "score";
/// So lange nach dem Blättern wird die Seite gemerkt. Schnelles Blättern soll
/// nicht auf die Platte warten.
const REMEMBER: Duration = Duration::from_millis(300);
/// Nach einem Neustart erst, wenn die Seite sicher läuft. Eine Seite, an der die
/// App abstürzt, schlägt sie so nicht jedes Mal wieder auf.
const REMEMBER_RESUMED: Duration = Duration::from_secs(3);

/// Ein geöffneter Song.
struct Playing {
    title: String,
    /// Kennung in der Bibliothek.
    song: Option<i64>,
    /// Platz in der Setlist.
    entry: Option<i64>,
}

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
    playing: RefCell<Vec<Playing>>,
    /// Fehlt, wenn sich die Bibliothek nicht öffnen lässt.
    library: RefCell<Option<Rc<LibraryView>>>,
    /// Wie zuletzt gespeichert.
    state: Cell<State>,
    remember: RefCell<Option<glib::SourceId>>,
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
        header.pack_end(&dark_button());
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
            playing: RefCell::default(),
            library: RefCell::default(),
            state: Cell::default(),
            remember: RefCell::default(),
            dev,
        });
        this.add_library();
        this.add_switches();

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
                Notice::PageChanged => {
                    this.update_position();
                    this.remember_after(REMEMBER);
                }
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
                this.remember_place();
                this.view.close();
                glib::Propagation::Proceed
            }
        ));
        // Tippen blendet die Leisten ein und aus, Wischen blättert. Doppelt tippen
        // führt zurück ins Vollbild, falls es verloren ging.
        touch::connect(
            &this.view,
            dev,
            glib::clone!(
                #[weak]
                this,
                move |count| {
                    this.show_bars(!this.bars.reveals_top_bars());
                    if count == 2 && !this.dev && !this.window.is_fullscreen() {
                        this.window.fullscreen();
                    }
                }
            ),
            glib::clone!(
                #[weak]
                this,
                move |forward| this.turn(forward)
            ),
        );
        this.add_keys();
        this
    }

    fn add_library(self: &Rc<Self>) {
        let data = glib::user_data_dir().join(env!("CARGO_PKG_NAME"));
        let opened = Library::open(&data).and_then(|library| Ok((library.state()?, library)));
        match opened {
            Ok((state, library)) => {
                self.state.set(state);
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

    /// Dunkelmodus und Sperre. Die Knöpfe dazu finden sie über ihren Namen.
    fn add_switches(self: &Rc<Self>) {
        let state = self.state.get();
        self.add_switch("dark", state.dark, |this, dark| {
            adw::StyleManager::default().set_color_scheme(if dark {
                adw::ColorScheme::ForceDark
            } else {
                adw::ColorScheme::Default
            });
            this.view.set_dark(dark);
            this.tools.set_dark(dark);
            this.save_state(State {
                dark,
                ..this.state.get()
            });
        });
        self.add_switch("locked", state.locked, |this, locked| {
            this.view.set_locked(locked);
            this.tools.set_locked(locked);
            this.save_state(State {
                locked,
                ..this.state.get()
            });
        });
    }

    fn add_switch(self: &Rc<Self>, name: &str, on: bool, apply: impl Fn(&Self, bool) + 'static) {
        apply(self, on);
        let action = gio::SimpleAction::new_stateful(name, None, &on.to_variant());
        action.connect_state_notify(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |action| {
                let on = action.state().and_then(|state| state.get());
                apply(&this, on.unwrap_or(false));
            }
        ));
        self.window.add_action(&action);
    }

    /// Zeigt das Fenster und hält den Bildschirm wach, solange es zu sehen ist.
    pub fn present(&self, app: &adw::Application) {
        let first = !self.window.is_visible();
        let in_score = self.view.navigation().current().is_some();
        // Nicht beides vor dem ersten Bild: GNOME kennt sonst nach dem Vollbild
        // keine Größe für das maximierte Fenster.
        if first && !self.dev && !in_score {
            self.window.maximize();
        }
        self.window.present();
        if first {
            // Erst jetzt, denn GNOME knüpft die Sperre an das sichtbare Fenster.
            // Andere Oberflächen ohne diese Sperre stört der Aufruf nicht.
            app.inhibit(
                Some(&self.window),
                gtk::ApplicationInhibitFlags::IDLE,
                Some("Noten sind geöffnet"),
            );
        }
    }

    /// Macht dort weiter, wo die App zuletzt geschlossen wurde oder abgestürzt ist.
    pub fn resume(self: &Rc<Self>) {
        let state = self.state.get();
        let Some(place) = state.place else {
            return;
        };
        self.save_state(State {
            place: None,
            ..state
        });
        if let Some(library) = self.library.borrow().as_ref() {
            library.resume(place);
        }
        if self.view.navigation().current().is_some() {
            self.show_bars(false);
            self.remember_after(REMEMBER_RESUMED);
        }
    }

    fn remember_after(self: &Rc<Self>, delay: Duration) {
        let later = glib::timeout_add_local_once(
            delay,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    // Schon abgelaufen, also nicht mehr abzubrechen.
                    this.remember.take();
                    this.remember_place();
                }
            ),
        );
        if let Some(earlier) = self.remember.replace(Some(later)) {
            earlier.remove();
        }
    }

    /// Merkt sich die aufgeschlagene Seite für den nächsten Start.
    fn remember_place(&self) {
        if let Some(later) = self.remember.take() {
            later.remove();
        }
        let place = self.view.navigation().current().and_then(|at| {
            let playing = self.playing.borrow();
            let Playing { song, entry, .. } = playing[at.song];
            Some(Place {
                song: song?,
                entry,
                index: at.index,
            })
        });
        self.save_state(State {
            place,
            ..self.state.get()
        });
    }

    fn save_state(&self, state: State) {
        if self.state.replace(state) == state {
            return;
        }
        if let Some(library) = self.library.borrow().as_ref()
            && let Err(message) = library.save_state(&state)
        {
            // Kein Hinweis auf dem Bildschirm, der stört nur beim Spielen.
            eprintln!("Stand nicht gespeichert: {message}");
        }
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
                            order: page_order::plain(pages),
                            entry: None,
                        };
                        this.play(vec![track], Step::default());
                    }
                    Err(message) => show_toast(
                        &this.toasts,
                        &format!("PDF lässt sich nicht öffnen: {message}"),
                    ),
                }
            }
        ));
    }

    fn play(&self, tracks: Vec<Track>, start: Step) {
        let orders = tracks.iter().map(|track| track.order.clone()).collect();
        let mut navigation = Navigation::new(orders, start.song);
        navigation.open(start.index);
        if navigation.current().is_none() {
            return;
        }
        self.songs.set_visible(tracks.len() > 1);
        // Eine nur geöffnete Datei hat keinen Platz für Anmerkungen.
        let writable = tracks.iter().all(|track| track.source.id.is_some());
        self.tools.widget().set_visible(writable);
        let (playing, sources) = tracks
            .into_iter()
            .map(|track| {
                let playing = Playing {
                    title: track.title,
                    song: track.source.id,
                    entry: track.entry,
                };
                (playing, track.source)
            })
            .unzip();
        self.playing.replace(playing);
        self.view.open(sources, navigation);
        self.show_bars(true);
        self.stack.set_visible_child_name(SCORE);
        if !self.dev {
            self.window.fullscreen();
        }
    }

    fn close_score(&self) {
        self.view.close();
        self.remember_place();
        self.stack.set_visible_child_name(LIBRARY);
        if !self.dev {
            self.window.unfullscreen();
            self.window.maximize();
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
        let playing = self.playing.borrow();
        let order = navigation.order();
        let place = format!("{} von {}", at.index + 1, order.len());
        let page = if order == page_order::plain(order.len()) {
            format!("Seite {place}")
        } else {
            format!("Seite {} ({place})", order[at.index] + 1)
        };
        self.title.set_title(&playing[at.song].title);
        self.title.set_subtitle(&if playing.len() > 1 {
            format!("Song {} von {} · {page}", at.song + 1, playing.len())
        } else {
            page
        });
        for (button, arrow_first, target) in [
            (&self.previous, true, navigation.previous_song()),
            (&self.next, false, navigation.next_song()),
        ] {
            button.set_visible(target.is_some());
            if let Some(target) = target {
                let title = &playing[target.song].title;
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

fn song_button(tooltip: &str) -> gtk::Button {
    gtk::Button::builder()
        .tooltip_text(tooltip)
        .height_request(TOUCH)
        .css_classes(["flat"])
        .build()
}

//! Hauptfenster: Bibliothek und Notenansicht.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::library::{Library, Place, State};
use crate::library_view::{
    LibraryView, TOUCH, Track, boxed_list, column, dark_button, icon_button, list_dialog,
    menu_button, menu_item, show_toast, song_row,
};
use crate::navigation::{Navigation, Step};
use crate::page_order;
use crate::renderer;
use crate::score_view::{Notice, ScoreView, Source};
use crate::tool_bar::ToolBar;
use crate::touch;

const LIBRARY: &str = "library";
const SCORE: &str = "score";
/// Bis zu dieser Breite bekommen die Werkzeuge eine eigene Zeile. Bei stark
/// vergrößerter Anzeige wäre die Leiste sonst breiter als der Bildschirm.
const NARROW: f64 = 900.0;
/// Kleiner wird das Fenster nicht. Bei der größten Skalierung bleiben auf dem
/// Tablet im Hochformat 512 Punkte Breite, im Querformat 480 Punkte Höhe.
const SMALLEST: (i32, i32) = (480, 400);
/// So lange bleiben die Infos zu einem Song nach dem Aufschlagen stehen.
const INFO: Duration = Duration::from_secs(8);
/// So lange nach dem Blättern wird die Seite gemerkt. Schnelles Blättern soll
/// nicht auf die Platte warten.
const REMEMBER: Duration = Duration::from_millis(300);
/// Nach einem Neustart erst, wenn die Seite sicher läuft. Eine Seite, an der die
/// App abstürzt, schlägt sie so nicht jedes Mal wieder auf.
const REMEMBER_RESUMED: Duration = Duration::from_secs(3);

/// Ein geöffneter Song.
struct Playing {
    title: String,
    info: String,
    /// Kennung in der Bibliothek.
    song: Option<i64>,
    /// Platz in der Setlist.
    entry: Option<i64>,
}

pub struct Window {
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    /// Letzte Meldung, dass etwas mit den Noten nicht ging.
    failed: RefCell<Option<adw::Toast>>,
    stack: gtk::Stack,
    bars: adw::ToolbarView,
    title: adw::WindowTitle,
    tools: ToolBar,
    songs: gtk::CenterBox,
    /// Infos zum Song, über den Noten.
    info: gtk::Revealer,
    info_text: gtk::Label,
    /// Löscht das Ausgewählte und steht immer daneben.
    delete: gtk::Button,
    /// Läuft, solange die Infos auch ohne Leisten zu sehen sind.
    info_timer: RefCell<Option<glib::SourceId>>,
    /// Der Song, dessen Infos zuletzt erschienen sind.
    informed: Cell<Option<usize>>,
    /// Teil des Menüs, der den aktuellen Song weitergibt.
    share: gtk::Box,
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
        let (menu, items) = menu_button("view-more-symbolic", "Menü");
        items.append(
            &gtk::CheckButton::builder()
                .label("Halbe Seiten blättern")
                .action_name("win.halves")
                .height_request(TOUCH)
                .margin_start(6)
                .margin_end(12)
                .build(),
        );
        // Gefüllt wird das, sobald es das Fenster gibt.
        let share = gtk::Box::new(gtk::Orientation::Vertical, 0);
        items.append(&share);
        header.pack_end(&menu);
        header.pack_end(&dark_button());
        header.pack_end(tools.lock());
        header.pack_end(tools.tools());

        let previous = song_button("Voriger Song");
        let next = song_button("Nächster Song");
        let list = song_button("Zu einem Song springen");
        list.set_child(Some(
            &adw::ButtonContent::builder()
                .icon_name("view-list-symbolic")
                .label("Songliste")
                .build(),
        ));
        let songs = gtk::CenterBox::builder()
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .start_widget(&previous)
            .center_widget(&list)
            .end_widget(&next)
            .build();

        let info_text = gtk::Label::builder()
            .wrap(true)
            .justify(gtk::Justification::Center)
            .max_width_chars(50)
            .css_classes(["osd", "song-info"])
            .build();
        let info = gtk::Revealer::builder()
            .child(&info_text)
            .transition_type(gtk::RevealerTransitionType::Crossfade)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Start)
            // Finger und Stift erreichen die Noten darunter.
            .can_target(false)
            .build();
        let content = gtk::Overlay::builder().child(&view).build();
        content.add_overlay(&info);
        let delete = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("user-trash-symbolic")
                    .label("Löschen")
                    .build(),
            )
            .height_request(TOUCH)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .css_classes(["delete-selected"])
            .visible(false)
            .build();
        content.add_overlay(&delete);

        // Die Leisten liegen über den Noten, damit die Seite nie springt.
        let bars = adw::ToolbarView::builder()
            .content(&content)
            .extend_content_to_top_edge(true)
            .extend_content_to_bottom_edge(true)
            .top_bar_style(adw::ToolbarStyle::Raised)
            .bottom_bar_style(adw::ToolbarStyle::Raised)
            .build();
        let tool_row = gtk::Box::builder().halign(gtk::Align::Center).build();
        bars.add_top_bar(&header);
        bars.add_top_bar(&tool_row);
        bars.add_bottom_bar(&songs);
        bars.bind_property("top-bar-height", &info, "margin-top")
            .transform_to(|_, height: i32| Some(height + 12))
            .sync_create()
            .build();

        let stack = gtk::Stack::new();
        stack.add_named(&bars, Some(SCORE));
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&stack));
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Noten")
            .default_width(800)
            .default_height(1100)
            .width_request(SMALLEST.0)
            .height_request(SMALLEST.1)
            .content(&toasts)
            .build();
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            NARROW,
            adw::LengthUnit::Sp,
        ));
        narrow.connect_apply(glib::clone!(
            #[weak]
            header,
            #[weak]
            tool_row,
            #[weak(rename_to = tools)]
            tools.tools(),
            move |_| {
                header.remove(&tools);
                tools.set_margin_bottom(3);
                tool_row.append(&tools);
            }
        ));
        narrow.connect_unapply(glib::clone!(
            #[weak]
            header,
            #[weak]
            tool_row,
            #[weak(rename_to = tools)]
            tools.tools(),
            move |_| {
                tool_row.remove(&tools);
                tools.set_margin_bottom(0);
                header.pack_end(&tools);
            }
        ));
        window.add_breakpoint(narrow);

        let this = Rc::new(Self {
            window,
            toasts,
            failed: RefCell::new(None),
            stack,
            bars,
            title,
            tools,
            songs,
            info,
            info_text,
            delete,
            info_timer: RefCell::default(),
            informed: Cell::default(),
            share,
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

        this.share.append(&menu_item(
            &menu,
            "Als PDF mit Anmerkungen …",
            glib::clone!(
                #[weak]
                this,
                move || this.share_song()
            ),
        ));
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
        list.connect_clicked(glib::clone!(
            #[weak]
            this,
            move |_| this.show_songs()
        ));
        this.view.set_listener(glib::clone!(
            #[weak]
            this,
            move |notice| match notice {
                Notice::PageChanged => {
                    this.update_position();
                    this.inform();
                    this.remember_after(REMEMBER);
                }
                Notice::ViewChanged => this.update_position(),
                Notice::SelectionChanged => this.place_delete(),
                Notice::UndoChanged => this.tools.set_can_undo(this.view.can_undo()),
                Notice::Failed(message) => {
                    // Bei voller Platte käme sonst nach jedem Strich noch eine dazu.
                    let toast = show_toast(&this.toasts, &message);
                    if let Some(old) = this.failed.replace(Some(toast)) {
                        old.dismiss();
                    }
                }
            }
        ));
        this.delete.connect_clicked(glib::clone!(
            #[weak]
            this,
            move |_| this.view.delete_selected()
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
                    this.stop_informing();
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
        hold(this.bars.upcast_ref());
        this.hold_still();
        this
    }

    /// Setzt den Knopf zum Löschen unter die Auswahl. Ist dort kein Platz, dann darüber.
    fn place_delete(&self) {
        const GAP: i32 = 10;
        let selected = self.view.selected();
        self.delete.set_visible(selected.is_some());
        let Some(selected) = selected else {
            return;
        };
        let size = |orientation| self.delete.measure(orientation, -1).1;
        // Die Abstände zählen mit und stammen noch vom vorigen Mal.
        self.delete.set_margin_start(0);
        self.delete.set_margin_top(0);
        let width = size(gtk::Orientation::Horizontal);
        let height = size(gtk::Orientation::Vertical);
        let left = selected.x() as i32 + (selected.width() as i32 - width) / 2;
        let below = (selected.y() + selected.height()) as i32 + GAP;
        let above = selected.y() as i32 - GAP - height;
        let first = self.bars.top_bar_height() + GAP;
        let last = self.view.height() - self.bars.bottom_bar_height() - GAP - height;
        let top = if below <= last { below } else { above };
        let right = self.view.width() - GAP - width;
        self.delete.set_margin_start(left.min(right).max(GAP));
        self.delete.set_margin_top(top.min(last).max(first));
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

    /// Dunkelmodus, halbe Seiten und Sperre. Die Knöpfe dazu finden sie über ihren Namen.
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
        self.add_switch("halves", state.halves, |this, halves| {
            this.view.set_halves(halves);
            this.save_state(State {
                halves,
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
        if let Some(place) = state.place {
            self.save_state(State {
                place: None,
                ..state
            });
            if let Some(library) = self.library.borrow().as_ref() {
                library.resume(place);
            }
        }
        if self.view.navigation().current().is_some() {
            self.show_bars(false);
            self.remember_after(REMEMBER_RESUMED);
        } else {
            self.back_up_if_due();
        }
    }

    fn back_up_if_due(&self) {
        if let Some(library) = self.library.borrow().as_ref() {
            library.back_up_if_due();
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
                            info: String::new(),
                            source: Source { path, id: None },
                            order: page_order::plain(pages),
                            entry: None,
                        };
                        this.play(vec![track], Step::default());
                    }
                    Err(message) => {
                        show_toast(
                            &this.toasts,
                            &format!("PDF lässt sich nicht öffnen: {message}"),
                        );
                    }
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
        self.tools.set_writable(writable);
        self.share.set_visible(writable);
        let (playing, sources) = tracks
            .into_iter()
            .map(|track| {
                let playing = Playing {
                    title: track.title,
                    info: track.info,
                    song: track.source.id,
                    entry: track.entry,
                };
                (playing, track.source)
            })
            .unzip();
        self.playing.replace(playing);
        self.informed.set(None);
        self.view.open(sources, navigation);
        self.show_bars(true);
        self.stack.set_visible_child_name(SCORE);
        if !self.dev {
            self.window.fullscreen();
        }
    }

    fn close_score(&self) {
        self.view.close();
        self.stop_informing();
        self.remember_place();
        self.stack.set_visible_child_name(LIBRARY);
        if !self.dev {
            self.window.unfullscreen();
            self.window.maximize();
        }
        self.back_up_if_due();
    }

    /// Alle Songs der Setlist. Antippen springt an den Anfang des Songs.
    fn show_songs(self: &Rc<Self>) {
        let Some(at) = self.view.navigation().current() else {
            return;
        };
        let list = boxed_list();
        list.set_selection_mode(gtk::SelectionMode::Single);
        let scroller = column(&[list.upcast_ref()]);
        let dialog = list_dialog("Songliste", &scroller);
        let playing = self.playing.borrow();
        // Der aktuelle Song steht in der Mitte, damit auch die nächsten zu sehen sind.
        let middle = (at.song as f64 + 0.5) / playing.len() as f64;
        scroller.add_tick_callback(move |scroller, _| {
            let place = scroller.vadjustment();
            if place.page_size() < 1.0 {
                // Der Dialog hat noch keine Größe.
                return glib::ControlFlow::Continue;
            }
            place.set_value(middle * place.upper() - place.page_size() / 2.0);
            glib::ControlFlow::Break
        });
        for (index, song) in playing.iter().enumerate() {
            let row = song_row(&format!("{}. {}", index + 1, song.title), "");
            row.connect_activated(glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                dialog,
                move |_| {
                    dialog.close();
                    if this.view.open_song(index) {
                        this.show_bars(false);
                    }
                }
            ));
            list.append(&row);
            if index == at.song {
                list.select_row(Some(&row));
                dialog.set_focus(Some(&row));
            }
        }
        dialog.present(Some(&self.window));
    }

    fn show_bars(&self, show: bool) {
        self.bars.set_reveal_top_bars(show);
        self.bars.set_reveal_bottom_bars(show);
        self.update_info();
    }

    /// Zeigt nach einem Songwechsel eine Weile die Infos zum neuen Song.
    fn inform(self: &Rc<Self>) {
        let Some(at) = self.view.navigation().current() else {
            return;
        };
        self.stop_informing();
        if self.informed.replace(Some(at.song)) != Some(at.song) {
            self.info_text
                .set_label(&self.playing.borrow()[at.song].info);
            let later = glib::timeout_add_local_once(
                INFO,
                glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move || {
                        // Schon abgelaufen, also nicht mehr abzubrechen.
                        this.info_timer.take();
                        this.update_info();
                    }
                ),
            );
            self.info_timer.replace(Some(later));
        }
        self.update_info();
    }

    fn stop_informing(&self) {
        if let Some(timer) = self.info_timer.take() {
            timer.remove();
        }
        self.update_info();
    }

    /// Mit den Leisten sind auch die Infos zu sehen.
    fn update_info(&self) {
        let is_wanted = self.bars.reveals_top_bars() || self.info_timer.borrow().is_some();
        self.info
            .set_reveal_child(is_wanted && !self.info_text.label().is_empty());
    }

    /// Schreibt den aktuellen Song samt Anmerkungen in ein PDF.
    fn share_song(&self) {
        let Some(at) = self.view.navigation().current() else {
            return;
        };
        let playing = self.playing.borrow();
        if let Some(id) = playing[at.song].song
            && let Some(library) = self.library.borrow().as_ref()
        {
            library.share_pdf(vec![id], &playing[at.song].title);
        }
    }

    fn update_position(&self) {
        let navigation = self.view.navigation();
        let Some(at) = navigation.current() else {
            return;
        };
        let playing = self.playing.borrow();
        let page = page_order::place(navigation.order(), navigation.range());
        self.title.set_title(&playing[at.song].title);
        self.title.set_subtitle(&if playing.len() > 1 {
            format!("Song {}/{} · {page}", at.song + 1, playing.len())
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

    /// Neben einem Dialog ließe sich sonst das Fenster verschieben. Wer dort die
    /// Bildschirmtastatur hochwischt, zöge die App aus dem Vollbild.
    fn hold_still(&self) {
        const HELD: &str = "beside-dialog";
        self.window.connect_visible_dialog_notify(|window| {
            let Some(dialog) = window.visible_dialog() else {
                return;
            };
            hold(dialog.upcast_ref());
            // Die Fläche daneben liegt bei einem Vorfahren des Inhalts.
            let mut inner = dialog.child();
            while let Some(widget) = inner.filter(|widget| !widget.is::<adw::Dialog>()) {
                let parent = widget.parent();
                let mut child = parent.as_ref().and_then(gtk::Widget::first_child);
                while let Some(beside) = child {
                    child = beside.next_sibling();
                    if beside.is::<gtk::WindowHandle>() && beside.widget_name() != HELD {
                        beside.set_widget_name(HELD);
                        let drag = gtk::GestureDrag::new();
                        drag.set_propagation_phase(gtk::PropagationPhase::Capture);
                        drag.connect_drag_begin(|drag, _, _| {
                            drag.set_state(gtk::EventSequenceState::Claimed);
                        });
                        beside.add_controller(drag);
                    }
                }
                inner = parent;
            }
        });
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
                // In der Bibliothek, in Dialogen und Menüs gehören die Tasten den
                // Listen und Textfeldern.
                let in_menu = GtkWindowExt::focus(&this.window)
                    .is_some_and(|focus| focus.ancestor(gtk::Popover::static_type()).is_some());
                if this.view.navigation().current().is_none()
                    || this.window.visible_dialog().is_some()
                    || in_menu
                {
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

/// An einer Leiste ließe sich sonst das Fenster aus dem Vollbild ziehen.
fn hold(root: &gtk::Widget) {
    const HELD: &str = "held";
    if let Some(handle) = root.downcast_ref::<gtk::WindowHandle>()
        && handle.widget_name() != HELD
        && let Some(content) = handle.child()
    {
        handle.set_widget_name(HELD);
        let drag = gtk::GestureDrag::new();
        // Erst beim Ziehen, sonst gingen die Knöpfe nicht mehr.
        drag.connect_drag_update(|drag, x, y| {
            let window = drag.widget().and_then(|widget| widget.root());
            let window = window.and_downcast::<gtk::Window>();
            if x.hypot(y) > 4.0 && window.is_some_and(|window| window.is_fullscreen()) {
                drag.set_state(gtk::EventSequenceState::Claimed);
            }
        });
        content.add_controller(drag);
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        hold(&widget);
    }
}

fn song_button(tooltip: &str) -> gtk::Button {
    gtk::Button::builder()
        .tooltip_text(tooltip)
        .height_request(TOUCH)
        .css_classes(["flat"])
        .build()
}

//! Oberfläche der Bibliothek: Songs, Setlists und Inhalt einer Setlist.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gio, glib};

use crate::backup::{self, Automatic};
use crate::library::{self, Info, Library, Place, Song, State};
use crate::navigation::Step;
use crate::page_order;
use crate::reorder;
use crate::score_view::Source;
use crate::share;
use crate::touch;

const SONGS: &str = "songs";
const SETLISTS: &str = "setlists";
/// Antworten der Dialoge.
const CANCEL: &str = "cancel";
const CONFIRM: &str = "confirm";
const DELETE: &str = "delete";
const ALL: &str = "all";
const NEW: &str = "new";
const FOLDER: &str = "folder";
const RETRY: &str = "retry";
/// Kleinstes Maß für Touch-Ziele.
pub const TOUCH: i32 = 44;
/// Zwei Berührungen so kurz nacheinander sind ein Versehen.
const DOUBLE_TAP: Duration = Duration::from_millis(500);

/// So lange nach einem Versuch beginnt kein neues automatisches Backup.
const PAUSE: Duration = Duration::from_secs(60 * 60);

/// Ein Song, wie ihn die Notenansicht braucht.
pub struct Track {
    pub title: String,
    /// Beim Öffnen kurz zu sehen. Leer, wenn nichts eingetragen ist.
    pub info: String,
    pub source: Source,
    /// Seiten in der Reihenfolge, in der sie gespielt werden.
    pub order: Vec<usize>,
    /// Platz in der Setlist, aus der gespielt wird.
    pub entry: Option<i64>,
}

type Play = Box<dyn Fn(Vec<Track>, Step)>;
type Command = fn(&Rc<LibraryView>);
type ShareSetlist = fn(&Rc<LibraryView>, i64, &str);

pub struct LibraryView {
    library: Rc<RefCell<Library>>,
    navigation: adw::NavigationView,
    toasts: adw::ToastOverlay,
    songs: SongList,
    setlists: gtk::ListBox,
    setlist_stack: gtk::Stack,
    song_stack: gtk::Stack,
    play: Play,
    /// Ein automatisches Backup läuft.
    backing_up: Cell<bool>,
    /// Wann das letzte automatische Backup zu Ende war, auch ohne Erfolg.
    backed_up: Cell<Option<Instant>>,
    /// Warum es nicht ging.
    backup_error: RefCell<Option<String>>,
    /// Der Fehler kam beim Spielen und ist noch nicht gemeldet.
    unreported: Cell<bool>,
}

impl LibraryView {
    /// `play` öffnet die Songs in der Notenansicht, beginnend an der Stelle.
    pub fn new(library: Rc<RefCell<Library>>, toasts: &adw::ToastOverlay, play: Play) -> Rc<Self> {
        let songs = SongList::new();
        let song_stack = with_placeholder(
            &songs.widget,
            "Noch keine Songs",
            "Mit dem Plus oben links importierst du PDFs.",
        );
        let setlists = boxed_list();
        let setlist_stack = with_placeholder(
            &column(&[setlists.upcast_ref()]),
            "Noch keine Setlists",
            "Mit dem Plus oben links legst du eine an.",
        );

        let pages = adw::ViewStack::new();
        pages.add_titled_with_icon(
            &song_stack,
            Some(SONGS),
            "Songs",
            "audio-x-generic-symbolic",
        );
        pages.add_titled_with_icon(
            &setlist_stack,
            Some(SETLISTS),
            "Setlists",
            "view-list-symbolic",
        );
        let header = adw::HeaderBar::builder()
            .title_widget(
                &adw::ViewSwitcher::builder()
                    .stack(&pages)
                    .policy(adw::ViewSwitcherPolicy::Wide)
                    .build(),
            )
            .build();
        let add = icon_button("list-add-symbolic", "PDFs importieren");
        header.pack_start(&add);
        header.pack_end(&dark_button());
        let (menu, items) = menu_button("open-menu-symbolic", "Menü");
        header.pack_end(&menu);
        pages.connect_visible_child_name_notify(glib::clone!(
            #[weak]
            add,
            move |pages| {
                let on_setlists = pages.visible_child_name().as_deref() == Some(SETLISTS);
                add.set_tooltip_text(Some(if on_setlists {
                    "Setlist anlegen"
                } else {
                    "PDFs importieren"
                }));
            }
        ));

        touch::connect_swipe(
            &pages,
            glib::clone!(
                #[weak]
                pages,
                move |left| pages.set_visible_child_name(if left { SETLISTS } else { SONGS })
            ),
        );

        let start = adw::ToolbarView::builder().content(&pages).build();
        start.add_top_bar(&header);
        let navigation = adw::NavigationView::new();
        navigation.add(&adw::NavigationPage::new(&start, "Bibliothek"));

        let this = Rc::new(Self {
            library,
            navigation,
            toasts: toasts.clone(),
            songs,
            setlists,
            setlist_stack,
            song_stack,
            play,
            backing_up: Cell::default(),
            backed_up: Cell::default(),
            backup_error: RefCell::default(),
            unreported: Cell::default(),
        });
        add.connect_clicked(glib::clone!(
            #[weak]
            this,
            move |_| if pages.visible_child_name().as_deref() == Some(SETLISTS) {
                this.ask_new_setlist();
            } else {
                this.choose_files();
            }
        ));
        // Anzahl der Songs kann sich in der Setlist geändert haben.
        this.navigation.connect_popped(glib::clone!(
            #[weak]
            this,
            move |_, _| this.refresh_setlists()
        ));
        let commands: [(_, Command); 4] = [
            ("Setlist aus Datei …", Self::add_shared_setlist),
            ("Backup speichern …", Self::save_backup),
            ("Backup einspielen …", Self::load_backup),
            ("Automatisches Backup …", Self::show_automatic_backup),
        ];
        for (label, command) in commands {
            items.append(&menu_item(
                &menu,
                label,
                glib::clone!(
                    #[weak]
                    this,
                    move || command(&this)
                ),
            ));
        }
        this.refresh_songs();
        this.refresh_setlists();
        this
    }

    pub fn widget(&self) -> &adw::NavigationView {
        &self.navigation
    }

    pub fn save_state(&self, state: &State) -> Result<(), String> {
        self.library.borrow().save_state(state)
    }

    fn toast(&self, message: &str) {
        show_toast(&self.toasts, message);
    }

    /// Meldet einen Fehler und liefert sonst das Ergebnis.
    fn check<T>(&self, result: Result<T, String>) -> Option<T> {
        result
            .inspect_err(|message| self.toast(&format!("Fehler in der Bibliothek: {message}")))
            .ok()
    }

    fn all_songs(&self) -> Vec<Song> {
        let songs = self.library.borrow().songs();
        self.check(songs).unwrap_or_default()
    }

    fn track(&self, song: &Song) -> Track {
        Track {
            title: song.title.clone(),
            info: song.info.summary(),
            source: Source {
                path: self.library.borrow().path(song),
                id: Some(song.id),
            },
            order: song.order.clone(),
            entry: None,
        }
    }

    /// Schlägt die Seite von vor dem Neustart auf, wenn es sie noch gibt.
    pub fn resume(self: &Rc<Self>, place: Place) {
        let Some(entry) = place.entry else {
            let songs = self.all_songs();
            if let Some(song) = songs.iter().find(|song| song.id == place.song) {
                self.play_song(song, place.index);
            }
            return;
        };
        let setlist = self.library.borrow().setlist_of(entry);
        let Some(setlist) = self.check(setlist).flatten() else {
            return;
        };
        let entries = self.library.borrow().entries(setlist.id);
        let entries = self.check(entries).unwrap_or_default();
        if let Some(song) = entries.iter().position(|other| other.id == entry) {
            // Zurück geht es dann wie vorher in die Setlist.
            self.open_setlist(setlist.id, &setlist.name);
            let index = place.index;
            self.play_setlist(setlist.id, Step { song, index });
        }
    }

    // Songs

    fn play_song(&self, song: &Song, index: usize) {
        (self.play)(vec![self.track(song)], Step { song: 0, index });
    }

    fn refresh_songs(self: &Rc<Self>) {
        let songs = self.all_songs();
        show_placeholder(&self.song_stack, songs.is_empty());
        self.songs.fill(songs, |song, row| {
            let edit = icon_button("document-edit-symbolic", "Song bearbeiten");
            edit.add_css_class("flat");
            edit.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[strong]
                song,
                move |_| this.edit_song(&song)
            ));
            row.add_suffix(&edit);
            row.connect_activated(glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[strong]
                song,
                move |_| this.play_song(&song, 0)
            ));
        });
    }

    fn edit_song(self: &Rc<Self>, song: &Song) {
        let title = adw::EntryRow::builder().title("Titel").build();
        title.set_text(&song.title);
        let artist = adw::EntryRow::builder().title("Interpret").build();
        artist.set_text(&song.artist);
        let pages = song.pages;
        let order = adw::EntryRow::builder()
            .title("Seitenfolge, z. B. 1-2-1-3")
            .input_purpose(gtk::InputPurpose::Number)
            .visible(pages > 1)
            .build();
        order.set_text(&page_order::text(&song.order, pages));
        let tonality = adw::EntryRow::builder().title("Tonart").build();
        tonality.set_text(&song.info.tonality);
        let tempo = adw::EntryRow::builder().title("Tempo, z. B. 120").build();
        tempo.set_text(&song.info.tempo);
        let note = adw::EntryRow::builder().title("Notiz").build();
        note.set_text(&song.info.note);
        order.connect_changed(move |order| {
            if page_order::parse(&order.text(), pages).is_some() {
                order.remove_css_class("error");
            } else {
                order.add_css_class("error");
            }
        });
        let old = song.clone();
        let delete = glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[strong]
            song,
            move || this.ask_delete_song(&song)
        );
        let dialog = self.ask(
            "Song bearbeiten",
            "Speichern",
            &[&title, &artist, &order, &tonality, &tempo, &note],
            Some(Box::new(delete)),
            move |values| is_filled(values) && page_order::parse(&values[2], pages).is_some(),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |values| {
                    let song = Song {
                        title: values[0].trim().into(),
                        artist: values[1].trim().into(),
                        order: page_order::parse(&values[2], pages).unwrap_or_default(),
                        info: Info {
                            tonality: values[3].trim().into(),
                            tempo: values[4].trim().into(),
                            note: values[5].trim().into(),
                        },
                        ..old.clone()
                    };
                    let result = this.library.borrow().update_song(&song);
                    this.check(result);
                    this.refresh_songs();
                    // Mit neuem Titel kann er woanders stehen.
                    focus_row(&this.songs.list, this.songs.place(song.id).unwrap_or(0));
                }
            ),
        );
        if pages > 1 {
            dialog.set_body(&format!(
                "Das PDF hat {pages} Seiten. Ohne Seitenfolge kommen alle nacheinander."
            ));
        }
    }

    fn ask_delete_song(self: &Rc<Self>, song: &Song) {
        let setlists = self.library.borrow().setlists_with(song.id);
        let Some(setlists) = self.check(setlists) else {
            return;
        };
        let copy = "Kopie und Anmerkungen in der App werden gelöscht, dein Original-PDF bleibt.";
        let body = match setlists {
            0 => copy.to_owned(),
            1 => format!("Der Song verschwindet auch aus 1 Setlist. {copy}"),
            count => format!("Der Song verschwindet auch aus {count} Setlists. {copy}"),
        };
        let id = song.id;
        self.confirm_delete(
            &song.title,
            &body,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    let place = this.songs.place(id).unwrap_or(0);
                    let result = this.library.borrow_mut().delete_song(id);
                    this.check(result);
                    this.refresh_songs();
                    focus_row(&this.songs.list, place);
                    this.refresh_setlists();
                }
            ),
        );
    }

    fn choose_files(self: &Rc<Self>) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("PDF-Dateien"));
        filter.add_mime_type("application/pdf");
        let dialog = gtk::FileDialog::builder()
            .title("PDFs importieren")
            .default_filter(&filter)
            .build();
        let parent = self.window();
        glib::spawn_future_local(glib::clone!(
            #[strong(rename_to = this)]
            self,
            async move {
                let files = dialog.open_multiple_future(parent.as_ref()).await;
                if let Some(files) = this.chosen(files) {
                    this.import(files.iter::<gio::File>().flatten().collect())
                        .await;
                }
            }
        ));
    }

    fn window(&self) -> Option<gtk::Window> {
        self.navigation.root().and_downcast()
    }

    /// Auswahl aus einem Dateidialog. `None`, wenn er abgebrochen wurde.
    fn chosen<T>(&self, result: Result<T, glib::Error>) -> Option<T> {
        result
            .inspect_err(|error| {
                if !error.matches(gtk::DialogError::Dismissed)
                    && !error.matches(gtk::DialogError::Cancelled)
                {
                    self.toast(error.message());
                }
            })
            .ok()
    }

    async fn import(self: &Rc<Self>, files: Vec<gio::File>) {
        let message = if files.len() == 1 {
            "PDF wird importiert …"
        } else {
            "PDFs werden importiert …"
        };
        // Ohne Sperre ließe sich derselbe Import gleich noch einmal starten.
        let mut waiting = self.show_waiting(message);
        let duplicates = self.find_duplicates(&files).await;
        let files = if duplicates.iter().any(Option::is_some) {
            waiting.force_close();
            let files = self.ask_duplicates(files, &duplicates).await;
            if files.is_empty() {
                return;
            }
            waiting = self.show_waiting(message);
            files
        } else {
            files
        };

        let mut imported = 0;
        let mut failed = Vec::new();
        for file in files {
            let folder = self.library.borrow().folder().to_owned();
            let name = file.basename().unwrap_or_default();
            let prepared =
                gio::spawn_blocking(move || library::prepare_import(&local_path(&file)?, &folder))
                    .await
                    .unwrap_or_else(|_| Err("Unerwarteter Fehler".into()));
            let result = prepared.and_then(|import| self.library.borrow_mut().add(import));
            match result {
                Ok(()) => imported += 1,
                Err(message) => failed.push(format!("{}: {message}", name.display())),
            }
        }
        waiting.force_close();
        match imported {
            0 => {}
            1 => self.toast("1 PDF importiert"),
            count => self.toast(&format!("{count} PDFs importiert")),
        }
        self.refresh_songs();
        if !failed.is_empty() {
            self.alert("Nicht importiert", &shortened(&failed, "\n"));
        }
    }

    /// Nennt zu jedem PDF, das es schon gibt, den Titel des Songs.
    async fn find_duplicates(&self, files: &[gio::File]) -> Vec<Option<String>> {
        // Dateien ohne lokalen Pfad meldet erst der Import.
        let paths = files.iter().map(|file| file.path().unwrap_or_default());
        let paths: Vec<_> = paths.collect();
        let (folder, songs) = {
            let library = self.library.borrow();
            let songs = library.songs().unwrap_or_default();
            (library.folder().to_owned(), songs)
        };
        gio::spawn_blocking(move || library::find_duplicates(&paths, &folder, &songs))
            .await
            .unwrap_or_default()
    }

    /// Fragt, was mit Duplikaten geschehen soll, und gibt die PDFs zurück, die
    /// importiert werden.
    async fn ask_duplicates(
        &self,
        files: Vec<gio::File>,
        duplicates: &[Option<String>],
    ) -> Vec<gio::File> {
        let titles: Vec<_> = duplicates.iter().flatten().collect();
        let quoted: Vec<_> = titles.iter().map(|title| format!("„{title}“")).collect();
        let list = shortened(&quoted, ", ");
        let (all, known) = (files.len(), titles.len());
        let some_new = known < all;
        let (heading, body) = if some_new {
            let are = if known == 1 {
                "ist 1 ein Duplikat"
            } else {
                &format!("sind {known} Duplikate")
            };
            (
                "Welche PDFs importieren?".to_owned(),
                format!("Von {all} PDFs {are}: {list}."),
            )
        } else if all == 1 {
            let name = library::title_of(&files[0].basename().unwrap_or_default());
            (
                format!("„{name}“ noch einmal importieren?"),
                format!("Das PDF ist schon als {list} in der Bibliothek."),
            )
        } else {
            (
                format!("{all} PDFs noch einmal importieren?"),
                format!("Schon in der Bibliothek: {list}."),
            )
        };

        let dialog = adw::AlertDialog::builder()
            .heading(heading)
            .body(body)
            .default_response(CANCEL)
            .close_response(CANCEL)
            .build();
        if some_new {
            dialog.add_responses(&[
                (CANCEL, "Keine importieren"),
                (ALL, "Alle importieren"),
                (NEW, "Nur neue importieren"),
            ]);
            dialog.set_response_appearance(NEW, adw::ResponseAppearance::Suggested);
            dialog.set_default_response(Some(NEW));
        } else {
            dialog.add_responses(&[(CANCEL, "Abbrechen"), (ALL, "Trotzdem importieren")]);
        }
        let response = dialog.choose_future(Some(&self.navigation)).await;
        match response.as_str() {
            ALL => files,
            NEW => {
                let files = files.into_iter().zip(duplicates);
                files
                    .filter_map(|(file, title)| title.is_none().then_some(file))
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    // Setlists

    fn refresh_setlists(self: &Rc<Self>) {
        let setlists = self.library.borrow().setlists();
        let setlists = self.check(setlists).unwrap_or_default();
        show_placeholder(&self.setlist_stack, setlists.is_empty());
        self.setlists.remove_all();
        for setlist in setlists {
            let row = song_row(&setlist.name, &count(setlist.songs, "Song"));
            row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            row.connect_activated(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| this.open_setlist(setlist.id, &setlist.name)
            ));
            self.setlists.append(&row);
        }
    }

    fn ask_new_setlist(self: &Rc<Self>) {
        let name = adw::EntryRow::builder().title("Name").build();
        self.ask(
            "Neue Setlist",
            "Anlegen",
            &[&name],
            None,
            is_filled,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |values| {
                    let result = this.library.borrow().create_setlist(values[0].trim());
                    this.check(result);
                    this.refresh_setlists();
                }
            ),
        );
    }

    fn open_setlist(self: &Rc<Self>, id: i64, name: &str) {
        let list = boxed_list();
        let scroller = column(&[list.upcast_ref()]);
        let content = with_placeholder(
            &scroller,
            "Noch keine Songs in der Setlist",
            "Mit dem Plus oben fügst du Songs hinzu.",
        );
        let header = adw::HeaderBar::new();
        let play = icon_button("media-playback-start-symbolic", "Von vorn spielen");
        let add = icon_button("list-add-symbolic", "Songs hinzufügen");
        let delete = icon_button("user-trash-symbolic", "Setlist löschen");
        header.pack_end(&play);
        header.pack_end(&add);
        header.pack_end(&delete);
        let (share, items) = menu_button("document-send-symbolic", "Weitergeben");
        header.pack_end(&share);
        let kinds: [(_, ShareSetlist); 2] = [
            ("Als Datei für diese App …", Self::share_setlist),
            ("Als PDF mit Anmerkungen …", Self::share_setlist_pdf),
        ];
        for (label, command) in kinds {
            let title = name.to_owned();
            items.append(&menu_item(
                &share,
                label,
                glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move || command(&this, id, &title)
                ),
            ));
        }
        let view = adw::ToolbarView::builder().content(&content).build();
        view.add_top_bar(&header);

        let page = Rc::new(SetlistPage {
            id,
            list,
            content,
            play,
            share,
            removed: Cell::new(None),
        });
        page.play.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.play_setlist(id, Step::default())
        ));
        // Der Knopf hält die Seite am Leben, bis sie geschlossen wird.
        add.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[strong]
            page,
            move |_| this.pick_songs(&page)
        ));
        reorder::connect(
            &page.list,
            &scroller,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                page,
                move |from, to| this.move_entry(&page, from, to)
            ),
        );
        let title = name.to_owned();
        delete.connect_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.ask_delete_setlist(id, &title)
        ));
        self.refresh_entries(&page);
        self.navigation.push(&adw::NavigationPage::new(&view, name));
    }

    fn ask_delete_setlist(self: &Rc<Self>, id: i64, name: &str) {
        self.confirm_delete(
            name,
            "Die Songs bleiben in der Bibliothek.",
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    let result = this.library.borrow_mut().delete_setlist(id);
                    if this.check(result).is_some() {
                        // Zurück zur Übersicht, die sich dabei aktualisiert.
                        this.navigation.pop();
                    }
                }
            ),
        );
    }

    fn refresh_entries(self: &Rc<Self>, page: &Rc<SetlistPage>) {
        let entries = self.library.borrow().entries(page.id);
        let entries = self.check(entries).unwrap_or_default();
        show_placeholder(&page.content, entries.is_empty());
        page.play.set_sensitive(!entries.is_empty());
        page.share.set_sensitive(!entries.is_empty());
        page.list.remove_all();
        let last = entries.len().saturating_sub(1);
        for (index, entry) in entries.iter().enumerate() {
            let row = song_row(
                &format!("{}. {}", index + 1, entry.song.title),
                &entry.song.artist,
            );
            row.add_prefix(&reorder::grip());
            let id = entry.id;
            let setlist = page.id;
            let up = icon_button("go-up-symbolic", "Nach oben");
            up.set_sensitive(index > 0);
            up.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                page,
                move |_| this.move_entry(&page, index, index - 1)
            ));
            let down = icon_button("go-down-symbolic", "Nach unten");
            down.set_sensitive(index < last);
            down.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                page,
                move |_| this.move_entry(&page, index, index + 1)
            ));
            let remove = icon_button("list-remove-symbolic", "Aus der Setlist nehmen");
            remove.connect_clicked(glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                page,
                move |_| {
                    // Beim doppelten Tippen liegt schon der nächste Song unter dem Finger.
                    let now = Instant::now();
                    let last = page.removed.replace(Some(now));
                    if last.is_some_and(|last| now - last < DOUBLE_TAP) {
                        return;
                    }
                    let result = this.library.borrow().remove_entry(id);
                    this.check(result);
                    this.refresh_entries(&page);
                    focus_row(&page.list, index);
                }
            ));
            for button in [&up, &down, &remove] {
                button.add_css_class("flat");
                row.add_suffix(button);
            }
            row.connect_activated(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    let start = Step {
                        song: index,
                        index: 0,
                    };
                    this.play_setlist(setlist, start);
                }
            ));
            page.list.append(&row);
        }
    }

    fn move_entry(self: &Rc<Self>, page: &Rc<SetlistPage>, from: usize, to: usize) {
        let result = self.library.borrow_mut().move_entry(page.id, from, to);
        self.check(result);
        self.refresh_entries(page);
        focus_row(&page.list, to);
    }

    fn play_setlist(&self, id: i64, start: Step) {
        let entries = self.library.borrow().entries(id);
        let tracks: Vec<_> = self
            .check(entries)
            .unwrap_or_default()
            .iter()
            .map(|entry| Track {
                entry: Some(entry.id),
                ..self.track(&entry.song)
            })
            .collect();
        (self.play)(tracks, start);
    }

    /// Auswahl mit Suche. Bleibt offen, damit mehrere Songs schnell gehen.
    fn pick_songs(self: &Rc<Self>, page: &Rc<SetlistPage>) {
        let entries = self.library.borrow().entries(page.id);
        let entries = self.check(entries).unwrap_or_default();
        let songs = SongList::new();
        songs.fill(self.all_songs(), |song, row| {
            // Häkchen an allem, was schon in der Setlist steht.
            let added = gtk::Image::from_icon_name("object-select-symbolic");
            added.set_visible(entries.iter().any(|entry| entry.song.id == song.id));
            row.add_suffix(&added);
            row.connect_activated(glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[strong]
                page,
                #[strong]
                song,
                move |_| this.add_to_setlist(&page, &song, &added)
            ));
        });
        list_dialog("Songs hinzufügen", &songs.widget).present(Some(&self.navigation));
    }

    /// Fragt nach, wenn der Song schon in der Setlist steht.
    fn add_to_setlist(self: &Rc<Self>, page: &Rc<SetlistPage>, song: &Song, added: &gtk::Image) {
        let entries = self.library.borrow().entries(page.id);
        let Some(entries) = self.check(entries) else {
            return;
        };
        let places: Vec<String> = (1..)
            .zip(&entries)
            .filter(|(_, entry)| entry.song.id == song.id)
            .map(|(place, _): (usize, _)| place.to_string())
            .collect();
        let id = song.id;
        let add = glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[strong]
            page,
            #[strong]
            added,
            move || {
                let result = this.library.borrow().add_entry(page.id, id);
                if this.check(result).is_some() {
                    added.set_visible(true);
                }
                this.refresh_entries(&page);
            }
        );
        if places.is_empty() {
            return add();
        }
        let dialog = self.confirm(
            &format!("„{}“ noch einmal hinzufügen?", song.title),
            &format!("Der Song steht schon auf Platz {}.", places.join(", ")),
            "Trotzdem hinzufügen",
            add,
        );
        // Hier geht nichts verloren.
        dialog.set_response_appearance(DELETE, adw::ResponseAppearance::Default);
    }

    // Weitergeben

    fn share_setlist(self: &Rc<Self>, id: i64, name: &str) {
        self.save_as(
            "Setlist weitergeben",
            share::file_name(&format!("Setlist {name}"), "tar"),
            "Setlist wird gespeichert …",
            "Setlist gespeichert",
            move |data, target| share::save_setlist(data, id, target),
        );
    }

    fn share_setlist_pdf(self: &Rc<Self>, id: i64, name: &str) {
        let entries = self.library.borrow().entries(id);
        let Some(entries) = self.check(entries) else {
            return;
        };
        let songs = entries.iter().map(|entry| entry.song.id).collect();
        self.share_pdf(songs, name);
    }

    /// Fragt nach dem Ort und schreibt die Songs samt Anmerkungen in ein PDF.
    pub fn share_pdf(self: &Rc<Self>, songs: Vec<i64>, title: &str) {
        self.save_as(
            "Als PDF weitergeben",
            share::file_name(title, "pdf"),
            "PDF wird geschrieben …",
            "PDF gespeichert",
            move |data, target| share::save_pdf(data, &songs, target),
        );
    }

    fn add_shared_setlist(self: &Rc<Self>) {
        self.open_archive(
            "Setlist aus Datei",
            "Setlist wird gelesen …",
            share::read_setlist,
            |this, shared| {
                let added = shared.add_to(&mut this.library.borrow_mut());
                match added {
                    Ok(added) => {
                        let mut message =
                            format!("„{}“ mit {}", added.setlist, count(added.songs, "Song"));
                        if added.known > 0 {
                            message += &format!(", davon {} schon vorhanden", added.known);
                        }
                        this.toast(&message);
                    }
                    Err(message) => this.alert("Setlist nicht hinzugefügt", &message),
                }
                this.refresh_songs();
                this.refresh_setlists();
            },
        );
    }

    /// Fragt nach einem Ort zum Speichern und schreibt dort im Hintergrund.
    fn save_as(
        self: &Rc<Self>,
        title: &str,
        name: PathBuf,
        waiting: &'static str,
        saved: &'static str,
        write: impl FnOnce(&Path, &Path) -> Result<(), String> + Send + 'static,
    ) {
        let dialog = gtk::FileDialog::builder()
            .title(title)
            .initial_name(name.to_string_lossy())
            .build();
        let parent = self.window();
        glib::spawn_future_local(glib::clone!(
            #[strong(rename_to = this)]
            self,
            async move {
                let Some(file) = this.chosen(dialog.save_future(parent.as_ref()).await) else {
                    return;
                };
                let data = this.library.borrow().data().to_owned();
                let written = this
                    .wait(waiting, move || write(&data, &local_path(&file)?))
                    .await;
                match written {
                    Ok(()) => this.toast(saved),
                    Err(message) => this.alert("Nicht gespeichert", &message),
                }
            }
        ));
    }

    /// Fragt nach einem Archiv dieser App, liest es im Hintergrund mit `read` und
    /// gibt es dann an `done`.
    fn open_archive<T: Send + 'static>(
        self: &Rc<Self>,
        title: &str,
        waiting: &'static str,
        read: fn(&Path, &Path) -> Result<T, String>,
        done: impl FnOnce(&Rc<Self>, T) + 'static,
    ) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Archive (*.tar)"));
        filter.add_pattern("*.tar");
        let dialog = gtk::FileDialog::builder()
            .title(title)
            .default_filter(&filter)
            .build();
        let parent = self.window();
        glib::spawn_future_local(glib::clone!(
            #[strong(rename_to = this)]
            self,
            async move {
                let Some(file) = this.chosen(dialog.open_future(parent.as_ref()).await) else {
                    return;
                };
                let data = this.library.borrow().data().to_owned();
                let content = this
                    .wait(waiting, move || read(&data, &local_path(&file)?))
                    .await;
                match content {
                    Ok(content) => done(&this, content),
                    Err(message) => this.alert("Datei nicht verwendbar", &message),
                }
            }
        ));
    }

    // Backup

    fn save_backup(self: &Rc<Self>) {
        let today = glib::DateTime::now_local().and_then(|now| now.format("%Y-%m-%d"));
        let name = today.map_or("Noten-Backup.tar".into(), |today| {
            format!("Noten-Backup {today}.tar")
        });
        self.save_as(
            "Backup speichern",
            name.into(),
            "Backup wird gespeichert …",
            "Backup gespeichert",
            backup::save,
        );
    }

    fn load_backup(self: &Rc<Self>) {
        self.open_archive(
            "Backup einspielen",
            "Backup wird geprüft …",
            backup::read,
            Self::ask_replace,
        );
    }

    /// Verworfen wird das Backup mit dem Dialog.
    fn ask_replace(self: &Rc<Self>, backup: backup::Backup) {
        let songs = self.all_songs().len();
        let setlists = self.library.borrow().setlists();
        let setlists = self.check(setlists).unwrap_or_default().len();
        let body = format!(
            "Im Backup sind {} und {}. Es ersetzt deine jetzige Bibliothek mit {} und {} samt allen Anmerkungen. Das lässt sich nicht rückgängig machen.",
            count(backup.songs, "Song"),
            count(backup.setlists, "Setlist"),
            count(songs, "Song"),
            count(setlists, "Setlist"),
        );
        self.confirm(
            "Bibliothek ersetzen?",
            &body,
            "Ersetzen",
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    let replaced = this.library.borrow_mut().replace(backup.folder());
                    match replaced {
                        Ok(()) => this.toast("Backup eingespielt"),
                        Err(message) => this.alert("Backup nicht eingespielt", &message),
                    }
                    this.refresh_songs();
                    this.refresh_setlists();
                }
            ),
        );
    }

    /// Zeigt, wohin die App von selbst sichert, und lässt das ändern.
    fn show_automatic_backup(self: &Rc<Self>) {
        let automatic = Automatic::load(self.library.borrow().data());
        let error = self.backup_error.borrow();
        let body = if let Some(Automatic { folder, last }) = &automatic {
            let last = last
                .and_then(|last| glib::DateTime::from_unix_local(last).ok())
                .and_then(|last| last.format("%-d.%-m.%Y").ok());
            let mut body = format!(
                "Einmal pro Woche nach:\n{}\n\nLetztes Backup: {}",
                folder.display(),
                last.as_deref().unwrap_or("noch keins")
            );
            if self.backing_up.get() {
                body += "\nGerade läuft eins.";
            } else if let Some(error) = error.as_deref() {
                body += &format!("\n\nBeim letzten Mal ging es nicht: {error}");
            }
            body
        } else {
            "Die App sichert einmal pro Woche von selbst Songs, Setlists, Anmerkungen und PDFs in einen Ordner. Die letzten drei Backups bleiben erhalten.\n\nAm besten liegt der Ordner nicht auf diesem Gerät, sondern zum Beispiel auf einem USB-Stick.".to_owned()
        };
        let dialog = adw::AlertDialog::builder()
            .heading("Automatisches Backup")
            .body(body)
            .default_response(CANCEL)
            .close_response(CANCEL)
            .build();
        if automatic.is_some() {
            dialog.add_responses(&[
                (CANCEL, "Schließen"),
                (DELETE, "Ausschalten"),
                (FOLDER, "Anderer Ordner …"),
            ]);
            if error.is_some() && !self.backing_up.get() {
                dialog.add_response(RETRY, "Noch einmal versuchen");
            }
        } else {
            dialog.add_responses(&[(CANCEL, "Abbrechen"), (FOLDER, "Ordner wählen …")]);
            dialog.set_response_appearance(FOLDER, adw::ResponseAppearance::Suggested);
        }
        dialog.connect_response(
            None,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_, response| match response {
                    FOLDER => this.choose_backup_folder(),
                    RETRY => {
                        this.backed_up.set(None);
                        this.back_up_if_due();
                    }
                    DELETE => {
                        let result = Automatic::turn_off(this.library.borrow().data());
                        if this.check(result).is_some() {
                            this.backup_error.take();
                            this.toast("Automatisches Backup ausgeschaltet");
                        }
                    }
                    _ => {}
                }
            ),
        );
        dialog.present(Some(&self.navigation));
    }

    /// Ein neuer Ordner bekommt gleich das erste Backup. So zeigt sich, ob es geht.
    fn choose_backup_folder(self: &Rc<Self>) {
        let dialog = gtk::FileDialog::builder()
            .title("Ordner für Backups")
            .accept_label("Auswählen")
            .build();
        let parent = self.window();
        glib::spawn_future_local(glib::clone!(
            #[strong(rename_to = this)]
            self,
            async move {
                let chosen = dialog.select_folder_future(parent.as_ref()).await;
                if let Some(folder) = this.chosen(chosen) {
                    this.set_backup_folder(&folder);
                }
            }
        ));
    }

    fn set_backup_folder(self: &Rc<Self>, folder: &gio::File) {
        let stored = local_path(folder).and_then(|folder| {
            let last = None;
            Automatic { folder, last }.store(self.library.borrow().data())
        });
        if let Err(message) = stored {
            return self.alert("Ordner nicht verwendbar", &message);
        }
        self.backup_error.take();
        self.backed_up.set(None);
        if self.all_songs().is_empty() {
            self.toast("Gesichert wird, sobald es Songs gibt");
        }
        self.back_up_if_due();
    }

    /// Sichert im Hintergrund, wenn das letzte automatische Backup eine Woche her
    /// ist. Nur aufrufen, wenn die Bibliothek zu sehen und kein Dialog offen ist.
    pub fn back_up_if_due(self: &Rc<Self>) {
        if self.unreported.take() {
            self.report_backup_error();
        }
        let data = self.library.borrow().data().to_owned();
        let Some(automatic) = Automatic::load(&data) else {
            return;
        };
        let now = glib::DateTime::now_local().ok();
        let Some((now, today)) =
            now.and_then(|now| Some((now.to_unix(), now.format("%Y-%m-%d").ok()?)))
        else {
            return;
        };
        let paused = self
            .backed_up
            .get()
            .is_some_and(|last| last.elapsed() < PAUSE);
        // Eine leere Bibliothek soll keine guten Backups verdrängen.
        if self.backing_up.get() || paused || !automatic.is_due(now) || self.all_songs().is_empty()
        {
            return;
        }
        self.backing_up.set(true);
        glib::spawn_future_local(glib::clone!(
            #[strong(rename_to = this)]
            self,
            async move {
                let folder = automatic.folder.clone();
                let from = data.clone();
                let result =
                    gio::spawn_blocking(move || backup::save_automatic(&from, &folder, &today))
                        .await
                        .unwrap_or_else(|_| Err("Unerwarteter Fehler".into()));
                this.backing_up.set(false);
                // Inzwischen kann ein anderer Ordner eingestellt sein.
                if Automatic::load(&data).as_ref() == Some(&automatic) {
                    this.backed_up.set(Some(Instant::now()));
                    let last = Some(now);
                    let result = result.and_then(|()| Automatic { last, ..automatic }.store(&data));
                    this.finish_backup(result);
                }
                // Für den anderen Ordner. Beim Spielen hat das Zeit bis danach.
                if this.navigation.is_mapped() {
                    this.back_up_if_due();
                }
            }
        ));
    }

    /// Beim Spielen stört keine Meldung. Ein Fehler erscheint erst danach.
    fn finish_backup(self: &Rc<Self>, result: Result<(), String>) {
        let visible = self.navigation.is_mapped();
        let error = result.err();
        let failed = error.is_some();
        self.backup_error.replace(error);
        if !visible {
            self.unreported.set(failed);
        } else if failed {
            self.report_backup_error();
        } else {
            self.toast("Automatisches Backup gespeichert");
        }
    }

    fn report_backup_error(self: &Rc<Self>) {
        let toast = adw::Toast::builder()
            .title("Automatisches Backup nicht gespeichert")
            .button_label("Anzeigen")
            .timeout(10)
            .build();
        toast.connect_button_clicked(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.show_automatic_backup()
        ));
        self.toasts.add_toast(toast);
    }

    /// Arbeitet im Hintergrund und sperrt so lange die Bedienung.
    async fn wait<T: Send + 'static>(
        &self,
        message: &str,
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let dialog = self.show_waiting(message);
        // Beide benutzen denselben Zwischenordner.
        while self.backing_up.get() {
            glib::timeout_future(Duration::from_millis(100)).await;
        }
        let result = gio::spawn_blocking(work)
            .await
            .unwrap_or_else(|_| Err("Unerwarteter Fehler".into()));
        dialog.force_close();
        result
    }

    /// Sperrt die Bedienung, bis der Dialog mit `force_close` zugeht.
    fn show_waiting(&self, message: &str) -> adw::Dialog {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .margin_top(36)
            .margin_bottom(36)
            .margin_start(36)
            .margin_end(36)
            .build();
        content.append(
            &gtk::Spinner::builder()
                .spinning(true)
                .height_request(32)
                .build(),
        );
        content.append(&gtk::Label::new(Some(message)));
        let dialog = adw::Dialog::builder()
            .can_close(false)
            .child(&content)
            .build();
        dialog.present(Some(&self.navigation));
        dialog
    }

    /// Für Fehler, die niemand übersehen darf.
    fn alert(&self, heading: &str, body: &str) {
        let dialog = adw::AlertDialog::new(Some(heading), Some(body));
        dialog.add_response(CANCEL, "OK");
        dialog.present(Some(&self.navigation));
    }

    /// Rückfrage vor dem Löschen.
    fn confirm_delete(&self, name: &str, body: &str, done: impl Fn() + 'static) {
        self.confirm(&format!("„{name}“ löschen?"), body, "Löschen", done);
    }

    /// Rückfrage, bevor etwas verloren geht. Eingabetaste und Schließen brechen ab.
    fn confirm(
        &self,
        heading: &str,
        body: &str,
        action: &str,
        done: impl Fn() + 'static,
    ) -> adw::AlertDialog {
        let dialog = adw::AlertDialog::builder()
            .heading(heading)
            .body(body)
            .default_response(CANCEL)
            .close_response(CANCEL)
            .build();
        dialog.add_responses(&[(CANCEL, "Abbrechen"), (DELETE, action)]);
        dialog.set_response_appearance(DELETE, adw::ResponseAppearance::Destructive);
        dialog.connect_response(Some(DELETE), move |_, _| done());
        dialog.present(Some(&self.navigation));
        dialog
    }

    /// Dialog mit Textfeldern. Das erste darf nicht leer sein. Mit `delete`
    /// gibt es zusätzlich einen Knopf zum Löschen.
    fn ask(
        &self,
        heading: &str,
        confirm: &str,
        fields: &[&adw::EntryRow],
        delete: Option<Box<dyn Fn()>>,
        valid: impl Fn(&[glib::GString]) -> bool + 'static,
        done: impl Fn(&[glib::GString]) + 'static,
    ) -> adw::AlertDialog {
        let list = boxed_list();
        for field in fields {
            field.set_activates_default(true);
            list.append(*field);
        }
        let dialog = adw::AlertDialog::builder()
            .heading(heading)
            .extra_child(&list)
            .default_response(CONFIRM)
            .close_response(CANCEL)
            .build();
        // Knöpfe nebeneinander, wo es geht. Gestapelt bleibt bei stark vergrößerter
        // Anzeige im Querformat kaum Platz für die Felder. Gibt es ab libadwaita 1.6.
        const WIDE: &str = "prefer-wide-layout";
        if dialog.find_property(WIDE).is_some() {
            dialog.set_property(WIDE, true);
        }
        if let Some(delete) = delete {
            dialog.add_response(DELETE, "Löschen");
            dialog.set_response_appearance(DELETE, adw::ResponseAppearance::Destructive);
            dialog.connect_response(Some(DELETE), move |_, _| delete());
        }
        dialog.add_responses(&[(CANCEL, "Abbrechen"), (CONFIRM, confirm)]);
        dialog.set_response_appearance(CONFIRM, adw::ResponseAppearance::Suggested);

        let weak: Vec<_> = fields.iter().map(|field| field.downgrade()).collect();
        let values = move || -> Vec<_> {
            let text = |field: &glib::WeakRef<adw::EntryRow>| Some(field.upgrade()?.text());
            weak.iter()
                .map(|field| text(field).unwrap_or_default())
                .collect()
        };
        let check = Rc::new(glib::clone!(
            #[weak]
            dialog,
            #[strong]
            values,
            move || dialog.set_response_enabled(CONFIRM, valid(&values()))
        ));
        check();
        for field in fields {
            let check = check.clone();
            field.connect_changed(move |_| check());
        }
        dialog.connect_response(Some(CONFIRM), move |_, _| done(&values()));
        dialog.present(Some(&self.navigation));
        fields[0].grab_focus();
        dialog
    }
}

struct SetlistPage {
    id: i64,
    list: gtk::ListBox,
    content: gtk::Stack,
    play: gtk::Button,
    share: gtk::MenuButton,
    /// Wann zuletzt ein Song herausgenommen wurde.
    removed: Cell<Option<Instant>>,
}

/// Setzt den Fokus in einer neu gefüllten Liste dorthin, wo gerade geändert
/// wurde. Sonst springt sie an den Anfang.
fn focus_row(list: &gtk::ListBox, index: usize) {
    let row = |index: usize| list.row_at_index(index.try_into().ok()?);
    let Some(row) = row(index).or_else(|| row(index.checked_sub(1)?)) else {
        return;
    };
    let viewport = list.ancestor(gtk::Viewport::static_type());
    let viewport = viewport.and_downcast::<gtk::Viewport>();
    // Die neue Zeile hat noch keinen Platz, zu dem GTK scrollen könnte.
    let scroll = |on| {
        if let Some(viewport) = &viewport {
            viewport.set_scroll_to_focus(on);
        }
    };
    scroll(false);
    row.grab_focus();
    scroll(true);
}

/// Songliste mit Suchfeld.
struct SongList {
    widget: gtk::ScrolledWindow,
    list: gtk::ListBox,
    search: gtk::SearchEntry,
    songs: Rc<RefCell<Vec<Song>>>,
}

impl SongList {
    fn new() -> Self {
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Titel oder Interpret suchen")
            .height_request(TOUCH)
            .build();
        let list = boxed_list();
        list.set_placeholder(Some(
            &gtk::Label::builder()
                .label("Nichts gefunden")
                .margin_top(18)
                .margin_bottom(18)
                .css_classes(["dim-label"])
                .build(),
        ));
        let songs = Rc::new(RefCell::new(Vec::<Song>::new()));
        list.set_filter_func(glib::clone!(
            #[strong]
            songs,
            #[weak]
            search,
            #[upgrade_or]
            true,
            move |row| {
                usize::try_from(row.index())
                    .ok()
                    .and_then(|index| Some(songs.borrow().get(index)?.matches(&search.text())))
                    .unwrap_or(true)
            }
        ));
        search.connect_search_changed(glib::clone!(
            #[weak]
            list,
            move |_| list.invalidate_filter()
        ));
        Self {
            widget: column(&[search.upcast_ref(), list.upcast_ref()]),
            list,
            search,
            songs,
        }
    }

    fn place(&self, id: i64) -> Option<usize> {
        self.songs.borrow().iter().position(|song| song.id == id)
    }

    fn fill(&self, songs: Vec<Song>, decorate: impl Fn(&Song, &adw::ActionRow)) {
        // `remove_all` würde auch „Nichts gefunden“ entfernen.
        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row);
        }
        self.search.set_visible(!songs.is_empty());
        // Vor dem Füllen setzen: Der Filter läuft schon beim Anhängen.
        self.songs.replace(songs);
        let songs = self.songs.borrow().clone();
        for song in &songs {
            let row = song_row(&song.title, &song.artist);
            decorate(song, &row);
            self.list.append(&row);
        }
    }
}

/// Aufzählung, die auch bei vielen Einträgen kurz bleibt.
fn shortened(entries: &[String], separator: &str) -> String {
    const MOST: usize = 5;
    let shown = entries[..entries.len().min(MOST)].join(separator);
    match entries.len().saturating_sub(MOST) {
        0 => shown,
        more => format!("{shown} und {more} weitere"),
    }
}

/// Das erste Feld eines Dialogs ist ausgefüllt.
fn is_filled(values: &[glib::GString]) -> bool {
    !values[0].trim().is_empty()
}

/// „1 Song“, „2 Songs“.
fn count(number: usize, name: &str) -> String {
    let plural = if number == 1 { "" } else { "s" };
    format!("{number} {name}{plural}")
}

fn local_path(file: &gio::File) -> Result<PathBuf, String> {
    file.path().ok_or_else(|| "Keine lokale Datei".into())
}

pub fn show_toast(toasts: &adw::ToastOverlay, message: &str) -> adw::Toast {
    let toast = adw::Toast::new(message);
    toast.set_use_markup(false);
    toasts.add_toast(toast.clone());
    toast
}

pub fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .width_request(TOUCH)
        .height_request(TOUCH)
        .build()
}

/// Knopf, der eine Einstellung des Fensters an- und ausschaltet.
pub fn switch_button(icon: &str, tooltip: &str, action: &str) -> gtk::ToggleButton {
    gtk::ToggleButton::builder()
        .icon_name(icon)
        .tooltip_text(tooltip)
        .action_name(action)
        .valign(gtk::Align::Center)
        .width_request(TOUCH)
        .height_request(TOUCH)
        .css_classes(["flat"])
        .build()
}

/// Knopf mit einem Menü, das noch leer ist.
pub fn menu_button(icon: &str, tooltip: &str) -> (gtk::MenuButton, gtk::Box) {
    let items = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let menu = gtk::MenuButton::builder()
        .icon_name(icon)
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .width_request(TOUCH)
        .height_request(TOUCH)
        .popover(&gtk::Popover::builder().child(&items).build())
        .build();
    (menu, items)
}

pub fn menu_item(menu: &gtk::MenuButton, label: &str, command: impl Fn() + 'static) -> gtk::Button {
    let item = gtk::Button::builder()
        .child(&gtk::Label::builder().label(label).xalign(0.0).build())
        .height_request(TOUCH)
        .css_classes(["flat"])
        .build();
    item.connect_clicked(glib::clone!(
        #[weak]
        menu,
        move |_| {
            menu.popdown();
            command();
        }
    ));
    item
}

pub fn dark_button() -> gtk::ToggleButton {
    switch_button("weather-clear-night-symbolic", "Dunkelmodus", "win.dark")
}

/// Dialog mit einer langen Liste.
pub fn list_dialog(title: &str, content: &gtk::ScrolledWindow) -> adw::Dialog {
    let view = adw::ToolbarView::builder().content(content).build();
    view.add_top_bar(&adw::HeaderBar::new());
    adw::Dialog::builder()
        .title(title)
        .content_width(480)
        .content_height(720)
        .child(&view)
        .build()
}

pub fn song_row(title: &str, subtitle: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().activatable(true).build();
    // Markup vor dem Text abschalten, sonst scheitern Titel mit „&“.
    row.set_use_markup(false);
    row.set_title(title);
    row.set_subtitle(subtitle);
    row
}

pub fn boxed_list() -> gtk::ListBox {
    gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .valign(gtk::Align::Start)
        .build()
}

pub fn column(children: &[&gtk::Widget]) -> gtk::ScrolledWindow {
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(12)
        .margin_end(12)
        .build();
    for child in children {
        column.append(*child);
    }
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(
            &adw::Clamp::builder()
                .maximum_size(720)
                .child(&column)
                .build(),
        )
        .build()
}

fn with_placeholder(content: &gtk::ScrolledWindow, title: &str, hint: &str) -> gtk::Stack {
    let stack = gtk::Stack::new();
    stack.add_named(content, Some("content"));
    stack.add_named(
        &adw::StatusPage::builder()
            .icon_name("view-list-symbolic")
            .title(title)
            .description(hint)
            .build(),
        Some("empty"),
    );
    stack
}

fn show_placeholder(stack: &gtk::Stack, empty: bool) {
    stack.set_visible_child_name(if empty { "empty" } else { "content" });
}

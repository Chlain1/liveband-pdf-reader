//! Hauptfenster: Startseite und Notenansicht.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::score_view::{Notice, ScoreView};

const START: &str = "start";
const SCORE: &str = "score";

pub struct Window {
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    stack: gtk::Stack,
    bars: adw::ToolbarView,
    title: adw::WindowTitle,
    view: ScoreView,
    /// Im Entwicklungsmodus bleibt das Fenster ein Fenster.
    dev: bool,
}

impl Window {
    pub fn new(app: &adw::Application, dev: bool) -> Rc<Self> {
        let view = ScoreView::new(dev);
        let title = adw::WindowTitle::new("", "");

        let back = gtk::Button::builder()
            .icon_name("go-previous-symbolic")
            .tooltip_text("Noten schließen")
            .width_request(44)
            .height_request(44)
            .build();
        let header = adw::HeaderBar::builder().title_widget(&title).build();
        header.pack_start(&back);

        // Die Leiste liegt über den Noten, damit die Seite nie springt.
        let bars = adw::ToolbarView::builder()
            .content(&view)
            .extend_content_to_top_edge(true)
            .top_bar_style(adw::ToolbarStyle::Raised)
            .build();
        bars.add_top_bar(&header);

        let open = gtk::Button::builder()
            .label("PDF öffnen")
            .height_request(44)
            .halign(gtk::Align::Center)
            .css_classes(["pill", "suggested-action"])
            .build();
        let start = adw::ToolbarView::builder()
            .content(
                &adw::StatusPage::builder()
                    .icon_name("document-open-symbolic")
                    .title("Keine Noten geöffnet")
                    .child(&open)
                    .build(),
            )
            .build();
        start.add_top_bar(&adw::HeaderBar::new());

        let stack = gtk::Stack::new();
        stack.add_named(&start, Some(START));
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
            view,
            dev,
        });

        open.connect_clicked(glib::clone!(
            #[weak]
            this,
            move |_| this.choose_file()
        ));
        back.connect_clicked(glib::clone!(
            #[weak]
            this,
            move |_| this.close_score()
        ));
        this.view.set_listener(glib::clone!(
            #[weak]
            this,
            move |notice| this.handle(notice)
        ));
        this.add_tap();
        this.add_keys();
        this
    }

    pub fn present(&self) {
        self.window.present();
    }

    pub fn open(&self, path: &Path) {
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        self.title.set_title(&name);
        self.title.set_subtitle("");
        self.view.open(path.to_owned());
    }

    fn close_score(&self) {
        self.view.close();
        self.stack.set_visible_child_name(START);
        if !self.dev {
            self.window.unfullscreen();
        }
    }

    fn handle(&self, notice: Notice) {
        match notice {
            Notice::Opened => {
                self.update_position();
                self.bars.set_reveal_top_bars(true);
                self.stack.set_visible_child_name(SCORE);
                if !self.dev {
                    self.window.fullscreen();
                }
            }
            Notice::PageChanged => {
                self.update_position();
                self.bars.set_reveal_top_bars(false);
            }
            Notice::OpenFailed(message) => {
                self.close_score();
                self.toast(&format!("PDF lässt sich nicht öffnen: {message}"));
            }
            Notice::RenderFailed(message) => self.toast(&message),
        }
    }

    fn update_position(&self) {
        let navigation = self.view.navigation();
        if let Some(current) = navigation.current() {
            self.title
                .set_subtitle(&format!("Seite {} von {}", current + 1, navigation.count()));
        }
    }

    fn toast(&self, message: &str) {
        let toast = adw::Toast::new(message);
        toast.set_use_markup(false);
        self.toasts.add_toast(toast);
    }

    /// Tippen auf die Noten blendet die Leiste ein und aus.
    fn add_tap(&self) {
        let tap = gtk::GestureClick::new();
        let bars = self.bars.clone();
        tap.connect_released(move |_, _, _, _| {
            bars.set_reveal_top_bars(!bars.reveals_top_bars());
        });
        self.view.add_controller(tap);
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
                if this.view.navigation().current().is_none() {
                    return glib::Propagation::Proceed;
                }
                if held.replace(Some(key)) != Some(key) {
                    if forward {
                        this.view.forward();
                    } else {
                        this.view.back();
                    }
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

    fn choose_file(self: &Rc<Self>) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("PDF-Dateien"));
        filter.add_mime_type("application/pdf");
        let dialog = gtk::FileDialog::builder()
            .title("PDF öffnen")
            .default_filter(&filter)
            .build();
        dialog.open(
            Some(&self.window),
            gio::Cancellable::NONE,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| match result {
                    Ok(file) => match file.path() {
                        Some(path) => this.open(&path),
                        None => this.toast("Nur lokale Dateien lassen sich öffnen"),
                    },
                    Err(error)
                        if error.matches(gtk::DialogError::Dismissed)
                            || error.matches(gtk::DialogError::Cancelled) => {}
                    Err(error) => this.toast(error.message()),
                }
            ),
        );
    }
}

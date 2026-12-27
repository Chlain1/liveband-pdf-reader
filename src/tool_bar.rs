//! Werkzeuge zum Beschriften: Farben, Textmarker, Radierer, Stempel, Rückgängig,
//! Sperre.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::annotations::{Layer, Tool, Width};
use crate::library_view::{TOUCH, icon_button, switch_button};
use crate::score_view::ScoreView;
use crate::stamps::{MOST_LETTERS, Sign, Stamp};

pub struct ToolBar {
    /// Alles, was bei gesperrtem Zeichnen verschwindet.
    tools: gtk::Box,
    lock: gtk::ToggleButton,
    undo: gtk::Button,
    locked: Cell<bool>,
    /// Anmerkungen lassen sich speichern.
    writable: Cell<bool>,
}

/// Was die Knöpfe zusammen einstellen.
struct Choice {
    view: glib::WeakRef<ScoreView>,
    /// Farbe von Stift und Stempel, auch solange Marker oder Radierer dran sind.
    layer: Cell<Layer>,
    width: Cell<Width>,
    stamp: RefCell<Stamp>,
    /// Gilt wieder, sobald das Textfeld leer ist.
    sign: Cell<Sign>,
    /// Es wird gestempelt statt geschrieben.
    stamping: Cell<bool>,
}

impl Choice {
    fn write(&self, layer: Layer) {
        self.layer.set(layer);
        self.stamping.set(false);
        self.apply();
    }

    fn stamp(&self) {
        self.stamping.set(true);
        self.apply();
    }

    /// Stempelt ab jetzt diesen Text, ohne Text das letzte Zeichen.
    fn stamp_text(&self, text: &str) {
        self.stamp.replace(if text.trim().is_empty() {
            Stamp::Sign(self.sign.get())
        } else {
            Stamp::text(text)
        });
        self.stamp();
    }

    fn apply(&self) {
        let Some(view) = self.view.upgrade() else {
            return;
        };
        let (layer, width) = (self.layer.get(), self.width.get());
        if self.stamping.get() {
            view.set_stamp(&self.stamp.borrow(), width.letters());
            view.set_tool(Tool::Stamp(layer, width));
        } else {
            view.set_tool(Tool::Pen(layer, width));
        }
    }
}

impl ToolBar {
    pub fn new(view: &ScoreView) -> Self {
        load_css();
        let tools = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        let choice = Rc::new(Choice {
            view: view.downgrade(),
            layer: Cell::new(Layer::Red),
            width: Cell::new(Width::Medium),
            stamp: RefCell::new(Stamp::Sign(Sign::Breath)),
            sign: Cell::new(Sign::Breath),
            stamping: Cell::new(false),
        });
        let widths = width_button(&choice);

        let mut group: Option<gtk::ToggleButton> = None;
        let mut add = |name: &str, content: gtk::Widget, choose: Box<dyn Fn()>| {
            let button = gtk::ToggleButton::builder()
                .tooltip_text(name)
                .width_request(TOUCH)
                .height_request(TOUCH)
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .child(&content)
                .build();
            button.set_group(group.as_ref());
            button.connect_toggled(move |button| {
                if button.is_active() {
                    choose();
                }
            });
            // Das erste Werkzeug ist gewählt.
            button.set_active(group.is_none());
            tools.append(&button);
            group.get_or_insert(button.clone());
            button
        };
        for (layer, name) in [
            (Layer::Red, "Rot"),
            (Layer::Blue, "Blau"),
            (Layer::Green, "Grün"),
            (Layer::Black, "Schwarz"),
        ] {
            let choose = glib::clone!(
                #[weak]
                widths,
                #[strong]
                choice,
                move || {
                    widths.set_sensitive(true);
                    choice.write(layer);
                }
            );
            add(name, swatch(layer).upcast(), Box::new(choose));
        }
        for (tool, name, content) in [
            (Tool::Marker, "Textmarker", swatch(Layer::Marker).upcast()),
            (
                Tool::Eraser,
                "Radierer",
                gtk::Image::from_icon_name("edit-clear-symbolic").upcast(),
            ),
        ] {
            let choose = glib::clone!(
                #[weak]
                view,
                #[weak]
                widths,
                move || {
                    widths.set_sensitive(false);
                    view.set_tool(tool);
                }
            );
            add(name, content, Box::new(choose));
        }
        let stamp = add(
            "Text und Zeichen",
            gtk::Image::from_icon_name("insert-text-symbolic").upcast(),
            Box::new(glib::clone!(
                #[weak]
                widths,
                #[strong]
                choice,
                move || {
                    widths.set_sensitive(true);
                    choice.stamp();
                }
            )),
        );
        let stamps = stamp_dialog(&choice);
        // Jedes Tippen öffnet die Auswahl, auch wenn schon gestempelt wird.
        stamp.connect_clicked(move |stamp| stamps.present(Some(stamp)));
        add(
            "Auswählen",
            loop_picture().upcast(),
            Box::new(glib::clone!(
                #[weak]
                view,
                #[weak]
                widths,
                move || {
                    widths.set_sensitive(false);
                    view.set_tool(Tool::Lasso);
                }
            )),
        );
        tools.append(&widths);

        let undo = icon_button("edit-undo-symbolic", "Rückgängig");
        undo.set_sensitive(false);
        let view = view.downgrade();
        undo.connect_clicked(move |_| {
            if let Some(view) = view.upgrade() {
                view.undo();
            }
        });
        tools.append(&undo);

        let lock = switch_button("changes-prevent-symbolic", "Zeichnen sperren", "win.locked");
        Self {
            tools,
            lock,
            undo,
            locked: Cell::new(false),
            writable: Cell::new(true),
        }
    }

    /// Alle Werkzeuge, solange das Zeichnen nicht gesperrt ist.
    pub fn tools(&self) -> &gtk::Box {
        &self.tools
    }

    /// Das Schloss. Es bleibt an seinem Platz, auch wenn die Werkzeuge verschwinden.
    pub fn lock(&self) -> &gtk::ToggleButton {
        &self.lock
    }

    pub fn set_locked(&self, locked: bool) {
        self.locked.set(locked);
        self.show();
    }

    pub fn set_writable(&self, writable: bool) {
        self.writable.set(writable);
        self.show();
    }

    fn show(&self) {
        self.lock.set_visible(self.writable.get());
        self.tools
            .set_visible(self.writable.get() && !self.locked.get());
    }

    /// Zeigt die Farben so, wie sie auf den Noten aussehen.
    pub fn set_dark(&self, dark: bool) {
        if dark {
            self.tools.add_css_class("on-dark");
        } else {
            self.tools.remove_css_class("on-dark");
        }
    }

    pub fn set_can_undo(&self, can_undo: bool) {
        self.undo.set_sensitive(can_undo);
    }
}

/// Farbfleck auf dem Knopf: rund für Stifte, breit für den Textmarker.
fn swatch(layer: Layer) -> gtk::Box {
    let (width, height) = match layer {
        Layer::Marker => (24, 12),
        _ => (18, 18),
    };
    gtk::Box::builder()
        .width_request(width)
        .height_request(height)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .css_classes(["swatch", &class(layer)])
        .build()
}

/// Auswahl der Stempel: eigener Text, Bausteine für Akkorde und fertige Zeichen.
fn stamp_dialog(choice: &Rc<Choice>) -> adw::Dialog {
    const COLUMNS: usize = 8;
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    let view = adw::ToolbarView::builder().content(&content).build();
    view.add_top_bar(&adw::HeaderBar::new());
    let dialog = adw::Dialog::builder()
        .title("Text und Zeichen")
        .child(&view)
        .build();

    let entry = gtk::Entry::builder()
        .placeholder_text("Text oder Akkord")
        .max_length(MOST_LETTERS)
        .hexpand(true)
        .height_request(TOUCH)
        .secondary_icon_name("edit-clear-symbolic")
        .secondary_icon_tooltip_text("Leeren")
        .build();
    entry.connect_icon_release(|entry, _| entry.set_text(""));
    // Nach dem Stempeln beginnt der erste Baustein einen neuen Akkord, statt „Cm7“
    // zu „Cm7F“ zu verlängern.
    let used = Rc::new(Cell::new(false));
    dialog.connect_closed(glib::clone!(
        #[strong]
        used,
        move |_| used.set(true)
    ));
    let accept = icon_button("object-select-symbolic", "Diesen Text stempeln");
    accept.add_css_class("suggested-action");
    accept.set_sensitive(false);
    // Gilt sofort, auch wenn der Dialog ohne den Haken zugeht.
    entry.connect_changed(glib::clone!(
        #[weak]
        accept,
        #[strong]
        choice,
        #[strong]
        used,
        move |entry| {
            used.set(false);
            let text = entry.text();
            accept.set_sensitive(!text.trim().is_empty());
            choice.stamp_text(&text);
        }
    ));
    accept.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| {
            dialog.close();
        }
    ));
    entry.connect_activate(glib::clone!(
        #[weak]
        dialog,
        move |_| {
            dialog.close();
        }
    ));
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    line.append(&entry);
    line.append(&accept);
    content.append(&line);

    let grid = gtk::Grid::builder()
        .row_spacing(2)
        .column_spacing(2)
        .build();
    let add = |index: usize, child: &gtk::Widget, name: &str| {
        let button = gtk::Button::builder()
            .child(child)
            .tooltip_text(name)
            .width_request(TOUCH)
            .height_request(TOUCH)
            .css_classes(["flat"])
            .build();
        grid.attach(
            &button,
            (index % COLUMNS) as i32,
            (index / COLUMNS) as i32,
            1,
            1,
        );
        button
    };
    let parts = [
        "C", "D", "E", "F", "G", "A", "B", "H", "#", "b", "m", "7", "maj7", "sus4", "dim", "/",
    ];
    for (index, part) in parts.into_iter().enumerate() {
        let button = add(index, gtk::Label::new(Some(part)).upcast_ref(), part);
        button.connect_clicked(glib::clone!(
            #[weak]
            entry,
            #[strong]
            used,
            move |_| {
                let old = if used.get() { "".into() } else { entry.text() };
                entry.set_text(&format!("{old}{part}"));
            }
        ));
    }
    for (index, sign) in Sign::ALL.into_iter().enumerate() {
        let button = add(parts.len() + index, picture(sign).upcast_ref(), sign.name());
        button.connect_clicked(glib::clone!(
            #[strong]
            choice,
            #[weak]
            entry,
            #[weak]
            dialog,
            move |_| {
                choice.sign.set(sign);
                entry.set_text("");
                choice.stamp_text("");
                dialog.close();
            }
        ));
    }
    content.append(&grid);
    // Nicht ins Textfeld, sonst käme jedes Mal die Bildschirmtastatur.
    dialog.set_focus(grid.child_at(0, 0).as_ref());
    dialog
}

/// Das Zeichen als Bild auf einem Knopf.
fn picture(sign: Sign) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(32)
        .content_height(30)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    area.set_draw_func(move |area, cr, width, height| {
        let (width, height) = (f64::from(width), f64::from(height));
        let size = sign.size();
        let scale = (width / size.0).min(height / size.1);
        cr.set_source_color(&area.color());
        cr.translate(width / 2.0, height / 2.0);
        cr.scale(scale, scale);
        // Ohne Bild bleibt immer noch der Name des Knopfs.
        let _ = sign.draw(cr);
    });
    area
}

/// Eine gestrichelte Schlinge mit losem Ende.
fn loop_picture() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(20)
        .content_height(20)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    area.set_draw_func(|area, cr, _, _| {
        cr.set_source_color(&area.color());
        cr.set_line_width(2.0);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.save().ok();
        cr.translate(10.5, 8.0);
        cr.scale(8.5, 6.0);
        cr.arc(0.0, 0.0, 1.0, 2.2, 2.2 + std::f64::consts::TAU);
        cr.restore().ok();
        cr.set_dash(&[3.4, 3.4], 0.0);
        // Ohne Bild bleibt immer noch der Name des Knopfs.
        let _ = cr.stroke();
        cr.set_dash(&[], 0.0);
        cr.move_to(5.5, 12.9);
        cr.curve_to(2.5, 14.0, 3.5, 17.0, 6.0, 18.5);
        let _ = cr.stroke();
    });
    area
}

/// Zeigt die gewählte Stärke und klappt die Auswahl auf.
fn width_button(choice: &Rc<Choice>) -> gtk::MenuButton {
    let choices = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    let popover = gtk::Popover::builder().child(&choices).build();
    let menu = gtk::MenuButton::builder()
        .tooltip_text("Stärke und Größe")
        .width_request(TOUCH)
        .height_request(TOUCH)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .popover(&popover)
        .child(&line(Width::Medium))
        .build();
    for (width, name) in [
        (Width::Fine, "Fein"),
        (Width::Medium, "Mittel"),
        (Width::Bold, "Dick"),
    ] {
        let button = gtk::Button::builder()
            .tooltip_text(name)
            .width_request(TOUCH)
            .height_request(TOUCH)
            .css_classes(["flat"])
            .child(&line(width))
            .build();
        button.connect_clicked(glib::clone!(
            #[strong]
            choice,
            #[weak]
            menu,
            move |_| {
                choice.width.set(width);
                choice.apply();
                menu.set_child(Some(&line(width)));
                menu.popdown();
            }
        ));
        choices.append(&button);
    }
    menu
}

fn line(width: Width) -> gtk::Box {
    gtk::Box::builder()
        .width_request(22)
        .height_request(match width {
            Width::Fine => 2,
            Width::Medium => 4,
            Width::Bold => 8,
        })
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .css_classes(["stroke"])
        .build()
}

fn class(layer: Layer) -> String {
    format!("ink-{}", layer as i64)
}

fn load_css() {
    // Der Rand hält Schwarz auch im dunklen Design sichtbar.
    let mut css = "
        .swatch { border-radius: 9px; box-shadow: inset 0 0 0 1px alpha(currentColor, 0.3); }
        .stroke { border-radius: 4px; background-color: currentColor; }
        .song-info { padding: 10px 18px; border-radius: 14px; font-size: 1.15em;
            background-color: rgba(38, 38, 42, 0.95); }
        .delete-selected { padding: 0 16px; border-radius: 22px; color: white;
            background: rgb(192, 28, 40); }
    "
    .to_owned();
    for layer in Layer::ALL {
        let class = class(layer);
        for (place, [red, green, blue]) in
            [("", layer.color()), (".on-dark ", layer.color_on_dark())]
        {
            css += &format!("{place}.{class} {{ background-color: rgb({red}, {green}, {blue}); }}");
        }
    }
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&css);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

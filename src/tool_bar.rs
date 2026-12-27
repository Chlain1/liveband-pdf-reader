//! Werkzeuge zum Beschriften: Farben, Textmarker, Radierer, Rückgängig, Sperre.

use std::cell::Cell;
use std::rc::Rc;

use gtk::{gdk, glib, prelude::*};

use crate::annotations::{Layer, Tool, Width};
use crate::library_view::{TOUCH, icon_button, switch_button};
use crate::score_view::ScoreView;

pub struct ToolBar {
    widget: gtk::Box,
    /// Alles, was bei gesperrtem Zeichnen verschwindet.
    tools: gtk::Box,
    undo: gtk::Button,
}

impl ToolBar {
    pub fn new(view: &ScoreView) -> Self {
        load_css();
        let tools = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        // Farbe und Stärke des Stifts, auch solange Marker oder Radierer dran sind.
        let pen = Rc::new(Cell::new((Layer::Red, Width::Medium)));
        let widths = width_button(view, &pen);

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
            group.get_or_insert(button);
        };
        for (layer, name) in [
            (Layer::Red, "Rot"),
            (Layer::Blue, "Blau"),
            (Layer::Green, "Grün"),
            (Layer::Black, "Schwarz"),
        ] {
            let choose = glib::clone!(
                #[weak]
                view,
                #[weak]
                widths,
                #[strong]
                pen,
                move || {
                    let (_, width) = pen.get();
                    pen.set((layer, width));
                    widths.set_sensitive(true);
                    view.set_tool(Tool::Pen(layer, width));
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

        let widget = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        widget.append(&tools);
        widget.append(&switch_button(
            "changes-prevent-symbolic",
            "Zeichnen sperren",
            "win.locked",
        ));
        Self {
            widget,
            tools,
            undo,
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.widget
    }

    pub fn set_locked(&self, locked: bool) {
        self.tools.set_visible(!locked);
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

/// Zeigt die gewählte Stiftstärke und klappt die Auswahl auf.
fn width_button(view: &ScoreView, pen: &Rc<Cell<(Layer, Width)>>) -> gtk::MenuButton {
    let choices = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    let popover = gtk::Popover::builder().child(&choices).build();
    let menu = gtk::MenuButton::builder()
        .tooltip_text("Stiftstärke")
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
            #[weak]
            view,
            #[weak]
            menu,
            #[strong]
            pen,
            move |_| {
                let (layer, _) = pen.get();
                pen.set((layer, width));
                view.set_tool(Tool::Pen(layer, width));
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

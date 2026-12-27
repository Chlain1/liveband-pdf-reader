//! Werkzeuge zum Beschriften: Farben, Textmarker, Radierer, Rückgängig.

use gtk::{gdk, prelude::*};

use crate::annotations::{Layer, Tool};
use crate::library_view::{TOUCH, icon_button};
use crate::score_view::ScoreView;

pub struct ToolBar {
    widget: gtk::Box,
    undo: gtk::Button,
}

impl ToolBar {
    pub fn new(view: &ScoreView) -> Self {
        load_css();
        let widget = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        let mut group: Option<gtk::ToggleButton> = None;
        for (tool, name) in [
            (Tool::Paint(Layer::Red), "Rot"),
            (Tool::Paint(Layer::Blue), "Blau"),
            (Tool::Paint(Layer::Green), "Grün"),
            (Tool::Paint(Layer::Marker), "Textmarker"),
            (Tool::Eraser, "Radierer"),
        ] {
            let button = gtk::ToggleButton::builder()
                .tooltip_text(name)
                .width_request(TOUCH)
                .height_request(TOUCH)
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            button.set_group(group.as_ref());
            match tool {
                Tool::Paint(layer) => button.set_child(Some(&swatch(layer))),
                Tool::Eraser => button.set_icon_name("edit-clear-symbolic"),
            }
            let view = view.downgrade();
            button.connect_toggled(move |button| {
                if let Some(view) = view.upgrade()
                    && button.is_active()
                {
                    view.set_tool(tool);
                }
            });
            // Das erste Werkzeug ist gewählt.
            button.set_active(group.is_none());
            widget.append(&button);
            group.get_or_insert(button);
        }

        let undo = icon_button("edit-undo-symbolic", "Rückgängig");
        undo.set_sensitive(false);
        let view = view.downgrade();
        undo.connect_clicked(move |_| {
            if let Some(view) = view.upgrade() {
                view.undo();
            }
        });
        widget.append(&undo);
        Self { widget, undo }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.widget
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

fn class(layer: Layer) -> String {
    format!("ink-{}", layer as i64)
}

fn load_css() {
    let mut css = ".swatch { border-radius: 9px; }".to_owned();
    for layer in Layer::ALL {
        let [red, green, blue] = layer.color();
        let class = class(layer);
        css += &format!(".{class} {{ background-color: rgb({red}, {green}, {blue}); }}");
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

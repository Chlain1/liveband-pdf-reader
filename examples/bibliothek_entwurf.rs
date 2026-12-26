//! Reiner Design-Entwurf der Bibliothek mit erfundenen Songs, ohne Funktion.
//! Entfällt, sobald Meilenstein 2 die echte Bibliothek bringt.

use adw::prelude::*;
use gtk::glib;

const SONGS: &[(&str, &str)] = &[
    ("Abendlicht", "Die Beispielband"),
    ("Blue Harbour", "The Placeholders"),
    ("Drei Akkorde", "Musterkapelle"),
    ("Hinter dem Deich", "Die Beispielband"),
    ("Last Train North", "The Placeholders"),
    ("Nachtschicht", "Musterkapelle"),
    ("Paper Moonlight", "The Placeholders"),
    ("Sommer in Moll", "Die Beispielband"),
];

fn main() -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id("io.github.chlain1.LivebandPdfReader.Entwurf")
        .build();
    app.connect_activate(build);
    app.run()
}

fn songs() -> gtk::Widget {
    let search = gtk::SearchEntry::builder()
        .placeholder_text("Titel oder Interpret suchen")
        .height_request(44)
        .build();
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    for (title, artist) in SONGS {
        let row = adw::ActionRow::builder()
            .title(*title)
            .subtitle(*artist)
            .activatable(true)
            .build();
        row.add_suffix(
            &gtk::Button::builder()
                .icon_name("document-edit-symbolic")
                .tooltip_text("Bearbeiten")
                .valign(gtk::Align::Center)
                .width_request(44)
                .height_request(44)
                .css_classes(["flat"])
                .build(),
        );
        list.append(&row);
    }
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(12)
        .margin_end(12)
        .build();
    column.append(&search);
    column.append(&list);
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(
            &adw::Clamp::builder()
                .maximum_size(720)
                .child(&column)
                .build(),
        )
        .build()
        .upcast()
}

fn build(app: &adw::Application) {
    let pages = adw::ViewStack::new();
    pages.add_titled_with_icon(&songs(), Some("songs"), "Songs", "audio-x-generic-symbolic");
    pages.add_titled_with_icon(
        &adw::StatusPage::builder()
            .icon_name("view-list-symbolic")
            .title("Noch keine Setlists")
            .build(),
        Some("setlists"),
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
    header.pack_start(
        &gtk::Button::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text("PDF importieren")
            .width_request(44)
            .height_request(44)
            .build(),
    );

    let view = adw::ToolbarView::builder().content(&pages).build();
    view.add_top_bar(&header);
    adw::ApplicationWindow::builder()
        .application(app)
        .title("Noten")
        .default_width(800)
        .default_height(1100)
        .content(&view)
        .build()
        .present();
}

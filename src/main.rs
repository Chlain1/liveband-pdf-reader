mod annotations;
mod backup;
mod contact;
mod dark;
mod library;
mod library_view;
mod margins;
mod navigation;
mod page_cache;
mod page_order;
mod renderer;
mod reorder;
mod score_view;
mod tool_bar;
mod touch;
mod window;
mod zoom;

use std::cell::{Cell, RefCell};
use std::ops::ControlFlow;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use window::Window;

const APP_ID: &str = "io.github.chlain1.LivebandPdfReader";

fn main() -> glib::ExitCode {
    // Cairo statt Grafikkarte braucht weniger als halb so viel Arbeitsspeicher
    // und reicht für stehende Seiten. `GSK_RENDERER=gl` schaltet zurück.
    if std::env::var_os("GSK_RENDERER").is_none() {
        // SAFETY: Hier läuft noch kein zweiter Thread, der die Umgebung liest.
        unsafe { std::env::set_var("GSK_RENDERER", "cairo") };
    }

    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    app.add_main_option(
        "dev",
        glib::Char::from(0),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        "Entwicklungsmodus: Fenster statt Vollbild, Maus statt Stift, Zeiten auf der Konsole",
        None,
    );

    let dev = Rc::new(Cell::new(false));
    app.connect_handle_local_options({
        let dev = dev.clone();
        move |app, options| {
            if options.contains("dev") {
                dev.set(true);
                // Darf neben einer normal gestarteten App laufen.
                app.set_flags(app.flags() | gio::ApplicationFlags::NON_UNIQUE);
            }
            ControlFlow::Continue(())
        }
    });

    let window = Rc::new(RefCell::new(None::<Rc<Window>>));
    let show = move |app: &adw::Application, resume: bool| {
        let window = window
            .borrow_mut()
            .get_or_insert_with(|| {
                let window = Window::new(app, dev.get());
                if resume {
                    window.resume();
                }
                window
            })
            .clone();
        window.present(app);
        window
    };
    app.connect_activate({
        let show = show.clone();
        move |app| {
            show(app, true);
        }
    });
    app.connect_open(move |app, files, _| {
        // Wer eine Datei öffnet, will diese sehen.
        let window = show(app, false);
        if let Some(path) = files.first().and_then(|file| file.path()) {
            window.open_file(&path);
        }
    });
    app.run()
}

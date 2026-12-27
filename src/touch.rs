//! Finger auf den Noten: tippen, wischen, zoomen und verschieben. In der Bibliothek
//! nur wischen.

use std::cell::Cell;
use std::rc::Rc;

use gtk::{gdk, glib, prelude::*};

use crate::score_view::ScoreView;

/// So weit muss ein Finger zum Blättern wischen.
const SWIPE: f64 = 60.0;
/// So weit darf er sich beim Tippen bewegen.
const TAP: f64 = 16.0;

/// `tapped` bekommt, das wievielte schnelle Tippen es ist, `swiped` bekommt `true`
/// für vorwärts. Im Entwicklungsmodus tippt die rechte Maustaste, weil die linke
/// zeichnet.
pub fn connect(
    view: &ScoreView,
    dev: bool,
    tapped: impl Fn(i32) + 'static,
    swiped: impl Fn(bool) + 'static,
) {
    let tap = gtk::GestureClick::new();
    if dev {
        tap.set_button(gdk::BUTTON_SECONDARY);
    }
    let pressed = Rc::new(Cell::new((0.0, 0.0)));
    tap.connect_pressed(glib::clone!(
        #[strong]
        pressed,
        move |_, _, x, y| pressed.set((x, y))
    ));
    tap.connect_released(move |tap, count, x, y| {
        // Der Stift zeichnet nur, und wer wischt, tippt nicht.
        let pen = tap.current_event().and_then(|event| event.device_tool());
        let start = pressed.get();
        if pen.is_none() && (x - start.0).hypot(y - start.1) <= TAP {
            tapped(count);
        }
    });
    view.add_controller(tap);

    // Kommt ein zweiter Finger dazu, meldet GTK erst den Beginn des Zoomens und
    // dann das Ende des Wischens. Das zählt dann nicht mehr.
    let pinched = Rc::new(Cell::new(false));
    // Wer eine vergrößerte Seite verschiebt, wischt nicht, auch wenn dabei geblättert
    // wird. Ebenso wenig zählt, was GNOME abbricht, etwa weil der Stift näher kommt.
    let spent = Rc::new(Cell::new(false));

    let drag = gtk::GestureDrag::new();
    drag.set_touch_only(true);
    drag.connect_drag_begin(glib::clone!(
        #[weak]
        view,
        #[strong]
        pinched,
        #[strong]
        spent,
        move |_, _, _| {
            pinched.set(false);
            spent.set(view.is_zoomed());
            view.grab_page();
        }
    ));
    drag.connect_drag_update(glib::clone!(
        #[weak]
        view,
        #[strong]
        pinched,
        move |_, x, y| {
            if !pinched.get() {
                view.move_page(x, y);
            }
        }
    ));
    // Kommt vor `drag_end`.
    drag.connect_cancel(glib::clone!(
        #[strong]
        spent,
        move |_, _| spent.set(true)
    ));
    drag.connect_drag_end(glib::clone!(
        #[weak]
        view,
        #[strong]
        pinched,
        move |_, x, y| {
            if pinched.get() {
                return;
            }
            view.release_page();
            if !spent.get() && is_swipe(x, y) {
                swiped(x < 0.0);
            }
        }
    ));

    let zoom = gtk::GestureZoom::new();
    let start = Rc::new(Cell::new((0.0, 0.0)));
    zoom.connect_begin(glib::clone!(
        #[weak]
        view,
        #[strong]
        start,
        #[strong]
        pinched,
        move |zoom, _| {
            pinched.set(true);
            start.set(zoom.bounding_box_center().unwrap_or_default());
            view.grab_page();
        }
    ));
    zoom.connect_scale_changed(glib::clone!(
        #[weak]
        view,
        move |zoom, factor| {
            if let Some(center) = zoom.bounding_box_center() {
                view.zoom_page(factor, start.get(), center);
            }
        }
    ));
    zoom.connect_end(glib::clone!(
        #[weak]
        view,
        move |_, _| view.release_page()
    ));

    view.add_controller(drag);
    view.add_controller(zoom);
}

/// Wischen zur Seite, `true` nach links. Listen darin scrollen weiter senkrecht.
pub fn connect_swipe(widget: &impl IsA<gtk::Widget>, swiped: impl Fn(bool) + 'static) {
    let drag = gtk::GestureDrag::new();
    drag.set_touch_only(true);
    drag.connect_drag_update(|drag, x, y| {
        if is_swipe(x, y) {
            // Sonst öffnet das Loslassen, was unter dem Finger liegt.
            drag.set_state(gtk::EventSequenceState::Claimed);
        }
    });
    // Von GNOME abgebrochen ist es kein Wischen. Kommt vor `drag_end`.
    let canceled = Rc::new(Cell::new(false));
    drag.connect_cancel(glib::clone!(
        #[strong]
        canceled,
        move |_, _| canceled.set(true)
    ));
    drag.connect_drag_end(move |_, x, y| {
        if !canceled.take() && is_swipe(x, y) {
            swiped(x < 0.0);
        }
    });
    widget.add_controller(drag);
}

fn is_swipe(x: f64, y: f64) -> bool {
    x.abs() > SWIPE && x.abs() > 2.0 * y.abs()
}

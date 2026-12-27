//! Zeilen einer Liste am Griff verschieben, mit Finger, Stift oder Maus.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::{glib, graphene, prelude::*};

use crate::library_view::TOUCH;

/// Name der Griffe, damit nur sie eine Zeile verschieben.
const GRIP: &str = "grip";
/// So nah am Rand läuft eine lange Liste beim Ziehen mit.
const EDGE: f64 = 72.0;
/// Höchstens so viele Pixel je Bild.
const SPEED: f64 = 12.0;

struct Drag {
    row: gtk::ListBoxRow,
    /// Platz vor dem Verschieben.
    from: usize,
    /// Höhe des Fingers im sichtbaren Teil der Liste, zu Beginn und jetzt.
    start: f64,
    pointer: f64,
}

/// Griff für den Anfang einer Zeile.
pub fn grip() -> gtk::Image {
    gtk::Image::builder()
        .icon_name("list-drag-handle-symbolic")
        .tooltip_text("Zum Verschieben ziehen")
        .name(GRIP)
        .width_request(TOUCH)
        .height_request(TOUCH)
        .css_classes(["dim-label"])
        .build()
}

/// `list` liegt in `scroller`. `moved` bekommt nach dem Loslassen den alten und den
/// neuen Platz der Zeile.
pub fn connect(
    list: &gtk::ListBox,
    scroller: &gtk::ScrolledWindow,
    moved: impl Fn(usize, usize) + 'static,
) {
    let current = Rc::new(RefCell::new(None::<Drag>));
    let gesture = gtk::GestureDrag::new();
    // Vor der Liste, sonst öffnet schon das Antippen des Griffs den Song.
    gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
    gesture.connect_drag_begin(glib::clone!(
        #[weak]
        list,
        #[weak]
        scroller,
        #[strong]
        current,
        move |gesture, x, y| {
            let on_grip = list
                .pick(x, y, gtk::PickFlags::DEFAULT)
                .is_some_and(|widget| widget.widget_name() == GRIP);
            let row = list.row_at_y(y as i32).filter(|_| on_grip);
            let from = row
                .as_ref()
                .and_then(|row| usize::try_from(row.index()).ok());
            let pointer = height_in(&list, &scroller, y);
            let (Some(row), Some(from), Some(pointer)) = (row, from, pointer) else {
                gesture.set_state(gtk::EventSequenceState::Denied);
                return;
            };
            // Sonst scrollt der Finger die Liste oder öffnet den Song.
            gesture.set_state(gtk::EventSequenceState::Claimed);
            row.set_state_flags(gtk::StateFlags::SELECTED, false);
            current.replace(Some(Drag {
                row,
                from,
                start: pointer,
                pointer,
            }));
            // Mit jedem Bild, damit die Liste auch bei ruhigem Finger mitläuft.
            scroller.add_tick_callback(glib::clone!(
                #[weak]
                list,
                #[strong]
                current,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move |scroller, _| {
                    let Some(drag) = &*current.borrow() else {
                        return glib::ControlFlow::Break;
                    };
                    scroll(scroller, drag);
                    follow(&list, scroller, drag);
                    glib::ControlFlow::Continue
                }
            ));
        }
    ));
    gesture.connect_drag_update(glib::clone!(
        #[weak]
        list,
        #[weak]
        scroller,
        #[strong]
        current,
        move |gesture, _, y| {
            if let Some(drag) = current.borrow_mut().as_mut()
                && let Some((_, start)) = gesture.start_point()
                && let Some(pointer) = height_in(&list, &scroller, start + y)
            {
                drag.pointer = pointer;
            }
        }
    ));
    gesture.connect_drag_end(glib::clone!(
        #[weak]
        list,
        #[weak]
        scroller,
        move |_, _, _| {
            let Some(drag) = current.take() else {
                return;
            };
            follow(&list, &scroller, &drag);
            drag.row.unset_state_flags(gtk::StateFlags::SELECTED);
            // Negativ, wenn die Zeile inzwischen entfernt wurde.
            if let Ok(to) = usize::try_from(drag.row.index())
                && to != drag.from
            {
                moved(drag.from, to);
            }
        }
    ));
    list.add_controller(gesture);
}

/// Rechnet eine Höhe in `from` um in die Höhe in `to`.
fn height_in(from: &impl IsA<gtk::Widget>, to: &impl IsA<gtk::Widget>, y: f64) -> Option<f64> {
    let point = from.compute_point(to, &graphene::Point::new(0.0, y as f32))?;
    Some(f64::from(point.y()))
}

/// Holt am Rand den verdeckten Teil der Liste herein.
fn scroll(scroller: &gtk::ScrolledWindow, drag: &Drag) {
    let speed = speed(drag.pointer, f64::from(scroller.height()));
    // Wer eine Zeile am Rand anfasst, will sie vielleicht zur Mitte ziehen.
    if speed * (drag.pointer - drag.start) > 0.0 {
        let place = scroller.vadjustment();
        place.set_value(place.value() + speed);
    }
}

/// Schiebt die Zeile dorthin, wo der Finger ist.
fn follow(list: &gtk::ListBox, scroller: &gtk::ScrolledWindow, drag: &Drag) {
    let Some(y) = height_in(scroller, list, drag.pointer) else {
        return;
    };
    let mut order: Vec<_> = (0..).map_while(|index| list.row_at_index(index)).collect();
    let Some(from) = order.iter().position(|row| *row == drag.row) else {
        return;
    };
    order.remove(from);
    let centers = order.iter().filter_map(|row| {
        let bounds = row.compute_bounds(list)?;
        Some(f64::from(bounds.y() + bounds.height() / 2.0))
    });
    let to = place(y, centers);
    if to == from {
        return;
    }
    order.insert(to, drag.row.clone());
    // Umsortieren statt herausnehmen: Sonst bricht GTK die Geste ab.
    let index = move |row: &gtk::ListBoxRow| order.iter().position(|other| other == row);
    list.set_sort_func(move |a, b| index(a).cmp(&index(b)).into());
    list.unset_sort_func();
}

/// Platz unter den übrigen Zeilen, deren Mitten in `centers` stehen.
fn place(y: f64, centers: impl Iterator<Item = f64>) -> usize {
    centers.filter(|center| *center < y).count()
}

/// So viele Pixel läuft die Liste je Bild mit, nach oben negativ.
fn speed(y: f64, height: f64) -> f64 {
    let edge = EDGE.min(height / 4.0);
    let above = (edge - y).clamp(0.0, edge);
    let below = (y - (height - edge)).clamp(0.0, edge);
    if edge > 0.0 {
        (below - above) / edge * SPEED
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_changes_place_past_the_middle_of_its_neighbour() {
        // Vier Zeilen, die zweite ist hoch. Gezogen wird die erste, 50 hoch.
        let before = [100.0, 175.0, 225.0];
        assert_eq!(place(25.0, before.into_iter()), 0);
        assert_eq!(place(99.0, before.into_iter()), 0);
        assert_eq!(place(101.0, before.into_iter()), 1);
        // Danach rückt die hohe Zeile nach oben, und nichts springt zurück.
        let after = [50.0, 175.0, 225.0];
        assert_eq!(place(101.0, after.into_iter()), 1);
        // Über den Rand hinaus ist der erste oder letzte Platz.
        assert_eq!(place(-500.0, before.into_iter()), 0);
        assert_eq!(place(5000.0, before.into_iter()), 3);
    }

    #[test]
    fn long_lists_scroll_only_near_the_edge() {
        assert_eq!(speed(500.0, 1000.0), 0.0);
        assert_eq!(speed(EDGE, 1000.0), 0.0);
        assert_eq!(speed(1000.0 - EDGE / 2.0, 1000.0), SPEED / 2.0);
        assert_eq!(speed(EDGE / 2.0, 1000.0), -SPEED / 2.0);
        // Außerhalb wird es nicht noch schneller.
        assert_eq!(speed(-300.0, 1000.0), -SPEED);
        assert_eq!(speed(1300.0, 1000.0), SPEED);
        assert_eq!(speed(0.0, 0.0), 0.0);
    }
}

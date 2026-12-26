//! Prüft auf dem Tablet, ob GTK Stift (mit Druck) und Finger getrennt meldet.
//!
//! Start: `cargo run --release --example stifttest` (mit `-- --dev` zählt die
//! Maus als Stift). Beim Schließen steht eine Zusammenfassung im Terminal.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{cairo, gdk, glib};

#[derive(Clone, Copy, PartialEq)]
enum Input {
    Pen,
    Eraser,
    Finger,
}

struct Dot {
    x: f64,
    y: f64,
    radius: f64,
    input: Input,
}

#[derive(Default)]
struct Report {
    dots: Vec<Dot>,
    pen: u32,
    eraser: u32,
    finger: u32,
    pressure: Option<(f64, f64)>,
}

impl Report {
    fn add(&mut self, x: f64, y: f64, input: Input, pressure: Option<f64>) {
        match input {
            Input::Pen => self.pen += 1,
            Input::Eraser => self.eraser += 1,
            Input::Finger => self.finger += 1,
        }
        if let Some(p) = pressure {
            let (min, max) = self.pressure.unwrap_or((p, p));
            self.pressure = Some((min.min(p), max.max(p)));
        }
        let radius = match input {
            Input::Finger => 14.0,
            _ => 1.0 + 9.0 * pressure.unwrap_or(0.3),
        };
        self.dots.push(Dot {
            x,
            y,
            radius,
            input,
        });
    }

    fn text(&self) -> String {
        let pressure = match self.pressure {
            Some((min, max)) => format!("{min:.2} bis {max:.2}"),
            None => "nicht gemeldet".into(),
        };
        format!(
            "Stift: {} · Radierer-Ende: {} · Finger: {}\nDruck: {pressure}",
            self.pen, self.eraser, self.finger
        )
    }
}

fn draw(cr: &cairo::Context, report: &Report) {
    for dot in &report.dots {
        match dot.input {
            Input::Pen => cr.set_source_rgb(0.1, 0.35, 0.9),
            Input::Eraser => cr.set_source_rgb(0.85, 0.1, 0.1),
            Input::Finger => cr.set_source_rgba(0.1, 0.65, 0.3, 0.4),
        }
        cr.arc(dot.x, dot.y, dot.radius, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
    }
}

fn main() -> glib::ExitCode {
    let dev = std::env::args().any(|arg| arg == "--dev");
    let app = adw::Application::builder()
        .application_id("io.github.chlain1.LivebandPdfReader.Stifttest")
        .build();
    app.connect_activate(move |app| build(app, dev));
    app.run_with_args::<&str>(&[])
}

fn build(app: &adw::Application, dev: bool) {
    let report = Rc::new(RefCell::new(Report::default()));

    let label = gtk::Label::builder()
        .label("Mit Stift (leicht und fest), Stiftende und Finger malen.\nBlau = Stift, Rot = Radierer-Ende, Grün = Finger")
        .justify(gtk::Justification::Center)
        .margin_top(12)
        .margin_bottom(12)
        .build();
    let area = gtk::DrawingArea::builder()
        .hexpand(true)
        .vexpand(true)
        .build();
    area.set_draw_func({
        let report = report.clone();
        move |_, cr, _, _| draw(cr, &report.borrow())
    });

    let record = {
        let (report, area, label) = (report.clone(), area.clone(), label.clone());
        move |x: f64, y: f64, input: Input, pressure: Option<f64>| {
            let mut report = report.borrow_mut();
            report.add(x, y, input, pressure);
            label.set_label(&report.text());
            area.queue_draw();
        }
    };

    let pen = gtk::GestureStylus::new();
    // Ohne diese Einschränkung meldet die Geste auch Maus und Finger.
    pen.set_stylus_only(!dev);
    let on_pen = {
        let record = record.clone();
        move |gesture: &gtk::GestureStylus, x: f64, y: f64| {
            let input = match gesture.device_tool().map(|tool| tool.tool_type()) {
                Some(gdk::DeviceToolType::Eraser) => Input::Eraser,
                _ => Input::Pen,
            };
            record(x, y, input, gesture.axis(gdk::AxisUse::Pressure));
        }
    };
    pen.connect_down(on_pen.clone());
    pen.connect_motion(on_pen);
    area.add_controller(pen);

    let finger = gtk::GestureDrag::new();
    finger.set_touch_only(true);
    finger.connect_drag_begin({
        let record = record.clone();
        move |_, x, y| record(x, y, Input::Finger, None)
    });
    finger.connect_drag_update(move |gesture, dx, dy| {
        if let Some((x, y)) = gesture.start_point() {
            record(x + dx, y + dy, Input::Finger, None);
        }
    });
    area.add_controller(finger);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&adw::HeaderBar::new());
    content.append(&label);
    content.append(&area);
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Stifttest")
        .default_width(800)
        .default_height(800)
        .content(&content)
        .build();
    window.connect_close_request(move |_| {
        println!("{}", report.borrow().text());
        glib::Propagation::Proceed
    });
    window.present();
}

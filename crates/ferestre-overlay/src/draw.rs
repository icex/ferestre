//! Ferestre's own icons for the bar, and the graph.
//!
//! The icons are lines on a 24 by 24 grid, drawn in the text's colour. That
//! needs no icon theme and no SVG library, and is sharp at every scale.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::f64::consts::PI;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{cairo, gdk, glib};

/// `M x y` and `L x y` lines, `C` a curve, `Z` closes; `O x y r` a circle, `D`
/// a full one; `R x y w h r` a rounded box; `A x y r from to` an arc, in
/// degrees; `F` fills what was drawn so far instead of drawing its outline; `T a`
/// turns what follows by that many degrees.
fn shape(name: &str) -> &'static str {
    match name {
        // The window of the application's icon.
        "mark" => {
            "M 6 18 L 6 11 C 6 7.7 8.7 5 12 5 C 15.3 5 18 7.7 18 11 L 18 18 \
             M 6 11 L 18 11 M 12 11 L 12 18 M 4 19 L 20 19"
        }
        "play" => "M 8 5.5 L 18 12 L 8 18.5 Z",
        "chevron" => "M 10 7 L 15 12 L 10 17",
        "session" => {
            "R 3 7 18 10.5 5 M 7 12.2 L 11 12.2 M 9 10.2 L 9 14.2 D 15 13.5 1.1 D 17 11 1.1"
        }
        "audio" => {
            "M 4 9.7 L 7.2 9.7 L 11.5 6 L 11.5 18 L 7.2 14.3 L 4 14.3 Z \
             A 11.5 12 4 -42 42 A 11.5 12 7.4 -45 45"
        }
        "muted" => {
            "M 4 9.7 L 7.2 9.7 L 11.5 6 L 11.5 18 L 7.2 14.3 L 4 14.3 Z \
             M 15 9.5 L 20 14.5 M 20 9.5 L 15 14.5"
        }
        // A dial.
        "performance" => "A 12 14 8.5 160 380 M 12 14 L 16 9.2 D 12 14 1.5",
        "achievements" => {
            "M 7.5 4.5 L 16.5 4.5 L 16.5 9 C 16.5 12 14.5 14 12 14 C 9.5 14 7.5 12 7.5 9 Z \
             M 7.5 6 L 4.5 6 C 4.5 9 5.7 10.5 7.9 10.8 M 16.5 6 L 19.5 6 C 19.5 9 18.3 10.5 16.1 10.8 \
             M 12 14 L 12 18 M 8.5 19 L 15.5 19"
        }
        "friends" => {
            "O 9 8.5 3 M 3.5 18.5 C 3.5 15.2 6 13.8 9 13.8 C 12 13.8 14.5 15.2 14.5 18.5 \
             A 15.8 9 2.4 -110 110 M 16.8 13.6 C 19.2 13.9 20.7 15.4 20.7 17.7"
        }
        // Two covers, one behind the other.
        "games" => "R 4 7 11 13 2 M 8 4 L 17 4 C 18.7 4 20 5.3 20 7 L 20 17 M 8 10.7 L 8 16.3 L 12.5 13.5 Z",
        "chat" => {
            "M 6 5 L 18 5 C 19.4 5 20.5 6.1 20.5 7.5 L 20.5 13.5 C 20.5 14.9 19.4 16 18 16 \
             L 11 16 L 7 19.5 L 7 16 L 6 16 C 4.6 16 3.5 14.9 3.5 13.5 L 3.5 7.5 C 3.5 6.1 4.6 5 6 5 Z \
             M 8 9 L 16 9 M 8 12 L 13 12"
        }
        // The sign that a channel's name starts with.
        "discord" => {
            "M 10 4.5 L 8 19.5 M 16 4.5 L 14 19.5 M 5 9.3 L 19.5 9.3 M 4.5 14.7 L 19 14.7"
        }
        "settings" => {
            "M 4 7 L 12.5 7 O 15 7 2.3 M 17.5 7 L 20 7 M 4 12 L 6 12 O 8.5 12 2.3 M 11 12 L 20 12 \
             M 4 17 L 11.5 17 O 14 17 2.3 M 16.5 17 L 20 17"
        }
        "pin" => {
            "T 45 M 9 4.5 L 15 4.5 M 10 4.5 L 10 10 L 7.5 13.5 L 16.5 13.5 L 14 10 L 14 4.5 \
             M 12 13.5 L 12 19.5"
        }
        "pinned" => "T 45 M 9 4 L 15 4 L 14.3 10 L 17 14 L 7 14 L 9.7 10 Z F M 12 13.5 L 12 20",
        "close" => "M 7 7 L 17 17 M 17 7 L 7 17",
        "check" => "M 5.5 12.5 L 10 17 L 18.5 7.5",
        "lock" => "R 6 11 12 8.5 2 M 8.5 11 L 8.5 8 A 12 8 3.5 180 360 L 15.5 11",
        "waiting" => "O 12 12 8 M 12 7.5 L 12 12 L 15 14",
        "warning" => "M 12 4.5 L 20.5 19 L 3.5 19 Z M 12 10 L 12 14 D 12 16.5 0.9",
        "offline" => {
            "M 7 17.5 C 4.8 17.5 3.5 16 3.5 14.2 C 3.5 12.3 5 11 6.8 11 C 7.3 8.4 9.4 7 12 7 \
             C 14.7 7 16.7 8.7 17.1 11.1 C 19.2 11.2 20.5 12.5 20.5 14.3 C 20.5 16.2 19.1 17.5 17.2 17.5 Z \
             M 5 5 L 19 20"
        }
        "update" => "M 12 4.5 L 12 14 M 8 10.2 L 12 14.2 L 16 10.2 M 5 18.5 L 19 18.5",
        "account" => "O 12 8.5 3.5 M 5 19 C 5 15.5 8 14 12 14 C 16 14 19 15.5 19 19",
        "mic" => {
            "R 9.3 4 5.4 10 2.7 M 6 11.5 C 6 15 8.7 17 12 17 C 15.3 17 18 15 18 11.5 \
             M 12 17 L 12 20"
        }
        "mic-off" => {
            "R 9.3 4 5.4 10 2.7 M 6 11.5 C 6 15 8.7 17 12 17 C 15.3 17 18 15 18 11.5 \
             M 12 17 L 12 20 M 4.5 4.5 L 19.5 19.5"
        }
        "hang-up" => {
            "M 3.5 14.5 C 3.5 11 7.5 9.3 12 9.3 C 16.5 9.3 20.5 11 20.5 14.5 L 20.5 15.7 L 16 15.2 \
             L 15.4 12.6 C 13.3 12 10.7 12 8.6 12.6 L 8 15.2 L 3.5 15.7 Z F"
        }
        "charging" => "M 13 4 L 7.5 13 L 11.5 13 L 10.5 20 L 16.5 10.7 L 12.5 10.7 Z F",
        "search" => "O 10.5 10.5 5.5 M 14.6 14.6 L 19.5 19.5",
        "star" => {
            "M 12 3.5 L 14.5 9 L 20.5 9.7 L 16 13.7 L 17.3 19.7 L 12 16.6 L 6.7 19.7 L 8 13.7 \
             L 3.5 9.7 L 9.5 9 Z F"
        }
        "headset" => {
            "M 5 14 L 5 12 A 12 12 7 180 360 L 19 14 R 3.8 13 3.6 6 1.6 R 16.6 13 3.6 6 1.6"
        }
        "dots" => "D 6 12 1.8 D 12 12 1.8 D 18 12 1.8",
        "back" => "M 14.5 6 L 8.5 12 L 14.5 18",
        "add" => {
            "O 10 8.5 3.3 M 4 19 C 4 15.5 6.7 14 10 14 C 11.5 14 12.9 14.3 14 15 \
             M 18 13.5 L 18 19.5 M 15 16.5 L 21 16.5"
        }
        "outside" => "M 11 5.5 L 5.5 5.5 L 5.5 18.5 L 18.5 18.5 L 18.5 13 M 14 5 L 19 5 L 19 10 M 19 5 L 11.5 12.5",
        other => unreachable!("no icon is called {other}"),
    }
}

fn trace(cr: &cairo::Context, shape: &str) {
    let mut words = shape.split_ascii_whitespace();
    let line = |cr: &cairo::Context| {
        let _ = cr.stroke();
    };
    while let Some(word) = words.next() {
        let mut n = || -> f64 {
            words
                .next()
                .and_then(|word| word.parse().ok())
                .expect("an icon's shape is complete")
        };
        match word {
            "M" => cr.move_to(n(), n()),
            "L" => cr.line_to(n(), n()),
            "C" => cr.curve_to(n(), n(), n(), n(), n(), n()),
            "Z" => cr.close_path(),
            // Turns the rest around the middle.
            "T" => {
                cr.translate(12.0, 12.0);
                cr.rotate(n().to_radians());
                cr.translate(-12.0, -12.0);
            }
            "O" | "D" => {
                line(cr);
                cr.arc(n(), n(), n(), 0.0, 2.0 * PI);
                if word == "D" {
                    let _ = cr.fill();
                }
            }
            "A" => {
                let (x, y, r, from, to) = (n(), n(), n(), n(), n());
                // On from a line that ends where the arc begins.
                let (sx, sy) = (
                    x + r * from.to_radians().cos(),
                    y + r * from.to_radians().sin(),
                );
                let joined = cr
                    .current_point()
                    .is_ok_and(|(a, b)| (a - sx).abs() + (b - sy).abs() < 0.1);
                if !joined {
                    cr.new_sub_path();
                }
                cr.arc(x, y, r, from.to_radians(), to.to_radians());
            }
            "R" => {
                line(cr);
                rounded(cr, n(), n(), n(), n(), n());
            }
            "F" => {
                let _ = cr.fill();
            }
            other => unreachable!("{other} in an icon"),
        }
    }
    line(cr);
}

pub fn rounded(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

fn colour(cr: &cairo::Context, colour: gdk::RGBA, alpha: f32) {
    cr.set_source_rgba(
        colour.red().into(),
        colour.green().into(),
        colour.blue().into(),
        (colour.alpha() * alpha).into(),
    );
}

#[derive(Clone)]
pub struct Icon {
    pub area: gtk::DrawingArea,
    name: Rc<Cell<&'static str>>,
}

impl Icon {
    pub fn set(&self, name: &'static str) {
        if self.name.replace(name) != name {
            self.area.queue_draw();
        }
    }
}

/// Says nothing to a screen reader: the button it is on does.
pub fn icon(name: &'static str, size: i32) -> Icon {
    let area = gtk::DrawingArea::builder()
        .content_width(size)
        .content_height(size)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .can_target(false)
        .build();
    let name = Rc::new(Cell::new(name));
    let drawn = name.clone();
    area.set_draw_func(move |area, cr, width, _| {
        let scale = f64::from(width) / 24.0;
        cr.scale(scale, scale);
        colour(cr, area.color(), 1.0);
        // Thin, and never thinner than the eye can see.
        cr.set_line_width(1.5_f64.max(1.2 / scale));
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_line_join(cairo::LineJoin::Round);
        trace(cr, shape(drawn.get()));
    });
    Icon { area, name }
}

/// A battery with its charge.
pub fn battery(level: Rc<Cell<(u8, bool)>>) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(26)
        .content_height(20)
        .valign(gtk::Align::Center)
        .can_target(false)
        .build();
    area.set_draw_func(move |area, cr, _, _| {
        let (percent, charging) = level.get();
        colour(cr, area.color(), 1.0);
        cr.set_line_width(1.4);
        rounded(cr, 1.5, 4.5, 20.0, 11.0, 3.0);
        let _ = cr.stroke();
        rounded(cr, 22.8, 8.0, 1.8, 4.0, 0.8);
        let _ = cr.fill();
        if percent <= 15 && !charging {
            cr.set_source_rgb(1.0, 0.45, 0.4);
        }
        let width = 16.0 * f64::from(percent.min(100)) / 100.0;
        rounded(cr, 3.5, 6.5, width.max(1.5), 7.0, 1.5_f64.min(width / 2.0));
        let _ = cr.fill();
        if charging {
            cr.set_operator(cairo::Operator::Clear);
            cr.translate(4.5, 3.0);
            cr.scale(0.58, 0.58);
            trace(cr, shape("charging"));
        }
    });
    area
}

/// Values over the last minute, newest at the right.
pub struct Graph {
    pub area: gtk::DrawingArea,
    values: Rc<RefCell<VecDeque<Option<f64>>>>,
    top: Rc<Cell<f64>>,
}

/// Two a second, for a minute.
pub const POINTS: usize = 120;

impl Graph {
    pub fn new() -> Self {
        let area = gtk::DrawingArea::builder()
            .hexpand(true)
            .vexpand(true)
            .css_classes(["graph"])
            .accessible_role(gtk::AccessibleRole::Img)
            .can_target(false)
            .build();
        let values: Rc<RefCell<VecDeque<Option<f64>>>> = Rc::default();
        let top = Rc::new(Cell::new(1.0));
        let (drawn, limit) = (values.clone(), top.clone());
        area.set_draw_func(move |area, cr, width, height| {
            let (width, height) = (f64::from(width), f64::from(height));
            let line = area.color();
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.12);
            cr.set_line_width(1.0);
            for y in [0.5, height - 0.5] {
                cr.move_to(0.0, y);
                cr.line_to(width, y);
            }
            let _ = cr.stroke();
            let values = drawn.borrow();
            let start = POINTS - values.len();
            let at = |index: usize, value: f64| {
                (
                    width * (start + index) as f64 / (POINTS - 1) as f64,
                    height - 1.5 - (height - 3.0) * (value / limit.get()).clamp(0.0, 1.0),
                )
            };
            // Each stretch without a gap is a line with a shade under it.
            let points: Vec<_> = values.iter().enumerate().collect();
            for stretch in points.split(|(_, value)| value.is_none()) {
                let stretch: Vec<_> = stretch
                    .iter()
                    .filter_map(|(index, value)| Some(at(*index, (**value)?)))
                    .collect();
                let (Some(first), Some(last)) = (stretch.first(), stretch.last()) else {
                    continue;
                };
                for (x, y) in &stretch {
                    cr.line_to(*x, *y);
                }
                colour(cr, line, 1.0);
                cr.set_line_width(1.6);
                cr.set_line_join(cairo::LineJoin::Round);
                let _ = cr.stroke_preserve();
                cr.line_to(last.0, height);
                cr.line_to(first.0, height);
                cr.close_path();
                colour(cr, line, 0.22);
                let _ = cr.fill();
            }
        });
        Graph { area, values, top }
    }

    /// Shows these values against `top`.
    pub fn show(&self, values: impl Iterator<Item = Option<f64>>, top: f64) {
        self.values.replace(values.collect());
        self.top.set(top.max(f64::MIN_POSITIVE));
        self.area.queue_draw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_can_be_drawn_inside_its_grid() {
        for name in [
            "mark",
            "play",
            "chevron",
            "session",
            "audio",
            "muted",
            "performance",
            "achievements",
            "friends",
            "games",
            "chat",
            "discord",
            "settings",
            "pin",
            "pinned",
            "close",
            "check",
            "lock",
            "waiting",
            "warning",
            "offline",
            "update",
            "account",
            "mic",
            "mic-off",
            "hang-up",
            "charging",
            "search",
            "star",
            "headset",
            "dots",
            "back",
            "add",
            "outside",
        ] {
            let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 28, 28).unwrap();
            {
                let cr = cairo::Context::new(&surface).unwrap();
                cr.translate(2.0, 2.0);
                cr.set_line_width(1.5);
                trace(&cr, shape(name));
            }
            let stride = surface.stride() as usize;
            let data = surface.data().unwrap();
            let ink = |x: usize, y: usize| data[y * stride + x * 4 + 3];
            assert!(
                (0..28 * 28).filter(|i| ink(i % 28, i / 28) > 100).count() > 20,
                "{name} is empty"
            );
            for i in 0..28 {
                for (x, y) in [(i, 0), (i, 27), (0, i), (27, i)] {
                    assert_eq!(ink(x, y), 0, "{name} leaves its grid");
                }
            }
        }
    }
}

mod tip {
    use super::*;
    use gtk::{graphene, gsk, subclass::prelude::*};

    const PAD: (f32, f32) = (10.0, 5.0);

    #[derive(Default)]
    pub struct Tip {
        layout: std::cell::RefCell<Option<gtk::pango::Layout>>,
        place: Cell<Option<graphene::Rect>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Tip {
        const NAME: &'static str = "FerestreTip";
        type Type = super::Tip;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Tip {}

    impl WidgetImpl for Tip {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let (Some(place), Some(layout)) = (self.place.get(), &*self.layout.borrow()) else {
                return;
            };
            let edge = gsk::RoundedRect::from_rect(place, 4.0);
            snapshot.push_rounded_clip(&edge);
            snapshot.append_color(&gdk::RGBA::new(0.067, 0.067, 0.075, 1.0), &place);
            snapshot.pop();
            snapshot.append_border(&edge, &[1.0; 4], &[gdk::RGBA::new(1.0, 1.0, 1.0, 0.2); 4]);
            snapshot.save();
            snapshot.translate(&graphene::Point::new(place.x() + PAD.0, place.y() + PAD.1));
            snapshot.append_layout(layout, &gdk::RGBA::new(0.953, 0.953, 0.957, 1.0));
            snapshot.restore();
        }
    }

    impl Tip {
        /// How large it is with this text.
        pub fn set_text(&self, text: &str) -> (i32, i32) {
            let layout = self.obj().create_pango_layout(Some(text));
            let size = layout.pixel_size();
            self.layout.replace(Some(layout));
            (size.0 + 2 * PAD.0 as i32, size.1 + 2 * PAD.1 as i32)
        }

        pub fn place(&self) -> Option<graphene::Rect> {
            self.place.get()
        }

        pub fn set_place(&self, place: Option<graphene::Rect>) {
            self.place.set(place);
            self.obj().queue_draw();
        }
    }
}

glib::wrapper! {
    /// The name of an icon, at a place on the page. It is only painted: a
    /// label would lay the page out again as the pointer arrives, and the
    /// click that follows can then be lost.
    pub struct Tip(ObjectSubclass<tip::Tip>) @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Tip {
    pub fn new() -> Self {
        let tip: Self = glib::Object::new();
        tip.add_css_class("tip");
        tip.set_can_target(false);
        tip
    }

    pub fn set_text(&self, text: &str) -> (i32, i32) {
        gtk::subclass::prelude::ObjectSubclassIsExt::imp(self).set_text(text)
    }

    pub fn place(&self) -> Option<gtk::graphene::Rect> {
        gtk::subclass::prelude::ObjectSubclassIsExt::imp(self).place()
    }

    pub fn set_place(&self, place: Option<gtk::graphene::Rect>) {
        gtk::subclass::prelude::ObjectSubclassIsExt::imp(self).set_place(place)
    }
}

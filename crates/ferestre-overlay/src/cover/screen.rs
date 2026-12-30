//! The cover's window: a game's last picture where the game was, which then steps
//! back to make room for what is being done, and comes forward again before the game
//! goes on.

use std::cell::{Cell, RefCell};

use gtk::graphene::{Point, Rect, Size};
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, gsk, pango, prelude::*};

/// All in milliseconds, of [`Clock`]'s. A picture that comes up over another window fades in; one
/// that comes up over its own game is there at once.
const FADES_IN: f64 = 200.0;
const FADES_OUT: f64 = 240.0;
const STEPS_BACK: f64 = 420.0;
const COMES_FORWARD: f64 = 300.0;
/// From one game's picture to the next one's.
const TURNS: f64 = 380.0;
/// How long the light in the line takes from one end to the other.
const LIGHT: f64 = 1700.0;
/// The longest step from one frame to the next.
const STEP: f64 = 34.0;
/// When it says how to take the picture away.
const HINT_AFTER: f64 = 6000.0;
/// How big the picture is once it has stepped back.
const SMALL: f32 = 0.62;
/// From how far back on the picture leaves room for the words below it.
const ROOM: f64 = 0.8;
/// The size of what is behind it, which is blurred: small, as nobody can tell.
const BEHIND: (f32, f32) = (384.0, 216.0);

/// What is shown of a game.
#[derive(Clone)]
pub struct Scene {
    pub name: String,
    pub picture: Option<gdk::Texture>,
    /// Where the game was, in GTK's pixels. `None`: it is not the game's last picture
    /// but its artwork, or nothing.
    pub rect: Option<Rect>,
    /// The part of the picture that is not black bars at its sides, of 1.
    pub part: Rect,
}

/// A scene, and what goes with it.
struct Shown {
    scene: Scene,
    behind: Option<gdk::Texture>,
    /// What is being done, and how to take the picture away.
    words: [&'static str; 2],
}

/// The time by which things move. It stands still while the first frames of a new
/// picture are made, which take long, and goes on slowly if others are late: so each
/// change is seen from its beginning to its end.
#[derive(Default)]
struct Clock {
    now: Cell<f64>,
    last: Cell<Option<f64>>,
}

impl Clock {
    /// A frame is about to be made, at this time.
    fn tick(&self, at: f64) {
        if let Some(last) = self.last.replace(Some(at)) {
            self.now.set(self.now.get() + (at - last).clamp(0.0, STEP));
        }
    }

    /// The next frame takes long.
    fn rest(&self) {
        self.last.set(None);
    }
}

/// A value on its way from one to another.
#[derive(Clone, Copy, Default)]
struct Way {
    from: f64,
    to: f64,
    began: f64,
    length: f64,
}

impl Way {
    fn at(value: f64) -> Way {
        Way {
            from: value,
            to: value,
            ..Way::default()
        }
    }

    fn value(self, now: f64) -> f64 {
        let part = ((now - self.began) / self.length.max(0.001)).clamp(0.0, 1.0);
        // Quick at first, then calm.
        self.from + (self.to - self.from) * (1.0 - (1.0 - part).powi(3))
    }

    fn go(&mut self, to: f64, now: f64, length: f64) {
        *self = Way {
            from: self.value(now),
            to,
            began: now,
            length,
        };
    }

    fn is_there(self, now: f64) -> bool {
        now >= self.began + self.length
    }
}

/// How the picture comes up.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// Over its own game, at once.
    AtOnce,
    /// Over something else.
    Fading,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct View {
        pub(super) scene: RefCell<Option<Shown>>,
        pub(super) before: RefCell<Option<Shown>>,
        pub(super) clock: Clock,
        pub(super) opacity: Cell<Way>,
        /// 0: where the game was. 1: stepped back.
        pub(super) back: Cell<Way>,
        /// From `before` to `scene`.
        pub(super) turn: Cell<Way>,
        /// The picture came up then, by the time of [`now`].
        pub(super) up: Cell<f64>,
        pub(super) is_still: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for View {
        const NAME: &'static str = "FerestreCover";
        type Type = super::View;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for View {}

    impl WidgetImpl for View {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.obj().draw(snapshot);
        }
    }
}

glib::wrapper! {
    pub struct View(ObjectSubclass<imp::View>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

fn now() -> f64 {
    glib::monotonic_time() as f64 / 1000.0
}

/// Where all of a picture is if this `part` of it is at `place`.
fn whole(place: &Rect, part: &Rect) -> Rect {
    let (width, height) = (place.width() / part.width(), place.height() / part.height());
    let (left, top) = (part.x() * width, part.y() * height);
    Rect::new(place.x() - left, place.y() - top, width, height)
}

fn mix(from: &Rect, to: &Rect, part: f32) -> Rect {
    let mix = |a: f32, b: f32| a + (b - a) * part;
    Rect::new(
        mix(from.x(), to.x()),
        mix(from.y(), to.y()),
        mix(from.width(), to.width()),
        mix(from.height(), to.height()),
    )
}

/// `size` in the middle of `within`, as big as it can be, or so that all is filled.
fn fit(size: (f32, f32), within: &Rect, fills: bool) -> Rect {
    let (across, down) = (within.width() / size.0, within.height() / size.1);
    let scale = if fills {
        across.max(down)
    } else {
        across.min(down)
    };
    let (width, height) = (size.0 * scale, size.1 * scale);
    Rect::new(
        within.x() + (within.width() - width) / 2.0,
        within.y() + (within.height() - height) / 2.0,
        width,
        height,
    )
}

/// Of this `part` of a picture.
fn size_of(texture: &gdk::Texture, part: &Rect) -> (f32, f32) {
    let (width, height) = (texture.width() as f32, texture.height() as f32);
    (width * part.width(), height * part.height())
}

impl View {
    fn new() -> View {
        let view: View = glib::Object::new();
        view.set_overflow(gtk::Overflow::Hidden);
        view.set_accessible_role(gtk::AccessibleRole::Presentation);
        view.set_hexpand(true);
        view.set_vexpand(true);
        view
    }

    fn length(&self, milliseconds: f64) -> f64 {
        if self.imp().is_still.get() {
            0.0
        } else {
            milliseconds
        }
    }

    fn change(&self, way: &Cell<Way>, to: f64, milliseconds: f64) {
        let mut going = way.get();
        let now = self.imp().clock.now.get();
        going.go(to, now, self.length(milliseconds));
        way.set(going);
    }

    fn show(&self, scene: Scene, words: [&'static str; 2], how: How) {
        let imp = self.imp();
        let is_first = imp.scene.borrow().is_none();
        let before = imp.scene.replace(Some(Shown {
            scene,
            behind: None,
            words,
        }));
        imp.before.replace(before);
        imp.clock.rest();
        imp.up.set(now());
        imp.turn.set(Way::at(0.0));
        self.change(&imp.turn, 1.0, TURNS);
        if is_first && how == How::AtOnce {
            imp.opacity.set(Way::at(1.0));
            imp.back.set(Way::at(0.0));
        } else {
            if is_first {
                imp.back.set(Way::at(1.0));
            }
            self.change(&imp.opacity, 1.0, FADES_IN);
            self.step_back();
        }
        self.queue_draw();
    }

    pub fn step_back(&self) {
        self.change(&self.imp().back, 1.0, STEPS_BACK);
    }

    fn come_forward(&self) {
        // Unless it is on its way.
        if self.imp().back.get().to > 0.0 {
            self.change(&self.imp().back, 0.0, COMES_FORWARD);
        }
    }

    fn say(&self, words: [&'static str; 2]) {
        if let Some(shown) = &mut *self.imp().scene.borrow_mut() {
            shown.words = words;
        }
        self.queue_draw();
    }

    /// The scene's picture, blurred and dark, for the room around it.
    fn behind(&self, picture: &gdk::Texture, part: &Rect) -> Option<gdk::Texture> {
        let all = Rect::new(0.0, 0.0, BEHIND.0, BEHIND.1);
        let snapshot = gtk::Snapshot::new();
        snapshot.append_color(&gdk::RGBA::BLACK, &all);
        // Its edges would let the black in.
        let wide = Rect::new(-24.0, -24.0, BEHIND.0 + 48.0, BEHIND.1 + 48.0);
        snapshot.push_blur(14.0);
        snapshot.append_scaled_texture(
            picture,
            gsk::ScalingFilter::Trilinear,
            &whole(&fit(size_of(picture, part), &wide, true), part),
        );
        snapshot.pop();
        let renderer = self.native()?.renderer()?;
        Some(renderer.render_texture(snapshot.to_node()?, Some(&all)))
    }

    fn draw(&self, snapshot: &gtk::Snapshot) {
        let imp = self.imp();
        let now = imp.clock.now.get();
        let all = Rect::new(0.0, 0.0, self.width() as f32, self.height() as f32);
        let (back, turn) = (imp.back.get().value(now), imp.turn.get().value(now));
        if back > 0.0 {
            // Not for the first frame, which has to be quick.
            if let Some(Shown {
                scene,
                behind: behind @ None,
                ..
            }) = &mut *imp.scene.borrow_mut()
            {
                let picture = scene.picture.as_ref();
                *behind = picture.and_then(|it| self.behind(it, &scene.part));
            }
        }
        snapshot.push_opacity(imp.opacity.get().value(now));
        snapshot.append_color(&gdk::RGBA::BLACK, &all);
        let (scene, before) = (imp.scene.borrow(), imp.before.borrow());
        if turn < 1.0 {
            if let Some(it) = &*before {
                self.draw_scene(snapshot, &all, it, back, -turn);
            }
        }
        if let Some(it) = &*scene {
            let comes = if before.is_some() { turn } else { 1.0 };
            snapshot.push_opacity(comes);
            self.draw_scene(snapshot, &all, it, back, 1.0 - comes);
            snapshot.pop();
            // One after the other: they are in the same place.
            if let Some(before) = before.as_ref().filter(|_| turn < 0.5) {
                self.draw_words(snapshot, &all, before, back, 1.0 - 2.0 * turn);
            }
            self.draw_words(snapshot, &all, it, back, 2.0 * comes - 1.0);
        }
        snapshot.pop();
    }

    /// `aside`: how far it is moved to the side, from the previous game's place to the
    /// next one's.
    fn draw_scene(
        &self,
        snapshot: &gtk::Snapshot,
        all: &Rect,
        Shown { scene, behind, .. }: &Shown,
        back: f64,
        aside: f64,
    ) {
        let (back, unit) = (back as f32, all.height() / 1080.0);
        if let Some(behind) = behind {
            snapshot.push_opacity(f64::from(if scene.rect.is_some() { back } else { 1.0 }));
            snapshot.append_scaled_texture(
                behind,
                gsk::ScalingFilter::Linear,
                &fit(BEHIND, all, true),
            );
            snapshot.append_color(&gdk::RGBA::new(0.02, 0.02, 0.03, 0.62), all);
            snapshot.pop();
        }
        let Some(picture) = &scene.picture else {
            let stops = [
                gsk::ColorStop::new(0.0, gdk::RGBA::new(0.13, 0.14, 0.18, 1.0)),
                gsk::ColorStop::new(1.0, gdk::RGBA::new(0.04, 0.04, 0.05, 1.0)),
            ];
            let (x, y) = (all.width() / 2.0, all.height() / 2.0);
            let middle = Point::new(x, y);
            snapshot.append_radial_gradient(all, &middle, x, y, 0.0, 1.0, &stops);
            return;
        };
        // Of an artwork only a part would fill the screen, so it stays small.
        let (there, shape) = match scene.rect {
            Some(rect) => {
                let (width, height) = (rect.width(), rect.height());
                let there = Rect::new(
                    rect.x() + scene.part.x() * width,
                    rect.y() + scene.part.y() * height,
                    scene.part.width() * width,
                    scene.part.height() * height,
                );
                (there, (there.width(), there.height()))
            }
            None => (*all, size_of(picture, &scene.part)),
        };
        let room = Rect::new(
            all.x() + all.width() * (1.0 - SMALL) / 2.0,
            all.y() + all.height() * 0.13,
            all.width() * SMALL,
            all.height() * SMALL,
        );
        let small = fit(shape, &room, false);
        let is_own = scene.rect.is_some();
        let mut card = if is_own {
            mix(&there, &small, back)
        } else {
            small
        };
        card.offset(aside as f32 * all.width() * 0.05, 0.0);
        let round = 14.0 * unit * if is_own { back } else { 1.0 };
        let edge = gsk::RoundedRect::from_rect(card, round);
        if back > 0.0 {
            let shade = gdk::RGBA::new(0.0, 0.0, 0.0, 0.55 * back);
            snapshot.append_outset_shadow(&edge, &shade, 0.0, 14.0 * unit, 0.0, 44.0 * unit);
        }
        snapshot.push_rounded_clip(&edge);
        let filter = if back > 0.0 {
            gsk::ScalingFilter::Trilinear
        } else {
            gsk::ScalingFilter::Linear
        };
        snapshot.append_scaled_texture(picture, filter, &whole(&card, &scene.part));
        snapshot.pop();
        let line = gdk::RGBA::new(1.0, 1.0, 1.0, 0.10 * back);
        snapshot.append_border(&edge, &[unit; 4], &[line; 4]);
    }

    fn draw_words(
        &self,
        snapshot: &gtk::Snapshot,
        all: &Rect,
        Shown { scene, words, .. }: &Shown,
        back: f64,
        light: f64,
    ) {
        // Not over the picture.
        let light = light * ((back - ROOM) / (1.0 - ROOM));
        if light <= 0.0 || back <= ROOM {
            return;
        }
        let imp = self.imp();
        let unit = all.height() / 1080.0;
        // Without a picture they are all there is.
        let top = if scene.picture.is_some() { 0.80 } else { 0.44 };
        let top = all.height() * top;
        snapshot.push_opacity(light);
        self.write(
            snapshot,
            all,
            &scene.name,
            top,
            34.0 * unit,
            pango::Weight::Bold,
            1.0,
        );
        let below = top + 54.0 * unit;
        self.write(
            snapshot,
            all,
            words[0],
            below,
            21.0 * unit,
            pango::Weight::Normal,
            0.8,
        );

        let (width, height) = (240.0 * unit, 3.0 * unit);
        let line = Rect::new(
            (all.width() - width) / 2.0,
            top + 104.0 * unit,
            width,
            height,
        );
        snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(line, height / 2.0));
        snapshot.append_color(&gdk::RGBA::new(1.0, 1.0, 1.0, 0.18), &line);
        if !imp.is_still.get() {
            let part = (imp.clock.now.get() % LIGHT / LIGHT) as f32;
            let light = width * 0.45;
            let left = line.x() - light + (width + light) * part;
            let place = Rect::new(left, line.y(), light, height);
            let clear = gdk::RGBA::new(1.0, 1.0, 1.0, 0.0);
            let stops = [(0.0, clear), (0.5, gdk::RGBA::WHITE), (1.0, clear)];
            snapshot.append_linear_gradient(
                &place,
                &Point::new(left, 0.0),
                &Point::new(left + light, 0.0),
                &stops.map(|(at, colour)| gsk::ColorStop::new(at, colour)),
            );
        }
        snapshot.pop();
        let hint = ((now() - imp.up.get() - HINT_AFTER) / 400.0).clamp(0.0, 1.0);
        if hint > 0.0 {
            let top = top + 132.0 * unit;
            let light = 0.8 * hint as f32;
            self.write(
                snapshot,
                all,
                words[1],
                top,
                21.0 * unit,
                pango::Weight::Normal,
                light,
            );
        }
        snapshot.pop();
    }

    /// A line in the middle.
    #[allow(clippy::too_many_arguments)]
    fn write(
        &self,
        snapshot: &gtk::Snapshot,
        all: &Rect,
        text: &str,
        top: f32,
        size: f32,
        weight: pango::Weight,
        light: f32,
    ) {
        let layout = self.create_pango_layout(Some(text));
        let mut font = pango::FontDescription::new();
        font.set_family("sans-serif");
        font.set_weight(weight);
        font.set_absolute_size(f64::from(size) * f64::from(pango::SCALE));
        layout.set_font_description(Some(&font));
        let width = all.width() * 0.8;
        layout.set_width((width * pango::SCALE as f32) as i32);
        layout.set_ellipsize(pango::EllipsizeMode::End);
        layout.set_alignment(pango::Alignment::Center);
        snapshot.save();
        snapshot.translate(&Point::new((all.width() - width) / 2.0, top));
        snapshot.append_layout(&layout, &gdk::RGBA::new(1.0, 1.0, 1.0, light));
        snapshot.restore();
    }
}

/// The window on one monitor.
pub struct Screen {
    pub window: gtk::Window,
    pub monitor: gdk::Monitor,
    view: View,
}

impl Screen {
    /// `prepare` makes the window a cover, before it is there.
    pub fn new(monitor: &gdk::Monitor, prepare: impl FnOnce(&gtk::Window)) -> Screen {
        let view = View::new();
        let window = gtk::Window::builder().child(&view).build();
        window.add_css_class("cover");
        window.set_cursor_from_name(Some("none"));
        prepare(&window);
        let settings = window.settings();
        view.imp()
            .is_still
            .set(!settings.is_gtk_enable_animations());
        view.add_tick_callback(|view, clock| {
            view.imp().clock.tick(clock.frame_time() as f64 / 1000.0);
            view.queue_draw();
            glib::ControlFlow::Continue
        });
        Screen {
            window,
            monitor: monitor.clone(),
            view,
        }
    }

    /// Show it, and call `there` once it is on the screen.
    pub fn show(
        &self,
        scene: Scene,
        words: [&'static str; 2],
        how: How,
        there: impl FnOnce() + 'static,
    ) {
        self.view.show(scene, words, how);
        self.window.present();
        let there = Cell::new(Some(there));
        let frames = Cell::new(0);
        self.view.add_tick_callback(move |view, clock| {
            // The desktop asks for the next frame once it has this one.
            frames.set(frames.get() + 1);
            let is_seen = clock
                .timings(clock.frame_counter() - 1)
                .is_some_and(|it| it.is_complete());
            if frames.get() < 2 || !(is_seen || frames.get() >= 4) {
                return glib::ControlFlow::Continue;
            }
            if how == How::AtOnce {
                view.step_back();
            }
            if let Some(there) = there.take() {
                there();
            }
            glib::ControlFlow::Break
        });
    }

    pub fn say(&self, words: [&'static str; 2]) {
        self.view.say(words);
    }

    /// The game is about to go on: the picture goes back to where the game is.
    pub fn come_forward(&self) {
        self.view.come_forward();
    }

    /// Go away, and call `gone` then. With `forward`, first back to where the game is.
    pub fn leave(&self, forward: bool, gone: impl FnOnce() + 'static) {
        let gone = Cell::new(Some(gone));
        let has_picture = self
            .view
            .imp()
            .scene
            .borrow()
            .as_ref()
            .is_some_and(|it| it.scene.rect.is_some());
        let comes_forward = Cell::new(forward && has_picture);
        if comes_forward.get() {
            self.view.come_forward();
        } else {
            self.view.change(&self.view.imp().opacity, 0.0, FADES_OUT);
        }
        self.view.add_tick_callback(move |view, _| {
            let imp = view.imp();
            let now = imp.clock.now.get();
            if comes_forward.get() {
                if imp.back.get().is_there(now) {
                    comes_forward.set(false);
                    view.change(&imp.opacity, 0.0, FADES_OUT);
                }
                return glib::ControlFlow::Continue;
            }
            if !imp.opacity.get().is_there(now) {
                return glib::ControlFlow::Continue;
            }
            if let Some(gone) = gone.take() {
                gone();
            }
            glib::ControlFlow::Break
        });
    }

    /// The whole of it, in GTK's pixels.
    pub fn size(&self) -> Size {
        let area = self.monitor.geometry();
        Size::new(area.width() as f32, area.height() as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_way_starts_from_where_the_last_one_was() {
        let mut way = Way::at(1.0);
        way.go(0.0, 100.0, 100.0);
        assert_eq!(way.value(100.0), 1.0);
        let half = way.value(150.0);
        assert!(half > 0.0 && half < 0.5);
        way.go(1.0, 150.0, 100.0);
        assert_eq!(way.value(150.0), half);
        assert!(way.is_there(250.0) && way.value(250.0) == 1.0);
        // Without animations it is there at once.
        way.go(0.0, 300.0, 0.0);
        assert_eq!(way.value(300.0 + 0.1), 0.0);
    }

    #[test]
    fn a_slow_frame_takes_nothing_from_a_change() {
        let clock = Clock::default();
        let mut way = Way::at(0.0);
        way.go(1.0, clock.now.get(), 200.0);
        // The window comes up, and its first frame takes long.
        clock.tick(5000.0);
        assert_eq!(way.value(clock.now.get()), 0.0);
        clock.tick(5900.0);
        let first = way.value(clock.now.get());
        assert!(first > 0.0 && first < 0.5, "{first}");
        // At 60 Hz it takes as long as it says.
        for n in 1..=10 {
            clock.tick(5900.0 + f64::from(n) * 16.6);
        }
        assert!(way.is_there(clock.now.get()));
        // The next picture.
        clock.rest();
        let now = clock.now.get();
        clock.tick(9000.0);
        assert_eq!(clock.now.get(), now);
    }

    #[test]
    fn black_bars_are_left_out() {
        let half = Rect::new(0.25, 0.0, 0.5, 1.0);
        let place = Rect::new(1280.0, 0.0, 2560.0, 1440.0);
        assert_eq!(whole(&place, &half), Rect::new(0.0, 0.0, 5120.0, 1440.0));
    }

    #[test]
    fn a_picture_keeps_its_shape() {
        let screen = Rect::new(0.0, 0.0, 5120.0, 1440.0);
        let within = fit((2560.0, 1440.0), &screen, false);
        assert_eq!((within.x(), within.width()), (1280.0, 2560.0));
        let over = fit((2560.0, 1440.0), &screen, true);
        assert_eq!((over.width(), over.height()), (5120.0, 2880.0));
        assert_eq!(over.y(), -720.0);
    }
}

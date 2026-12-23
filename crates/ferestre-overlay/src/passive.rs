//! Small windows over the game that nobody can click: the pinned widgets and
//! the notice of an unlocked achievement. The game keeps the input, and
//! clicks go through to it.

use gtk::prelude::*;
use gtk::{cairo, gdk};

use crate::bar::Shell;
use crate::game::{GameWindow, Rect};

pub struct Passive {
    window: gtk::Window,
}

/// How the game's output looks from GTK: which monitor, where it is, and how
/// many of the display's pixels make one of GTK's.
pub struct Screen {
    /// On layer-shell only.
    pub monitor: Option<gdk::Monitor>,
    /// The output's corner, in X11 pixels. For X11 only.
    pub corner: (i32, i32),
    pub scale: i32,
}

impl Passive {
    /// A window with a widget, for a place on the output in GTK's pixels. It is
    /// not on screen yet.
    pub fn new(shell: &Shell, screen: &Screen, child: &gtk::Widget, at: Rect) -> Self {
        let window = gtk::Window::builder()
            .title("Ferestre bar")
            .decorated(false)
            .resizable(false)
            .focusable(false)
            .can_focus(false)
            .css_classes(["passive"])
            .default_width(at.width)
            .default_height(at.height)
            .child(child)
            .build();
        window.connect_map(|window| {
            if let Some(surface) = window.surface() {
                surface.set_input_region(&cairo::Region::create());
            }
        });
        match shell {
            Shell::Layer(layer) => {
                layer.prepare_passive(&window, (at.x, at.y));
                if let Some(monitor) = &screen.monitor {
                    layer.set_monitor(&window, monitor);
                }
            }
            Shell::X11(grabber) => {
                WidgetExt::realize(&window);
                if !WidgetExt::display(&window).is_composited() {
                    window.add_css_class("square");
                }
                grabber.prepare(
                    &window,
                    screen.corner.0 + at.x * screen.scale,
                    screen.corner.1 + at.y * screen.scale,
                );
                // Before it is on screen: a click in between is the game's.
                if let Some(surface) = window.surface() {
                    surface.set_input_region(&cairo::Region::create());
                }
            }
        }
        Passive { window }
    }

    /// Shows it, or hides it while another window is in front.
    pub fn set_shown(&self, shown: bool) {
        if self.window.is_visible() != shown {
            self.window.set_visible(shown);
        }
    }

    pub fn window(&self) -> &gtk::Window {
        &self.window
    }
}

impl Drop for Passive {
    fn drop(&mut self) {
        self.window.set_child(gtk::Widget::NONE);
        self.window.destroy();
    }
}

/// The game's part of its output, in GTK's pixels from the output's corner.
pub fn part_of(game: &GameWindow, whole: Rect) -> Rect {
    game.output.rect.convert(game.visible, whole)
}

//! The on-screen keyboard, for a controller in the chat. Every key goes to
//! the chat at once; nothing typed is kept here.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;

use crate::widgets::name;

/// What the two keys that are not text send, as a terminal would.
pub const ENTER: &str = "\n";
pub const ERASE: &str = "\u{8}";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layer {
    Lower,
    /// One capital, then small letters again.
    Upper,
    Signs,
}

fn rows(layer: Layer) -> [&'static str; 4] {
    match layer {
        Layer::Lower => ["1234567890", "qwertyuiop", "asdfghjkl'", "zxcvbnm,.?"],
        Layer::Upper => ["1234567890", "QWERTYUIOP", "ASDFGHJKL\"", "ZXCVBNM;:!"],
        Layer::Signs => ["@#€$%&*()=", "+-_/\\|<>[]", "~^`°§{}«»•", "ăâîșțéèüöñ"],
    }
}

type Act = Box<dyn Fn(&Keyboard, &gtk::Button)>;

pub struct Keyboard {
    pub root: gtk::Box,
    keys: Vec<Vec<gtk::Button>>,
    shift: gtk::Button,
    signs: gtk::Button,
    layer: Cell<Layer>,
    typed: Box<dyn Fn(&str)>,
    hide: RefCell<Option<Box<dyn Fn()>>>,
}

impl Keyboard {
    pub fn new(typed: impl Fn(&str) + 'static) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
        root.add_css_class("panel");
        root.add_css_class("keyboard");
        root.set_visible(false);
        let cap = |text: &str| {
            gtk::Button::builder()
                .label(text)
                .css_classes(["cap"])
                .build()
        };
        let keys: Vec<Vec<_>> = rows(Layer::Lower)
            .iter()
            .map(|row| {
                let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                let keys: Vec<_> = row.chars().map(|_| cap("")).collect();
                for key in &keys {
                    line.append(key);
                }
                root.append(&line);
                keys
            })
            .collect();
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let (shift, signs, space) = (cap("Shift"), cap("#+="), cap("Space"));
        let (erase, enter, done) = (cap("Erase"), cap("Enter"), cap("Hide"));
        space.set_hexpand(true);
        for key in [&shift, &signs, &space, &erase, &enter, &done] {
            key.add_css_class("word");
            line.append(key);
        }
        root.append(&line);
        let keyboard = Rc::new(Keyboard {
            root,
            keys,
            shift,
            signs,
            layer: Cell::new(Layer::Lower),
            typed: Box::new(typed),
            hide: RefCell::new(None),
        });
        let on = |button: &gtk::Button, act: Act| {
            let keyboard = Rc::downgrade(&keyboard);
            button.connect_clicked(move |button| {
                if let Some(keyboard) = keyboard.upgrade() {
                    act(&keyboard, button);
                }
            });
        };
        for key in keyboard.keys.iter().flatten() {
            on(
                key,
                Box::new(|keyboard, key| {
                    (keyboard.typed)(&key.label().unwrap_or_default());
                    if keyboard.layer.get() == Layer::Upper {
                        keyboard.show_layer(Layer::Lower);
                    }
                }),
            );
        }
        for (key, text) in [(&space, " "), (&erase, ERASE), (&enter, ENTER)] {
            on(key, Box::new(move |keyboard, _| (keyboard.typed)(text)));
        }
        on(
            &keyboard.shift,
            Box::new(|keyboard, _| keyboard.turn(Layer::Upper)),
        );
        on(
            &keyboard.signs,
            Box::new(|keyboard, _| keyboard.turn(Layer::Signs)),
        );
        on(
            &done,
            Box::new(|keyboard, _| {
                if let Some(hide) = &*keyboard.hide.borrow() {
                    hide();
                }
            }),
        );
        keyboard.show_layer(Layer::Lower);
        keyboard
    }

    pub fn on_hide(&self, hide: impl Fn() + 'static) {
        self.hide.replace(Some(Box::new(hide)));
    }

    fn turn(&self, layer: Layer) {
        self.show_layer(if self.layer.get() == layer {
            Layer::Lower
        } else {
            layer
        });
    }

    fn show_layer(&self, layer: Layer) {
        self.layer.set(layer);
        for (keys, row) in self.keys.iter().zip(rows(layer)) {
            for (key, letter) in keys.iter().zip(row.chars()) {
                key.set_label(&letter.to_string());
            }
        }
        for (key, on) in [(&self.shift, Layer::Upper), (&self.signs, Layer::Signs)] {
            if on == layer {
                key.add_css_class("on");
            } else {
                key.remove_css_class("on");
            }
        }
        name(&self.shift, "Shift");
        name(&self.signs, "Signs and accents");
    }

    pub fn show(&self, on: bool) {
        if on && !self.root.is_visible() {
            self.show_layer(Layer::Lower);
            self.root.set_visible(true);
            self.keys[1][0].grab_focus();
        } else if !on {
            self.root.set_visible(false);
        }
    }

    pub fn is_shown(&self) -> bool {
        self.root.is_visible()
    }

    /// The keys a controller has buttons for.
    pub fn send(&self, text: &str) {
        (self.typed)(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layers_have_the_same_shape() {
        for layer in [Layer::Lower, Layer::Upper, Layer::Signs] {
            for row in rows(layer) {
                assert_eq!(row.chars().count(), 10, "{row}");
            }
        }
    }
}

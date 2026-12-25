//! The same one-to-one text field for the launcher and the overlay.
use ferestre_core::bar::social::people::{Command, PersonId, View};
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub struct Composer {
    pub root: gtk::Box,
    pub entry: gtk::Entry,
    pub send: gtk::Button,
    peer: RefCell<Option<PersonId>>,
    submitted: Cell<Option<(u64, u64)>>,
}

impl Composer {
    pub fn new() -> Rc<Self> {
        let entry = gtk::Entry::builder()
            .placeholder_text("Message")
            .hexpand(true)
            .width_chars(8)
            .input_hints(gtk::InputHints::PRIVATE)
            .build();
        entry.update_property(&[gtk::accessible::Property::Label("Message")]);
        let send = gtk::Button::with_label("Send");
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        root.append(&entry);
        root.append(&send);
        let composer = Rc::new(Self {
            root,
            entry,
            send,
            peer: RefCell::default(),
            submitted: Cell::default(),
        });
        let weak = Rc::downgrade(&composer);
        composer.entry.connect_activate(move |_| {
            if let Some(c) = weak.upgrade().filter(|c| c.send.is_sensitive()) {
                c.send.emit_clicked();
            }
        });
        let weak = Rc::downgrade(&composer);
        composer.entry.connect_changed(move |_| {
            if let Some(c) = weak.upgrade() {
                c.update_button();
            }
        });
        composer.update_button();
        composer
    }

    fn update_button(&self) {
        let text = self.entry.text();
        let long = text.chars().count() > 256;
        self.send
            .set_sensitive(self.entry.is_editable() && !long && !text.trim().is_empty());
        self.entry
            .set_tooltip_text(long.then_some("Messages can have up to 256 characters"));
        if long {
            self.entry.add_css_class("error");
        } else {
            self.entry.remove_css_class("error");
        }
    }

    pub fn reset(&self) {
        self.peer.take();
        self.submitted.set(None);
        self.entry.set_text("");
    }

    pub fn draw(&self, view: &View, peer: Option<&PersonId>) {
        let peer = peer.filter(|id| view.can_write(id));
        if self.peer.borrow().as_ref() != peer {
            self.reset();
            self.peer.replace(peer.cloned());
        }
        self.root.set_visible(peer.is_some());
        // A redraw can arrive before the worker has even seen the command.
        if let Some((attempt, sent)) = self.submitted.get() {
            if view.attempt == attempt || view.sending {
                self.send.set_label("Sending…");
                return;
            }
            self.submitted.set(None);
            if view.sent != sent {
                self.entry.set_text("");
            }
        }
        self.entry.set_editable(!view.sending);
        self.send
            .set_label(if view.sending { "Sending…" } else { "Send" });
        self.update_button();
    }

    pub fn submit(&self, view: &View) -> Option<Command> {
        if self.submitted.get().is_some() {
            return None;
        }
        let command = view.send_text(self.peer.borrow().as_ref()?, &self.entry.text())?;
        self.submitted.set(Some((view.attempt, view.sent)));
        self.entry.grab_focus_without_selecting();
        self.entry.set_editable(false);
        self.update_button();
        Some(command)
    }
}

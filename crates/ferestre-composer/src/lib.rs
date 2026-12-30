//! The same one-to-one text field for the launcher and the overlay.
use ferestre_core::bar::social::people::{text_problem, Command, PersonId, View};
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

pub struct Composer {
    pub root: gtk::Box,
    pub entry: gtk::Entry,
    pub send: gtk::Button,
    peer: RefCell<Option<PersonId>>,
    /// Whether a message to them could go out now.
    ready: Cell<bool>,
    /// The messages that were sent again or taken back here. A redraw can arrive
    /// before the worker has even seen that.
    done: RefCell<HashSet<u64>>,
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
            ready: Cell::default(),
            done: RefCell::default(),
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
        let problem = text_problem(&text);
        let is_whole = problem.is_none() && !text.trim().is_empty();
        self.send.set_sensitive(self.ready.get() && is_whole);
        self.entry.set_tooltip_text(problem);
        if problem.is_some() {
            self.entry.add_css_class("error");
        } else {
            self.entry.remove_css_class("error");
        }
    }

    pub fn reset(&self) {
        self.peer.take();
        self.entry.set_text("");
    }

    /// For the chat that is open. What was typed for somebody stays while other
    /// pages are shown, up to the chat of another person.
    pub fn draw(&self, view: &View, peer: &PersonId) {
        let peer = Some(peer).filter(|id| view.can_write(id));
        if self.peer.borrow().as_ref() != peer {
            self.reset();
            self.peer.replace(peer.cloned());
        }
        self.root.set_visible(peer.is_some());
        self.ready.set(peer.is_some_and(|id| view.takes_text(id)));
        self.update_button();
    }

    /// The message is in [`View::outbox`] from now on, so the field is free.
    pub fn submit(&self, view: &View) -> Option<Command> {
        let command = view.send_text(self.peer.borrow().as_ref()?, &self.entry.text())?;
        self.entry.set_text("");
        self.entry.grab_focus_without_selecting();
        Some(command)
    }

    /// For the button of a message that is stuck.
    pub fn send_again(&self, key: u64) -> Option<Command> {
        let is_first = self.done.borrow_mut().insert(key);
        // The button goes, and the focus is not to go anywhere.
        self.entry.grab_focus_without_selecting();
        is_first.then_some(Command::SendAgain(key))
    }

    /// The same. Its text comes before what was typed since.
    pub fn take_back(&self, view: &View, key: u64) -> Option<Command> {
        let own = view.outbox.iter().find(|own| own.key() == key)?;
        if !own.is_stuck() || !self.done.borrow_mut().insert(key) {
            return None;
        }
        let typed = self.entry.text();
        let text = [own.text(), typed.as_str()].join(" ");
        self.entry.set_text(text.trim_end());
        self.entry.grab_focus_without_selecting();
        self.entry.set_position(-1);
        Some(Command::TakeBack(key))
    }
}

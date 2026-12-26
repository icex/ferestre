//! A list of [`Row`]s that keeps what the person is on: rows are moved and
//! changed in place by their key, so the focus stays with whom it is on, and at
//! the same height on the screen, while the others come and go around it.
use super::rows::{icon, Face, Fix, Go, Key, Row};
use super::*;

/// How many rows are made at once. The next are made when they come near.
const STEP: usize = 60;
const GAP: i32 = 2;

/// What a row asks of the page.
pub(super) enum Wish {
    SendText,
    /// A message that is stuck, by its key.
    SendAgain(u64),
    TakeBack(u64),
    Go(Go),
    /// The menu of a person, at the widget.
    Menu(PersonId, gtk::Widget),
    Back,
    /// The open chat shows another part of itself.
    Scrolled,
    /// A list does.
    Listed,
    Fix(Fix),
}

pub(super) type Ask = Rc<dyn Fn(Wish)>;

struct Parts {
    main: gtk::Button,
    face: Rc<Portrait>,
    icon: gtk::Image,
    aside: gtk::Label,
    line: gtk::Label,
    end: gtk::Label,
    headset: gtk::Image,
    count: gtk::Label,
    dot: gtk::Box,
    busy: gtk::Spinner,
    actions: gtk::Box,
    more: gtk::Button,
}

struct RowView {
    row: RefCell<Row>,
    root: gtk::Box,
    title: gtk::Label,
    /// A heading has none.
    parts: Option<Parts>,
}

fn label(classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(classes.to_vec())
        .build()
}

pub(super) fn icon_button(icon: &str, name: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(name)
        .valign(gtk::Align::Center)
        .css_classes(["flat", "circular"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    button
}

impl RowView {
    fn new(row: &Row, art: &Rc<Art>, ask: &Ask) -> Rc<RowView> {
        let root = gtk::Box::builder().css_classes(["friend-row"]).build();
        if row.is_heading() {
            root.add_css_class("heading");
            let title = label(&["friend-heading"]);
            title.set_accessible_role(gtk::AccessibleRole::Heading);
            root.append(&title);
            let view = Rc::new(RowView {
                row: RefCell::new(row.clone()),
                root,
                title,
                parts: None,
            });
            view.draw(row, art, ask);
            return view;
        }
        let title = label(&["friend-name"]);
        let parts = Parts {
            main: gtk::Button::builder()
                .hexpand(true)
                .css_classes(["flat", "friend-main"])
                .build(),
            face: Portrait::new(40),
            icon: gtk::Image::builder()
                .pixel_size(20)
                .width_request(40)
                .height_request(40)
                .valign(gtk::Align::Center)
                .css_classes(["friend-icon"])
                .build(),
            aside: label(&["friend-aside", "dim-label"]),
            line: label(&["friend-line", "dim-label"]),
            end: gtk::Label::builder()
                .css_classes(["friend-line", "dim-label"])
                .build(),
            headset: gtk::Image::from_icon_name("friends-headset-symbolic"),
            count: gtk::Label::builder()
                .css_classes(["nav-count", "friend-count"])
                .valign(gtk::Align::Center)
                .build(),
            dot: gtk::Box::builder()
                .css_classes(["friend-unread"])
                .valign(gtk::Align::Center)
                .build(),
            busy: gtk::Spinner::new(),
            actions: gtk::Box::new(gtk::Orientation::Horizontal, 4),
            more: icon_button("view-more-symbolic", ""),
        };
        parts
            .headset
            .set_tooltip_text(Some("In a party you can join"));
        parts.more.add_css_class(MORE);
        if row.key == Key::Xbox {
            // What went wrong is a whole sentence.
            parts.line.set_wrap(true);
            parts.line.set_lines(3);
        }

        let names = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        names.append(&title);
        parts.aside.set_hexpand(true);
        names.append(&parts.aside);
        names.append(&parts.end);
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(1)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        text.append(&names);
        text.append(&parts.line);
        let inside = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        inside.append(&parts.face.root);
        inside.append(&parts.icon);
        inside.append(&text);
        for part in [
            parts.headset.upcast_ref::<gtk::Widget>(),
            parts.count.upcast_ref(),
            parts.dot.upcast_ref(),
            parts.busy.upcast_ref(),
        ] {
            inside.append(part);
        }
        parts.main.set_child(Some(&inside));
        root.append(&parts.main);
        root.append(&parts.actions);
        root.append(&parts.more);

        let view = Rc::new(RowView {
            row: RefCell::new(row.clone()),
            root,
            title,
            parts: Some(parts),
        });
        view.connect(ask);
        view.draw(row, art, ask);
        view
    }

    fn connect(self: &Rc<Self>, ask: &Ask) {
        let Some(parts) = &self.parts else { return };
        let (weak, asked) = (Rc::downgrade(self), ask.clone());
        parts.main.connect_clicked(move |_| {
            let go = weak.upgrade().and_then(|view| view.row.borrow().go.clone());
            if let Some(go) = go {
                asked(Wish::Go(go));
            }
        });
        let menu = {
            let (weak, asked) = (Rc::downgrade(self), ask.clone());
            Rc::new(move |from_button: bool| {
                let Some(view) = weak.upgrade() else { return };
                let person = view.row.borrow().menu.clone();
                if let (Some(person), Some(parts)) = (person, &view.parts) {
                    let at: gtk::Widget = if from_button {
                        parts.more.clone().upcast()
                    } else {
                        parts.main.clone().upcast()
                    };
                    asked(Wish::Menu(person, at));
                }
            })
        };
        let open = menu.clone();
        parts.more.connect_clicked(move |_| open(true));
        let click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        let open = menu.clone();
        click.connect_pressed(move |_, _, _, _| open(false));
        self.root.add_controller(click);
        let hold = gtk::GestureLongPress::builder().touch_only(true).build();
        hold.connect_pressed(move |gesture, _, _| {
            // Not a press of the row as well.
            gesture.set_state(gtk::EventSequenceState::Claimed);
            menu(false);
        });
        self.root.add_controller(hold);
    }

    fn update(&self, row: &Row, art: &Rc<Art>, ask: &Ask) {
        if *self.row.borrow() != *row {
            self.draw(row, art, ask);
        }
    }

    fn draw(&self, row: &Row, art: &Rc<Art>, ask: &Ask) {
        let had = self.row.replace(row.clone()).buttons;
        self.title.set_label(&row.title);
        let Some(parts) = &self.parts else { return };
        match &row.face {
            Face::Person { name, url, badge } => {
                parts.face.set(name, *badge);
                art.want(&parts.face.picture, url.as_deref(), FACE_PX);
            }
            Face::Icon(name) => parts.icon.set_icon_name(Some(name)),
        }
        let is_person = matches!(row.face, Face::Person { .. });
        parts.face.root.set_visible(is_person);
        parts.icon.set_visible(!is_person);
        // It pushes what is behind it to the end, also when it is empty.
        parts.aside.set_label(&row.aside);
        for (label, text) in [(&parts.line, &row.line), (&parts.end, &row.end)] {
            label.set_label(text);
            label.set_visible(!text.is_empty());
        }
        parts.headset.set_visible(row.headset);
        parts.count.set_label(&row.count.to_string());
        parts.count.set_visible(row.count > 0);
        parts.dot.set_visible(row.unread);
        parts.busy.set_visible(row.busy);
        parts.busy.set_spinning(row.busy);
        for (class, is) in [("current", row.current), ("unread", row.unread)] {
            if is {
                self.root.add_css_class(class);
            } else {
                self.root.remove_css_class(class);
            }
        }
        parts.main.update_property(&[
            gtk::accessible::Property::Label(&row.name()),
            gtk::accessible::Property::Description(&row.about()),
        ]);
        // Among chats a group has the room of the button, for one straight edge.
        parts
            .more
            .set_visible(row.menu.is_some() || matches!(row.key, Key::Group(_)));
        parts.more.set_child_visible(row.menu.is_some());
        let more = format!("More options for {}", row.title);
        parts.more.set_tooltip_text(Some("More options"));
        parts
            .more
            .update_property(&[gtk::accessible::Property::Label(&more)]);
        // The model leaves a button out while it does what it says. It stays
        // here until that is over, and the focus on it.
        if row.busy && !had.is_empty() {
            self.row.borrow_mut().buttons = had;
        } else if had != row.buttons || parts.actions.first_child().is_none() {
            self.draw_buttons(parts, row, ask);
        }
    }

    fn draw_buttons(&self, parts: &Parts, row: &Row, ask: &Ask) {
        let had_focus = holds_focus(&parts.actions);
        if had_focus {
            parts.main.grab_focus();
        }
        while let Some(old) = parts.actions.first_child() {
            parts.actions.remove(&old);
        }
        for item in &row.buttons {
            let button = icon_button(icon(item.act), item.label);
            button.update_property(&[gtk::accessible::Property::Label(&format!(
                "{} from {}",
                item.label, row.title
            ))]);
            let (item, ask) = (item.clone(), ask.clone());
            button.connect_clicked(move |_| ask(Wish::Go(Go::Do(item.clone()))));
            parts.actions.append(&button);
        }
    }

    fn height(&self, width: i32) -> i32 {
        self.root.measure(gtk::Orientation::Vertical, width).1
    }
}

pub(super) struct List {
    pub scroll: gtk::ScrolledWindow,
    rows: gtk::Box,
    all: RefCell<Vec<Row>>,
    drawn: RefCell<Vec<Rc<RowView>>>,
    most: Cell<usize>,
    growing: Cell<bool>,
    art: Rc<Art>,
    ask: Ask,
}

impl List {
    pub fn new(art: &Rc<Art>, ask: &Ask) -> Rc<List> {
        let rows = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(GAP)
            .css_classes(["friend-list"])
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&rows)
            .build();
        let list = Rc::new(List {
            scroll,
            rows,
            all: RefCell::default(),
            drawn: RefCell::default(),
            most: Cell::new(STEP),
            growing: Cell::new(false),
            art: art.clone(),
            ask: ask.clone(),
        });
        let adjustment = list.scroll.vadjustment();
        let weak = Rc::downgrade(&list);
        adjustment.connect_value_changed(move |_| {
            if let Some(list) = weak.upgrade() {
                list.grow();
                (list.ask)(Wish::Listed);
            }
        });
        let weak = Rc::downgrade(&list);
        adjustment.connect_changed(move |_| {
            if let Some(list) = weak.upgrade() {
                list.grow();
            }
        });
        list
    }

    /// The next rows, once the end of these comes near.
    fn grow(self: &Rc<Self>) {
        let adjustment = self.scroll.vadjustment();
        let left = adjustment.upper() - adjustment.value() - adjustment.page_size();
        let is_all = self.drawn.borrow().len() >= self.all.borrow().len();
        if is_all || left > adjustment.page_size().max(400.0) || self.growing.replace(true) {
            return;
        }
        let list = self.clone();
        // This may be in the middle of a layout.
        glib::idle_add_local_once(move || {
            list.growing.set(false);
            list.most.set(list.most.get() + STEP);
            list.draw();
        });
    }

    /// Another list altogether: from its start.
    pub fn restart(&self) {
        self.most.set(STEP);
        self.scroll.vadjustment().set_value(0.0);
    }

    pub fn show(&self, mut rows: Vec<Row>) {
        let mut seen = std::collections::HashSet::new();
        rows.retain(|row| seen.insert(row.key.clone()));
        self.all.replace(rows);
        self.draw();
    }

    fn draw(&self) {
        let before = self.drawn.borrow().clone();
        let on = before.iter().position(|view| holds_focus(&view.root));
        let on_key = on.map(|at| before[at].row.borrow().key.clone());
        let all = self.all.borrow().clone();
        // Whoever has the focus stays in the part that is drawn.
        if let Some(at) = all.iter().position(|row| Some(&row.key) == on_key.as_ref()) {
            self.most.set(self.most.get().max(at + STEP / 2));
        }
        let width = self.rows.width();
        let held = self.held(&before, on, width);

        let mut old: std::collections::HashMap<Key, Rc<RowView>> = before
            .iter()
            .map(|view| (view.row.borrow().key.clone(), view.clone()))
            .collect();
        let mut after: Option<gtk::Box> = None;
        let mut now = Vec::with_capacity(all.len().min(self.most.get()));
        for row in all.iter().take(self.most.get()) {
            let view = match old.remove(&row.key) {
                Some(view) => {
                    view.update(row, &self.art, &self.ask);
                    view
                }
                None => {
                    let view = RowView::new(row, &self.art, &self.ask);
                    self.rows.append(&view.root);
                    view
                }
            };
            let is_there = view.root.prev_sibling() == after.clone().map(|root| root.upcast());
            if !is_there {
                self.rows.reorder_child_after(&view.root, after.as_ref());
            }
            after = Some(view.root.clone());
            now.push(view);
        }
        self.drawn.replace(now.clone());
        // To a neighbour, before GTK gives the focus to whatever comes first.
        if let (Some(at), Some(key)) = (on, on_key) {
            if old.contains_key(&key) {
                let next = now.iter().skip(at).chain(now.iter().take(at).rev());
                if let Some(main) = next.filter_map(|view| view.parts.as_ref()).next() {
                    main.main.grab_focus();
                }
            }
        }
        for view in old.values() {
            self.rows.remove(&view.root);
        }
        if let Some((view, was)) = held {
            let is = top_of(&now, &view, width);
            if let Some(is) = is.filter(|is| *is != was) {
                let adjustment = self.scroll.vadjustment();
                adjustment.set_upper(f64::from(total(&now, width)).max(adjustment.page_size()));
                adjustment.set_value(adjustment.value() + f64::from(is - was));
            }
        }
    }

    /// The row to hold still, and its place in the list: the one with the
    /// focus, or the first in view.
    fn held(
        &self,
        drawn: &[Rc<RowView>],
        on: Option<usize>,
        width: i32,
    ) -> Option<(Rc<RowView>, i32)> {
        if width <= 0 {
            return None;
        }
        let value = self.scroll.vadjustment().value();
        let view = match on {
            Some(at) => &drawn[at],
            None if value <= 0.0 => return None,
            None => {
                let mut end = 0;
                drawn.iter().find(|view| {
                    end += view.height(width) + GAP;
                    f64::from(end) > value
                })?
            }
        };
        Some((view.clone(), top_of(drawn, view, width)?))
    }

    /// The people whose rows are on the screen, from the top.
    pub fn in_sight(&self) -> Vec<PersonId> {
        if !self.scroll.is_mapped() {
            return Vec::new();
        }
        let height = self.scroll.height() as f32;
        let drawn = self.drawn.borrow();
        let seen = drawn.iter().filter_map(|view| {
            let Key::Person(id) = &view.row.borrow().key else {
                return None;
            };
            let bounds = view.root.compute_bounds(&self.scroll)?;
            (bounds.y() < height && bounds.y() + bounds.height() > 0.0).then(|| id.clone())
        });
        seen.collect()
    }

    /// The person whose row has the focus, and where to open their menu.
    pub fn focused(&self) -> Option<(PersonId, gtk::Widget)> {
        let drawn = self.drawn.borrow();
        let view = drawn.iter().find(|view| holds_focus(&view.root))?;
        let person = view.row.borrow().menu.clone()?;
        Some((person, view.parts.as_ref()?.main.clone().upcast()))
    }

    /// Onto the row of the open page, or the first one that can be pressed.
    pub fn focus(&self) -> bool {
        let drawn = self.drawn.borrow().clone();
        let of = |is: &dyn Fn(&Row) -> bool| {
            let view = drawn.iter().find(|view| is(&view.row.borrow()))?;
            view.parts.as_ref().map(|parts| parts.main.clone())
        };
        of(&|row| row.current)
            .or_else(|| of(&|row| matches!(row.key, Key::Person(_))))
            .or_else(|| of(&|row| !row.is_heading()))
            .is_some_and(|main| main.is_mapped() && main.grab_focus())
    }

    /// Onto this row, if it is there.
    pub fn focus_on(&self, key: &Key) -> bool {
        let drawn = self.drawn.borrow().clone();
        let mut drawn = drawn.iter();
        drawn
            .find(|view| view.row.borrow().key == *key)
            .and_then(|view| view.parts.as_ref())
            .is_some_and(|parts| parts.main.is_mapped() && parts.main.grab_focus())
    }

    /// A page up or down, with the focus.
    pub fn jump(&self, down: bool) {
        let drawn = self.drawn.borrow().clone();
        let mains: Vec<(&Rc<RowView>, &gtk::Button)> = drawn
            .iter()
            .filter_map(|view| Some((view, &view.parts.as_ref()?.main)))
            .collect();
        let Some(at) = mains.iter().position(|(view, _)| holds_focus(&view.root)) else {
            return;
        };
        let height = f64::from(mains[at].0.root.height().max(1));
        let by = (self.scroll.vadjustment().page_size() / height * 0.8).max(1.0) as usize;
        let to = if down {
            (at + by).min(mains.len() - 1)
        } else {
            at.saturating_sub(by)
        };
        mains[to].1.grab_focus();
    }
}

fn total(drawn: &[Rc<RowView>], width: i32) -> i32 {
    drawn.iter().map(|view| view.height(width) + GAP).sum()
}

fn top_of(drawn: &[Rc<RowView>], of: &Rc<RowView>, width: i32) -> Option<i32> {
    let at = drawn.iter().position(|view| Rc::ptr_eq(view, of))?;
    Some(total(&drawn[..at], width))
}

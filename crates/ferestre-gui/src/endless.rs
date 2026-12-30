//! A list's tiles, all on one scrolled page. Only the tiles near the view are
//! there: the rest are room, and are made as scrolling or the focus comes near
//! them. The rows next to the view are made at once, so a controller moving
//! the focus always has a next tile, and the ones further out while idle.
use super::*;
use std::collections::BTreeMap;

type Make = Rc<dyn Fn(usize, page_fit::Tile) -> gtk::Widget>;
/// Told of the tiles near the view when they change.
type Near = Rc<dyn Fn(std::ops::Range<usize>)>;

mod imp {
    use super::*;
    use gtk::subclass::prelude::*;

    pub struct Endless {
        pub(super) cards: RefCell<BTreeMap<usize, gtk::Widget>>,
        pub(super) total: Cell<usize>,
        pub(super) fit: Cell<page_fit::Fit>,
        /// The tallest text under a cover so far.
        pub(super) text: Cell<i32>,
        /// Kept wherever the view is: what has the focus, or is to get it.
        pub(super) pinned: Cell<Option<usize>>,
        pub(super) make: RefCell<Option<Make>>,
        pub(super) near: RefCell<Option<Near>>,
        pub(super) told: RefCell<std::ops::Range<usize>>,
        pub(super) idle: Cell<bool>,
        /// The rows to have while idle.
        pub(super) rows: RefCell<std::ops::Range<usize>>,
        /// On its way from how it was, and how much of that is behind it.
        pub(super) change: RefCell<Option<(Rc<super::Way>, f64)>>,
    }

    impl Default for Endless {
        fn default() -> Self {
            Endless {
                cards: RefCell::default(),
                total: Cell::new(0),
                fit: Cell::new(page_fit::FIRST),
                text: Cell::new(0),
                pinned: Cell::new(None),
                make: RefCell::default(),
                near: RefCell::default(),
                told: RefCell::new(0..0),
                idle: Cell::new(false),
                rows: RefCell::new(0..0),
                change: RefCell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Endless {
        const NAME: &'static str = "FerestreEndless";
        type Type = super::Endless;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Endless {
        fn dispose(&self) {
            for card in self.cards.take().into_values() {
                card.unparent();
            }
            self.make.take();
            self.near.take();
        }
    }

    impl WidgetImpl for Endless {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::ConstantSize
        }

        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let fit = self.fit.get();
            match orientation {
                // One column asks for no more: a narrower window is laid out anew.
                gtk::Orientation::Horizontal => (
                    fit.tile.width.min(page_fit::TILE.width),
                    fit.tile.width,
                    -1,
                    -1,
                ),
                _ => {
                    let height = self.obj().full_height();
                    (height, height, -1, -1)
                }
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            match self.change.borrow().as_ref() {
                Some((way, share)) => way.draw(&self.obj(), snapshot, *share),
                None => self.parent_snapshot(snapshot),
            }
        }

        fn size_allocate(&self, width: i32, _height: i32, _baseline: i32) {
            let obj = self.obj();
            let way = self.change.borrow();
            // The tiles are for the page as it is going to be.
            let live = width + fold::to_come();
            let width = way.as_ref().map_or(live, |(way, _)| way.width);
            for (index, card) in self.cards.borrow().iter() {
                obj.place(*index, card, width);
            }
        }
    }
}

glib::wrapper! {
    pub struct Endless(ObjectSubclass<imp::Endless>)
        @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Endless {
    fn imp(&self) -> &imp::Endless {
        gtk::subclass::prelude::ObjectSubclassIsExt::imp(self)
    }

    /// `pinned` is made wherever it is.
    pub(crate) fn new(
        total: usize,
        text: i32,
        pinned: Option<usize>,
        make: impl Fn(usize, page_fit::Tile) -> gtk::Widget + 'static,
        near: impl Fn(std::ops::Range<usize>) + 'static,
    ) -> Endless {
        let grid: Endless = glib::Object::new();
        grid.set_accessible_role(gtk::AccessibleRole::Group);
        grid.update_property(&[gtk::accessible::Property::Label("Games")]);
        grid.add_css_class("game-grid");
        grid.set_hexpand(true);
        let imp = grid.imp();
        imp.total.set(total);
        imp.text.set(text);
        imp.pinned.set(pinned);
        imp.make.replace(Some(Rc::new(make)));
        imp.near.replace(Some(Rc::new(near)));
        grid
    }

    /// Where the tiles are in a list this wide.
    fn places(&self, width: i32) -> Places {
        let fit = self.imp().fit.get();
        let columns = fit.columns.max(1);
        Places {
            columns,
            step: match columns {
                1 => 0,
                n => ((width - fit.tile.width) / (n as i32 - 1))
                    .min(fit.tile.width + 2 * fit.tile.column_spacing()),
            },
            stride: self.stride(),
            tile: (fit.tile.width, self.row_height()),
        }
    }

    /// Put a tile where it goes in a list this wide.
    fn place(&self, index: usize, card: &gtk::Widget, width: i32) {
        let fit = self.imp().fit.get();
        let places = self.places(width);
        // GTK wants a size asked for before it is given.
        let _ = card.measure(gtk::Orientation::Horizontal, -1);
        let _ = card.measure(gtk::Orientation::Vertical, fit.tile.width);
        card.size_allocate(
            &gtk::Allocation::new(
                (index % places.columns) as i32 * places.step,
                (index / places.columns) as i32 * places.stride,
                places.tile.0,
                places.tile.1,
            ),
            -1,
        );
    }

    /// The tile `focus` is in.
    fn index_of(&self, focus: &gtk::Widget) -> Option<usize> {
        self.imp()
            .cards
            .borrow()
            .iter()
            .find(|(_, card)| focus.is_ancestor(*card))
            .map(|(index, _)| *index)
    }

    /// The tallest text under a cover so far.
    pub(crate) fn text(&self) -> i32 {
        self.imp().text.get()
    }

    /// Lay out anew. The tiles there are take the new size.
    pub(crate) fn set_fit(&self, fit: page_fit::Fit) {
        let old = self.imp().fit.replace(fit);
        if old.tile.compact != fit.tile.compact {
            self.clear();
        } else if old.tile != fit.tile {
            for card in self.imp().cards.borrow().values() {
                size_card(card, fit.tile);
            }
        }
        self.queue_resize();
    }

    pub(crate) fn clear(&self) {
        for card in self.imp().cards.take().into_values() {
            card.unparent();
        }
        self.imp().told.replace(0..0);
    }

    fn row_height(&self) -> i32 {
        let tile = self.imp().fit.get().tile;
        // A compact tile's words are on its cover.
        tile.cover
            + if tile.compact {
                0
            } else {
                self.imp().text.get()
            }
    }

    fn stride(&self) -> i32 {
        self.row_height() + self.imp().fit.get().tile.row_spacing()
    }

    fn rows(&self) -> usize {
        self.imp()
            .total
            .get()
            .div_ceil(self.imp().fit.get().columns.max(1))
    }

    fn full_height(&self) -> i32 {
        let rows = self.rows() as i32;
        (rows * self.stride() - self.imp().fit.get().tile.row_spacing()).max(0)
    }

    fn row_tiles(&self, row: usize) -> std::ops::Range<usize> {
        let columns = self.imp().fit.get().columns.max(1);
        (row * columns).min(self.imp().total.get())
            ..((row + 1) * columns).min(self.imp().total.get())
    }

    /// Make a row's tiles; false when they are all there.
    fn make_row(&self, row: usize) -> bool {
        let mut made = false;
        for index in self.row_tiles(row) {
            made |= self.make_tile(index);
        }
        made
    }

    fn make_tile(&self, index: usize) -> bool {
        let imp = self.imp();
        if index >= imp.total.get() || imp.cards.borrow().contains_key(&index) {
            return false;
        }
        let Some(make) = imp.make.borrow().clone() else {
            return false;
        };
        let tile = imp.fit.get().tile;
        let card = make(index, tile);
        // In the list's order, which is the order Tab goes in.
        let next = imp
            .cards
            .borrow()
            .range(index + 1..)
            .next()
            .map(|(_, card)| card.clone());
        card.insert_before(self, next.as_ref());
        let text = card.measure(gtk::Orientation::Vertical, tile.width).1 - tile.cover;
        imp.text.set(imp.text.get().max(text));
        // At once, so the focus can move to it before the next layout.
        if self.width() > 0 {
            self.place(index, &card, self.width() + fold::to_come());
        }
        imp.cards.borrow_mut().insert(index, card);
        true
    }

    /// The rows from `top` to `bottom`, in this widget.
    fn rows_between(&self, top: f64, bottom: f64) -> std::ops::Range<usize> {
        let stride = f64::from(self.stride().max(1));
        let first = (top / stride).floor().max(0.0) as usize;
        let last = (bottom / stride).ceil().max(0.0) as usize;
        first.min(self.rows())..last.min(self.rows())
    }

    /// Have the tiles for a view from `top` to `bottom`, in this widget.
    fn show(&self, top: f64, bottom: f64, focus: Option<&gtk::Widget>) {
        let imp = self.imp();
        let view = (bottom - top).max(1.0);
        let shown = self.rows_between(top, bottom);
        let mut made = false;
        for row in shown.start.saturating_sub(1)..(shown.end + 1).min(self.rows()) {
            made |= self.make_row(row);
        }
        if let Some(pinned) = imp.pinned.get() {
            made |= self.make_tile(pinned);
        }
        // Far ones go, except where the focus is.
        let near = self.rows_between(top - view, bottom + view);
        let keep = self.rows_between(top - 2.0 * view, bottom + 2.0 * view);
        let columns = imp.fit.get().columns.max(1);
        let far: Vec<usize> = imp
            .cards
            .borrow()
            .iter()
            .filter(|(index, card)| {
                !keep.contains(&(**index / columns))
                    && imp.pinned.get() != Some(**index)
                    && !focus.is_some_and(|f| f.is_ancestor(*card))
            })
            .map(|(index, _)| *index)
            .collect();
        for index in far {
            let card = imp.cards.borrow_mut().remove(&index);
            if let Some(card) = card {
                card.unparent();
            }
        }
        if made {
            self.queue_resize();
        }
        let tiles = self.row_tiles(near.start).start
            ..near
                .end
                .checked_sub(1)
                .map_or(0, |last| self.row_tiles(last).end);
        if *imp.told.borrow() != tiles {
            imp.told.replace(tiles.clone());
            let tell = imp.near.borrow().clone();
            if let Some(tell) = tell {
                tell(tiles);
            }
        }
        self.make_while_idle(near);
    }

    /// The nearby rows not there yet, one at a time.
    fn make_while_idle(&self, near: std::ops::Range<usize>) {
        self.imp().rows.replace(near);
        if self.missing_row().is_none() || self.imp().idle.replace(true) {
            return;
        }
        glib::idle_add_local_full(
            glib::Priority::DEFAULT_IDLE,
            glib::clone!(
                #[weak(rename_to = grid)]
                self,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || match grid.missing_row() {
                    Some(row) if grid.is_mapped() => {
                        grid.make_row(row);
                        grid.queue_resize();
                        glib::ControlFlow::Continue
                    }
                    _ => {
                        grid.imp().idle.set(false);
                        glib::ControlFlow::Break
                    }
                }
            ),
        );
    }

    fn missing_row(&self) -> Option<usize> {
        let cards = self.imp().cards.borrow();
        let rows = self.imp().rows.borrow().clone();
        rows.into_iter()
            .find(|row| self.row_tiles(*row).any(|i| !cards.contains_key(&i)))
    }
}

/// Have the tiles the view shows. `above` is where the list starts in what
/// scrolls, for one that has not been allocated.
pub(crate) fn sync(ui: &Ui, above: Option<i32>) {
    let Some(grid) = ui.endless.borrow().upgrade() else {
        return;
    };
    let start = above.map(f64::from).or_else(|| {
        let at = grid.compute_point(&ui.content, &gtk::graphene::Point::new(0.0, 0.0))?;
        (grid.height() > 0).then(|| f64::from(at.y()))
    });
    let Some(start) = start else { return };
    let adjustment = ui.scroll.vadjustment();
    let view = match adjustment.page_size() {
        size if size > 1.0 => size,
        _ => 900.0,
    };
    let top = adjustment.value() - start;
    let focus = GtkWindowExt::focus(&ui.window);
    grid.show(top, top + view, focus.as_ref());
}

/// Follow the view. One handler for the window: lists come and go.
pub(crate) fn follow(ui: &Ui) {
    let pending: Rc<Cell<bool>> = Rc::default();
    let changed: Rc<dyn Fn()> = {
        let ui = ui.clone();
        Rc::new(move || {
            if pending.replace(true) {
                return;
            }
            let (ui, pending) = (ui.clone(), pending.clone());
            // Out of the layout that may be telling, and before the frame.
            glib::idle_add_local_full(glib::Priority::HIGH_IDLE, move || {
                pending.set(false);
                if !*ui.closing.borrow() {
                    sync(&ui, None);
                }
                glib::ControlFlow::Break
            });
        })
    };
    let adjustment = ui.scroll.vadjustment();
    let value = changed.clone();
    adjustment.connect_value_changed(move |_| value());
    adjustment.connect_changed(move |_| changed());
}

/// Where a list's tiles are, in the list.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Places {
    columns: usize,
    step: i32,
    stride: i32,
    tile: (i32, i32),
}

/// A tile's place in the view: x, y, width and height.
type Spot = [f64; 4];

impl Places {
    /// Also for a column that a list this wide does not have, which is where
    /// it would go on.
    fn spot(&self, row: i32, column: usize, top: f64) -> Spot {
        [
            f64::from(column as i32 * self.step),
            f64::from(row * self.stride) - top,
            f64::from(self.tile.0),
            f64::from(self.tile.1),
        ]
    }
}

/// How the tiles in view were before their list was laid out anew.
pub(crate) struct Was {
    places: Places,
    /// Where the view starts, in the list.
    top: f64,
    /// By row and column, with their number in the list.
    tiles: BTreeMap<(i32, usize), (usize, gdk::Paintable)>,
}

/// Where the view starts, in the list.
fn view_top(ui: &Ui, grid: &Endless) -> Option<f64> {
    let at = grid.compute_point(&ui.scroll, &gtk::graphene::Point::new(0.0, 0.0))?;
    Some(-f64::from(at.y()))
}

pub(crate) fn was(ui: &Ui) -> Option<Was> {
    let grid = ui.endless.borrow().upgrade()?;
    let (places, top) = (grid.places(grid.width()), view_top(ui, &grid)?);
    let rows = grid.rows_between(top, top + f64::from(ui.scroll.height()));
    let cards = grid.imp().cards.borrow();
    let tiles = rows
        .flat_map(|row| grid.row_tiles(row))
        .filter_map(|index| {
            let picture = gtk::WidgetPaintable::new(cards.get(&index)).current_image();
            let place = ((index / places.columns) as i32, index % places.columns);
            (picture.intrinsic_width() > 0).then_some((place, (index, picture)))
        })
        .collect();
    Some(Was { places, top, tiles })
}

/// The row that a view from `top` starts in, and how far into it, in rows.
fn first_row(top: f64, stride: i32) -> (i32, f64) {
    let rows = top.max(0.0) / f64::from(stride.max(1));
    (rows.floor() as i32, rows.fract())
}

/// Where the list was left: the game its view starts with, and the scrolling
/// that showed it. Folding the sidebar back has the same games in view.
pub(crate) type Kept = Option<(usize, f64)>;

/// The way from how a list was to how it is. A row of the view stays that row:
/// its tiles change their size and distance, one more comes in at the end or
/// leaves there, and a game in the place of another fades in over it.
pub(crate) struct Way {
    was: Was,
    /// Where the view starts in the list as it is, if not at the page's start.
    top: Option<f64>,
    /// The rows that the view starts with, before and now.
    first: (i32, i32),
    /// The list's width at the end of the way.
    width: i32,
    scroll: glib::WeakRef<gtk::ScrolledWindow>,
    /// Its value at the start. It can be scrolled on the way.
    value: f64,
}

/// A list on its way. It is there once this is dropped.
pub(crate) struct Change(glib::WeakRef<Endless>, Rc<Way>);

/// The list was laid out anew for another width: show the games it showed.
pub(crate) fn change(ui: &Ui, was: Was, kept: &Cell<Kept>) -> Option<Change> {
    let grid = ui.endless.borrow().upgrade()?;
    let (_, above) = page_fit::measured(ui)?;
    let above = f64::from(above);
    let adjustment = ui.scroll.vadjustment();
    let (row, into) = first_row(was.top, was.places.stride);
    let index = kept
        .get()
        .filter(|(_, value)| *value == adjustment.value())
        .map_or(row as usize * was.places.columns, |(index, _)| index);
    let mut now = row;
    let mut top = None;
    if was.top > 0.0 {
        now = (index / grid.imp().fit.get().columns.max(1)) as i32;
        let value = above + (f64::from(now) + into) * f64::from(grid.stride());
        let upper = above + f64::from(grid.full_height()) + PAGE_END;
        // The view hears of the list's new length with the next layout.
        adjustment.set_upper(upper.max(adjustment.page_size()));
        adjustment.set_value(value);
        kept.set(Some((index, adjustment.value())));
        top = Some(adjustment.value() - above);
        sync(ui, Some(above as i32));
    }
    let margins = grid
        .parent()
        .map_or(0, |p| p.margin_start() + p.margin_end());
    let way = Rc::new(Way {
        was,
        top,
        first: (row, now),
        width: fold::page_width(ui) - margins,
        scroll: ui.scroll.downgrade(),
        value: adjustment.value(),
    });
    let change = Change(grid.downgrade(), way);
    change.show(0.0);
    Some(change)
}

/// The page's margin below the list.
const PAGE_END: f64 = 24.0;

fn between(from: f64, to: f64, share: f64) -> f64 {
    from + (to - from) * share
}

/// How much of a tile shows, `share` of the way: one that comes in at the end
/// of a row, or leaves there, is soon there and long there.
fn seen(comes: bool, at_end: bool, share: f64) -> f64 {
    let there = if comes { share } else { 1.0 - share };
    if at_end {
        (there / 0.3).min(1.0)
    } else {
        there
    }
}

impl Change {
    /// Be `share` of the way.
    pub(crate) fn show(&self, share: f64) {
        if let Some(grid) = self.0.upgrade() {
            grid.imp().change.replace(Some((self.1.clone(), share)));
            grid.queue_draw();
        }
    }
}

impl Drop for Change {
    fn drop(&mut self) {
        if let Some(grid) = self.0.upgrade() {
            grid.imp().change.take();
            grid.queue_allocate();
        }
    }
}

impl Way {
    fn draw(&self, grid: &Endless, snapshot: &gtk::Snapshot, share: f64) {
        let Some(scroll) = self.scroll.upgrade() else {
            return;
        };
        let at = grid.compute_point(&scroll, &gtk::graphene::Point::new(0.0, 0.0));
        let view = -at.map_or(0.0, |at| f64::from(at.y()));
        let bottom = view + f64::from(scroll.height());
        // Scrolled, the way goes by the view, and else by the list.
        let tops = self.top.map(|top| (self.was.top, top));
        let (from_top, to_top) = tops.unwrap_or_default();
        let scrolled = scroll.vadjustment().value() - self.value;
        let start = if tops.is_some() { view - scrolled } else { 0.0 };
        let (was, now) = (&self.was.places, grid.places(self.width));
        let cards = grid.imp().cards.borrow();
        for down in -1.. {
            let rows = (self.first.0 + down, self.first.1 + down);
            let spots = |column| {
                (
                    was.spot(rows.0, column, from_top),
                    now.spot(rows.1, column, to_top),
                )
            };
            let spot = |column| -> Spot {
                let (from, to) = spots(column);
                let mut spot: Spot = std::array::from_fn(|i| between(from[i], to[i], share));
                spot[1] += start;
                spot
            };
            let [_, y, _, height] = spot(0);
            if y > bottom {
                break;
            }
            if y + height < view {
                continue;
            }
            for column in 0..was.columns.max(now.columns) {
                let spot = spot(column);
                let old = self.was.tiles.get(&(rows.0, column));
                let index = usize::try_from(rows.1)
                    .ok()
                    .filter(|_| column < now.columns)
                    .map(|row| row * now.columns + column);
                let card = index.and_then(|index| cards.get(&index));
                match (old, card) {
                    (Some((game, _)), Some(card)) if index == Some(*game) => {
                        draw_card(grid, card, snapshot, spot)
                    }
                    (Some((_, old)), Some(card)) => {
                        snapshot.push_cross_fade(share);
                        draw_old(old, snapshot, spot);
                        snapshot.pop();
                        draw_card(grid, card, snapshot, spot);
                        snapshot.pop();
                    }
                    (Some((_, old)), None) => {
                        snapshot.push_opacity(seen(false, column >= now.columns, share));
                        draw_old(old, snapshot, spot);
                        snapshot.pop();
                    }
                    (None, Some(card)) => {
                        snapshot.push_opacity(seen(true, column >= was.columns, share));
                        draw_card(grid, card, snapshot, spot);
                        snapshot.pop();
                    }
                    (None, None) => (),
                }
            }
        }
    }
}

fn draw_old(old: &gdk::Paintable, snapshot: &gtk::Snapshot, [x, y, width, height]: Spot) {
    snapshot.save();
    snapshot.translate(&gtk::graphene::Point::new(x as f32, y as f32));
    old.snapshot(snapshot, width, height);
    snapshot.restore();
}

/// A tile of the list, but at `spot`.
fn draw_card(grid: &Endless, card: &gtk::Widget, snapshot: &gtk::Snapshot, spot: Spot) {
    let Some(own) = card.compute_bounds(grid).filter(|own| own.width() > 0.0) else {
        return;
    };
    let [x, y, width, height] = spot.map(|n| n as f32);
    snapshot.save();
    snapshot.translate(&gtk::graphene::Point::new(x, y));
    snapshot.scale(width / own.width(), height / own.height());
    snapshot.translate(&gtk::graphene::Point::new(-own.x(), -own.y()));
    grid.snapshot_child(card, snapshot);
    snapshot.restore();
}

/// Have the rows next to the focus, which may be out of view.
pub(crate) fn around(ui: &Ui, focus: &gtk::Widget) {
    let Some(grid) = ui.endless.borrow().upgrade() else {
        return;
    };
    let Some(index) = grid.index_of(focus) else {
        return;
    };
    let row = index / grid.imp().fit.get().columns.max(1);
    for row in row.saturating_sub(1)..(row + 2).min(grid.rows()) {
        grid.make_row(row);
    }
}

/// Move the focus a view further through the list, or back. False when the
/// focus is not in one.
pub(crate) fn jump(ui: &Ui, focus: &gtk::Widget, down: bool) -> bool {
    let Some(grid) = ui.endless.borrow().upgrade() else {
        return false;
    };
    let Some(index) = grid.index_of(focus) else {
        return false;
    };
    let columns = grid.imp().fit.get().columns.max(1);
    let rows = (ui.scroll.vadjustment().page_size() / f64::from(grid.stride().max(1))) as usize;
    let to = jump_to(index, columns, rows, grid.imp().total.get(), down);
    grid.make_row(to / columns);
    let card = grid.imp().cards.borrow().get(&to).cloned();
    if let Some(card) = card {
        // Its game first, and not the menu over it.
        fn primary(root: &gtk::Widget) -> Option<gtk::Widget> {
            if root.widget_name().ends_with("-primary") {
                return Some(root.clone());
            }
            let mut child = root.first_child();
            while let Some(widget) = child {
                if let Some(found) = primary(&widget) {
                    return Some(found);
                }
                child = widget.next_sibling();
            }
            None
        }
        if !primary(&card).is_some_and(|button| button.grab_focus()) {
            card.child_focus(gtk::DirectionType::TabForward);
        }
    }
    true
}

/// The tile `rows` rows from `index`, in its column where there is one.
fn jump_to(index: usize, columns: usize, rows: usize, total: usize, down: bool) -> usize {
    let (row, column) = (index / columns, index % columns);
    let last = total.saturating_sub(1);
    let row = if down {
        (row + rows.max(1)).min(last / columns)
    } else {
        row.saturating_sub(rows.max(1))
    };
    (row * columns + column).min(last)
}

/// The product id in a tile's control's name, `game-<id>-primary` and such.
pub(crate) fn product_of(name: &str) -> Option<&str> {
    let rest = name.strip_prefix("game-")?;
    Some(rest.rsplit_once('-')?.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tiles_controls_name_their_product() {
        assert_eq!(product_of("game-9ZZA-primary"), Some("9ZZA"));
        assert_eq!(product_of("game-LOCAL-X-Y-more"), Some("LOCAL-X-Y"));
        assert_eq!(product_of("feature-9ZZA-primary"), None);
    }

    #[test]
    fn a_row_goes_on_past_its_end() {
        let places = Places {
            columns: 4,
            step: 241,
            stride: 485,
            tile: (223, 463),
        };
        assert_eq!(places.spot(2, 3, 100.0), [723.0, 870.0, 223.0, 463.0]);
        assert_eq!(places.spot(-1, 4, 0.0), [964.0, -485.0, 223.0, 463.0]);
    }

    #[test]
    fn a_view_starts_some_way_into_a_row() {
        assert_eq!(first_row(-230.0, 485), (0, 0.0));
        assert_eq!(first_row(485.0, 485), (1, 0.0));
        assert_eq!(first_row(1212.5, 485), (2, 0.5));
    }

    #[test]
    fn a_tile_at_the_end_shows_for_most_of_the_way() {
        for (comes, share) in [(true, 0.3), (false, 0.7)] {
            assert_eq!(seen(comes, true, share), 1.0);
            assert_eq!(seen(comes, true, if comes { 0.0 } else { 1.0 }), 0.0);
        }
        assert_eq!(seen(true, false, 0.25), 0.25);
        assert_eq!(seen(false, false, 0.25), 0.75);
    }

    #[test]
    fn a_jump_keeps_to_its_column_and_the_list() {
        assert_eq!(jump_to(2, 5, 2, 43, true), 12);
        assert_eq!(jump_to(39, 5, 2, 43, true), 42);
        assert_eq!(jump_to(7, 5, 2, 43, false), 2);
        assert_eq!(jump_to(0, 5, 2, 1, true), 0);
    }
}

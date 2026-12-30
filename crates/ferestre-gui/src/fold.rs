//! Folding the sidebar to a rail of icons and back, in motion.
//!
//! Every entry has its icon or picture on one line down the sidebar, at the
//! same place in both forms, and beside it a [`Words`]. A `Words` keeps its
//! child as wide as the open sidebar has it, however narrow the sidebar is on
//! the way, so no text wraps or gets dots; the styles fade it.
//!
//! The page follows every frame, with no part of it shown twice or cut. A list's
//! tiles would be laid out anew each time, so they get their size once, for the
//! width that the page is going to have, before anything moves. From then on they
//! are only drawn on their way there (`endless::Change`).
use super::*;

/// The rail's width.
pub(crate) const RAIL: i32 = 64;
/// The open sidebar's, at a quarter of the window (libadwaita's fraction).
const OPEN: (f64, f64) = (250.0, 270.0);
const FRACTION: f64 = 0.25;
/// How long it takes, in µs. The styles fade and turn as long.
pub(crate) const LENGTH: i64 = 220_000;
/// A frame that took longer than this is not made up for: that would be a jump.
const LONGEST_STEP: i64 = 40_000;

/// The window's class with the rail.
const CLASS: &str = "compact-sidebar";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Form {
    #[default]
    Open,
    Rail,
    /// On the way between a rail and an open sidebar this wide.
    Between(i32),
}

thread_local! {
    static FORM: Cell<Form> = const { Cell::new(Form::Open) };
    /// How much wider the page is going to be than it is.
    static TO_COME: Cell<i32> = const { Cell::new(0) };
}

/// How much wider a list on the page is going to be, once all is still.
pub(crate) fn to_come() -> i32 {
    TO_COME.get()
}

/// How much of the way from the rail to the open sidebar `width` is.
fn share(width: i32) -> f64 {
    match FORM.get() {
        Form::Open => 1.0,
        Form::Rail => 0.0,
        Form::Between(open) => {
            (f64::from(width - RAIL) / f64::from((open - RAIL).max(1))).clamp(0.0, 1.0)
        }
    }
}

pub(crate) fn moving() -> bool {
    matches!(FORM.get(), Form::Between(_))
}

/// Slow at both ends, and the same way back.
fn ease(at: f64) -> f64 {
    let at = at.clamp(0.0, 1.0);
    if at < 0.5 {
        4.0 * at.powi(3)
    } else {
        1.0 - (2.0 - 2.0 * at).powi(3) / 2.0
    }
}

fn between(from: f64, to: f64, share: f64) -> i32 {
    (from + (to - from) * share).round() as i32
}

/// Where a motion is.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Motion {
    /// Going to the rail.
    to_rail: bool,
    /// 0 is the rail, 1 is open, before easing.
    at: f64,
}

impl Motion {
    /// `passed` µs later. True once it is there.
    fn step(&mut self, passed: i64) -> bool {
        let by = passed.clamp(0, LONGEST_STEP) as f64 / LENGTH as f64;
        self.at = if self.to_rail {
            self.at - by
        } else {
            self.at + by
        }
        .clamp(0.0, 1.0);
        self.at == if self.to_rail { 0.0 } else { 1.0 }
    }

    fn width(&self, open: i32) -> i32 {
        between(f64::from(RAIL), f64::from(open), ease(self.at))
    }

    /// How much of the way is behind a list made for the rail, or for the open
    /// sidebar, that was as the other has it.
    fn share(&self, for_rail: bool) -> f64 {
        let open = ease(self.at);
        if for_rail {
            1.0 - open
        } else {
            open
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Rest,
    /// The tiles have another size and have this many frames to be laid out in.
    Ready(u8),
    Moving,
}

/// The sidebar's form and its motion.
pub(crate) struct Fold {
    /// It is the rail, or is going to be. Not where the window is so narrow that
    /// the sidebar is a page of its own, which has room for words.
    rail: Cell<bool>,
    phase: Cell<Phase>,
    motion: Cell<Motion>,
    last: Cell<i64>,
    /// What a list is made for.
    list_for_rail: Cell<bool>,
    list: RefCell<Option<endless::Change>>,
    /// Where a list was scrolled to when it was last made for another width.
    kept: Cell<endless::Kept>,
    /// The page's width at its last making.
    page_width: Cell<i32>,
    toggle: gtk::Button,
}

impl Fold {
    pub(crate) fn new() -> Fold {
        Fold {
            rail: Cell::new(false),
            phase: Cell::default(),
            motion: Cell::new(Motion {
                to_rail: false,
                at: 1.0,
            }),
            last: Cell::new(0),
            list_for_rail: Cell::new(false),
            list: RefCell::default(),
            kept: Cell::default(),
            page_width: Cell::new(0),
            toggle: toggle_button(),
        }
    }

    pub(crate) fn toggle(&self) -> &gtk::Button {
        &self.toggle
    }
}

/// The page's width, as it is going to be once all is still.
pub(crate) fn page_width(ui: &Ui) -> i32 {
    match FORM.get() {
        Form::Between(open) => page_room(ui, ui.fold.rail.get(), open),
        _ => ui.scroll.width(),
    }
}

/// The page is being made.
pub(crate) fn made_page(ui: &Ui) {
    ui.fold.page_width.set(page_width(ui));
}

/// Whether the page need not be made again for this width.
pub(crate) fn is_made_for(ui: &Ui, width: i32) -> bool {
    moving() || ui.fold.page_width.get() == width
}

/// The open sidebar's width in this split view, as libadwaita has it.
fn open_width(split: &adw::NavigationSplitView) -> i32 {
    let settings = split.settings();
    let px = |sp| adw::LengthUnit::Sp.to_px(sp, Some(&settings)).ceil();
    (f64::from(split.width()) * FRACTION)
        .clamp(px(OPEN.0), px(OPEN.1))
        .floor() as i32
}

fn set_width(split: &adw::NavigationSplitView, width: i32) {
    let width = f64::from(width);
    split.set_sidebar_width_unit(adw::LengthUnit::Px);
    split.set_min_sidebar_width(width);
    split.set_max_sidebar_width(width);
}

/// The sidebar's width once all is still.
fn rest(split: &adw::NavigationSplitView, rail: bool) {
    if rail {
        set_width(split, RAIL);
    } else {
        split.set_sidebar_width_unit(adw::LengthUnit::Sp);
        split.set_min_sidebar_width(OPEN.0);
        split.set_max_sidebar_width(OPEN.1);
    }
}

fn set_class(ui: &Ui, rail: bool) {
    if rail {
        ui.window.add_css_class(CLASS);
    } else {
        ui.window.remove_css_class(CLASS);
    }
}

/// An arrow the way the sidebar goes. The words are only seen while it is open.
fn toggle_button() -> gtk::Button {
    let arrow = gtk::Image::from_icon_name("go-previous-symbolic");
    arrow.add_css_class("fold-arrow");
    let button = sidebar::entry(&arrow, COLLAPSE);
    button.set_widget_name("navigation-fold");
    button
}

const COLLAPSE: &str = "Collapse the sidebar";
const EXPAND: &str = "Expand the sidebar";

fn name_toggle(button: &gtk::Button, rail: bool) {
    let name = if rail { EXPAND } else { COLLAPSE };
    button.set_tooltip_text(Some(name));
    button.update_property(&[gtk::accessible::Property::Label(name)]);
}

pub(crate) fn install(ui: &Ui) {
    let fold = &ui.fold;
    name_toggle(&fold.toggle, false);
    rest(&ui.split, false);
    fold.toggle.connect_clicked(glib::clone!(
        #[strong]
        ui,
        move |_| choose_compact(&ui, !ui.compact.get())
    ));
    // Its own page has no rail, and nothing beside it to make room for.
    ui.split
        .bind_property("collapsed", &fold.toggle, "visible")
        .invert_boolean()
        .sync_create()
        .build();
    ui.split.connect_collapsed_notify(glib::clone!(
        #[strong]
        ui,
        move |_| {
            let ui = ui.clone();
            // Out of the layout that may be telling.
            glib::idle_add_local_full(glib::Priority::HIGH_IDLE, move || {
                follow(&ui, false);
                glib::ControlFlow::Break
            });
        }
    ));
}

/// Take the form that is chosen and that the window has room for.
pub(crate) fn follow(ui: &Ui, animate: bool) {
    let fold = &ui.fold;
    let collapsed = ui.split.is_collapsed();
    let rail = ui.compact.get() && !collapsed;
    let animate = animate && !collapsed && ui.split.is_mapped() && effects::animations_enabled();
    // Settings may be on the page.
    if let Some(switch) =
        named_widget(ui.content.upcast_ref(), SWITCH).and_downcast::<adw::SwitchRow>()
    {
        switch.set_active(ui.compact.get());
    }
    if rail == fold.rail.replace(rail) && (animate || !moving()) {
        return;
    }
    name_toggle(&fold.toggle, rail);
    if !animate {
        fold.phase.set(Phase::Rest);
        fold.list.take();
        at_rest(ui);
        render(ui);
        return;
    }
    if fold.phase.get() == Phase::Rest {
        start(ui);
        return;
    }
    let at = fold.motion.get().at;
    fold.motion.set(Motion { to_rail: rail, at });
    if fold.phase.get() == Phase::Moving {
        set_class(ui, rail);
    }
}

/// The switch in Settings.
pub(crate) const SWITCH: &str = "settings-compact";

/// The parts take the form they keep.
fn at_rest(ui: &Ui) {
    let rail = ui.fold.rail.get();
    FORM.set(if rail { Form::Rail } else { Form::Open });
    TO_COME.set(0);
    set_class(ui, rail);
    rest(&ui.split, rail);
    if let Some(sidebar) = ui.split.sidebar() {
        allot_words(sidebar.upcast_ref());
    }
}

/// `Words` whose width stays the same hear nothing of the new form.
fn allot_words(root: &gtk::Widget) {
    if root.is::<Words>() || root.is::<Top>() {
        root.queue_allocate();
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        allot_words(&widget);
        child = widget.next_sibling();
    }
}

/// Have the sidebar as wide as its motion says.
fn move_to(ui: &Ui, open: i32) {
    let width = ui.fold.motion.get().width(open);
    TO_COME.set(width - if ui.fold.rail.get() { RAIL } else { open });
    set_width(&ui.split, width);
}

fn start(ui: &Ui) {
    let fold = &ui.fold;
    let rail = fold.rail.get();
    let at = if rail { 1.0 } else { 0.0 };
    fold.motion.set(Motion { to_rail: rail, at });
    let open = open_width(&ui.split);
    move_to(ui, open);
    let was = endless::was(ui);
    FORM.set(Form::Between(open));
    fold.list_for_rail.set(rail);
    fold.list.replace(make_list(ui, was));
    // For both widths, so nothing makes it again on the way or at the end.
    made_page(ui);
    fold.phase.set(Phase::Ready(1));
    let ui = ui.clone();
    ui.split.clone().add_tick_callback(move |_, clock| {
        let now = clock.frame_time();
        frame(&ui, now)
    });
}

/// Lay out the tiles for the width that the page is going to have.
fn make_list(ui: &Ui, was: Option<endless::Was>) -> Option<endless::Change> {
    let was = was?;
    page_fit::lay_out(ui);
    endless::change(ui, was, &ui.fold.kept)
}

fn page_room(ui: &Ui, rail: bool, open: i32) -> i32 {
    ui.split.width() - if rail { RAIL } else { open }
}

fn frame(ui: &Ui, now: i64) -> glib::ControlFlow {
    let fold = &ui.fold;
    let passed = now - fold.last.replace(now);
    match fold.phase.get() {
        Phase::Rest => return glib::ControlFlow::Break,
        Phase::Ready(0) => {
            // The styles' part starts with the rest, not while the new tiles
            // are laid out, which can take long.
            fold.phase.set(Phase::Moving);
            set_class(ui, fold.rail.get());
            return glib::ControlFlow::Continue;
        }
        Phase::Ready(more) => {
            fold.phase.set(Phase::Ready(more - 1));
            return glib::ControlFlow::Continue;
        }
        Phase::Moving => (),
    }
    let mut motion = fold.motion.get();
    let there = motion.step(passed);
    fold.motion.set(motion);
    let list_for_rail = fold.list_for_rail.get();
    if !there {
        let open = open_width(&ui.split);
        FORM.set(Form::Between(open));
        move_to(ui, open);
        if let Some(list) = fold.list.borrow().as_ref() {
            list.show(motion.share(list_for_rail));
        }
        return glib::ControlFlow::Continue;
    }
    let turned = list_for_rail != fold.rail.get();
    let was = endless::was(ui).filter(|_| turned);
    let list = fold.list.take();
    if turned && list.is_some() {
        // The tiles are drawn as they were: make them so, and where they were.
        make_list(ui, was);
    }
    drop(list);
    made_page(ui);
    at_rest(ui);
    fold.phase.set(Phase::Rest);
    // What came in on the way.
    if ui.render_dirty.get() {
        render_when_idle(ui);
    }
    glib::ControlFlow::Break
}

mod imp {
    use super::*;
    use gtk::subclass::prelude::*;

    #[derive(Default)]
    pub struct Words;

    #[glib::object_subclass]
    impl ObjectSubclass for Words {
        const NAME: &'static str = "FerestreWords";
        type Type = super::Words;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Words {
        fn dispose(&self) {
            if let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Words {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::ConstantSize
        }

        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let Some(child) = self.obj().first_child().filter(|c| c.should_layout()) else {
                return (0, 0, -1, -1);
            };
            let (least, natural, _, _) = child.measure(orientation, -1);
            match orientation {
                gtk::Orientation::Horizontal => (0, natural, -1, -1),
                _ => (least, natural, -1, -1),
            }
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let obj = self.obj();
            let Some(child) = obj.first_child() else {
                return;
            };
            let form = FORM.get();
            // Out of the way of the pointer and of a screen reader too.
            child.set_child_visible(form != Form::Rail);
            if form == Form::Rail || !child.should_layout() {
                return;
            }
            let short = match form {
                Form::Between(open) => obj
                    .ancestor(adw::NavigationPage::static_type())
                    .map_or(0, |sidebar| (open - sidebar.width()).max(0)),
                _ => 0,
            };
            allot(obj.upcast_ref(), &child, width, width + short, height);
        }
    }

    /// Give `child` more or less width than there is, from where a line starts.
    fn allot(obj: &gtk::Widget, child: &gtk::Widget, width: i32, wanted: i32, height: i32) {
        let least = child.measure(gtk::Orientation::Horizontal, -1).0;
        let wanted = wanted.max(least);
        let _ = child.measure(gtk::Orientation::Vertical, wanted);
        let x = if obj.direction() == gtk::TextDirection::Rtl {
            width - wanted
        } else {
            0
        };
        child.size_allocate(&gtk::Allocation::new(x, 0, wanted, height), -1);
    }

    #[derive(Default)]
    pub struct Top;

    #[glib::object_subclass]
    impl ObjectSubclass for Top {
        const NAME: &'static str = "FerestreSidebarTop";
        type Type = super::Top;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Top {
        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Top {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::ConstantSize
        }

        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let size = |child: Option<gtk::Widget>| {
                child.map_or(0, |child| child.measure(orientation, -1).1)
            };
            let (account, bell) = (
                size(self.obj().first_child()),
                size(self.obj().last_child()),
            );
            match orientation {
                gtk::Orientation::Horizontal => (RAIL, RAIL.max(account + bell), -1, -1),
                // As high as the rail needs it, so what is below stays there.
                _ => (account + bell, account + bell, -1, -1),
            }
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let obj = self.obj();
            let (Some(account), Some(bell)) = (obj.first_child(), obj.last_child()) else {
                return;
            };
            let open = share(width);
            let size = |child: &gtk::Widget, orientation| child.measure(orientation, -1).1;
            let (bell_width, bell_height) = (
                size(&bell, gtk::Orientation::Horizontal),
                size(&bell, gtk::Orientation::Vertical),
            );
            let account_height = size(&account, gtk::Orientation::Vertical);
            let beside = f64::from(width - 2 * EDGE);
            let account_width = between(beside, beside - f64::from(bell_width), open);
            let y =
                |own: i32, rail: i32| between(f64::from(rail), f64::from(height - own) / 2.0, open);
            let place = |child: &gtk::Widget, x: i32, y: i32, wide: i32, high: i32| {
                let _ = child.measure(gtk::Orientation::Horizontal, -1);
                let _ = child.measure(gtk::Orientation::Vertical, wide);
                let x = if obj.direction() == gtk::TextDirection::Rtl {
                    width - x - wide
                } else {
                    x
                };
                child.size_allocate(&gtk::Allocation::new(x, y, wide, high), -1);
            };
            place(
                &account,
                EDGE,
                y(account_height, 0),
                account_width,
                account_height,
            );
            let (rail, side) = ((RAIL - bell_width) / 2, width - EDGE - bell_width);
            let x = between(f64::from(rail), f64::from(side), open);
            place(
                &bell,
                x,
                y(bell_height, account_height),
                bell_width,
                bell_height,
            );
        }
    }
}

/// An entry's distance from the sidebar's edges.
const EDGE: i32 = 8;

glib::wrapper! {
    /// What an entry has beside its icon.
    pub struct Words(ObjectSubclass<imp::Words>)
        @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Words {
    pub(crate) fn new(child: &impl IsA<gtk::Widget>) -> Words {
        let words: Words = glib::Object::new();
        words.add_css_class("sidebar-words");
        words.set_overflow(gtk::Overflow::Hidden);
        words.set_hexpand(true);
        child.set_parent(&words);
        words
    }
}

glib::wrapper! {
    /// The account and the notifications: side by side, or one above the other
    /// in the rail.
    pub struct Top(ObjectSubclass<imp::Top>)
        @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Top {
    pub(crate) fn new(account: &impl IsA<gtk::Widget>) -> Top {
        let top: Top = glib::Object::new();
        account.set_parent(&top);
        top
    }

    pub(crate) fn add_bell(&self, bell: &impl IsA<gtk::Widget>) {
        bell.set_parent(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_ends_after_its_length_in_both_directions() {
        for to_rail in [false, true] {
            let from = if to_rail { 1.0 } else { 0.0 };
            let mut motion = Motion { to_rail, at: from };
            let mut widths = vec![motion.width(270)];
            let mut frames = 0;
            while !motion.step(16_667) {
                frames += 1;
                widths.push(motion.width(270));
            }
            widths.push(motion.width(270));
            assert!((12..=14).contains(&frames), "{frames}");
            if !to_rail {
                widths.reverse();
            }
            assert_eq!((widths[0], *widths.last().unwrap()), (270, RAIL));
            assert!(
                widths.windows(2).all(|pair| pair[0] >= pair[1]),
                "{widths:?}"
            );
        }
    }

    #[test]
    fn it_turns_round_where_it_is() {
        let mut motion = Motion {
            to_rail: true,
            at: 1.0,
        };
        let mut way = vec![motion];
        for _ in 0..5 {
            motion.step(16_667);
            way.push(motion);
        }
        motion.to_rail = false;
        for before in way.iter().rev().skip(1) {
            motion.step(16_667);
            assert!((motion.at - before.at).abs() < 1e-9);
            assert_eq!(motion.width(270), before.width(270));
        }
        assert!(motion.step(16_667));
        assert_eq!(motion.width(270), 270);
    }

    #[test]
    fn a_long_frame_is_no_jump() {
        let mut motion = Motion {
            to_rail: false,
            at: 0.0,
        };
        assert!(!motion.step(2_000_000));
        assert!(motion.at < 0.2);
        assert!(!motion.step(-5));
    }

    /// A list is where it is to be at the end that it was made for.
    #[test]
    fn a_list_is_all_the_way_at_its_own_end() {
        for for_rail in [false, true] {
            for (at, is_rail) in [(0.0, true), (1.0, false)] {
                let motion = Motion { to_rail: true, at };
                let own = motion.share(for_rail);
                assert_eq!(own, if for_rail == is_rail { 1.0 } else { 0.0 });
            }
        }
    }
}

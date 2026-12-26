//! Where the widgets go, and the file that remembers it.
//!
//! Places are kept per size of the screen, in GTK's pixels: a place on a wide
//! monitor means nothing on a handheld.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::game::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Session,
    Games,
    Audio,
    Performance,
    Achievements,
    Friends,
    /// Saved under the name that it had first.
    #[serde(rename = "chat")]
    Discord,
    Settings,
}

impl Kind {
    pub const ALL: [Kind; 8] = [
        Kind::Session,
        Kind::Games,
        Kind::Audio,
        Kind::Performance,
        Kind::Achievements,
        Kind::Friends,
        Kind::Discord,
        Kind::Settings,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Kind::Session => "Session",
            Kind::Games => "Games",
            Kind::Audio => "Audio",
            Kind::Performance => "Performance",
            Kind::Achievements => "Achievements",
            Kind::Friends => "Friends",
            Kind::Discord => "Discord",
            Kind::Settings => "Settings",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Kind::Session => "session",
            Kind::Games => "games",
            Kind::Audio => "audio",
            Kind::Performance => "performance",
            Kind::Achievements => "achievements",
            Kind::Friends => "friends",
            Kind::Discord => "discord",
            Kind::Settings => "settings",
        }
    }

    /// Settings and Games have nothing to watch, and Discord is another
    /// program's window, which would keep taking clicks.
    pub fn can_pin(self) -> bool {
        !matches!(self, Kind::Settings | Kind::Games | Kind::Discord)
    }
}

/// An icon of the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tab {
    Of(Kind),
    /// The chats in Friends.
    Chats,
}

impl Tab {
    /// In the order of the bar.
    pub const ALL: [Tab; 9] = [
        Tab::Of(Kind::Session),
        Tab::Of(Kind::Games),
        Tab::Of(Kind::Audio),
        Tab::Of(Kind::Performance),
        Tab::Of(Kind::Achievements),
        Tab::Of(Kind::Friends),
        Tab::Chats,
        Tab::Of(Kind::Discord),
        Tab::Of(Kind::Settings),
    ];

    /// The widget that it opens.
    pub fn kind(self) -> Kind {
        match self {
            Tab::Of(kind) => kind,
            Tab::Chats => Kind::Friends,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Tab::Of(kind) => kind.title(),
            Tab::Chats => "Chat",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Tab::Of(kind) => kind.icon(),
            Tab::Chats => "chat",
        }
    }
}

pub const BAR_HEIGHT: i32 = 60;
pub const BAR_TOP: i32 = 24;
const GAP: i32 = 14;
/// Left free at the bottom for the button hints.
const HINTS: i32 = 56;

/// Below this there is one widget at a time.
pub fn is_compact(area: Rect) -> bool {
    area.width < 1500 || area.height < 800
}

fn is_large(area: Rect) -> bool {
    area.width >= 1900 && area.height >= 1000
}

/// Between the widgets and the edge of the screen.
pub fn margin(area: Rect) -> i32 {
    if is_large(area) {
        40
    } else {
        28
    }
}

fn width(area: Rect) -> i32 {
    if is_large(area) {
        400
    } else {
        360
    }
}

/// The most that Friends uses, what Achievements gets before Friends has more
/// than half, and the least of both.
const FRIENDS: i32 = 640;
const ACHIEVEMENTS: i32 = 300;
const LEAST: i32 = 220;
const SESSION: i32 = 190;
const AUDIO: i32 = 152;
const PERFORMANCE: i32 = 236;

/// What Session leaves of the right side.
fn under_session(area: Rect) -> i32 {
    area.height - 2 * margin(area) - SESSION - GAP
}

/// Friends without Achievements under it.
pub fn tall_friends(area: Rect) -> i32 {
    under_session(area).clamp(LEAST, FRIENDS)
}

/// A widget's size on a screen of this size. Session and Audio get as much
/// more as they need for what they have to say.
pub fn size(kind: Kind, area: Rect) -> (i32, i32) {
    let compact = is_compact(area);
    let (margin, width) = (margin(area), width(area));
    // A chat needs more room than a list of icons.
    let room = under_session(area) - GAP;
    let friends = (room - ACHIEVEMENTS).max(room / 2).clamp(LEAST, FRIENDS);
    let (width, height) = match kind {
        Kind::Session => (width, SESSION),
        // What Audio and Performance leave between them.
        Kind::Games => {
            let room = area.height - 2 * (margin + GAP) - AUDIO - PERFORMANCE;
            (width, room.clamp(LEAST, 640))
        }
        Kind::Audio => (width, AUDIO),
        Kind::Performance => (width, PERFORMANCE),
        Kind::Achievements => (width, (room - friends).clamp(LEAST, 420)),
        Kind::Friends => (width, friends),
        Kind::Discord => (440, 640),
        Kind::Settings => (width, 300),
    };
    if !compact {
        return (width, height.min(area.height - 2 * margin));
    }
    // Wider, as it is alone, and as tall as there is room for if it scrolls.
    let room = area.height - BAR_TOP - BAR_HEIGHT - GAP - HINTS;
    let height = match kind {
        Kind::Games | Kind::Achievements | Kind::Friends | Kind::Discord => 560,
        _ => height,
    };
    (480.min(area.width - 2 * margin), height.min(room))
}

/// Where a widget goes until the player moves it, from the area's corner.
pub fn default_place(kind: Kind, area: Rect) -> (i32, i32) {
    let (width, height) = size(kind, area);
    let margin = margin(area);
    if is_compact(area) {
        return ((area.width - width) / 2, BAR_TOP + BAR_HEIGHT + GAP);
    }
    let below = |kind| size(kind, area).1 + GAP;
    let right = area.width - margin - width;
    match kind {
        Kind::Audio => (margin, margin),
        Kind::Games => (margin, margin + below(Kind::Audio)),
        Kind::Performance => (margin, area.height - margin - height),
        Kind::Session => (right, margin),
        Kind::Friends => (right, margin + below(Kind::Session)),
        Kind::Achievements => (right, margin + below(Kind::Session) + below(Kind::Friends)),
        Kind::Discord => (
            // Left of the column on the right.
            right - size(Kind::Session, area).0 - GAP,
            ((area.height - height) / 2).max(BAR_TOP + BAR_HEIGHT + GAP),
        ),
        Kind::Settings => (
            // Beside the chat, whose window would be over it.
            ((area.width - width) / 2)
                .min(default_place(Kind::Discord, area).0 - GAP - width)
                .max(margin),
            BAR_TOP + BAR_HEIGHT + GAP,
        ),
    }
}

/// Where the on-screen keyboard goes, and what the chat has to be cut to, so
/// that the player sees what is typed: beside the chat if there is room, and
/// under it otherwise. `keys` is where the keyboard would like to be.
pub fn beside_chat(keys: Rect, chat: Rect, area: Rect) -> (i32, i32) {
    let apart = keys.x + keys.width <= chat.x
        || chat.x + chat.width <= keys.x
        || chat.y + chat.height <= keys.y;
    if apart {
        return (keys.x, chat.height);
    }
    let (left, right) = (chat.x - GAP - keys.width, chat.x + chat.width + GAP);
    if left >= 0 {
        (left, chat.height)
    } else if right + keys.width <= area.width {
        (right, chat.height)
    } else {
        (keys.x, (keys.y - GAP - chat.y).max(160))
    }
}

/// Keeps a widget of this size inside the area.
pub fn keep_inside(place: (i32, i32), size: (i32, i32), area: Rect) -> (i32, i32) {
    (
        place.0.clamp(0, (area.width - size.0).max(0)),
        place.1.clamp(0, (area.height - size.1).max(0)),
    )
}

/// Where a smaller view of a widget goes, so that it stays in the widget's
/// corner of the screen.
pub fn shrink(frame: Rect, to: (i32, i32), area: Rect) -> (i32, i32) {
    let along = |start: i32, length: i32, to: i32, whole: i32| {
        if 2 * start + length > whole {
            start + length - to
        } else {
            start
        }
    };
    (
        along(frame.x, frame.width, to.0, area.width),
        along(frame.y, frame.height, to.1, area.height),
    )
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Screen {
    pub open: BTreeSet<Kind>,
    pub places: BTreeMap<Kind, (i32, i32)>,
    /// The one shown where there is room for one.
    pub current: Option<Kind>,
}

impl Default for Screen {
    fn default() -> Self {
        Screen {
            open: [Kind::Session, Kind::Audio, Kind::Performance].into(),
            places: BTreeMap::new(),
            current: Some(Kind::Session),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    screens: BTreeMap<String, Screen>,
    pub pinned: BTreeSet<Kind>,
    /// Games that minimize themselves without the focus, by product.
    pub keep_focus: BTreeSet<String>,
    /// Those that did it once, and in which launch.
    pub minimized: BTreeMap<String, String>,
}

impl Saved {
    /// A game went away as the bar took the focus. Once can be a coincidence,
    /// so it counts for this launch only until it happens in another one.
    pub fn saw_minimize(&mut self, product: &str, launch: &str) {
        let before = self.minimized.insert(product.into(), launch.into());
        if before.is_some_and(|before| before != launch) {
            self.minimized.remove(product);
            self.keep_focus.insert(product.into());
        }
    }

    pub fn needs_keep_focus(&self, product: &str, launch: &str) -> bool {
        self.keep_focus.contains(product)
            || self.minimized.get(product).is_some_and(|id| id == launch)
    }

    pub fn forget_minimize(&mut self, product: &str) {
        self.keep_focus.remove(product);
        self.minimized.remove(product);
    }
}

/// The remembered layout. A file that cannot be read or written only means
/// that nothing is remembered.
pub struct Store {
    path: Option<PathBuf>,
    pub saved: Saved,
}

impl Store {
    pub fn open(path: Option<PathBuf>) -> Self {
        let saved = path
            .as_deref()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Store { path, saved }
    }

    pub fn screen(&mut self, area: Rect) -> &mut Screen {
        let key = format!("{}x{}", area.width, area.height);
        self.saved.screens.entry(key).or_default()
    }

    pub fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Err(error) = write(path, &self.saved) {
            eprintln!("ferestre-overlay: {}: {error}", path.display());
        }
    }
}

/// The new file takes the place of the old one whole.
fn write(path: &Path, saved: &Saved) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let part = path.with_extension(format!("part-{}", std::process::id()));
    std::fs::write(&part, serde_json::to_vec_pretty(saved)?)?;
    std::fs::rename(&part, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keyboard_does_not_cover_the_chat() {
        let rect = |x, y, width, height| Rect {
            x,
            y,
            width,
            height,
        };
        let wide = rect(0, 0, 1920, 1080);
        let keys = rect(690, 760, 540, 258);
        let chat = rect(1080, 220, 440, 640);
        assert_eq!(beside_chat(keys, chat, wide), (1080 - GAP - 540, 640));
        let chat = rect(300, 220, 440, 640);
        assert_eq!(beside_chat(keys, chat, wide), (740 + GAP, 640));
        let chat = rect(1400, 220, 440, 640);
        assert_eq!(beside_chat(keys, chat, wide), (690, 640));
        // A small screen has room for one under the other.
        let small = rect(0, 0, 1280, 720);
        let keys = rect(370, 400, 540, 258);
        let chat = rect(400, 98, 480, 560);
        assert_eq!(beside_chat(keys, chat, small), (370, 400 - GAP - 98));
    }

    fn area(width: i32, height: i32) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width,
            height,
        }
    }

    fn rect(kind: Kind, area: Rect) -> Rect {
        let (x, y) = default_place(kind, area);
        let (width, height) = size(kind, area);
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn the_default_places_do_not_overlap() {
        for (width, height) in [
            (1920, 1080),
            (1920, 1200),
            (2293, 960),
            (2560, 1440),
            (3440, 1440),
        ] {
            let area = area(width, height);
            assert!(!is_compact(area));
            let bar = Rect {
                // With a call and a battery on it.
                x: (width - 800) / 2,
                y: BAR_TOP,
                width: 800,
                height: BAR_HEIGHT,
            };
            // Settings opens under the bar for a moment, over anything.
            let rects: Vec<_> = Kind::ALL[..7]
                .iter()
                .map(|kind| rect(*kind, area))
                .chain([bar])
                .collect();
            for (index, one) in rects.iter().enumerate() {
                assert_eq!(one.intersect(area), Some(*one), "{index} on {width}");
                for (other, two) in rects.iter().enumerate().skip(index + 1) {
                    assert_eq!(one.intersect(*two), None, "{index} and {other} on {width}");
                }
            }
        }
    }

    #[test]
    fn a_small_screen_has_room_for_one_widget_under_the_bar() {
        for (width, height) in [(1280, 720), (1280, 800), (960, 540)] {
            let area = area(width, height);
            assert!(is_compact(area));
            for kind in Kind::ALL {
                let place = rect(kind, area);
                assert!(place.y >= BAR_TOP + BAR_HEIGHT, "{kind:?}");
                assert!(place.y + place.height <= height - HINTS + GAP, "{kind:?}");
                assert!(place.x > 0 && place.x + place.width < width, "{kind:?}");
            }
        }
    }

    #[test]
    fn a_smaller_view_stays_in_the_corner() {
        let whole = area(1920, 1080);
        let frame = |x, y| Rect {
            x,
            y,
            width: 360,
            height: 200,
        };
        assert_eq!(shrink(frame(28, 28), (100, 40), whole), (28, 28));
        assert_eq!(shrink(frame(1532, 852), (100, 40), whole), (1792, 1012));
    }

    #[test]
    fn places_are_remembered_per_size_and_a_bad_file_is_forgotten() {
        let dir = std::env::temp_dir().join(format!("overlay-layout-{}", std::process::id()));
        let path = dir.join("deeper/bar.json");
        let mut store = Store::open(Some(path.clone()));
        assert_eq!(*store.screen(area(1920, 1080)), Screen::default());
        store
            .screen(area(1920, 1080))
            .places
            .insert(Kind::Audio, (5, 6));
        store.saved.pinned.insert(Kind::Performance);
        store.save();
        let mut again = Store::open(Some(path.clone()));
        assert_eq!(again.saved, store.saved);
        assert_eq!(again.screen(area(1920, 1080)).places[&Kind::Audio], (5, 6));
        assert!(again.screen(area(1280, 720)).places.is_empty());
        std::fs::write(&path, b"{\"screens\": 3").unwrap();
        assert_eq!(Store::open(Some(path)).saved, Saved::default());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn discord_has_its_place_from_when_it_was_called_chat() {
        let dir = std::env::temp_dir().join(format!("overlay-older-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bar.json");
        let older = br#"{"screens":{"1920x1080":{"open":["session","friends","chat"],
            "places":{"chat":[700,90],"friends":[5,6]},"current":"chat"}},
            "pinned":["friends"],"keep_focus":["A"],"minimized":{}}"#;
        std::fs::write(&path, older).unwrap();
        let mut store = Store::open(Some(path.clone()));
        assert_eq!(store.saved.pinned, [Kind::Friends].into());
        assert!(store.saved.needs_keep_focus("A", "1"));
        let screen = store.screen(area(1920, 1080));
        let open = [Kind::Session, Kind::Friends, Kind::Discord];
        assert_eq!(screen.open, open.into());
        assert_eq!(screen.places[&Kind::Discord], (700, 90));
        assert_eq!(screen.current, Some(Kind::Discord));
        // And the version before can still read what this one writes.
        store.save();
        let read = |bytes: &[u8]| serde_json::from_slice::<serde_json::Value>(bytes).unwrap();
        assert_eq!(read(&std::fs::read(&path).unwrap()), read(older));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn chat_is_an_icon_of_friends_and_discord_has_its_own() {
        let titles: Vec<_> = Tab::ALL.iter().map(|tab| tab.title()).collect();
        let chat = titles.iter().position(|title| *title == "Chat").unwrap();
        assert_eq!(titles[chat - 1..=chat + 1], ["Friends", "Chat", "Discord"]);
        assert_eq!(Tab::Chats.kind(), Kind::Friends);
        assert_eq!(Tab::Chats.icon(), "chat");
        assert_ne!(Kind::Discord.icon(), "chat");
        // Each widget has one of its own, in the same order.
        let own = Tab::ALL.iter().filter_map(|tab| match tab {
            Tab::Of(kind) => Some(*kind),
            Tab::Chats => None,
        });
        assert!(own.eq(Kind::ALL));
    }

    #[test]
    fn a_game_is_marked_for_good_only_after_two_launches() {
        let mut saved = Saved::default();
        saved.saw_minimize("A", "1");
        saved.saw_minimize("A", "1");
        assert!(saved.needs_keep_focus("A", "1"));
        assert!(!saved.needs_keep_focus("A", "2"));
        assert!(saved.keep_focus.is_empty());
        saved.saw_minimize("A", "2");
        assert!(saved.needs_keep_focus("A", "3"));
        assert!(!saved.needs_keep_focus("B", "2"));
        saved.forget_minimize("A");
        assert_eq!(saved, Saved::default());
    }

    #[test]
    fn the_chats_window_does_not_cover_settings() {
        for (width, height) in [(1500, 800), (1600, 900), (1920, 1080), (3440, 1440)] {
            let area = area(width, height);
            let right = default_place(Kind::Settings, area).0 + size(Kind::Settings, area).0;
            assert!(
                right < default_place(Kind::Discord, area).0,
                "{width}x{height}"
            );
        }
    }

    #[test]
    fn a_widget_stays_on_the_screen() {
        let whole = area(1000, 500);
        assert_eq!(keep_inside((-5, 490), (300, 100), whole), (0, 400));
        assert_eq!(keep_inside((900, 20), (1200, 100), whole), (0, 20));
    }

    #[test]
    fn friends_has_the_room_that_there_is() {
        let height = |kind, area| size(kind, area).1;
        let hd = area(1920, 1080);
        assert_eq!(tall_friends(hd), FRIENDS);
        // With Achievements under it both can be used.
        assert!(height(Kind::Friends, hd) >= 440 && height(Kind::Achievements, hd) >= 300);
        assert_eq!(height(Kind::Friends, area(2560, 1440)), FRIENDS);
    }
}

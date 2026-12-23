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
    Audio,
    Performance,
    Achievements,
    Friends,
    Chat,
    Settings,
}

impl Kind {
    /// In the order of the bar's icons.
    pub const ALL: [Kind; 7] = [
        Kind::Session,
        Kind::Audio,
        Kind::Performance,
        Kind::Achievements,
        Kind::Friends,
        Kind::Chat,
        Kind::Settings,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Kind::Session => "Session",
            Kind::Audio => "Audio",
            Kind::Performance => "Performance",
            Kind::Achievements => "Achievements",
            Kind::Friends => "Friends",
            Kind::Chat => "Chat",
            Kind::Settings => "Settings",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Kind::Session => "session",
            Kind::Audio => "audio",
            Kind::Performance => "performance",
            Kind::Achievements => "achievements",
            Kind::Friends => "friends",
            Kind::Chat => "chat",
            Kind::Settings => "settings",
        }
    }

    /// Settings has nothing to watch, and the chat is another program's
    /// window, which would keep taking clicks.
    pub fn can_pin(self) -> bool {
        !matches!(self, Kind::Settings | Kind::Chat)
    }
}

pub const BAR_HEIGHT: i32 = 60;
pub const BAR_TOP: i32 = 24;
pub const MARGIN: i32 = 28;
const GAP: i32 = 14;
const WIDTH: i32 = 360;
/// Left free at the bottom for the button hints.
const HINTS: i32 = 56;

/// Below this there is one widget at a time.
pub fn is_compact(area: Rect) -> bool {
    area.width < 1500 || area.height < 800
}

/// A widget's size on a screen of this size.
pub fn size(kind: Kind, area: Rect) -> (i32, i32) {
    let compact = is_compact(area);
    let session = 232;
    // The two lists share what Session leaves of the right side.
    let list = ((area.height - 2 * MARGIN - session - 2 * GAP) / 2).clamp(220, 420);
    let (width, height) = match kind {
        Kind::Session => (WIDTH, session),
        Kind::Audio => (WIDTH, 172),
        Kind::Performance => (WIDTH, 236),
        Kind::Achievements | Kind::Friends => (WIDTH, list),
        Kind::Chat => (440, 640),
        Kind::Settings => (WIDTH, 300),
    };
    if !compact {
        return (width, height.min(area.height - 2 * MARGIN));
    }
    // Wider, as it is alone, and as tall as there is room for if it scrolls.
    let room = area.height - BAR_TOP - BAR_HEIGHT - GAP - HINTS;
    let height = match kind {
        Kind::Achievements | Kind::Friends | Kind::Chat => 560,
        _ => height,
    };
    (480.min(area.width - 2 * MARGIN), height.min(room))
}

/// Where a widget goes until the player moves it, from the area's corner.
pub fn default_place(kind: Kind, area: Rect) -> (i32, i32) {
    let (width, height) = size(kind, area);
    if is_compact(area) {
        return ((area.width - width) / 2, BAR_TOP + BAR_HEIGHT + GAP);
    }
    let right = area.width - MARGIN - width;
    let below = |kind| size(kind, area).1 + GAP;
    match kind {
        Kind::Audio => (MARGIN, MARGIN),
        Kind::Performance => (MARGIN, area.height - MARGIN - height),
        Kind::Session => (right, MARGIN),
        Kind::Friends => (right, MARGIN + below(Kind::Session)),
        Kind::Achievements => (right, MARGIN + below(Kind::Session) + below(Kind::Friends)),
        Kind::Chat => (
            right - WIDTH - GAP,
            ((area.height - height) / 2).max(BAR_TOP + BAR_HEIGHT + GAP),
        ),
        Kind::Settings => ((area.width - width) / 2, BAR_TOP + BAR_HEIGHT + GAP),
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
                x: (width - 700) / 2,
                y: BAR_TOP,
                width: 700,
                height: BAR_HEIGHT,
            };
            // Settings opens under the bar for a moment, over anything.
            let rects: Vec<_> = Kind::ALL[..6]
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
    fn a_widget_stays_on_the_screen() {
        let whole = area(1000, 500);
        assert_eq!(keep_inside((-5, 490), (300, 100), whole), (0, 400));
        assert_eq!(keep_inside((900, 20), (1200, 100), whole), (0, 20));
    }
}

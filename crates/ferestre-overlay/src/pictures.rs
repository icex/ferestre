//! The friends' pictures and the achievements' icons.
//!
//! The social worker gets each from its host once, most of them before anybody
//! looks, and keeps it on disk (ferestre_core::bar::social). Here the files are
//! read away from the main loop, and put on the rows that wait for them. Until
//! then, and where there is none, a row has its letter or symbol.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use ferestre_core::bar::social::{FACE_PX, ICON_PX};
use gtk::gdk_pixbuf::Pixbuf;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::state::{Picture, Request};
use crate::widgets::{Act, Acts};

/// Where a picture goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Place {
    /// A friend's, in a circle.
    Face,
    /// An achievement's. Xbox draws them for a wide screen, some with no more
    /// than a small badge in the middle.
    Tile,
    /// Somebody's on their card.
    Portrait,
    /// A game somebody played.
    Game,
}

impl Place {
    /// In GTK's pixels. On a screen with two for each, a tile is as wide as
    /// the largest picture Xbox makes.
    fn size(self) -> (i32, i32) {
        match self {
            Place::Face => (36, 36),
            Place::Tile => (104, 58),
            Place::Portrait => (80, 80),
            Place::Game => (44, 44),
        }
    }

    /// The size the worker gets it in ahead of time.
    fn px(self) -> u32 {
        match self {
            Place::Face | Place::Portrait | Place::Game => FACE_PX,
            Place::Tile => ICON_PX,
        }
    }

    fn class(self) -> &'static str {
        match self {
            Place::Face => "photo",
            Place::Tile => "art",
            Place::Portrait => "portrait",
            Place::Game => "cover",
        }
    }
}

/// Nothing Xbox shows is larger. A file can be small and still unfold into
/// more than there is memory for.
const MOST: i32 = 4096;

type Waiting = Vec<glib::WeakRef<gtk::Picture>>;

enum Known {
    /// These wait for it.
    Asked(Waiting),
    Here(gdk::Texture),
    /// There is none, or it could not be had. One that comes after all is
    /// still shown on these.
    Missing(Waiting),
}

pub struct Pictures {
    acts: Acts,
    /// Each in the size of its place.
    known: RefCell<HashMap<(String, Place), Known>>,
    /// Those that are files of Ferestre's own.
    files: RefCell<HashMap<(PathBuf, Place), gdk::Texture>>,
    /// The screen's pixels for each of GTK's.
    pub scale: Cell<i32>,
}

impl Pictures {
    pub fn new(acts: &Acts) -> Rc<Self> {
        Rc::new(Pictures {
            acts: acts.clone(),
            known: RefCell::default(),
            files: RefCell::default(),
            scale: Cell::new(1),
        })
    }

    /// A picture that shows itself as soon as there is one.
    pub fn of(&self, url: &str, place: Place) -> gtk::Picture {
        let picture = blank(place);
        let mut known = self.known.borrow_mut();
        let key = (url.to_string(), place);
        match known.get_mut(&key) {
            Some(Known::Here(texture)) => show(&picture, texture),
            Some(Known::Asked(waiting) | Known::Missing(waiting)) => {
                // Each new list has new rows.
                waiting.retain(|old| old.upgrade().is_some());
                waiting.push(picture.downgrade());
            }
            None => {
                let waiting = vec![picture.downgrade()];
                known.insert(key, Known::Asked(waiting));
                drop(known);
                (self.acts)(Act::Request(Request::Picture {
                    url: url.into(),
                    px: place.px(),
                }));
            }
        }
        picture
    }

    /// One that Ferestre has as a file, such as a game's artwork. Nobody is asked
    /// for it.
    pub fn of_file(self: &Rc<Self>, path: &Path, place: Place) -> gtk::Picture {
        let picture = blank(place);
        let key = (path.to_path_buf(), place);
        if let Some(texture) = self.files.borrow().get(&key) {
            show(&picture, texture);
            return picture;
        }
        let (own, waiting) = (Rc::downgrade(self), picture.downgrade());
        let (path, scale) = (path.to_path_buf(), self.scale.get());
        glib::spawn_future_local(async move {
            let read = gio::spawn_blocking(move || read(&path, place, scale)).await;
            let Some(texture) = read.ok().flatten() else {
                return;
            };
            if let Some(picture) = waiting.upgrade() {
                show(&picture, &texture);
            }
            if let Some(own) = own.upgrade() {
                own.files.borrow_mut().insert(key, texture);
            }
        });
        picture
    }

    /// The worker's answer. Another can follow one that said there is none.
    pub fn hear(self: &Rc<Self>, answer: Picture) {
        let Picture { url, path } = answer;
        let waits = |(key, known): (&(String, Place), &Known)| {
            (key.0 == url && !matches!(known, Known::Here(_))).then(|| key.clone())
        };
        let places: Vec<_> = self.known.borrow().iter().filter_map(waits).collect();
        for key in places {
            let Some(path) = path.clone() else {
                self.keep(key, None);
                continue;
            };
            let (scale, place) = (self.scale.get(), key.1);
            let own = Rc::downgrade(self);
            glib::spawn_future_local(async move {
                let read = gio::spawn_blocking(move || read(&path, place, scale)).await;
                if let Some(own) = own.upgrade() {
                    own.keep(key, read.ok().flatten());
                }
            });
        }
    }

    fn keep(&self, key: (String, Place), texture: Option<gdk::Texture>) {
        let mut known = self.known.borrow_mut();
        let waiting = match known.get_mut(&key) {
            Some(Known::Asked(waiting) | Known::Missing(waiting)) => std::mem::take(waiting),
            _ => return,
        };
        let now = match texture {
            Some(texture) => {
                for picture in waiting.iter().filter_map(glib::WeakRef::upgrade) {
                    show(&picture, &texture);
                }
                Known::Here(texture)
            }
            None => Known::Missing(waiting),
        };
        known.insert(key, now);
    }

    /// Those that could not be had may be there the next time. This asks for the
    /// rows that are still there. A new one asks when it is made.
    pub fn retry(&self) {
        let mut again = Vec::new();
        self.known.borrow_mut().retain(|(url, place), known| {
            let Known::Missing(waiting) = known else {
                return true;
            };
            waiting.retain(|old| old.upgrade().is_some());
            if waiting.is_empty() {
                return false;
            }
            again.push(Request::Picture {
                url: url.clone(),
                px: place.px(),
            });
            *known = Known::Asked(std::mem::take(waiting));
            true
        });
        for request in again {
            (self.acts)(Act::Request(request));
        }
    }

    /// For another game, which may be another Player's.
    pub fn forget(&self) {
        self.known.borrow_mut().clear();
        self.files.borrow_mut().clear();
    }
}

fn blank(place: Place) -> gtk::Picture {
    gtk::Picture::builder()
        .css_classes([place.class()])
        .overflow(gtk::Overflow::Hidden)
        .content_fit(gtk::ContentFit::Contain)
        .can_target(false)
        .visible(false)
        .build()
}

fn show(picture: &gtk::Picture, texture: &gdk::Texture) {
    picture.set_paintable(Some(texture));
    picture.set_visible(true);
}

/// The picture in a file, for its place on a screen of this scale. It fills the
/// place, but an icon is shown whole if too much of it would be cut off. Runs
/// on a worker thread.
fn read(path: &Path, place: Place, scale: i32) -> Option<gdk::Texture> {
    let (_, width, height) = Pixbuf::file_info(path)?;
    if !(1..=MOST).contains(&width) || !(1..=MOST).contains(&height) {
        return None;
    }
    let (across, down) = place.size();
    let (across, down) = (across * scale, down * scale);
    let x = f64::from(across) / f64::from(width);
    let y = f64::from(down) / f64::from(height);
    let whole = place == Place::Tile && x.max(y) > x.min(y) * 1.2;
    let share = if whole { x.min(y) } else { x.max(y) };
    // The rest of a long strip would not be seen.
    let to = |length: i32, most: i32| {
        let length = f64::from(length) * share;
        let length = if whole { length.round() } else { length.ceil() };
        (length as i32).clamp(1, most * 4)
    };
    let read = Pixbuf::from_file_at_scale(path, to(width, across), to(height, down), false).ok()?;
    // Cut to the place here: GTK would put it between two pixels.
    let (width, height) = (read.width().min(across), read.height().min(down));
    let (x, y) = ((read.width() - width) / 2, (read.height() - height) / 2);
    let read = read.new_subpixbuf(x, y, width, height);
    Some(gdk::Texture::for_pixbuf(&read))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_scaled_to_fill_its_place() {
        let dir = std::env::temp_dir().join(format!("overlay-pictures-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, width, height| {
            let path = dir.join(name);
            let rgb = gtk::gdk_pixbuf::Colorspace::Rgb;
            let pixels = Pixbuf::new(rgb, false, 8, width, height).unwrap();
            pixels.fill(0x336699ff);
            pixels.savev(&path, "png", &[]).unwrap();
            path
        };
        let size = |path: &Path, place| read(path, place, 2).map(|t| (t.width(), t.height()));
        let face = |path: &Path| size(path, Place::Face);
        let tile = |path: &Path| size(path, Place::Tile);
        let (wide, square) = (file("wide", 208, 117), file("square", 40, 40));
        assert_eq!(face(&wide), Some((72, 72)));
        assert_eq!(face(&square), Some((72, 72)));
        assert_eq!(tile(&wide), Some((208, 116)), "as it came, but for a line");
        assert_eq!(tile(&square), Some((116, 116)), "whole");
        let strip = file("strip", 4000, 2);
        assert_eq!(face(&strip), Some((72, 72)));
        assert_eq!(tile(&strip), Some((208, 1)));
        assert_eq!(face(&file("huge", 5000, 2)), None);
        std::fs::write(dir.join("page"), "<html>").unwrap();
        assert_eq!(face(&dir.join("page")), None);
        assert_eq!(face(&dir.join("gone")), None);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

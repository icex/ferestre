//! The friends' pictures and the achievements' icons.
//!
//! The social worker gets each from its host once, without saying who asks, and
//! keeps it on disk (ferestre_core::bar::social). Here the files are read away
//! from the main loop, and put on the rows that wait for them. Until then, and
//! where there is none, a row has its letter or symbol.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use gtk::gdk_pixbuf::Pixbuf;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::state::{Picture, Request};
use crate::widgets::{Act, Acts};

/// How wide they are in a row, in GTK's pixels.
const SIZE: i32 = 36;
/// Nothing Xbox shows is larger. A file can be small and still unfold into
/// more than there is memory for.
const MOST: i32 = 4096;

enum Known {
    /// These wait for it.
    Asked(Vec<glib::WeakRef<gtk::Picture>>),
    Here(gdk::Texture),
    /// There is none, or it could not be had.
    Missing,
}

pub struct Pictures {
    acts: Acts,
    known: RefCell<HashMap<String, Known>>,
    /// The screen's pixels for each of GTK's.
    pub scale: Cell<i32>,
}

impl Pictures {
    pub fn new(acts: &Acts) -> Rc<Self> {
        Rc::new(Pictures {
            acts: acts.clone(),
            known: RefCell::default(),
            scale: Cell::new(1),
        })
    }

    /// A picture that shows itself as soon as there is one.
    pub fn of(&self, url: &str) -> gtk::Picture {
        let picture = gtk::Picture::builder()
            .css_classes(["photo"])
            .overflow(gtk::Overflow::Hidden)
            .content_fit(gtk::ContentFit::Cover)
            .can_target(false)
            .visible(false)
            .build();
        let mut known = self.known.borrow_mut();
        match known.get_mut(url) {
            Some(Known::Here(texture)) => show(&picture, texture),
            Some(Known::Asked(waiting)) => waiting.push(picture.downgrade()),
            Some(Known::Missing) => {}
            None => {
                known.insert(url.into(), Known::Asked(vec![picture.downgrade()]));
                drop(known);
                (self.acts)(Act::Request(Request::Picture {
                    url: url.into(),
                    px: (SIZE * self.scale.get()).unsigned_abs(),
                }));
            }
        }
        picture
    }

    /// The worker's answer.
    pub fn hear(self: &Rc<Self>, answer: Picture) {
        let Picture { url, path } = answer;
        let Some(path) = path else {
            return self.keep(url, None);
        };
        let size = SIZE * self.scale.get();
        let own = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let read = gio::spawn_blocking(move || read(&path, size)).await;
            if let Some(own) = own.upgrade() {
                own.keep(url, read.ok().flatten());
            }
        });
    }

    fn keep(&self, url: String, texture: Option<gdk::Texture>) {
        let now = texture.clone().map_or(Known::Missing, Known::Here);
        let before = self.known.borrow_mut().insert(url, now);
        if let (Some(Known::Asked(waiting)), Some(texture)) = (before, texture) {
            for picture in waiting.iter().filter_map(glib::WeakRef::upgrade) {
                show(&picture, &texture);
            }
        }
    }

    /// Those that could not be had may be there the next time.
    pub fn retry(&self) {
        let missing = |known: &Known| matches!(known, Known::Missing);
        self.known.borrow_mut().retain(|_, known| !missing(known));
    }

    /// For another game, which may be another Player's.
    pub fn forget(&self) {
        self.known.borrow_mut().clear();
    }
}

fn show(picture: &gtk::Picture, texture: &gdk::Texture) {
    picture.set_paintable(Some(texture));
    picture.set_visible(true);
}

/// The picture in a file, just large enough to fill a square of this size.
/// Runs on a worker thread.
fn read(path: &Path, size: i32) -> Option<gdk::Texture> {
    let (_, width, height) = Pixbuf::file_info(path)?;
    if !(1..=MOST).contains(&width) || !(1..=MOST).contains(&height) {
        return None;
    }
    let share = f64::from(size) / f64::from(width.min(height));
    // The rest of a long strip would not be seen.
    let to = |length: i32| ((f64::from(length) * share).ceil() as i32).min(size * 4);
    let read = Pixbuf::from_file_at_scale(path, to(width), to(height), false);
    Some(gdk::Texture::for_pixbuf(&read.ok()?))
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
        let size = |path: &Path| read(path, 72).map(|t| (t.width(), t.height()));
        assert_eq!(size(&file("wide", 320, 180)), Some((128, 72)));
        assert_eq!(size(&file("small", 40, 40)), Some((72, 72)));
        assert_eq!(size(&file("strip", 4000, 2)), Some((288, 72)));
        assert_eq!(size(&file("huge", 5000, 2)), None);
        std::fs::write(dir.join("page"), "<html>").unwrap();
        assert_eq!(size(&dir.join("page")), None);
        assert_eq!(size(&dir.join("gone")), None);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

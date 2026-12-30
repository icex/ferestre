//! Looking at a game's window through KWin: where it is, and its picture.
//!
//! KWin itself draws the window for `CaptureWindow`, so it does not matter whether
//! the game is an X11 or a Wayland program, uses a Gamescope, stands still or is
//! behind something. Since Plasma 6.8 it does that for every program of the user's.
//! Where it says no, the game's artwork has to do.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use ferestre_core::suspend::cover::unfinished;
use ferestre_core::suspend::{ask_kwin, Games};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use serde::{Deserialize, Serialize};

const KWIN: &str = "org.kde.KWin";
/// How long KWin may take for a picture.
const TAKES: Duration = Duration::from_secs(3);
/// More than any screen has.
const BYTES: usize = 1 << 29;
/// How many points of two pictures are compared.
const POINTS: usize = 4096;
/// What counts as black, of 255.
const BLACK: u8 = 12;
/// How long a game that goes on may show what it showed before: it may stand in a
/// menu. That looks the same as its picture.
const MOVES_WITHIN: Duration = Duration::from_millis(900);
/// Where KWin gives no pictures: how long a game takes to draw, mostly.
const DRAWS_IN: Duration = Duration::from_millis(700);
/// How often it is looked, at first and later. Each time takes a whole picture.
const LOOKS: [Duration; 2] = [Duration::from_millis(30), Duration::from_millis(200)];
/// What counts as a black bar beside a game's own picture, of 255.
const BAR: u8 = 2;

/// KWin lets a window grow as it comes up, and the desktop is seen around it. Its
/// picture shows nothing of that.
const COMES_UP_IN: Duration = Duration::from_millis(600);

/// Where a game's window is, in KWin's units.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub id: String,
    /// The player is in it, or in the bar over it.
    pub front: bool,
    pub minimized: bool,
    pub fullscreen: bool,
    pub output: String,
    /// The output's size.
    pub size: (f64, f64),
    /// On the output: left, top, width and height.
    pub rect: (f64, f64, f64, f64),
}

impl Place {
    /// Whether nothing else is seen on its output. A window among others gets no
    /// cover.
    pub fn fills(&self) -> bool {
        let (left, top, width, height) = self.rect;
        let covers = left <= 1.0
            && top <= 1.0
            && left + width >= self.size.0 - 1.0
            && top + height >= self.size.1 - 1.0;
        self.fullscreen || covers
    }
}

const PLACE: &str = "\
const area = w => w.frameGeometry.width * w.frameGeometry.height;
const own = Array.from(workspace.stackingOrder).filter(w => pids.includes(w.pid) && w.normalWindow)
    .sort((a, b) => area(b) - area(a) || a.minimized - b.minimized)[0];
const active = workspace.activeWindow;
const seen = w => w.normalWindow && !w.minimized && own && w.output === own.output;
const top = Array.from(workspace.stackingOrder).filter(seen).pop();
const inIt = active && pids.includes(active.pid);
tell(own && own.output ? JSON.stringify({
    id: String(own.internalId),
    front: Boolean(inIt || (!active || !active.normalWindow) && top && pids.includes(top.pid)),
    minimized: own.minimized, fullscreen: own.fullScreen, output: own.output.name,
    size: [own.output.geometry.width, own.output.geometry.height],
    rect: [own.frameGeometry.x - own.output.geometry.x, own.frameGeometry.y - own.output.geometry.y,
           own.frameGeometry.width, own.frameGeometry.height],
}) : 'null');
";

/// What the player is to see now that a game is put aside, as Ferestre's window has
/// it (`focus_return.rs` in `ferestre-gui`): that window if it is open, or else the
/// one that was behind the game.
const TURN: &str = "\
const all = Array.from(workspace.stackingOrder).filter(w => w.normalWindow);
const ours = all.filter(w => String(w.resourceClass) === app && !w.transient).pop();
const here = w => !w.minimized && (!w.desktops.length || w.desktops.includes(workspace.currentDesktop));
const next = ours || all.filter(here).pop();
if (next) {
    next.minimized = false;
    if (next.desktops.length) workspace.currentDesktop = next.desktops[0];
    workspace.activeWindow = next;
}
tell(next ? String(next.internalId) : '');
";

fn name() -> String {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    format!("ferestre-cover-{}-{number}", std::process::id())
}

/// Where the main window of `pids` is. `None` while they have none.
pub fn place(pids: &[u32]) -> Result<Option<Place>> {
    let source = format!("const pids = {};\n{PLACE}", serde_json::to_string(pids)?);
    Ok(serde_json::from_str(&ask_kwin(&name(), &source)?)?)
}

/// Put what comes next in front, and return its window's id.
pub fn turn() -> Result<String> {
    let app = serde_json::to_string(ferestre_core::bar::APP_ID)?;
    ask_kwin(&name(), &format!("const app = {app};\n{TURN}"))
}

/// How KWin laid a picture out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    /// A `QImage::Format`.
    pub format: u32,
}

impl Layout {
    fn memory_format(self) -> Option<gdk::MemoryFormat> {
        use gdk::MemoryFormat::*;
        // Without an alpha nothing is black here: the picture is put on black.
        Some(match self.format {
            4..=6 => B8g8r8a8Premultiplied,
            16..=18 => R8g8b8a8Premultiplied,
            25..=27 => R16g16b16a16Premultiplied,
            _ => return None,
        })
    }

    fn pixel(self) -> usize {
        if self.format >= 25 {
            8
        } else {
            4
        }
    }

    fn bytes(self) -> Option<usize> {
        let row = self.width as usize * self.pixel();
        let bytes = self.stride as usize * self.height as usize;
        let is_sane = self.memory_format().is_some()
            && row > 0
            && self.stride as usize >= row
            && (1..=BYTES).contains(&bytes);
        is_sane.then_some(bytes)
    }
}

#[derive(Debug, Clone)]
pub struct Picture {
    pub layout: Layout,
    pub bytes: glib::Bytes,
}

impl Picture {
    /// Of the window with this id, as KWin shows it.
    pub fn take(window: &str) -> Result<Picture> {
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
        let compositing = bus
            .call_sync(
                Some(KWIN),
                "/Compositor",
                "org.freedesktop.DBus.Properties",
                "Get",
                Some(&("org.kde.kwin.Compositing", "compositingType").to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                TAKES.as_millis() as i32,
                gio::Cancellable::NONE,
            )?
            .child_value(0)
            .as_variant()
            .and_then(|kind| kind.get::<String>());
        // KWin 6.8 crashes on this without a graphics card, and the desktop with it.
        ensure!(
            compositing.is_some_and(|kind| kind.starts_with("gl")),
            "KWin draws without a graphics card"
        );
        let (from, to) = std::io::pipe()?;
        let files = gio::UnixFDList::new();
        let index = files.append(to.as_fd())?;
        drop(to);
        let options = glib::VariantDict::new(None);
        options.insert("native-resolution", true);
        options.insert("include-decoration", false);
        options.insert("include-shadow", false);
        options.insert("include-cursor", false);
        let args = glib::Variant::tuple_from_iter([
            window.to_variant(),
            options.end(),
            glib::variant::Handle(index).to_variant(),
        ]);
        let (answer, _) = bus.call_with_unix_fd_list_sync(
            Some(KWIN),
            "/org/kde/KWin/ScreenShot2",
            "org.kde.KWin.ScreenShot2",
            "CaptureWindow",
            Some(&args),
            None,
            gio::DBusCallFlags::NONE,
            TAKES.as_millis() as i32,
            Some(&files),
            gio::Cancellable::NONE,
        )?;
        // Or the pipe would never end.
        drop(files);
        let about = glib::VariantDict::new(Some(&answer.child_value(0)));
        let number = |name: &str| about.lookup::<u32>(name).ok().flatten();
        let layout = Layout {
            width: number("width").context("no width")?,
            height: number("height").context("no height")?,
            stride: number("stride").context("no stride")?,
            format: number("format").context("no format")?,
        };
        Self::read(layout, from)
    }

    fn read(layout: Layout, from: impl Read) -> Result<Picture> {
        let size = layout.bytes().context("a picture of an unknown kind")?;
        let mut bytes = Vec::with_capacity(size);
        from.take(size as u64).read_to_end(&mut bytes)?;
        ensure!(bytes.len() == size, "half a picture");
        Ok(Picture {
            layout,
            bytes: glib::Bytes::from_owned(bytes),
        })
    }

    pub fn texture(&self) -> Option<gdk::Texture> {
        let Layout {
            width,
            height,
            stride,
            ..
        } = self.layout;
        let format = self.layout.memory_format()?;
        let (width, height) = (width as i32, height as i32);
        let texture = gdk::MemoryTexture::new(width, height, format, &self.bytes, stride as usize);
        Some(texture.upcast())
    }

    /// The colours of some points all over it.
    fn points(&self) -> Vec<[u8; 3]> {
        let Layout {
            width,
            height,
            stride,
            ..
        } = self.layout;
        let (pixel, all) = (self.layout.pixel(), width as usize * height as usize);
        // The high byte of each colour.
        let part = pixel / 4;
        (0..all)
            .step_by((all / POINTS).max(1) | 1)
            .filter_map(|n| {
                let (x, y) = (n % width as usize, n / width as usize);
                let at = y * stride as usize + x * pixel;
                let colour = |n: usize| self.bytes.get(at + n * part + part - 1).copied();
                Some([colour(0)?, colour(1)?, colour(2)?])
            })
            .collect()
    }

    fn is_black(&self) -> bool {
        self.points().iter().flatten().all(|part| *part <= BLACK)
    }

    /// The part of it without the black bars that a game with another shape than its
    /// screen has on both sides: left, top, width and height, of 1.
    pub fn inner(&self) -> (f32, f32, f32, f32) {
        let layout = self.layout;
        let (width, height) = (layout.width as usize, layout.height as usize);
        let pixel = layout.pixel();
        let part = pixel / 4;
        let is_lit = |at: &[u8]| (0..3).any(|n| at[n * part + part - 1] > BAR);
        let (mut side, mut first, mut last) = (width, height, 0);
        for (y, row) in self.bytes.chunks(layout.stride as usize).enumerate() {
            let mut row = row[..width * pixel].chunks_exact(pixel);
            let Some(left) = row.clone().position(is_lit) else {
                continue;
            };
            let right = row.rposition(is_lit).map_or(0, |x| width - 1 - x);
            side = side.min(left).min(right);
            (first, last) = (first.min(y), y);
        }
        if first == height {
            return (0.0, 0.0, 1.0, 1.0);
        }
        let end = first.min(height - 1 - last);
        let of = |n: usize, all: usize| n as f32 / all as f32;
        let (across, down) = (of(side, width), of(end, height));
        (across, down, 1.0 - 2.0 * across, 1.0 - 2.0 * down)
    }

    fn is_like(&self, other: &Picture) -> bool {
        self.layout == other.layout && self.points() == other.points()
    }
}

/// What is kept of a suspended game: where its window was, and its last picture, if
/// there is one.
pub struct Kept {
    pub place: Place,
    pub picture: Option<Picture>,
}

impl Kept {
    /// A line of JSON, and then the picture as it is: it is there at once then.
    pub fn write(&self, file: &Path) -> Result<()> {
        let new = unfinished(file);
        let _ = std::fs::remove_file(&new);
        let write = || -> Result<()> {
            let mut out = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&new)?;
            let layout = self.picture.as_ref().map(|picture| picture.layout);
            writeln!(out, "{}", serde_json::json!([self.place, layout]))?;
            if let Some(picture) = &self.picture {
                out.write_all(&picture.bytes)?;
            }
            std::fs::rename(&new, file)?;
            Ok(())
        };
        write().inspect_err(|_| {
            let _ = std::fs::remove_file(&new);
        })
    }

    pub fn read(file: &Path) -> Result<Kept> {
        let mut from = BufReader::new(std::fs::File::open(file)?);
        let mut line = String::new();
        from.by_ref().take(4096).read_line(&mut line)?;
        let (place, layout): (Place, Option<Layout>) = serde_json::from_str(&line)?;
        let picture = layout.map(|it| Picture::read(it, from)).transpose()?;
        Ok(Kept { place, picture })
    }

    /// Of a game whose window is there.
    pub fn take(pids: &[u32]) -> Result<Kept> {
        let place = place(pids)?.context("the game has no window")?;
        if !place.fills() || place.minimized {
            bail!("the game does not fill its screen");
        }
        let picture = Picture::take(&place.id)
            .inspect_err(|error| eprintln!("ferestre-overlay: no picture of the game: {error:#}"))
            .ok()
            // A game may be between two of its own.
            .filter(|picture| !picture.is_black());
        Ok(Kept { place, picture })
    }
}

/// Wait until the game of a launch has drawn something new, or has ended, while
/// `is_wanted`. A black picture counts too once its window has been there for
/// `stays_black`: that is what the game shows then, and it takes the player's keys.
pub fn wait_until_drawn(
    games: &Games,
    id: &str,
    stays_black: Duration,
    is_wanted: impl Fn() -> bool,
) {
    let mut before: Option<(Picture, Instant)> = None;
    let mut since: Option<Instant> = None;
    let began = Instant::now();
    while is_wanted() {
        let pids = games.processes(id);
        if pids.is_empty() {
            return;
        }
        // Another window may have taken the place of the first.
        let there = place(&pids);
        let there = there.ok().flatten().filter(|place| !place.minimized);
        if let Some(place) = there {
            let since = *since.get_or_insert_with(Instant::now);
            match Picture::take(&place.id) {
                Err(_) if since.elapsed() >= DRAWS_IN => return,
                Ok(_) if since.elapsed() >= stays_black => return,
                Ok(picture) if !picture.is_black() => match &before {
                    None => before = Some((picture, Instant::now())),
                    Some((first, at)) => {
                        let has_drawn = !picture.is_like(first) || at.elapsed() >= MOVES_WITHIN;
                        if has_drawn && since.elapsed() >= COMES_UP_IN {
                            return;
                        }
                    }
                },
                _ => {}
            }
        }
        std::thread::sleep(LOOKS[usize::from(began.elapsed() > Duration::from_secs(2))]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(width: u32, height: u32, format: u32, colour: impl Fn(u32) -> u8) -> Picture {
        let mut layout = Layout {
            width,
            height,
            stride: 0,
            format,
        };
        // With some room at the end of each row, as graphics cards like it.
        layout.stride = width * layout.pixel() as u32 + 16;
        let bytes: Vec<u8> = (0..layout.stride * height).map(colour).collect();
        Picture::read(layout, bytes.as_slice()).unwrap()
    }

    fn place(rect: (f64, f64, f64, f64), fullscreen: bool) -> Place {
        Place {
            id: "{1}".into(),
            front: true,
            minimized: false,
            fullscreen,
            output: "DP-1".into(),
            size: (5120.0, 1440.0),
            rect,
        }
    }

    #[test]
    fn only_a_game_that_fills_its_screen_gets_a_cover() {
        assert!(place((0.0, 0.0, 5120.0, 1440.0), false).fills());
        // Black at the sides.
        assert!(place((1280.0, 0.0, 2560.0, 1440.0), true).fills());
        assert!(!place((1280.0, 0.0, 2560.0, 1440.0), false).fills());
        assert!(!place((0.0, 30.0, 5120.0, 1410.0), false).fills());
    }

    #[test]
    fn a_picture_comes_back_as_it_was_and_only_the_player_can_read_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("1.picture");
        for picture in [Some(picture(64, 40, 18, |n| n as u8)), None] {
            let place = place((0.0, 0.0, 5120.0, 1440.0), true);
            Kept { place, picture }.write(&file).unwrap();
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let kept = Kept::read(&file).unwrap();
            assert_eq!(kept.place.size, (5120.0, 1440.0));
            if let Some(picture) = kept.picture {
                assert_eq!(picture.layout.width, 64);
                assert_eq!(&picture.bytes[..5], [0, 1, 2, 3, 4]);
            }
        }
        std::fs::write(&file, "[1, 2]\n").unwrap();
        assert!(Kept::read(&file).is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn half_a_picture_and_an_unknown_kind_are_refused() {
        let whole = picture(64, 40, 18, |_| 9);
        assert!(Picture::read(whole.layout, &whole.bytes[1..]).is_err());
        for (format, stride) in [(24, 256), (18, 255), (18, u32::MAX)] {
            let layout = Layout {
                format,
                stride,
                ..whole.layout
            };
            assert!(layout.bytes().is_none(), "{layout:?}");
        }
    }

    #[test]
    fn the_black_bars_beside_a_game_are_found() {
        for format in [4, 18, 27] {
            // As above: 16 bytes more in each row. The alpha is no light.
            let pixel = if format == 27 { 8 } else { 4 };
            let row = 320 * pixel + 16;
            let lit = |across: std::ops::Range<u32>, down: std::ops::Range<u32>| {
                picture(320, 90, format, move |n| {
                    let (x, y) = (n % row / pixel, n / row);
                    let is_alpha = n % row % pixel >= pixel / 4 * 3;
                    let is_lit = across.contains(&x) && down.contains(&y);
                    if is_alpha || is_lit {
                        255
                    } else {
                        0
                    }
                })
            };
            assert_eq!(lit(80..240, 0..90).inner(), (0.25, 0.0, 0.5, 1.0));
            assert_eq!(lit(0..320, 9..81).inner(), (0.0, 0.1, 1.0, 0.8));
            // A dark place in the game's own picture is not one, and neither is all.
            assert_eq!(lit(160..320, 0..90).inner(), (0.0, 0.0, 1.0, 1.0));
            assert_eq!(lit(0..0, 0..0).inner(), (0.0, 0.0, 1.0, 1.0));
        }
    }

    #[test]
    fn a_new_picture_is_told_from_an_old_and_from_a_black_one() {
        for format in [4, 18, 27] {
            let one = picture(640, 360, format, |n| (n / 7) as u8);
            let other = picture(640, 360, format, |n| (n / 7) as u8 ^ 32);
            assert!(one.is_like(&one.clone()) && !one.is_like(&other));
            assert!(!one.is_black());
            // The alpha does not count.
            let pixel = one.layout.pixel() as u32;
            let row = one.layout.stride;
            let black = move |n: u32| {
                let is_alpha = n % row % pixel >= pixel / 4 * 3;
                if is_alpha {
                    255
                } else {
                    3
                }
            };
            assert!(picture(640, 360, format, black).is_black());
        }
    }
}

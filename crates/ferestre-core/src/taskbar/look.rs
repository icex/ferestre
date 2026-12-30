//! Whether a window has an icon of its own.
//!
//! KWin's scripts cannot see what an icon looks like. But KWin also answers KRunner's search
//! for windows, with the name of a window's icon, or its pixels where it has no name.

use crate::dbus::Bus;
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::sync::mpsc::channel;
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::properties::WmHints;
use x11rb::protocol::res::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};

/// What KWin gives a Wayland window that has no icon and no desktop entry.
const WAYLAND: &str = "wayland";
/// How long the X server may take. Any other client can hold it up.
const ANSWERS_WITHIN: Duration = Duration::from_secs(2);

/// A window as a script in KWin tells of it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub(super) struct Window {
    pub id: String,
    pub pid: u32,
    /// The name of its desktop entry, by its own word. An X11 window has none.
    pub app: String,
    pub class: String,
    pub title: String,
}

/// Whether the taskbar has nothing to show for `window` but a sign for any window.
pub(super) fn is_plain(window: &Window) -> Result<bool> {
    let term = match window.class.is_empty() {
        true => &window.title,
        false => &window.class,
    };
    let found = Bus::session()?.call(
        "org.kde.KWin",
        "/WindowsRunner",
        "org.kde.krunner1",
        "Match",
        &[term],
    )?;
    Ok(match icon_of(&found, &window.id)? {
        Icon::None => true,
        Icon::Named(name) => name == WAYLAND,
        Icon::Pixels { width, rgba } => {
            is_wines(width, rgba) || window.app.is_empty() && !has_x11_icon(window.pid)?
        }
    })
}

#[derive(Debug, PartialEq, Eq)]
enum Icon<'a> {
    None,
    Named(&'a str),
    /// Without gaps between the rows.
    Pixels {
        width: usize,
        rgba: &'a [u8],
    },
}

/// The icon of the window `id` in an answer of KRunner's kind, `a(sssida{sv})`.
fn icon_of<'a>(answer: &'a [u8], id: &str) -> Result<Icon<'a>> {
    let mut answer = Answer {
        body: answer,
        at: 0,
    };
    let end = answer.array()?;
    while answer.at < end {
        answer.align(8);
        // It has what would be done with the window in front.
        let is_it = answer.string()?.ends_with(id);
        answer.string()?;
        let name = answer.string()?;
        answer.number()?;
        answer.align(8);
        answer.take(8)?;
        let mut icon = match name {
            "" => Icon::None,
            name => Icon::Named(name),
        };
        let end = answer.array()?;
        while answer.at < end {
            answer.align(8);
            answer.string()?;
            match answer.signature()? {
                b"s" => drop(answer.string()?),
                b"(iiibiiay)" => {
                    answer.align(8);
                    let [width, _, row, _, _, _] = [(); 6].map(|()| answer.number());
                    let (width, row) = (width? as usize, row? as usize);
                    let length = answer.number()? as usize;
                    let rgba = answer.take(length)?;
                    if width > 0 && row == width * 4 {
                        icon = Icon::Pixels { width, rgba };
                    }
                }
                _ => bail!("KWin says something new of its windows"),
            }
        }
        if is_it {
            return Ok(icon);
        }
    }
    bail!("KWin does not find the window")
}

/// The body of a D-Bus message, read from its start.
struct Answer<'a> {
    body: &'a [u8],
    at: usize,
}

impl<'a> Answer<'a> {
    fn align(&mut self, to: usize) {
        self.at = self.at.next_multiple_of(to);
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8]> {
        let end = self.at.checked_add(length);
        let taken = end.and_then(|end| self.body.get(self.at..end));
        self.at += length;
        taken.context("KWin's answer is cut")
    }

    fn number(&mut self) -> Result<u32> {
        self.align(4);
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }

    fn string(&mut self) -> Result<&'a str> {
        let length = self.number()? as usize;
        let text = std::str::from_utf8(self.take(length)?)?;
        self.take(1)?;
        Ok(text)
    }

    fn signature(&mut self) -> Result<&'a [u8]> {
        let length = self.take(1)?[0].into();
        let signature = self.take(length)?;
        self.take(1)?;
        Ok(signature)
    }

    /// Where an array ends whose parts are laid out by eight, as all here are.
    fn array(&mut self) -> Result<usize> {
        let length = self.number()? as usize;
        self.align(8);
        Ok(self.at + length)
    }
}

/// Whether that is the empty window which Wine gives a window without an icon. It has been the
/// same in every Wine and Proton for years. Only the inside of it is looked at, for its edge
/// depends on how large it was: below a blue line it is white, and a little darker to its end.
fn is_wines(width: usize, rgba: &[u8]) -> bool {
    const ROWS: [[i32; 3]; 6] = [
        [118, 144, 181],
        [251, 251, 251],
        [244, 244, 244],
        [237, 237, 237],
        [230, 230, 230],
        [225, 225, 225],
    ];
    const NEAR: i32 = 12;
    let part = width / 8;
    if part == 0 || rgba.len() != width * width * 4 {
        return false;
    }
    let mean = |row: usize, column: usize, colour: usize| {
        let rows = row * part..(row + 1) * part;
        let values = rows.flat_map(|y| {
            (column * part..(column + 1) * part)
                .map(move |x| i32::from(rgba[(y * width + x) * 4 + colour]))
        });
        values.sum::<i32>() / (part * part) as i32
    };
    ROWS.iter().enumerate().all(|(row, wanted)| {
        (1..7).all(|column| {
            let is_near = |(colour, wanted): (usize, &i32)| {
                (mean(row + 1, column, colour) - wanted).abs() <= NEAR
            };
            wanted.iter().enumerate().all(is_near) && mean(row + 1, column, 3) > 250
        })
    })
}

/// Whether a window of `pid` has an icon in the X server. KWin gives the others the X server's
/// own sign, which looks different in every icon theme.
fn has_x11_icon(pid: u32) -> Result<bool> {
    let (tell, told) = channel();
    let thread = std::thread::Builder::new().name("icons".into());
    thread.spawn(move || tell.send(ask_x11(pid)))?;
    told.recv_timeout(ANSWERS_WITHIN)
        .context("the X server does not answer")?
}

fn ask_x11(pid: u32) -> Result<bool> {
    let (conn, screen) = x11rb::connect(None)?;
    conn.res_query_version(1, 2)?.reply()?;
    let atom =
        |name: &str| -> Result<u32> { Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom) };
    let (list, icon) = (atom("_NET_CLIENT_LIST")?, atom("_NET_WM_ICON")?);
    let root = conn.setup().roots[screen].root;
    let windows = conn.get_property(false, root, list, AtomEnum::WINDOW, 0, 4096)?;
    let windows = windows.reply()?;
    let has_icon = |window: u32| -> Result<bool> {
        let of = res::ClientIdSpec {
            client: window,
            mask: res::ClientIdMask::LOCAL_CLIENT_PID,
        };
        let owner = conn.res_query_client_ids(&[of])?.reply()?;
        if !owner.ids.iter().any(|id| id.value.contains(&pid)) {
            return Ok(false);
        }
        let icon = conn.get_property(false, window, icon, AtomEnum::CARDINAL, 0, 1)?;
        if icon.reply()?.value_len > 0 {
            return Ok(true);
        }
        let hints = WmHints::get(&conn, window)?.reply()?;
        Ok(hints.is_some_and(|hints| hints.icon_pixmap.is_some()))
    };
    // One that has gone meanwhile has none.
    let mut windows = windows.value32().into_iter().flatten();
    Ok(windows.any(|window| has_icon(window).unwrap_or(false)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dbus::{pad, put_string};

    /// The id of a window, the name of its icon, and its pixels with how wide they are.
    type Told<'a> = (&'a str, &'a str, Option<(u32, &'a [u8])>);

    /// An answer with these windows, laid out as KWin does.
    fn answer(windows: &[Told]) -> Vec<u8> {
        let array = |out: &mut Vec<u8>, fill: &dyn Fn(&mut Vec<u8>)| {
            pad(out, 4);
            let length = out.len();
            out.extend([0; 4]);
            pad(out, 8);
            let start = out.len();
            fill(out);
            let filled = (out.len() - start) as u32;
            out[length..length + 4].copy_from_slice(&filled.to_le_bytes());
        };
        let mut out = Vec::new();
        array(&mut out, &|out| {
            for (id, name, pixels) in windows {
                pad(out, 8);
                put_string(out, &format!("0_{id}"));
                put_string(out, "A title");
                put_string(out, name);
                pad(out, 4);
                out.extend(100u32.to_le_bytes());
                pad(out, 8);
                out.extend(0.8f64.to_le_bytes());
                array(out, &|out| {
                    if let Some((width, pixels)) = pixels {
                        pad(out, 8);
                        put_string(out, "icon-data");
                        out.extend(b"\x0a(iiibiiay)\0");
                        pad(out, 8);
                        for number in [*width, *width, width * 4, 1, 8, 4, pixels.len() as u32] {
                            out.extend(number.to_le_bytes());
                        }
                        out.extend(*pixels);
                    }
                    pad(out, 8);
                    put_string(out, "subtext");
                    out.extend(b"\x01s\0");
                    put_string(out, "Activate running window on Desktop 1");
                });
            }
        });
        out
    }

    #[test]
    fn a_windows_icon_is_read_from_krunners_answer() {
        let red = [255, 0, 0, 255].repeat(4);
        let said = answer(&[
            ("{a}", "wayland", None),
            ("{b}", "", Some((2, &red))),
            ("{c}", "", None),
        ]);
        assert_eq!(icon_of(&said, "{a}").unwrap(), Icon::Named(WAYLAND));
        let pixels = Icon::Pixels {
            width: 2,
            rgba: &red,
        };
        assert_eq!(icon_of(&said, "{b}").unwrap(), pixels);
        assert_eq!(icon_of(&said, "{c}").unwrap(), Icon::None);
        assert!(icon_of(&said, "{d}").is_err());
        assert!(icon_of(&answer(&[]), "{a}").is_err());
        for length in 0..said.len() - 1 {
            assert!(icon_of(&said[..length], "{c}").is_err(), "{length}");
        }
    }

    /// As wide as Wine draws it for a screen of 96, 144 or 192 dots to the inch.
    fn wines(width: usize) -> Vec<u8> {
        let rows = [
            [90, 90, 90],
            [126, 151, 186],
            [251, 251, 251],
            [244, 244, 244],
            [237, 237, 237],
            [230, 230, 230],
            [225, 225, 225],
            [90, 90, 90],
        ];
        let pixel = |at: usize| {
            let (row, column) = (at / width * 8 / width, at % width * 8 / width);
            let [r, g, b] = rows[row];
            match (row, column) {
                (0 | 7, _) | (_, 0 | 7) => [90, 90, 90, 128],
                _ => [r, g, b, 255],
            }
        };
        (0..width * width).flat_map(pixel).collect()
    }

    #[test]
    fn wines_empty_window_is_known_and_a_games_icon_is_not_taken_for_it() {
        for width in [32, 48, 64] {
            assert!(is_wines(width, &wines(width)), "{width}");
        }
        assert!(!is_wines(32, &[255; 32 * 32 * 4]));
        assert!(!is_wines(32, &wines(48)));
        assert!(!is_wines(4, &[255; 4 * 4 * 4]));
        assert!(!is_wines(0, &[]));
        // Something is drawn on it.
        let mut other = wines(32);
        for row in 14..20 {
            other[(row * 32 + 14) * 4..(row * 32 + 20) * 4].fill(0);
        }
        assert!(!is_wines(32, &other));
    }
}

//! Which way of showing the panel this session offers.
//!
//! The choice is made from what the compositor announces, before GTK starts,
//! because GTK has to be told which display to use.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{bail, Context, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// A Wayland surface on the compositor's overlay layer.
    Layer,
    /// An X11 window the window manager does not manage.
    X11,
}

impl Backend {
    pub fn name(self) -> &'static str {
        match self {
            Backend::Layer => "layer-shell",
            Backend::X11 => "x11",
        }
    }
}

/// What the session offers.
#[derive(Clone, Copy, Debug, Default)]
pub struct Offer {
    pub layer_shell: bool,
    pub layer_library: bool,
    /// An X11 display where an unmanaged window gets the input. Under Sway it
    /// does not.
    pub x11: bool,
}

pub fn choose(offer: Offer) -> Result<Backend, &'static str> {
    match offer {
        Offer {
            layer_shell: true,
            layer_library: true,
            ..
        } => Ok(Backend::Layer),
        Offer { x11: true, .. } => Ok(Backend::X11),
        Offer {
            layer_shell: true, ..
        } => Err("the GTK4 layer-shell library is missing, and this desktop needs it"),
        _ => Err("the desktop offers neither layer-shell nor an X11 display"),
    }
}

/// Whether the running Wayland compositor announces layer-shell.
pub fn compositor_has_layer_shell() -> Result<bool> {
    compositor_has("zwlr_layer_shell_v1")
}

/// Whether it is KWin: Plasma's own shell protocol is only there.
pub fn compositor_is_kwin() -> bool {
    compositor_has("org_kde_plasma_shell").unwrap_or(false)
}

fn compositor_has(wanted: &str) -> Result<bool> {
    Ok(globals(compositor()?)?.iter().any(|name| name == wanted))
}

/// A connection of its own to the running Wayland compositor.
pub fn compositor() -> Result<UnixStream> {
    let display = std::env::var_os("WAYLAND_DISPLAY").context("WAYLAND_DISPLAY is not set")?;
    let mut path = PathBuf::from(display);
    if path.is_relative() {
        path = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").context("no runtime directory")?)
            .join(path);
    }
    let stream = UnixStream::connect(&path).with_context(|| path.display().to_string())?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    Ok(stream)
}

/// Asks a compositor for its registry and returns the interface names.
///
/// This is one `wl_display.get_registry` and one `wl_display.sync`, read until
/// the sync's callback. It is written out here because GTK opens its own
/// connection only once the backend is already chosen.
fn globals(mut stream: impl Read + Write) -> Result<Vec<String>> {
    const DISPLAY: u32 = 1;
    const REGISTRY: u32 = 2;
    const CALLBACK: u32 = 3;
    let mut request = Vec::new();
    for (opcode, id) in [(1u32, REGISTRY), (0, CALLBACK)] {
        for word in [DISPLAY, 12 << 16 | opcode, id] {
            request.extend(word.to_ne_bytes());
        }
    }
    stream.write_all(&request)?;
    let mut names = Vec::new();
    loop {
        let mut head = [0; 8];
        stream.read_exact(&mut head)?;
        let object = u32::from_ne_bytes(head[..4].try_into()?);
        let word = u32::from_ne_bytes(head[4..].try_into()?);
        let (size, opcode) = ((word >> 16) as usize, word & 0xffff);
        if size < 8 {
            bail!("malformed Wayland message");
        }
        let mut body = vec![0; size - 8];
        stream.read_exact(&mut body)?;
        match (object, opcode) {
            // registry.global(name, interface, version)
            (REGISTRY, 0) => {
                let length = body
                    .get(4..8)
                    .context("short registry event")?
                    .try_into()
                    .map(u32::from_ne_bytes)? as usize;
                let text = body
                    .get(8..8 + length.saturating_sub(1))
                    .context("short registry event")?;
                names.push(String::from_utf8_lossy(text).into_owned());
            }
            (CALLBACK, 0) => return Ok(names),
            (DISPLAY, 0) => bail!("the compositor refused the registry"),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(layer_shell: bool, layer_library: bool, x11: bool) -> Offer {
        Offer {
            layer_shell,
            layer_library,
            x11,
        }
    }

    #[test]
    fn layer_shell_wins_where_it_is_usable() {
        assert_eq!(choose(offer(true, true, true)), Ok(Backend::Layer));
        assert_eq!(choose(offer(true, true, false)), Ok(Backend::Layer));
    }

    #[test]
    fn x11_covers_what_layer_shell_cannot() {
        // GNOME, a missing library, and an X11 session.
        assert_eq!(choose(offer(false, true, true)), Ok(Backend::X11));
        assert_eq!(choose(offer(true, false, true)), Ok(Backend::X11));
        assert_eq!(choose(offer(false, false, true)), Ok(Backend::X11));
    }

    #[test]
    fn says_what_is_missing() {
        assert!(choose(offer(true, false, false))
            .unwrap_err()
            .contains("library"));
        assert!(choose(offer(false, true, false))
            .unwrap_err()
            .contains("neither"));
    }

    fn event(object: u32, opcode: u32, body: &[u8]) -> Vec<u8> {
        let mut out = object.to_ne_bytes().to_vec();
        out.extend((((body.len() as u32 + 8) << 16) | opcode).to_ne_bytes());
        out.extend(body);
        out
    }

    fn global(name: &str) -> Vec<u8> {
        let mut body = 7u32.to_ne_bytes().to_vec();
        body.extend((name.len() as u32 + 1).to_ne_bytes());
        body.extend(name.as_bytes());
        body.push(0);
        while !body.len().is_multiple_of(4) {
            body.push(0);
        }
        body.extend(1u32.to_ne_bytes());
        event(2, 0, &body)
    }

    /// A compositor that has already answered.
    struct Answered(std::io::Cursor<Vec<u8>>, Vec<u8>);
    impl Read for Answered {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            self.0.read(out)
        }
    }
    impl Write for Answered {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.1.write(data)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn ask(reply: Vec<u8>) -> Result<Vec<String>> {
        let mut stream = Answered(std::io::Cursor::new(reply), Vec::new());
        let names = globals(&mut stream);
        let words: Vec<_> = stream
            .1
            .chunks(4)
            .map(|word| u32::from_ne_bytes(word.try_into().unwrap()))
            .collect();
        assert_eq!(words, [1, 12 << 16 | 1, 2, 1, 12 << 16, 3]);
        names
    }

    #[test]
    fn reads_the_registry_up_to_the_callback() {
        let mut reply = global("wl_compositor");
        reply.extend(global("zwlr_layer_shell_v1"));
        reply.extend(event(3, 0, &[0; 4]));
        reply.extend(global("after_the_callback"));
        assert_eq!(
            ask(reply).unwrap(),
            ["wl_compositor", "zwlr_layer_shell_v1"]
        );
    }

    #[test]
    fn a_broken_reply_is_an_error() {
        assert!(ask(event(1, 0, &[0; 12])).is_err());
        assert!(ask(vec![2, 0, 0, 0, 0, 0, 0, 0]).is_err());
        assert!(ask(event(2, 0, &[0; 4])).is_err());
    }
}

//! Keep the screen on and the machine awake while a game runs.
//!
//! Playing with a controller is not activity to a Wayland desktop: KDE and
//! GNOME see no keyboard or mouse, dim the screen, lock it, turn the monitor
//! off and in the end suspend, in the middle of a game. Many games ask for
//! the screen to stay on themselves; many do not.
//!
//! Two requests, held for as long as the returned [`KeepAwake`] lives:
//!
//! - `org.freedesktop.ScreenSaver.Inhibit` on the session bus: no dimming,
//!   no screen lock, no monitor power-off. The desktop drops it the moment
//!   the connection that asked closes, so it ends with this process, however
//!   it ends. One method call is all there is of it, so it is spoken here
//!   directly rather than through a D-Bus library.
//! - A logind block on sleep and idle (`systemd-inhibit`), so the machine
//!   does not suspend. Its child also watches this process, and lets go
//!   when it is gone, if it was never told to.
//!
//! Neither is required: a desktop without either, or a sandbox without the
//! buses, gets no inhibition and an unchanged launch.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const APP: &str = "Ferestre";

/// Held while a game runs; dropping it lets the desktop sleep again.
pub struct KeepAwake {
    screen: Option<UnixStream>,
    sleep: Option<Child>,
}

impl KeepAwake {
    /// Whether the screen request was granted.
    pub fn screen_held(&self) -> bool {
        self.screen.is_some()
    }

    /// Whether the sleep block is in place.
    pub fn sleep_held(&self) -> bool {
        self.sleep.is_some()
    }
}

impl KeepAwake {
    /// Ask for the screen again when the desktop has not granted it, as at
    /// login, before it answers.
    pub fn retry_screen(&mut self, why: &str) {
        if self.screen.is_none() && std::env::var_os("FERESTRE_NO_KEEP_AWAKE").is_none() {
            self.screen = inhibit_screensaver(why).ok();
        }
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        // Closing the connection is the release.
        self.screen.take();
        if let Some(mut child) = self.sleep.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Keep the screen on and the machine awake, saying `why` to the desktop.
pub fn hold(why: &str) -> KeepAwake {
    if std::env::var_os("FERESTRE_NO_KEEP_AWAKE").is_some() {
        return KeepAwake {
            screen: None,
            sleep: None,
        };
    }
    KeepAwake {
        screen: inhibit_screensaver(why).ok(),
        sleep: block_sleep(why),
    }
}

fn block_sleep(why: &str) -> Option<Child> {
    // The watcher's own loop: it ends when this process does, taking the
    // inhibitor with it, if `Drop` never ran.
    let watch = "while kill -0 \"$0\" 2>/dev/null; do sleep 5; done";
    Command::new("systemd-inhibit")
        .args([
            "--what=sleep:idle",
            &format!("--who={APP}"),
            &format!("--why={why}"),
            "--mode=block",
            "sh",
            "-c",
            watch,
            &std::process::id().to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

fn inhibit_screensaver(why: &str) -> std::io::Result<UnixStream> {
    let path = session_bus_path()
        .ok_or_else(|| std::io::Error::other("no session bus address this can use"))?;
    let mut bus = UnixStream::connect(path)?;
    bus.set_read_timeout(Some(Duration::from_secs(5)))?;
    bus.set_write_timeout(Some(Duration::from_secs(5)))?;
    authenticate(&mut bus)?;
    let mut serial = 1;
    call(
        &mut bus,
        serial,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "Hello",
        &[],
    )?;
    serial += 1;
    call(
        &mut bus,
        serial,
        "org.freedesktop.ScreenSaver",
        "/org/freedesktop/ScreenSaver",
        "org.freedesktop.ScreenSaver",
        "Inhibit",
        &[APP, why],
    )?;
    // The reply to Inhibit, or an error if nothing owns the name.
    wait_for_reply(&mut bus, serial)?;
    // Later traffic (signals, if any) is never read; it may not fill the
    // socket and block the bus, and the bus drops a reader that falls behind
    // anyway, which also ends the inhibition. Nothing is subscribed, so none
    // is sent.
    bus.set_read_timeout(None)?;
    Ok(bus)
}

/// The session bus socket's path, from `DBUS_SESSION_BUS_ADDRESS` or the
/// usual place under `XDG_RUNTIME_DIR`. Only `unix:path=` addresses.
fn session_bus_path() -> Option<std::path::PathBuf> {
    if let Ok(address) = std::env::var("DBUS_SESSION_BUS_ADDRESS") {
        for part in address.split(';') {
            let Some(rest) = part.strip_prefix("unix:") else {
                continue;
            };
            for kv in rest.split(',') {
                if let Some(path) = kv.strip_prefix("path=") {
                    return Some(unescape(path).into());
                }
            }
        }
        return None;
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    let path = std::path::Path::new(&runtime).join("bus");
    path.exists().then_some(path)
}

/// D-Bus address values escape bytes as `%xx`.
fn unescape(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&value[i + 1..i + 3], 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// SASL EXTERNAL: the bus knows who we are from the socket.
fn authenticate(bus: &mut UnixStream) -> std::io::Result<()> {
    // Safety: getuid cannot fail.
    let uid = unsafe { libc::getuid() }.to_string();
    let hex: String = uid.bytes().map(|b| format!("{b:02x}")).collect();
    bus.write_all(format!("\0AUTH EXTERNAL {hex}\r\n").as_bytes())?;
    let line = read_line(bus)?;
    if !line.starts_with("OK ") {
        return Err(std::io::Error::other(format!("bus refused: {line}")));
    }
    bus.write_all(b"BEGIN\r\n")
}

fn read_line(bus: &mut UnixStream) -> std::io::Result<String> {
    let mut line = Vec::new();
    let mut byte = [0u8];
    while line.len() < 512 {
        bus.read_exact(&mut byte)?;
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&line).trim_end().to_string())
}

/// A method call, little-endian, with string arguments only.
fn call(
    bus: &mut UnixStream,
    serial: u32,
    destination: &str,
    path: &str,
    interface: &str,
    member: &str,
    args: &[&str],
) -> std::io::Result<()> {
    bus.write_all(&message(serial, destination, path, interface, member, args))
}

fn message(
    serial: u32,
    destination: &str,
    path: &str,
    interface: &str,
    member: &str,
    args: &[&str],
) -> Vec<u8> {
    let mut body = Vec::new();
    for arg in args {
        put_string(&mut body, arg);
    }
    let signature: String = "s".repeat(args.len());

    // Header fields: an array of (code, variant).
    let mut fields = Vec::new();
    let field = |out: &mut Vec<u8>, code: u8, type_code: u8, value: &str| {
        pad(out, 8);
        out.push(code);
        out.extend_from_slice(&[1, type_code, 0]);
        if type_code == b'g' {
            out.push(value.len() as u8);
            out.extend_from_slice(value.as_bytes());
            out.push(0);
        } else {
            put_string(out, value);
        }
    };
    // The fields are laid out as if the array began at offset 16 of the
    // message, so padding is worked out on a buffer that starts there.
    let mut at16 = vec![0u8; 16];
    field(&mut at16, 1, b'o', path);
    field(&mut at16, 2, b's', interface);
    field(&mut at16, 3, b's', member);
    field(&mut at16, 6, b's', destination);
    if !signature.is_empty() {
        field(&mut at16, 8, b'g', &signature);
    }
    fields.extend_from_slice(&at16[16..]);

    // Little-endian, METHOD_CALL, no flags, protocol version 1.
    let mut out = vec![b'l', 1, 0, 1];
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&serial.to_le_bytes());
    out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    out.extend_from_slice(&fields);
    pad(&mut out, 8);
    out.extend_from_slice(&body);
    out
}

fn put_string(out: &mut Vec<u8>, value: &str) {
    pad(out, 4);
    out.extend_from_slice(&(value.len() as u32).to_le_bytes());
    out.extend_from_slice(value.as_bytes());
    out.push(0);
}

fn pad(out: &mut Vec<u8>, to: usize) {
    while !out.len().is_multiple_of(to) {
        out.push(0);
    }
}

/// Read messages until the reply (or error) to `serial` arrives.
fn wait_for_reply(bus: &mut UnixStream, serial: u32) -> std::io::Result<()> {
    for _ in 0..32 {
        let mut fixed = [0u8; 16];
        bus.read_exact(&mut fixed)?;
        if fixed[0] != b'l' {
            return Err(std::io::Error::other("big-endian bus reply"));
        }
        let kind = fixed[1];
        let body_len = u32::from_le_bytes(fixed[4..8].try_into().unwrap()) as usize;
        let fields_len = u32::from_le_bytes(fixed[12..16].try_into().unwrap()) as usize;
        let header_len = (16 + fields_len).div_ceil(8) * 8;
        if header_len + body_len > 1 << 20 {
            return Err(std::io::Error::other("oversized bus message"));
        }
        let mut rest = vec![0u8; header_len - 16 + body_len];
        bus.read_exact(&mut rest)?;
        if (kind == 2 || kind == 3) && reply_serial(&rest[..fields_len]) == Some(serial) {
            return if kind == 2 {
                Ok(())
            } else {
                Err(std::io::Error::other(
                    "the desktop refused to keep the screen on",
                ))
            };
        }
    }
    Err(std::io::Error::other("no reply from the desktop"))
}

/// The REPLY_SERIAL header field (code 5, a u32) of a message's fields.
fn reply_serial(fields: &[u8]) -> Option<u32> {
    // Offsets in `fields` are relative to 16 in the message: 16 is a multiple
    // of 8, so alignment works the same.
    let mut i = 0;
    while i + 4 <= fields.len() {
        i = i.div_ceil(8) * 8;
        if i + 4 > fields.len() {
            break;
        }
        let code = fields[i];
        let sig_len = fields[i + 1] as usize;
        let sig = fields.get(i + 2..i + 2 + sig_len)?;
        let mut j = i + 2 + sig_len + 1;
        match sig {
            b"u" => {
                j = j.div_ceil(4) * 4;
                let value = u32::from_le_bytes(fields.get(j..j + 4)?.try_into().ok()?);
                if code == 5 {
                    return Some(value);
                }
                j += 4;
            }
            b"s" | b"o" => {
                j = j.div_ceil(4) * 4;
                let len = u32::from_le_bytes(fields.get(j..j + 4)?.try_into().ok()?) as usize;
                j += 4 + len + 1;
            }
            b"g" => {
                let len = *fields.get(j)? as usize;
                j += 1 + len + 1;
            }
            _ => return None,
        }
        i = j;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_method_call_is_laid_out_as_the_spec_says() {
        let m = message(
            2,
            "org.freedesktop.ScreenSaver",
            "/org/freedesktop/ScreenSaver",
            "org.freedesktop.ScreenSaver",
            "Inhibit",
            &["Ferestre", "Playing X"],
        );
        assert_eq!(&m[..4], &[b'l', 1, 0, 1]);
        let body_len = u32::from_le_bytes(m[4..8].try_into().unwrap()) as usize;
        let fields_len = u32::from_le_bytes(m[12..16].try_into().unwrap()) as usize;
        let header = (16 + fields_len).div_ceil(8) * 8;
        assert_eq!(m.len(), header + body_len, "body starts 8-aligned");
        // Body: two strings, each u32 length, bytes, NUL, 4-aligned.
        let body = &m[header..];
        assert_eq!(&body[..4], &8u32.to_le_bytes());
        assert_eq!(&body[4..13], b"Ferestre\0");
        assert_eq!(&body[16..20], &9u32.to_le_bytes());
        assert_eq!(&body[20..30], b"Playing X\0");
        // The signature field.
        let fields = &m[16..16 + fields_len];
        let text = String::from_utf8_lossy(fields);
        assert!(text.contains("\u{8}\u{1}g\0\u{2}ss\0"), "{text:?}");
        assert!(text.contains("Inhibit"));
    }

    #[test]
    fn the_reply_serial_is_found_among_other_fields() {
        // A METHOD_RETURN's fields as a bus sends them: REPLY_SERIAL,
        // DESTINATION, SIGNATURE, SENDER.
        let mut f = vec![0u8; 16];
        f.extend_from_slice(&[5, 1, b'u', 0]);
        f.extend_from_slice(&7u32.to_le_bytes());
        pad(&mut f, 8);
        f.extend_from_slice(&[6, 1, b's', 0]);
        put_string(&mut f, ":1.42");
        pad(&mut f, 8);
        f.extend_from_slice(&[8, 1, b'g', 0, 1, b'u', 0]);
        assert_eq!(reply_serial(&f[16..]), Some(7));

        let mut g = vec![0u8; 16];
        g.extend_from_slice(&[6, 1, b's', 0]);
        put_string(&mut g, ":1.42");
        pad(&mut g, 8);
        g.extend_from_slice(&[5, 1, b'u', 0]);
        g.extend_from_slice(&9u32.to_le_bytes());
        assert_eq!(reply_serial(&g[16..]), Some(9));
    }

    #[test]
    fn bus_addresses_are_read_as_dbus_writes_them() {
        assert_eq!(unescape("/run/user/1000/bus"), "/run/user/1000/bus");
        assert_eq!(unescape("/tmp/a%20b"), "/tmp/a b");
    }
}

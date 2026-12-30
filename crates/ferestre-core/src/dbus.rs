//! As much of D-Bus as Ferestre's core needs: calls with string arguments on
//! the session bus, and calls like that to us. Spoken here directly rather
//! than through a D-Bus library.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

/// How long one answer may take.
const ANSWER: Duration = Duration::from_secs(5);
const MESSAGE_SIZE: usize = 1 << 20;

/// A connection to the session bus. What was asked over it ends with it.
pub(crate) struct Bus {
    stream: UnixStream,
    serial: u32,
    name: String,
    /// Calls to us that came while an answer was waited for.
    calls: Vec<(String, String)>,
    /// The same of signals.
    signals: Vec<Message>,
}

struct Message {
    kind: u8,
    header: Header,
    body: Vec<u8>,
}

impl Bus {
    pub(crate) fn session() -> std::io::Result<Bus> {
        let path = session_bus_path()
            .ok_or_else(|| std::io::Error::other("no session bus address this can use"))?;
        let mut stream = UnixStream::connect(path)?;
        stream.set_read_timeout(Some(ANSWER))?;
        stream.set_write_timeout(Some(ANSWER))?;
        authenticate(&mut stream)?;
        let mut bus = Bus {
            stream,
            serial: 0,
            name: String::new(),
            calls: Vec::new(),
            signals: Vec::new(),
        };
        let hello = bus.call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "Hello",
            &[],
        )?;
        bus.name = first_string(&hello).unwrap_or_default();
        Ok(bus)
    }

    /// The name others reach this connection by.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Call a method and wait for its answer: the body, undecoded.
    pub(crate) fn call(
        &mut self,
        destination: &str,
        path: &str,
        interface: &str,
        member: &str,
        args: &[&str],
    ) -> std::io::Result<Vec<u8>> {
        let mut body = Vec::new();
        for arg in args {
            put_string(&mut body, arg);
        }
        let signature = "s".repeat(args.len());
        self.send(destination, path, interface, member, (&signature, &body))
    }

    /// [`Bus::call`] with arguments that are laid out already, after their signature.
    pub(crate) fn send(
        &mut self,
        destination: &str,
        path: &str,
        interface: &str,
        member: &str,
        (signature, body): (&str, &[u8]),
    ) -> std::io::Result<Vec<u8>> {
        self.serial += 1;
        self.stream.write_all(&message_of(
            self.serial,
            destination,
            path,
            interface,
            member,
            (signature, body),
        ))?;
        let deadline = Instant::now() + ANSWER;
        loop {
            let answer = self.next(deadline)?;
            match answer.kind {
                1 => self.keep(answer),
                4 => self.signals.push(answer),
                2 | 3 if answer.header.reply_to == Some(self.serial) => {
                    if answer.kind == 2 {
                        return Ok(answer.body);
                    }
                    let why = first_string(&answer.body).unwrap_or_default();
                    return Err(std::io::Error::other(format!("{member}: {why}")));
                }
                _ => {}
            }
        }
    }

    /// Wait for somebody to call `member` on this connection: its first
    /// argument, a string. The caller gets no answer.
    pub(crate) fn wait_for_call(
        &mut self,
        member: &str,
        limit: Duration,
    ) -> std::io::Result<String> {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(at) = self.calls.iter().position(|(name, _)| name == member) {
                return Ok(self.calls.remove(at).1);
            }
            let message = self.next(deadline)?;
            if message.kind == 1 {
                self.keep(message);
            }
        }
    }

    /// The next signal that was asked for with `AddMatch`: its name and body.
    pub(crate) fn wait_for_signal(
        &mut self,
        limit: Duration,
    ) -> std::io::Result<(String, Vec<u8>)> {
        let deadline = Instant::now() + limit;
        loop {
            if !self.signals.is_empty() {
                let signal = self.signals.remove(0);
                return Ok((signal.header.member.unwrap_or_default(), signal.body));
            }
            let message = self.next(deadline)?;
            match message.kind {
                1 => self.keep(message),
                4 => self.signals.push(message),
                _ => {}
            }
        }
    }

    /// The connection alone, for a request that lasts as long as it.
    pub(crate) fn into_stream(self) -> std::io::Result<UnixStream> {
        self.stream.set_read_timeout(None)?;
        Ok(self.stream)
    }

    fn keep(&mut self, call: Message) {
        if let (Some(member), Some(text)) = (call.header.member, first_string(&call.body)) {
            self.calls.push((member, text));
        }
    }

    fn next(&mut self, deadline: Instant) -> std::io::Result<Message> {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        let mut fixed = [0u8; 16];
        self.stream.read_exact(&mut fixed)?;
        if fixed[0] != b'l' {
            return Err(std::io::Error::other("big-endian bus message"));
        }
        let body_len = u32::from_le_bytes(fixed[4..8].try_into().unwrap()) as usize;
        let fields_len = u32::from_le_bytes(fixed[12..16].try_into().unwrap()) as usize;
        if fields_len > MESSAGE_SIZE || body_len > MESSAGE_SIZE {
            return Err(std::io::Error::other("oversized bus message"));
        }
        let header_len = (16 + fields_len).div_ceil(8) * 8;
        let mut rest = vec![0u8; header_len - 16 + body_len];
        self.stream.read_exact(&mut rest)?;
        Ok(Message {
            kind: fixed[1],
            header: header(&rest[..fields_len]),
            body: rest.split_off(header_len - 16),
        })
    }
}

/// The string a body starts with, if it does.
pub(crate) fn first_string(body: &[u8]) -> Option<String> {
    let len = u32::from_le_bytes(body.get(..4)?.try_into().ok()?) as usize;
    let text = body.get(4..4usize.checked_add(len)?)?;
    Some(std::str::from_utf8(text).ok()?.to_string())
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
        if let Some(&[b'%', high, low]) = bytes.get(i..i + 3) {
            let digit = |b: u8| char::from(b).to_digit(16);
            if let (Some(high), Some(low)) = (digit(high), digit(low)) {
                out.push((high * 16 + low) as u8);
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

/// A method call, little-endian.
fn message_of(
    serial: u32,
    destination: &str,
    path: &str,
    interface: &str,
    member: &str,
    (signature, body): (&str, &[u8]),
) -> Vec<u8> {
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
        field(&mut at16, 8, b'g', signature);
    }
    fields.extend_from_slice(&at16[16..]);

    // Little-endian, METHOD_CALL, no flags, protocol version 1.
    let mut out = vec![b'l', 1, 0, 1];
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&serial.to_le_bytes());
    out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    out.extend_from_slice(&fields);
    pad(&mut out, 8);
    out.extend_from_slice(body);
    out
}

pub(crate) fn put_string(out: &mut Vec<u8>, value: &str) {
    pad(out, 4);
    out.extend_from_slice(&(value.len() as u32).to_le_bytes());
    out.extend_from_slice(value.as_bytes());
    out.push(0);
}

pub(crate) fn pad(out: &mut Vec<u8>, to: usize) {
    while !out.len().is_multiple_of(to) {
        out.push(0);
    }
}

/// What a message's header says of it, as far as it matters here.
#[derive(Default)]
struct Header {
    reply_to: Option<u32>,
    member: Option<String>,
}

/// The header fields of a message. Later ones than one of an unexpected type
/// are not read.
fn header(fields: &[u8]) -> Header {
    let mut header = Header::default();
    let _ = read_header(fields, &mut header);
    header
}

fn read_header(fields: &[u8], header: &mut Header) -> Option<()> {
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
                    header.reply_to = Some(value);
                }
                j += 4;
            }
            b"s" | b"o" => {
                j = j.div_ceil(4) * 4;
                let len = u32::from_le_bytes(fields.get(j..j + 4)?.try_into().ok()?) as usize;
                if code == 3 {
                    let name = fields.get(j + 4..j + 4 + len)?;
                    header.member = Some(String::from_utf8_lossy(name).into_owned());
                }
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
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With string arguments only.
    fn message(
        serial: u32,
        to: &str,
        path: &str,
        interface: &str,
        member: &str,
        args: &[&str],
    ) -> Vec<u8> {
        let mut body = Vec::new();
        args.iter().for_each(|arg| put_string(&mut body, arg));
        let signature = "s".repeat(args.len());
        message_of(serial, to, path, interface, member, (&signature, &body))
    }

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
        assert_eq!(header(&f[16..]).reply_to, Some(7));

        let mut g = vec![0u8; 16];
        g.extend_from_slice(&[6, 1, b's', 0]);
        put_string(&mut g, ":1.42");
        pad(&mut g, 8);
        g.extend_from_slice(&[5, 1, b'u', 0]);
        g.extend_from_slice(&9u32.to_le_bytes());
        assert_eq!(header(&g[16..]).reply_to, Some(9));
    }

    #[test]
    fn a_call_to_us_is_known_by_its_member_and_first_argument() {
        let call = message(3, ":1.2", "/", "io.example", "Hidden", &["yes"]);
        let fields_len = u32::from_le_bytes(call[12..16].try_into().unwrap()) as usize;
        let header = header(&call[16..16 + fields_len]);
        assert_eq!(header.member.as_deref(), Some("Hidden"));
        assert_eq!(header.reply_to, None);
        let body = &call[(16 + fields_len).div_ceil(8) * 8..];
        assert_eq!(first_string(body).as_deref(), Some("yes"));
        assert_eq!(first_string(b"\xff\xff\xff\xffno"), None);
    }

    #[test]
    fn bus_addresses_are_read_as_dbus_writes_them() {
        assert_eq!(unescape("/run/user/1000/bus"), "/run/user/1000/bus");
        assert_eq!(unescape("/tmp/a%20b"), "/tmp/a b");
        assert_eq!(unescape("/tmp/a%e2%82%AC"), "/tmp/a€");
        // Not an escape: kept as it is, also where a letter has more bytes.
        for as_is in ["/tmp/a%€b", "/tmp/a%2€", "/tmp/a%+5", "/tmp/a%2", "%"] {
            assert_eq!(unescape(as_is), as_is);
        }
    }
}

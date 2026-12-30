//! The desktop's own notifications, for what no window of Ferestre's can say.

use crate::dbus::{self, Bus};
use std::io::ErrorKind;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// A text as a GVariant string literal, for `gdbus call`.
fn gvariant_string(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// Show a desktop notification, if there is a session bus with a notification
/// service on it. Best effort: nothing is said when there is none, and it
/// waits at most a few seconds.
pub fn desktop(summary: &str, body: &str) {
    let _ = Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--timeout",
            "5",
            "--dest",
            "org.freedesktop.Notifications",
            "--object-path",
            "/org/freedesktop/Notifications",
            "--method",
            "org.freedesktop.Notifications.Notify",
            // Or the -1 at the end is an option that it does not know.
            "--",
            "Ferestre",
            "0",
            "dialog-information",
        ])
        .arg(gvariant_string(summary))
        .arg(gvariant_string(body))
        .args(["[]", "{}", "-1"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

const SERVICE: &str = "org.freedesktop.Notifications";
const OBJECT: &str = "/org/freedesktop/Notifications";
/// How often [`ask`] looks whether it is over.
const LOOKS: Duration = Duration::from_millis(200);

/// Ask something with a notification that stays until it is answered: the first of each
/// of `choices` is what is returned if its button, the second, is pressed. `None` if it
/// was closed without one, or `over` is set. Where a notification has no buttons it only
/// says what is asked.
pub fn ask<'a>(
    summary: &str,
    body: &str,
    choices: &[(&'a str, &str)],
    over: &AtomicBool,
) -> Option<&'a str> {
    match ask_the_desktop(summary, body, choices, over) {
        Ok(answer) => answer,
        Err(error) => {
            eprintln!("-- the desktop did not ask: {error}");
            desktop(summary, body);
            None
        }
    }
}

fn ask_the_desktop<'a>(
    summary: &str,
    body: &str,
    choices: &[(&'a str, &str)],
    over: &AtomicBool,
) -> std::io::Result<Option<&'a str>> {
    let mut bus = Bus::session()?;
    let dbus = "org.freedesktop.DBus";
    let rule = format!("type='signal',interface='{SERVICE}'");
    bus.call(dbus, "/org/freedesktop/DBus", dbus, "AddMatch", &[&rule])?;
    let question = question(summary, body, choices);
    let answer = bus.send(
        SERVICE,
        OBJECT,
        SERVICE,
        "Notify",
        ("susssasa{sv}i", &question),
    )?;
    let id = answer.get(..4).map(<[u8]>::to_vec);
    let id = id.ok_or(std::io::ErrorKind::InvalidData)?;
    while !over.load(Ordering::Relaxed) {
        let (signal, body) = match bus.wait_for_signal(LOOKS) {
            Ok(signal) => signal,
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => continue,
            Err(error) => return Err(error),
        };
        if body.get(..4) != Some(&id) {
            continue;
        }
        match signal.as_str() {
            "ActionInvoked" => {
                let pressed = dbus::first_string(&body[4..]).unwrap_or_default();
                let choice = choices.iter().find(|(key, _)| *key == pressed);
                return Ok(choice.map(|(key, _)| *key));
            }
            "NotificationClosed" => return Ok(None),
            _ => {}
        }
    }
    let _ = bus.send(SERVICE, OBJECT, SERVICE, "CloseNotification", ("u", &id));
    Ok(None)
}

/// The arguments of `Notify`, for a notification that stays.
fn question(summary: &str, body: &str, choices: &[(&str, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    dbus::put_string(&mut out, "Ferestre");
    dbus::pad(&mut out, 4);
    // It replaces no other.
    out.extend_from_slice(&0u32.to_le_bytes());
    for text in ["dialog-question", summary, body] {
        dbus::put_string(&mut out, text);
    }
    dbus::pad(&mut out, 4);
    let mut buttons = vec![0; 4];
    for (key, label) in choices {
        dbus::put_string(&mut buttons, key);
        dbus::put_string(&mut buttons, label);
    }
    let size = buttons.len() as u32 - 4;
    buttons[..4].copy_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&buttons);
    // {"urgency": <byte 2>}, which is shown over a full-screen window as well. An array
    // of pairs begins at a multiple of 8.
    dbus::pad(&mut out, 4);
    let mut hints = Vec::new();
    dbus::put_string(&mut hints, "urgency");
    hints.extend_from_slice(b"\x01y\0\x02");
    out.extend_from_slice(&(hints.len() as u32).to_le_bytes());
    dbus::pad(&mut out, 8);
    out.extend_from_slice(&hints);
    dbus::pad(&mut out, 4);
    // Until it is answered.
    out.extend_from_slice(&0i32.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_text_is_quoted_for_gdbus() {
        assert_eq!(
            gvariant_string(r"Assassin's Creed \ C:\Game"),
            r"'Assassin\'s Creed \\ C:\\Game'"
        );
    }
}

//! The desktop's own notifications, for what no window of Ferestre's can say.

use std::process::{Command, Stdio};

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

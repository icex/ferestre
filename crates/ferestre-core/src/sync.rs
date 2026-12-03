//! Which Wine synchronisation a launch ends up with, and keeping titles off
//! fsync.
//!
//! The runtime's wineserver uses ntsync when `/dev/ntsync` opens and
//! `PROTON_NO_NTSYNC` is not set to a non-zero number
//! (`wine/server/inproc_sync.c`). Otherwise Proton turns on fsync, unless
//! `PROTON_NO_FSYNC` is set. The runtime's fsync path breaks .NET titles: the
//! CoreCLR in Stardew Valley quits with status 0 and no window soon after its
//! first special user APC (`QueueUserAPC2`). esync and server-side
//! synchronisation both run it (issue #58). Kernels without ntsync, or
//! systems where only root can open the device, are common (Linux Mint 22 on
//! 6.14, for example), so on those machines a launch turns fsync off and
//! Proton uses esync.

use std::path::Path;

/// The device Wine opens for ntsync.
pub const NTSYNC_DEVICE: &str = "/dev/ntsync";
/// Read by the runtime's wineserver, with C's `atoi`.
pub const NO_NTSYNC: &str = "PROTON_NO_NTSYNC";
/// Read by Proton: any value but empty or `0` turns fsync off.
pub const NO_FSYNC: &str = "PROTON_NO_FSYNC";

/// Whether the wineserver will be able to open the ntsync device: it opens it
/// read-only, as this user.
pub fn ntsync_device_opens(device: &Path) -> bool {
    std::fs::File::open(device).is_ok()
}

/// C's `atoi(value) != 0`: leading blanks, an optional sign, then digits.
fn atoi_nonzero(value: &str) -> bool {
    let rest = value.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    let rest = rest.strip_prefix(['+', '-']).unwrap_or(rest);
    rest.bytes()
        .take_while(u8::is_ascii_digit)
        .any(|digit| digit != b'0')
}

/// The line to show when this launch should set `PROTON_NO_FSYNC=1`, or
/// `None` to leave synchronisation as it is.
///
/// `current` gives a variable's value as the title will see it. A
/// `PROTON_NO_FSYNC` the recipe, the launch options or the person's own
/// environment gives, `0` included, is a choice and is kept.
pub fn avoid_fsync(current: &dyn Fn(&str) -> Option<String>, device_opens: bool) -> Option<String> {
    if current(NO_FSYNC).is_some() {
        return None;
    }
    let reason = if current(NO_NTSYNC).is_some_and(|v| atoi_nonzero(&v)) {
        format!("{NO_NTSYNC} is set")
    } else if !device_opens {
        format!("{NTSYNC_DEVICE} cannot be opened")
    } else {
        return None;
    };
    Some(format!(
        ":: ntsync is not available ({reason}): fsync is off for this launch, since it \
         stops .NET games such as Stardew Valley, and Proton uses esync \
         ({NO_FSYNC}=0 keeps fsync)"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn ntsync_in_use_leaves_fsync_alone() {
        assert_eq!(avoid_fsync(&env(&[]), true), None);
        assert_eq!(avoid_fsync(&env(&[(NO_NTSYNC, "0")]), true), None);
        // Wine reads it with atoi: words are 0.
        assert_eq!(avoid_fsync(&env(&[(NO_NTSYNC, "yes")]), true), None);
    }

    #[test]
    fn no_device_turns_fsync_off() {
        let note = avoid_fsync(&env(&[]), false).expect("fsync off");
        assert!(note.contains("/dev/ntsync cannot be opened"), "{note}");
        assert!(note.contains("esync"), "{note}");
    }

    #[test]
    fn ntsync_switched_off_turns_fsync_off() {
        for value in ["1", " 1", "+2", "01"] {
            let note = avoid_fsync(&env(&[(NO_NTSYNC, value)]), true)
                .unwrap_or_else(|| panic!("{value:?} turns ntsync off"));
            assert!(note.contains("PROTON_NO_NTSYNC is set"), "{note}");
        }
    }

    #[test]
    fn a_chosen_fsync_setting_is_kept() {
        assert_eq!(avoid_fsync(&env(&[(NO_FSYNC, "0")]), false), None);
        assert_eq!(avoid_fsync(&env(&[(NO_FSYNC, "1")]), false), None);
        assert_eq!(avoid_fsync(&env(&[(NO_FSYNC, "")]), false), None);
    }

    #[test]
    fn atoi_matches_c() {
        assert!(!atoi_nonzero(""));
        assert!(!atoi_nonzero("0"));
        assert!(!atoi_nonzero("00"));
        assert!(!atoi_nonzero("-0"));
        assert!(!atoi_nonzero("x1"));
        assert!(atoi_nonzero("1x"));
        assert!(atoi_nonzero("-1"));
        assert!(atoi_nonzero("\t3"));
    }

    #[test]
    fn device_probe() {
        let dir = tempfile::tempdir().unwrap();
        let device = dir.path().join("ntsync");
        assert!(!ntsync_device_opens(&device));
        std::fs::write(&device, b"").unwrap();
        assert!(ntsync_device_opens(&device));
    }
}

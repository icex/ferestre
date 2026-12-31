//! The logic behind the launcher, with no I/O policy of its own.
//!
//! Split out from the binary so a GUI can use exactly the same code paths as the
//! CLI rather than reimplementing them, and so the parts that decide things --
//! which recipe applies, what environment a title needs, whether the runtime can
//! satisfy it -- can be tested without a Microsoft account, a GPU, or a 2 GB
//! download.
//!
//! One boundary matters and is deliberate: this crate never links the Xodus
//! client. Xodus is GPL-3.0-only and it is what signs in, fetches licences and
//! decrypts packages; running it as a child process is aggregation and leaves
//! this crate under MIT. It is also the only shape that works, because the
//! decrypted executable is passed to Wine as an inherited file descriptor and
//! has to stay a child of the process that opened it.

pub mod access;
pub mod account;
pub mod accounts;
pub mod anticheat;
pub mod appx;
pub mod autofix;
pub mod bar;
pub mod cache;
pub mod capability;
pub mod catalog;
pub mod client_deps;
pub mod closing;
pub mod cloud_saves;
pub mod cpu_topology;
pub mod crash_report;
mod dbus;
pub mod deadline;
pub mod detached;
pub mod diagnostics;
pub mod epic_games;
pub mod frames;
pub mod game_watch;
pub mod gamepass;
pub mod http;
pub mod install;
pub mod keep_awake;
pub mod launch;
pub mod launch_options;
pub mod library;
pub mod local;
pub mod media;
pub mod neural;
pub mod notify;
pub mod paths;
pub mod playfab;
pub mod presence;
pub mod product_details;
pub mod recent;
pub mod recipe;
pub mod related;
pub mod release_notes;
pub mod relocation;
pub mod rooms;
pub mod running;
pub mod runtime;
pub mod sdl;
pub mod settings;
pub mod shutdown_guard;
pub mod signing;
pub mod steam;
pub mod steam_games;
pub mod steam_import;
pub mod suspend;
pub mod sync;
pub mod taskbar;
pub mod trailers;
pub mod transfers;
pub mod updater;
pub mod updates;
pub mod vdf;
pub mod wine_reg;
pub mod wine_tools;
pub mod winrt;
pub mod xvd_key;

pub use recipe::{Recipe, Status, TitleState};

/// A byte count in the units people actually say.
///
/// Powers of ten, like a store page: nobody comparing a download against their
/// free space means gibibytes, and the number on the Store listing is decimal.
/// One place for it because it turns up in three -- a catalog size, a download
/// in progress, and a directory about to be deleted -- and three of them would
/// eventually disagree.
pub fn human_bytes(n: u64) -> String {
    match n {
        n if n >= 1_000_000_000 => format!("{:.1} GB", n as f64 / 1e9),
        n if n >= 1_000_000 => format!("{} MB", n / 1_000_000),
        n if n >= 1_000 => format!("{} kB", n / 1_000),
        n => format!("{n} B"),
    }
}

/// AppRun supplies the release tag from the staged `VERSION` file. A normal
/// checkout has no such wrapper, so its compiled Cargo version remains useful.
pub fn package_version(packaged: Option<&str>) -> &str {
    packaged
        .filter(|version| !version.is_empty())
        .unwrap_or(env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod version_tests {
    use super::package_version;

    #[test]
    fn a_packaged_release_reports_its_staged_version() {
        assert_eq!(package_version(Some("0.1.2")), "0.1.2");
        assert_eq!(package_version(Some("")), env!("CARGO_PKG_VERSION"));
        assert_eq!(package_version(None), env!("CARGO_PKG_VERSION"));
    }
}

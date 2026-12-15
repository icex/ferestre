//! `ferestre.AppImage --install`: put the AppImage where it stays, and give it
//! an app menu entry and an icon.
//!
//! A downloaded AppImage lives wherever the browser saved it, and nothing on
//! the desktop knows it exists. This copies it to `~/.local/bin/ferestre.AppImage`
//! (user-owned, so the in-app updater can replace it later), writes the desktop
//! entry the AppImage carries with `Exec=` pointed at that copy, and installs
//! its icons under `~/.local/share/icons`. No root and nothing outside the
//! user's home. `--uninstall` removes exactly those files and leaves games,
//! prefixes, accounts and settings alone.
//!
//! A source checkout has `scripts/install-desktop.sh` for the same job; a
//! distribution package installs its own entry.

use super::{print_json, usage, Cli, Result};
use anyhow::{bail, Context};
use serde::Serialize;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

/// What the copy is called. The name the README's commands and the desktop
/// entry use, whatever version the download was.
pub const IMAGE_NAME: &str = "ferestre.AppImage";
/// The plain command, a symlink to the AppImage beside it.
const COMMAND_NAME: &str = "ferestre";
/// Marks a desktop entry this command wrote, so `--uninstall` never removes
/// one a package or the user put there.
const MARKER: &str = "X-Ferestre-Installed-By=ferestre --install";

/// Where things go. Separate from the environment so tests can use a scratch
/// directory.
#[derive(Debug, Clone)]
pub struct Targets {
    pub bin_dir: PathBuf,
    pub data_dir: PathBuf,
}

impl Targets {
    /// `~/.local/bin` and `$XDG_DATA_HOME` (default `~/.local/share`).
    pub fn from_env() -> Result<Targets> {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .context("HOME is not set")?;
        let data_dir = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".local/share"));
        Ok(Targets {
            bin_dir: home.join(".local/bin"),
            data_dir,
        })
    }

    pub fn image(&self) -> PathBuf {
        self.bin_dir.join(IMAGE_NAME)
    }

    fn command(&self) -> PathBuf {
        self.bin_dir.join(COMMAND_NAME)
    }

    fn applications(&self) -> PathBuf {
        self.data_dir.join("applications")
    }

    fn icons(&self) -> PathBuf {
        self.data_dir.join("icons")
    }
}

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub struct Report {
    /// The installed AppImage.
    pub image: PathBuf,
    /// Whether it was copied (false: it was already the file running).
    pub copied: bool,
    /// The `ferestre` symlink, when this created or kept it.
    pub command: Option<PathBuf>,
    pub desktop_entry: Option<PathBuf>,
    pub icons: Vec<PathBuf>,
    /// Files removed by `--uninstall`.
    pub removed: Vec<PathBuf>,
}

/// Install `image` (the running AppImage) using the desktop entry and icons
/// under `appdir`, its mounted contents.
pub fn install(image: &Path, appdir: &Path, targets: &Targets) -> Result<Report> {
    let mut report = Report {
        image: targets.image(),
        ..Report::default()
    };
    fs::create_dir_all(&targets.bin_dir)
        .with_context(|| format!("creating {}", targets.bin_dir.display()))?;

    let dest = targets.image();
    if same_file(image, &dest) {
        // Already installed and running from there: only refresh the entry.
    } else {
        copy_atomically(image, &dest)?;
        report.copied = true;
    }

    // `ferestre doctor` and friends, without typing `.AppImage`. Never over a
    // real file: that is someone's own build, not ours to replace.
    let command = targets.command();
    match fs::symlink_metadata(&command) {
        Err(_) => {
            std::os::unix::fs::symlink(IMAGE_NAME, &command)
                .with_context(|| format!("creating {}", command.display()))?;
            report.command = Some(command);
        }
        Ok(meta) if meta.file_type().is_symlink() && points_at_image(&command) => {
            report.command = Some(command);
        }
        Ok(_) => {}
    }

    let (id, source_entry) = desktop_entry_in(appdir)?;
    let entry = fs::read_to_string(&source_entry)
        .with_context(|| format!("reading {}", source_entry.display()))?;
    let entry_path = targets.applications().join(format!("{id}.desktop"));
    write_file(&entry_path, rewrite_entry(&entry, &dest)?.as_bytes(), 0o644)?;
    report.desktop_entry = Some(entry_path);

    let icon_root = appdir.join("usr/share/icons");
    for icon in icons_named(&icon_root, &id) {
        let relative = icon.strip_prefix(&icon_root).expect("found under the root");
        let target = targets.icons().join(relative);
        let bytes = fs::read(&icon).with_context(|| format!("reading {}", icon.display()))?;
        write_file(&target, &bytes, 0o644)?;
        report.icons.push(target);
    }

    refresh_caches(targets);
    Ok(report)
}

/// Remove what [`install`] put in place, found by name. Games, prefixes and
/// settings are not touched.
pub fn uninstall(id: &str, targets: &Targets) -> Result<Report> {
    let mut report = Report {
        image: targets.image(),
        ..Report::default()
    };
    let entry = targets.applications().join(format!("{id}.desktop"));
    if fs::read_to_string(&entry).is_ok_and(|text| text.lines().any(|l| l.trim() == MARKER)) {
        remove(&entry, &mut report)?;
    }
    for icon in icons_named(&targets.icons(), id) {
        remove(&icon, &mut report)?;
    }
    let command = targets.command();
    if fs::symlink_metadata(&command).is_ok_and(|m| m.file_type().is_symlink())
        && points_at_image(&command)
    {
        remove(&command, &mut report)?;
    }
    // Deleting a running AppImage is safe: the mount keeps its own reference.
    let image = targets.image();
    if image.is_file() {
        remove(&image, &mut report)?;
    }
    refresh_caches(targets);
    Ok(report)
}

/// The desktop entry an AppImage carries, and the app id it is named after.
fn desktop_entry_in(appdir: &Path) -> Result<(String, PathBuf)> {
    let dir = appdir.join("usr/share/applications");
    let mut entries: Vec<PathBuf> = fs::read_dir(&dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "desktop"))
        .collect();
    entries.sort();
    match entries.as_slice() {
        [one] => {
            let id = one
                .file_stem()
                .and_then(|s| s.to_str())
                .context("the desktop entry's name is not UTF-8")?
                .to_string();
            Ok((id, one.clone()))
        }
        [] => bail!(
            "this AppImage carries no desktop entry in {}",
            dir.display()
        ),
        _ => bail!(
            "this AppImage carries more than one desktop entry in {}",
            dir.display()
        ),
    }
}

/// The entry with `Exec=` and `TryExec=` pointed at the installed AppImage.
/// Its `Exec=` takes no arguments: AppRun opens the window when given none.
fn rewrite_entry(entry: &str, image: &Path) -> Result<String> {
    let path = image
        .to_str()
        .context("the install path is not UTF-8, which a desktop entry cannot name")?;
    if path.contains(['\n', '\r']) {
        bail!("the install path contains a line break");
    }
    let mut out = String::with_capacity(entry.len() + 128);
    let mut in_main = false;
    for line in entry.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') {
            in_main = trimmed.starts_with("[Desktop Entry]");
        }
        if in_main && trimmed.starts_with("Exec=") {
            out.push_str("Exec=");
            out.push_str(&exec_quote(path));
        } else if in_main && trimmed.starts_with("TryExec=") {
            out.push_str("TryExec=");
            out.push_str(&path.replace('\\', "\\\\"));
        } else if in_main && trimmed == MARKER {
            continue;
        } else {
            out.push_str(line);
        }
        out.push('\n');
        if trimmed.starts_with("[Desktop Entry]") {
            out.push_str(MARKER);
            out.push('\n');
        }
    }
    Ok(out)
}

/// One `Exec=` argument, quoted the way the Desktop Entry spec requires when
/// it has to be: inside double quotes, `"`, `` ` ``, `$` and `\` take a
/// backslash, and then the string-value escaping doubles every backslash.
fn exec_quote(arg: &str) -> String {
    let plain = arg
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+,:@".contains(c));
    if plain {
        return arg.to_string();
    }
    let mut quoted = String::from("\"");
    for c in arg.chars() {
        match c {
            '"' | '`' | '$' => {
                quoted.push_str("\\\\");
                quoted.push(c);
            }
            '\\' => quoted.push_str("\\\\\\\\"),
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// Files under `root` whose name, without its extension, is `id`.
fn icons_named(root: &Path, id: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                stack.push(path);
            } else if path.file_stem().is_some_and(|s| s == id) {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

fn points_at_image(link: &Path) -> bool {
    fs::read_link(link).is_ok_and(|t| t == Path::new(IMAGE_NAME))
}

/// Copy beside the target and rename over it, so a running copy keeps its
/// file and nothing ever sees half an AppImage.
fn copy_atomically(from: &Path, to: &Path) -> Result<()> {
    let part = to.with_file_name(format!(".{IMAGE_NAME}.{}.part", std::process::id()));
    let result = (|| {
        fs::copy(from, &part)
            .with_context(|| format!("copying {} to {}", from.display(), part.display()))?;
        fs::set_permissions(&part, fs::Permissions::from_mode(0o755))?;
        fs::File::open(&part)?.sync_all()?;
        fs::rename(&part, to).with_context(|| format!("moving it to {}", to.display()))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

fn write_file(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    let dir = path.parent().context("a file with no directory")?;
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let part = dir.join(format!(
        ".{}.{}.part",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        std::process::id()
    ));
    let result = (|| {
        let mut file = fs::File::create(&part)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::set_permissions(&part, fs::Permissions::from_mode(mode))?;
        fs::rename(&part, path)
    })()
    .with_context(|| format!("writing {}", path.display()));
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

fn remove(path: &Path, report: &mut Report) -> Result<()> {
    fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
    report.removed.push(path.to_path_buf());
    Ok(())
}

/// Best effort: the files are in place either way, and a desktop without
/// these tools picks them up on its next scan.
fn refresh_caches(targets: &Targets) {
    let quiet = |program: &str, args: &[&std::ffi::OsStr]| {
        let _ = Command::new(program)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    };
    let applications = targets.applications();
    if applications.is_dir() {
        quiet("update-desktop-database", &[applications.as_os_str()]);
    }
    let hicolor = targets.icons().join("hicolor");
    if hicolor.join("index.theme").is_file() {
        quiet(
            "gtk-update-icon-cache",
            &["-qtf".as_ref(), hicolor.as_os_str()],
        );
    }
}

fn on_path(dir: &Path) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|entry| entry == dir))
}

// ---------------------------------------------------------------------------
// commands
// ---------------------------------------------------------------------------

const NOT_AN_APPIMAGE: &str = "--install works from the downloaded AppImage: \
     run ./ferestre-<version>-x86_64.AppImage --install. A source build uses \
     scripts/install-desktop.sh, and a distribution package installs its own entry.";

pub fn cmd_install(cli: &Cli) -> Result<ExitCode> {
    let image = ferestre_core::updater::current_image().ok_or_else(|| usage(NOT_AN_APPIMAGE))?;
    let appdir = std::env::var_os("APPDIR")
        .map(PathBuf::from)
        .ok_or_else(|| usage(NOT_AN_APPIMAGE))?;
    let targets = Targets::from_env()?;
    let report = install(&image, &appdir, &targets)?;
    let window = window_problem();

    if cli.json {
        print_json(&serde_json::json!({
            "schema": super::JSON_SCHEMA,
            "installed": report,
            "window_missing": window.as_ref().map(|(missing, _)| missing),
        }));
        return Ok(ExitCode::SUCCESS);
    }
    if report.copied {
        println!(":: installed {}", report.image.display());
    } else {
        println!(
            ":: {} is already the installed copy",
            report.image.display()
        );
    }
    if let Some(entry) = &report.desktop_entry {
        println!("   app menu entry  {}", entry.display());
    }
    for icon in &report.icons {
        println!("   icon            {}", icon.display());
    }
    if let Some(command) = &report.command {
        println!("   command         {}", command.display());
        if !on_path(&targets.bin_dir) {
            println!(
                "   {} is not on your PATH; add it to use `ferestre` in a terminal",
                targets.bin_dir.display()
            );
        }
    }
    println!();
    println!("Open Ferestre from your app menu. Updates from Settings → Check for Updates");
    println!("replace this copy. The downloaded file can be deleted once Ferestre is closed.");
    if let Some((missing, hint)) = window {
        println!();
        println!(
            "!! The window cannot open yet: missing {}",
            missing.join(", ")
        );
        println!("   {hint}");
    }
    println!(
        "Next: `{} doctor` checks everything else a game needs.",
        report.image.display()
    );
    Ok(ExitCode::SUCCESS)
}

pub fn cmd_uninstall(cli: &Cli) -> Result<ExitCode> {
    let id = match std::env::var_os("APPDIR") {
        Some(appdir) => desktop_entry_in(Path::new(&appdir))?.0,
        None => crate::APP_ID.to_string(),
    };
    let targets = Targets::from_env()?;
    let report = uninstall(&id, &targets)?;
    if cli.json {
        print_json(&serde_json::json!({ "schema": super::JSON_SCHEMA, "uninstalled": report }));
        return Ok(ExitCode::SUCCESS);
    }
    if report.removed.is_empty() {
        println!(
            ":: nothing to remove: Ferestre is not installed in {}",
            targets.bin_dir.display()
        );
    } else {
        println!(":: removed");
        for path in &report.removed {
            println!("   {}", path.display());
        }
    }
    println!(
        "Games, accounts and settings are kept: your library folders, ~/.local/state/ferestre,"
    );
    println!("~/.config/ferestre and ~/.cache/ferestre. Delete those too to remove everything.");
    Ok(ExitCode::SUCCESS)
}

/// The window's missing libraries and what to install, when it has any.
fn window_problem() -> Option<(Vec<String>, String)> {
    let gui = std::env::current_exe().ok()?.with_file_name("ferestre-gui");
    if !gui.is_file() {
        return None;
    }
    let missing = ferestre_core::client_deps::missing_libraries(&gui).ok()?;
    if missing.is_empty() {
        return None;
    }
    let family = ferestre_core::client_deps::family(
        &ferestre_core::client_deps::os_release_path(),
        &ferestre_core::client_deps::ostree_marker_path(),
    );
    Some((missing, ferestre_core::client_deps::window_hint(family)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "io.github.icex.ferestre";

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ferestre-desktop-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// An AppImage's mounted tree: the entry and two icons, plus an icon of
    /// another app that must not be copied.
    fn appdir(root: &Path) -> PathBuf {
        let appdir = root.join("appdir");
        let apps = appdir.join("usr/share/applications");
        fs::create_dir_all(&apps).unwrap();
        fs::write(
            apps.join(format!("{ID}.desktop")),
            "[Desktop Entry]\nType=Application\nName=Ferestre\nExec=ferestre\nTryExec=ferestre\nIcon=io.github.icex.ferestre\n\n[Desktop Action x]\nExec=other\n",
        )
        .unwrap();
        for (dir, name) in [
            ("hicolor/256x256/apps", format!("{ID}.png")),
            ("hicolor/scalable/apps", format!("{ID}.svg")),
            ("hicolor/scalable/apps", "someone.else.svg".into()),
        ] {
            let dir = appdir.join("usr/share/icons").join(dir);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(name), b"icon").unwrap();
        }
        appdir
    }

    fn targets(root: &Path) -> Targets {
        Targets {
            bin_dir: root.join("home/.local/bin"),
            data_dir: root.join("home/.local/share"),
        }
    }

    #[test]
    fn install_copies_the_image_and_points_the_entry_at_the_copy() {
        let root = scratch("install");
        let image = root.join("Downloads/ferestre-0.1.32-x86_64.AppImage");
        fs::create_dir_all(image.parent().unwrap()).unwrap();
        fs::write(&image, b"appimage bytes").unwrap();
        let targets = targets(&root);

        let report = install(&image, &appdir(&root), &targets).unwrap();

        assert!(report.copied);
        assert_eq!(fs::read(targets.image()).unwrap(), b"appimage bytes");
        let mode = fs::metadata(targets.image()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        assert_eq!(
            fs::read_link(targets.command()).unwrap(),
            Path::new(IMAGE_NAME)
        );

        let entry = fs::read_to_string(report.desktop_entry.as_ref().unwrap()).unwrap();
        let installed = targets.image();
        let installed = installed.to_str().unwrap();
        assert!(entry.contains(&format!("\nExec={installed}\n")), "{entry}");
        assert!(
            entry.contains(&format!("\nTryExec={installed}\n")),
            "{entry}"
        );
        assert!(entry.contains(MARKER));
        // Only the main group's Exec is ours to change.
        assert!(
            entry.contains("[Desktop Action x]\nExec=other\n"),
            "{entry}"
        );

        let names: Vec<_> = report
            .icons
            .iter()
            .map(|p| p.strip_prefix(targets.icons()).unwrap().to_path_buf())
            .collect();
        assert_eq!(
            names,
            [
                PathBuf::from(format!("hicolor/256x256/apps/{ID}.png")),
                PathBuf::from(format!("hicolor/scalable/apps/{ID}.svg")),
            ]
        );

        // Installing again from the installed copy keeps it and writes the
        // entry once, with one marker.
        let again = install(&targets.image(), &appdir(&root), &targets).unwrap();
        assert!(!again.copied);
        let entry = fs::read_to_string(again.desktop_entry.unwrap()).unwrap();
        assert_eq!(entry.matches(MARKER).count(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_real_ferestre_command_is_left_alone() {
        let root = scratch("own-build");
        let image = root.join("ferestre.AppImage.download");
        fs::write(&image, b"x").unwrap();
        let targets = targets(&root);
        fs::create_dir_all(&targets.bin_dir).unwrap();
        fs::write(targets.command(), b"my own build").unwrap();

        let report = install(&image, &appdir(&root), &targets).unwrap();
        assert_eq!(report.command, None);
        assert_eq!(fs::read(targets.command()).unwrap(), b"my own build");

        let removed = uninstall(ID, &targets).unwrap().removed;
        assert!(!removed.contains(&targets.command()));
        assert!(targets.command().is_file());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn uninstall_removes_only_what_install_wrote() {
        let root = scratch("uninstall");
        let image = root.join("download.AppImage");
        fs::write(&image, b"x").unwrap();
        let targets = targets(&root);
        install(&image, &appdir(&root), &targets).unwrap();
        let other_icon = targets
            .icons()
            .join("hicolor/scalable/apps/someone.else.svg");
        fs::create_dir_all(other_icon.parent().unwrap()).unwrap();
        fs::write(&other_icon, b"theirs").unwrap();

        let report = uninstall(ID, &targets).unwrap();
        assert_eq!(report.removed.len(), 5, "{:?}", report.removed);
        assert!(!targets.image().exists());
        assert!(fs::symlink_metadata(targets.command()).is_err());
        assert!(other_icon.is_file());
        assert!(image.is_file(), "the download is not ours to delete");

        // A package's entry, without the marker, stays.
        let entry = targets.applications().join(format!("{ID}.desktop"));
        fs::write(&entry, "[Desktop Entry]\nExec=ferestre-gui\n").unwrap();
        uninstall(ID, &targets).unwrap();
        assert!(entry.is_file());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn exec_paths_are_quoted_only_when_they_need_it() {
        assert_eq!(
            exec_quote("/home/a/.local/bin/ferestre.AppImage"),
            "/home/a/.local/bin/ferestre.AppImage"
        );
        assert_eq!(exec_quote("/home/a b/x"), "\"/home/a b/x\"");
        assert_eq!(exec_quote("/h/$x"), "\"/h/\\\\$x\"");
        assert_eq!(exec_quote("/h/100%"), "\"/h/100%%\"");
    }

    #[test]
    fn install_and_uninstall_are_flags_on_the_appimage() {
        use clap::Parser;
        for (flag, install) in [("--install", true), ("--uninstall", false)] {
            let cli = super::super::Cli::try_parse_from(["ferestre", flag]).unwrap();
            match cli.command {
                super::super::Cmd::DesktopInstall => assert!(install),
                super::super::Cmd::DesktopUninstall => assert!(!install),
                other => panic!("{flag}: {other:?}"),
            }
        }
        // The game install is unchanged.
        let cli =
            super::super::Cli::try_parse_from(["ferestre", "install", "9NBLGGH2JHXJ"]).unwrap();
        assert!(matches!(cli.command, super::super::Cmd::Install { .. }));
    }
}

//! The two layer-shell libraries, which put the bar and its chat over a game
//! on Wayland desktops that have layer-shell.
//!
//! They reach into private structures, one of GTK 3's and the other of
//! libwayland's, so the distribution's own copy, kept in step with those,
//! comes first. Not every distribution has both. A package may carry copies
//! beside the scripts, for a system that has none.

use crate::paths::Paths;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy)]
pub struct Library {
    pub file: &'static str,
    /// Names another file to load instead.
    pub variable: &'static str,
}

/// For the bar.
pub const GTK4: Library = Library {
    file: "libgtk4-layer-shell.so.0",
    variable: "FERESTRE_LAYER_SHELL_LIBRARY",
};
/// For the chat.
pub const GTK3: Library = Library {
    file: "libgtk-layer-shell.so.0",
    variable: "FERESTRE_GTK3_LAYER_SHELL_LIBRARY",
};

/// Which copy is loaded.
#[derive(Debug, PartialEq, Eq)]
pub enum Copy {
    /// The one the player named.
    Named,
    System,
    Packaged(PathBuf),
}

impl Library {
    pub fn find(&self, paths: &Paths) -> Option<Copy> {
        self.find_with(paths, crate::sdl::is_installed)
    }

    fn find_with(&self, paths: &Paths, installed: impl Fn(&str) -> bool) -> Option<Copy> {
        if paths.var(self.variable).is_some() {
            return Some(Copy::Named);
        }
        if installed(self.file) {
            return Some(Copy::System);
        }
        let tree = paths.scripts_dir()?.parent()?;
        let file = tree.join("layer-shell").join(self.file);
        file.is_file().then_some(Copy::Packaged(file))
    }
}

/// What makes the overlay, and the chat it starts, load the package's copies
/// where the system has none.
pub fn environment(paths: &Paths) -> Vec<(&'static str, PathBuf)> {
    environment_with(paths, crate::sdl::is_installed)
}

fn environment_with(
    paths: &Paths,
    installed: impl Fn(&str) -> bool,
) -> Vec<(&'static str, PathBuf)> {
    [GTK4, GTK3]
        .iter()
        .filter_map(|library| match library.find_with(paths, &installed)? {
            Copy::Packaged(file) => Some((library.variable, file)),
            Copy::Named | Copy::System => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Env;
    use std::path::Path;

    fn paths(tree: &Path, more: &[(&str, &str)]) -> Paths {
        let scripts = tree.join("scripts");
        let mut vars = vec![
            ("HOME", "/home/x"),
            ("FERESTRE_SCRIPTS_DIR", scripts.to_str().unwrap()),
        ];
        vars.extend(more);
        Paths::resolve(&Env::from_map(vars).with_existing([scripts.clone()])).unwrap()
    }

    #[test]
    fn a_packaged_copy_is_only_for_a_system_without_one() {
        let tree = tempfile::tempdir().unwrap();
        let tree = tree.path();
        let plain = paths(tree, &[]);
        assert_eq!(plain.scripts_dir(), Some(tree.join("scripts").as_path()));
        // A package without copies changes nothing.
        assert_eq!(GTK4.find_with(&plain, |_| false), None);
        assert_eq!(environment_with(&plain, |_| false), []);

        std::fs::create_dir(tree.join("layer-shell")).unwrap();
        let [gtk4, gtk3] = [GTK4, GTK3].map(|library| {
            let file = tree.join("layer-shell").join(library.file);
            std::fs::write(&file, "").unwrap();
            file
        });
        assert_eq!(
            GTK4.find_with(&plain, |_| false),
            Some(Copy::Packaged(gtk4.clone()))
        );
        assert_eq!(
            environment_with(&plain, |_| false),
            [(GTK4.variable, gtk4), (GTK3.variable, gtk3.clone())]
        );
        // Each on its own: Ubuntu 24.04 has only the GTK 3 one.
        assert_eq!(GTK4.find_with(&plain, |_| true), Some(Copy::System));
        assert_eq!(
            environment_with(&plain, |file| file == GTK4.file),
            [(GTK3.variable, gtk3)]
        );
        assert_eq!(environment_with(&plain, |_| true), []);
        // The player's word goes before both.
        let named = paths(tree, &[(GTK4.variable, "/l.so"), (GTK3.variable, "/m.so")]);
        assert_eq!(GTK4.find_with(&named, |_| true), Some(Copy::Named));
        assert_eq!(environment_with(&named, |_| false), []);
    }

    #[test]
    fn the_overlay_may_have_what_names_the_libraries() {
        for library in [GTK4, GTK3] {
            assert!(super::super::start::passed_on(library.variable.as_ref()));
        }
    }
}

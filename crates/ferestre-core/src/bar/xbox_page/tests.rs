use super::*;

const PLAYER: &str = "0123456789abcdef0123456789abcdef";
const OTHER: &str = "fedcba9876543210fedcba9876543210";

/// A home of its own, with programs that only write down how they were called.
struct Desk(tempfile::TempDir);

impl Desk {
    fn new() -> Desk {
        let desk = Desk(tempfile::tempdir().unwrap());
        for dir in ["bin", "home/.config", "data/applications", "state"] {
            std::fs::create_dir_all(desk.path(dir)).unwrap();
        }
        desk
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn state(&self) -> PathBuf {
        self.path("state")
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.path(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    fn program(&self, name: &str, then: &str) -> PathBuf {
        let out = self.path("called");
        let out = out.display();
        // One without anything to do stays open, as a browser does.
        let then = if then.is_empty() {
            "/bin/sleep 4"
        } else {
            then
        };
        let text = format!(
            "#!/bin/sh\n{{ echo \"$0\"; printf '%s\\n' \"$@\"; echo --; /usr/bin/env; }} >{out}.new\n\
             /bin/mv {out}.new {out}\n{then}\n"
        );
        let path = self.write(&format!("bin/{name}"), &text);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn entry(&self, id: &str, name: &str, exec: &str) {
        let text = format!(
            "[Desktop Entry]\nName={name}\nExec={exec}\nMimeType=text/html;{SCHEME};\n\n\
             [Desktop Action new]\nName=Other\nExec=/bin/false\n"
        );
        self.write(&format!("data/applications/{id}.desktop"), &text);
    }

    fn choose(&self, id: &str) {
        let text = format!("[Default Applications]\n{SCHEME}={id}.desktop;\n");
        self.write("home/.config/mimeapps.list", &text);
    }

    /// Nothing of the machine that the tests run on can be found with it.
    fn env(&self) -> Env {
        let vars = [
            ("HOME", self.path("home")),
            ("PATH", self.path("bin")),
            ("XDG_DATA_DIRS", self.path("data")),
            ("XDG_CONFIG_DIRS", self.path("xdg")),
        ];
        vars.map(|(name, value)| (name.into(), value.into())).into()
    }

    fn open(&self, gamertag: Option<&str>) -> Result<String, String> {
        open_with(&self.env(), &self.state(), PLAYER, gamertag)
    }

    /// The program that ran, its arguments and its environment.
    fn called(&self) -> (String, Vec<String>, String) {
        let end = Instant::now() + Duration::from_secs(10);
        while !self.path("called").exists() {
            assert!(Instant::now() < end, "nothing was started");
            std::thread::sleep(Duration::from_millis(5));
        }
        let text = std::fs::read_to_string(self.path("called")).unwrap();
        std::fs::remove_file(self.path("called")).unwrap();
        let (call, env) = text.split_once("\n--\n").unwrap();
        let mut call = call.lines().map(str::to_string);
        (call.next().unwrap(), call.collect(), env.into())
    }
}

#[test]
fn only_xboxs_own_addresses_are_opened() {
    let user = |name| address(Some(name));
    assert_eq!(address(None), "https://play.xbox.com");
    assert_eq!(
        user("QuietMaple204"),
        "https://play.xbox.com/user/QuietMaple204"
    );
    assert_eq!(user(" Red Kite "), "https://play.xbox.com/user/Red%20Kite");
    assert_eq!(
        user("猫/../x?a=b#c&\"--"),
        "https://play.xbox.com/user/%E7%8C%AB%2F..%2Fx%3Fa%3Db%23c%26%22--"
    );
    for none in ["", "  ", ".", ".."] {
        assert_eq!(user(none), "https://play.xbox.com", "{none:?}");
    }
}

#[test]
fn the_page_opens_in_the_chosen_browser_with_the_players_folder() {
    let desk = Desk::new();
    desk.program("brave", "");
    desk.program("chromium", "");
    desk.entry("chromium", "Chromium", "chromium %U");
    desk.entry("brave-browser", "Brave", "brave --ozone-platform=x11 %U");
    desk.choose("brave-browser");
    assert!(!is_known(&desk.state(), PLAYER));
    assert_eq!(desk.open(Some("Red Kite#77")).as_deref(), Ok("Brave"));
    let (program, arguments, _) = desk.called();
    assert_eq!(program, desk.path("bin/brave").to_str().unwrap());
    let folder = desk.state().join("xbox-page").join(PLAYER);
    assert_eq!(
        arguments,
        [
            "--ozone-platform=x11",
            &format!("--user-data-dir={}", folder.display()),
            "--no-first-run",
            "--no-default-browser-check",
            "--password-store=basic",
            "--app=https://play.xbox.com/user/Red%20Kite%2377",
        ]
    );
    assert_eq!(folder.metadata().unwrap().mode() & 0o777, 0o700);
    assert!(is_known(&desk.state(), PLAYER) && !is_known(&desk.state(), OTHER));
}

#[test]
fn the_players_own_entry_wins_and_its_program_may_be_a_script_elsewhere() {
    let desk = Desk::new();
    desk.program("brave", "");
    let wrapper = desk.program("own/brave", "");
    desk.entry("brave-browser", "Brave", "brave %U");
    desk.choose("brave-browser");
    let text = format!(
        "[Desktop Entry]\nName=Brave\nExec={} %U\n",
        wrapper.display()
    );
    desk.write(
        "home/.local/share/applications/brave-browser.desktop",
        &text,
    );
    desk.open(None).unwrap();
    assert_eq!(desk.called().0, wrapper.to_str().unwrap());
}

#[test]
fn another_browser_is_taken_when_the_chosen_one_cannot_do_it() {
    let desk = Desk::new();
    for program in ["firefox", "chromium", "vivaldi-stable", "bravery"] {
        desk.program(program, "");
    }
    desk.entry("firefox", "Firefox", "firefox %u");
    desk.entry("bravery", "A game", "bravery");
    desk.entry("vivaldi-stable", "Vivaldi", "vivaldi-stable %U");
    desk.entry("chromium", "Chromium", "/usr/bin/env A=b chromium %U");
    desk.entry("google-chrome", "Chrome", "google-chrome-stable %U");
    desk.choose("firefox");
    assert_eq!(desk.open(None).as_deref(), Ok("Chromium"));
    std::fs::remove_file(desk.path("bin/chromium")).unwrap();
    assert_eq!(desk.open(None).as_deref(), Ok("Vivaldi"));
    std::fs::remove_file(desk.path("bin/vivaldi-stable")).unwrap();
    let why = desk.open(None).unwrap_err();
    assert!(why.contains("none is installed"), "{why}");
}

#[test]
fn a_browser_in_a_sandbox_is_left_out_and_said_to_be() {
    let desk = Desk::new();
    desk.program("flatpak", "");
    let exec = "flatpak run --command=brave com.brave.Browser @@u %U @@";
    desk.entry("com.brave.Browser", "Brave", exec);
    desk.choose("com.brave.Browser");
    let why = desk.open(None).unwrap_err();
    assert!(why.contains("Flatpak or Snap"), "{why}");
    assert!(!is_known(&desk.state(), PLAYER));
}

#[test]
fn the_browser_gets_nothing_of_ours_or_a_games() {
    let mut env: Env = BTreeMap::new();
    let mut set = |name: &str, value: &str| env.insert(name.into(), value.into());
    set("APPDIR", "/tmp/.mount_x");
    set("PATH", "/tmp/.mount_x/usr/bin:/usr/bin");
    set("HOME", "/home/x");
    set("DISPLAY", ":0");
    set("WAYLAND_DISPLAY", "wayland-0");
    set("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1/bus");
    for ours in [
        "LD_LIBRARY_PATH",
        "LD_PRELOAD",
        "GTK_PATH",
        "GTK_THEME",
        "GDK_BACKEND",
        "GIO_EXTRA_MODULES",
        "GIO_MODULE_DIR",
        "GSETTINGS_SCHEMA_DIR",
        "VK_LAYER_PATH",
        "VK_INSTANCE_LAYERS",
        "ENABLE_VK_LAYER_FERESTRE",
        "FERESTRE_BAR_DIR",
        "XODUS_PROFILE",
        "WINEPREFIX",
        "SteamAppId",
        "PYTHONPATH",
    ] {
        set(ours, "/tmp/.mount_x/bad");
    }
    let clean = environment(&env);
    let names: Vec<&str> = clean.keys().map(|name| name.to_str().unwrap()).collect();
    assert_eq!(
        names,
        [
            "DBUS_SESSION_BUS_ADDRESS",
            "DISPLAY",
            "HOME",
            "PATH",
            "WAYLAND_DISPLAY"
        ]
    );
    assert_eq!(clean[OsStr::new("PATH")], "/usr/bin");
}

#[test]
fn an_entrys_command_is_read_as_the_desktop_does() {
    let read = |text| words(text);
    assert_eq!(read("  a  b\tc "), ["a", "b", "c"]);
    assert_eq!(
        read(r#""/opt/My Browser/b" "x\\"y""#),
        ["/opt/My Browser/b", "x\"y"]
    );
    assert_eq!(read(r#"a "" b"#), ["a", "", "b"]);
    for kept in ["--ozone-platform=x11", "--force-dark-mode"] {
        assert!(is_kept(kept), "{kept}");
    }
    for dropped in [
        "%U",
        "@@u",
        "--app=https://a",
        "--profile-directory=B",
        "--incognito",
        "x",
    ] {
        assert!(!is_kept(dropped), "{dropped}");
    }
}

#[test]
fn a_browser_that_does_not_start_is_said_to() {
    let desk = Desk::new();
    desk.program("chromium", "exit 3");
    desk.entry("chromium", "Chromium", "chromium");
    assert_eq!(desk.open(None).unwrap_err(), "Chromium did not start.");
    assert!(
        !is_known(&desk.state(), PLAYER),
        "it would not explain itself"
    );
}

#[test]
fn one_that_closes_right_away_does_not_count_as_opened() {
    let desk = Desk::new();
    desk.entry("chromium", "Chromium", "chromium");
    for end in ["/bin/sleep 0.6; exit 3", "/bin/sleep 0.6; kill -SEGV $$"] {
        desk.program("chromium", end);
        let why = desk.open(None).unwrap_err();
        assert_eq!(why, "Chromium closed again right away.");
        assert!(
            !is_known(&desk.state(), PLAYER),
            "it would not explain itself"
        );
    }
    // The second page goes to the window that is open, and this one ends well.
    desk.program("chromium", "/bin/sleep 6");
    desk.open(None).unwrap();
    desk.program("chromium", "exit 0");
    assert_eq!(desk.open(None).as_deref(), Ok("Chromium"));
    // A sign-in that is there stays, whatever the browser does.
    forget(&desk.state(), Some(PLAYER)).unwrap();
    desk.program("chromium", "/bin/sleep 2");
    desk.open(None).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    desk.program("chromium", "/bin/sleep 0.6; exit 3");
    desk.open(None).unwrap_err();
    assert!(is_known(&desk.state(), PLAYER));
}

#[test]
fn a_sign_out_closes_the_window_and_deletes_the_folder() {
    let desk = Desk::new();
    // One that takes its time, as the real one does to write what it has.
    desk.program(
        "chromium",
        "trap '/bin/sleep 0.3; exit 0' TERM\nwhile :; do /bin/sleep 0.05; done",
    );
    desk.entry("chromium", "Chromium", "chromium");
    desk.open(None).unwrap();
    let folder = desk.state().join("xbox-page").join(PLAYER);
    std::fs::create_dir(desk.state().join("xbox-page").join(OTHER)).unwrap();
    // Two for a moment, as it starts another program.
    assert!(!users_of(&folder).is_empty());
    std::fs::write(folder.join("Cookies"), "secret").unwrap();
    forget(&desk.state(), Some(PLAYER)).unwrap();
    assert!(users_of(&folder).is_empty());
    assert!(!is_known(&desk.state(), PLAYER) && is_known(&desk.state(), OTHER));
    forget(&desk.state(), Some(PLAYER)).unwrap();
    forget(&desk.state(), None).unwrap();
    assert!(!is_known(&desk.state(), OTHER));
    assert!(forget(&desk.state(), Some("../chat")).is_err());
}

#[test]
fn a_link_in_the_folders_place_is_not_followed() {
    let desk = Desk::new();
    desk.program("chromium", "");
    desk.entry("chromium", "Chromium", "chromium");
    let target = desk.write("precious/file", "x");
    let root = desk.state().join("xbox-page");
    std::fs::create_dir(&root).unwrap();
    std::os::unix::fs::symlink(desk.path("precious"), root.join(PLAYER)).unwrap();
    assert!(desk.open(None).unwrap_err().contains("folder"));
    forget(&desk.state(), Some(PLAYER)).unwrap();
    assert!(target.exists() && !root.join(PLAYER).exists());
}

#[test]
fn the_old_chats_xbox_folder_goes_and_discords_stays() {
    let desk = Desk::new();
    let xbox = desk.write(&format!("state/chat/{PLAYER}/xbox/data"), "x");
    let discord = desk.write(&format!("state/chat/{PLAYER}/discord/data"), "x");
    let open = desk.write(&format!("state/chat/{OTHER}/xbox/data"), "x");
    let held = lock_file(&desk.path(&format!("state/chat/{OTHER}.lock"))).unwrap();
    // Safety: a system call on a file that is open.
    assert_eq!(unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_SH) }, 0);
    clear_old_chats(&desk.state());
    assert!(!xbox.parent().unwrap().exists() && discord.exists());
    assert!(open.exists(), "deleted under an open chat");
    drop(held);
    clear_old_chats(&desk.state());
    assert!(!open.exists());
}

/// With the environment, the browser and the service manager of this machine.
#[test]
#[ignore = "opens a real browser: only in a container, see docs/TESTING.md"]
fn a_real_browser_opens_a_second_page_and_ends_with_the_sign_out() {
    let desk = Desk::new();
    let state = desk.state();
    let folder = state.join("xbox-page").join(PLAYER);
    println!("{:?}", open(&state, PLAYER, None));
    let up = || !users_of(&folder).is_empty();
    let until = |what: &str, done: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_secs(30);
        while !done() {
            assert!(Instant::now() < end, "never came: {what}");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    until("the browser", &up);
    std::thread::sleep(Duration::from_secs(5));
    assert!(up(), "it ended by itself");
    println!("{:?}", open(&state, PLAYER, Some("Red Kite#77")));
    // For who looks at the windows from outside.
    std::thread::sleep(Duration::from_secs(8));
    assert!(up() && folder.read_dir().unwrap().next().is_some());
    forget(&state, Some(PLAYER)).unwrap();
    assert!(!up() && !folder.exists());
}

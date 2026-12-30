use super::*;
use crate::paths::Env;

const ONE: &str = "LOCAL-ONE";

fn plan() -> Plan {
    Plan {
        program: "true".into(),
        args: Vec::new(),
        env_set: Default::default(),
        env_unset: Vec::new(),
        cwd: None,
    }
}

fn recipe() -> Recipe {
    Recipe::parse(
        "schema = 1\n[title]\nname = \"A\"\nslug = \"a\"\nproduct-id = \"9ZZTESTGAME1\"\n\
         [launch]\nexecutable = \"a.exe\"\n[status]\nstate = \"untested\"\nsummary = \"A\"\n",
    )
    .unwrap()
}

fn paths(home: &Path, desktop: &str) -> Paths {
    let home = home.to_str().unwrap();
    let vars = [("HOME", home), ("XDG_CURRENT_DESKTOP", desktop)];
    Paths::resolve(&Env::from_map(vars)).unwrap()
}

#[test]
fn a_file_is_only_named_after_a_proper_id() {
    assert_eq!(game_id("local-one").as_deref(), Some(ONE));
    assert_eq!(game_id("9zztestgame1").as_deref(), Some("9ZZTESTGAME1"));
    let home = tempfile::tempdir().unwrap();
    let paths = paths(home.path(), "KDE");
    let theirs = home.path().join("theirs.png");
    std::fs::write(&theirs, b"theirs").unwrap();
    std::fs::create_dir_all(home.path().join(".local/share/ferestre/taskbar")).unwrap();
    for id in [
        "",
        "../../../../theirs",
        "LOCAL-../x",
        "9ZZTESTGAME/",
        "LOCAL-",
    ] {
        assert_eq!(game_id(id), None);
        forget(&paths, id);
        let mut recipe = recipe();
        recipe.title.product_id = id.into();
        let mut plan = plan();
        assert!(begin(&mut plan, &paths, &recipe).is_none());
        assert!(plan.env_set.is_empty());
    }
    assert!(theirs.exists());
}

#[test]
fn only_plasma_gets_an_entry() {
    let home = tempfile::tempdir().unwrap();
    for desktop in ["GNOME", "ubuntu:GNOME", "sway"] {
        let mut plan = plan();
        assert!(begin(&mut plan, &paths(home.path(), desktop), &recipe()).is_none());
        assert!(plan.env_set.is_empty() && plan.env_unset.is_empty());
    }
    assert!(!home.path().join(".local").exists());
}

#[test]
fn what_the_recipe_or_the_player_set_stays() {
    let mut set = plan();
    set.env_set.insert("APPDIR".into(), "/theirs".into());
    prepare(&mut set, true);
    assert!(set.env_unset.is_empty() && set.get("APPDIR") == Some("/theirs"));
    let mut own = plan();
    prepare(&mut own, false);
    assert!(own.env_unset.is_empty(), "another program's AppImage");
    prepare(&mut own, true);
    prepare(&mut own, true);
    assert_eq!(own.env_unset, ["APPDIR"]);

    let home = tempfile::tempdir().unwrap();
    let mut hinted = plan();
    hinted.env_set.insert(HINT.into(), "/theirs.desktop".into());
    assert!(begin(&mut hinted, &paths(home.path(), "KDE"), &recipe()).is_none());
    assert_eq!(hinted.get(HINT), Some("/theirs.desktop"));
}

#[test]
fn a_process_is_the_games_by_its_environment_or_its_parents() {
    let home = tempfile::tempdir().unwrap();
    let files = Files(home.path().into());
    let proc = home.path().join("proc");
    let process = |pid: u32, parent: u32, env: &str| {
        let dir = proc.join(pid.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        let stat = format!("{pid} (a) b) S {parent} {}{pid}", "0 ".repeat(17));
        std::fs::write(dir.join("stat"), stat).unwrap();
        std::fs::write(dir.join("environ"), env).unwrap();
    };
    let hint = |id| format!("{HINT}={}", files.entry(id).display());
    process(10, 1, "");
    process(11, 10, "");
    process(12, 11, "");
    process(20, 1, &format!("A=1\0{}\0", hint(ONE)));
    process(30, 1, &format!("{}\0", hint("LOCAL-TWO")));
    let run = Run {
        pid: 10,
        started: 10,
        windows: Vec::new(),
    };
    let mut worker = Worker {
        hint: hint(ONE),
        id: ONE.into(),
        files,
        run,
        known: HashMap::new(),
    };
    for (pid, part) in [
        (12, Part::Hidden),
        (20, Part::Hinted),
        (30, Part::None),
        (99, Part::None),
    ] {
        assert_eq!(worker.part(&proc, pid), part, "{pid}");
    }
    // Asked once.
    std::fs::remove_file(proc.join("20/environ")).unwrap();
    assert_eq!(worker.part(&proc, 20), Part::Hinted);
}

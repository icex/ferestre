use super::*;
use crate::paths::Env;

fn games(state: &Path) -> Games {
    let env = Env::from_map([
        ("HOME", "/home/x"),
        ("XDG_STATE_HOME", state.to_str().unwrap()),
    ]);
    Games::of(&Paths::resolve(&env).unwrap())
}

/// A record of a launch by this very process.
fn record(id: &str) -> Record {
    Record {
        id: id.into(),
        product_id: "9NTESTSUSPND".into(),
        name: "Fixture".into(),
        prefix: "/games/fixture/pfx".into(),
        player: None,
        boot: boot_id().unwrap(),
        run: std::process::id(),
        run_started: bar::start_time(Path::new("/proc"), std::process::id()).unwrap(),
        refused: None,
        cgroup: None,
        game: None,
        desktop: None,
        suspended_at: None,
        left_for: None,
        away: 0,
        resumed_at: None,
        moving: false,
        closing: false,
        ended: false,
    }
}

fn saved(games: &Games, record: &Record) {
    drop(games.lock().unwrap());
    games.write(record).unwrap();
}

const ID: &str = "0123456789abcdef";

#[test]
fn a_launch_is_what_its_scope_and_its_process_say() {
    let of = |change: fn(&mut Record)| {
        let mut record = record(ID);
        change(&mut record);
        Game::of(record).state
    };
    assert_eq!(of(|_| {}), State::Starting);
    assert_eq!(of(|r| r.refused = Some("no".into())), State::Running);
    // Its `ferestre run` has gone, another has its pid, or the PC restarted.
    assert_eq!(of(|r| r.run_started += 1), State::Gone);
    assert_eq!(of(|r| r.boot = "other".into()), State::Gone);
    // Its scope has gone.
    let gone = |r: &mut Record| r.cgroup = Some(Path::new(cgroup::ROOT).join(r.unit()));
    assert_eq!(of(gone), State::Gone);
}

#[test]
fn a_record_is_found_by_product_and_only_under_its_own_name() {
    let tmp = tempfile::tempdir().unwrap();
    let games = games(tmp.path());
    assert!(games.all().is_empty());
    saved(&games, &record(ID));
    assert_eq!(games.find("9ntestsuspnd").unwrap().record.id, ID);
    assert!(games.find("9NOTHERGAME1").is_none());
    std::fs::copy(games.file(ID), games.file("fedcba9876543210")).unwrap();
    std::fs::write(games.dir.join("notes.json"), "{}").unwrap();
    assert_eq!(games.all().len(), 1);
    assert!(games.get("../../x").is_none());
}

#[test]
fn a_game_lost_while_suspended_is_told_once() {
    let tmp = tempfile::tempdir().unwrap();
    let games = games(tmp.path());
    let mut lost = record(ID);
    lost.boot = "the one before".into();
    lost.suspended_at = Some(1);
    saved(&games, &lost);
    // Ended by the player, one that was not suspended, and one that runs.
    let mut other = Record {
        id: "1123456789abcdef".into(),
        ended: true,
        ..lost.clone()
    };
    saved(&games, &other);
    other.id = "2123456789abcdef".into();
    (other.ended, other.suspended_at) = (false, None);
    saved(&games, &other);
    saved(&games, &record("3123456789abcdef"));

    assert_eq!(games.tend(), ["Fixture"]);
    assert_eq!(games.tend(), [""; 0]);
    let left: Vec<_> = games.all().into_iter().map(|g| g.record.id).collect();
    assert_eq!(left, ["3123456789abcdef"]);
}

#[test]
fn time_away_adds_up() {
    let mut record = record(ID);
    record.settle();
    assert_eq!(record.away, 0);
    record.suspended_at = Some(unix_seconds() - 90);
    record.settle();
    record.suspended_at = Some(unix_seconds() - 30);
    record.settle();
    assert!((120..125).contains(&record.away), "{}", record.away);
    assert_eq!(record.suspended_at, None);
    assert_eq!(time_text(59), "less than a minute");
    assert_eq!(time_text(20 * 60), "20 min");
    assert_eq!(time_text(3600), "1 h");
    assert_eq!(time_text(3 * 3600 + 5 * 60), "3 h 5 min");
}

#[test]
fn a_game_that_cannot_be_suspended_says_why_and_is_left_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let games = games(tmp.path());
    let fails = |id: &str| {
        let suspended = games.suspend(id, None, || panic!("it was frozen"));
        format!("{:#}", suspended.unwrap_err())
    };
    assert!(fails(ID).contains("no such game"));
    let mut starting = record(ID);
    saved(&games, &starting);
    assert!(fails(ID).contains("still starting"));
    starting.refused = Some("This game uses anti-cheat.".into());
    saved(&games, &starting);
    assert!(fails(ID).contains("anti-cheat"));
    assert_eq!(games.get(ID).unwrap().record.suspended_at, None);
    assert!(games.refuse_change("9NTESTSUSPND").is_ok());
}

/// It would be frozen as it saves, and killed when its time is up.
#[test]
fn a_game_that_was_asked_to_close_is_not_suspended_any_more() {
    let tmp = tempfile::tempdir().unwrap();
    let games = games(tmp.path());
    let other = Record {
        id: "1123456789abcdef".into(),
        prefix: "/games/other/pfx".into(),
        ..record(ID)
    };
    let running = Game {
        record: record(ID),
        state: State::Running,
    };
    assert_eq!(running.refusal(), None);
    let ways: [&dyn Fn(); 2] = [
        &|| games.wake_prefix(Path::new("/games/fixture/pfx/")),
        &|| {
            let (id, games) = (ID.into(), games.clone());
            let launch = Launch {
                unit: String::new(),
                scoped: true,
                games,
                id,
            };
            launch.wake();
        },
    ];
    for stop in ways {
        saved(&games, &record(ID));
        saved(&games, &other);
        stop();
        let mut asked = games.get(ID).unwrap();
        asked.state = State::Running;
        assert_eq!(asked.refusal(), Some("The game is closing."));
        assert!(!games.read(&other.id).unwrap().closing);
    }
}

#[test]
fn the_window_finds_what_the_launch_said_of_a_game_that_ended() {
    let output = |last: &str| vec![":: starting".to_string(), last.into(), "code 44".into()];
    let said = output(&format!("-- {}", after_resume_text("Fixture")));
    assert_eq!(ended_text(&said), Some(&*after_resume_text("Fixture")));
    let said = output(&format!("-- {}", lost_text("Fixture")));
    assert_eq!(ended_text(&said), Some(&*lost_text("Fixture")));
    assert_eq!(ended_text(&output("it ended just after")), None);
}

#[test]
fn ferestre_never_freezes_itself() {
    let error = whole(&[std::process::id()], Path::new("/games/x/pfx")).unwrap_err();
    assert!(error.to_string().contains("Ferestre"));
    assert!(whole(&[], Path::new("/games/x/pfx")).is_err());
}

#[test]
fn only_plasma_on_wayland_can_suspend_for_now() {
    let problem = |vars: &[(&str, &str)]| {
        let env = Env::from_map([("HOME", "/home/x")].iter().chain(vars).copied());
        desktop_problem(&Paths::resolve(&env).unwrap()).is_some()
    };
    let (kde, wayland) = (("XDG_CURRENT_DESKTOP", "KDE"), ("WAYLAND_DISPLAY", "w"));
    assert!(!problem(&[kde, wayland]));
    assert!(problem(&[kde, ("DISPLAY", ":0")]));
    assert!(problem(&[("XDG_CURRENT_DESKTOP", "GNOME"), wayland]));
    assert!(problem(&[kde, wayland, ("GAMESCOPE_WAYLAND_DISPLAY", "g")]));
}

#[test]
fn games_with_anti_cheat_or_a_view_of_their_own_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().join("game");
    std::fs::create_dir_all(game.join("bin")).unwrap();
    let why = |dir: &Path, overlay, set: Option<(&str, &str)>| {
        refusal(dir, "bin/Game.exe", overlay, None, |name| {
            set.filter(|(key, _)| *key == name).map(|(_, v)| v.into())
        })
    };
    assert_eq!(why(&game, false, None), None);
    assert!(why(&game, true, None).unwrap().contains("Steam"));
    let known = refusal(&game, "bin/Game.exe", false, Some("It ends."), |_| None);
    assert_eq!(known.as_deref(), Some("It ends."));
    let view = Some(("FERESTRE_IMAGE_VIEW", "real-path"));
    assert!(why(&game, false, view).unwrap().contains("view"));
    let library = Some((anticheat::LIBRARY_ENV, "eac"));
    assert!(why(&game, false, library).unwrap().contains("anti-cheat"));
    assert!(why(&tmp.path().join("missing"), false, None).is_some());
    // Deeper than any game is known to have it.
    std::fs::create_dir_all(game.join("a/b/c/d/e/f/g/EasyAntiCheat")).unwrap();
    assert!(why(&game, false, None).unwrap().contains("anti-cheat"));
}

#[test]
fn a_game_that_ends_just_after_a_resume_is_told_apart() {
    let tmp = tempfile::tempdir().unwrap();
    let games = games(tmp.path());
    let ended = |resumed_at: Option<u64>, closing: bool| {
        let launch = Launch {
            games: games.clone(),
            id: ID.into(),
            unit: record(ID).unit(),
            scoped: true,
        };
        saved(
            &games,
            &Record {
                resumed_at,
                closing,
                ..record(ID)
            },
        );
        launch.finish()
    };
    let now = unix_seconds();
    assert_eq!(ended(Some(now - 2), false), Ended::AfterResume);
    // Asked to close, long after it went on, or never suspended.
    assert_eq!(ended(Some(now - 2), true), Ended::ByItself);
    assert_eq!(ended(Some(now - 60), false), Ended::ByItself);
    assert_eq!(ended(None, false), Ended::ByItself);
}

#[test]
fn a_process_that_was_killed_is_not_there_though_nobody_took_note() {
    let mut child = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let process = Process::of(child.id()).unwrap();
    assert!(process.is_there());
    let other = Process {
        started: process.started + 1,
        ..process
    };
    assert!(!other.is_there());
    child.kill().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while process.is_there() {
        assert!(Instant::now() < deadline, "a zombie counts as there");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(Process::of(process.pid).is_some(), "it is still a zombie");
    child.wait().unwrap();
    assert!(!process.is_there());
}

#[test]
fn a_launch_that_ends_with_its_desktop_leaves_word_for_the_next() {
    let tmp = tempfile::tempdir().unwrap();
    let games = games(tmp.path());
    let ended = |change: fn(&mut Record)| {
        let mut record = record(ID);
        record.suspended_at = Some(1);
        change(&mut record);
        saved(&games, &record);
        let launch = Launch {
            games: games.clone(),
            id: ID.into(),
            unit: record.unit(),
            scoped: true,
        };
        (launch.finish(), games.get(ID).is_some())
    };
    assert_eq!(ended(|_| {}), (Ended::WhileSuspended, false));
    assert_eq!(ended(|r| r.ended = true), (Ended::ByThePlayer, false));
    assert_eq!(ended(|r| r.suspended_at = None), (Ended::ByItself, false));
    let elsewhere = |r: &mut Record| {
        r.desktop = Some(Process {
            pid: std::process::id(),
            started: 1,
        })
    };
    assert_eq!(ended(elsewhere), (Ended::WithTheDesktop, true));
}

#[test]
fn an_end_says_whether_the_game_has_gone_or_has_no_scope() {
    let tmp = tempfile::tempdir().unwrap();
    let games = games(tmp.path());
    let mut record = record(ID);
    record.refused = Some("This game uses anti-cheat.".into());
    saved(&games, &record);
    let why = |games: &Games| format!("{:#}", games.end(ID).unwrap_err());
    assert!(why(&games).contains("only be asked to close"));
    record.run_started += 1;
    saved(&games, &record);
    assert!(why(&games).contains("has ended"));
}

#[test]
fn a_program_the_game_started_is_not_stopped_with_it() {
    let own = std::process::id();
    let error = own_windows(&[own], Path::new("/games/x/pfx")).unwrap_err();
    assert!(error.to_string().contains("would stop with it"), "{error}");
    assert!(own_windows(&[], Path::new("/games/x/pfx")).is_ok());
}

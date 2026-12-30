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
pub(super) fn record(id: &str) -> Record {
    Record {
        id: id.into(),
        product_id: "9NTESTSUSPND".into(),
        name: "Fixture".into(),
        prefix: "/games/fixture/pfx".into(),
        player: None,
        native: false,
        boot: boot_id().unwrap(),
        run: std::process::id(),
        run_started: bar::start_time(Path::new("/proc"), std::process::id()).unwrap(),
        refused: None,
        cgroup: None,
        socket: None,
        game: None,
        desktop: None,
        parts: Vec::new(),
        start: Start::default(),
        lost: None,
        suspended_at: None,
        left_for: None,
        away: 0,
        resumed_at: None,
        graphics: None,
        room: None,
        kept: None,
        memory: None,
        in_memory: None,
        picture: None,
        moving: false,
        saving: false,
        unchecked: false,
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
fn one_that_the_player_has_ended_stays_so() {
    let dir = tempfile::tempdir().unwrap();
    let games = games(dir.path());
    // Read by whoever resumes it, before the player ends it.
    let old = record(ID);
    let ended = Record {
        ended: true,
        ..record(ID)
    };
    saved(&games, &ended);
    games.write(&old).unwrap();
    assert!(games.is_ended(ID));
    let done = games.not_yet(old, Lost::Damaged.into());
    assert_eq!(done.unwrap_err().to_string(), "Fixture was ended");
}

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
fn a_picture_stays_only_while_its_game_is_suspended() {
    let tmp = tempfile::tempdir().unwrap();
    let games = games(tmp.path());
    let gone = "1123456789abcdef";
    let place = Place::Disk(place::Folder {
        path: tmp.path().join("chosen"),
        drive: Drive::Nvme,
        free: 1 << 40,
        direct: true,
    });
    std::fs::create_dir(tmp.path().join("chosen")).unwrap();
    let write = |id: &str, place: &Place| {
        let file = games.picture_in(id, place).unwrap();
        for file in [cover::unfinished(&file), file.clone()] {
            std::fs::write(file, "a picture").unwrap();
        }
        file
    };
    let has = |file: &PathBuf| file.exists() || cover::unfinished(file).exists();
    let of = |file: &PathBuf| {
        let mut record = record(ID);
        record.picture = Some(file.clone());
        saved(&games, &record);
    };
    // Whoever suspended it was killed, and so was what wrote the picture.
    let file = write(ID, &place);
    assert!(file.starts_with(tmp.path().join("chosen")));
    of(&file);
    assert_eq!(games.picture(ID), Some(file.clone()));
    games.tidy_picture(ID, &file);
    assert!(!has(&file));
    write(ID, &place);
    {
        let _lock = games.lock().unwrap();
        games.tend();
        assert!(has(&file), "it may be about to be suspended");
    }
    games.tend();
    assert!(!has(&file) && games.picture(ID).is_none());
    write(ID, &place);
    of(&file);
    games.settle(games.read(ID).unwrap());
    assert!(!has(&file) && games.picture(ID).is_none());
    write(ID, &place);
    of(&file);
    games.remove(ID);
    assert!(!has(&file));
    // One that no record names any more.
    write(gone, &place);
    games.clear_pictures_in(&tmp.path().join("chosen"));
    assert!(!has(&games.picture_in(gone, &place).unwrap()));
    let own = games.dir.join(format!("ferestre-game-{gone}.picture"));
    std::fs::write(&own, "a picture").unwrap();
    games.tend();
    assert!(!own.exists());
}

#[test]
fn with_memory_only_a_picture_is_on_no_disk() {
    let tmp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let mut games = games(tmp.path());
    let place = Place::Memory(place::InMemory::Chosen);
    games.scripts = tmp.path().into();
    assert_eq!(games.picture_in(ID, &place), None);
    games.scripts = "/dev/shm".into();
    let file = games.picture_in(ID, &place).unwrap();
    assert!(file.starts_with("/dev/shm"));
}

#[test]
fn a_record_is_read_by_the_next_version_and_by_the_one_before() {
    let mut now = record(ID);
    now.picture = Some("/x/y.picture".into());
    now.memory = Some(NormalMemory::Stays("why".into()));
    now.lost = Some(Lost::Damaged);
    let mut json = serde_json::to_value(&now).unwrap();
    let read = |json: &serde_json::Value| serde_json::from_value::<Record>(json.clone()).unwrap();
    // Names that it does not know mean nothing to a version.
    json["of-a-later-one"] = true.into();
    assert_eq!(read(&json), now);
    // What preview 19 wrote.
    let known = [
        "id",
        "product-id",
        "name",
        "prefix",
        "player",
        "boot",
        "run",
        "run-started",
        "refused",
        "cgroup",
        "socket",
        "game",
        "desktop",
        "suspended-at",
        "left-for",
        "away",
        "resumed-at",
        "graphics",
        "moving",
        "closing",
        "ended",
    ];
    let all = json.as_object_mut().unwrap();
    assert!(known.iter().all(|name| all.contains_key(*name)));
    all.retain(|name, _| known.contains(&name.as_str()));
    let before = read(&json);
    assert!(before.memory.is_none() && before.picture.is_none() && before.lost.is_none());
    assert_eq!(before.id, now.id);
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

    let told = Gone {
        name: "Fixture".into(),
        again: None,
    };
    assert_eq!(games.tend(), [told]);
    assert_eq!(games.tend(), []);
    let left: Vec<_> = games.all().into_iter().map(|g| g.record.id).collect();
    assert_eq!(left, ["3123456789abcdef"]);
}

#[test]
fn what_is_freed_is_not_all_on_the_disk() {
    let mut record = record(ID);
    let mut says = |bytes, written| {
        let moved = ferestre_vram::memory::Moved { bytes, written };
        record.memory = Some(NormalMemory::Moved(moved));
        record.memory_texts().join(", ")
    };
    assert_eq!(says(3 * GIB, 3 * GIB), "3.2 GB of memory on the disk");
    let text = says(3 * GIB, GIB);
    assert_eq!(text, "3.2 GB of memory freed, 1.1 GB on the disk");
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
fn a_game_is_being_suspended_before_it_is_frozen() {
    let game = |state| Game {
        record: Record {
            moving: true,
            ..record(ID)
        },
        state,
    };
    assert!(game(State::Running).is_moving() && game(State::Suspended).is_moving());
    assert!(!game(State::Gone).is_moving());
    let why = game(State::Running).refusal().map(str::to_string);
    assert_eq!(why.as_deref(), Some("The game is being suspended."));
}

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
                room: Vec::new(),
                has_closed: Arc::default(),
                had_session: true,
                has_session: || true,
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
    let ended_with = |failed, stopped, resumed_at: Option<u64>, closing: bool| {
        let launch = Launch {
            games: games.clone(),
            id: ID.into(),
            unit: record(ID).unit(),
            scoped: true,
            room: Vec::new(),
            has_closed: Arc::default(),
            had_session: true,
            has_session: || true,
        };
        saved(
            &games,
            &Record {
                resumed_at,
                closing,
                ..record(ID)
            },
        );
        launch.finish(failed, stopped)
    };
    let ended = |resumed_at, closing| ended_with(false, false, resumed_at, closing);
    let now = unix_seconds();
    // A crash is what it is started again for, and not one that comes later.
    let crashed = ended_with(true, false, Some(now - 2), false);
    assert_eq!(crashed, Ended::Lost(Lost::Crashed));
    let crashed = ended_with(true, false, Some(now - 60), false);
    assert_eq!(crashed, Ended::ByItself);
    // Only what started it has crashed.
    let lives = Record {
        resumed_at: Some(now - 2),
        game: Process::of(std::process::id()),
        ..record(ID)
    };
    saved(&games, &lives);
    let launch = Launch {
        games: games.clone(),
        id: ID.into(),
        unit: lives.unit(),
        scoped: true,
        room: Vec::new(),
        has_closed: Arc::default(),
        had_session: true,
        has_session: || true,
    };
    assert_eq!(launch.finish(true, false), Ended::AfterResume);
    // Its window had closed before, or the session ends.
    let ended_as = |has_closed: bool, has_session| {
        saved(
            &games,
            &Record {
                resumed_at: Some(now - 2),
                ..record(ID)
            },
        );
        let launch = Launch {
            games: games.clone(),
            id: ID.into(),
            unit: lives.unit(),
            scoped: true,
            room: Vec::new(),
            has_closed: Arc::new(has_closed.into()),
            had_session: true,
            has_session,
        };
        launch.finish(true, false)
    };
    assert_eq!(ended_as(false, || true), Ended::Lost(Lost::Crashed));
    assert_eq!(ended_as(true, || true), Ended::AfterResume);
    assert_eq!(ended_as(false, || false), Ended::AfterResume);
    // The player stopped it, or asked it to close.
    let stopped = ended_with(true, true, Some(now - 2), false);
    assert_eq!(stopped, Ended::AfterResume);
    let closed = ended_with(true, false, Some(now - 2), true);
    assert_eq!(closed, Ended::ByItself);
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
    let launch = Record {
        run: process.pid,
        run_started: process.started,
        ..record(ID)
    };
    assert!(launch.is_attended());
    child.kill().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while process.is_there() {
        assert!(Instant::now() < deadline, "a zombie counts as there");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(Process::of(process.pid).is_some(), "it is still a zombie");
    assert!(!launch.is_attended());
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
            room: Vec::new(),
            has_closed: Arc::default(),
            had_session: true,
            has_session: || true,
        };
        (launch.finish(true, false), games.get(ID).is_some())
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
    // Found to be lost as it was resumed, but not if the player ended it as well.
    let lost = |r: &mut Record| r.lost = Some(Lost::Damaged);
    assert_eq!(ended(lost), (Ended::Lost(Lost::Damaged), false));
    let both = |r: &mut Record| (r.lost, r.ended) = (Some(Lost::Damaged), true);
    assert_eq!(ended(both), (Ended::ByThePlayer, false));
}

#[test]
fn a_game_that_ends_while_somebody_resumes_it_is_started_again() {
    let tmp = tempfile::tempdir().unwrap();
    let games = games(tmp.path());
    let suspended = Record {
        suspended_at: Some(1),
        ..record(ID)
    };
    saved(&games, &suspended);
    let launch = Launch {
        games: games.clone(),
        id: ID.into(),
        unit: suspended.unit(),
        scoped: true,
        room: Vec::new(),
        has_closed: Arc::default(),
        had_session: true,
        has_session: || true,
    };
    let mark = running::try_lock(&games.mark(ID)).unwrap().unwrap();
    assert_eq!(launch.finish(true, false), Ended::Lost(Lost::PartEnded));
    drop(mark);
    // Whoever resumes it finds no record: the launch, this process, starts it.
    let done = games.resume(&suspended).unwrap();
    let Resumed::Again(again) = done else {
        panic!("{done:?}")
    };
    assert_eq!(again.lost, Lost::PartEnded);
    // It has ended for good with its launch, and may have been ended by the player.
    let mut gone = suspended.clone();
    gone.run_started += 1;
    let why = games.resume(&gone).unwrap_err().to_string();
    assert_eq!(why, "Fixture has ended");
}

#[test]
fn only_what_does_not_pass_makes_a_game_start_again() {
    let of = |error| why_lost(&record(ID), &error);
    let broken = anyhow::Error::new(Broken::Damaged).context("buffer 7");
    assert_eq!(of(broken), Some(Lost::Damaged));
    assert_eq!(of(Lost::LaunchEnded.into()), Some(Lost::LaunchEnded));
    // This one's scope has gone, which nothing brings back.
    let passes = || anyhow::anyhow!("the game needs 900 MB of free memory to go on");
    assert_eq!(of(passes()), Some(Lost::PartEnded));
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

#[test]
fn only_what_a_crash_ends_with_is_taken_for_one() {
    // An access violation as Linux has it, and SIGSEGV as a shell and Python say it.
    let of_windows = 0xc000_0005_u32 as u8;
    assert!([of_windows, 128 + 11, 11_u8.wrapping_neg()]
        .iter()
        .all(|code| CRASHES.contains(code)));
    // Success, what games end with when they are closed, and an end that was asked for.
    assert!([0, 1, 2, 255, 128 + 15, 128 + 2]
        .iter()
        .all(|code| !CRASHES.contains(code)));
}

/// Another thread of ours may trace it, and waits for what it does.
#[test]
fn only_a_process_that_has_ended_is_waited_for() {
    let mut child = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let pid = child.id() as i32;
    let traced = |request, data: usize| {
        // Safety: a child of ours, and no request that takes an address of ours.
        let done = unsafe { libc::ptrace(request, pid, 0usize, data) };
        assert_eq!(done, 0, "{}", std::io::Error::last_os_error());
    };
    traced(libc::PTRACE_SEIZE, 0);
    traced(libc::PTRACE_INTERRUPT, 0);
    while Process::state(child.id()) != Some('t') {
        std::thread::sleep(Duration::from_millis(5));
    }
    let other = child.id();
    std::thread::spawn(move || take_note_of_end(other))
        .join()
        .unwrap();
    let mut status = 0;
    // Safety: it only writes to `status`.
    let news = unsafe { libc::waitpid(pid, &mut status, libc::__WALL | libc::WNOHANG) };
    assert!(news == pid && libc::WIFSTOPPED(status), "it was taken");
    traced(libc::PTRACE_DETACH, 0);
    child.kill().unwrap();
    while is_process_there(other) {
        std::thread::sleep(Duration::from_millis(5));
    }
    take_note_of_end(other);
    assert_eq!(Process::state(other), None, "it is still a zombie");
    assert!(child.wait().is_err(), "nothing is left to wait for");
}

#[test]
fn a_wine_tool_leaves_the_games_of_its_prefix_alone() {
    let game = |state| Game {
        record: record(ID),
        state,
    };
    let refusal = |state, prefix: &str| {
        crate::wine_tools::refusal(&[game(state)], Path::new(prefix), "Another")
    };
    let of = |state| refusal(state, "/games/fixture").unwrap_or_default();
    assert!(of(State::Suspended).starts_with("Fixture is suspended"));
    assert!(of(State::Running).starts_with("Fixture is running"));
    assert_eq!(of(State::Gone), "");
    assert_eq!(refusal(State::Suspended, "/games/other"), None);
}

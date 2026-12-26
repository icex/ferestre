use super::*;
use serde_json::json;
use std::sync::mpsc::Receiver;

const PLAYER: &str = "0123456789abcdef0123456789abcdef";
const KNOWS: &str = r#""store-player-accounts","achievements-v1""#;
/// For what has to come. A busy machine takes its time.
const PATIENCE: Duration = Duration::from_secs(60);

/// A folder with the fake client in it (`tests/fixtures/fake-social-client.sh`).
struct Client(tempfile::TempDir);

impl Client {
    fn new() -> Client {
        let client = Client(tempfile::tempdir().unwrap());
        let program = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/fake-social-client.sh"
        );
        std::os::unix::fs::symlink(program, client.program()).unwrap();
        client.set("capabilities", KNOWS);
        client.set("list", &list(false));
        client.set("watch", "{\"schema\":1,\"event\":\"baseline\"}\n");
        client
    }

    fn program(&self) -> PathBuf {
        self.0.path().join("client")
    }

    fn set(&self, name: &str, text: &str) {
        // By rename, so the client never reads half a file.
        let new = self.0.path().join("new");
        std::fs::write(&new, text).unwrap();
        std::fs::rename(new, self.0.path().join(name)).unwrap();
    }

    fn add_to_watch(&self, line: &str) {
        use std::io::Write;
        let path = self.0.path().join("watch");
        let mut file = std::fs::File::options().append(true).open(path).unwrap();
        writeln!(file, "{line}").unwrap();
    }

    fn calls(&self, part: &str) -> usize {
        let calls = std::fs::read_to_string(self.0.path().join("calls")).unwrap_or_default();
        calls.lines().filter(|line| line.contains(part)).count()
    }

    fn config(&self) -> Config {
        Config {
            client: self.program(),
            player: Some(PLAYER.into()),
            title_id: Some("1805377176".into()),
            cache: self.0.path().join("cache"),
            language: None,
        }
    }

    /// As the next process would: it remembers nothing of this one.
    fn next(&self) -> Client {
        let next = Client::new();
        let cache = next.0.path().join("cache");
        std::os::unix::fs::symlink(self.0.path().join("cache"), cache).unwrap();
        next
    }

    /// What is on the disk for the Player.
    fn saved(&self) -> Vec<String> {
        let dir = saved::dir(&self.config().cache, PLAYER);
        let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
        let mut names: Vec<String> = files
            .map(|file| file.file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn start(&self) -> Session {
        self.start_as(self.config(), Duration::from_millis(10))
    }

    fn start_as(&self, config: Config, second: Duration) -> Session {
        self.start_with(config, second, |_| Err(Miss::Gone))
    }

    fn start_with(&self, config: Config, second: Duration, fetch: Fetch) -> Session {
        let (sender, updates) = mpsc::channel();
        let timing = Timing {
            second,
            answer: Duration::from_secs(10),
            stop: Duration::from_secs(5),
        };
        let send = move |update| {
            let _ = sender.send(update);
        };
        let social = Social::start_with(config, timing, fetch, Box::new(send)).unwrap();
        Session { social, updates }
    }
}

struct Session {
    social: Social,
    updates: Receiver<Update>,
}

impl Session {
    /// The first thing `pick` finds in the updates to come.
    fn wait<T>(&self, what: &str, mut pick: impl FnMut(&Update) -> Option<T>) -> T {
        let end = Instant::now() + PATIENCE;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match self.updates.recv_timeout(left) {
                Ok(update) => {
                    if let Some(found) = pick(&update) {
                        return found;
                    }
                }
                Err(_) => panic!("never came: {what}"),
            }
        }
    }

    fn achievements(
        &self,
        what: &str,
        done: impl Fn(&AchievementsState) -> bool,
    ) -> AchievementsState {
        self.wait(what, |update| match update {
            Update::Achievements(state) if done(state) => Some(state.clone()),
            _ => None,
        })
    }

    /// The list, as it is read when the game starts.
    fn first_list(&self) {
        self.achievements("the first list", |s| s.status != Status::Loading);
    }

    /// Forget what came so far.
    fn drain(&self) {
        self.updates.try_iter().for_each(drop);
    }

    fn picture(&self, what: &str) -> Option<PathBuf> {
        self.wait(what, |update| match update {
            Update::Picture { path, .. } => Some(path.clone()),
            _ => None,
        })
    }

    fn show_achievements(&self, shown: bool) {
        self.social.send(SocialCommand::ShowAchievements(shown));
    }

    fn finish(self) -> Vec<Update> {
        self.social.finish();
        self.updates.try_iter().collect()
    }
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < end, "never came: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn achievement(id: &str, unlocked: bool) -> Value {
    json!({"id": id, "name": "First", "description": "Begin", "gamerscore": 10,
           "icon": "https://pictures.example.com/2", "secret": false, "unlocked": unlocked})
}

fn list(unlocked: bool) -> String {
    json!({
        "schema": 1, "command": "achievements", "status": "ok", "title_id": 1805377176,
        "total": 3, "unlocked": u8::from(unlocked), "truncated": false,
        "gamerscore": {"earned": if unlocked { 10 } else { 0 }, "possible": 60},
        "achievements": [
            achievement("1", unlocked),
            {"id": "2", "name": "Ha\u{202e}lf\n", "gamerscore": 20, "secret": false,
             "unlocked": false, "xuid": "2533274800000001",
             "progress": {"percent": 40, "current": "2", "target": "5"}},
            {"id": "3", "gamerscore": 30, "secret": true, "unlocked": false},
            {"id": ["not text"]},
        ],
    })
    .to_string()
}

fn error(command: &str, code: &str, retry_after: Option<u64>) -> String {
    let mut error = json!({"schema": 1, "command": command, "status": "error", "code": code});
    if let Some(seconds) = retry_after {
        error["retry_after"] = seconds.into();
    }
    error.to_string()
}

#[test]
fn the_list_is_read_once_when_the_game_starts() {
    let client = Client::new();
    let session = client.start();
    let state = session.achievements("the list", |_| true);
    // Its widget is hidden: 120 of the test's seconds are 1.2 s.
    std::thread::sleep(Duration::from_millis(1700));
    assert_eq!(client.calls("achievements list"), 1);
    assert_eq!(client.calls("achievements watch"), 1);

    assert_eq!(state.status, Status::Ready);
    assert_eq!(state.items.len(), 3, "one odd entry cost the rest");
    assert_eq!((state.unlocked, state.gamerscore.possible), (0, 60));
    assert_eq!(state.items[1].name.as_deref(), Some("Half"));
    assert_eq!(state.items[1].progress.as_ref().unwrap().percent, 40);
    assert_eq!(state.items[2].name, None);
    assert!(state.as_of.is_some() && !state.stale && state.failure.is_none());

    let calls = std::fs::read_to_string(client.0.path().join("calls")).unwrap();
    assert!(calls.contains(&format!(
        "--profile {PLAYER} achievements list --json --title-id 1805377176\n"
    )));
    session.finish();

    let client = Client::new();
    client.set("list", "hang");
    let session = client.start();
    session.show_achievements(true);
    let state = session.achievements("loading", |_| true);
    assert_eq!((state.status, state.stale), (Status::Loading, false));
    session.finish();
}

#[test]
fn a_first_read_that_fails_is_tried_again_but_not_for_ever() {
    // The waits are 30, 60, 120 and 240 of these seconds.
    let second = Duration::from_millis(1);
    let client = Client::new();
    client.set("list", &error("achievements", "network", None));
    let session = client.start_as(client.config(), second);
    wait_for("the last try", || client.calls("achievements list") == 5);
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(client.calls("achievements list"), 5);
    session.show_achievements(true);
    wait_for("another try", || client.calls("achievements list") > 5);
    session.finish();

    let client = Client::new();
    client.set("list", &error("achievements", "forbidden", None));
    let session = client.start_as(client.config(), second);
    session.first_list();
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(client.calls("achievements list"), 1, "it takes a person");
    session.finish();
}

#[test]
fn the_list_is_read_again_only_while_shown_and_not_too_soon() {
    let client = Client::new();
    let started = Instant::now();
    let session = client.start();
    session.first_list();
    // 120 of the test's seconds are 1.2 s.
    session.show_achievements(true);
    let first = session.achievements("the same list", |s| s.status == Status::Ready);
    wait_for("the next", || client.calls("achievements list") == 2);
    assert!(started.elapsed() >= Duration::from_millis(1200), "too soon");
    session.achievements("its answer", |s| s.as_of > first.as_of);
    session.show_achievements(false);
    // Opening it again at once does not ask sooner.
    session.show_achievements(true);
    session.show_achievements(false);
    std::thread::sleep(Duration::from_millis(2800));
    assert_eq!(client.calls("achievements list"), 2, "asked while hidden");
    session.drain();
    session.show_achievements(true);
    let old = session.achievements("what it had", |_| true);
    assert!(old.stale && old.items.len() == 3, "{old:?}");
    session.achievements("a fresh list", |s| !s.stale);
    session.finish();
}

#[test]
fn every_failure_has_its_own_state() {
    for (code, retry_after, failure, status) in [
        ("signed-out", None, Failure::SignedOut, Status::SignInNeeded),
        (
            "sign-in-expired",
            None,
            Failure::SignInExpired,
            Status::SignInNeeded,
        ),
        (
            "sign-in-failed",
            None,
            Failure::SignInFailed,
            Status::Offline,
        ),
        ("unauthorized", None, Failure::Unauthorized, Status::Refused),
        ("forbidden", None, Failure::Forbidden, Status::Refused),
        ("network", None, Failure::Network, Status::Offline),
        ("timeout", None, Failure::Timeout, Status::Offline),
        (
            "throttled",
            Some(500),
            Failure::Throttled,
            Status::Throttled { retry_after_s: 500 },
        ),
        (
            "unavailable",
            Some(500),
            Failure::Unavailable,
            Status::Offline,
        ),
        ("refused", None, Failure::Refused, Status::Refused),
        ("bad-response", None, Failure::BadResponse, Status::Refused),
        ("from-the-future", None, Failure::Unknown, Status::Offline),
        ("client-too-old", None, Failure::Unknown, Status::Offline),
    ] {
        let client = Client::new();
        client.set("list", &error("achievements", code, retry_after));
        let session = client.start_as(client.config(), Duration::from_secs(1));
        assert!(!failure.message().is_empty());
        session.show_achievements(true);
        let state = session.achievements(code, |s| s.failure.is_some());
        assert_eq!(
            (state.failure, state.status),
            (Some(failure), status),
            "{code}"
        );
        session.finish();
        assert_eq!(client.calls("achievements list"), 1, "{code}");
    }
}

#[test]
fn an_answer_that_makes_no_sense_is_a_bad_response() {
    for text in [
        "",
        "not json",
        r#"{"schema":2,"command":"achievements","status":"ok","achievements":[]}"#,
        r#"{"schema":1,"command":"friends","status":"ok","achievements":[]}"#,
        r#"{"schema":1,"command":"achievements","status":"ok"}"#,
    ] {
        let client = Client::new();
        client.set("list", text);
        let session = client.start();
        session.show_achievements(true);
        let state = session.achievements(text, |s| s.failure.is_some());
        assert_eq!(state.failure, Some(Failure::BadResponse), "{text}");
        session.finish();
    }
}

#[test]
fn a_wait_xbox_asks_for_is_kept_across_closing_and_other_games() {
    let client = Client::new();
    client.set("list", &error("achievements", "throttled", Some(100)));
    // 100 of these seconds are 3 s.
    let second = Duration::from_millis(30);
    let started = Instant::now();
    let session = client.start_as(client.config(), second);
    let throttled = |s: &AchievementsState| matches!(s.status, Status::Throttled { .. });
    session.achievements("throttled", throttled);
    client.set("list", &list(false));
    std::thread::sleep(Duration::from_millis(900));
    session.show_achievements(false);
    session.show_achievements(true);
    let state = session.achievements("the wait that is left", throttled);
    let Status::Throttled { retry_after_s } = state.status else {
        unreachable!()
    };
    assert!((1..=70).contains(&retry_after_s), "{retry_after_s}");

    // Another game of the same Player.
    let other = client.start_as(client.config(), second);
    other.show_achievements(true);
    other.achievements("the other game's wait", throttled);
    assert_eq!(client.calls("achievements list"), 1);
    for game in [&session, &other] {
        game.achievements("the list", |s| s.status == Status::Ready);
        assert!(started.elapsed() >= Duration::from_secs(3), "too soon");
    }
    session.finish();
    other.finish();
}

#[test]
fn a_wait_for_achievements_is_kept_for_the_next_game() {
    let throttled = |s: &AchievementsState| matches!(s.status, Status::Throttled { .. });
    let client = Client::new();
    client.set("list", &error("achievements", "throttled", Some(600)));
    let shown = Instant::now();
    let session = client.start();
    session.achievements("throttled", throttled);
    session.finish();
    client.set("list", &list(false));

    let session = client.start();
    session.show_achievements(true);
    let state = session.achievements("the wait that is left", throttled);
    assert_eq!(state.failure, Some(Failure::Throttled));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(client.calls("achievements list"), 1, "asked too soon");
    assert_eq!(client.calls("achievements watch"), 1, "watched too soon");
    session.achievements("the list", |s| s.status == Status::Ready);
    assert!(shown.elapsed() >= Duration::from_secs(6), "too soon");
    session.achievements("the watch", |s| s.watching);
    session.finish();
}

#[test]
fn a_wait_the_watch_was_given_holds_for_the_list() {
    for (reason, waits) in [
        ("throttled", true),
        ("unavailable", true),
        ("network", false),
    ] {
        let client = Client::new();
        // One that is not tried again until somebody looks.
        client.set("list", &error("achievements", "forbidden", None));
        let session = client.start();
        let forbidden = Some(Failure::Forbidden);
        session.achievements("the first read", |s| s.failure == forbidden);
        client.set("list", &list(false));
        let started = Instant::now();
        let retrying = json!({"event": "retrying", "reason": reason, "in": 200});
        client.add_to_watch(&retrying.to_string());
        // What follows it shows that it was read.
        let next = json!({"event": "unlocked", "achievement": achievement("9", true)});
        client.add_to_watch(&next.to_string());
        session.wait("the next line", |update| {
            matches!(update, Update::Unlocked(_)).then_some(())
        });
        session.show_achievements(true);
        let state = session.achievements("an answer", |s| s.failure != forbidden);
        if waits {
            assert_eq!(state.failure, Some(Failure::parse(reason)));
            assert_eq!(client.calls("achievements list"), 1, "{reason}");
            session.achievements("the list", |s| s.status == Status::Ready);
            let waited = started.elapsed();
            assert!(waited >= Duration::from_secs(2), "{reason}: {waited:?}");
        } else {
            assert_eq!(state.status, Status::Ready, "{reason}");
        }
        session.finish();
    }
}

#[test]
fn a_failure_keeps_the_last_list_but_a_sign_out_does_not() {
    let client = Client::new();
    let session = client.start();
    session.show_achievements(true);
    session.achievements("the list", |s| s.status == Status::Ready);
    client.set("list", &error("achievements", "network", None));
    let state = session.achievements("offline", |s| s.status == Status::Offline);
    assert!(state.stale && state.items.len() == 3 && state.as_of.is_some());

    client.set("list", &error("achievements", "signed-out", None));
    let state = session.achievements("signed out", |s| s.status == Status::SignInNeeded);
    assert!(state.items.is_empty() && state.as_of.is_none());
    let calls = client.calls("achievements list");
    client.set("list", &list(false));
    std::thread::sleep(Duration::from_millis(700));
    let after = client.calls("achievements list");
    assert_eq!(after, calls, "asked again by itself");
    // Closing it, signing in and opening it again is what helps.
    session.show_achievements(false);
    session.show_achievements(true);
    session.achievements("the list again", |s| s.status == Status::Ready);
    session.finish();
}

#[test]
fn an_old_client_is_told_by_what_it_lists() {
    let old = Failure::ClientTooOld;
    for capabilities in [None, Some(r#""store-player-accounts","presence-v1""#)] {
        let client = Client::new();
        match capabilities {
            Some(names) => client.set("capabilities", names),
            None => std::fs::remove_file(client.0.path().join("capabilities")).unwrap(),
        }
        let session = client.start();
        // With nobody looking: the widget can be left out from the start.
        session.achievements("too old", |s| s.status == Status::TooOld);
        session.show_achievements(true);
        let state = session.achievements("too old", |s| s.failure.is_some());
        assert_eq!((state.status, state.failure), (Status::TooOld, Some(old)));
        session.finish();
        assert_eq!(client.calls("--profile"), 0, "asked for what it cannot do");
    }
}

#[test]
fn trying_again_cuts_only_our_own_wait_short() {
    let client = Client::new();
    client.set("list", &error("achievements", "network", None));
    // The wait after a failure is 30 of these seconds, or 6 s. By hand it is 1 s
    // after the last request.
    let started = Instant::now();
    let session = client.start_as(client.config(), Duration::from_millis(200));
    session.show_achievements(true);
    // The watch says something of its own, once.
    session.achievements("offline", |s| s.status == Status::Offline && s.watching);
    client.set("list", &list(false));
    for _ in 0..3 {
        session.social.send(SocialCommand::RefreshAchievements);
    }
    let state = session.achievements("an answer at once", |_| true);
    assert_eq!((state.status, state.failure), (Status::Loading, None));
    session.achievements("the list", |s| s.status == Status::Ready);
    let waited = started.elapsed();
    assert!(waited >= Duration::from_secs(1), "too soon: {waited:?}");
    assert!(waited < Duration::from_secs(5), "too late: {waited:?}");
    // Neither does it read a fresh list again.
    session.social.send(SocialCommand::RefreshAchievements);
    session.achievements("the same list", |s| s.status == Status::Ready);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(client.calls("achievements list"), 2);
    session.finish();
}

#[test]
fn trying_again_keeps_a_wait_xbox_asked_for() {
    // 100 of these seconds are 3 s.
    let second = Duration::from_millis(30);
    for failure in [Failure::Throttled, Failure::Unavailable] {
        let client = Client::new();
        let code = serde_json::to_value(failure).unwrap();
        let answer = error("achievements", code.as_str().unwrap(), Some(100));
        client.set("list", &answer);
        let started = Instant::now();
        let session = client.start_as(client.config(), second);
        session.show_achievements(true);
        session.achievements("the failure", |s| s.failure == Some(failure));
        client.set("list", &list(false));
        std::thread::sleep(Duration::from_millis(600));
        session.drain();
        session.social.send(SocialCommand::RefreshAchievements);
        let state = session.achievements("the wait that is left", |_| true);
        assert_eq!(state.failure, Some(failure));
        if let Status::Throttled { retry_after_s } = state.status {
            assert!((1..=80).contains(&retry_after_s), "{retry_after_s}");
        }

        // Another game of the same Player has not asked itself.
        let other = client.start_as(client.config(), second);
        other.show_achievements(true);
        other.social.send(SocialCommand::RefreshAchievements);
        other.achievements("the other game's wait", |s| s.failure == Some(failure));
        assert_eq!(client.calls("achievements list"), 1);
        session.achievements("the list", |s| s.status == Status::Ready);
        assert!(started.elapsed() >= Duration::from_secs(3), "too soon");
        session.finish();
        other.finish();
    }
}

#[test]
fn trying_again_looks_for_a_newer_client() {
    // Nothing that is waited for here would come in time by itself.
    let second = Duration::from_secs(1);
    let client = Client::new();
    client.set("capabilities", r#""presence-v1""#);
    let session = client.start_as(client.config(), second);
    session.show_achievements(true);
    session.achievements("too old", |s| s.status == Status::TooOld);
    client.set("capabilities", KNOWS);
    session.social.send(SocialCommand::RefreshAchievements);
    session.achievements("loading", |s| s.status == Status::Loading);
    session.achievements("the list", |s| s.status == Status::Ready);
    // Unlocks are reported from now on.
    wait_for("the watch", || client.calls("achievements watch") == 1);
    session.finish();
    assert_eq!(client.calls("achievements watch"), 1);

    let client = Client::new();
    client.set("capabilities", "locked");
    let session = client.start_as(client.config(), second);
    session.show_achievements(true);
    let locked = Some(Failure::SignInFailed);
    session.achievements("locked", |s| s.failure == locked);
    client.set("capabilities", KNOWS);
    session.social.send(SocialCommand::RefreshAchievements);
    session.achievements("the list once it is unlocked", |s| {
        s.status == Status::Ready
    });
    session.finish();
}

#[test]
fn trying_again_without_a_player_or_a_title_changes_nothing() {
    let client = Client::new();
    let without_player = Config {
        player: None,
        ..client.config()
    };
    let without_title = Config {
        title_id: None,
        ..client.config()
    };
    for (config, failure) in [
        (without_player, Failure::NoPlayer),
        (without_title, Failure::NoTitle),
    ] {
        let session = client.start_as(config, Duration::from_millis(10));
        session.social.send(SocialCommand::RefreshAchievements);
        let state = session.achievements("why there is none", |_| true);
        assert_eq!(state.failure, Some(failure));
        session.finish();
        assert_eq!(client.calls("achievements"), 0);
    }
}

#[test]
fn the_player_is_called_what_the_client_calls_them() {
    let client = Client::new();
    let other = r#"{"id":"ffffffffffffffffffffffffffffffff","label":"Somebody Else"}"#;
    let own = format!(r#"{{"id":"{PLAYER}","label":" Synthetic\u202e Player\n"}}"#);
    client.set("profiles", &format!(r#"{{"id":7}},{other},{own}"#));
    let session = client.start();
    let name = session.wait("the name", |update| match update {
        Update::Player(name) => Some(name.clone()),
        _ => None,
    });
    assert_eq!(name, "Synthetic Player");
    // The odd entry above cost nothing.
    wait_for("the watch", || client.calls("achievements watch") == 1);
    session.finish();

    let client = Client::new();
    client.set("profiles", other);
    let session = client.start();
    wait_for("the watch", || client.calls("achievements watch") == 1);
    let updates = session.finish();
    let named = updates.iter().any(|u| matches!(u, Update::Player(_)));
    assert!(!named, "{updates:?}");
}

#[test]
fn a_locked_keyring_or_a_missing_client_is_not_an_old_client() {
    let client = Client::new();
    client.set("capabilities", "locked");
    let session = client.start();
    session.show_achievements(true);
    let state = session.achievements("locked", |s| s.failure.is_some());
    assert_eq!(state.failure, Some(Failure::SignInFailed));
    client.set("capabilities", KNOWS);
    session.achievements("the list once it is unlocked", |s| {
        s.status == Status::Ready
    });
    session.finish();

    let config = Config {
        client: "/nonexistent/client".into(),
        ..client.config()
    };
    let session = client.start_as(config, Duration::from_millis(10));
    session.show_achievements(true);
    let state = session.achievements("missing", |s| s.failure.is_some());
    assert_eq!(state.failure, Some(Failure::ClientMissing));
    session.finish();
}

#[test]
fn a_client_that_was_being_replaced_is_found_again() {
    let missing = |s: &AchievementsState| s.failure == Some(Failure::ClientMissing);
    let client = Client::new();
    let away = client.0.path().join("away");
    std::fs::rename(client.program(), &away).unwrap();
    let session = client.start();
    session.show_achievements(true);
    session.achievements("missing", missing);
    session.show_achievements(false);
    std::fs::rename(&away, client.program()).unwrap();
    // Without anyone opening the widget, so that unlocks are reported.
    wait_for("the watch", || client.calls("achievements watch") == 1);
    session.show_achievements(true);
    session.achievements("the list", |s| s.status == Status::Ready);
    session.finish();

    // And at once when the widget is opened, however long the wait is.
    let client = Client::new();
    let away = client.0.path().join("away");
    std::fs::rename(client.program(), &away).unwrap();
    let session = client.start_as(client.config(), Duration::from_millis(500));
    session.show_achievements(true);
    session.achievements("missing", missing);
    std::fs::rename(&away, client.program()).unwrap();
    session.show_achievements(false);
    session.show_achievements(true);
    // 30 of these seconds would be 15 s.
    session.achievements("the list", |s| s.status == Status::Ready);
    session.finish();
}

#[test]
fn without_a_player_or_a_title_nothing_is_asked() {
    let client = Client::new();
    let config = Config {
        player: None,
        ..client.config()
    };
    let session = client.start_as(config, Duration::from_millis(10));
    session.show_achievements(true);
    let state = session.achievements("no Player", |s| s.failure.is_some());
    assert_eq!(state.failure, Some(Failure::NoPlayer));
    assert_eq!(session.finish(), [Update::Finished]);
    assert_eq!(client.calls(""), 0);

    let config = Config {
        title_id: None,
        ..client.config()
    };
    let session = client.start_as(config, Duration::from_millis(10));
    session.show_achievements(true);
    let state = session.achievements("no title", |s| s.failure.is_some());
    assert_eq!(
        (state.failure, state.status),
        (Some(Failure::NoTitle), Status::Refused)
    );
    // Only who the Player is.
    wait_for("the question", || client.calls("account-profiles") == 1);
    session.finish();
    assert_eq!(client.calls("achievements"), 0);
}

#[test]
fn an_unlock_is_reported_at_once_and_the_list_follows() {
    let client = Client::new();
    let session = client.start();
    session.show_achievements(true);
    session.achievements("the list", |s| s.status == Status::Ready && s.watching);
    client.set("list", &list(true));
    let event = json!({"event": "unlocked", "achievement": achievement("1", true)});
    client.add_to_watch(&event.to_string());
    let unlocked = session.wait("the unlock", |update| match update {
        Update::Unlocked(unlocked) => Some(unlocked.achievement.clone()),
        _ => None,
    });
    assert_eq!((unlocked.id.as_str(), unlocked.unlocked), ("1", true));
    let state = session.achievements("the entry", |_| true);
    assert!(state.items[0].unlocked);
    assert_eq!((state.unlocked, state.gamerscore.earned), (1, 10));
    wait_for("a new list", || client.calls("achievements list") == 2);
    session.finish();
}

#[test]
fn a_list_read_before_an_unlock_does_not_undo_it() {
    let client = Client::new();
    client.set("list-wait", "0.7");
    let session = client.start_as(client.config(), Duration::from_millis(100));
    session.show_achievements(true);
    session.achievements("the list", |s| s.status == Status::Ready && s.watching);
    // The first unlock has the list read again.
    let unlock = |id: &str| {
        let event = json!({"event": "unlocked", "achievement": achievement(id, true)});
        client.add_to_watch(&event.to_string());
    };
    unlock("2");
    wait_for("the second read", || client.calls("achievements list") == 2);
    std::thread::sleep(Duration::from_millis(200));
    // The answer under way has neither.
    unlock("1");
    let both = |s: &AchievementsState| s.items[0].unlocked && s.items[1].unlocked;
    session.achievements("both", both);
    let state = session.achievements("the older answer", |_| true);
    assert!(both(&state), "{state:?}");
    assert_eq!((state.unlocked, state.gamerscore.earned), (2, 20));
    // 15 of the test's seconds after the last read, not 120.
    let answered = Instant::now();
    wait_for("the third read", || client.calls("achievements list") == 3);
    assert!(answered.elapsed() < Duration::from_secs(3), "too late");
    session.finish();
}

#[test]
fn stopping_waits_for_the_last_unlock() {
    let client = Client::new();
    let last = json!({"event": "unlocked", "achievement": achievement("1", true)});
    client.set("last", &format!("{last}\n"));
    let session = client.start();
    let is_list = |u: &Update| matches!(u, Update::Achievements(_));
    wait_for("the watch", || client.calls("achievements watch") == 1);
    let mut updates = session.finish();
    updates.retain(|update| !is_list(update));
    assert!(
        matches!(&updates[..], [Update::Unlocked(_), Update::Finished]),
        "{updates:?}"
    );
    assert_eq!(client.calls("stopped"), 1, "it was killed");

    // Dropping it does the same without waiting for it.
    let client = Client::new();
    client.set("last", &format!("{last}\n"));
    let Session { social, updates } = client.start();
    wait_for("the watch", || client.calls("achievements watch") == 1);
    drop(social);
    let updates: Vec<Update> = updates.iter().filter(|update| !is_list(update)).collect();
    assert!(matches!(
        &updates[..],
        [Update::Unlocked(_), Update::Finished]
    ));
}

#[test]
fn a_watch_that_does_not_stop_is_ended() {
    let client = Client::new();
    client.set("hang-on-stop", "");
    let (sender, updates) = mpsc::channel();
    let timing = Timing {
        second: Duration::from_millis(10),
        answer: Duration::from_secs(10),
        stop: Duration::from_millis(300),
    };
    let send = move |update| {
        let _ = sender.send(update);
    };
    let config = client.config();
    let fetch: Fetch = |_| Err(Miss::Gone);
    let social = Social::start_with(config, timing, fetch, Box::new(send)).unwrap();
    wait_for("the watch", || client.calls("achievements watch") == 1);
    std::thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    social.finish();
    assert!(
        started.elapsed() >= Duration::from_millis(300),
        "not waited for"
    );
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(updates.iter().last(), Some(Update::Finished));
}

#[test]
fn a_watch_that_crashes_is_started_again_and_one_that_gives_up_is_not() {
    let client = Client::new();
    client.set("watch", "");
    client.set("watch-exit", "134");
    let session = client.start();
    wait_for("another try", || client.calls("achievements watch") >= 2);
    session.finish();

    let client = Client::new();
    let fatal = r#"{"schema":1,"event":"error","fatal":true,"code":"signed-out"}"#;
    client.set("watch", &format!("{fatal}\n"));
    client.set("watch-exit", "1");
    client.set("list", &error("achievements", "signed-out", None));
    let session = client.start();
    wait_for("the watch", || client.calls("achievements watch") == 1);
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(client.calls("achievements watch"), 1);
    // The account works again.
    client.set("watch", "{\"schema\":1,\"event\":\"baseline\"}\n");
    client.set("list", &list(false));
    std::fs::remove_file(client.0.path().join("watch-exit")).unwrap();
    session.show_achievements(true);
    session.achievements("the watch", |s| s.watching);
    session.finish();
}

#[test]
fn a_command_that_never_answers_is_ended() {
    let client = Client::new();
    client.set("list", "hang");
    let mut command = Command::new(client.program());
    command.args(["--profile", PLAYER, "achievements", "list", "--json"]);
    let started = Instant::now();
    let limit = Duration::from_millis(300);
    let result = read(command, "achievements", limit, &AtomicBool::new(false));
    assert_eq!(result, Err(Failure::Timeout.into()));
    // It would take 30 s.
    assert!(started.elapsed() < Duration::from_secs(15));

    // The end of the game does not wait for it either.
    let before = client.calls("achievements list");
    let session = client.start();
    session.show_achievements(true);
    wait_for("the command", || client.calls("achievements list") > before);
    let started = Instant::now();
    session.finish();
    assert!(started.elapsed() < Duration::from_secs(15));
}

#[test]
fn neither_a_token_nor_an_xuid_gets_through() {
    let client = Client::new();
    let session = client.start();
    session.show_achievements(true);
    let state = session.achievements("the list", |s| s.status == Status::Ready);
    let mut said = serde_json::to_string(&state).unwrap() + &format!("{state:?}");
    for update in session.finish() {
        said += &serde_json::to_string(&update).unwrap();
        said += &format!("{update:?}");
    }
    let private = |said: &str| said.contains("2533274800000001") || said.contains("secret of");
    assert!(said.contains("Half") && !private(&said));
    assert_eq!(client.saved(), [TITLE_FILE]);
    let file = saved::dir(&client.config().cache, PLAYER).join(TITLE_FILE);
    let kept = std::fs::read_to_string(file).unwrap();
    assert!(kept.contains("items") && !private(&kept), "{kept}");
}

/// They name the Store account, which must not decide whose achievements these
/// are.
#[test]
fn a_launchs_account_variables_do_not_reach_the_client() {
    let client = Client::new();
    let (messages, _received) = mpsc::channel();
    let worker = Worker::new(
        client.config(),
        TIMING,
        |_| Err(Miss::Gone),
        Box::new(|_| {}),
        messages,
    );
    let command = worker.command(&["achievements"]);
    for name in [
        "XODUS_ACCOUNT_PROFILE",
        "XODUS_STORE_PROFILE",
        "XODUS_PLAYER_PROFILE",
    ] {
        let removed = command.get_envs().any(|(k, v)| k == name && v.is_none());
        assert!(removed, "{name}");
    }
}

#[test]
fn states_survive_json() {
    let answer: Value = serde_json::from_str(&list(true)).unwrap();
    let state = AchievementsState {
        status: Status::Throttled { retry_after_s: 7 },
        failure: Some(Failure::Throttled),
        items: entries(&answer["achievements"]).unwrap(),
        ..AchievementsState::default()
    };
    let text = serde_json::to_string(&state).unwrap();
    let read: AchievementsState = serde_json::from_str(&text).unwrap();
    assert_eq!(read, state);
    assert!(
        text.contains(r#"{"Throttled":{"retry_after_s":7}}"#),
        "{text}"
    );
}

// What stays on the disk.

/// Changes one of the files as time does, or an accident.
fn change(client: &Client, name: &str, change: impl FnOnce(&mut Value)) {
    let path = saved::dir(&client.config().cache, PLAYER).join(name);
    let mut file = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    change(&mut file);
    std::fs::write(path, file.to_string()).unwrap();
}

const TITLE_FILE: &str = "1805377176.json";

#[test]
fn the_last_list_is_shown_at_once_also_offline() {
    let client = Client::new();
    let session = client.start();
    session.first_list();
    session.finish();
    assert_eq!(client.saved(), [TITLE_FILE]);
    let long_ago = now_unix() - 7200;
    change(&client, TITLE_FILE, |file| {
        file["not_before"] = json!(long_ago + 30);
        file["what"]["as_of"] = json!(long_ago);
    });

    let next = client.next();
    next.set("list", &error("achievements", "network", None));
    let session = next.start();
    // Nobody looks yet. The bar has it all the same.
    let old = session.achievements("the last list", |_| true);
    assert_eq!((old.status, old.stale), (Status::Loading, true));
    assert_eq!((old.items.len(), old.as_of), (3, Some(long_ago)));
    let old = session.achievements("offline", |s| s.status == Status::Offline);
    assert!(old.stale && old.items.len() == 3 && old.as_of == Some(long_ago));
    session.finish();

    let next = client.next();
    let session = next.start();
    session.achievements("a new list", |s| {
        s.status == Status::Ready && !s.stale && s.as_of > Some(long_ago)
    });
    session.finish();
}

#[test]
fn a_quick_restart_asks_xbox_for_nothing_again() {
    // 120 of these seconds are 6 s: also a slow machine is back before that.
    let second = Duration::from_millis(50);
    let client = Client::new();
    let session = client.start_as(client.config(), second);
    session.first_list();
    session.finish();

    let next = client.next();
    let session = next.start_as(next.config(), second);
    let state = session.achievements("the same list", |_| true);
    assert_eq!((state.status, state.stale), (Status::Ready, false));
    session.show_achievements(true);
    wait_for("the watch", || next.calls("achievements watch") == 1);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(next.calls("achievements list"), 0);
    // What was left of the 120 seconds.
    wait_for("the next read", || next.calls("achievements list") == 1);
    session.finish();
}

#[test]
fn a_wait_xbox_asks_for_is_kept_for_the_next_process() {
    // 100 of these seconds are 3 s.
    let second = Duration::from_millis(30);
    let client = Client::new();
    client.set("list", &error("achievements", "unavailable", Some(100)));
    let session = client.start_as(client.config(), second);
    session.first_list();
    session.finish();
    assert_eq!(client.saved(), ["achievements-wait.json"]);

    let next = client.next();
    let started = Instant::now();
    let session = next.start_as(next.config(), second);
    session.show_achievements(true);
    let waits = Some(Failure::Unavailable);
    session.achievements("the wait that is left", |s| s.failure == waits);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(next.calls("--profile"), 0, "asked too soon");
    session.achievements("the list", |s| s.status == Status::Ready);
    // The clock of the file has whole seconds.
    assert!(started.elapsed() >= Duration::from_millis(2500), "too soon");
    session.finish();
}

#[test]
fn an_unlock_is_on_the_disk_too() {
    let client = Client::new();
    let last = json!({"event": "unlocked", "achievement": achievement("1", true)});
    client.set("last", &format!("{last}\n"));
    let session = client.start();
    session.first_list();
    wait_for("the watch", || client.calls("achievements watch") == 1);
    // This one comes when the game has ended.
    session.finish();
    let next = client.next();
    let session = next.start();
    let state = session.achievements("the last list", |_| true);
    assert_eq!((state.unlocked, state.items[0].unlocked), (1, true));
    assert!(!state.watching);
    session.finish();
}

#[test]
fn what_is_kept_goes_when_the_player_signs_out() {
    // Another Player's, which stays.
    let other = "f".repeat(32);
    let with_other = |client: &Client| {
        let dir = saved::dir(&client.config().cache, &other);
        saved::write(&dir, "5", 0, &AchievementsState::default());
        dir.join("5.json")
    };
    let pictures = |client: &Client| {
        let dir = picture_dir(&client.config().cache);
        std::fs::read_dir(dir).map_or(0, |files| files.flatten().count())
    };
    let gone = |client: &Client| client.saved().is_empty() && pictures(client) == 0;
    let out = |s: &AchievementsState| s.status == Status::SignInNeeded;

    // The client says so.
    let client = Client::new();
    let theirs = with_other(&client);
    let session = client.start_with(client.config(), Duration::from_millis(10), host);
    wait_for("the picture", || pictures(&client) == 1);
    assert_eq!(client.saved(), [TITLE_FILE]);
    client.set("list", &error("achievements", "signed-out", None));
    session.show_achievements(true);
    session.achievements("signed out", out);
    assert!(gone(&client), "{:?}", client.saved());
    // Their return is only seen when somebody looks.
    client.set("list", &list(false));
    session.show_achievements(false);
    session.show_achievements(true);
    session.achievements("the list again", |s| s.status == Status::Ready);
    session.finish();
    assert!(theirs.exists());

    // The window says so, and an answer is still on its way.
    let client = Client::new();
    let theirs = with_other(&client);
    let session = client.start_with(client.config(), Duration::from_millis(10), host);
    wait_for("the picture", || pictures(&client) == 1);
    client.set("list-wait", "0.3");
    session.show_achievements(true);
    wait_for("the question", || client.calls("achievements list") == 2);
    forget(&client.config().cache, Some(PLAYER));
    session.social.send(SocialCommand::SignedOut);
    session.achievements("signed out", out);
    std::thread::sleep(Duration::from_millis(500));
    let calls = client.calls("");
    session.show_achievements(true);
    session.social.send(SocialCommand::RefreshAchievements);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(client.calls(""), calls, "asked for a Player who has left");
    for update in session.finish() {
        let ready = matches!(&update, Update::Achievements(s) if s.status == Status::Ready);
        assert!(!ready, "{update:?}");
    }
    assert!(gone(&client), "{:?}", client.saved());
    assert!(theirs.exists());

    // The bar could not be told.
    let client = Client::new();
    let last = json!({"event": "unlocked", "achievement": achievement("1", true)});
    client.set("last", &format!("{last}\n"));
    let session = client.start();
    session.first_list();
    wait_for("the watch", || client.calls("achievements watch") == 1);
    forget(&client.config().cache, Some(PLAYER));
    session.finish();
    assert!(gone(&client), "{:?}", client.saved());
}

#[test]
fn a_launch_that_begins_after_a_sign_out_asks_at_once() {
    // It failed, or they signed in again. The bar gives the game a new worker.
    let second = Duration::from_secs(1);
    let client = Client::new();
    let session = client.start_as(client.config(), second);
    session.show_achievements(true);
    session.achievements("the list", |s| s.status == Status::Ready);
    session.social.send(SocialCommand::SignedOut);
    session.achievements("signed out", |s| s.status == Status::SignInNeeded);
    let next = client.start_as(client.config(), second);
    session.finish();
    let began = Instant::now();
    next.show_achievements(true);
    let first = next.achievements("the state", |_| true);
    assert_ne!(first.status, Status::SignInNeeded);
    next.achievements("the list again", |s| s.status == Status::Ready);
    assert!(began.elapsed() < Duration::from_secs(5));
    next.finish();
}

#[test]
fn a_sign_out_brings_no_widget_back() {
    let too_old = |s: &AchievementsState| s.status == Status::TooOld;
    let client = Client::new();
    client.set("capabilities", r#""presence-v1""#);
    let session = client.start();
    session.achievements("too old", too_old);
    session.social.send(SocialCommand::SignedOut);
    let state = session.achievements("the state after that", |_| true);
    assert_eq!(state.status, Status::TooOld);
    session.finish();

    let client = Client::new();
    let config = Config {
        title_id: None,
        ..client.config()
    };
    let session = client.start_as(config, Duration::from_millis(10));
    session.social.send(SocialCommand::SignedOut);
    let state = session.achievements("no title", |_| true);
    assert_eq!(state.failure, Some(Failure::NoTitle));
    session.finish();

    // An older client, which has a list from the disk as well.
    let client = Client::new();
    let session = client.start();
    session.first_list();
    session.finish();
    let next = client.next();
    std::fs::remove_file(next.0.path().join("capabilities")).unwrap();
    let session = next.start();
    let old = session.achievements("too old", too_old);
    assert!(!old.items.is_empty());
    session.social.send(SocialCommand::SignedOut);
    let state = session.achievements("the state after that", |_| true);
    assert!(state.items.is_empty() && state.status == Status::TooOld);
    session.finish();
}

// Pictures. The others are beside their code.

/// What a host was asked for, and how many at once.
#[derive(Default)]
struct Asked {
    urls: Vec<String>,
    now: usize,
    most: usize,
}

/// By the host's name, as every test has its own.
fn hosts() -> MutexGuard<'static, BTreeMap<String, Asked>> {
    static HOSTS: Mutex<BTreeMap<String, Asked>> = Mutex::new(BTreeMap::new());
    HOSTS.lock().unwrap()
}

/// Stands in for every host. An address says what becomes of its first
/// request.
fn host(url: &str) -> Result<Vec<u8>, Miss> {
    let name = url.split('/').nth(2).unwrap();
    let seen = {
        let mut hosts = hosts();
        let host = hosts.entry(name.into()).or_default();
        host.urls.push(url.into());
        host.now += 1;
        host.most = host.most.max(host.now);
        host.urls.iter().filter(|asked| *asked == url).count()
    };
    std::thread::sleep(Duration::from_millis(20));
    hosts().get_mut(name).unwrap().now -= 1;
    match url.rsplit('/').next().unwrap() {
        "gone" => Err(Miss::Gone),
        "late" if seen == 1 => Err(Miss::Later(None)),
        "pause" if seen == 1 => Err(Miss::Later(Some(50))),
        _ => Ok(b"\x89PNG\r\n\x1a\nrest of it".to_vec()),
    }
}

fn asked(name: &str) -> Vec<String> {
    hosts()
        .get(name)
        .map(|host| host.urls.clone())
        .unwrap_or_default()
}

#[test]
fn the_pictures_are_there_before_anybody_looks() {
    let client = Client::new();
    let name = "images-eds-ahead.xboxlive.com";
    let icon = |n: usize| format!("https://{name}/image?url={n}");
    let mut items: Vec<Value> = (0..12)
        .map(|n| achievement(&n.to_string(), false))
        .collect();
    for (n, item) in items.iter_mut().enumerate() {
        item["icon"] = json!(icon(n));
    }
    let mut answer: Value = serde_json::from_str(&list(false)).unwrap();
    answer["achievements"] = json!(items);
    client.set("list", &answer.to_string());
    let session = client.start_with(client.config(), Duration::from_millis(10), host);
    let folder = picture_dir(&client.config().cache);
    wait_for("the pictures", || pictures::cached(&folder).len() == 12);
    let mut urls = asked(name);
    let wide = format!("&w={ICON_PX}&h={ICON_PX}");
    assert!(urls.iter().all(|url| url.ends_with(&wide)), "{urls:?}");
    urls.sort();
    urls.dedup();
    assert_eq!(urls.len(), 12, "one was fetched twice");
    let most = hosts()[name].most;
    assert!((2..=3).contains(&most), "{most} at once");

    // Those who look then get them without a request.
    session.social.send(SocialCommand::Picture {
        url: icon(3),
        px: ICON_PX,
    });
    assert!(session.picture("the icon").unwrap().starts_with(&folder));
    let others = session.finish();
    assert!(
        !others.iter().any(|u| matches!(u, Update::Picture { .. })),
        "told unasked"
    );
    assert_eq!(asked(name).len(), 12);
}

#[test]
fn a_picture_that_comes_late_is_told_by_itself() {
    let client = Client::new();
    let session = client.start_with(client.config(), Duration::from_millis(10), host);
    let name = "late.example.com";
    let ask = |what: &str| {
        let url = format!("https://{name}/{what}");
        session
            .social
            .send(SocialCommand::Picture { url, px: ICON_PX });
    };
    ask("late");
    assert_eq!(session.picture("a first answer"), None);
    let first = Instant::now();
    assert!(session.picture("the picture").is_some());
    assert!(first.elapsed() >= Duration::from_millis(250), "too soon");
    assert_eq!(asked(name).len(), 2);

    // There is none, until somebody looks again.
    ask("gone");
    assert_eq!(session.picture("an answer"), None);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(asked(name).len(), 3);
    ask("gone");
    assert_eq!(session.picture("another answer"), None);
    assert_eq!(asked(name).len(), 4);
    session.social.send(SocialCommand::Picture {
        url: "https://127.0.0.1/1".into(),
        px: 64,
    });
    assert_eq!(session.picture("no address"), None);
    session.finish();
}

#[test]
fn a_host_that_asks_for_a_pause_gets_it() {
    let client = Client::new();
    let session = client.start_with(client.config(), Duration::from_millis(10), host);
    let name = "pause.example.com";
    let ask = |what: &str| {
        let url = format!("https://{name}/{what}");
        session
            .social
            .send(SocialCommand::Picture { url, px: ICON_PX });
    };
    ask("pause");
    assert_eq!(session.picture("a first answer"), None);
    let first = Instant::now();
    ask("pause");
    ask("other");
    assert!(session.picture("one of them").is_some());
    assert!(first.elapsed() >= Duration::from_millis(450), "too soon");
    assert!(session.picture("the other").is_some());
    assert_eq!(asked(name).len(), 3);
    session.finish();
}

#[test]
fn who_signed_out_elsewhere_is_forgotten() {
    let cache = tempfile::tempdir().unwrap();
    let cache = cache.path();
    let profiles = |of: &[(&str, bool)]| {
        let one = |(id, signed_in): &(&str, bool)| {
            json!({"id": id, "label": "One", "signed_in": signed_in, "legacy_saves": false,
                "save_namespace": "a".repeat(64)})
        };
        let all: Vec<_> = of.iter().map(one).collect();
        serde_json::from_value(
            json!({"schema": 1, "capabilities": [], "default_profile": null,
            "profiles": all}),
        )
        .ok()
    };
    forget_signed_out(cache, || {
        panic!("nothing is kept, so nobody has to be asked")
    });

    let (left, stays, removed) = ("1".repeat(32), "2".repeat(32), "3".repeat(32));
    let there = |player: &str| saved::is_there(&saved::dir(cache, player), "5");
    for player in [&left, &stays, &removed] {
        saved::write(&saved::dir(cache, player), "5", 0, &1);
    }
    let picture = picture_dir(cache).join("ab".repeat(32));
    std::fs::create_dir_all(picture_dir(cache)).unwrap();
    std::fs::write(&picture, "picture").unwrap();
    forget_signed_out(cache, || None);
    let all = [(&*left, true), (&*stays, true), (&*removed, true)];
    forget_signed_out(cache, || profiles(&all));
    assert!([&left, &stays, &removed].iter().all(|id| there(id)) && picture.exists());

    forget_signed_out(cache, || profiles(&[(&left, false), (&stays, true)]));
    assert!(!there(&left) && !there(&removed) && !picture.exists());
    assert!(there(&stays));
}

use super::*;
use serde_json::json;
use std::sync::mpsc::Receiver;

const PLAYER: &str = "0123456789abcdef0123456789abcdef";
const BOTH: &str = r#""store-player-accounts","friends-v1","achievements-v1""#;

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
        client.set("capabilities", BOTH);
        client.set("friends", &friends(30));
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
            pictures: self.0.path().join("pictures"),
            language: None,
        }
    }

    fn start(&self) -> Session {
        self.start_as(self.config(), Duration::from_millis(10))
    }

    fn start_as(&self, config: Config, second: Duration) -> Session {
        let (sender, updates) = mpsc::channel();
        let timing = Timing {
            second,
            answer: Duration::from_secs(10),
            stop: Duration::from_secs(5),
        };
        let send = move |update| {
            let _ = sender.send(update);
        };
        let social = Social::start_with(config, timing, |_| None, Box::new(send)).unwrap();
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
        let end = Instant::now() + Duration::from_secs(10);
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

    fn friends(&self, what: &str, done: impl Fn(&FriendsState) -> bool) -> FriendsState {
        self.wait(what, |update| match update {
            Update::Friends(state) if done(state) => Some(state.clone()),
            _ => None,
        })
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

    /// Both lists, in the order they happen to come in.
    fn both(
        &self,
        what: &str,
        friends: impl Fn(&FriendsState) -> bool,
        achievements: impl Fn(&AchievementsState) -> bool,
    ) {
        let mut there = [false; 2];
        self.wait(what, |update| {
            match update {
                Update::Friends(state) => there[0] |= friends(state),
                Update::Achievements(state) => there[1] |= achievements(state),
                _ => {}
            }
            (there == [true; 2]).then_some(())
        });
    }

    fn show_friends(&self, shown: bool) {
        self.social.send(SocialCommand::ShowFriends(shown));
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
    let end = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < end, "never came: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn friends(refresh_after: u64) -> String {
    json!({
        "schema": 1, "command": "friends", "status": "ok", "total": 3, "online": 1,
        "truncated": false, "refresh_after": refresh_after, "friends": [
            {"gamertag": "Synthetic One", "picture": "https://pictures.example.com/1",
             "favorite": true, "follows_you": true, "state": "Online", "xuid": "2533274800000001",
             "playing": [{"title_id": "7", "name": "A Game", "device": "Xbox",
                          "rich_presence": "In\u{202e} a\nmenu"}]},
            {"gamertag": "Hidden", "favorite": false},
            {"gamertag": ["not text"]},
        ],
    })
    .to_string()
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
            {"id": "2", "name": "Half", "gamerscore": 20, "secret": false, "unlocked": false,
             "progress": {"percent": 40, "current": "2", "target": "5"}},
            {"id": "3", "gamerscore": 30, "secret": true, "unlocked": false},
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
fn a_shown_widget_gets_the_list_and_a_hidden_one_asks_for_nothing() {
    let client = Client::new();
    let session = client.start();
    wait_for("the watch", || client.calls("achievements watch") == 1);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(client.calls("friends"), 0);
    assert_eq!(client.calls("achievements list"), 0);

    session.show_friends(true);
    session.friends("loading", |s| s.status == Status::Loading);
    let state = session.friends("the list", |s| s.status == Status::Ready);
    assert_eq!(state.items.len(), 2, "one odd entry cost the rest");
    assert_eq!(state.online(), 1);
    let first = &state.items[0];
    assert_eq!(first.gamertag.as_deref(), Some("Synthetic One"));
    assert_eq!(first.playing[0].rich_presence.as_deref(), Some("In amenu"));
    assert_eq!(state.items[1].state, None, "hidden is not offline");
    assert!(state.as_of.is_some() && !state.stale && state.failure.is_none());

    session.show_achievements(true);
    let state = session.achievements("the list", |s| s.status == Status::Ready);
    assert_eq!(state.items.len(), 3);
    assert_eq!((state.unlocked, state.gamerscore.possible), (0, 60));
    assert_eq!(state.items[1].progress.as_ref().unwrap().percent, 40);
    assert_eq!(state.items[2].name, None);

    let calls = std::fs::read_to_string(client.0.path().join("calls")).unwrap();
    assert!(calls.contains(&format!("--profile {PLAYER} friends --json\n")));
    assert!(calls.contains(&format!(
        "--profile {PLAYER} achievements list --json --title-id 1805377176\n"
    )));
    session.finish();
}

#[test]
fn a_list_is_read_again_at_the_pace_asked_for_and_only_while_shown() {
    let client = Client::new();
    client.set("friends", &friends(50));
    let session = client.start();
    session.show_friends(true);
    session.friends("the list", |s| s.status == Status::Ready);
    // 50 of the test's seconds are 500 ms.
    let first = Instant::now();
    session.friends("the next", |s| s.status == Status::Ready);
    assert!(first.elapsed() >= Duration::from_millis(450), "too soon");
    session.show_friends(false);
    // Opening it again at once does not ask sooner.
    session.show_friends(true);
    session.show_friends(false);
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(client.calls("friends"), 2, "asked while hidden");
    session.updates.try_iter().for_each(drop);
    session.show_friends(true);
    let old = session.friends("what it had", |_| true);
    assert!(old.stale && old.items.len() == 2, "{old:?}");
    session.friends("a fresh list", |s| !s.stale);
    session.finish();
}

#[test]
fn a_short_refresh_after_is_not_believed() {
    let client = Client::new();
    client.set("friends", &friends(0));
    let session = client.start();
    session.show_friends(true);
    session.friends("the list", |s| s.status == Status::Ready);
    let first = Instant::now();
    session.friends("the next", |s| s.status == Status::Ready);
    assert!(first.elapsed() >= Duration::from_millis(250), "too soon");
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
        client.set("friends", &error("friends", code, retry_after));
        client.set("list", &error("achievements", code, retry_after));
        let session = client.start_as(client.config(), Duration::from_secs(1));
        session.show_friends(true);
        let state = session.friends(code, |s| s.failure.is_some());
        assert_eq!(
            (state.failure, state.status),
            (Some(failure), status),
            "{code}"
        );
        assert!(!failure.message().is_empty());
        session.show_achievements(true);
        let state = session.achievements(code, |s| s.failure.is_some());
        assert_eq!(
            (state.failure, state.status),
            (Some(failure), status),
            "{code}"
        );
        session.finish();
        assert_eq!(client.calls("friends"), 1, "{code}");
    }
}

#[test]
fn an_answer_that_makes_no_sense_is_a_bad_response() {
    for text in [
        "",
        "not json",
        r#"{"schema":2,"command":"friends","status":"ok","friends":[]}"#,
        r#"{"schema":1,"command":"achievements","status":"ok","friends":[]}"#,
        r#"{"schema":1,"command":"friends","status":"ok"}"#,
    ] {
        let client = Client::new();
        client.set("friends", text);
        let session = client.start();
        session.show_friends(true);
        let state = session.friends(text, |s| s.failure.is_some());
        assert_eq!(state.failure, Some(Failure::BadResponse), "{text}");
        session.finish();
    }
}

#[test]
fn a_wait_xbox_asks_for_is_kept_across_closing_and_other_games() {
    let client = Client::new();
    client.set("friends", &error("friends", "throttled", Some(100)));
    let session = client.start();
    session.show_friends(true);
    let started = Instant::now();
    let throttled = |s: &FriendsState| matches!(s.status, Status::Throttled { .. });
    session.friends("throttled", throttled);
    client.set("friends", &friends(30));
    std::thread::sleep(Duration::from_millis(300));
    session.show_friends(false);
    session.show_friends(true);
    let state = session.friends("the wait that is left", throttled);
    let Status::Throttled { retry_after_s } = state.status else {
        unreachable!()
    };
    assert!((1..=75).contains(&retry_after_s), "{retry_after_s}");

    // Another game of the same Player.
    let second = client.start();
    second.show_friends(true);
    second.friends("the other game's wait", throttled);
    assert_eq!(client.calls("friends"), 1);
    session.friends("the list", |s| s.status == Status::Ready);
    assert!(started.elapsed() >= Duration::from_millis(950), "too soon");
    // Whichever of them asked, both have it.
    second.friends("the same list", |s| s.status == Status::Ready);
    session.finish();
    second.finish();
}

#[test]
fn a_wait_for_achievements_is_kept_for_the_next_game() {
    let throttled = |s: &AchievementsState| matches!(s.status, Status::Throttled { .. });
    let client = Client::new();
    client.set("list", &error("achievements", "throttled", Some(200)));
    let session = client.start();
    let shown = Instant::now();
    session.show_achievements(true);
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
    assert!(shown.elapsed() >= Duration::from_secs(2), "too soon");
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
        let retrying = json!({"event": "retrying", "reason": reason, "in": 200});
        // What follows it shows that it was read.
        let next = json!({"event": "unlocked", "achievement": achievement("9", true)});
        client.set("watch", &format!("{retrying}\n{next}\n"));
        let started = Instant::now();
        let session = client.start();
        session.wait("the next line", |update| {
            matches!(update, Update::Unlocked(_)).then_some(())
        });
        session.show_achievements(true);
        let state = session.achievements("an answer", |s| s.status != Status::Loading);
        if waits {
            assert_eq!(state.failure, Some(Failure::parse(reason)));
            assert_eq!(client.calls("achievements list"), 0, "{reason}");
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
fn a_game_that_ends_while_asking_does_not_hold_up_the_next() {
    let client = Client::new();
    client.set("friends", "hang");
    let session = client.start();
    let shown = Instant::now();
    session.show_friends(true);
    wait_for("the command", || client.calls("friends") == 1);
    session.finish();
    client.set("friends", &friends(30));

    // The limit for an answer is 10 s here, and 30 of the test's seconds are
    // 300 ms.
    let session = client.start();
    session.show_friends(true);
    session.friends("the list", |s| s.status == Status::Ready);
    let waited = shown.elapsed();
    assert!(waited >= Duration::from_millis(300), "too soon: {waited:?}");
    assert!(waited < Duration::from_secs(5), "too late: {waited:?}");
    session.finish();
}

#[test]
fn a_failure_keeps_the_last_list_but_a_sign_out_does_not() {
    let client = Client::new();
    let session = client.start();
    session.show_friends(true);
    session.friends("the list", |s| s.status == Status::Ready);
    client.set("friends", &error("friends", "network", None));
    let state = session.friends("offline", |s| s.status == Status::Offline);
    assert!(state.stale && state.items.len() == 2 && state.as_of.is_some());

    client.set("friends", &error("friends", "signed-out", None));
    let state = session.friends("signed out", |s| s.status == Status::SignInNeeded);
    assert!(state.items.is_empty() && state.as_of.is_none());
    let calls = client.calls("friends");
    client.set("friends", &friends(30));
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(client.calls("friends"), calls, "asked again by itself");
    // Closing it, signing in and opening it again is what helps.
    session.show_friends(false);
    session.show_friends(true);
    session.friends("the list again", |s| s.status == Status::Ready);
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
        // With nobody looking: the widgets can be left out from the start.
        session.both(
            "too old",
            |s| s.status == Status::TooOld,
            |s| s.status == Status::TooOld,
        );
        session.show_friends(true);
        let state = session.friends("too old", |s| s.failure.is_some());
        assert_eq!((state.status, state.failure), (Status::TooOld, Some(old)));
        session.show_achievements(true);
        let state = session.achievements("too old", |s| s.failure.is_some());
        assert_eq!(state.status, Status::TooOld);
        session.finish();
        assert_eq!(client.calls("--profile"), 0, "asked for what it cannot do");
    }
    // One of the two only.
    let client = Client::new();
    client.set("capabilities", r#""friends-v1""#);
    let session = client.start();
    session.show_friends(true);
    session.friends("the list", |s| s.status == Status::Ready);
    session.show_achievements(true);
    session.achievements("too old", |s| s.status == Status::TooOld);
    session.finish();
}

#[test]
fn trying_again_cuts_only_our_own_wait_short() {
    let client = Client::new();
    client.set("friends", &error("friends", "network", None));
    client.set("list", &error("achievements", "network", None));
    // The wait after a failure is 30 of these seconds, or 6 s. By hand it is 1 s
    // after the last request.
    let session = client.start_as(client.config(), Duration::from_millis(200));
    let asked = Instant::now();
    session.show_friends(true);
    session.show_achievements(true);
    session.both(
        "offline",
        |s| s.status == Status::Offline,
        |s| s.status == Status::Offline,
    );
    client.set("friends", &friends(30));
    client.set("list", &list(false));
    for _ in 0..3 {
        session.social.send(SocialCommand::RefreshFriends);
        session.social.send(SocialCommand::RefreshAchievements);
    }
    let state = session.friends("an answer at once", |_| true);
    assert_eq!((state.status, state.failure), (Status::Loading, None));
    let in_time = |status| {
        let waited = asked.elapsed();
        let early = status == Status::Ready && waited < Duration::from_millis(900);
        assert!(!early, "too soon: {waited:?}");
        status == Status::Ready
    };
    session.both("the lists", |s| in_time(s.status), |s| in_time(s.status));
    let waited = asked.elapsed();
    assert!(waited < Duration::from_secs(4), "too late: {waited:?}");
    // Neither does it read a fresh list again.
    session.social.send(SocialCommand::RefreshFriends);
    session.social.send(SocialCommand::RefreshAchievements);
    session.both(
        "the same lists",
        |s| s.status == Status::Ready,
        |s| s.status == Status::Ready,
    );
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(client.calls("friends"), 2);
    assert_eq!(client.calls("achievements list"), 2);
    session.finish();
}

#[test]
fn trying_again_keeps_a_wait_xbox_asked_for() {
    let client = Client::new();
    client.set("friends", &error("friends", "throttled", Some(100)));
    client.set("list", &error("achievements", "unavailable", Some(100)));
    let session = client.start();
    let asked = Instant::now();
    session.show_friends(true);
    session.show_achievements(true);
    let throttled = |s: &FriendsState| matches!(s.status, Status::Throttled { .. });
    session.both("the failures", throttled, |s| s.status == Status::Offline);
    client.set("friends", &friends(30));
    client.set("list", &list(false));
    std::thread::sleep(Duration::from_millis(200));
    session.social.send(SocialCommand::RefreshFriends);
    let state = session.friends("the wait that is left", |_| true);
    let Status::Throttled { retry_after_s } = state.status else {
        panic!("{state:?}");
    };
    assert!((1..=85).contains(&retry_after_s), "{retry_after_s}");
    session.social.send(SocialCommand::RefreshAchievements);
    let state = session.achievements("the same state", |_| true);
    assert_eq!(state.failure, Some(Failure::Unavailable));

    // Another game of the same Player has not asked itself.
    let second = client.start();
    second.social.send(SocialCommand::ShowFriends(true));
    second.social.send(SocialCommand::RefreshFriends);
    second.friends("the other game's wait", throttled);
    assert_eq!(client.calls("friends"), 1);
    assert_eq!(client.calls("achievements list"), 1);
    session.friends("the list", |s| s.status == Status::Ready);
    assert!(asked.elapsed() >= Duration::from_millis(950), "too soon");
    session.finish();
    second.finish();
}

#[test]
fn trying_again_looks_for_a_newer_client() {
    let client = Client::new();
    client.set("capabilities", r#""presence-v1""#);
    // Nothing that is waited for here would come in time by itself.
    let session = client.start_as(client.config(), Duration::from_secs(1));
    session.show_friends(true);
    session.show_achievements(true);
    session.both(
        "too old",
        |s| s.status == Status::TooOld,
        |s| s.status == Status::TooOld,
    );
    client.set("capabilities", BOTH);
    session.social.send(SocialCommand::RefreshFriends);
    session.friends("loading", |s| s.status == Status::Loading);
    session.friends("the list", |s| s.status == Status::Ready);
    // Unlocks are reported from now on.
    wait_for("the watch", || client.calls("achievements watch") == 1);
    session.social.send(SocialCommand::RefreshAchievements);
    session.achievements("the list", |s| s.status == Status::Ready);
    session.finish();
    assert_eq!(client.calls("achievements watch"), 1);

    let client = Client::new();
    client.set("capabilities", "locked");
    let session = client.start_as(client.config(), Duration::from_secs(1));
    session.show_friends(true);
    session.friends("locked", |s| s.failure == Some(Failure::SignInFailed));
    client.set("capabilities", BOTH);
    session.social.send(SocialCommand::RefreshFriends);
    session.friends("the list once it is unlocked", |s| {
        s.status == Status::Ready
    });
    session.finish();
}

#[test]
fn trying_again_without_a_player_or_a_title_changes_nothing() {
    let client = Client::new();
    let config = Config {
        player: None,
        title_id: None,
        ..client.config()
    };
    let session = client.start_as(config, Duration::from_millis(10));
    session.social.send(SocialCommand::RefreshFriends);
    let state = session.friends("no Player", |_| true);
    assert_eq!(state.failure, Some(Failure::NoPlayer));
    session.social.send(SocialCommand::RefreshAchievements);
    let state = session.achievements("no title", |_| true);
    assert_eq!(state.failure, Some(Failure::NoTitle));
    session.finish();
    assert_eq!(client.calls(""), 0);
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
    session.show_friends(true);
    let state = session.friends("locked", |s| s.failure.is_some());
    assert_eq!(state.failure, Some(Failure::SignInFailed));
    client.set("capabilities", BOTH);
    session.friends("the list once it is unlocked", |s| {
        s.status == Status::Ready
    });
    session.finish();

    let config = Config {
        client: "/nonexistent/client".into(),
        ..client.config()
    };
    let session = client.start_as(config, Duration::from_millis(10));
    session.show_friends(true);
    let state = session.friends("missing", |s| s.failure.is_some());
    assert_eq!(state.failure, Some(Failure::ClientMissing));
    session.finish();
}

#[test]
fn a_client_that_was_being_replaced_is_found_again() {
    let client = Client::new();
    let away = client.0.path().join("away");
    std::fs::rename(client.program(), &away).unwrap();
    let session = client.start();
    session.show_friends(true);
    session.friends("missing", |s| s.failure == Some(Failure::ClientMissing));
    session.show_friends(false);
    std::fs::rename(&away, client.program()).unwrap();
    // Without anyone opening a widget, so that unlocks are reported.
    wait_for("the watch", || client.calls("achievements watch") == 1);
    session.show_friends(true);
    session.friends("the list", |s| s.status == Status::Ready);
    session.finish();

    // And at once when a widget is opened, however long the wait is.
    let client = Client::new();
    let away = client.0.path().join("away");
    std::fs::rename(client.program(), &away).unwrap();
    let session = client.start_as(client.config(), Duration::from_millis(500));
    session.show_friends(true);
    session.friends("missing", |s| s.failure == Some(Failure::ClientMissing));
    std::fs::rename(&away, client.program()).unwrap();
    session.show_friends(false);
    session.show_friends(true);
    // 30 of these seconds would be 15 s.
    session.friends("the list", |s| s.status == Status::Ready);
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
    session.show_friends(true);
    let state = session.friends("no Player", |s| s.failure.is_some());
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
    session.show_friends(true);
    session.friends("the list", |s| s.status == Status::Ready);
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
    wait_for("the watch", || client.calls("achievements watch") == 1);
    let updates = session.finish();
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
    let updates: Vec<Update> = updates.iter().collect();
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
    let social = Social::start_with(config, timing, |_| None, Box::new(send)).unwrap();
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
    let session = client.start();
    wait_for("the watch", || client.calls("achievements watch") == 1);
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(client.calls("achievements watch"), 1);
    // The account works again.
    client.set("watch", "{\"schema\":1,\"event\":\"baseline\"}\n");
    std::fs::remove_file(client.0.path().join("watch-exit")).unwrap();
    session.show_achievements(true);
    session.achievements("the watch", |s| s.watching);
    session.finish();
}

#[test]
fn a_command_that_never_answers_is_ended() {
    let client = Client::new();
    client.set("friends", "hang");
    let mut command = Command::new(client.program());
    command.args(["--profile", PLAYER, "friends", "--json"]);
    let started = Instant::now();
    let limit = Duration::from_millis(300);
    let result = read(command, "friends", limit, &AtomicBool::new(false));
    assert_eq!(result, Err(Failure::Timeout.into()));
    assert!(started.elapsed() < Duration::from_secs(3));

    // The end of the game does not wait for it either.
    let session = client.start();
    session.show_friends(true);
    wait_for("the command", || client.calls("friends") == 2);
    let started = Instant::now();
    session.finish();
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn neither_a_token_nor_an_xuid_gets_through() {
    let client = Client::new();
    let session = client.start();
    session.show_friends(true);
    session.show_achievements(true);
    let state = session.friends("the list", |s| s.status == Status::Ready);
    let mut said = serde_json::to_string(&state).unwrap() + &format!("{state:?}");
    for update in session.finish() {
        said += &serde_json::to_string(&update).unwrap();
        said += &format!("{update:?}");
    }
    assert!(said.contains("Synthetic One"));
    assert!(!said.contains("2533274800000001") && !said.contains("secret of"));
}

/// They name the Store account, which must not decide whose friends these are.
#[test]
fn a_launchs_account_variables_do_not_reach_the_client() {
    let client = Client::new();
    let (messages, _received) = mpsc::channel();
    let worker = Worker::new(
        client.config(),
        TIMING,
        |_| None,
        Box::new(|_| {}),
        messages,
    );
    let command = worker.command(&["friends"]);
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
    let state = FriendsState {
        status: Status::Throttled { retry_after_s: 7 },
        failure: Some(Failure::Throttled),
        items: entries(&serde_json::from_str::<Value>(&friends(1)).unwrap()["friends"]).unwrap(),
        ..FriendsState::default()
    };
    let text = serde_json::to_string(&state).unwrap();
    assert_eq!(serde_json::from_str::<FriendsState>(&text).unwrap(), state);
    assert!(
        text.contains(r#"{"Throttled":{"retry_after_s":7}}"#),
        "{text}"
    );
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest of it";

#[test]
fn only_https_hosts_on_the_internet_are_asked_for_pictures() {
    let ok = |url| picture_url(url);
    assert_eq!(
        ok("https://images-eds-ssl.xboxlive.com/image?url=a.B_c").as_deref(),
        Some("https://images-eds-ssl.xboxlive.com/image?url=a.B_c")
    );
    assert_eq!(
        ok("http://Pictures.example.com/1").as_deref(),
        Some("https://pictures.example.com/1")
    );
    for url in [
        "",
        "file:///etc/passwd",
        "ftp://pictures.example.com/1",
        "https://",
        "https://localhost/1",
        "https://printer.local/1",
        "https://127.0.0.1/1",
        "https://127.1/1",
        "https://0x7f.0.0.0x1/1",
        "https://[::1]/1",
        "https://pictures.example.com:8443/1",
        "https://user@pictures.example.com/1",
        "https://pictures.example.com\\@127.0.0.1/1",
        "https://pictures..com/1",
    ] {
        assert_eq!(picture_url(url), None, "{url}");
    }
}

#[test]
fn xboxs_own_host_is_asked_for_a_size_it_makes() {
    let url = "https://images-eds-ssl.xboxlive.com/image?url=x&format=png";
    assert!(sized(url, 60).ends_with("?url=x&format=png&w=64&h=64"));
    let other = "https://images-eds.example.com/1";
    assert_eq!(sized(other, 60), other);
}

#[test]
fn a_picture_is_fetched_once_and_only_a_picture_is_kept() {
    use std::sync::atomic::AtomicUsize;
    static FETCHED: AtomicUsize = AtomicUsize::new(0);
    fn fetch(url: &str) -> Option<Vec<u8>> {
        FETCHED.fetch_add(1, Ordering::SeqCst);
        match url.rsplit('/').next()? {
            "page" => Some(b"<html>".to_vec()),
            "huge" => Some([PNG, &vec![0; MAX_PICTURE as usize]].concat()),
            "gone" => None,
            _ => Some(PNG.to_vec()),
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().join("pictures");
    let get = |name: &str| {
        let url = format!("https://pictures.example.com/{name}");
        picture(&dir, &url, 64, fetch)
    };
    let path = get("1").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), PNG);
    assert_eq!(get("1"), Some(path.clone()));
    assert_eq!(FETCHED.load(Ordering::SeqCst), 1);
    for name in ["page", "huge", "gone"] {
        assert_eq!(get(name), None, "{name}");
    }
    assert_eq!(cached_pictures(&dir).len(), 1);
    std::fs::write(dir.join("notes"), "mine").unwrap();
    forget_pictures(&dir);
    assert!(!path.exists() && dir.join("notes").exists());
}

#[test]
fn the_longest_unused_pictures_make_room() {
    let dir = tempfile::tempdir().unwrap();
    let file = |n: u8| dir.path().join(format!("{n:064x}"));
    for n in 1..=3 {
        std::fs::write(file(n), [0; 100]).unwrap();
        let used = SystemTime::now() - Duration::from_secs(u64::from(n) * 60);
        let opened = std::fs::File::options().append(true).open(file(n)).unwrap();
        opened.set_modified(used).unwrap();
    }
    std::fs::write(dir.path().join("notes"), [0; 1000]).unwrap();
    make_room(dir.path(), 100, 400);
    assert!(file(3).exists(), "there was room");
    make_room(dir.path(), 100, 300);
    assert!(!file(3).exists() && file(2).exists() && file(1).exists());
    assert!(dir.path().join("notes").exists());
}

#[test]
fn a_picture_that_is_asked_for_is_answered() {
    let client = Client::new();
    let session = client.start();
    let url = "https://127.0.0.1/1".to_string();
    session.social.send(SocialCommand::Picture {
        url: url.clone(),
        px: 64,
    });
    let answer = session.wait("an answer", |update| match update {
        Update::Picture { url, path } => Some((url.clone(), path.clone())),
        _ => None,
    });
    assert_eq!(answer, (url, None));
    session.finish();
}

/// The real request, to a server that has no TLS: nothing is sent in the clear.
#[test]
fn a_picture_is_never_asked_for_in_the_clear() {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    server.set_nonblocking(true).unwrap();
    assert_eq!(fetch_picture(&format!("http://127.0.0.1:{port}/1")), None);
    assert!(server.accept().is_err(), "it connected");
}

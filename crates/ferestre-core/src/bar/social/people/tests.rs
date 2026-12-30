use super::super::{picture_dir, pictures, pictures::Miss, saved, Timing};
use super::*;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

/// The two accounts of `tests/fixtures/fake-social-v2.py`.
const ANNA: &str = "abababababababababababababababab";
const BEN: &str = "cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd";
const AMBER: &str = "2500000000000001";
const MAPLE: &str = "2500000000000002";
const COMET: &str = "2500000000000003";
const CAT: &str = "2500000000000004";
const KITE: &str = "2500000000000020";
const BOAT: &str = "2500000000000021";
const GLASS: &str = "2500000000000030";
/// Whom only a search finds: nothing between them and Anna, asked by her
/// already, and blocked.
const LEAF: &str = "2500000000000050";
const SYRUP: &str = "2500000000000051";
const GROVE: &str = "2500000000000052";
const LANTERN: &str = "2500000000000041";
/// What the client can do, with one process for an open chat and without.
const NEWEST: &str =
    r#""social-v2","send-message-v1","social-search-v1","add-friend-v1","chat-session-v1""#;
const OLDER_CLIENT: &str = r#""social-v2","send-message-v1""#;
/// For what has to come. A busy machine takes its time.
const PATIENCE: Duration = Duration::from_secs(60);

fn id(number: &str) -> PersonId {
    PersonId::try_from(number.to_string()).unwrap()
}

/// A folder with the fake client in it.
struct Client(tempfile::TempDir);

impl Client {
    fn new() -> Client {
        let client = Client(tempfile::tempdir().unwrap());
        let program = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/fake-social-client.sh"
        );
        std::os::unix::fs::symlink(program, client.path("client")).unwrap();
        client.set("capabilities", NEWEST);
        let profile = |id, name| json!({"id": id, "label": name}).to_string();
        let profiles = [profile(ANNA, "Anna"), profile(BEN, "Ben")];
        client.set("profiles", &profiles.join(","));
        client
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn set(&self, name: &str, text: &str) {
        std::fs::write(self.path("new"), text).unwrap();
        std::fs::rename(self.path("new"), self.path(name)).unwrap();
    }

    /// What goes wrong from now on.
    fn rules(&self, rules: Value) {
        self.set("social.json", &rules.to_string());
    }

    /// The two accounts, to be changed and set as `world.json`.
    fn world(&self) -> Value {
        let program = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/fake-social-v2.py"
        );
        let mut init = std::process::Command::new(program);
        assert!(init
            .arg(self.0.path())
            .arg("--init")
            .status()
            .unwrap()
            .success());
        let world = std::fs::read_to_string(self.path("world.json")).unwrap();
        serde_json::from_str(&world).unwrap()
    }

    /// Somebody is to Anna by now what these fields say.
    fn now(&self, who: &str, fields: Value) {
        let mut world = self.world();
        let people = world[ANNA]["people"].as_array_mut().unwrap();
        let one = people.iter_mut().find(|person| person["xuid"] == who);
        let one = one.unwrap().as_object_mut().unwrap();
        one.extend(fields.as_object().unwrap().clone());
        self.set("world.json", &world.to_string());
    }

    /// Anna's chats are with this many people whom she does not know.
    fn strangers(&self, count: usize) -> Vec<String> {
        let mut world = self.world();
        let anna = &mut world[ANNA];
        let mut person = anna["people"][7].clone();
        let mut chat = anna["chats"][3].clone();
        let ids = (0..count).map(|n| format!("25000000002{n:05}"));
        let ids: Vec<String> = ids.collect();
        anna["chats"] = json!([]);
        for (n, id) in ids.iter().enumerate() {
            person["xuid"] = json!(id);
            person["gamertag"] = json!(format!("Stranger {n}"));
            person["plain_gamertag"] = person["gamertag"].clone();
            anna["people"].as_array_mut().unwrap().push(person.clone());
            chat["id"] = json!(format!("c0000000-0000-4000-8000-0000000{n:05}"));
            chat["people"] = json!([id]);
            chat["messages"][0]["sender"] = json!(id);
            chat["messages"][0]["at"] = json!(format!("2026-12-24T10:{:02}:00Z", 59 - n));
            anna["chats"].as_array_mut().unwrap().push(chat.clone());
        }
        self.set("world.json", &world.to_string());
        ids
    }

    /// Whom Anna's bar looked up, and when.
    fn looked_up(&self) -> Vec<(f64, String)> {
        let text = std::fs::read_to_string(self.path("asked")).unwrap_or_default();
        let lines = text.lines().map(|line| {
            let line: (f64, String, String, Value) = serde_json::from_str(line).unwrap();
            line
        });
        let people = lines.filter(|(_, player, command, _)| player == ANNA && command == "person");
        people
            .map(|(at, _, _, input)| (at, input["xuid"].as_str().unwrap().into()))
            .collect()
    }

    /// What it was asked: the account, the command and the input.
    fn asked(&self) -> Vec<(String, String, Value)> {
        let text = std::fs::read_to_string(self.path("asked")).unwrap_or_default();
        text.lines()
            .map(|line| {
                let (_, player, command, input): (f64, _, _, _) =
                    serde_json::from_str(line).unwrap();
                (player, command, input)
            })
            .collect()
    }

    fn count(&self, player: &str, command: &str) -> usize {
        let asked = self.asked();
        asked
            .iter()
            .filter(|(p, c, _)| p == player && c == command)
            .count()
    }

    /// What it was asked, once nothing more comes.
    fn at_rest(&self) -> usize {
        let end = Instant::now() + PATIENCE;
        loop {
            let before = self.asked().len();
            // One that was just started may take long to say so.
            std::thread::sleep(Duration::from_millis(2500));
            if self.asked().len() == before {
                return before;
            }
            assert!(Instant::now() < end, "it does not end");
        }
    }

    /// How often it was started for this, with an input or without.
    fn started(&self, command: &str) -> usize {
        let calls = std::fs::read_to_string(self.path("calls")).unwrap_or_default();
        calls.matches(command).count()
    }

    fn config(&self) -> Config {
        Config {
            client: self.path("client"),
            player: Some(ANNA.into()),
            cache: self.path("cache"),
            state: self.path("state"),
            language: None,
            ahead: false,
        }
    }

    fn start(&self) -> Session {
        self.start_as(self.config())
    }

    fn start_as(&self, config: Config) -> Session {
        self.start_at(config, Duration::from_millis(10))
    }

    /// `second` is how long a second takes.
    fn start_at(&self, config: Config, second: Duration) -> Session {
        let (sender, updates) = mpsc::channel();
        let tools = work::Tools {
            timing: Timing {
                second,
                answer: Duration::from_secs(10),
                stop: Duration::from_secs(5),
            },
            // Faces only, in the one size they are shown in.
            fetch: |url| match url.ends_with("&w=100&h=100") {
                true => Ok(b"\x89PNG\r\n\x1a\nrest of it".to_vec()),
                false => Err(Miss::Gone),
            },
            open: |state, player, name| {
                let line = format!("{player} {}", name.unwrap_or("-"));
                std::fs::create_dir_all(state).unwrap();
                std::fs::write(state.join("opened"), line).unwrap();
                Ok("Test Browser".into())
            },
        };
        let send = move |update| {
            let _ = sender.send(update);
        };
        let people = People::start_with(config, tools, Box::new(send)).unwrap();
        Session { people, updates }
    }

    fn saved(&self, player: &str) -> Vec<String> {
        let dir = saved::dir(&self.path("cache"), player);
        let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
        let mut names: Vec<String> = files
            .map(|file| file.file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

struct Session {
    people: People,
    updates: Receiver<Update>,
}

impl Session {
    fn wait<T>(&self, what: &str, mut pick: impl FnMut(News) -> Option<T>) -> T {
        let end = Instant::now() + PATIENCE;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let Ok(update) = self.updates.recv_timeout(left) else {
                panic!("never came: {what}");
            };
            if let Some(found) = self.people.take(update).and_then(&mut pick) {
                return found;
            }
        }
    }

    fn view(&self, what: &str, done: impl Fn(&View) -> bool) -> Arc<View> {
        self.wait(what, |news| match news {
            News::View(view) if done(&view) => Some(view),
            _ => None,
        })
    }

    fn notice(&self) -> Notice {
        self.wait("a notice", |news| match news {
            News::Notice(notice) => Some(notice),
            _ => None,
        })
    }

    /// Nothing was said since the last look, for a while.
    fn is_silent(&self) -> bool {
        a_while();
        let mut news = self.updates.try_iter().filter_map(|u| self.people.take(u));
        !news.any(|news| matches!(news, News::Notice(_)))
    }

    fn show(&self, parts: &[Part]) {
        self.people.send(Command::Show(parts.to_vec()));
    }

    /// With the friends and the requests on the screen.
    fn lists(&self) -> Arc<View> {
        self.show(&[Part::Friends, Part::Requests]);
        self.view("both lists", |view| {
            view.friends.status == Status::Ready && view.requests.status == Status::Ready
        })
    }

    /// Asks for players with this name.
    fn search(&self, view: &View, text: &str) {
        let query = view.query(text).expect("a text to search for");
        self.people.send(Command::Search(query));
    }

    /// What was found for this text, or why nothing was.
    fn found(&self, text: &str) -> Arc<View> {
        self.view(text, |view| {
            let search = view.search.as_ref();
            search.is_some_and(|search| {
                view.query(text).as_ref() == Some(&search.query)
                    && search.found.status != Status::Loading
            })
        })
    }

    /// Opens the chat, and gives the view that takes a message to them.
    fn open(&self, who: &str) -> Arc<View> {
        self.people.send(Command::OpenChat(id(who)));
        self.show(&[Part::Chat, Part::Chats]);
        self.view("open", |view| {
            let is_read = |chat: &Chat| chat.messages.status == Status::Ready;
            view.takes_text(&id(who)) && view.chat.as_ref().is_some_and(is_read)
        })
    }

    fn write(&self, view: &View, who: &str, text: &str) {
        self.people
            .send(view.send_text(&id(who), text).expect(text));
    }

    fn press(&self, items: &[Item], label: &str) {
        let item = items.iter().find(|item| item.label == label);
        self.people.press(item.expect(label));
    }

    /// Ends the worker, and waits for it: it may be saving a list.
    fn finish(self) {
        drop(self.people);
        let end = Instant::now() + PATIENCE;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match self.updates.recv_timeout(left) {
                Ok(_) => {}
                // The other end went with the worker.
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
                Err(mpsc::RecvTimeoutError::Timeout) => panic!("never came: the end"),
            }
        }
    }
}

/// The Player's messages with these words, in the chat and on their way.
fn is_about(view: &View, text: &str) -> bool {
    let search = view.search.as_ref();
    search.is_some_and(|search| view.query(text).as_ref() == Some(&search.query))
}

fn copies(view: &View, text: &str) -> usize {
    let chat = view.chat.iter().flat_map(|chat| &chat.messages.items);
    let chat = chat.filter(|message| message.mine && message.words() == text);
    chat.count() + view.outbox.iter().filter(|own| own.text() == text).count()
}

fn words(groups: &[Vec<Item>]) -> Vec<Vec<&'static str>> {
    groups
        .iter()
        .map(|group| group.iter().map(|item| item.label).collect())
        .collect()
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < end, "never came: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn a_while() {
    std::thread::sleep(Duration::from_millis(700));
}

fn files_with(dir: &Path, text: &str) -> bool {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries.map(|entry| entry.path()).any(|path| {
        if path.is_dir() {
            files_with(&path, text)
        } else {
            let bytes = std::fs::read(path).unwrap();
            String::from_utf8_lossy(&bytes).contains(text)
        }
    })
}

#[test]
fn friends_are_grouped_sorted_and_searched() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    let names = |search: &str| -> Vec<(String, Vec<String>)> {
        view.sections(search)
            .into_iter()
            .map(|s| {
                let names = s.people.iter().map(|p| p.name().to_string());
                (s.title.clone(), names.collect())
            })
            .collect()
    };
    let group = |title: &str, names: &[&str]| {
        let names = names.iter().map(|name| name.to_string());
        (title.to_string(), names.collect::<Vec<_>>())
    };
    assert_eq!(
        names(""),
        [
            group("Online (3)", &["QuietMaple", "Amber Fox", "Ștefan 猫"]),
            group("Offline (2)", &["Slow Comet", "Zinc Otter"]),
        ]
    );
    assert_eq!(names(" ann ex"), [group("Friends (1)", &["QuietMaple"])]);
    assert_eq!(names("ȘTEFAN"), [group("Friends (1)", &["Ștefan 猫"])]);
    assert_eq!(names("nobody"), [group("Friends (0)", &[])]);

    assert_eq!(view.player.as_deref(), Some("Anna"));
    assert_eq!(view.requests_received, Some(2));
    let person = |number| view.person(&id(number)).unwrap();
    assert_eq!(person(CAT).line(), "Sandbox Harbour");
    assert_eq!(person("2500000000000005").line(), "Offline");
    assert_eq!(person(KITE).line(), "");
    assert_eq!(person(MAPLE).badge(), Badge::FavoriteOnline);
    assert_eq!(person(KITE).suffix(), Some("#77"));
    assert!(person(AMBER).has_open_party());
}

#[test]
fn a_menu_has_what_can_be_done_in_order() {
    let client = Client::new();
    let session = client.start();
    session.show(&[Part::Friends, Part::Requests, Part::Parties]);
    let view = session.view("all lists", |view| {
        view.friends.status == Status::Ready
            && view.requests.status == Status::Ready
            && view.in_party == Some(false)
    });
    assert_eq!(
        words(&view.menu(&id(AMBER))),
        [
            vec!["Join party on Xbox.com"],
            vec!["View chat", "Invite to new party on Xbox.com"],
            vec!["Favorite", "View profile"],
        ]
    );
    assert_eq!(
        words(&view.card_menu(&id(MAPLE))),
        [
            vec!["View chat", "Invite to new party on Xbox.com"],
            vec!["Unfavorite", "Open profile on Xbox.com"],
            vec!["Remove friend", "Block"],
        ]
    );
    let menu = view.menu(&id(KITE));
    assert_eq!(
        words(&menu)[0],
        ["Accept friend request", "Decline friend request"]
    );
    assert_eq!(words(&menu).last().unwrap(), &["Block"]);
    // Somebody nothing is known about.
    assert_eq!(
        words(&view.menu(&id("77"))),
        [
            vec!["View chat", "Invite to new party on Xbox.com"],
            vec!["View profile"],
        ]
    );

    // What cannot be undone asks first, and nothing else that changes does.
    for item in view
        .card_menu(&id(MAPLE))
        .concat()
        .iter()
        .chain(&menu.concat())
    {
        if let Act::Change(change) = item.act {
            let asks = matches!(change, Change::RemoveFriend | Change::Block);
            assert_eq!(item.question.is_some(), asks, "{}", item.label);
        }
    }

    let mut blocked = View::clone(&view);
    let entry = &mut blocked.friends.items[0];
    (entry.blocked, entry.friend) = (Some(true), Some(false));
    let who = entry.id.clone();
    assert_eq!(words(&blocked.menu(&who)), [["Unblock", "View profile"]]);
    assert!(!blocked.can_write(&who));

    let mut busy = View::clone(&view);
    busy.busy.insert(id(KITE));
    assert!(busy.request_buttons(&id(KITE)).is_empty());
    assert_eq!(view.request_buttons(&id(KITE)).len(), 2);
}

#[test]
fn one_who_is_in_the_players_party_is_not_asked_to_join() {
    let client = Client::new();
    let session = client.start();
    session.people.set_player(Some(BEN.into()));
    session.show(&[Part::Friends, Part::Parties]);
    let view = session.view("friends and party", |view| {
        view.friends.status == Status::Ready && view.in_party == Some(true)
    });
    let labels = words(&view.menu(&id(AMBER))).concat();
    assert!(!labels.iter().any(|label| label.contains("party")));
    let labels = words(&view.menu(&id("2500000000000040"))).concat();
    assert!(labels.contains(&"Invite to party on Xbox.com"));
    assert_eq!(view.party_name(&view.parties.items[0]), "Amber Fox's party");
}

#[test]
fn only_what_is_shown_is_read_again() {
    let client = Client::new();
    client.rules(json!({"friends": {"refresh_after": 40}, "requests": {"refresh_after": 1}}));
    let session = client.start();
    a_while();
    assert_eq!(client.asked(), [], "read before anybody looked");
    let started = Instant::now();
    session.lists();
    wait_for("the third read", || client.count(ANNA, "friends") >= 3);
    assert!(started.elapsed() >= Duration::from_millis(700), "too soon");
    session.show(&[]);
    let most = 2 + started.elapsed().as_millis() / 300;
    let before = client.at_rest();
    a_while();
    assert_eq!(client.asked().len(), before, "read while hidden");
    // Not below 30 of these seconds, whatever the client says.
    assert!(client.count(ANNA, "requests") as u128 <= most);
}

#[test]
fn friends_can_be_read_ahead_once_with_their_faces() {
    let client = Client::new();
    let mut world = client.world();
    world[ANNA]["people"][0]["picture"] = json!("https://images-eds.xboxlive.com/image?url=7");
    client.set("world.json", &world.to_string());
    let session = client.start_as(Config {
        ahead: true,
        ..client.config()
    });
    session.view("the friends", |view| view.friends.status == Status::Ready);
    let folder = picture_dir(&client.path("cache"));
    wait_for("the face", || pictures::cached(&folder).len() == 1);
    a_while();
    assert_eq!(client.asked().len(), 1);
}

#[test]
fn an_older_client_gets_none_of_these_commands() {
    let client = Client::new();
    client.set("capabilities", r#""achievements-v1""#);
    let session = client.start();
    session.show(&[Part::Friends]);
    let view = session.view("too old", |view| view.support == Support::TooOld);
    assert_eq!(view.friends.failure, Some(Failure::ClientTooOld));
    a_while();
    assert_eq!(client.asked(), []);
}

#[test]
fn ids_go_in_on_stdin_and_are_never_printed() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    session.people.send(Command::OpenCard(id(MAPLE)));
    session.people.send(Command::OpenChat(id(MAPLE)));
    session.show(&[Part::Chats, Part::Chat]);
    let view = session.view("chat and card", |now| {
        now.chat
            .as_ref()
            .is_some_and(|c| c.messages.status == Status::Ready)
            && now.card.as_ref().is_some_and(|c| c.status == Status::Ready)
            && now.chats.status == Status::Ready
            && now.friends.items == view.friends.items
    });
    session.press(&view.menu(&id(COMET)).concat(), "Unfavorite");
    session.notice();
    let asked = client.asked();
    for command in ["person", "conversation", "unfavorite"] {
        let call = asked.iter().find(|(_, c, _)| c == command).unwrap();
        assert!(call.2["xuid"].is_string());
    }
    let calls = std::fs::read_to_string(client.path("calls")).unwrap();
    let printed = format!("{view:?} {:?}", view.card_menu(&id(MAPLE)));
    for secret in ["25000000000", "c0000000-", "6f0d3c1e", "120000000000"] {
        assert!(!calls.contains(secret), "in the arguments: {secret}");
        assert!(!printed.contains(secret), "printed: {secret}");
    }
}

#[test]
fn a_request_is_accepted_once_and_the_person_is_a_friend() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    client.rules(json!({"accept": {"until": "busy"}}));
    let buttons = view.request_buttons(&id(KITE));
    session.press(&buttons, "Accept friend request");
    session.press(&buttons, "Accept friend request");
    session.press(&buttons, "Decline friend request");
    let busy = session.view("busy", |view| view.busy.contains(&id(KITE)));
    assert!(busy.request_buttons(&id(KITE)).is_empty());
    client.set("busy", "");
    // Another person is not held up.
    session.press(&view.request_buttons(&id(BOAT)), "Decline friend request");
    let mut said = [session.notice(), session.notice()];
    said.sort_by_key(|notice| notice.text.clone());
    assert_eq!(said[0].text, "Paper Boat's friend request is declined.");
    assert_eq!(said[1].text, "You and Red Kite are friends now.");
    assert!(said.iter().all(|notice| notice.good));
    let view = session.view("both lists again", |view| {
        view.requests.items.is_empty() && view.friends.items.len() == 6 && view.busy.is_empty()
    });
    assert_eq!(view.requests_received, Some(0));
    assert_eq!(view.person(&id(KITE)).unwrap().friend, Some(true));
    wait_for("fresh lists", || client.count(ANNA, "friends") >= 2);
    assert_eq!(client.count(ANNA, "accept"), 1);
    assert_eq!(client.count(ANNA, "decline"), 1);
}

#[test]
fn every_other_change_is_made_and_shown() {
    let client = Client::new();
    let session = client.start();
    let who = id(COMET);
    session.lists();
    session.people.send(Command::OpenCard(who.clone()));
    let change = |label: &str, command: &str, done: &dyn Fn(&Person) -> bool| {
        // The card of somebody who is no friend has to be read first.
        let has_it = |view: &View| {
            let items = view.card_menu(&who).concat();
            view.busy.is_empty() && items.iter().any(|item| item.label == label)
        };
        let view = session.view(label, has_it);
        session.press(&view.card_menu(&who).concat(), label);
        let notice = session.notice();
        assert!(notice.good, "{}", notice.text);
        session.view(command, |view| view.person(&who).is_some_and(done));
        assert_eq!(client.count(ANNA, command), 1);
    };
    change("Unfavorite", "unfavorite", &|p| p.favorite == Some(false));
    change("Favorite", "favorite", &|p| p.favorite == Some(true));
    change("Remove friend", "remove-friend", &|p| {
        p.friend == Some(false)
    });
    change("Block", "block", &|p| p.blocked == Some(true));
    change("Unblock", "unblock", &|p| p.blocked == Some(false));
}

#[test]
fn long_lists_come_whole() {
    let client = Client::new();
    let mut world = client.world();
    let anna = &mut world[ANNA];
    let person = anna["people"][0].clone();
    let several = |request: bool, first: usize, count: usize| {
        (first..first + count).map(move |n| {
            let mut one = person.clone();
            one["xuid"] = json!(format!("25000000001{n:05}"));
            one["gamertag"] = json!(format!("Harbour Watch {n:05}"));
            one["plain_gamertag"] = one["gamertag"].clone();
            one["friend"] = json!(!request);
            one["request_received"] = json!(request);
            one
        })
    };
    let friends = several.clone()(false, 0, 1000);
    anna["people"] = friends.chain(several(true, 2000, 200)).collect();
    client.set("world.json", &world.to_string());
    let session = client.start();
    let view = session.lists();
    assert_eq!(view.friends.items.len(), 1000);
    assert_eq!(view.requests.items.len(), 200);
    assert_eq!(view.requests_received, Some(200));
}

#[test]
fn an_answer_from_before_a_change_does_not_undo_it() {
    let client = Client::new();
    client.rules(json!({"friends": {"refresh_after": 1}, "requests": {"refresh_after": 1}}));
    let session = client.start();
    let view = session.lists();
    // The next read has its answer already when the change is made.
    client.rules(json!({"requests": {"wait": 0.5, "refresh_after": 1}}));
    let before = client.count(ANNA, "requests");
    wait_for("a slow read", || client.count(ANNA, "requests") > before);
    session.press(&view.request_buttons(&id(KITE)), "Decline friend request");
    session.notice();
    let end = Instant::now() + Duration::from_millis(1500);
    while let Ok(update) = session
        .updates
        .recv_timeout(end.saturating_duration_since(Instant::now()))
    {
        if let Some(News::View(view)) = session.people.take(update) {
            let is_back = view.requests.items.iter().any(|p| p.id == id(KITE));
            assert!(!is_back, "the request came back");
        }
    }
}

#[test]
fn a_list_that_is_faster_than_the_answer_takes_no_name_away() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    client.rules(json!({"decline": {"wait": 1.5}}));
    session.press(&view.request_buttons(&id(BOAT)), "Decline friend request");
    wait_for("the change", || client.count(ANNA, "decline") == 1);
    // The request is taken back meanwhile, and the list without it comes first.
    let mut world = client.world();
    let people = world[ANNA]["people"].as_array_mut().unwrap();
    let boat = people.iter_mut().find(|person| person["xuid"] == BOAT);
    boat.unwrap()["request_received"] = json!(false);
    client.set("world.json", &world.to_string());
    assert_eq!(
        session.notice().text,
        "Paper Boat's friend request is no longer there. Nothing was changed."
    );
}

#[test]
fn a_request_that_is_gone_is_said_and_read_again() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    client.rules(json!({"accept": {"changed": true}}));
    session.press(&view.request_buttons(&id(KITE)), "Accept friend request");
    let notice = session.notice();
    assert!(!notice.good);
    assert_eq!(
        notice.text,
        "Red Kite's friend request is no longer there. Nothing was changed."
    );
    wait_for("fresh requests", || client.count(ANNA, "requests") >= 2);
    assert_eq!(client.count(ANNA, "accept"), 1);
}

#[test]
fn a_change_without_an_answer_is_looked_up_and_never_repeated() {
    for done in [true, false] {
        let client = Client::new();
        let session = client.start();
        let view = session.lists();
        client.rules(json!({
            "remove-friend": {"code": "timeout", "done": done},
            "person": {"code": "network"},
        }));
        session.press(&view.card_menu(&id(COMET)).concat(), "Remove friend");
        assert!(session.notice().text.contains("did not confirm"));
        // Until it is known, nothing else is offered.
        wait_for("a look that fails", || client.count(ANNA, "person") >= 1);
        client.rules(json!({}));
        let notice = session.notice();
        assert_eq!(notice.good, done);
        let expected = if done {
            "Slow Comet is no longer your friend."
        } else {
            "Slow Comet was not removed. You can try again."
        };
        assert_eq!(notice.text, expected);
        assert_eq!(client.count(ANNA, "remove-friend"), 1);
        assert!(client.count(ANNA, "person") >= 2);
    }
}

#[test]
fn a_change_that_was_refused_says_why_and_how_long_to_wait() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    let rule = json!({"code": "throttled", "retry_after": 500, "outcome": "not-done"});
    client.rules(json!({"block": rule}));
    session.press(&view.card_menu(&id(COMET)).concat(), "Block");
    let text = session.notice().text;
    assert!(text.starts_with("Slow Comet was not blocked."), "{text}");
    assert!(text.ends_with("Try again in 9 minutes."), "{text}");
    // Not even asked while the wait goes on.
    session.press(&view.card_menu(&id(MAPLE)).concat(), "Block");
    assert!(session.notice().text.starts_with("QuietMaple was not"));
    assert_eq!(client.count(ANNA, "block"), 1);
    let view = session.view("nobody busy", |view| view.busy.is_empty());
    assert_eq!(view.friends.items.len(), 5);
}

#[test]
fn nothing_of_one_account_shows_up_at_the_other() {
    let client = Client::new();
    let session = client.start();
    let parts = [
        Part::Friends,
        Part::Requests,
        Part::Chats,
        Part::Chat,
        Part::Parties,
        Part::Invites,
    ];
    let old = session.lists();
    session.show(&parts);
    session.people.send(Command::OpenChat(id(CAT)));
    session.people.send(Command::OpenCard(id(MAPLE)));
    session.view("everything of Anna's", |view| {
        view.chats.status == Status::Ready
            && view.invites.status == Status::Ready
            && view
                .card
                .as_ref()
                .is_some_and(|c| c.status == Status::Ready)
            && view.chat.as_ref().is_some_and(|c| c.has_older)
    });
    // Reads and a change of hers are on their way when Ben comes.
    let slow = json!({"wait": 0.6});
    client.rules(json!({
        format!("accept {ANNA}"): slow, format!("person {ANNA}"): slow,
        format!("conversation {ANNA}"): slow, format!("friends {ANNA}"): slow,
    }));
    session.press(&old.request_buttons(&id(KITE)), "Accept friend request");
    session.people.send(Command::OpenCard(id(CAT)));
    session.people.send(Command::OlderMessages);
    wait_for("the change", || client.count(ANNA, "accept") == 1);
    session.people.set_player(Some(BEN.into()));
    // A press on what is still on the screen of hers.
    session.press(&old.request_buttons(&id(BOAT)), "Accept friend request");

    // Long enough for the answers about her, and until his lists are there.
    let hers_are_in = Instant::now() + Duration::from_secs(2);
    let mut end = hers_are_in + PATIENCE;
    let mut last = None;
    while let Ok(update) = session
        .updates
        .recv_timeout(end.saturating_duration_since(Instant::now()))
    {
        match session.people.take(update) {
            Some(News::View(view)) => {
                if view.friends.status == Status::Ready && view.requests.status == Status::Ready {
                    end = hers_are_in;
                }
                assert!(view.chat.is_none() && view.card.is_none());
                assert!(view.busy.is_empty());
                assert_ne!(view.player.as_deref(), Some("Anna"));
                let text = serde_json::to_string(&*view).unwrap();
                for hers in [
                    "QuietMaple",
                    "Red Kite",
                    "Message 4",
                    "All of us",
                    KITE,
                    CAT,
                ] {
                    assert!(!text.contains(hers), "{hers}");
                }
                last = Some(view);
            }
            Some(other) => panic!("news of Anna's: {other:?}"),
            None => {}
        }
    }
    let view = last.unwrap();
    assert_eq!(view.player.as_deref(), Some("Ben"));
    assert_eq!(view.friends.items.len(), 2);
    assert_eq!(view.requests.items[0].id, id(LANTERN));
    assert_eq!(client.count(BEN, "accept"), 0);
    // The change was made, once, for Anna.
    assert_eq!(client.count(ANNA, "accept"), 1);

    // Back again: her lists are there at once, and in full.
    client.rules(json!({format!("friends {ANNA}"): {"wait": 1.0}}));
    session.people.set_player(Some(ANNA.into()));
    let view = session.view("her saved friends", |view| !view.friends.items.is_empty());
    assert!(view.person(&id(MAPLE)).is_some());
    assert!(view.chats.items.is_empty() && view.friends.as_of.is_some());
    session.view("her chats", |view| view.chats.items.len() == 4);
}

#[test]
fn switching_back_and_forth_fast_ends_at_the_last_one() {
    let client = Client::new();
    let session = client.start();
    session.show(&[Part::Friends]);
    for _ in 0..10 {
        session.people.set_player(Some(BEN.into()));
        session.people.set_player(Some(ANNA.into()));
    }
    session.people.set_player(Some(BEN.into()));
    let view = session.view("Ben's friends", |view| view.friends.status == Status::Ready);
    assert!(view.person(&id("2500000000000040")).is_some());
    assert!(view.person(&id(MAPLE)).is_none());
    // A switch does not get around the least time between two reads.
    assert!(client.asked().len() <= 5, "{}", client.asked().len());
}

#[test]
fn a_wait_xbox_asked_for_outlives_a_switch() {
    let client = Client::new();
    client.rules(json!({
        format!("chats {ANNA}"): {}, format!("conversations {ANNA}"):
            {"code": "throttled", "retry_after": 1000},
    }));
    let session = client.start();
    session.show(&[Part::Chats]);
    let throttled = |view: &View| matches!(view.chats.status, Status::Throttled { .. });
    session.view("a throttle", throttled);
    session.people.set_player(Some(BEN.into()));
    session.view("Ben's chats", |view| view.chats.status == Status::Ready);
    session.people.set_player(Some(ANNA.into()));
    let view = session.view("still throttled", throttled);
    assert_eq!(view.chats.failure, Some(Failure::Throttled));
    session.people.send(Command::Refresh);
    a_while();
    assert_eq!(client.count(ANNA, "conversations"), 1);
}

#[test]
fn nothing_of_a_player_who_signs_out_stays() {
    let client = Client::new();
    let session = client.start();
    session.lists();
    wait_for("the files", || client.saved(ANNA).len() == 2);
    client.rules(json!({"friends": {"wait": 0.5}, "decline": {"wait": 0.5}}));
    let before = client.count(ANNA, "friends");
    wait_for("a slow read", || client.count(ANNA, "friends") > before);
    // As the window does it: the files first, then the worker.
    super::super::forget(&client.path("cache"), Some(ANNA));
    session.people.signed_out(Some(ANNA));
    let end = Instant::now() + Duration::from_secs(1);
    while let Ok(update) = session
        .updates
        .recv_timeout(end.saturating_duration_since(Instant::now()))
    {
        if let Some(News::View(view)) = session.people.take(update) {
            assert_eq!(view.support, Support::Trouble(Failure::NoPlayer));
            assert!(view.friends.items.is_empty() && view.player.is_none());
        }
    }
    assert_eq!(client.saved(ANNA), [""; 0]);
    // Another's sign-out is not this one's.
    session.people.set_player(Some(BEN.into()));
    session.people.signed_out(Some(ANNA));
    session.view("Ben's friends", |view| view.friends.items.len() == 2);
}

#[test]
fn a_sign_in_that_is_gone_clears_everything() {
    let client = Client::new();
    let session = client.start();
    session.lists();
    wait_for("the files", || client.saved(ANNA).len() == 2);
    client.rules(json!({"conversations": {"code": "signed-out"}}));
    session.show(&[Part::Friends, Part::Chats]);
    let view = session.view("signed out", |view| {
        view.friends.failure == Some(Failure::SignedOut)
    });
    assert_eq!(view.friends.status, Status::SignInNeeded);
    assert!(view.friends.items.is_empty() && view.requests.items.is_empty());
    assert_eq!(client.saved(ANNA), [""; 0]);
}

#[test]
fn saved_lists_come_at_once_and_chats_are_not_saved() {
    let client = Client::new();
    let session = client.start();
    session.lists();
    session.people.send(Command::OpenChat(id(MAPLE)));
    session.show(&[Part::Friends, Part::Chats, Part::Chat, Part::Invites]);
    session.view("the chat", |view| {
        view.chats.status == Status::Ready
            && view.invites.status == Status::Ready
            && view
                .chat
                .as_ref()
                .is_some_and(|c| c.messages.items.len() == 3)
            // Looked up for the chats, and kept as well.
            && view.name(&id(GLASS)) == "River Glass"
    });
    session.finish();
    let files = client.saved(ANNA);
    assert_eq!(files.len(), 3, "{files:?}");
    assert!(files.contains(&"people-names.json".into()), "{files:?}");
    for private in ["Ready in five", "Up for a round", "stranger", "0a1b2c3d"] {
        assert!(!files_with(&client.path("cache"), private), "{private}");
    }
    client.rules(json!({"friends": {"code": "network"}, "requests": {"code": "network"}}));
    let session = client.start();
    let first = session.view("the first view", |_| true);
    assert_eq!(first.friends.items.len(), 5);
    assert!(first.friends.as_of.is_some());
    session.show(&[Part::Friends]);
    let view = session.view("a failure", |view| view.friends.failure.is_some());
    assert_eq!(view.friends.items.len(), 5);
    assert!(view.friends.stale);
    // Without a connection only what needs none of it is there.
    assert_eq!(view.friends.failure, Some(Failure::Network));
    assert!(!words(&view.menu(&id(MAPLE)))
        .concat()
        .contains(&"Unfavorite"));
}

#[test]
fn a_chat_opens_grows_and_is_marked_read_once() {
    let client = Client::new();
    let session = client.start();
    session.people.send(Command::OpenChat(id(CAT)));
    session.show(&[Part::Chats, Part::Chat]);
    let shown = |view: &View| view.chat.as_ref().map_or(0, |c| c.messages.items.len());
    session.view("the newest", |view| shown(view) == 20);
    session.people.send(Command::OlderMessages);
    session.view("more", |view| shown(view) == 40);
    session.people.send(Command::OlderMessages);
    let view = session.view("all", |view| shown(view) == 45);
    let chat = view.chat.as_ref().unwrap();
    assert!(!chat.has_older && !chat.unread);
    let said: Vec<String> = chat.messages.items.iter().map(Message::words).collect();
    let expected: Vec<String> = (0..45).map(|n| format!("Message {n}")).collect();
    assert_eq!(said, expected);
    // Reading the newest page again keeps the older ones.
    let before = client.count(ANNA, "conversation");
    wait_for("another read", || {
        client.count(ANNA, "conversation") >= before + 2
    });
    session.people.send(Command::CloseChat);
    let view = session.view("closed", |view| view.chat.is_none());
    assert_eq!(view.unread_chats(), 2);

    session.people.send(Command::OpenChat(id(MAPLE)));
    let view = session.view("an unread one", |view| {
        view.chat.as_ref().is_some_and(|chat| chat.unread)
    });
    let last = view.chat.as_ref().unwrap().messages.items.last().unwrap();
    assert_eq!(last.words(), "Picture");
    session.people.send(Command::MarkRead);
    session.people.send(Command::MarkRead);
    let view = session.view("read", |view| {
        view.chat.as_ref().is_some_and(|chat| !chat.unread) && view.unread_chats() == 1
    });
    assert_eq!(view.chat_name(&view.chats.items[0]), "QuietMaple");
    assert_eq!(client.count(ANNA, "mark-read"), 1);

    // Nobody has written yet: not an error.
    session.people.send(Command::OpenChat(id(AMBER)));
    session.view("an empty one", |view| {
        let chat = view.chat.as_ref().filter(|chat| chat.person == id(AMBER));
        chat.is_some_and(|c| c.messages.status == Status::Ready && c.messages.items.is_empty())
    });
}

#[test]
fn a_name_that_a_chat_needs_is_looked_up_once() {
    let client = Client::new();
    let session = client.start();
    session.show(&[Part::Friends, Part::Chats]);
    let view = session.view("a stranger's name", |view| {
        view.chats.items.len() == 4 && view.name(&id(GLASS)) == "River Glass"
    });
    let stranger = &view.chats.items[3];
    assert!(stranger.from_stranger);
    assert_eq!(view.chat_name(stranger), "River Glass");
    assert_eq!(stranger.preview(), "Hello from a stranger");
    assert_eq!(view.chat_name(&view.chats.items[2]), "Group chat");
    a_while();
    let strangers = client.asked();
    let of_glass = |(_, c, i): &&(String, String, Value)| c == "person" && i["xuid"] == GLASS;
    assert_eq!(strangers.iter().filter(of_glass).count(), 1);
}

#[test]
fn names_are_kept_for_the_next_game_and_looked_up_again() {
    let client = Client::new();
    let strangers = client.strangers(3);
    let [renamed, blocked, old] = [0, 1, 2].map(|n| id(&strangers[n]));
    let face = "https://images-eds-ssl.xboxlive.com/image?url=stranger";
    client.now(&strangers[0], json!({"picture": face}));
    client.now(&strangers[1], json!({"blocked": true}));
    let knows = |view: &View| strangers.iter().all(|one| view.person(&id(one)).is_some());
    let session = client.start();
    session.show(&[Part::Chats]);
    session.view("all of them", knows);
    session.finish();
    assert_eq!(client.saved(ANNA), ["people-names.json"]);
    assert!(!files_with(&client.path("cache"), "Hello from"));

    // The next game has them at once, but only who they are.
    client.now(&strangers[0], json!({"gamertag": "Renamed"}));
    let session = client.start();
    let first = session.view("the first view", |_| true);
    assert!(knows(&first));
    assert_eq!(first.name(&renamed), "Stranger 0");
    let one = first.person(&renamed).unwrap();
    assert_eq!(one.picture.as_deref(), Some(face));
    assert!(one.friend.is_none() && one.presence.is_none());
    assert!(first.person(&blocked).unwrap().blocked.is_none());
    session.show(&[Part::Chats]);
    session.view("what Xbox says now", |view| {
        let last = view.person(&old).unwrap();
        view.name(&renamed) == "Renamed" && !view.can_write(&blocked) && last.friend.is_some()
    });
    a_while();
    assert_eq!(client.looked_up().len(), 6, "each once a game");
    session.finish();

    // Not one that is too old, or from the future.
    let file = saved::dir(&client.path("cache"), ANNA).join("people-names.json");
    let mut kept: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let day = 24 * 60 * 60;
    for name in kept["what"].as_array_mut().unwrap() {
        let which = strangers
            .iter()
            .position(|one| name["who"]["xuid"] == **one);
        name["at"] = json!(now_unix() as i64 - [day, -day, 31 * day][which.unwrap()]);
    }
    std::fs::write(&file, kept.to_string()).unwrap();
    let session = client.start();
    let first = session.view("the first view", |_| true);
    assert_eq!(first.name(&renamed), "Renamed");
    assert!(first.person(&blocked).is_none() && first.person(&old).is_none());
    // Nothing of them outlives the sign-out.
    super::super::forget(&client.path("cache"), Some(ANNA));
    session.people.signed_out(Some(ANNA));
    session.finish();
    assert_eq!(client.saved(ANNA), [""; 0]);
}

#[test]
fn whoever_has_no_name_is_looked_up_before_those_with_a_kept_one() {
    let client = Client::new();
    let strangers = client.strangers(3);
    let knows = |view: &View| strangers.iter().all(|one| view.person(&id(one)).is_some());
    let session = client.start();
    session.show(&[Part::Chats]);
    session.view("all of them", knows);
    session.finish();
    let (_, last) = client.looked_up()[2].clone();
    let file = saved::dir(&client.path("cache"), ANNA).join("people-names.json");
    let mut kept: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let names = kept["what"].as_array_mut().unwrap();
    names.retain(|name| name["who"]["xuid"] != *last);
    std::fs::write(&file, kept.to_string()).unwrap();
    let session = client.start();
    session.show(&[Part::Chats]);
    session.view("all of them again", knows);
    session.finish();
    assert_eq!(client.looked_up()[3].1, last);
}

#[test]
fn a_newer_name_leaves_the_rest_as_it_was() {
    let mut known = Person::named(id("7"), Some("Stranger 0".into()));
    known.picture = Some("https://example.invalid/7".into());
    let before = known.clone();
    known.take_name(&Person::named(id("7"), None));
    assert_eq!(known, before);
    known.take_name(&Person::named(id("7"), Some("Renamed".into())));
    assert_eq!((known.name(), &known.picture), ("Renamed", &before.picture));
}

#[test]
fn names_are_looked_up_one_by_one_and_first_those_on_the_screen() {
    let client = Client::new();
    let strangers = client.strangers(12);
    let session = client.start();
    let seen: Vec<_> = strangers[8..10].iter().map(|one| id(one)).collect();
    session.people.send(Command::Names(seen));
    session.show(&[Part::Chats]);
    wait_for("four names", || client.looked_up().len() >= 4);
    session.show(&[Part::Friends]);
    a_while();
    let hidden = client.looked_up().len();
    a_while();
    assert_eq!(client.looked_up().len(), hidden, "asked while hidden");
    session.show(&[Part::Chats]);
    session.view("all of them", |view| {
        strangers.iter().all(|one| view.person(&id(one)).is_some())
    });
    let asked = client.looked_up();
    let order: Vec<_> = asked.iter().map(|(_, one)| one).collect();
    let rest = strangers[..8].iter().chain(&strangers[10..]);
    let expected: Vec<_> = strangers[8..10].iter().chain(rest).collect();
    assert_eq!(order, expected);
    for pair in asked.windows(2) {
        // 3 of these seconds after the answer.
        let apart = pair[1].0 - pair[0].0;
        assert!(apart >= 0.03, "only {apart} s apart");
    }
}

#[test]
fn names_wait_as_long_as_xbox_asks_and_are_kept_until_the_sign_out() {
    let client = Client::new();
    let strangers = client.strangers(6);
    let session = client.start();
    let knows = |view: &View, count: usize| {
        let mut all = strangers.iter().take(count);
        all.all(|one| view.person(&id(one)).is_some())
    };
    session.show(&[Part::Chats]);
    session.view("two names", |view| knows(view, 2));
    client.rules(json!({"person": {"code": "throttled", "retry_after": 200}}));
    let refused = client.looked_up().len() + 1;
    wait_for("the one that is refused", || {
        client.looked_up().len() == refused
    });
    a_while();
    client.rules(json!({}));
    let there_and_back = || {
        session.people.set_player(Some(BEN.into()));
        session.view("Ben", |view| view.player.as_deref() == Some("Ben"));
        session.people.set_player(Some(ANNA.into()));
    };
    there_and_back();
    // The names are there again, and the wait goes on.
    let view = session.view("Anna's chats", |view| view.chats.status == Status::Ready);
    assert!(knows(&view, 2));
    session.view("the last one", |view| {
        view.person(&id(&strangers[5])).is_some()
    });
    let asked = client.looked_up();
    assert!(asked[refused].0 - asked[refused - 1].0 >= 2.0, "too soon");
    let mut once: Vec<_> = asked.iter().map(|(_, one)| one).collect();
    // The one who was refused is asked about again, and nobody else.
    once.remove(refused - 1);
    once.sort();
    once.dedup();
    assert_eq!((once.len(), asked.len()), (6, 7));

    super::super::forget(&client.path("cache"), Some(ANNA));
    session.people.signed_out(Some(ANNA));
    session.people.set_player(Some(ANNA.into()));
    let view = session.view("Anna's chats", |view| view.chats.status == Status::Ready);
    assert!(!knows(&view, 1), "a name outlived the sign-out");
    // Also when somebody else is shown by then.
    session.view("a name", |view| knows(view, 1));
    session.people.set_player(Some(BEN.into()));
    super::super::forget(&client.path("cache"), Some(ANNA));
    session.people.signed_out(Some(ANNA));
    session.people.set_player(Some(ANNA.into()));
    let view = session.view("Anna's chats", |view| view.chats.status == Status::Ready);
    assert!(!knows(&view, 1), "a name outlived the sign-out");
}

#[test]
fn a_card_has_what_the_person_shows() {
    let client = Client::new();
    let session = client.start();
    session.lists();
    session.people.send(Command::OpenCard(id(MAPLE)));
    let ready = |view: &View| {
        let card = view.card.as_ref();
        card.is_some_and(|card| card.status == Status::Ready)
    };
    let view = session.view("the card", ready);
    let card = view.card.as_ref().unwrap();
    assert_eq!(
        card.about.bio.as_deref(),
        Some("Evenings only\nand weekends")
    );
    assert_eq!(card.about.friends, Some(31));
    let game = card.recent_games[0].achievements.as_ref().unwrap();
    assert_eq!((game.unlocked, game.percent), (Some(12), Some(25)));
    session.people.send(Command::OpenCard(id(KITE)));
    let view = session.view("another", |view| {
        ready(view) && view.card.as_ref().unwrap().person == id(KITE)
    });
    let card = view.card.as_ref().unwrap();
    assert_eq!(card.games_failure, Some(Failure::Forbidden));
    assert!(card.recent_games.is_empty());
}

#[test]
fn an_answer_that_makes_no_sense_is_a_failure() {
    let client = Client::new();
    client.rules(json!({"friends": {"raw": "{}"}, "requests": {"raw": "<html>"}}));
    let session = client.start();
    session.show(&[Part::Friends, Part::Requests]);
    let view = session.view("both failures", |view| {
        view.friends.failure.is_some() && view.requests.failure.is_some()
    });
    assert_eq!(view.friends.failure, Some(Failure::BadResponse));
}

#[test]
fn xboxs_page_opens_for_the_player_and_explains_itself_first() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    let item = view
        .card_menu(&id(CAT))
        .concat()
        .into_iter()
        .find(|item| item.label == "Open profile on Xbox.com")
        .unwrap();
    let question = item.question.as_ref().unwrap();
    assert!(question.text.contains("sign-in of its own"));
    assert!(question.text.contains("as Anna"));
    session.people.press(&item);
    let notice = session.notice();
    assert_eq!(notice.text, "Xbox's page opens in Test Browser.");
    let opened = std::fs::read_to_string(client.path("state/opened")).unwrap();
    assert_eq!(opened, format!("{ANNA} Ștefan 猫7"));
    // Known from now on, for this Player.
    session.people.send(Command::OpenCard(id(CAT)));
    let view = session.view("known", |view| view.page_known && view.card.is_some());
    assert_eq!(
        view.card_menu(&id(CAT))
            .concat()
            .into_iter()
            .find(|item| item.label == "Open profile on Xbox.com")
            .unwrap()
            .question,
        None
    );
    session.people.press(&view.page_button());
    session.notice();
    let opened = std::fs::read_to_string(client.path("state/opened")).unwrap();
    assert_eq!(opened, format!("{ANNA} -"));
    session.people.set_player(Some(BEN.into()));
    let view = session.view("Ben", |view| view.player.as_deref() == Some("Ben"));
    assert!(view.page_button().question.is_some());
}

#[test]
fn send_once_and_read_back_from_the_same_player() {
    let client = Client::new();
    let session = client.start();
    session.lists();
    session.people.send(Command::OpenChat(id(MAPLE)));
    session.show(&[Part::Chat, Part::Chats]);
    let view = session.view("open", |v| v.chat.is_some());
    assert!(view.send_text(&id(CAT), "wrong chat").is_none());
    assert!(view.send_text(&id(MAPLE), "  ").is_none());
    assert!(view.send_text(&id(MAPLE), &"a".repeat(257)).is_none());
    let command = view.send_text(&id(MAPLE), "Salut 👋").unwrap();
    assert!(!format!("{command:?}").contains("Salut"));
    session.people.send(command.clone());
    session.people.send(command);
    session.view("sent", |v| {
        v.chat.as_ref().is_some_and(|c| {
            c.messages
                .items
                .iter()
                .any(|m| m.mine && m.words() == "Salut 👋")
        })
    });
    assert_eq!(client.count(ANNA, "send-message"), 1);
    assert!(!files_with(&client.path("cache"), "Salut"));
}

#[test]
fn only_a_text_that_can_go_out_now_is_taken() {
    let client = Client::new();
    let session = client.start();
    session.lists();
    session.people.send(Command::OpenChat(id(COMET)));
    session.show(&[Part::Chat]);
    let open = session.view("open", |v| v.takes_text(&id(COMET)));
    assert!(open.send_text(&id(COMET), "Hi\nthere").is_some());
    assert!(!open.takes_text(&id(MAPLE)), "another chat is open");
    assert_eq!(text_problem(&"é".repeat(256)), None);
    for text in ["a".repeat(257), "bell\u{7}".into(), "\u{85}".into()] {
        assert!(text_problem(&text).is_some(), "{text:?}");
        assert!(open.send_text(&id(COMET), &text).is_none(), "{text:?}");
    }
    // While something else is being done with them.
    client.rules(json!({"unfavorite": {"wait": 0.5}}));
    session.press(&open.menu(&id(COMET)).concat(), "Unfavorite");
    let busy = session.view("busy", |v| v.busy.contains(&id(COMET)));
    assert!(busy.can_write(&id(COMET)) && !busy.takes_text(&id(COMET)));
    assert!(busy.send_text(&id(COMET), "Hi").is_none());
    session.view("done", |v| v.takes_text(&id(COMET)));
}

/// With each kind of client.
fn both(test: impl Fn(&Client, bool)) {
    for has_session in [true, false] {
        let client = Client::new();
        client.set(
            "capabilities",
            if has_session { NEWEST } else { OLDER_CLIENT },
        );
        test(&client, has_session);
    }
}

#[test]
fn a_message_is_shown_at_once_and_never_twice_or_not_at_all() {
    both(|client, has_session| {
        let session = client.start();
        session.lists();
        // Readings come all the time while each message takes its time.
        client.rules(json!({"send-message": {"wait": 0.4}, "conversation": {"refresh_after": 5}}));
        let mut view = session.open(MAPLE);
        let texts = ["one", "two", "three"];
        for (n, text) in texts.iter().enumerate() {
            session.write(&view, MAPLE, text);
            view = session.view("it at once", |view| copies(view, text) == 1);
            assert_eq!(view.outbox.len(), n + 1, "none has arrived so soon");
            assert!(view.takes_text(&id(MAPLE)), "the next one can be typed");
        }
        let notes: Vec<String> = view.outbox.iter().map(Outgoing::note).collect();
        assert_eq!(notes, ["Sending…"; 3]);
        let view = session.view("all of them from Xbox", |view| {
            for text in texts {
                assert_eq!(copies(view, text), 1, "{text}: {:?}", view.outbox);
            }
            view.outbox.is_empty()
        });
        let said = view.chat.as_ref().unwrap().messages.items.iter();
        let said: Vec<String> = said.map(Message::words).collect();
        assert_eq!(said[said.len() - 3..], texts);
        assert_eq!(client.count(ANNA, "send-message"), 3);
        assert_eq!(client.count(ANNA, "chat-session"), usize::from(has_session));
        let calls = std::fs::read_to_string(client.path("calls")).unwrap();
        let sends = calls.matches("social send-message").count();
        assert_eq!(sends, if has_session { 0 } else { 3 });
    });
}

#[test]
fn a_message_that_was_not_sent_stays_and_says_why_and_blames_nobody_by_guess() {
    both(|client, _| {
        let session = client.start();
        session.lists();
        let mut view = session.open(COMET);
        for (rule, note) in [
            (
                json!({"code": "forbidden", "outcome": "not-done"}),
                "Not sent. Xbox's privacy and safety settings do not allow it.",
            ),
            (
                json!({"code": "refused", "outcome": "not-done"}),
                "Not sent. ",
            ),
            (
                json!({"code": "timeout"}),
                "Delivery uncertain. Check the chat",
            ),
        ] {
            client.rules(json!({"send-message": rule}));
            let before = client.count(ANNA, "send-message");
            session.write(&view, COMET, "Hi");
            let stuck = |view: &View| view.outbox.first().is_some_and(Outgoing::is_stuck);
            view = session.view("what became of it", stuck);
            let own = &view.outbox[0];
            assert!(own.note().starts_with(note), "{}", own.note());
            assert!(!own.note().contains("..") && own.text() == "Hi");
            // It is somebody's turn now, and nobody else's.
            a_while();
            assert_eq!(client.count(ANNA, "send-message"), before + 1);
            session.people.send(Command::TakeBack(own.key()));
            view = session.view("the field alone", |view| view.outbox.is_empty());
        }
        // In place of a notice, which would be over the buttons.
        client.rules(
            json!({"send-message": {"code": "refused", "outcome": "not-done", "wait": 0.3}}),
        );
        session.write(&view, COMET, "Bye");
        session.people.send(Command::CloseChat);
        let notice = session.notice();
        assert!(notice.text.starts_with("Message to Slow Comet not sent. "));
        assert!(!notice.good && !notice.text.contains(".."));
        let view = session.open(COMET);
        assert_eq!(view.outbox[0].text(), "Bye", "it waits in its chat");
    });
}

#[test]
fn those_behind_one_that_failed_wait_for_a_person_and_go_once() {
    both(|client, _| {
        let session = client.start();
        session.lists();
        let view = session.open(MAPLE);
        client.rules(
            json!({"send-message": {"code": "refused", "outcome": "not-done", "wait": 0.3}}),
        );
        for text in ["one", "two"] {
            session.write(&view, MAPLE, text);
        }
        let view = session.view("both", |view| {
            view.outbox.len() == 2 && view.outbox.iter().all(Outgoing::is_stuck)
        });
        assert!(session.is_silent(), "the chat says it");
        assert_eq!(client.count(ANNA, "send-message"), 1);
        client.rules(json!({}));
        for own in &view.outbox {
            // A press too many does nothing.
            session.people.send(Command::SendAgain(own.key()));
            session.people.send(Command::SendAgain(own.key()));
            session.people.send(Command::TakeBack(own.key()));
        }
        let view = session.view("both in the chat", |view| view.outbox.is_empty());
        assert_eq!((copies(&view, "one"), copies(&view, "two")), (1, 1));
        let asked = client.asked();
        let sent = asked
            .iter()
            .filter(|(_, command, _)| command == "send-message");
        let sent: Vec<&str> = sent
            .map(|(.., input)| input["text"].as_str().unwrap())
            .collect();
        assert_eq!(sent, ["one", "one", "two"]);
    });
}

#[test]
fn a_wait_that_xbox_asked_for_holds_back_the_next_message() {
    both(|client, _| {
        let session = client.start();
        session.lists();
        let view = session.open(MAPLE);
        client.rules(json!({"send-message":
            {"code": "throttled", "retry_after": 1000, "outcome": "not-done", "wait": 0.5}}));
        session.write(&view, MAPLE, "one");
        wait_for("the first", || client.count(ANNA, "send-message") == 1);
        // To somebody else, before the answer.
        let view = session.open(COMET);
        session.write(&view, COMET, "two");
        let is_stuck = |view: &View| view.outbox.first().is_some_and(Outgoing::is_stuck);
        let view = session.view("the wait", is_stuck);
        let note = view.outbox[0].note();
        assert!(note.starts_with("Not sent. Xbox asked to wait "), "{note}");
        // And one that is written only now.
        session.people.send(Command::TakeBack(view.outbox[0].key()));
        let view = session.view("the field alone", |view| view.outbox.is_empty());
        session.write(&view, COMET, "three");
        let view = session.view("the wait", is_stuck);
        let note = view.outbox[0].note();
        assert!(note.starts_with("Not sent. Xbox asked to wait "), "{note}");
        assert_eq!(client.count(ANNA, "send-message"), 1);
    });
}

#[test]
fn one_that_waits_does_not_go_to_somebody_who_was_blocked_meanwhile() {
    let client = Client::new();
    // With the other one each is given to the client at once, and Xbox is asked.
    client.set("capabilities", OLDER_CLIENT);
    let session = client.start();
    session.lists();
    let view = session.open(MAPLE);
    client.rules(json!({"send-message": {"wait": 0.5}, "block": {"wait": 1}}));
    session.write(&view, MAPLE, "one");
    session.write(&view, MAPLE, "two");
    let menu: Vec<Item> = view.card_menu(&id(MAPLE)).into_iter().flatten().collect();
    session.press(&menu, "Block");
    let view = session.view("it is held", |view| {
        view.outbox.first().is_some_and(Outgoing::is_stuck)
    });
    assert_eq!(view.outbox[0].text(), "two");
    assert_eq!(client.count(ANNA, "send-message"), 1);
}

#[test]
fn a_message_that_the_chat_has_before_its_answer_is_there_once() {
    both(|client, _| {
        let session = client.start();
        session.lists();
        client.rules(json!({"send-message": {"answers_until": "go"},
            "conversation": {"refresh_after": 5}}));
        let view = session.open(MAPLE);
        let reads = client.count(ANNA, "conversation");
        session.write(&view, MAPLE, "one");
        wait_for("two readings meanwhile", || {
            client.count(ANNA, "conversation") > reads + 1
        });
        client.set("go", "");
        session.view("it arrived", |view| {
            let is_going = |own: &Outgoing| *own.delivery() == Delivery::Sending;
            if view.outbox.iter().any(is_going) {
                assert_eq!(copies(view, "one"), 1);
            }
            view.outbox.is_empty() && copies(view, "one") == 1
        });
        // The same when its answer does not say whether it arrived.
        client.rules(
            json!({"send-message": {"answers_after": 1.5, "code": "timeout", "done": true},
            "conversation": {"refresh_after": 5}}),
        );
        let view = session.view("a free field", |view| view.takes_text(&id(MAPLE)));
        session.write(&view, MAPLE, "two");
        session.view("it arrived too", |view| {
            assert!(copies(view, "two") <= 1);
            view.outbox.is_empty() && copies(view, "two") == 1
        });
    });
}

#[test]
fn what_was_entered_goes_out_although_ferestre_ends_right_after() {
    both(|client, has_session| {
        let session = client.start();
        session.lists();
        client.rules(json!({"send-message": {"wait": 0.4}}));
        let mut view = session.open(MAPLE);
        for text in ["one", "two", "three"] {
            session.write(&view, MAPLE, text);
            view = session.view("it", |view| copies(view, text) == 1);
        }
        session.finish();
        // An older client is started for each, by somebody who is gone.
        let count = if has_session { 3 } else { 1 };
        wait_for("all of them", || {
            client.count(ANNA, "send-message") == count
        });
        a_while();
        let sent: Vec<String> = client
            .asked()
            .iter()
            .filter(|(_, command, _)| command == "send-message")
            .map(|(.., input)| input["text"].as_str().unwrap().into())
            .collect();
        assert_eq!(sent, ["one", "two", "three"][..count]);
    });
}

#[test]
fn a_short_look_at_something_else_costs_no_sign_in() {
    let client = Client::new();
    // A busy machine takes longer for a short look.
    let session = client.start_at(client.config(), Duration::from_millis(100));
    session.lists();
    for text in ["one", "two", "three"] {
        let view = session.open(MAPLE);
        session.write(&view, MAPLE, text);
        session.view("it in the chat", |view| {
            view.outbox.is_empty() && copies(view, text) == 1
        });
        session.show(if text == "one" { &[] } else { &[Part::Friends] });
        std::thread::sleep(Duration::from_millis(200));
    }
    // Closed with a message on its way, and opened again.
    client.rules(json!({"send-message": {"wait": 0.5}}));
    let view = session.open(MAPLE);
    session.write(&view, MAPLE, "four");
    session.people.send(Command::CloseChat);
    session.view("closed", |view| view.chat.is_none());
    let view = session.open(MAPLE);
    session.write(&view, MAPLE, "five");
    session.view("both in the chat", |view| {
        view.outbox.is_empty() && copies(view, "four") == 1 && copies(view, "five") == 1
    });
    assert_eq!(client.count(ANNA, "chat-session"), 1);
    assert_eq!(client.count(ANNA, "send-message"), 5);
}

#[test]
fn the_process_of_a_chat_ends_with_it_and_finishes_what_was_entered() {
    let client = Client::new();
    let sessions = |what: &str| {
        let text = std::fs::read_to_string(client.path("sessions")).unwrap_or_default();
        text.lines().filter(|line| line.starts_with(what)).count()
    };
    let session = client.start();
    session.lists();
    let mut ends = 0;
    let mut ended = |why: &str| {
        ends += 1;
        wait_for(why, || sessions("end") == ends);
        a_while();
        assert_eq!(sessions("start"), ends, "{why}: there is another one");
    };
    // Closed right after the last word.
    client.rules(json!({"send-message": {"wait": 0.3}}));
    let view = session.open(MAPLE);
    session.write(&view, MAPLE, "one");
    session.write(&view, MAPLE, "two");
    session.people.send(Command::CloseChat);
    ended("a closed chat");
    assert_eq!(client.count(ANNA, "send-message"), 2);
    let calls = std::fs::read_to_string(client.path("calls")).unwrap();
    assert!(
        !calls.contains("social send-message"),
        "both by the process"
    );
    session.open(MAPLE);
    session.show(&[]);
    ended("a hidden view");
    session.open(MAPLE);
    session.people.send(Command::OpenChat(id(COMET)));
    wait_for("the next chat", || {
        sessions("start") == 4 && sessions("end") == 3
    });
    ends = 3;
    let mut ended = |why: &str| {
        ends += 1;
        wait_for(why, || sessions("end") == ends);
    };
    session.show(&[]);
    ended("a hidden view");
    session.open(MAPLE);
    session.people.set_player(Some(BEN.into()));
    ended("another Player");
    session.people.set_player(Some(ANNA.into()));
    session.view("Anna", |view| view.support == Support::Ready);
    session.open(MAPLE);
    session.people.signed_out(Some(ANNA));
    ended("a sign-out");
    session.people.set_player(Some(ANNA.into()));
    session.view("Anna", |view| view.support == Support::Ready);
    session.open(MAPLE);
    session.finish();
    ended("the end of the view");
}

#[test]
fn a_process_that_dies_leaves_doubt_about_one_message_and_the_chat_goes_on() {
    let client = Client::new();
    let session = client.start();
    session.lists();
    let view = session.open(MAPLE);
    client.rules(json!({"chat-session": {"dies": "send-message"}}));
    session.write(&view, MAPLE, "one");
    session.write(&view, MAPLE, "two");
    let view = session.view("a doubt", |view| {
        view.outbox.len() == 2 && view.outbox.iter().all(Outgoing::is_stuck)
    });
    assert_eq!(view.outbox[0].delivery(), &Delivery::Uncertain);
    assert_eq!(view.outbox[1].delivery(), &Delivery::Held);
    assert_eq!(client.count(ANNA, "send-message"), 1, "not again by itself");
    // The commands do it until there is another process.
    session
        .people
        .send(Command::SendAgain(view.outbox[1].key()));
    session.view("the second", |view| {
        copies(view, "two") == 1 && view.outbox.len() == 1
    });
    assert_eq!(client.count(ANNA, "send-message"), 2);
    client.rules(json!({}));
    wait_for("another process", || {
        client.count(ANNA, "chat-session") == 2
    });
}

#[test]
fn a_process_that_cannot_begin_costs_nothing() {
    let client = Client::new();
    client.rules(json!({"chat-session": {"code": "sign-in-failed", "wait": 0.3}}));
    let session = client.start();
    session.lists();
    let view = session.open(MAPLE);
    session.write(&view, MAPLE, "one");
    session.view("it in the chat", |view| {
        copies(view, "one") == 1 && view.outbox.is_empty()
    });
    assert_eq!(client.count(ANNA, "send-message"), 1);
}

#[test]
fn messages_go_out_again_after_signing_in_again() {
    let client = Client::new();
    let session = client.start();
    session.lists();
    let open = session.open(MAPLE);
    // The sign-in goes while the first message is on its way.
    client.rules(json!({"send-message": {"until": "go"}, "friends": {"code": "signed-out"}}));
    session.write(&open, MAPLE, "Hi");
    session.write(&open, MAPLE, "there");
    session.view("both", |view| view.outbox.len() == 2);
    wait_for("the first on its way", || {
        client.count(ANNA, "send-message") == 1
    });
    session.show(&[Part::Chat, Part::Friends]);
    let gone = session.view("signed out", |view| {
        view.friends.failure == Some(Failure::SignedOut)
    });
    assert!(gone.outbox.is_empty());
    wait_for("the end of its sign-in there", || {
        let sessions = std::fs::read_to_string(client.path("sessions"));
        sessions.is_ok_and(|text| text.contains("stop"))
    });
    client.set("go", "");
    // For the one that was still to go.
    let notice = session.notice();
    assert_eq!(notice.text, "The previous Player's message was not sent.");

    client.rules(json!({}));
    session.people.send(Command::Refresh);
    let view = session.open(MAPLE);
    assert_eq!(view.player.as_deref(), Some("Anna"));
    session.write(&view, MAPLE, "again");
    session.view("the next", |view| {
        copies(view, "again") == 1 && view.outbox.is_empty()
    });
}

#[test]
fn a_message_that_fails_after_a_change_of_player_is_told_without_names() {
    both(|client, _| {
        let session = client.start();
        session.lists();
        for (code, outcome, starts) in [
            (
                "refused",
                "not-done",
                "The previous Player's message was not sent.",
            ),
            (
                "network",
                "unknown",
                "Delivery of the previous Player's message is uncertain. ",
            ),
        ] {
            let _ = std::fs::remove_file(client.path("go"));
            client
                .rules(json!({"send-message": {"until": "go", "code": code, "outcome": outcome}}));
            let view = session.open(COMET);
            let before = client.count(ANNA, "send-message");
            session.write(&view, COMET, "Hi");
            wait_for("the message", || {
                client.count(ANNA, "send-message") > before
            });
            // Past the question whether they may write.
            a_while();
            session.people.set_player(Some(BEN.into()));
            a_while();
            client.set("go", "");
            let notice = session.notice();
            assert!(notice.text.starts_with(starts), "{}", notice.text);
            assert!(notice.person.is_none() && !notice.good);
            session.people.set_player(Some(ANNA.into()));
        }
    });
}

#[test]
fn an_uncertain_send_is_not_replayed_or_carried_to_another_player() {
    both(|client, _| {
        let session = client.start();
        session.lists();
        let view = session.open(AMBER);
        client.rules(json!({"send-message": {"code": "network", "done": true},
            "conversation": {"wait": 0.3}}));
        let command = view.send_text(&id(AMBER), "Only for Amber").unwrap();
        session.people.send(command.clone());
        session.view("a doubt", |view| {
            view.outbox
                .first()
                .is_some_and(|own| *own.delivery() == Delivery::Uncertain)
        });
        // It is in the chat, so there is none any more.
        session.view("read back", |view| {
            view.outbox.is_empty() && copies(view, "Only for Amber") == 1
        });
        session.people.send(command.clone());
        session.people.set_player(Some(BEN.into()));
        session.people.send(Command::OpenChat(id(AMBER)));
        session.view("Ben", |v| {
            v.player.as_deref() == Some("Ben") && v.chat.is_some()
        });
        session.people.send(command);
        session.people.send(Command::CloseChat);
        session.view("closed", |v| v.chat.is_none());
        assert_eq!(client.count(ANNA, "send-message"), 1);
        assert_eq!(client.count(BEN, "send-message"), 0);
    });
}

/// Whom a search found, in their order.
fn names(view: &View) -> Vec<&str> {
    let search = view.search.as_ref().expect("a search");
    search.found.items.iter().map(Person::name).collect()
}

#[test]
fn a_search_finds_people_who_are_no_friends_and_they_have_a_name() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    session.search(&view, "  maple ");
    let view = session.found("maple");
    // In Xbox's order, friends among them.
    let all = ["QuietMaple", "Maple Leaf", "Maple Syrup", "Old Maple Grove"];
    assert_eq!(names(&view), all);
    assert_eq!(view.name(&id(LEAF)), "Maple Leaf");
    assert_eq!(view.person(&id(LEAF)).unwrap().suffix(), Some("#12"));
    let asked = client.asked();
    let (_, _, input) = asked.iter().find(|(_, c, _)| c == "search").unwrap();
    assert_eq!(*input, json!({"query": "maple"}));
    let calls = std::fs::read_to_string(client.path("calls")).unwrap();
    assert!(!calls.to_lowercase().contains("maple"), "in the arguments");
    let command = Command::Search(view.query("maple").unwrap());
    assert!(!format!("{command:?}").contains("maple"), "printed");

    // Once is enough for one text.
    session.search(&view, "maple");
    a_while();
    assert_eq!(client.count(ANNA, "search"), 1);
    session.search(&view, "nobody at all");
    assert_eq!(names(&session.found("nobody at all")), [""; 0]);
    session.people.send(Command::CloseSearch);
    let view = session.view("no search", |view| view.search.is_none());
    assert_eq!(view.name(&id(LEAF)), "Unknown name");
    assert_eq!(client.count(ANNA, "search"), 2);
}

#[test]
fn only_a_text_that_xbox_can_search_for_is_taken() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    let long = "é".repeat(65);
    for text in ["", " ", " m ", "a\u{7}b", "a\nb", long.as_str()] {
        assert!(view.query(text).is_none(), "{text:?}");
    }
    for text in ["ma", "猫猫", &long[2..]] {
        assert!(view.query(text).is_some(), "{text:?}");
    }
    assert_eq!(view.query("maple "), view.query("maple"));
}

#[test]
fn a_late_answer_to_an_old_text_is_not_shown() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    client.rules(json!({"search": {"until": "kite"}}));
    session.search(&view, "maple");
    wait_for("the first question", || client.count(ANNA, "search") == 1);
    session.search(&view, "kite");
    session.view("the new text", |view| is_about(view, "kite"));
    client.set("kite", "");
    let end = Instant::now() + PATIENCE;
    let view = loop {
        let left = end.saturating_duration_since(Instant::now());
        let update = session.updates.recv_timeout(left).expect("an answer");
        let Some(News::View(view)) = session.people.take(update) else {
            continue;
        };
        let Some(search) = &view.search else { continue };
        if view.query("kite").as_ref() != Some(&search.query) {
            assert!(search.found.items.is_empty(), "the old text's");
        } else if search.found.status == Status::Ready {
            break view;
        }
    };
    assert_eq!(names(&view), ["Red Kite"]);
    // A text that is gone has no answer either.
    client.rules(json!({"search": {"until": "closed"}}));
    session.search(&view, "maple");
    wait_for("the last question", || client.count(ANNA, "search") == 3);
    session.people.send(Command::CloseSearch);
    session.view("no text", |view| view.search.is_none());
    client.set("closed", "");
    let end = Instant::now() + Duration::from_millis(1200);
    while let Ok(update) = session
        .updates
        .recv_timeout(end.saturating_duration_since(Instant::now()))
    {
        if let Some(News::View(view)) = session.people.take(update) {
            let found = view.search.as_ref().map(|search| &search.found.items);
            assert!(found.is_none_or(Vec::is_empty), "an answer to no text");
        }
    }
    assert_eq!(client.count(ANNA, "search"), 3);
}

#[test]
fn a_search_ends_with_its_player() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    session.search(&view, "maple");
    session.found("maple");
    session.people.send(Command::OpenCard(id(LEAF)));
    session.view("the card", |view| {
        view.card
            .as_ref()
            .is_some_and(|card| card.status == Status::Ready)
    });
    client.rules(json!({format!("search {ANNA}"): {"until": "Ben"}}));
    session.search(&view, "kite");
    wait_for("the second question", || client.count(ANNA, "search") == 2);
    session.people.set_player(Some(BEN.into()));
    session.view("Ben", |view| view.query("maple").is_some());
    client.set("Ben", "");
    // Pressed before the window had the new Player's view.
    session.search(&view, "maple");
    let end = Instant::now() + Duration::from_millis(1500);
    while let Ok(update) = session
        .updates
        .recv_timeout(end.saturating_duration_since(Instant::now()))
    {
        if let Some(News::View(view)) = session.people.take(update) {
            assert!(view.search.is_none(), "a search of Anna's");
            assert!(view.person(&id(LEAF)).is_none());
        }
    }
    assert_eq!(client.count(BEN, "search"), 0);
    session.people.set_player(Some(ANNA.into()));
    let view = session.view("Anna again", |view| view.query("maple").is_some());
    assert!(view.search.is_none() && view.person(&id(LEAF)).is_none());
}

#[test]
fn a_search_that_failed_can_be_tried_again_but_not_before_xbox_allows() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    client.rules(json!({"search": {"code": "network"}}));
    session.search(&view, "maple");
    let view = session.found("maple");
    let failure = |view: &View| view.search.as_ref().unwrap().found.failure;
    assert_eq!(failure(&view), Some(Failure::Network));
    // Not by itself, and not with the lists.
    session.people.send(Command::Refresh);
    a_while();
    assert_eq!(client.count(ANNA, "search"), 1);

    client.rules(json!({"search": {"code": "throttled", "retry_after": 200}}));
    session.search(&view, "maple");
    let throttled = |view: &View| failure(view) == Some(Failure::Throttled);
    session.view("a wait", |view| view.search.is_some() && throttled(view));
    client.rules(json!({}));
    session.search(&view, "maple");
    // Another text does not get around it, nor another Player in between.
    session.search(&view, "kite");
    let view = session.found("kite");
    let Status::Throttled { retry_after_s } = view.search.as_ref().unwrap().found.status else {
        panic!("not throttled");
    };
    assert!((1..=200).contains(&retry_after_s));
    session.people.set_player(Some(BEN.into()));
    session.people.set_player(Some(ANNA.into()));
    let view = session.view("Anna again", |view| view.query("kite").is_some());
    session.search(&view, "kite");
    assert!(throttled(&session.found("kite")));
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(client.count(ANNA, "search"), 2, "asked during the wait");
    session.search(&view, "kite");
    let view = session.view("an answer", |view| {
        let search = view.search.as_ref();
        search.is_some_and(|search| search.found.status == Status::Ready)
    });
    assert_eq!(names(&view), ["Red Kite"]);
}

#[test]
fn a_wait_for_an_old_text_counts_for_the_new_one() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    let rule = json!({"until": "kite", "code": "throttled", "retry_after": 50});
    client.rules(json!({"search": rule}));
    session.search(&view, "maple");
    wait_for("the first question", || client.count(ANNA, "search") == 1);
    session.search(&view, "kite");
    session.view("the new text", |view| is_about(view, "kite"));
    client.set("kite", "");
    let view = session.found("kite");
    let failure = view.search.as_ref().unwrap().found.failure;
    assert_eq!(failure, Some(Failure::Throttled));
    client.rules(json!({}));
    // The wait is over by then, but nobody has pressed again.
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(client.count(ANNA, "search"), 1);
    session.search(&view, "kite");
    wait_for("the second question", || client.count(ANNA, "search") == 2);
}

#[test]
fn a_client_without_the_search_is_not_asked_for_one() {
    let client = Client::new();
    let query = {
        let session = client.start();
        session.lists().query("maple").unwrap()
    };
    client.set("capabilities", r#""social-v2","send-message-v1""#);
    let session = client.start();
    session.show(&[Part::Friends, Part::Requests]);
    let view = session.view("the client", |view| view.support == Support::Ready);
    assert!(view.query("maple").is_none());
    session.people.send(Command::Search(query));
    a_while();
    assert_eq!(client.started("social search"), 0);
    // Nor can it add anybody.
    session.people.send(Command::OpenCard(id(LEAF)));
    let view = session.view("the card", |view| view.person(&id(LEAF)).is_some());
    let labels = words(&view.card_menu(&id(LEAF))).concat();
    assert!(!labels.contains(&"Add friend"));
}

#[test]
fn nothing_of_a_search_is_kept_on_the_disk() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    session.search(&view, "maple");
    let view = session.found("maple");
    session.press(&view.menu(&id(LEAF)).concat(), "Block");
    assert!(session.notice().good);
    wait_for("the lists again", || {
        client.count(ANNA, "friends") >= 2 && client.count(ANNA, "requests") >= 2
    });
    assert!(!serde_json::to_string(&*view).unwrap().contains("Syrup"));
    session.finish();
    assert_eq!(client.saved(ANNA).len(), 2);
    for folder in ["cache", "state"] {
        for private in ["Leaf", "Syrup", "Grove", LEAF, SYRUP] {
            assert!(!files_with(&client.path(folder), private), "{private}");
        }
    }
}

#[test]
fn what_is_done_with_somebody_found_shows_and_outlasts_the_search() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    session.search(&view, "maple");
    let view = session.found("maple");
    session.press(&view.menu(&id(LEAF)).concat(), "Block");
    assert_eq!(session.notice().text, "Maple Leaf is blocked.");
    let is_blocked = |view: &View, who| view.person(&id(who)).and_then(|p| p.blocked);
    let view = session.view("blocked", |view| is_blocked(view, LEAF) == Some(true));
    assert_eq!(names(&view)[1], "Maple Leaf");
    // Who is open keeps the name when the results go.
    session.people.send(Command::OpenChat(id(SYRUP)));
    client.rules(json!({"person": {"code": "network"}}));
    session.people.send(Command::OpenCard(id(GROVE)));
    session.people.send(Command::CloseSearch);
    let view = session.view("no search", |view| view.search.is_none());
    assert_eq!(view.name(&id(SYRUP)), "Maple Syrup");
    assert_eq!(view.name(&id(GROVE)), "Old Maple Grove");
    assert_eq!(is_blocked(&view, LEAF), Some(true));
}

#[test]
fn an_answer_from_before_a_change_does_not_undo_it_in_a_search() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    session.search(&view, "leaf");
    let view = session.found("leaf");
    client.rules(json!({"search": {"until": "go"}}));
    session.search(&view, "maple");
    wait_for("the slow search", || client.count(ANNA, "search") == 2);
    // Its answer is the one of before, whenever the service made it.
    session.press(&view.menu(&id(MAPLE)).concat(), "Unfavorite");
    assert!(session.notice().good);
    client.set("go", "");
    let view = session.view("the second answer", |view| {
        let search = view.search.as_ref();
        search.is_some_and(|search| search.found.items.len() == 4)
    });
    assert_eq!(view.person(&id(MAPLE)).unwrap().favorite, Some(false));
    assert_eq!(client.count(ANNA, "search"), 3);
}

#[test]
fn a_friend_can_be_added_where_nothing_is_in_the_way() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    session.search(&view, "maple");
    let view = session.found("maple");
    let first = |who: &str| (words(&view.menu(&id(who)))[0].clone(), view.asked(&id(who)));
    // Below what stands there also while nothing is known about them.
    let menu = words(&view.menu(&id(LEAF)));
    assert_eq!(menu[1..], [["View profile"], ["Add friend"], ["Block"]]);
    let card = words(&view.card_menu(&id(LEAF)));
    let unknown = words(&view.card_menu(&id("77")));
    assert_eq!(card[..unknown.len()], unknown);
    assert_eq!(card[unknown.len()..], [["Add friend"], ["Block"]]);
    assert_eq!(view.asked(&id(LEAF)), None);
    let (labels, said) = first(SYRUP);
    assert_eq!(said, Some("Friend request sent"));
    assert!(!labels.contains(&"Add friend"));
    assert_eq!(first(GROVE), (vec!["Unblock", "View profile"], None));
    let asks = ["Accept friend request", "Decline friend request"];
    assert_eq!(first(KITE), (asks.to_vec(), None));
    for who in [MAPLE, KITE, SYRUP, GROVE, "77"] {
        let labels = words(&view.card_menu(&id(who))).concat();
        assert!(!labels.contains(&"Add friend"), "{labels:?}");
    }
}

#[test]
fn a_friend_request_is_sent_once_and_then_said() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    session.search(&view, "leaf");
    let view = session.found("leaf");
    let menu = view.menu(&id(LEAF)).concat();
    session.press(&menu, "Add friend");
    session.press(&menu, "Add friend");
    let notice = session.notice();
    assert_eq!(notice.text, "Friend request sent to Maple Leaf.");
    assert!(notice.good);
    let view = session.view("sent", |view| view.busy.is_empty());
    assert_eq!(view.asked(&id(LEAF)), Some("Friend request sent"));
    // From a menu that is still on the screen.
    session.press(&menu, "Add friend");
    let notice = session.notice();
    assert!(!notice.good);
    assert_eq!(
        notice.text,
        "You have already sent Maple Leaf a friend request. Nothing was changed."
    );
    assert_eq!(client.count(ANNA, "add-friend"), 2);
}

#[test]
fn a_friend_request_that_makes_no_sense_any_more_says_why() {
    for (now, text) in [
        (
            json!({"friend": true}),
            "You and Maple Leaf are friends already. Nothing was changed.",
        ),
        (
            json!({"request_received": true}),
            "Maple Leaf has already sent you a friend request. Nothing was changed.",
        ),
        (
            json!({"blocked": true}),
            "Maple Leaf is blocked. Nothing was changed.",
        ),
    ] {
        let client = Client::new();
        let session = client.start();
        let view = session.lists();
        session.search(&view, "leaf");
        let view = session.found("leaf");
        client.now(LEAF, now);
        session.press(&view.menu(&id(LEAF)).concat(), "Add friend");
        let notice = session.notice();
        assert_eq!((notice.good, notice.text.as_str()), (false, text));
        let view = session.view("over", |view| view.busy.is_empty());
        let labels = words(&view.menu(&id(LEAF))).concat();
        assert!(!labels.contains(&"Add friend"), "{labels:?}");
    }
}

#[test]
fn a_friend_request_that_was_refused_says_why() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    session.search(&view, "leaf");
    let view = session.found("leaf");
    for (code, why) in [
        (
            "not-accepting",
            "This person's settings don't allow friend requests.",
        ),
        ("friends-full", "Your friends list is full."),
        ("other-list-full", "Their friends list is full."),
    ] {
        client.rules(json!({"add-friend": {"code": code, "outcome": "not-done"}}));
        session.press(&view.menu(&id(LEAF)).concat(), "Add friend");
        let notice = session.notice();
        assert!(!notice.good);
        let expected = format!("No friend request was sent to Maple Leaf. {why}");
        assert_eq!(notice.text, expected);
        let view = session.view("over", |view| view.busy.is_empty());
        assert!(words(&view.menu(&id(LEAF))).contains(&vec!["Add friend"]));
    }
}

#[test]
fn a_friend_request_without_an_answer_is_looked_up_and_never_repeated() {
    for (done, now, good, text) in [
        (true, json!({}), true, "Friend request sent to Maple Leaf."),
        // Xbox can make two people friends at once.
        (
            true,
            json!({"friend": true, "request_sent": false}),
            true,
            "Friend request sent to Maple Leaf.",
        ),
        (
            false,
            json!({}),
            false,
            "No friend request was sent to Maple Leaf. You can try again.",
        ),
    ] {
        let client = Client::new();
        let session = client.start();
        let view = session.lists();
        session.search(&view, "leaf");
        let view = session.found("leaf");
        client.rules(json!({
            "add-friend": {"code": "timeout", "done": done},
            "person": {"code": "network"},
        }));
        session.press(&view.menu(&id(LEAF)).concat(), "Add friend");
        assert!(session.notice().text.contains("did not confirm"));
        wait_for("a look that fails", || client.count(ANNA, "person") >= 1);
        client.now(LEAF, now);
        client.rules(json!({}));
        let notice = session.notice();
        assert_eq!((notice.good, notice.text.as_str()), (good, text));
        assert_eq!(client.count(ANNA, "add-friend"), 1);
    }
}

#[test]
fn a_request_that_led_to_a_friend_is_not_said_to_be_sent_when_that_is_over() {
    let client = Client::new();
    client.rules(json!({"friends": {"refresh_after": 1}}));
    let session = client.start();
    let view = session.lists();
    session.search(&view, "leaf");
    let view = session.found("leaf");
    session.press(&view.menu(&id(LEAF)).concat(), "Add friend");
    assert!(session.notice().good);
    let friend = |view: &View| view.person(&id(LEAF)).unwrap().friend;
    client.now(LEAF, json!({"friend": true, "request_sent": false}));
    session.view("a friend", |view| friend(view) == Some(true));
    client.now(LEAF, json!({"friend": false}));
    let view = session.view("no friend", |view| friend(view) == Some(false));
    assert_eq!(view.asked(&id(LEAF)), None);
    assert!(words(&view.menu(&id(LEAF))).contains(&vec!["Add friend"]));
}

#[test]
fn a_text_that_is_gone_is_not_asked_about_any_more() {
    // Also not one that still waits for its turn.
    for next in [None, Some("kite")] {
        let client = Client::new();
        let session = client.start();
        let view = session.lists();
        client.rules(json!({"search": {"until": "closed"}}));
        session.search(&view, "maple");
        wait_for("the first question", || client.count(ANNA, "search") == 1);
        if let Some(text) = next {
            session.search(&view, text);
        }
        session.people.send(Command::CloseSearch);
        // A change has the rest read again.
        session.press(&view.menu(&id(MAPLE)).concat(), "Unfavorite");
        assert!(session.notice().good);
        client.set("closed", "");
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(client.started("social search"), 1);
    }
}

#[test]
fn a_wait_that_is_over_is_said_and_nothing_is_asked_by_itself() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    // Nothing else is read that would bring a new view.
    session.show(&[]);
    client.rules(json!({"search": {"code": "throttled", "retry_after": 60}}));
    session.search(&view, "maple");
    session.found("maple");
    session.search(&view, "maple");
    session.view("the end of the wait", |view| {
        let search = view.search.as_ref();
        search.is_some_and(|search| {
            search.found.status == Status::Throttled { retry_after_s: 0 }
                && search.found.failure == Some(Failure::Throttled)
        })
    });
    a_while();
    assert_eq!(client.count(ANNA, "search"), 1);
}

#[test]
fn a_search_does_not_overrule_the_lists_or_a_profile() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    session.people.send(Command::OpenCard(id(SYRUP)));
    session.view("the card", |view| view.asked(&id(SYRUP)).is_some());
    // Neither is read again meanwhile, which would bring the changes too.
    session.show(&[]);
    session.people.send(Command::CloseCard);
    client.at_rest();
    client.now(MAPLE, json!({"friend": false}));
    client.now(KITE, json!({"request_received": false}));
    client.now(SYRUP, json!({"request_sent": false}));
    for text in ["maple", "kite"] {
        session.search(&view, text);
        session.found(text);
    }
    session.search(&view, "syrup");
    let view = session.found("syrup");
    assert_eq!(view.friends.items.len(), 5);
    assert_eq!(view.person(&id(MAPLE)).unwrap().friend, Some(true));
    assert_eq!(
        (view.requests.items.len(), view.requests_received),
        (2, Some(2))
    );
    assert!(view.asked(&id(SYRUP)).is_some());
}

#[test]
fn a_search_says_more_about_somebody_of_whom_only_the_name_is_known() {
    let client = Client::new();
    let mut world = client.world();
    let invite = &mut world[ANNA]["invites"][0];
    (invite["xuid"], invite["gamertag"]) = (json!(SYRUP), json!("Maple Syrup#40"));
    client.set("world.json", &world.to_string());
    let picture = "https://images-eds-ssl.xboxlive.com/image?url=syrup";
    client.now(SYRUP, json!({"picture": picture}));
    let session = client.start();
    session.show(&[Part::Friends, Part::Requests, Part::Invites]);
    let view = session.view("the invite", |view| view.person(&id(SYRUP)).is_some());
    assert_eq!(view.person(&id(SYRUP)).unwrap().friend, None);
    session.search(&view, "syrup");
    let view = session.found("syrup");
    assert!(view.asked(&id(SYRUP)).is_some());
    assert!(view.person(&id(SYRUP)).unwrap().picture.is_some());
}

#[test]
fn what_xbox_was_not_sure_of_in_a_search_is_not_known() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    let grove = json!({
        "xuid": GROVE, "gamertag": "Old Maple Grove#3", "friend": false, "request_sent": false,
        "request_received": false, "blocked": false,
    });
    let answer = json!({
        "schema": 1, "command": "social search", "status": "ok", "partial": true, "people": [grove],
    });
    client.rules(json!({"search": {"raw": answer.to_string()}}));
    session.search(&view, "grove");
    let view = session.found("grove");
    assert_eq!(names(&view), ["Old Maple Grove"]);
    let labels = words(&view.menu(&id(GROVE))).concat();
    assert!(!labels.contains(&"Add friend"), "{labels:?}");
    session.people.send(Command::OpenCard(id(GROVE)));
    let view = session.view("the card", |view| {
        view.person(&id(GROVE)).unwrap().blocked.is_some()
    });
    assert_eq!(
        words(&view.menu(&id(GROVE)))[0],
        ["Unblock", "View profile"]
    );
}

#[test]
fn a_former_friend_is_not_shown_as_they_were() {
    let client = Client::new();
    client.rules(json!({"friends": {"refresh_after": 1}}));
    let session = client.start();
    session.lists();
    session.people.send(Command::OpenChat(id(CAT)));
    session.people.send(Command::OpenCard(id(MAPLE)));
    let is_friend = |view: &View, who| view.friends.items.iter().any(|p| p.id == id(who));
    let view = session.view("the card", |view| view.others.contains_key(&id(MAPLE)));
    assert!(is_friend(&view, CAT) && !view.others.contains_key(&id(CAT)));
    client.rules(json!({"friends": {"refresh_after": 1}, "person": {"code": "network"}}));
    client.now(CAT, json!({"friend": false}));
    client.now(MAPLE, json!({"friend": false}));
    let view = session.view("both gone", |view| {
        !is_friend(view, CAT) && !is_friend(view, MAPLE)
    });
    let maple = view.person(&id(MAPLE)).unwrap();
    assert_eq!((maple.friend, maple.badge()), (Some(false), Badge::None));
    assert_eq!(maple.line(), "");
    // Of the other one nothing old is kept.
    assert!(view.person(&id(CAT)).is_none());
}

#[test]
fn an_open_chat_keeps_the_name_that_a_search_gave_it() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    client.rules(json!({"person": {"code": "not-found"}}));
    session.show(&[Part::Friends, Part::Requests, Part::Chat]);
    session.people.send(Command::OpenChat(id(LEAF)));
    wait_for("a look for the name", || client.count(ANNA, "person") == 1);
    session.search(&view, "maple");
    session.found("maple");
    session.people.send(Command::CloseSearch);
    let view = session.view("no search", |view| view.search.is_none());
    assert_eq!(view.name(&id(LEAF)), "Maple Leaf");
    assert_eq!(view.name(&id(SYRUP)), "Unknown name");
}

#[test]
fn a_request_to_somebody_who_was_blocked_since_is_not_said_to_wait() {
    let client = Client::new();
    let session = client.start();
    let view = session.lists();
    session.search(&view, "syrup");
    let view = session.found("syrup");
    session.press(&view.menu(&id(SYRUP)).concat(), "Block");
    assert!(session.notice().good);
    let view = session.view("blocked", |view| view.busy.is_empty());
    session.press(&view.menu(&id(SYRUP)).concat(), "Unblock");
    assert!(session.notice().good);
    let view = session.view("unblocked", |view| view.busy.is_empty());
    assert_eq!(view.person(&id(SYRUP)).unwrap().blocked, Some(false));
    assert_eq!(view.asked(&id(SYRUP)), None);
}

#[test]
fn probe_in_flight_sign_out_and_switch() {
    let client = Client::new();
    client.strangers(6);
    client.rules(json!({"person": {"wait": 0.5}}));
    let session = client.start();
    session.show(&[Part::Chats]);
    wait_for("one", || {
        client.saved(ANNA).contains(&"people-names.json".into())
    });
    let before = client.looked_up().len();
    wait_for("another asked", || client.looked_up().len() > before);
    let file = saved::dir(&client.path("cache"), ANNA).join("people-names.json");
    use std::os::unix::fs::PermissionsExt;
    eprintln!(
        "PROBE mode {:o} {}",
        std::fs::metadata(&file).unwrap().permissions().mode(),
        std::fs::read_to_string(&file).unwrap()
    );
    super::super::forget(&client.path("cache"), Some(ANNA));
    session.people.signed_out(Some(ANNA));
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(client.saved(ANNA), [""; 0]);
    // There and back, with one on its way.
    session.people.set_player(Some(ANNA.into()));
    let before = client.looked_up().len();
    wait_for("asked", || client.looked_up().len() > before);
    session.people.set_player(Some(BEN.into()));
    session.show(&[]);
    std::thread::sleep(Duration::from_secs(2));
    eprintln!(
        "PROBE anna {:?} ben {:?}",
        client.saved(ANNA),
        client.saved(BEN)
    );
    session.finish();
}

#[test]
fn probe_untold() {
    let client = Client::new();
    client.strangers(2);
    client.rules(json!({"person": {"wait": 0.7}}));
    let session = client.start();
    session.show(&[Part::Chats]);
    wait_for("asked", || client.looked_up().len() == 1);
    super::super::forget(&client.path("cache"), Some(ANNA));
    std::thread::sleep(Duration::from_secs(2));
    eprintln!("PROBE untold {:?}", client.saved(ANNA));
    session.finish();
}

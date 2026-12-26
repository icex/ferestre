//! What can be done with a person, in the order and as far as possible with the
//! words of Xbox's own apps. What is not possible is left out, and so is a
//! group of nothing.
//!
//! Somebody is added as a friend only with a client that can do it. Not there
//! because no client can: joining or inviting to a game, taking back a request,
//! and reporting.

use super::{Failure, Invite, Person, PersonId, View, REQUEST_SENT};

/// What an [`Item`] does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// Opens the chat with the person, to read it.
    ViewChat,
    /// Opens the person's card.
    ViewProfile,
    Change(Change),
    /// Opens Xbox's page in a browser: at the person, or its start.
    OnXbox,
}

/// What changes something at Xbox. Each is sent once and never by itself again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Accept,
    Decline,
    /// Sends a friend request.
    AddFriend,
    RemoveFriend,
    Favorite,
    Unfavorite,
    Block,
    Unblock,
}

/// Something to ask before the item is pressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub title: String,
    pub text: String,
    /// The button that goes on. The other one is "Cancel" and has the focus.
    pub yes: &'static str,
}

/// One entry of a menu, or a button. Give it to [`super::People::press`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub(super) epoch: u64,
    pub act: Act,
    pub person: Option<PersonId>,
    pub label: &'static str,
    pub question: Option<Question>,
}

impl Item {
    /// Whether it changes something at Xbox. A page or a menu never starts on
    /// one of these, and the focus never falls on one when what it was on is
    /// gone: the press that is on its way was for something else.
    pub fn is_change(&self) -> bool {
        matches!(self.act, Act::Change(_))
    }
}

impl Change {
    /// The client's command.
    pub(super) fn command(self) -> &'static str {
        match self {
            Change::Accept => "accept",
            Change::Decline => "decline",
            Change::AddFriend => "add-friend",
            Change::RemoveFriend => "remove-friend",
            Change::Favorite => "favorite",
            Change::Unfavorite => "unfavorite",
            Change::Block => "block",
            Change::Unblock => "unblock",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Change::Accept => "Accept friend request",
            Change::Decline => "Decline friend request",
            Change::AddFriend => "Add friend",
            Change::RemoveFriend => "Remove friend",
            Change::Favorite => "Favorite",
            Change::Unfavorite => "Unfavorite",
            Change::Block => "Block",
            Change::Unblock => "Unblock",
        }
    }

    fn question(self, name: &str) -> Option<Question> {
        let (title, text, yes) = match self {
            Change::RemoveFriend => (
                format!("Remove {name} from your friends list?"),
                "To be friends again, one of you has to send a friend request.",
                "Remove",
            ),
            Change::Block => (
                format!("Block {name}?"),
                "They can no longer write to you, see your activity or add you as a friend. \
                 If you are friends, that ends too.",
                "Block",
            ),
            _ => return None,
        };
        Some(Question {
            title,
            text: text.into(),
            yes,
        })
    }

    /// Whether a person is by now what this was to make of them.
    pub(super) fn is_done(self, person: &Person) -> Option<bool> {
        match self {
            Change::Accept => person.friend,
            Change::Decline => person.request_received.map(|waits| !waits),
            // Xbox can make them friends at once.
            Change::AddFriend => match (person.friend, person.request_sent) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            },
            Change::RemoveFriend => person.friend.map(|is| !is),
            Change::Favorite => person.favorite,
            Change::Unfavorite => person.favorite.map(|is| !is),
            Change::Block => person.blocked,
            Change::Unblock => person.blocked.map(|is| !is),
        }
    }

    /// What it makes of a person.
    pub(super) fn apply(self, person: &mut Person) {
        match self {
            Change::Accept => {
                person.friend = Some(true);
                person.request_received = Some(false);
            }
            Change::Decline => person.request_received = Some(false),
            Change::AddFriend => person.request_sent = Some(true),
            Change::RemoveFriend => {
                person.friend = Some(false);
                person.favorite = Some(false);
            }
            Change::Favorite => person.favorite = Some(true),
            Change::Unfavorite => person.favorite = Some(false),
            Change::Block => {
                person.blocked = Some(true);
                person.friend = Some(false);
                person.favorite = Some(false);
                person.request_received = Some(false);
                // Whether one of the Player's still waits is not known.
                person.request_sent = None;
            }
            Change::Unblock => person.blocked = Some(false),
        }
    }

    pub(super) fn done(self, name: &str) -> String {
        match self {
            Change::Accept => format!("You and {name} are friends now."),
            Change::Decline => format!("{name}'s friend request is declined."),
            Change::AddFriend => format!("Friend request sent to {name}."),
            Change::RemoveFriend => format!("{name} is no longer your friend."),
            Change::Favorite => format!("{name} is a favorite now."),
            Change::Unfavorite => format!("{name} is no longer a favorite."),
            Change::Block => format!("{name} is blocked."),
            Change::Unblock => format!("{name} is no longer blocked."),
        }
    }

    /// The request or the friendship was not there any more. `now` is the
    /// person as Xbox knows them, if it still does.
    pub(super) fn changed(self, name: &str, now: Option<&Person>) -> String {
        let is = |flag: fn(&Person) -> Option<bool>| now.and_then(flag) == Some(true);
        let are_friends = is(|person| person.friend);
        match self {
            Change::RemoveFriend => {
                format!("{name} was no longer your friend. Nothing was changed.")
            }
            _ if are_friends => format!("You and {name} are friends already. Nothing was changed."),
            Change::AddFriend if is(|person| person.blocked) => {
                format!("{name} is blocked. Nothing was changed.")
            }
            Change::AddFriend if is(|person| person.request_received) => {
                format!("{name} has already sent you a friend request. Nothing was changed.")
            }
            Change::AddFriend if is(|person| person.request_sent) => {
                format!("You have already sent {name} a friend request. Nothing was changed.")
            }
            Change::AddFriend => format!("{name} cannot be added now. Nothing was changed."),
            _ => format!("{name}'s friend request is no longer there. Nothing was changed."),
        }
    }

    pub(super) fn not_done(self, name: &str, why: &str) -> String {
        let what = match self {
            Change::Accept => format!("{name}'s friend request was not accepted"),
            Change::Decline => format!("{name}'s friend request was not declined"),
            Change::AddFriend => format!("No friend request was sent to {name}"),
            Change::RemoveFriend => format!("{name} was not removed"),
            Change::Favorite | Change::Unfavorite => format!("{name} was not changed"),
            Change::Block => format!("{name} was not blocked"),
            Change::Unblock => format!("{name} was not unblocked"),
        };
        format!("{what}. {}.", why.trim_end_matches('.'))
    }

    pub(super) fn unknown(self, name: &str) -> String {
        let what = self.label().to_lowercase();
        format!(
            "Xbox did not confirm \"{what}\" for {name}. Ferestre is looking whether it was done."
        )
    }
}

impl View {
    /// The menu on a person's row, in groups with a line between them.
    pub fn menu(&self, id: &PersonId) -> Vec<Vec<Item>> {
        self.groups(id, false)
    }

    /// The buttons of a person's card, in groups. Only here somebody is
    /// removed, and a friend blocked: not by one slip in a menu.
    pub fn card_menu(&self, id: &PersonId) -> Vec<Vec<Item>> {
        self.groups(id, true)
    }

    /// Said above a menu in place of "Add friend": the Player has asked them.
    pub fn asked(&self, id: &PersonId) -> Option<&'static str> {
        let person = self.person(id).filter(|_| self.can_add)?;
        Some(person.standing()).filter(|standing| *standing == REQUEST_SENT)
    }

    /// The two buttons of a friend request.
    pub fn request_buttons(&self, id: &PersonId) -> Vec<Item> {
        let Some(person) = self.person(id) else {
            return Vec::new();
        };
        [Change::Accept, Change::Decline]
            .into_iter()
            .filter_map(|change| self.change(change, person))
            .collect()
    }

    pub fn invite_button(&self, invite: &Invite) -> Item {
        self.on_xbox(Some(&invite.person), "Join party on Xbox.com")
    }

    /// Xbox's page without a person, for a party of one's own or a group chat.
    pub fn page_button(&self) -> Item {
        self.on_xbox(None, "Open Xbox.com")
    }

    fn groups(&self, id: &PersonId, on_card: bool) -> Vec<Vec<Item>> {
        let unknown = Person::named(id.clone(), None);
        let person = self.person(id).unwrap_or(&unknown);
        let is_friend = person.friend == Some(true);
        let is_blocked = person.blocked == Some(true);
        let change = |change| self.change(change, person);
        let page = |label| Some(self.on_xbox(Some(id), label));
        let own = |act, label| {
            Some(Item {
                epoch: self.epoch,
                act,
                person: Some(id.clone()),
                label,
                question: None,
            })
        };
        let profile = if on_card {
            page("Open profile on Xbox.com")
        } else {
            own(Act::ViewProfile, "View profile")
        };
        let groups = if is_blocked {
            vec![vec![change(Change::Unblock), profile]]
        } else {
            let join = self
                .may_join(person)
                .then(|| page("Join party on Xbox.com"));
            let invite = self.invite_words(person).map(page);
            let favorite = if person.favorite == Some(true) {
                Change::Unfavorite
            } else {
                Change::Favorite
            };
            vec![
                vec![change(Change::Accept), change(Change::Decline)],
                vec![join.flatten()],
                vec![own(Act::ViewChat, "View chat"), invite.flatten()],
                vec![change(favorite), profile],
                // It can come while somebody looks at the card, and is sent at
                // once. So it never takes the place of what was there.
                vec![change(Change::AddFriend)],
                vec![
                    change(Change::RemoveFriend).filter(|_| on_card),
                    change(Change::Block).filter(|_| on_card || !is_friend),
                ],
            ]
        };
        groups
            .into_iter()
            .map(|group| group.into_iter().flatten().collect::<Vec<_>>())
            .filter(|group| !group.is_empty())
            .collect()
    }

    /// The item for a change, if it makes sense for this person now.
    fn change(&self, change: Change, person: &Person) -> Option<Item> {
        let is = |flag: Option<bool>| flag == Some(true);
        let fits = match change {
            Change::Accept | Change::Decline => {
                is(person.request_received) && person.friend == Some(false)
            }
            // Somebody who is blocked has another menu.
            Change::AddFriend => {
                self.can_add
                    && person.friend == Some(false)
                    && !is(person.request_received)
                    && !is(person.request_sent)
            }
            Change::RemoveFriend => is(person.friend),
            Change::Favorite => is(person.friend) && !is(person.favorite),
            Change::Unfavorite => is(person.friend) && is(person.favorite),
            // Of somebody nothing is known about, their card says more first.
            Change::Block => person.friend.is_some() && !is(person.blocked),
            Change::Unblock => is(person.blocked),
        };
        let offline =
            [&self.friends.failure, &self.requests.failure].contains(&&Some(Failure::Network));
        (fits && !offline && !self.busy.contains(&person.id)).then(|| Item {
            epoch: self.epoch,
            act: Act::Change(change),
            person: Some(person.id.clone()),
            label: change.label(),
            question: change.question(person.name()),
        })
    }

    /// The first time for a Player it says that the page has a sign-in of its
    /// own.
    fn on_xbox(&self, person: Option<&PersonId>, label: &'static str) -> Item {
        let question = (!self.page_known).then(|| Question {
            title: "Open Xbox's page?".into(),
            text: format!(
                "It opens in a browser window and has a sign-in of its own, once for each \
                 Player. Sign in there as {}. Ferestre does not see that sign-in.",
                self.player.as_deref().unwrap_or("this Player")
            ),
            yes: "Open",
        });
        Item {
            epoch: self.epoch,
            act: Act::OnXbox,
            person: person.cloned(),
            label,
            question,
        }
    }

    fn may_join(&self, person: &Person) -> bool {
        person.has_open_party() && !self.is_with(person)
    }

    /// Whether they are in a party with the Player.
    fn is_with(&self, person: &Person) -> bool {
        self.parties.items.iter().any(|party| {
            let theirs = person.party.as_ref().and_then(|theirs| theirs.id.as_ref());
            let is_member =
                |id: &PersonId| party.members.iter().any(|m| m.person.as_ref() == Some(id));
            theirs.is_some() && theirs == party.id.as_ref() || is_member(&person.id)
        })
    }

    fn invite_words(&self, person: &Person) -> Option<&'static str> {
        match self.in_party? {
            true if self.is_with(person) => None,
            true => Some("Invite to party on Xbox.com"),
            false => Some("Invite to new party on Xbox.com"),
        }
    }
}

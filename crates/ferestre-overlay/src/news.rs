//! What the audio and social workers say, in the widgets' terms.

use ferestre_core::bar::audio;
use ferestre_core::bar::social::{self, Failure, Online, Status};

use crate::state::{
    Achievement, AchievementsState, AudioState, AudioStatus, Friend, FriendsState, Listing,
    Playing, Progress, SocialStatus,
};

impl From<audio::AudioState> for AudioState {
    fn from(said: audio::AudioState) -> Self {
        AudioState {
            status: match said.status {
                audio::AudioStatus::Ready => AudioStatus::Ready,
                audio::AudioStatus::NoMatch => AudioStatus::NoMatch,
                audio::AudioStatus::Ambiguous => AudioStatus::Ambiguous,
                audio::AudioStatus::Unavailable(why) => AudioStatus::Unavailable(sentence(&why)),
            },
            volume: said.volume,
            muted: said.muted,
        }
    }
}

fn sentence(text: &str) -> String {
    let text = text.trim_end();
    if text.is_empty() || text.ends_with(['.', '!', '?']) {
        return text.into();
    }
    format!("{text}.")
}

/// The widgets have words of their own for what is clear from the status. The
/// rest goes along as it was said.
fn status(status: Status, failure: Option<Failure>) -> (SocialStatus, Option<String>) {
    let said = failure.map(|failure| sentence(failure.message()));
    match (status, failure) {
        // The widget sees that from the launch.
        (_, Some(Failure::NoTitle)) | (Status::Ready, _) => (SocialStatus::Ready, None),
        (Status::Loading, _) => (SocialStatus::Loading, None),
        (Status::TooOld, _) => (SocialStatus::TooOld, None),
        (Status::Throttled { retry_after_s }, _) => {
            (SocialStatus::Throttled { retry_after_s }, None)
        }
        (Status::Offline, Some(Failure::Network)) => (SocialStatus::Offline, None),
        (Status::Offline, _) => (SocialStatus::Offline, said),
        (Status::SignInNeeded, _) => (SocialStatus::SignInNeeded, said),
        (Status::Refused, Some(Failure::Forbidden)) => (SocialStatus::Refused, None),
        (Status::Refused, _) => (SocialStatus::Failed, said),
    }
}

impl From<social::FriendsState> for FriendsState {
    fn from(said: social::FriendsState) -> Self {
        let (status, message) = status(said.status, said.failure);
        Listing {
            status,
            message,
            items: said.items.into_iter().map(Friend::from).collect(),
            as_of: said.as_of,
            stale: said.stale,
        }
    }
}

impl From<social::Friend> for Friend {
    fn from(said: social::Friend) -> Self {
        let state = said.state.and_then(|state| match state {
            Online::Online => Some("Online"),
            Online::Away => Some("Away"),
            Online::Offline => Some("Offline"),
            Online::Unknown => None,
        });
        let playing = said.playing.into_iter().map(|game| Playing {
            name: game.name,
            device: game.device,
            rich_presence: game.rich_presence,
        });
        Friend {
            gamertag: said.gamertag.unwrap_or_else(|| "Unknown name".into()),
            picture: said.picture,
            favorite: said.favorite == Some(true),
            state: state.map(String::from),
            playing: playing.collect(),
        }
    }
}

impl From<social::AchievementsState> for AchievementsState {
    fn from(said: social::AchievementsState) -> Self {
        let (status, message) = status(said.status, said.failure);
        Listing {
            status,
            message,
            items: said.items.into_iter().map(Achievement::from).collect(),
            as_of: said.as_of,
            stale: said.stale,
        }
    }
}

impl From<social::Achievement> for Achievement {
    fn from(said: social::Achievement) -> Self {
        Achievement {
            id: said.id,
            name: said.name,
            description: said.description,
            icon: said.icon,
            gamerscore: said.gamerscore.into(),
            secret: said.secret,
            unlocked: said.unlocked,
            unlocked_at: said.unlocked_at,
            progress: said.progress.map(|progress| Progress {
                percent: progress.percent.into(),
                current: progress.current.unwrap_or_default(),
                target: progress.target.unwrap_or_default(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_keeps_what_only_the_worker_knows() {
        let text = |failure: Failure| Some(sentence(failure.message()));
        for (said, failure, shown, message) in [
            (Status::Loading, None, SocialStatus::Loading, None),
            (Status::Ready, None, SocialStatus::Ready, None),
            (
                Status::Refused,
                Some(Failure::NoTitle),
                SocialStatus::Ready,
                None,
            ),
            (
                Status::Offline,
                Some(Failure::Network),
                SocialStatus::Offline,
                None,
            ),
            (
                Status::Offline,
                Some(Failure::SignInFailed),
                SocialStatus::Offline,
                text(Failure::SignInFailed),
            ),
            (
                Status::SignInNeeded,
                Some(Failure::NoPlayer),
                SocialStatus::SignInNeeded,
                text(Failure::NoPlayer),
            ),
            (
                Status::Refused,
                Some(Failure::Forbidden),
                SocialStatus::Refused,
                None,
            ),
            // Not something the account's settings can change.
            (
                Status::Refused,
                Some(Failure::ClientMissing),
                SocialStatus::Failed,
                text(Failure::ClientMissing),
            ),
            (
                Status::TooOld,
                Some(Failure::ClientTooOld),
                SocialStatus::TooOld,
                None,
            ),
            (
                Status::Throttled { retry_after_s: 40 },
                Some(Failure::Throttled),
                SocialStatus::Throttled { retry_after_s: 40 },
                None,
            ),
        ] {
            assert_eq!(status(said, failure), (shown, message), "{failure:?}");
        }
        assert_eq!(sentence("Cannot reach Xbox"), "Cannot reach Xbox.");
        assert_eq!(sentence("Sign in again."), "Sign in again.");
        assert_eq!(sentence(""), "");
    }

    #[test]
    fn a_friend_without_a_status_is_not_offline() {
        let friend = |state| {
            Friend::from(social::Friend {
                state,
                ..social::Friend::default()
            })
        };
        assert_eq!(friend(None).state, None);
        assert_eq!(friend(Some(Online::Unknown)).state, None);
        assert_eq!(friend(Some(Online::Away)).state.as_deref(), Some("Away"));
        assert!(!friend(None).gamertag.is_empty());
    }
}

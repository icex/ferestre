//! What to do with the saves of this PC and those of the cloud. Nothing here
//! reads a file, asks anybody or looks at a clock.
//!
//! Both sides are compared with the base, the state that they last had in
//! common. Times are never compared: clocks are wrong, and the later save is
//! not always the one that the player wants.

/// The saves on this PC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Here {
    Absent,
    /// `is_empty`: a folder that has a list of saves with nothing in it.
    Whole {
        digest: String,
        is_empty: bool,
    },
    /// Damaged, or it is not certain which files count.
    Unreadable,
    UnknownVersion,
}

/// The saves in the cloud.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum There {
    /// It did not say, for whatever reason.
    Unknown,
    /// Another device has it open.
    Elsewhere,
    Empty,
    Saves {
        /// Names and etags are those of the base.
        as_agreed: bool,
        /// Known once they were downloaded.
        digest: Option<String>,
    },
}

/// The state that both sides last had in common. Only given if it was made
/// with this Player and this folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agreed {
    pub digest: String,
    pub is_empty: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub agreed: Option<Agreed>,
    /// The folder was made by a game that this Player played here.
    pub made_here: bool,
    pub here: Here,
    pub there: There,
    /// All or most of the saves that were agreed on are gone here.
    pub most_are_gone: bool,
    /// The saves here are those of an old copy of the prefix.
    pub put_back: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Both sides have what they last had.
    Nothing,
    /// Nothing is known about the cloud: play with what is here.
    Play,
    /// The same, but nothing is here.
    AskNoLocal,
    AskElsewhere,
    /// The saves here cannot be read, and there are none in the cloud.
    CannotRead,
    /// The saves here cannot be read, but there are some in the cloud.
    OfferCloud,
    /// Both have changed.
    Ask,
    /// Whose are the saves that were here before?
    AskOwner,
    /// Download the cloud's saves, compare, and decide again.
    Compare,
    /// Both have the same: write that down.
    Agree,
    Upload,
    Download,
}

pub fn decide(facts: &Facts) -> Decision {
    let as_agreed = match &facts.there {
        There::Unknown if facts.here == Here::Absent => return Decision::AskNoLocal,
        There::Unknown => return Decision::Play,
        There::Elsewhere => return Decision::AskElsewhere,
        There::Empty => None,
        There::Saves { as_agreed, .. } => Some(*as_agreed),
    };
    let (digest, nothing_here) = match &facts.here {
        Here::UnknownVersion => return Decision::CannotRead,
        Here::Unreadable if as_agreed.is_none() => return Decision::CannotRead,
        Here::Unreadable => return Decision::OfferCloud,
        Here::Absent => (None, true),
        Here::Whole { digest, is_empty } => (Some(digest), *is_empty),
    };
    // Saves that were here and are not even listed as gone: another prefix, or
    // one that was made anew. That is no wish to delete them in the cloud.
    let agreed = facts
        .agreed
        .as_ref()
        .filter(|agreed| agreed.is_empty || digest.is_some());

    let has_changed_here = agreed.is_some_and(|agreed| match digest {
        Some(digest) => *digest != agreed.digest,
        None => false,
    });
    let has_changed_there = agreed.is_some_and(|agreed| match as_agreed {
        None => !agreed.is_empty,
        Some(as_agreed) => !as_agreed,
    });
    if agreed.is_some() && !has_changed_there {
        return match has_changed_here {
            false => Decision::Nothing,
            true if facts.most_are_gone || facts.put_back => Decision::Ask,
            true => Decision::Upload,
        };
    }
    match &facts.there {
        There::Saves { .. } if agreed.is_some() && !has_changed_here => Decision::Download,
        // A game that was started without a network, and left again.
        There::Saves { .. } if agreed.is_none() && nothing_here => Decision::Download,
        There::Saves { digest: None, .. } => Decision::Compare,
        There::Saves { digest: there, .. } if there.as_ref() == digest => Decision::Agree,
        There::Saves { .. } => Decision::Ask,
        _ if nothing_here => Decision::Agree,
        _ if agreed.is_some() => Decision::Ask,
        _ if facts.made_here => Decision::Upload,
        _ => Decision::AskOwner,
    }
}

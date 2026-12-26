//! How the Store account can access a title: what it owns, what its Game Pass
//! covers, and whether a launch would be refused for want of either.

use crate::catalog::Product;
use crate::gamepass;
use crate::library::Entry;
use std::collections::{BTreeMap, HashMap};

/// What is known about the account's library.
///
/// `Unknown` is the startup state and is not a failure: the window has to be
/// useful before anyone signs in, so an unasked library never blocks a launch.
/// It only stops the window claiming a title is *not* owned on no evidence.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Ownership {
    #[default]
    Unknown,
    Known(Vec<Entry>),
}

impl Ownership {
    pub fn owns(&self, product_id: &str) -> Option<bool> {
        match self {
            Ownership::Unknown => None,
            Ownership::Known(entries) => Some(
                entries
                    .iter()
                    .any(|e| e.is_title() && e.product_id.eq_ignore_ascii_case(product_id)),
            ),
        }
    }

    pub fn is_known(&self) -> bool {
        matches!(self, Ownership::Known(_))
    }
}

/// What [`AccessIndex::source`] and [`AccessIndex::gap`] look up for every row,
/// built once per list instead of scanned again for each row. Without it a
/// list of N Game Pass titles cost N x N case-folded comparisons, twice.
///
/// A title's *related* ids are itself and every catalogue product that bundles
/// it: a purchase or a Game Pass listing of either grants the title.
pub struct AccessIndex<'a> {
    known: bool,
    /// Upper-case child id to the catalogue keys of the bundles holding it.
    parents: HashMap<String, Vec<&'a str>>,
    /// Upper-case id to its Game Pass listing entries, as listed.
    gamepass: HashMap<String, Vec<&'a str>>,
    /// Upper-case id to the account's title entries for it, with their
    /// position in the listing: the first related one in listing order wins.
    entries: HashMap<String, Vec<(usize, &'a Entry)>>,
}

impl<'a> AccessIndex<'a> {
    pub fn new(
        ownership: &'a Ownership,
        catalog: &'a BTreeMap<String, Product>,
        gamepass_ids: &'a [String],
    ) -> Self {
        let mut parents: HashMap<String, Vec<&str>> = HashMap::new();
        for (key, product) in catalog {
            for child in &product.bundled_ids {
                parents
                    .entry(child.to_ascii_uppercase())
                    .or_default()
                    .push(key.as_str());
            }
        }
        let mut gamepass: HashMap<String, Vec<&str>> = HashMap::new();
        for id in gamepass_ids {
            gamepass
                .entry(id.to_ascii_uppercase())
                .or_default()
                .push(id.as_str());
        }
        let mut entries: HashMap<String, Vec<(usize, &Entry)>> = HashMap::new();
        if let Ownership::Known(list) = ownership {
            for (index, entry) in list.iter().enumerate().filter(|(_, e)| e.is_title()) {
                entries
                    .entry(entry.product_id.to_ascii_uppercase())
                    .or_default()
                    .push((index, entry));
            }
        }
        Self {
            known: matches!(ownership, Ownership::Known(_)),
            parents,
            gamepass,
            entries,
        }
    }

    /// The title's own id, upper-cased, then the bundles holding it.
    fn related(&self, product_id: &str) -> Vec<String> {
        let key = product_id.to_ascii_uppercase();
        let mut related = vec![key.clone()];
        if let Some(parents) = self.parents.get(&key) {
            related.extend(parents.iter().map(|p| (*p).to_string()));
        }
        related
    }

    fn related_gamepass<'s>(&'s self, related: &'s [String]) -> impl Iterator<Item = &'a str> + 's {
        related
            .iter()
            .filter_map(|id| self.gamepass.get(id))
            .flatten()
            .copied()
    }

    /// How the account can access a title. A public catalog entry alone is
    /// not a subscription grant. Purchases take precedence over subscriptions;
    /// a full subscription takes precedence over an old trial entry.
    pub fn source(&self, product_id: &str, tiers: &gamepass::Tiers, held: &[&str]) -> &'static str {
        let related = self.related(product_id);
        let is_trial = |e: &Entry| {
            e.sku_type
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("Trial"))
        };
        let related_entries = || {
            related
                .iter()
                .filter_map(|id| self.entries.get(id))
                .flatten()
        };
        if let Some((_, entry)) = related_entries()
            .filter(|(_, e)| !is_trial(e))
            .min_by_key(|(index, _)| *index)
        {
            return match entry.ownership_type.as_deref() {
                Some("OwnedByBeneficiary") | None => "Purchased",
                Some("Shared") | Some("SharedWithBeneficiary") => "Shared licence",
                _ => "Owned",
            };
        }
        if tiers.covered(product_id, held) == Some(true)
            || self
                .related_gamepass(&related)
                .any(|id| tiers.covered(id, held) == Some(true))
        {
            return "Game Pass";
        }
        if related_entries().any(|(_, e)| is_trial(e)) {
            return "Trial";
        }
        if self.related_gamepass(&related).next().is_some() {
            return GAME_PASS_CATALOGUE;
        }
        ACCESS_NOT_CHECKED
    }

    /// Why the Store account cannot be expected to license a title it
    /// reached through Game Pass. Only said once the account's library was
    /// read: an unread library holds no subscriptions, which is not the same
    /// as holding none. `source` is what [`Self::source`] said for the same
    /// title, so it is not worked out twice.
    pub fn gap(
        &self,
        product_id: &str,
        source: &str,
        tiers: &gamepass::Tiers,
        held: &[&str],
    ) -> Option<SubscriptionGap> {
        if !self.known || source != GAME_PASS_CATALOGUE {
            return None;
        }
        if held.is_empty() {
            return Some(SubscriptionGap::NoSubscription);
        }
        let related = self.related(product_id);
        let outside = std::iter::once(product_id)
            .chain(self.related_gamepass(&related))
            .all(|id| tiers.covered(id, held) == Some(false));
        outside.then_some(SubscriptionGap::OutsideTier)
    }
}

pub const GAME_PASS_CATALOGUE: &str = "Game Pass catalogue";
pub const ACCESS_NOT_CHECKED: &str = "Access not checked";

/// Why the Store account cannot be expected to license a title it reached
/// through Game Pass. Absence from the collections listing is deliberately not
/// one of these: that listing is not exhaustive (see
/// `missing_purchase_entries_do_not_claim_that_access_is_missing`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriptionGap {
    /// A Game Pass title, and the account holds no subscription at all.
    NoSubscription,
    /// The account subscribes, but no tier it holds includes the title.
    OutsideTier,
}

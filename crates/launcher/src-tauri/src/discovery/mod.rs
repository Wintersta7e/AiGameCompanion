pub(crate) mod epic;
pub(crate) mod steam;

use std::collections::BTreeSet;

use crate::models::{Game, GameSource};

/// What one source's scan found, and which of that source's stored games it
/// takes out of the library.
///
/// `removes` is the load-bearing part: a scan that could not read everything
/// still returns a plausible-looking list, and a stored game missing from it
/// is not thereby uninstalled. Taking it out destroys its play time.
pub(crate) struct ScanOutcome {
    pub source: GameSource,
    pub games: Vec<Game>,
    pub removes: Removes,
    /// Ids of listed games the source had no description of this time: their
    /// stored name, cover and source id are better than what the scan made up.
    pub undescribed: BTreeSet<String>,
}

/// The stored games of its own source a scan takes out of the library.
pub(crate) enum Removes {
    /// Every one it does not list: it saw all that is installed.
    Unlisted,
    /// The ones with these ids. Every other one stays, listed or not.
    Only(BTreeSet<String>),
}

impl ScanOutcome {
    /// A scan that takes nothing out: it could not see all that is installed.
    pub(crate) const fn partial(source: GameSource, games: Vec<Game>) -> Self {
        Self {
            source,
            games,
            removes: Removes::Only(BTreeSet::new()),
            undescribed: BTreeSet::new(),
        }
    }

    /// Whether this scan takes `stored`, a game it does not list, out of the
    /// library. A scan never speaks for another source.
    pub(crate) fn takes_out(&self, stored: &Game) -> bool {
        self.source == stored.source
            && match &self.removes {
                Removes::Unlisted => true,
                Removes::Only(ids) => ids.contains(&stored.id),
            }
    }
}

//! The thread listing as the web API last sent it, kept until the daemon
//! announces it may have changed, so a page or another machine asking for
//! an unchanged listing is answered without a turn of the core (ADR 0189).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use axum::body::Bytes;

/// How long a listing is kept with nothing announced: a change no event
/// tells of shows within this.
const KEPT_FOR: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(crate) struct Listing {
    /// Bumped whenever the listing may have changed.
    version: AtomicU64,
    kept: Mutex<Option<Kept>>,
}

/// A listing's JSON, as built at `version`.
#[derive(Clone)]
pub(crate) struct Kept {
    version: u64,
    at: Instant,
    pub(crate) etag: String,
    pub(crate) body: Bytes,
}

impl Listing {
    /// The listing may have changed.
    pub(crate) fn changed(&self) {
        self.version.fetch_add(1, Ordering::AcqRel);
    }

    /// Where the listing stands now: read before asking for a listing, and
    /// kept with it, so a change while it's built isn't missed.
    pub(crate) fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    /// Whether a listing is kept, which is to be told when it changes.
    pub(crate) fn is_kept(&self) -> bool {
        self.kept.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some()
    }

    /// The listing kept, if nothing changed since it was built.
    pub(crate) fn current(&self) -> Option<Kept> {
        let kept = self.kept.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        kept.as_ref().filter(|kept| kept.version == self.version() && kept.at.elapsed() < KEPT_FOR).cloned()
    }

    /// Keeps `body`, the listing as it stood at `version`.
    pub(crate) fn keep(&self, version: u64, body: Bytes) -> Kept {
        let kept = Kept { version, at: Instant::now(), etag: silt_proto::view::etag_of(&body), body };
        *self.kept.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(kept.clone());
        kept
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listing_is_kept_until_it_changes() {
        let listing = Listing::default();
        assert!(listing.current().is_none());
        let version = listing.version();
        let kept = listing.keep(version, Bytes::from_static(b"[]"));
        assert_eq!(listing.current().map(|current| current.etag), Some(kept.etag.clone()));
        listing.changed();
        assert!(listing.current().is_none(), "announced as changed");
        let again = listing.keep(listing.version(), Bytes::from_static(b"[]"));
        assert_eq!(again.etag, kept.etag, "the same listing has the same tag");
    }

    #[test]
    fn a_change_while_a_listing_is_built_isnt_kept_as_current() {
        let listing = Listing::default();
        let asked = listing.version();
        listing.changed();
        listing.keep(asked, Bytes::from_static(b"[]"));
        assert!(listing.current().is_none());
    }
}

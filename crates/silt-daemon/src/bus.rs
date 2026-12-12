//! Telling browsers what changed (ADR 0021): the core sends events to a
//! broadcast channel that every `/api/events` socket reads and filters by
//! what it subscribed to.

use silt_log::{Delta, Op};
use silt_types::{FamilyId, ThreadId};

use crate::core::Core;
use crate::protocol::{BusEvent, TextKind};

/// How often at most a side checks whether the page's global views changed.
const VIEWS_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

/// What each of the page's global views last said, by a hash of it, so the
/// bus tells the page when one changes rather than the page reading each
/// again on every view that shows it (#716).
#[derive(Default)]
pub(crate) struct ViewsTold {
    at: Option<std::time::Instant>,
    status: Option<u64>,
    workspaces: Option<u64>,
    plugins: Option<u64>,
    large_scans: Option<u64>,
}

fn hash_of(view: &impl serde::Serialize) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let bytes = serde_json::to_vec(view).ok()?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    Some(hasher.finish())
}

/// Whether `view` differs from what `told` last said, keeping it.
fn changed(told: &mut Option<u64>, view: &impl serde::Serialize) -> bool {
    let now = hash_of(view);
    let was = std::mem::replace(told, now);
    was.is_some() && was != now
}

/// Events a socket may fall behind by before it is told it lagged.
pub(crate) const CAPACITY: usize = 1024;

impl Core {
    /// Tells the page which of the global views this side answers changed
    /// since it last looked, while a page listens. A hosted page has no bus,
    /// and reads them again on its own.
    pub(crate) async fn announce_views(&mut self) {
        if !self.heard() || self.views_told.at.is_some_and(|at| at.elapsed() < VIEWS_EVERY) {
            return;
        }
        self.views_told.at = Some(std::time::Instant::now());
        if self.is_agents() {
            let status = self.status_view();
            if changed(&mut self.views_told.status, &status) {
                self.announce(BusEvent::Status);
            }
            let workspaces = self.workspaces_view();
            if changed(&mut self.views_told.workspaces, &workspaces) {
                self.announce(BusEvent::Workspaces);
            }
            let plugins = crate::plugins::installed::views(&self.data_dir);
            if changed(&mut self.views_told.plugins, &plugins) {
                self.announce(BusEvent::Plugins);
            }
        }
        if self.is_files()
            && let Ok(scans) = self.large_scans_view().await
            && changed(&mut self.views_told.large_scans, &scans)
        {
            self.announce(BusEvent::LargeScans);
        }
    }

    /// Whether any browser listens, so no event is built for nobody.
    pub(crate) fn heard(&self) -> bool {
        self.bus.receiver_count() > 0
    }

    /// Whether anyone is told when the thread listing changes: a browser,
    /// or the listing the web API keeps for whoever asks for it next.
    pub(crate) fn listing_followed(&self) -> bool {
        self.heard() || self.listing.is_kept()
    }

    pub(crate) fn announce(&self, event: BusEvent) {
        if event.changes_listing() {
            self.listing.changed();
        }
        if self.heard() {
            let _ = self.bus.send(event);
        }
    }

    /// `deltas` were stored for the family: each of its threads changed,
    /// and the listing may have.
    pub(crate) fn announce_family(&self, family: FamilyId, deltas: &[Delta]) {
        self.listing.changed();
        if !self.heard() {
            return;
        }
        let length = self.local_log_len(family);
        for thread in self.threads.values().filter(|thread| thread.family == family) {
            self.announce(BusEvent::Thread { thread: thread.id.to_string(), deltas: length });
        }
        if deltas.iter().any(|delta| matches!(delta.op, Op::Mr(_))) {
            self.announce(BusEvent::Mrs);
        }
        self.announce(BusEvent::Threads);
    }

    pub(crate) fn announce_agent(&mut self, thread: ThreadId) {
        self.listing.changed();
        let status = self.agent_status(thread);
        self.lan.agent_changed(thread, status.as_ref());
        if self.heard() {
            self.announce(BusEvent::Agent { thread: thread.to_string(), status: self.shown_status(thread).map(Box::new) });
        }
    }

    pub(crate) fn announce_text(&self, thread: ThreadId, kind: TextKind, text: &str, after: Option<usize>) {
        if self.heard() && !text.is_empty() {
            let thread = thread.to_string();
            self.announce(BusEvent::AgentText { thread, kind, text: text.to_owned(), tool_use_id: None, restart: false, after });
        }
    }

    /// What's new in a tool call's output, which ACP sends whole each time.
    pub(crate) fn announce_tool_output(&self, thread: ThreadId, tool_use_id: &str, before: &str, output: &str) {
        if !self.heard() {
            return;
        }
        let Some((text, restart)) = piece(before, output) else {
            return;
        };
        self.announce(BusEvent::AgentText {
            thread: thread.to_string(),
            kind: TextKind::Tool,
            text,
            tool_use_id: Some(tool_use_id.to_owned()),
            restart,
            after: None,
        });
    }
}

/// What `output` adds to `before`, or all of it when it replaced `before`
/// (`true`); nothing when it is the same.
fn piece(before: &str, output: &str) -> Option<(String, bool)> {
    if before == output {
        return None;
    }
    Some(match output.strip_prefix(before) {
        Some(added) => (added.to_owned(), false),
        None => (output.to_owned(), true),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_s_output_is_sent_a_piece_at_a_time() {
        assert_eq!(piece("", "compiling"), Some(("compiling".into(), false)));
        assert_eq!(piece("compiling", "compiling\nok"), Some(("\nok".into(), false)));
        assert_eq!(piece("compiling\nok", "compiling\nok"), None);
        assert_eq!(piece("step 1", "step 2"), Some(("step 2".into(), true)), "a replaced output starts over");
    }

    #[tokio::test]
    async fn a_global_view_that_changed_is_announced_once() {
        let data = tempfile::tempdir().expect("temp dir");
        let store = silt_store::Store::open(data.path()).await.expect("opens");
        let (events, _) = tokio::sync::mpsc::unbounded_channel();
        let mut core = Core::load(store, silt_types::ActorId(1), data.path(), events).await.expect("loads");
        let mut heard = core.bus.subscribe();
        core.announce_views().await;
        assert!(heard.try_recv().is_err(), "the first look only notes what each says");
        core.recoveries.push("0123".into());
        core.announce_views().await;
        assert!(heard.try_recv().is_err(), "not looked at again within a second");
        core.views_told.at = None;
        core.announce_views().await;
        assert_eq!(heard.try_recv().ok(), Some(BusEvent::Status));
        assert!(heard.try_recv().is_err(), "only the view that changed");
        core.views_told.at = None;
        core.announce_views().await;
        assert!(heard.try_recv().is_err(), "once");
    }
}

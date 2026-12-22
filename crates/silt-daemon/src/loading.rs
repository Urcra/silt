//! Events that name a family the daemon doesn't hold wait while the loader
//! loads it, and the core goes on with others (ADR 0116). So do requests for
//! a history the daemon doesn't keep, while it's read whole off the core
//! (ADR 0127).

use std::collections::{BTreeSet, HashMap, HashSet};

use silt_log::Family;
use silt_types::{FamilyId, ThreadId};
use tokio::sync::oneshot;
use tracing::warn;

use crate::core::{Core, CoreError, Event};
use crate::families::{Fetched, Waits};
use crate::history::WholeRead;
use crate::load::Loaded;
use crate::protocol::{Request, Response};

/// The events waiting for each family being loaded, in the order they came,
/// the requests waiting for the stale digests to be taken, and those
/// waiting for each history being read whole.
#[derive(Default)]
pub(crate) struct Waiting(
    HashMap<FamilyId, Vec<Event>>,
    Vec<Event>,
    HashMap<ThreadId, Vec<Event>>,
    /// The families being loaded that someone waits for, so a load queued
    /// behind work no one waits on is asked for again ahead of it.
    HashSet<FamilyId>,
);

impl Waiting {
    /// Whether the family is being loaded for events that wait for it.
    pub(crate) fn loads(&self, family: &FamilyId) -> bool {
        self.0.contains_key(family)
    }

    /// Whether no event waits for anything to load or be read.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty() && self.1.is_empty() && self.2.is_empty()
    }
}

impl Core {
    /// The event, if it can be handled now; else it waits for the families
    /// it names to load.
    pub(crate) fn unless_loading(&mut self, event: Event) -> Option<Event> {
        if let Some((thread, cut)) = self.history_asked(&event) {
            return self.unless_reading(thread, cut, event);
        }
        let named = match &event {
            // A hook's family is held while its session is; and hooks must
            // be taken in the order their agent sent them.
            Event::Request(Request::Hook { .. } | Request::Scoped { .. } | Request::Shutdown | Request::Ping, _) => {
                return Some(event);
            }
            // They read no family, and the app shows nothing until `OpenWeb`
            // answers, nor starts a thread without its workspaces: a daemon
            // killed with the machine, as Windows does, starts with stale
            // digests that take a cold store seconds.
            Event::Request(
                Request::OpenWeb { .. } | Request::AgentHomes | Request::DaemonBuild | Request::Status | Request::Workspaces,
                _,
            ) => {
                return Some(event);
            }
            // Views across families would load every family without a digest
            // and hold them all; they wait for the digests instead.
            Event::Request(..) if self.digests_missing() => {
                self.waiting.1.push(event);
                return None;
            }
            Event::Request(request, _) if request.reads_no_family() => return Some(event),
            Event::Request(Request::Comments { .. }, _) if self.answerable_early(&event) => return Some(event),
            Event::Request(request, _) => self.families_named(request),
            Event::JobFor { family, .. } => std::iter::once(*family).collect(),
            // What a watcher or a rescan heard is compared with the checkout's
            // entries first, and waits for the family only when something
            // differs (ADR 0194), behind any event waiting for it already.
            Event::Changed { checkout, .. }
                if self.checkouts.get(checkout).is_some_and(|held| !self.waiting.0.contains_key(&held.family)) =>
            {
                return Some(event);
            }
            Event::Changed { checkout, .. } | Event::FirstCapture { checkout } | Event::LargeChange { checkout } => {
                self.checkouts.get(checkout).map(|held| held.family).into_iter().collect()
            }
            _ => return Some(event),
        };
        let Some(family) = named.into_iter().find(|family| self.waiting.0.contains_key(family) || self.unheld(*family)) else {
            return Some(event);
        };
        // A page or a command waits for its answer; a rescan doesn't.
        let waits = if matches!(event, Event::Request(..)) { Waits::Someone } else { Waits::NoOne };
        self.load_later(family, Vec::new(), waits);
        self.waiting.0.entry(family).or_default().push(event);
        None
    }

    /// The thread whose history the request reads, and whether it asks for
    /// it cut, as a page of the web UI carries it. Not while a family has no
    /// digest, which every request waits for.
    fn history_asked(&self, event: &Event) -> Option<(ThreadId, bool)> {
        if self.digests_missing() {
            return None;
        }
        let (thread, cut) = match event {
            Event::Request(Request::HistoryRead { thread, cut, .. }, _) => (thread, *cut),
            Event::Request(Request::ThreadSkills { thread }, _) => (thread, false),
            Event::Request(Request::Turns { thread }, _) => (thread, true),
            _ => return None,
        };
        self.find_thread(thread).ok().map(|thread| (thread, cut))
    }

    /// The request for `thread`'s history, if it can be answered now. A page
    /// of a history kept as it is now needs no family loaded. A family not
    /// held is loaded with the history read in it; a history not kept is
    /// read on a blocking thread. Either way the core goes on meanwhile: a
    /// long thread read whole would hold up every other event for a second
    /// or more, the web UI switching threads among them.
    fn unless_reading(&mut self, thread: ThreadId, cut: bool, event: Event) -> Option<Event> {
        if cut && self.history_kept_now(thread) {
            return Some(event);
        }
        let event = match cut {
            true => self.answer_from_rows(thread, event)?,
            false => event,
        };
        let family = self.threads[&thread].family;
        if self.waiting.0.contains_key(&family) || self.unheld(family) {
            self.load_later(family, vec![thread], Waits::Someone);
            self.waiting.0.entry(family).or_default().push(event);
            return None;
        }
        if !self.waiting.2.contains_key(&thread) && !self.history_unkept(thread) {
            return Some(event);
        }
        self.read_later(thread);
        self.waiting.2.entry(thread).or_default().push(event);
        None
    }

    /// Answers a cut page of the thread's history, or its turns, from its
    /// rows, off the core and without its family (ADR 0214). The event back
    /// when the thread has none, to answer as before; and sent back to the
    /// core, to answer so, if its rows turn out not to be its whole history.
    fn answer_from_rows(&self, thread: ThreadId, event: Event) -> Option<Event> {
        let Some(rows) = self.history_rows.clone().filter(|rows| rows.pages(thread)) else {
            return Some(event);
        };
        let Event::Request(request, reply) = event else {
            return Some(event);
        };
        let family = self.threads[&thread].family;
        let events = self.events.clone();
        tokio::spawn(async move {
            let answered = match &request {
                Request::HistoryRead { offset, limit, known, cut, tail, before, .. } => {
                    let asked = crate::history::PageAsked {
                        offset: *offset,
                        limit: *limit,
                        known: *known,
                        cut: *cut,
                        tail: *tail,
                        before: *before,
                    };
                    rows.page(family, thread, asked).await.map(|page| page.map(Response::ok))
                }
                Request::Turns { .. } => rows.turns(family, thread).await.map(|turns| turns.map(Response::ok)),
                _ => Ok(None),
            };
            match answered {
                Ok(Some(response)) => {
                    let _ = reply.send(response);
                }
                Ok(None) => {
                    rows.decline(thread);
                    let _ = events.send(Event::Request(request, reply));
                }
                Err(error) => {
                    warn!(%error, %thread, "could not read a page of the thread's history from its rows");
                    rows.decline(thread);
                    let _ = events.send(Event::Request(request, reply));
                }
            }
        });
        None
    }

    fn read_later(&self, thread: ThreadId) {
        if self.waiting.2.contains_key(&thread) {
            return;
        }
        let family = self.threads[&thread].family;
        let events = self.events.clone();
        // A log let go of (ADR 0116) would be read back here, on the core,
        // before the history could be cloned from it: the loader reads both
        // in a copy of the family instead. A log is let go of only while the
        // store holds just its deltas, so the copy's is the same.
        // The history the store kept, if it was read at the log's length,
        // goes first: a copy of the longest family took seconds (#713).
        if let Some(loader) = self.families.loader()
            && let Some(version) = self.families.loaded(&family).filter(|held| !held.log_decoded()).map(Family::log_len)
        {
            let (loader, store) = (loader.clone(), self.store.clone());
            let root = self.families.root(&family).map(ToOwned::to_owned);
            tokio::spawn(async move {
                let kept = store.history(thread).await.ok().flatten();
                let kept =
                    kept.and_then(|stored| WholeRead::from_store(thread, &stored)).filter(|whole| whole.version() == version);
                let whole = match kept {
                    Some(whole) => Some(Box::new(whole)),
                    None => {
                        let answer = loader.load_later(family, root, vec![thread], Waits::Someone, None);
                        answer.await.ok().and_then(|mut fetched| fetched.histories.pop()).map(Box::new)
                    }
                };
                let _ = events.send(Event::HistoryRead { thread, whole, copy: true });
            });
            return;
        }
        // A long history let go of is in the store, and read on from there
        // with the log held here: cloning the items to read it whole would
        // hold the thread twice over (#688).
        let store = self.store.clone();
        tokio::spawn(async move {
            let kept = match store.history(thread).await {
                Ok(Some(stored)) => WholeRead::from_store(thread, &stored).filter(WholeRead::reads_on),
                _ => None,
            };
            let _ = match kept {
                Some(whole) => events.send(Event::HistoryRead { thread, whole: Some(Box::new(whole)), copy: false }),
                None => events.send(Event::HistoryNotKept { thread }),
            };
        });
    }

    /// Reads the thread's history whole on a blocking thread, the store
    /// keeping none to read on from.
    pub(crate) fn history_not_kept(&mut self, thread: ThreadId) {
        if !self.threads.contains_key(&thread) {
            self.history_read(thread, None, false);
            return;
        }
        let events = self.events.clone();
        let to_read = self.history_to_read(thread);
        tokio::spawn(async move {
            let whole = tokio::task::spawn_blocking(move || to_read.read()).await.ok().map(Box::new);
            let _ = events.send(Event::HistoryRead { thread, whole, copy: false });
        });
    }

    /// A history read whole off the core is kept, and the requests waiting
    /// for it go on. One read in a copy of a family that changed since is
    /// dropped, as the copy may not have been the same, and one that failed
    /// is read here instead, so the requests needn't wait for another.
    pub(crate) fn history_read(&mut self, thread: ThreadId, whole: Option<WholeRead>, copy: bool) {
        let length = self.threads.get(&thread).map(|record| self.local_log_len(record.family));
        match whole {
            Some(whole) if copy && Some(whole.version()) != length => {}
            Some(whole) => self.take_whole(whole),
            None => warn!(%thread, "could not read the history off the core; it's read here"),
        }
        let waiting = self.waiting.2.remove(&thread).unwrap_or_default();
        if self.threads.contains_key(&thread) && self.history_unkept(thread) {
            self.history_entries(thread);
        }
        for event in waiting {
            self.send_on(event);
        }
    }

    /// Sends on an event that waited, a page's view ahead of the rest again.
    fn send_on(&self, event: Event) {
        let to = match &event {
            Event::Request(request, _) if request.is_view() => &self.views.sender,
            _ => &self.events,
        };
        let _ = to.send(event);
    }

    /// Answers the views of pages waiting now, between the steps of long
    /// work such as recording what an agent wrote (ADR 0127). Each step
    /// leaves the family as it would be between events.
    pub(crate) async fn answer_views(&mut self) {
        while let Ok(event) = self.views.receiver.try_recv() {
            match self.unless_loading(event) {
                Some(Event::Request(request, reply)) => Box::pin(self.request(request, reply)).await,
                Some(other) => self.ahead_later.push_back(other),
                None => {}
            }
        }
    }

    /// Lets the requests that waited for the stale digests go on, and has
    /// the families' history and usage rows caught up only now: they write
    /// to the store too, and competing for its one writer as every digest
    /// was taken, writes waited out its timeout and failed (#1017).
    pub(crate) fn digests_taken(&mut self) {
        tracing::info!(waited = self.waiting.1.len(), "stale digests taken; the requests that waited go on");
        self.release_digest_waiters();
        self.take_in_history_rows();
    }

    /// Lets the requests that waited for the families without a digest go
    /// on, once each has one, provisional or taken.
    pub(crate) fn release_digest_waiters(&mut self) {
        for event in std::mem::take(&mut self.waiting.1) {
            self.send_on(event);
        }
    }

    /// Whether the family is known here but not held, and can be loaded.
    pub(crate) fn unheld(&self, family: FamilyId) -> bool {
        self.families.knows(&family) && !self.families.is_loaded(&family) && self.families.loader().is_some()
    }

    fn load_later(&mut self, family: FamilyId, threads: Vec<ThreadId>, waits: Waits) {
        let asked_already = self.waiting.0.contains_key(&family);
        let urgent_already = self.waiting.3.contains(&family);
        if asked_already && (waits == Waits::NoOne || urgent_already) {
            return;
        }
        let Some(loader) = self.families.loader() else {
            return;
        };
        // A load no one waited for that's under way answers this too, with
        // the histories asked for read in it, and sooner than another would:
        // the longest family's took seconds twice over (#713).
        if asked_already && loader.join(family, &threads) {
            return;
        }
        if waits == Waits::Someone {
            self.waiting.3.insert(family);
        }
        let root = self.families.root(&family).map(ToOwned::to_owned);
        let (early, mut read_early) = tokio::sync::mpsc::unbounded_channel();
        let mut answer: oneshot::Receiver<Fetched> = loader.load_later(family, root, threads, waits, Some(early));
        let events = self.events.clone();
        let send_early = move |read: crate::history::EarlyRead| {
            let event = match read {
                crate::history::EarlyRead::Histories(histories) if histories.is_empty() => return,
                crate::history::EarlyRead::Histories(histories) => Event::EarlyHistories { family, histories },
                crate::history::EarlyRead::Comments { comments, version } => Event::EarlyComments { family, comments, version },
            };
            let _ = events.send(event);
        };
        let events = self.events.clone();
        // One task, so what was read early always reaches the core before the
        // family it was read from: the loader sends it all before answering,
        // and a family held first had the early reads dropped (#873).
        tokio::spawn(async move {
            let answered = loop {
                tokio::select! {
                    biased;
                    Some(read) = read_early.recv() => send_early(read),
                    answered = &mut answer => break answered,
                }
            };
            while let Ok(read) = read_early.try_recv() {
                send_early(read);
            }
            let loaded = answered.unwrap_or_else(|_| Fetched {
                result: Err(CoreError::Invalid("the loader stopped".into())),
                histories: Vec::new(),
            });
            let _ = events.send(Event::Loaded { family, result: Box::new(loaded.result), histories: loaded.histories });
        });
    }

    /// Keeps the histories read early in the family being loaded, those
    /// read at the length its log has here, and lets the requests waiting
    /// for the family only to read them go on (#815).
    pub(crate) fn early_histories(&mut self, family: FamilyId, histories: Vec<WholeRead>) {
        if self.families.is_loaded(&family) {
            return;
        }
        let length = self.local_log_len(family);
        for whole in histories.into_iter().filter(|whole| whole.version() == length) {
            self.take_whole(whole);
        }
        self.send_on_answerable(family);
    }

    /// Keeps the comments read early in the family being loaded, if read at
    /// the length its log has here, and lets the requests for them go on.
    /// Only while it loads: all that changes it waits for that (#843).
    pub(crate) fn early_comments_read(&mut self, family: FamilyId, comments: Vec<silt_log::Delta>, version: usize) {
        if self.families.is_loaded(&family) || !self.waiting.0.contains_key(&family) || version != self.local_log_len(family) {
            return;
        }
        self.early_comments.insert(family, comments);
        self.send_on_answerable(family);
    }

    /// Lets the requests waiting for the family go on that what was read of
    /// it early answers: histories and turns kept now, and comments.
    fn send_on_answerable(&mut self, family: FamilyId) {
        let Some(waiting) = self.waiting.0.get_mut(&family) else {
            return;
        };
        let events = std::mem::take(waiting);
        let (ready, still): (Vec<Event>, Vec<Event>) = events.into_iter().partition(|event| self.answerable_early(event));
        self.waiting.0.insert(family, still);
        for event in ready {
            self.send_on(event);
        }
    }

    fn answerable_early(&self, event: &Event) -> bool {
        if let Some((thread, cut)) = self.history_asked(event) {
            return cut && self.history_kept_now(thread);
        }
        match event {
            Event::Request(Request::Comments { thread, .. }, _) => {
                self.find_thread(thread).is_ok_and(|thread| self.early_comments(thread).is_some())
            }
            _ => false,
        }
    }

    /// Holds what the loader loaded of the family, unless something loaded
    /// it meanwhile, and lets what waited for it go on.
    pub(crate) fn loaded(&mut self, family: FamilyId, result: Result<Loaded, CoreError>, histories: Vec<WholeRead>) {
        match result {
            Ok(loaded) if !self.families.is_loaded(&family) => {
                let root = self.families.root(&family).map(ToOwned::to_owned);
                self.families.hold(family, loaded, root);
                // Read in the very family now held, so as it is now.
                for whole in histories {
                    self.take_whole(whole);
                }
            }
            Ok(_) | Err(CoreError::LoadedAlready) => {}
            Err(error) => warn!(%error, %family, "could not load the family; what needs it loads it again"),
        }
        self.early_comments.remove(&family);
        self.waiting.3.remove(&family);
        for event in self.waiting.0.remove(&family).unwrap_or_default() {
            self.send_on(event);
        }
    }

    /// The families a request names: those of the threads its strings name
    /// whole, or as `find_thread` takes them, and of the merge requests.
    fn families_named(&self, request: &Request) -> BTreeSet<FamilyId> {
        let value = serde_json::to_value(request).unwrap_or_default();
        let mut strings = Vec::new();
        strings_in(&value, &mut strings);
        let mut named = BTreeSet::new();
        for text in strings.iter().filter(|text| (8..=64).contains(&text.len())) {
            if let Ok(thread) = self.find_thread(text) {
                named.insert(self.threads[&thread].family);
            } else if let Ok((family, _)) = self.find_mr(text) {
                named.insert(family);
            }
        }
        named
    }
}

fn strings_in<'a>(value: &'a serde_json::Value, found: &mut Vec<&'a str>) {
    match value {
        serde_json::Value::String(text) => found.push(text),
        serde_json::Value::Array(values) => values.iter().for_each(|value| strings_in(value, found)),
        serde_json::Value::Object(fields) => fields.values().for_each(|value| strings_in(value, found)),
        _ => {}
    }
}

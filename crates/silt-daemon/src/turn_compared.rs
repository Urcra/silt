//! A turn's compared files, worked out off the side's turn and kept by
//! the versions its diff runs between (#850). Comparing a large family's
//! trees at two versions took a second of the agent's side for each turn
//! bar a page showed, and every diff page of a turn did it again.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};

use silt_crdt::{FileTree, InodeId, VersionVector};
use silt_log::Hide;
use silt_proto::view::StatsPage;
use silt_types::{FamilyId, ThreadId};
use tokio::sync::oneshot;

use crate::core::Core;
use crate::off_core::Done;
use crate::protocol::{Request, Response};
use crate::views::{ChangeToRead, Compared, DiffRange, TurnRange, compare_trees, diff_range, kept_changes};

/// How many turns' compared files are kept: the few a page shows at once.
const KEPT: usize = 8;

/// A family with more inodes than this has a turn's files compared off the
/// side's turn; a smaller one's take milliseconds.
pub(crate) const COMPARED_APART_FROM: usize = 20_000;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Key {
    family: FamilyId,
    from: VersionVector,
    to: VersionVector,
}

/// What waits for a turn's files to be compared, asked again once they are.
pub(crate) enum Parked {
    Asked(Request, oneshot::Sender<Response>),
    /// Stats counted ahead, which no one waits for.
    Ahead {
        thread: String,
        turns: TurnRange,
        page: StatsPage,
    },
}

/// A turn's files compared, and those of them whose paths stayed and
/// content changed, read: what its stats count first (#852).
pub(crate) struct Apart {
    compared: Vec<Compared>,
    changes: Vec<ChangeToRead>,
}

struct Kept {
    key: Key,
    compared: Arc<Vec<Compared>>,
    /// Taken by the count they're for: they hold the files' texts, which
    /// after a checkout rewriting 20,000 files was most of the daemon's
    /// memory while kept.
    changes: std::sync::Mutex<Option<Vec<ChangeToRead>>>,
}

#[derive(Default)]
pub(crate) struct TurnCompared {
    kept: Vec<Kept>,
    comparing: Vec<(Key, Vec<Parked>)>,
    /// A copy of a family's tree as its log was this long, shared by the
    /// turns compared from it meanwhile.
    tree: Option<(FamilyId, usize, Weak<FileTree>)>,
}

impl TurnCompared {
    /// `family`'s files compared between `from` and `to`, if kept.
    pub(crate) fn kept(&self, family: FamilyId, from: &VersionVector, to: &VersionVector) -> Option<&Arc<Vec<Compared>>> {
        self.find(family, from, to).map(|kept| &kept.compared)
    }

    /// Those of them whose paths stayed and content changed, read.
    /// Those of them whose paths stayed and content changed, read, taken
    /// by the count they were read for.
    pub(crate) fn take_changes(&self, family: FamilyId, from: &VersionVector, to: &VersionVector) -> Option<Vec<ChangeToRead>> {
        self.find(family, from, to)?.changes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
    }

    /// Whether they're kept with those changes still to count.
    fn kept_to_count(&self, family: FamilyId, from: &VersionVector, to: &VersionVector) -> bool {
        self.find(family, from, to)
            .is_some_and(|kept| kept.changes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some())
    }

    fn find(&self, family: FamilyId, from: &VersionVector, to: &VersionVector) -> Option<&Kept> {
        self.kept.iter().find(|kept| kept.key.family == family && kept.key.from == *from && kept.key.to == *to)
    }

    fn keep(&mut self, key: Key, Apart { compared, changes }: Apart) {
        self.kept.retain(|kept| kept.key != key);
        if self.kept.len() >= KEPT {
            self.kept.remove(0);
        }
        self.kept.push(Kept { key, compared: Arc::new(compared), changes: std::sync::Mutex::new(Some(changes)) });
    }

    /// Forgets what's kept of `family`, let go of.
    pub(crate) fn forget(&mut self, family: FamilyId) {
        self.kept.retain(|kept| kept.key.family != family);
        if self.tree.as_ref().is_some_and(|(of, ..)| *of == family) {
            self.tree = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn kept_len(&self) -> usize {
        self.kept.len()
    }
}

impl Core {
    /// The versions a turn's diff of `thread` runs between, in a family
    /// large enough to compare them off the turn and not compared yet.
    /// A whole thread's diff from where it started is compared the same way:
    /// counting the heaviest's again took two seconds of the files' side
    /// each time its Changes opened (#766).
    /// For stats, compared again once the changes read with them were counted.
    fn to_compare(
        &self,
        thread: &str,
        turns: TurnRange,
        base: Option<&str>,
        hide: Hide,
        for_stats: bool,
    ) -> Option<(Key, ThreadId)> {
        if (turns.turn.is_none() && turns.to_turn.is_some()) || base.is_some() || hide.any() {
            return None;
        }
        let thread = self.find_thread(thread).ok()?;
        let family_id = self.thread_records().get(&thread)?.family;
        let family = self.families.get(&family_id)?;
        if family.tree().len() <= self.compared_apart_from {
            return None;
        }
        let DiffRange::Versions { from, to } = diff_range(family, thread, turns, None).ok()? else {
            return None;
        };
        let kept = match for_stats {
            true => self.turn_compared.kept_to_count(family_id, &from, &to),
            false => self.turn_compared.kept(family_id, &from, &to).is_some(),
        };
        if kept {
            return None;
        }
        Some((Key { family: family_id, from, to }, thread))
    }

    /// Parks `request` until its turn's files are compared off the turn,
    /// when they have to be: else gives it back to be answered now.
    pub(crate) fn park_for_compare(
        &mut self,
        request: Request,
        reply: oneshot::Sender<Response>,
    ) -> Option<(Request, oneshot::Sender<Response>)> {
        let asked = match &request {
            Request::Diff { thread, turn, to_turn, base, hide_git, hide_others, .. }
            | Request::DiffTurns { thread, turn, to_turn, base, hide_git, hide_others, .. }
            | Request::ThreadSeen { thread, turn, to_turn, base, hide_git, hide_others } => {
                let hide = Hide { git: *hide_git, others: *hide_others };
                self.to_compare(thread, TurnRange { turn: *turn, to_turn: *to_turn }, base.as_deref(), hide, false)
            }
            _ => None,
        };
        let Some((key, thread)) = asked else {
            return Some((request, reply));
        };
        // Whether files were marked seen is told without comparing them.
        if matches!(request, Request::ThreadSeen { .. }) && !self.personal.marked_any(thread) {
            return Some((request, reply));
        }
        self.compare_apart(key, Parked::Asked(request, reply));
        None
    }

    /// Parks a turn's stats, asked or counted ahead, until its files are
    /// compared off the turn, when they have to be. Whether it was.
    pub(crate) fn park_stats_for_compare(
        &mut self,
        thread: &str,
        turns: TurnRange,
        base: Option<&str>,
        hide: Hide,
        page: &StatsPage,
        reply: &mut Option<oneshot::Sender<Response>>,
    ) -> bool {
        let Some((key, _)) = self.to_compare(thread, turns, base, hide, true) else {
            return false;
        };
        let parked = match reply.take() {
            Some(reply) => {
                let request = Request::DiffStats {
                    thread: thread.to_owned(),
                    turn: turns.turn,
                    to_turn: turns.to_turn,
                    base: None,
                    hide_git: false,
                    hide_others: false,
                    page: page.clone(),
                };
                Parked::Asked(request, reply)
            }
            None => Parked::Ahead { thread: thread.to_owned(), turns, page: page.clone() },
        };
        self.compare_apart(key, parked);
        true
    }

    fn compare_apart(&mut self, key: Key, parked: Parked) {
        if let Some((_, waiting)) = self.turn_compared.comparing.iter_mut().find(|(comparing, _)| *comparing == key) {
            waiting.push(parked);
            return;
        }
        let Some(family) = self.families.get(&key.family) else {
            return;
        };
        let started = std::time::Instant::now();
        let len = family.log_len();
        let shared = match &self.turn_compared.tree {
            Some((of, at, tree)) if *of == key.family && *at == len => tree.upgrade(),
            _ => None,
        };
        let tree = shared.unwrap_or_else(|| {
            let tree = Arc::new(family.tree().clone());
            self.turn_compared.tree = Some((key.family, len, Arc::downgrade(&tree)));
            tree
        });
        let now = family.graph().version_vector(family.graph().frontier());
        let touched = family.touched_between(&key.from, &key.to);
        // Whose paths stayed is known once compared: those are of the touched.
        let touched_in_order: Vec<InodeId> = touched.iter().copied().collect();
        let files = family.files_apart(&touched_in_order);
        let blobs = self.store.blobs().clone();
        self.pulse.note_since("compare_apart_ms", started);
        self.turn_compared.comparing.push((key.clone(), vec![parked]));
        let (from, to) = (key.from.clone(), key.to.clone());
        self.off_core(
            move || {
                let compared = compare_trees(&tree, &now, &from, &to, &touched);
                let (kept, mut compared): (Vec<Compared>, Vec<Compared>) =
                    compared.into_iter().partition(|compared| compared.old_path == compared.new_path);
                let mut kept: HashMap<InodeId, Compared> = kept.into_iter().map(|kept| (kept.inode, kept)).collect();
                let these: Vec<bool> = touched_in_order.iter().map(|inode| kept.contains_key(inode)).collect();
                let kept: Vec<Compared> = touched_in_order.iter().filter_map(|inode| kept.remove(inode)).collect();
                let changes = kept_changes(files.only(&these), kept.clone(), &from, &to, &blobs);
                // What stayed as it was is no change for any reader.
                let changed: HashSet<InodeId> = changes.iter().filter_map(|change| change.change().inode).collect();
                compared.extend(kept.into_iter().filter(|kept| changed.contains(&kept.inode)));
                compared.sort_by_key(|compared| compared.inode);
                Apart { compared, changes }
            },
            move |apart| Done::TurnCompared { key: Box::new(key), apart: apart.map(Box::new) },
        );
    }

    /// Keeps a turn's files compared off the turn, and asks again what
    /// waited for them.
    pub(crate) async fn turn_compared(&mut self, key: Key, apart: Option<Apart>) {
        let at = self.turn_compared.comparing.iter().position(|(comparing, _)| *comparing == key);
        let waiting = at.map(|at| self.turn_compared.comparing.swap_remove(at).1).unwrap_or_default();
        let Some(apart) = apart else {
            for parked in waiting {
                if let Parked::Asked(_, reply) = parked {
                    let _ = reply.send(Response::error("the diff's files couldn't be compared"));
                }
            }
            return;
        };
        self.turn_compared.keep(key, apart);
        for parked in waiting {
            match parked {
                Parked::Asked(request, reply) => Box::pin(self.request(request, reply)).await,
                Parked::Ahead { thread, turns, page } => {
                    self.diff_stats_asked(&thread, turns, None, Hide::default(), page, None);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::sides::tests::{Pair, on_a_deep_stack};

    fn data(answer: Response) -> serde_json::Value {
        let Response::Ok { data } = answer else {
            panic!("answered: {answer:?}");
        };
        data
    }

    #[test]
    fn a_large_turns_stats_counted_from_its_files_read_off_the_turn_are_those_read_on_it() {
        on_a_deep_stack(|| async {
            let mut pair = Pair::start().await;
            let _prompt = pair.hook("UserPromptSubmit", json!({"prompt": "write them"}));
            pair.settle().await;
            let _started = pair.hook("PreToolUse", json!({"tool_name": "Bash", "tool_use_id": "t1"}));
            for n in 0..StatsPage::FIRST + 50 {
                std::fs::write(pair.root.join(format!("f{n:03}.txt")), "written\n").expect("writes");
            }
            std::fs::write(pair.root.join("README.md"), "hello\nagain\n").expect("writes");
            let _ended = pair.hook("PostToolUse", json!({"tool_name": "Bash", "tool_use_id": "t1"}));
            pair.settle().await;
            let _stopped = pair.hook("Stop", json!({}));
            pair.settle().await;
            let stats = Request::DiffStats {
                thread: pair.thread.to_string(),
                turn: Some(1),
                to_turn: None,
                base: None,
                hide_git: false,
                hide_others: false,
                page: StatsPage { offset: 0, limit: Some(1000), filter: None },
            };
            let counted = |answer: Response| {
                let mut page = data(answer);
                page["counting"] = json!(null);
                page
            };
            pair.agent.compared_apart_from = usize::MAX;
            let _first = pair.ask(stats.clone()).await;
            let on_the_turn = counted(pair.ask(stats.clone()).await);
            pair.agent.compared_apart_from = 0;
            pair.agent.kept_stats = crate::diff_kept::KeptStats::default();
            let _ = std::fs::remove_dir_all(pair.agent.data_dir.join("kept-stats"));
            let _first = pair.ask(stats.clone()).await;
            let apart = counted(pair.ask(stats).await);
            assert_eq!(apart, on_the_turn);
            assert_eq!(apart["totals"]["files"], json!(StatsPage::FIRST + 51), "{apart}");
        });
    }

    #[test]
    fn a_whole_threads_diff_compared_off_the_turn_is_the_diff_compared_on_it() {
        on_a_deep_stack(|| async {
            let mut pair = Pair::start().await;
            let _prompt = pair.hook("UserPromptSubmit", json!({"prompt": "write them"}));
            pair.settle().await;
            let _started = pair.hook("PreToolUse", json!({"tool_name": "Bash", "tool_use_id": "t1"}));
            std::fs::create_dir(pair.root.join("dir")).expect("makes a folder");
            std::fs::write(pair.root.join("dir/one.txt"), "one\n").expect("writes");
            std::fs::write(pair.root.join("README.md"), "hello\nagain\n").expect("writes");
            let _ended = pair.hook("PostToolUse", json!({"tool_name": "Bash", "tool_use_id": "t1"}));
            pair.settle().await;
            let thread = pair.thread.to_string();
            let asks = || {
                let thread = thread.clone();
                [
                    Request::DiffStats {
                        thread: thread.clone(),
                        turn: None,
                        to_turn: None,
                        base: None,
                        hide_git: false,
                        hide_others: false,
                        page: StatsPage::default(),
                    },
                    Request::Diff {
                        thread: thread.clone(),
                        turn: None,
                        to_turn: None,
                        base: None,
                        files: None,
                        path: None,
                        hide_git: false,
                        hide_others: false,
                    },
                    Request::DiffTurns {
                        thread,
                        turn: None,
                        to_turn: None,
                        base: None,
                        files: None,
                        path: None,
                        hide_git: false,
                        hide_others: false,
                    },
                ]
            };
            let mut on_the_turn = Vec::new();
            for asked in asks() {
                on_the_turn.push(data(pair.ask(asked).await));
            }
            for side in [&mut pair.agent, &mut pair.files] {
                side.compared_apart_from = 0;
                side.kept_stats = crate::diff_kept::KeptStats::default();
                let _ = std::fs::remove_dir_all(side.data_dir.join("kept-stats"));
            }
            let mut apart = Vec::new();
            for asked in asks() {
                apart.push(data(pair.ask(asked).await));
            }
            assert_eq!(apart, on_the_turn, "the same answers");
            assert!(on_the_turn[1].as_str().is_some_and(|diff| diff.contains("dir/one.txt")), "{:?}", on_the_turn[1]);
            assert_eq!(pair.files.turn_compared.kept_len(), 1, "the files' side compared it once");
        });
    }

    #[test]
    fn a_turns_diff_compared_off_the_turn_is_the_diff_compared_on_it_and_compared_once() {
        on_a_deep_stack(|| async {
            let mut pair = Pair::start().await;
            let _prompt = pair.hook("UserPromptSubmit", json!({"prompt": "write them"}));
            pair.settle().await;
            let _started = pair.hook("PreToolUse", json!({"tool_name": "Bash", "tool_use_id": "t1"}));
            std::fs::create_dir(pair.root.join("dir")).expect("makes a folder");
            std::fs::write(pair.root.join("dir/one.txt"), "one\n").expect("writes");
            std::fs::write(pair.root.join("README.md"), "hello\nagain\n").expect("writes");
            let _ended = pair.hook("PostToolUse", json!({"tool_name": "Bash", "tool_use_id": "t1"}));
            pair.settle().await;
            let _stopped = pair.hook("Stop", json!({}));
            pair.settle().await;
            let thread = pair.thread.to_string();
            let asks = || {
                let (turn, to_turn, base, hide_git, hide_others) = (Some(1), None, None, false, false);
                let thread = thread.clone();
                [
                    Request::DiffStats {
                        thread: thread.clone(),
                        turn,
                        to_turn,
                        base: base.clone(),
                        hide_git,
                        hide_others,
                        page: StatsPage::default(),
                    },
                    Request::Diff {
                        thread: thread.clone(),
                        turn,
                        to_turn,
                        base: base.clone(),
                        files: None,
                        path: None,
                        hide_git,
                        hide_others,
                    },
                    Request::DiffTurns { thread, turn, to_turn, base, files: None, path: None, hide_git, hide_others },
                ]
            };
            let mut on_the_turn = Vec::new();
            pair.agent.compared_apart_from = usize::MAX;
            for asked in asks() {
                on_the_turn.push(data(pair.ask(asked).await));
            }
            assert_eq!(pair.agent.turn_compared.kept_len(), 0);

            pair.agent.compared_apart_from = 0;
            pair.agent.kept_stats = crate::diff_kept::KeptStats::default();
            let _ = std::fs::remove_dir_all(pair.agent.data_dir.join("kept-stats"));
            let mut apart = Vec::new();
            for asked in asks() {
                apart.push(data(pair.ask(asked).await));
            }
            assert_eq!(apart, on_the_turn, "the same answers");
            assert!(on_the_turn[1].as_str().is_some_and(|diff| diff.contains("dir/one.txt")), "{:?}", on_the_turn[1]);
            assert_eq!(pair.agent.turn_compared.kept_len(), 1, "compared once, for all three");
        });
    }
}

//! A thread's `DiffStats` kept while its files stay as they are
//! (ADR 0169). A page asks for them again after every delta, and most
//! deltas are an agent's lines, which change no file: counting a large
//! thread's files again for each would hold up whoever answers.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use silt_log::{ConvOp, Delta, Hide, Op};
use silt_proto::view::DiffStat;
use silt_types::{DeltaSpan, FamilyId, ThreadId};
use tokio::sync::oneshot;

use crate::core::{Core, CoreError, RepoBases, to_response};
use crate::off_core::Done;
use crate::protocol::Response;
use crate::views::{ChangeToRead, TurnRange, counted_stat, git_base};

/// How many diffs' stats are kept: the few a page shows at once.
const KEPT: usize = 16;

/// How long one is kept at most. What a diff reads outside the log, such
/// as whether a blob was kept, clears them when it changes; this bounds
/// what that misses.
const KEPT_FOR: Duration = Duration::from_secs(30);

/// A diff of more files than this is counted off the side's turn: each
/// file's texts are read from git or the blobs, and 190,000 of them took
/// 25 s, while the side answered nothing else.
const COUNTED_IN_TURN: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Asked {
    thread: ThreadId,
    turn: Option<usize>,
    to_turn: Option<usize>,
    base: Option<String>,
    hide: (bool, bool),
}

struct Kept {
    family: FamilyId,
    /// How long the log was when these were counted, and its last delta
    /// then: the log has only grown since if that delta is still there.
    len: usize,
    last: Option<DeltaSpan>,
    at: Instant,
    answer: Counted,
}

/// Stats as answered, made once: a large diff's take a while to serialize.
#[derive(Clone)]
pub(crate) struct Counted {
    files: usize,
    answer: Response,
}

/// Stats being counted off the turn, and who waits for them.
pub(crate) struct Counting {
    asked: Asked,
    family: FamilyId,
    len: usize,
    last: Option<DeltaSpan>,
    /// What was kept was forgotten this many times when counting started:
    /// if it was again since, what's counted may be stale, and isn't kept.
    forgotten: u64,
}

#[derive(Default)]
pub(crate) struct KeptStats {
    kept: HashMap<Asked, Kept>,
    /// How many times stats were counted rather than found kept.
    counted: u64,
    forgotten: u64,
    waiting: HashMap<Asked, Vec<oneshot::Sender<Response>>>,
}

impl KeptStats {
    /// Forgets what's kept of `family`, whose copy here was replaced or
    /// let go of.
    pub(crate) fn forget(&mut self, family: FamilyId) {
        self.kept.retain(|_, kept| kept.family != family);
        self.forgotten += 1;
    }

    /// Forgets everything: something a diff reads outside the log changed.
    pub(crate) fn clear(&mut self) {
        self.kept.clear();
        self.forgotten += 1;
    }

    fn keep(&mut self, asked: Asked, kept: Kept) {
        if self.kept.len() >= KEPT {
            self.kept.clear();
        }
        self.kept.insert(asked, kept);
    }

    #[cfg(test)]
    pub(crate) fn counted(&self) -> u64 {
        self.counted
    }
}

/// Whether a delta leaves every diff of its family as it was: an agent's
/// own lines, which are most of what a turn appends.
fn changes_no_diff(delta: &Delta) -> bool {
    matches!(delta.op, Op::Conv(ConvOp::Native { .. }))
}

/// Each file's texts read and counted.
fn count(changes: Vec<ChangeToRead>, bases: &mut RepoBases<'_>) -> Counted {
    let stats: Vec<DiffStat> = changes.into_iter().map(|change| counted_stat(change, bases)).collect();
    Counted { files: stats.len(), answer: to_response(Ok(stats)) }
}

impl Core {
    /// Answers a thread's `DiffStats`, counted once for each state of its
    /// files, and off the turn when they're many.
    pub(crate) fn diff_stats_asked(
        &mut self,
        thread: &str,
        turns: TurnRange,
        base: Option<&str>,
        hide: Hide,
        reply: oneshot::Sender<Response>,
    ) {
        let thread = match self.find_thread(thread) {
            Ok(thread) => thread,
            Err(error) => {
                let _ = reply.send(to_response::<()>(Err(error)));
                return;
            }
        };
        // Against a branch, the diff is of git's state, which no delta tells of.
        if base.and_then(git_base).is_some() {
            let _ = reply.send(self.stats_answer(self.diff_stats(thread, turns, base, hide)));
            return;
        }
        let asked = Asked {
            thread,
            turn: turns.turn,
            to_turn: turns.to_turn,
            base: base.map(str::to_owned),
            hide: (hide.git, hide.others),
        };
        let family_id = self.thread_records()[&thread].family;
        let Some(family) = self.families.get(&family_id) else {
            let _ = reply.send(self.stats_answer(self.diff_stats(thread, turns, base, hide)));
            return;
        };
        // What's known of the log without reading it whole, which for a long
        // family left read is gigabytes held (#650).
        let len = family.log_len();
        let last = len.checked_sub(1).and_then(|at| family.log_since(at)).and_then(|tail| tail.first()).map(|delta| delta.span);
        if let Some(kept) = self.kept_stats.kept.get_mut(&asked) {
            let same_last = match kept.len.checked_sub(1) {
                None => true,
                Some(at) => family.log_since(at).and_then(|tail| tail.first()).map(|delta| delta.span) == kept.last,
            };
            let grown_only = kept.len <= len && same_last;
            let added_no_diff = family.log_since(kept.len).is_some_and(|added| added.iter().all(changes_no_diff));
            if grown_only && kept.at.elapsed() < KEPT_FOR && added_no_diff {
                (kept.len, kept.last) = (len, last);
                let counted = kept.answer.clone();
                let _ = reply.send(self.counted_answer(counted));
                return;
            }
        }
        if let Some(waiting) = self.kept_stats.waiting.get_mut(&asked) {
            waiting.push(reply);
            return;
        }
        let changes = match self.diff_changes_to_read(thread, turns, base, hide) {
            Ok(Some((_, changes))) => changes,
            Ok(None) => {
                let _ = reply.send(self.stats_answer(self.diff_stats(thread, turns, base, hide)));
                return;
            }
            Err(error) => {
                let _ = reply.send(to_response::<()>(Err(error)));
                return;
            }
        };
        self.kept_stats.counted += 1;
        let repo = self.family_repo(family_id).ok();
        if changes.len() <= COUNTED_IN_TURN {
            let counted = count(changes, &mut RepoBases::maybe(repo.as_ref(), self.store.blobs()));
            self.kept_stats.keep(asked, Kept { family: family_id, len, last, at: Instant::now(), answer: counted.clone() });
            let _ = reply.send(self.counted_answer(counted));
            return;
        }
        self.pulse.note("files_counted_later", changes.len() as u64);
        let counting = Counting { asked: asked.clone(), family: family_id, len, last, forgotten: self.kept_stats.forgotten };
        self.kept_stats.waiting.insert(asked, vec![reply]);
        let blobs = self.store.blobs().clone();
        // A repository is opened on the thread that reads it.
        let root = repo.map(|repo| repo.root().to_path_buf());
        self.off_core(
            move || {
                let repo = root.and_then(|root| silt_git::Repo::discover(&root).ok());
                count(changes, &mut RepoBases::maybe(repo.as_ref(), &blobs))
            },
            move |stats| Done::Counted(Box::new((counting, stats))),
        );
    }

    /// Answers those waiting for stats counted off the turn, and keeps them
    /// unless what's kept was forgotten meanwhile.
    pub(crate) fn counted(&mut self, counting: Counting, counted: Option<Counted>) {
        let mut waiting = self.kept_stats.waiting.remove(&counting.asked).unwrap_or_default();
        let answer = match counted {
            Some(counted) => {
                if counting.forgotten == self.kept_stats.forgotten {
                    let (family, len, last) = (counting.family, counting.len, counting.last);
                    self.kept_stats.keep(counting.asked, Kept { family, len, last, at: Instant::now(), answer: counted.clone() });
                }
                self.counted_answer(counted)
            }
            None => Response::error("the diff's files couldn't be counted"),
        };
        let last = waiting.pop();
        for reply in waiting {
            let _ = reply.send(answer.clone());
        }
        if let Some(reply) = last {
            let _ = reply.send(answer);
        }
    }

    fn counted_answer(&self, counted: Counted) -> Response {
        self.pulse.note("files", counted.files as u64);
        counted.answer
    }

    fn stats_answer(&self, stats: Result<Vec<DiffStat>, CoreError>) -> Response {
        if let Ok(stats) = &stats {
            self.pulse.note("files", stats.len() as u64);
        }
        to_response(stats)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use silt_log::{Author, SessionFile};

    use super::*;
    use crate::protocol::{Request, Response};
    use crate::sides::tests::{Pair, SESSION, on_a_deep_stack};

    /// The paths of the thread's diff, as a page is answered.
    async fn stats(pair: &mut Pair) -> Vec<String> {
        let thread = pair.thread.to_string();
        let asked = Request::DiffStats { thread, turn: None, to_turn: None, base: None, hide_git: false, hide_others: false };
        let Response::Ok { data } = pair.ask(asked).await else {
            panic!("the stats are answered");
        };
        let stats: Vec<DiffStat> = serde_json::from_value(data).expect("stats");
        stats.into_iter().map(|stat| stat.path).collect()
    }

    /// Has the session's tool `tool` write `name`, and waits for it to be
    /// recorded.
    async fn tool_writes(pair: &mut Pair, tool: &str, name: &str) {
        let _started = pair.hook("PreToolUse", json!({"tool_name": "Bash", "tool_use_id": tool}));
        std::fs::write(pair.root.join(name), "written\n").expect("writes");
        let _ended = pair.hook("PostToolUse", json!({"tool_name": "Bash", "tool_use_id": tool}));
        pair.settle().await;
    }

    #[test]
    fn a_threads_stats_are_counted_again_only_when_its_files_change() {
        on_a_deep_stack(|| async {
            let mut pair = Pair::start().await;
            let _prompt = pair.hook("UserPromptSubmit", json!({"prompt": "write them"}));
            tool_writes(&mut pair, "t1", "one.txt").await;
            assert_eq!(stats(&mut pair).await, ["one.txt"]);
            assert_eq!(
                (pair.files.kept_stats.counted(), pair.agent.kept_stats.counted()),
                (1, 0),
                "the files' side answers a diff"
            );

            // The agent's lines change no file.
            let session = pair.agent.session(SESSION).expect("its session").reference();
            for line in ["{\"said\":1}", "{\"said\":2}"] {
                let said = ConvOp::Native { session: session.clone(), file: SessionFile::Main, line: line.to_owned() };
                pair.agent.append_conv(pair.family, pair.thread, Author::User, said).await.expect("appends");
                pair.settle().await;
                assert_eq!(stats(&mut pair).await, ["one.txt"]);
            }
            assert_eq!(pair.files.kept_stats.counted(), 1, "not counted again for them");

            tool_writes(&mut pair, "t2", "two.txt").await;
            assert_eq!(stats(&mut pair).await, ["one.txt", "two.txt"]);
            assert_eq!(pair.files.kept_stats.counted(), 2);
        });
    }

    #[test]
    fn a_diff_of_many_files_is_counted_off_the_turn_once_for_everyone_asking() {
        on_a_deep_stack(|| async {
            let mut pair = Pair::start().await;
            let _prompt = pair.hook("UserPromptSubmit", json!({"prompt": "write them"}));
            let _started = pair.hook("PreToolUse", json!({"tool_name": "Bash", "tool_use_id": "t1"}));
            let many = COUNTED_IN_TURN + 1;
            for n in 0..many {
                std::fs::write(pair.root.join(format!("f{n:03}.txt")), "written\n").expect("writes");
            }
            let _ended = pair.hook("PostToolUse", json!({"tool_name": "Bash", "tool_use_id": "t1"}));
            pair.settle().await;

            let thread = pair.thread.to_string();
            let asked = Request::DiffStats { thread, turn: None, to_turn: None, base: None, hide_git: false, hide_others: false };
            let mut answers = [pair.send(asked.clone()), pair.send(asked)];
            let mut answered = [None, None];
            while answered.iter().any(Option::is_none) {
                if pair.agent_turns().await + pair.files_turns().await == 0 {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                for (answer, slot) in answers.iter_mut().zip(&mut answered) {
                    if slot.is_none() {
                        *slot = answer.try_recv().ok();
                    }
                }
            }
            for answer in answered.into_iter().flatten() {
                let Response::Ok { data } = answer else {
                    panic!("the stats are answered: {answer:?}");
                };
                let stats: Vec<DiffStat> = serde_json::from_value(data).expect("stats");
                assert_eq!(stats.len(), many);
                assert!(stats.iter().all(|stat| stat.added == 1 && stat.removed == 0), "{stats:?}");
            }
            assert_eq!(pair.files.kept_stats.counted(), 1, "counted once for both");
            assert_eq!(stats(&mut pair).await.len(), many);
            assert_eq!(pair.files.kept_stats.counted(), 1, "then kept");
        });
    }
}

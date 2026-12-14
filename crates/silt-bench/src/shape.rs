//! A store's shape (ADR 0175): what it holds as counts and distributions,
//! and nothing of what it says, so anyone's can be shared and a store like
//! it generated.

use serde::{Deserialize, Serialize};

pub const FORMAT: u64 = 1;

/// How a store is shaped. Every leaf is a number.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub format: u64,
    pub decoded: Decoded,
    pub store: StoreSize,
    pub counts: Counts,
    pub families: Families,
    /// Bytes of each line an agent's session file holds, by what it is, in
    /// the families other than the heaviest, which have their own sums.
    pub lines: LineDists,
    /// Of the families other than the heaviest, too.
    pub edits: Edits,
    pub projects: Projects,
    pub heaviest: Heaviest,
}

/// How much of the store was decoded to classify its deltas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decoded {
    pub families: u64,
    pub of_families: u64,
    pub deltas: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreSize {
    /// The database file and its WAL.
    pub database_bytes: u64,
    pub delta_chunk_bytes: u64,
    pub delta_row_bytes: u64,
    pub snapshot_bytes: u64,
    pub digest_bytes: u64,
    pub file_states: u64,
    pub file_state_bytes: u64,
    pub small_blobs: u64,
    pub small_blob_bytes: u64,
    /// Files under `blobs/`.
    pub blobs: u64,
    pub blob_bytes: u64,
    pub search_rows: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counts {
    /// Distinct repositories threads belong to.
    pub projects: u64,
    pub clones: u64,
    pub threads: u64,
    pub deleted_threads: u64,
    /// Threads of no project: sessions that ran outside a repository.
    pub threads_without_project: u64,
    pub chats: u64,
    pub memory_threads: u64,
    pub families: u64,
    pub forked_families: u64,
    pub forks: u64,
    pub merges: u64,
    pub merge_requests: u64,
    pub artifacts: u64,
    pub checkouts: u64,
    pub managed_checkouts: u64,
    pub sessions: u64,
    pub imports: u64,
    /// Families whose sessions are Claude Code's, Silt's own ACP records,
    /// or another agent's.
    pub claude_families: u64,
    pub acp_families: u64,
    pub other_agent_families: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Families {
    pub deltas: Dist,
    /// Its delta chunks and rows as stored, compressed.
    pub stored_bytes: Dist,
    /// Of the families with a snapshot.
    pub snapshot_bytes: Dist,
    pub snapshot_covers_percent: Dist,
    pub threads: Dist,
    pub files_edited: Dist,
    /// What the families other than the heaviest hold, summed: the mix a
    /// generated family's deltas are drawn in.
    pub mix: Ops,
    pub mix_line_bytes: LineBytes,
}

/// A family's deltas by what they do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ops {
    /// Lines of agents' session files: prompts, the agent's text, its tool
    /// calls, their results, and the rest (bookkeeping, attachments).
    pub user_lines: u64,
    pub assistant_lines: u64,
    pub tool_call_lines: u64,
    pub tool_result_lines: u64,
    pub other_lines: u64,
    /// Tool calls those lines hold.
    pub tool_calls: u64,
    pub session_starts: u64,
    pub turn_marks: u64,
    pub other_conversation: u64,
    pub dirs: u64,
    pub files: u64,
    pub text_edits: u64,
    pub inserted_bytes: u64,
    pub deleted_chars: u64,
    pub contents_set: u64,
    pub removes: u64,
    pub moves: u64,
    pub geneses: u64,
    pub commits: u64,
    pub other_git: u64,
    pub forks: u64,
    pub merges: u64,
    pub merge_requests: u64,
    pub comments: u64,
    pub page_writes: u64,
    pub leases: u64,
}

impl Ops {
    pub fn lines(&self) -> u64 {
        self.user_lines + self.assistant_lines + self.tool_call_lines + self.tool_result_lines + self.other_lines
    }

    /// Every delta counted, so the sum of a family's is its length.
    pub fn total(&self) -> u64 {
        self.lines()
            + self.session_starts
            + self.turn_marks
            + self.other_conversation
            + self.dirs
            + self.files
            + self.text_edits
            + self.contents_set
            + self.removes
            + self.moves
            + self.geneses
            + self.commits
            + self.other_git
            + self.forks
            + self.merges
            + self.merge_requests
            + self.comments
            + self.page_writes
            + self.leases
    }

    pub fn add(&mut self, other: &Self) {
        let Self {
            user_lines,
            assistant_lines,
            tool_call_lines,
            tool_result_lines,
            other_lines,
            tool_calls,
            session_starts,
            turn_marks,
            other_conversation,
            dirs,
            files,
            text_edits,
            inserted_bytes,
            deleted_chars,
            contents_set,
            removes,
            moves,
            geneses,
            commits,
            other_git,
            forks,
            merges,
            merge_requests,
            comments,
            page_writes,
            leases,
        } = other;
        self.user_lines += user_lines;
        self.assistant_lines += assistant_lines;
        self.tool_call_lines += tool_call_lines;
        self.tool_result_lines += tool_result_lines;
        self.other_lines += other_lines;
        self.tool_calls += tool_calls;
        self.session_starts += session_starts;
        self.turn_marks += turn_marks;
        self.other_conversation += other_conversation;
        self.dirs += dirs;
        self.files += files;
        self.text_edits += text_edits;
        self.inserted_bytes += inserted_bytes;
        self.deleted_chars += deleted_chars;
        self.contents_set += contents_set;
        self.removes += removes;
        self.moves += moves;
        self.geneses += geneses;
        self.commits += commits;
        self.other_git += other_git;
        self.forks += forks;
        self.merges += merges;
        self.merge_requests += merge_requests;
        self.comments += comments;
        self.page_writes += page_writes;
        self.leases += leases;
    }
}

/// Bytes of session file lines, summed by what they are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LineBytes {
    pub user: u64,
    pub assistant: u64,
    pub tool_call: u64,
    pub tool_result: u64,
    pub other: u64,
}

impl LineBytes {
    pub fn add(&mut self, other: &Self) {
        self.user += other.user;
        self.assistant += other.assistant;
        self.tool_call += other.tool_call;
        self.tool_result += other.tool_result;
        self.other += other.other;
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LineDists {
    pub user: Dist,
    pub assistant: Dist,
    pub tool_call: Dist,
    pub tool_result: Dist,
    pub other: Dist,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edits {
    /// Text edits each edited file took.
    pub per_file: Dist,
    pub inserted_per_file: Dist,
    pub inserted_per_edit: Dist,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Projects {
    pub threads: Dist,
    pub checkouts: Dist,
    /// Files in each project's clone, as its checkouts or its folder index
    /// recorded them; projects with neither aren't counted.
    pub files: Dist,
    pub file_bytes: Dist,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Heaviest {
    pub by_deltas: Vec<FamilyShape>,
    pub by_stored_bytes: Vec<FamilyShape>,
    pub by_snapshot: Vec<FamilyShape>,
}

impl Heaviest {
    /// Each heaviest family once, the heaviest by deltas first.
    pub fn distinct(&self) -> Vec<&FamilyShape> {
        let mut seen: Vec<&FamilyShape> = Vec::new();
        for shape in self.by_deltas.iter().chain(&self.by_stored_bytes).chain(&self.by_snapshot) {
            if !seen.contains(&shape) {
                seen.push(shape);
            }
        }
        seen
    }
}

/// One family exactly: the worst cases are decided by these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FamilyShape {
    pub deltas: u64,
    pub stored_bytes: u64,
    pub snapshot_bytes: u64,
    pub snapshot_covers: u64,
    pub threads: u64,
    pub files_edited: u64,
    pub ops: Ops,
    pub line_bytes: LineBytes,
}

/// A distribution: its quantiles, and a histogram in powers of two.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dist {
    pub count: u64,
    pub sum: u64,
    pub min: u64,
    pub p50: u64,
    pub p90: u64,
    pub p99: u64,
    pub max: u64,
    pub histogram: Vec<Bucket>,
}

/// How many values were over the bucket before's `upto` and at most this.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bucket {
    pub upto: u64,
    pub count: u64,
}

impl Dist {
    pub fn of(mut values: Vec<u64>) -> Self {
        if values.is_empty() {
            return Self::default();
        }
        values.sort_unstable();
        let rank = |quantile: f64| {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss,
                reason = "an index into the values"
            )]
            let index = ((values.len() - 1) as f64 * quantile).round() as usize;
            values[index]
        };
        let mut histogram: Vec<Bucket> = Vec::new();
        for value in &values {
            let upto = value.max(&1).next_power_of_two();
            match histogram.last_mut() {
                Some(bucket) if bucket.upto == upto => bucket.count += 1,
                _ => histogram.push(Bucket { upto, count: 1 }),
            }
        }
        Self {
            count: values.len() as u64,
            sum: values.iter().sum(),
            min: values[0],
            p50: rank(0.5),
            p90: rank(0.9),
            p99: rank(0.99),
            max: values[values.len() - 1],
            histogram,
        }
    }

    /// The value at `quantile` (0 to 1): from the histogram, within the
    /// band of its quantiles that holds it, so a value drawn this way for
    /// each of `count` evenly spread quantiles gives back about this
    /// distribution.
    pub fn at(&self, quantile: f64) -> u64 {
        if self.count == 0 {
            return 0;
        }
        let quantile = quantile.clamp(0.0, 1.0);
        let (low, high) = match quantile {
            q if q <= 0.5 => (self.min, self.p50),
            q if q <= 0.9 => (self.p50, self.p90),
            q if q <= 0.99 => (self.p90, self.p99),
            _ => (self.p99, self.max),
        };
        #[expect(clippy::cast_precision_loss, reason = "counts of values")]
        let wanted = quantile * self.count as f64;
        let mut below = 0.0;
        let mut floor = 0;
        for bucket in &self.histogram {
            #[expect(clippy::cast_precision_loss, reason = "counts of values")]
            let count = bucket.count as f64;
            if below + count >= wanted {
                let within = if count > 0.0 { (wanted - below) / count } else { 0.0 };
                #[expect(clippy::cast_precision_loss, reason = "a value between two bounds")]
                let value = floor as f64 + (bucket.upto - floor) as f64 * within;
                #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a value between two bounds")]
                return (value.round() as u64).clamp(low, high);
            }
            below += count;
            floor = bucket.upto;
        }
        self.max
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_distribution_keeps_its_quantiles_and_a_histogram_in_powers_of_two() {
        let dist = Dist::of((1..=100).collect());
        assert_eq!((dist.count, dist.sum, dist.min, dist.p50, dist.p90, dist.p99, dist.max), (100, 5050, 1, 51, 90, 99, 100));
        let uptos: Vec<u64> = dist.histogram.iter().map(|bucket| bucket.upto).collect();
        assert_eq!(uptos, [1, 2, 4, 8, 16, 32, 64, 128]);
        assert_eq!(dist.histogram.iter().map(|bucket| bucket.count).sum::<u64>(), 100);
    }

    #[test]
    fn values_drawn_along_a_distribution_give_it_back() {
        let values: Vec<u64> = (0..1000u64).map(|index| if index < 900 { 100 + index % 50 } else { 10_000 + index }).collect();
        let dist = Dist::of(values);
        let drawn: Vec<u64> = (0..1000).map(|index| dist.at((f64::from(index) + 0.5) / 1000.0)).collect();
        let again = Dist::of(drawn);
        assert!(again.p50.abs_diff(dist.p50) <= 10, "{} against {}", again.p50, dist.p50);
        assert!(again.max <= dist.max && again.min >= dist.min);
        assert!(again.p99 >= dist.p90, "the tail stays heavy");
    }

    #[test]
    fn an_empty_distribution_draws_nothing() {
        assert_eq!(Dist::of(Vec::new()).at(0.5), 0);
    }
}

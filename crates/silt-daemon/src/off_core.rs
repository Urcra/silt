//! Work too long for the core's turn, such as copying a large file, handed
//! to a blocking thread. Its result comes back to the core as an event, so
//! the core answers everything else meanwhile, and applies the result in a
//! turn of its own.

use crate::core::{Core, Event};

/// A finished job's result, for the core to apply.
pub(crate) enum Done {
    /// A large file was written into a checkout, or left alone.
    Written(crate::large_writes::Written),
    /// A file over the record limit was read to record it.
    Recorded(Box<crate::record::Read>),
    /// A session was imported into a family of its own, and stored.
    Imported(Box<crate::import::Imported>),
    /// A diff's files were counted for its stats, or couldn't be.
    Counted(Box<(crate::diff_kept::Counting, Option<crate::diff_kept::Counted>)>),
    /// The marks of the deltas a family's snapshot covers were found.
    Marked { family: silt_types::FamilyId, covered: usize, marks: Option<Box<silt_log::Marks>> },
    /// A diff's stats were read from disk, or weren't there.
    KeptRead(Box<(crate::diff_kept::ReadKept, Option<(crate::diff_kept::OnDisk, std::time::Duration)>)>),
    /// A turn's files were compared, or couldn't be.
    TurnCompared { key: Box<crate::turn_compared::Key>, apart: Option<Box<crate::turn_compared::Apart>> },
}

impl Core {
    /// Runs `job` on a blocking thread, and gives its result, made into a
    /// [`Done`] by `done`, back to the core as [`Event::Done`]. A job that
    /// panicked gives `None`.
    pub(crate) fn off_core<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(Option<T>) -> Done + Send + 'static,
    ) {
        let events = self.events.clone();
        tokio::spawn(async move {
            let result = tokio::task::spawn_blocking(job).await.ok();
            let _ = events.send(Event::Done(Box::new(done(result))));
        });
    }

    /// Finds the marks of the deltas `family`'s snapshot covers on a
    /// blocking thread, once at a time, for a snapshot taken before marks
    /// were kept: its next tick takes it again with them.
    pub(crate) fn find_marks(&mut self, family: silt_types::FamilyId, covered: usize, read: silt_log::ReadMarks) {
        if !self.marking.insert(family) {
            return;
        }
        self.off_core(move || read(), move |marks| Done::Marked { family, covered, marks: marks.map(Box::new) });
    }

    /// Applies a job's result.
    pub(crate) async fn done(&mut self, done: Done) {
        match done {
            Done::Written(written) => self.written(written).await,
            Done::Recorded(read) => self.recorded(*read).await,
            Done::Imported(imported) => self.imported(*imported).await,
            Done::Counted(counted) => {
                let (counting, stats) = *counted;
                self.counted(counting, stats);
            }
            Done::KeptRead(read) => {
                let (read, found) = *read;
                self.kept_read(read, found);
            }
            Done::TurnCompared { key, apart } => self.turn_compared(*key, apart.map(|apart| *apart)).await,
            Done::Marked { family, covered, marks } => {
                self.marking.remove(&family);
                if let (Some(marks), Some(held)) = (marks, self.families.loaded_mut(&family)) {
                    held.give_marks(covered, *marks);
                }
            }
        }
    }
}

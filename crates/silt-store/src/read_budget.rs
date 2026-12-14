//! A budget of bytes for reads of families' stored deltas made at once, as
//! a search reads the families its hits are in (#676): each read reserves
//! about what the family stores, and one larger than the whole budget reads
//! alone. A count of families at once let two of the largest be read
//! together, 8.9 GiB.

use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Bytes are reserved in units of this many, as a semaphore counts in `u32`.
const UNIT: u64 = 1 << 10;

#[derive(Debug, Clone)]
pub struct ReadBudget {
    units: u32,
    semaphore: Arc<Semaphore>,
}

impl ReadBudget {
    pub fn new(bytes: u64) -> Self {
        let units = u32::try_from(bytes.div_ceil(UNIT)).unwrap_or(u32::MAX).clamp(1, Semaphore::MAX_PERMITS as u32);
        Self { units, semaphore: Arc::new(Semaphore::new(units as usize)) }
    }

    /// Waits until `bytes` fit beside the reads under way, or none is when
    /// they're more than the whole budget, and holds them until dropped.
    pub async fn reserve(&self, bytes: u64) -> OwnedSemaphorePermit {
        let units = u32::try_from(bytes.div_ceil(UNIT)).unwrap_or(u32::MAX).clamp(1, self.units);
        Arc::clone(&self.semaphore).acquire_many_owned(units).await.expect("the budget's semaphore is never closed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_wait_for_room_and_one_larger_than_the_budget_reads_alone() {
        let budget = ReadBudget::new(10 * UNIT);
        let small = budget.reserve(4 * UNIT).await;
        let another = budget.reserve(4 * UNIT).await;
        assert!(tokio::time::timeout(std::time::Duration::from_millis(20), budget.reserve(4 * UNIT)).await.is_err());
        drop(another);
        let third = budget.reserve(4 * UNIT).await;
        drop((small, third));
        let huge = budget.reserve(1 << 40).await;
        assert!(tokio::time::timeout(std::time::Duration::from_millis(20), budget.reserve(1)).await.is_err(), "it reads alone");
        drop(huge);
        drop(budget.reserve(1).await);
    }
}

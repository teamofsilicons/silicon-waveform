//! How much recorded audio one copy of Waveform keeps in memory at the same time.
//!
//! A transcription holds its whole recording until a provider has answered. Without a limit a few
//! dozen large ones at once would end the process, and every other request with it. One account
//! gets at most half of the memory, so that nobody can block transcription for everybody else.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError, Weak},
    time::Duration,
};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

const MEBIBYTE: usize = 1024 * 1024;

/// The memory for recordings, counted in mebibytes.
#[derive(Clone, Debug)]
pub struct MediaMemory {
    free: Arc<Semaphore>,
    total: u32,
    /// The shares of the accounts that use or wait for memory now.
    accounts: Arc<Mutex<HashMap<Uuid, Weak<Semaphore>>>>,
}

/// Memory taken for one recording, given back when dropped.
#[derive(Debug)]
pub struct Reserved {
    common: OwnedSemaphorePermit,
    own: OwnedSemaphorePermit,
}

impl MediaMemory {
    /// Memory for recordings of `bytes` together (at least one mebibyte).
    #[must_use]
    pub fn new(bytes: usize) -> Self {
        let total = mebibytes(bytes);
        Self {
            free: Arc::new(Semaphore::new(total as usize)),
            total,
            accounts: Arc::default(),
        }
    }

    /// Waits up to `patience` until a recording of up to `most` bytes fits, in the order of
    /// asking. An account that uses its half already waits for its own recordings first, outside
    /// the common line. A recording larger than all the memory waits until it is alone.
    pub async fn reserve(&self, account: Uuid, most: u64, patience: Duration) -> Option<Reserved> {
        let most = mebibytes(usize::try_from(most).unwrap_or(usize::MAX));
        let share = self.share(account);
        tokio::time::timeout(patience, async {
            let own = share.acquire_many_owned(most.min(self.half())).await.ok()?;
            let common = self.free.clone();
            let common = common.acquire_many_owned(most.min(self.total)).await.ok()?;
            Some(Reserved { common, own })
        })
        .await
        .ok()
        .flatten()
    }

    fn half(&self) -> u32 {
        (self.total / 2).max(1)
    }

    fn share(&self, account: Uuid) -> Arc<Semaphore> {
        let mut accounts = self.accounts.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(share) = accounts.get(&account).and_then(Weak::upgrade) {
            return share;
        }
        // Accounts without a request now are forgotten, so this never grows beyond the running ones.
        accounts.retain(|_, share| share.strong_count() > 0);
        let share = Arc::new(Semaphore::new(self.half() as usize));
        accounts.insert(account, Arc::downgrade(&share));
        share
    }
}

impl Reserved {
    /// Gives back what the recording does not need, once its size is known.
    pub fn shrink_to(&mut self, bytes: usize) {
        let needed = mebibytes(bytes) as usize;
        for permit in [&mut self.common, &mut self.own] {
            drop(permit.split(permit.num_permits().saturating_sub(needed)));
        }
    }
}

fn mebibytes(bytes: usize) -> u32 {
    u32::try_from(bytes.div_ceil(MEBIBYTE).max(1)).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LARGEST: u64 = 25 * 1024 * 1024;
    const ADA: Uuid = Uuid::from_u128(1);
    const BOB: Uuid = Uuid::from_u128(2);
    const CAT: Uuid = Uuid::from_u128(3);

    async fn fits(memory: &MediaMemory, account: Uuid) -> Option<Reserved> {
        let patience = Duration::from_millis(20);
        memory.reserve(account, LARGEST, patience).await
    }

    #[tokio::test]
    async fn recordings_wait_until_they_fit_and_small_ones_make_room() {
        let memory = MediaMemory::new(50 * MEBIBYTE);
        let mut first = fits(&memory, ADA).await.unwrap_or_else(|| panic!("fits"));
        let second = fits(&memory, BOB).await;
        assert!(second.is_some());
        assert!(fits(&memory, CAT).await.is_none(), "the memory is full");
        // The first turns out to be small, and the second ends.
        first.shrink_to(10);
        assert!(fits(&memory, CAT).await.is_none(), "1 MB is missing");
        drop(second);
        assert!(fits(&memory, CAT).await.is_some());
        drop(first);
    }

    #[tokio::test]
    async fn one_account_gets_half_and_does_not_stand_in_the_way() {
        let memory = MediaMemory::new(200 * MEBIBYTE);
        let mut held = Vec::new();
        for _ in 0..4 {
            held.push(fits(&memory, ADA).await.unwrap_or_else(|| panic!("fits")));
        }
        let more = tokio::spawn({
            let memory = memory.clone();
            async move { memory.reserve(ADA, LARGEST, Duration::from_secs(60)).await }
        });
        assert!(fits(&memory, ADA).await.is_none(), "half is taken");
        for _ in 0..4 {
            held.push(fits(&memory, BOB).await.unwrap_or_else(|| panic!("fits")));
        }
        assert!(!more.is_finished(), "still waits for its own recordings");
        drop(held.swap_remove(0));
        assert!(more.await.is_ok_and(|reserved| reserved.is_some()));
        drop(held);
        // Nobody holds anything now, and the next request clears the list.
        assert!(fits(&memory, CAT).await.is_some());
        let accounts = memory.accounts.lock().map(|accounts| accounts.len());
        assert!(accounts.is_ok_and(|known| known == 1));
    }

    #[tokio::test]
    async fn a_recording_larger_than_the_whole_memory_still_gets_its_turn() {
        let memory = MediaMemory::new(MEBIBYTE);
        let alone = fits(&memory, ADA).await;
        assert!(alone.is_some());
        assert!(fits(&memory, BOB).await.is_none());
        drop(alone);
        assert!(fits(&memory, BOB).await.is_some());
    }
}

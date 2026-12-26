//! How much recorded audio one copy of Waveform keeps in memory at the same time.
//!
//! A transcription holds its whole recording until a provider has answered. Without a limit a few
//! dozen large ones at once would end the process, and every other request with it.

use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

const MEBIBYTE: usize = 1024 * 1024;

/// The memory for recordings, counted in mebibytes.
#[derive(Clone, Debug)]
pub struct MediaMemory {
    free: Arc<Semaphore>,
    total: u32,
}

/// Memory taken for one recording, given back when dropped.
#[derive(Debug)]
pub struct Reserved(OwnedSemaphorePermit);

impl MediaMemory {
    /// Memory for recordings of `bytes` together (at least one mebibyte).
    #[must_use]
    pub fn new(bytes: usize) -> Self {
        let total = mebibytes(bytes);
        Self {
            free: Arc::new(Semaphore::new(total as usize)),
            total,
        }
    }

    /// Waits until a recording of up to `most` bytes fits, in the order of asking. A recording
    /// larger than the whole memory waits until it is alone.
    pub async fn reserve(&self, most: u64) -> Option<Reserved> {
        let most = mebibytes(usize::try_from(most).unwrap_or(usize::MAX)).min(self.total);
        let permit = self.free.clone().acquire_many_owned(most).await.ok()?;
        Some(Reserved(permit))
    }
}

impl Reserved {
    /// Gives back what the recording does not need, once its size is known.
    pub fn shrink_to(&mut self, bytes: usize) {
        let spare = self
            .0
            .num_permits()
            .saturating_sub(mebibytes(bytes) as usize);
        drop(self.0.split(spare));
    }
}

fn mebibytes(bytes: usize) -> u32 {
    u32::try_from(bytes.div_ceil(MEBIBYTE).max(1)).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const LARGEST: u64 = 25 * 1024 * 1024;

    async fn fits(memory: &MediaMemory) -> Option<Reserved> {
        tokio::time::timeout(Duration::from_millis(20), memory.reserve(LARGEST))
            .await
            .ok()
            .flatten()
    }

    #[tokio::test]
    async fn recordings_wait_until_they_fit_and_small_ones_make_room() {
        let memory = MediaMemory::new(50 * MEBIBYTE);
        let mut first = fits(&memory).await.unwrap_or_else(|| panic!("fits"));
        let second = fits(&memory).await;
        assert!(second.is_some());
        assert!(fits(&memory).await.is_none(), "the memory is full");
        // The first turns out to be small, and the second ends.
        first.shrink_to(10);
        assert!(
            fits(&memory).await.is_none(),
            "still one mebibyte too little"
        );
        drop(second);
        assert!(fits(&memory).await.is_some());
        drop(first);
    }

    #[tokio::test]
    async fn a_recording_larger_than_the_whole_memory_still_gets_its_turn() {
        let memory = MediaMemory::new(MEBIBYTE);
        let alone = fits(&memory).await;
        assert!(alone.is_some());
        assert!(fits(&memory).await.is_none());
        drop(alone);
        assert!(fits(&memory).await.is_some());
    }
}

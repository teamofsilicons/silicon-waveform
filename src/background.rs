//! Work that goes on after its request has ended: releasing the lease of an interrupted
//! operation, deleting an uploaded file at a speech provider, refreshing a cached account.
//!
//! Every such task starts here, so that a copy that stops can wait for all of them.

use std::{future::Future, sync::LazyLock, time::Duration};

use tokio::runtime::Handle;
use tokio_util::task::TaskTracker;

static TASKS: LazyLock<TaskTracker> = LazyLock::new(TaskTracker::new);

/// Starts a task the process waits for before it exits. False when no runtime is running
/// (the task is then dropped).
pub fn spawn(task: impl Future<Output = ()> + Send + 'static) -> bool {
    let Ok(runtime) = Handle::try_current() else {
        return false;
    };
    TASKS.spawn_on(task, &runtime);
    true
}

/// Waits until every task has ended, also those started while waiting. False when `limit` passed
/// first.
pub async fn finish(limit: Duration) -> bool {
    TASKS.close();
    tokio::time::timeout(limit, TASKS.wait()).await.is_ok()
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    };

    #[tokio::test]
    async fn finishing_waits_for_running_tasks_and_for_the_ones_they_start() {
        let done = Arc::new(AtomicBool::new(false));
        let inner = done.clone();
        assert!(super::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            super::spawn(async move {
                tokio::time::sleep(Duration::from_millis(30)).await;
                inner.store(true, Ordering::SeqCst);
            });
        }));
        assert!(super::finish(Duration::from_secs(5)).await);
        assert!(done.load(Ordering::SeqCst));
    }
}

use std::sync::{Arc, RwLock, Weak};

use ferrum_kernel::GenerationId;
use tokio::sync::watch;
use tokio::time::{Instant, timeout_at};

use crate::{Phase, Plan, RuntimeError};

pub(crate) struct Snapshot<T> {
    pub(crate) id: GenerationId,
    pub(crate) published_at: Instant,
    pub(crate) data: T,
    pub(crate) plan: Plan,
    pub(crate) cancellation: watch::Sender<bool>,
}

type Slot<T> = RwLock<Option<Arc<Snapshot<T>>>>;

/// 請求入口持有的唯讀端。協調者消失或關閉後無法再取得新工作。
pub struct Reader<T>(Weak<Slot<T>>);

impl<T> Clone for Reader<T> {
    fn clone(&self) -> Self {
        Self(Weak::clone(&self.0))
    }
}

impl<T> Reader<T> {
    /// 在同一臨界區選定世代並登記進行中的工作，未就緒或已關閉時拒絕。
    ///
    /// ```
    /// use ferrum_runtime::Reader;
    /// fn ready(reader: &Reader<()>) -> bool { reader.acquire().is_ok() }
    /// ```
    pub fn acquire(&self) -> Result<Lease<T>, RuntimeError> {
        let slot = self.0.upgrade().ok_or(RuntimeError::Closed)?;
        let guard = slot.read().map_err(|_| RuntimeError::InvalidState)?;
        let snapshot = guard.as_ref().ok_or(RuntimeError::Closed)?;
        Ok(Lease {
            snapshot: Arc::clone(snapshot),
            cancellation: snapshot.cancellation.subscribe(),
        })
    }
}

/// 一次工作的不可變快照。工作完成時釋放，讓協調者安全回收舊實例。
pub struct Lease<T> {
    snapshot: Arc<Snapshot<T>>,
    cancellation: watch::Receiver<bool>,
}

impl<T> Lease<T> {
    /// 快照在發布鎖內切換的單調時間，供跨世代的額度結算使用。
    ///
    /// ```
    /// fn check(lease: &ferrum_runtime::Lease<()>) {
    ///     assert!(lease.published_at() <= tokio::time::Instant::now());
    /// }
    /// ```
    pub fn published_at(&self) -> Instant {
        self.snapshot.published_at
    }

    /// 本次工作使用的世代。
    pub fn generation(&self) -> GenerationId {
        self.snapshot.id
    }

    /// 僅借用取得工作當下的應用資料。
    pub fn data(&self) -> &T {
        &self.snapshot.data
    }

    /// 取得與應用資料同一次發布的計畫。
    pub fn plan(&self) -> &Plan {
        &self.snapshot.plan
    }

    /// 等待該世代的協作取消通知。收到後仍須完成安全清理及交接。
    ///
    /// ```
    /// async fn finish(mut lease: ferrum_runtime::Lease<()>) {
    ///     lease.cancelled().await;
    /// }
    /// ```
    pub async fn cancelled(&mut self) {
        let _ = self.cancellation.wait_for(|cancelled| *cancelled).await;
    }
}

pub(crate) struct Publisher<T>(Arc<Slot<T>>);

impl<T> Publisher<T> {
    pub(crate) fn new() -> Self {
        Self(Arc::new(RwLock::new(None)))
    }

    pub(crate) fn reader(&self) -> Reader<T> {
        Reader(Arc::downgrade(&self.0))
    }

    pub(crate) fn current(&self) -> Result<Option<Arc<Snapshot<T>>>, RuntimeError> {
        self.0
            .read()
            .map(|value| value.clone())
            .map_err(|_| RuntimeError::InvalidState)
    }

    pub(crate) fn swap(
        &self,
        next: Option<(Snapshot<T>, Instant)>,
    ) -> Result<Option<Arc<Snapshot<T>>>, RuntimeError> {
        let mut guard = self.0.write().map_err(|_| RuntimeError::InvalidState)?;
        let now = Instant::now();
        if next.as_ref().is_some_and(|(_, end)| now >= *end) {
            return Err(RuntimeError::Timeout(Phase::Prepare, None));
        }
        let next = next.map(|(mut snapshot, _)| {
            snapshot.published_at = now;
            Arc::new(snapshot)
        });
        Ok(std::mem::replace(&mut *guard, next))
    }
}

impl<T> Drop for Publisher<T> {
    fn drop(&mut self) {
        if let Ok(Some(snapshot)) = self.swap(None) {
            snapshot.cancellation.send_replace(true);
        }
    }
}

pub(crate) async fn drain_all(
    cancellations: &[watch::Sender<bool>],
    deadline: Instant,
) -> Result<(), RuntimeError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let signal = deadline - remaining / 2;
    let wait_all = async {
        for cancellation in cancellations {
            cancellation.closed().await;
        }
    };
    if timeout_at(signal, wait_all).await.is_ok() && Instant::now() < deadline {
        return Ok(());
    }
    for cancellation in cancellations {
        cancellation.send_replace(true);
    }
    let wait_rest = async {
        for cancellation in cancellations {
            cancellation.closed().await;
        }
    };
    if timeout_at(deadline, wait_rest).await.is_ok() && Instant::now() < deadline {
        Ok(())
    } else {
        Err(RuntimeError::Timeout(Phase::Drain, None))
    }
}

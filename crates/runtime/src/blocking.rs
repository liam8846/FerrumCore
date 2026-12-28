use crate::RuntimeError;
use std::sync::Mutex;
use std::time::Instant;
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio::time::{Instant as Clock, timeout_at};

#[cfg(test)]
mod tests;

/// 管理一組有界阻塞工作。即使等待者取消，工作仍由原擁有者追蹤到實際退出。
/// 關閉前應停止所有新工作，再呼叫 [Self::drain]。
pub struct Blocking {
    capacity: usize,
    tasks: Mutex<Option<JoinSet<()>>>,
}

impl Blocking {
    /// 建立最多 32 件、無額外排隊的工作集合。容量不在 1 至 32 時拒絕。
    ///
    /// ```
    /// assert!(ferrum_runtime::Blocking::new(0).is_err());
    /// assert!(ferrum_runtime::Blocking::new(16).is_ok());
    /// ```
    pub fn new(capacity: usize) -> Result<Self, RuntimeError> {
        if !(1..=32).contains(&capacity) {
            return Err(RuntimeError::Capacity);
        }
        Ok(Self {
            capacity,
            tasks: Mutex::new(Some(JoinSet::new())),
        })
    }

    /// 在 Tokio 阻塞池執行操作。額滿立即拒絕，截止後不接收結果。已進入系統呼叫的工作無法強制取消，
    /// 可能有副作用，回傳 [RuntimeError::ResultUnknown] 時必須先查證，禁止直接重播。
    ///
    /// ```
    /// # #[tokio::main(flavor="current_thread")]
    /// # async fn main() -> Result<(), ferrum_runtime::RuntimeError> {
    /// let jobs = ferrum_runtime::Blocking::new(1)?;
    /// let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
    /// assert_eq!(jobs.run(end, || 42).await?, 42);
    /// jobs.drain(end).await?;
    /// # Ok(()) }
    /// ```
    pub async fn run<T: Send + 'static>(
        &self,
        end: Instant,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, RuntimeError> {
        let deadline = Clock::from_std(end);
        let (send, receive) = oneshot::channel();
        {
            let mut guard = self.tasks.lock().map_err(|_| RuntimeError::InvalidState)?;
            let set = guard.as_mut().ok_or(RuntimeError::Closed)?;
            while let Some(result) = set.try_join_next() {
                result.map_err(|_| RuntimeError::ResultUnknown)?;
            }
            if set.len() >= self.capacity {
                return Err(RuntimeError::Capacity);
            }
            if Clock::now() >= deadline {
                return Err(RuntimeError::Timeout(crate::Phase::Prepare, None));
            }
            set.spawn_blocking(move || {
                if !send.is_closed() && Instant::now() < end {
                    let _ = send.send(work());
                }
            });
        }
        match timeout_at(deadline, receive).await {
            Ok(Ok(value)) if Clock::now() < deadline => Ok(value),
            _ => Err(RuntimeError::ResultUnknown),
        }
    }

    /// 關閉准入並限時回收所有工作。重複關閉回報已關閉，逾時或工作異常一律回報結果未明。
    ///
    /// ```
    /// # #[tokio::main(flavor="current_thread")]
    /// # async fn main() -> Result<(), ferrum_runtime::RuntimeError> {
    /// let jobs = ferrum_runtime::Blocking::new(2)?;
    /// let end = std::time::Instant::now() + std::time::Duration::from_secs(1);
    /// jobs.drain(end).await?;
    /// assert!(jobs.run(end, || ()).await.is_err());
    /// # Ok(()) }
    /// ```
    pub async fn drain(&self, end: Instant) -> Result<(), RuntimeError> {
        let deadline = Clock::from_std(end);
        let mut tasks = self
            .tasks
            .lock()
            .map_err(|_| RuntimeError::InvalidState)?
            .take()
            .ok_or(RuntimeError::Closed)?;
        let mut failed = false;
        while !tasks.is_empty() {
            if Clock::now() >= deadline {
                return Err(RuntimeError::ResultUnknown);
            }
            let done = timeout_at(deadline, tasks.join_next())
                .await
                .map_err(|_| RuntimeError::ResultUnknown)?;
            failed |= !matches!(done, Some(Ok(())));
        }
        if failed || Clock::now() >= deadline {
            Err(RuntimeError::ResultUnknown)
        } else {
            Ok(())
        }
    }
}

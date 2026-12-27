use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::Duration;

use ferrum_kernel::{CapabilityId, GenerationId, ModuleId};
use tokio::sync::watch;
use tokio::time::{Instant, timeout_at};

use crate::publication::{Publisher, Snapshot, drain_all};
use crate::{Bindings, Phase, Plan, Reader, Registry, RuntimeError, Selection};

#[cfg(test)]
mod tests;

/// 整批作業的準備、清理期限和新舊共存實例數上限。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Budget {
    prepare: Duration,
    prepare_end: Option<Instant>,
    drain: Duration,
    instances: usize,
}

impl Budget {
    /// 期限須為 1 毫秒至 5 分鐘，實例數限 1 至 256。
    ///
    /// ```
    /// use ferrum_runtime::Budget;
    /// use std::time::Duration;
    /// assert!(Budget::new(Duration::from_secs(5), Duration::from_secs(10), 128).is_ok());
    /// ```
    pub fn new(prepare: Duration, drain: Duration, instances: usize) -> Result<Self, RuntimeError> {
        let limits = Duration::from_millis(1)..=Duration::from_secs(300);
        if !limits.contains(&prepare) || !limits.contains(&drain) || !(1..=256).contains(&instances)
        {
            return Err(RuntimeError::Capacity);
        }
        Ok(Self {
            prepare,
            prepare_end: None,
            drain,
            instances,
        })
    }

    /// 為本次切換指定更早的準備截止時間，不延長原預算，也不影響後續世代。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_runtime::RuntimeError> {
    /// use std::time::{Duration, Instant};
    /// let limit = Duration::from_secs(3);
    /// let budget = ferrum_runtime::Budget::new(limit, limit, 2)?;
    /// assert_ne!(budget, budget.prepare_before(Instant::now() + limit));
    /// # Ok(()) }
    /// ```
    pub fn prepare_before(mut self, end: std::time::Instant) -> Self {
        let end = Instant::from_std(end);
        self.prepare_end = Some(self.prepare_end.map_or(end, |prior| prior.min(end)));
        self
    }

    fn recurring(self) -> Self {
        Self {
            prepare_end: None,
            ..self
        }
    }

    fn deadline(self) -> Instant {
        let own = Instant::now() + self.prepare;
        self.prepare_end.map_or(own, |end| end.min(own))
    }
}

/// 單一模組在準備階段可取得的最小依賴集合。只在組裝時使用。
pub struct Preparation<'a, I> {
    generation: GenerationId,
    consumer: &'a ModuleId,
    bindings: &'a Bindings,
    reused: &'a BTreeMap<ModuleId, Arc<I>>,
    prepared: &'a [(ModuleId, Arc<I>)],
}

impl<I> Preparation<'_, I> {
    /// 正在準備的候選世代。
    pub fn generation(&self) -> GenerationId {
        self.generation
    }

    /// 按宣告的選擇順序取得提供者。未宣告的能力拒絕存取。
    ///
    /// ```
    /// use ferrum_runtime::Preparation;
    /// fn injected<T>(ctx: &Preparation<'_, T>, key: &ferrum_kernel::CapabilityId) -> bool {
    ///     ctx.providers(key).is_ok_and(|providers| !providers.is_empty())
    /// }
    /// ```
    pub fn providers(&self, capability: &CapabilityId) -> Result<Vec<&I>, RuntimeError> {
        let providers = self.bindings.get(capability).ok_or_else(|| {
            RuntimeError::InvalidBinding(self.consumer.clone(), capability.clone())
        })?;
        providers
            .iter()
            .map(|id| {
                self.prepared
                    .iter()
                    .find(|(name, _)| name == id)
                    .map(|(_, item)| item.as_ref())
                    .or_else(|| self.reused.get(id).map(Arc::as_ref))
                    .ok_or(RuntimeError::InvalidState)
            })
            .collect()
    }
}

/// 應用組裝器擁有具體資源。準備期間不得接單或觸發工作，發布才授予工作所有權。
///
/// 所有操作都須可安全取消。準備失敗或取消時釋放尚未回傳的資源。
/// 停止失敗後保留實例，實作須支援冪等重試。不可取消的工作需另行隔離。
pub trait Lifecycle: Send + Sync {
    /// 可由應用的列舉包裝各種具體模組資源。
    type Instance: Send + Sync;
    /// 保留應用的錯誤來源。
    type Error: Error + Send + Sync + 'static;

    /// 以已解析的依賴建立就緒但尚未啟用的實例。
    fn prepare(
        &self,
        id: &ModuleId,
        context: Preparation<'_, Self::Instance>,
    ) -> impl Future<Output = Result<Self::Instance, Self::Error>> + Send;

    /// 停止實例並釋放資源，成功後不再呼叫。
    fn stop(
        &self,
        id: &ModuleId,
        instance: &mut Self::Instance,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

/// 切換結果。發布後的清理問題獨立回報，呼叫端應告警並呼叫 [`Runtime::recover`]。
#[derive(Debug)]
#[must_use]
pub struct Outcome {
    /// 可供新工作使用的世代。
    pub generation: GenerationId,
    /// 是否實際發布新世代。
    pub published: bool,
    /// 因啟停、提供者或間接相依變更而異動的模組。
    pub affected: BTreeSet<ModuleId>,
    /// 成功切換後尚未完成的清理。
    pub cleanup_error: Option<RuntimeError>,
}

struct Cleanup<I> {
    cancellations: Vec<watch::Sender<bool>>,
    resources: Vec<(ModuleId, I)>,
}

impl<I> Cleanup<I> {
    fn pending(&self) -> bool {
        !self.cancellations.is_empty() || !self.resources.is_empty()
    }
}

/// 單一寫入者管理的模組協調者。每次操作只允許一個候選，最多隔離一個待回收世代。
/// 關閉前須完成 [`Self::shutdown`]。應用資料不得保留秘密或作為即時授權依據。
pub struct Runtime<D: Lifecycle, T> {
    registry: Registry,
    driver: D,
    published: Publisher<T>,
    active: BTreeMap<ModuleId, Arc<D::Instance>>,
    cleanup: Cleanup<Arc<D::Instance>>,
    revision: u64,
    closed: bool,
    budget: Budget,
}

impl<D: Lifecycle, T: PartialEq> Runtime<D, T> {
    /// 建立不接單的協調者。登錄表在建立後固定。
    ///
    /// ```
    /// use ferrum_runtime::{Budget, Lifecycle, Registry, Runtime};
    /// fn empty<D: Lifecycle>(driver: D, budget: Budget) -> Runtime<D, ()> {
    ///     Runtime::new(Registry::default(), driver, budget)
    /// }
    /// ```
    pub fn new(registry: Registry, driver: D, budget: Budget) -> Self {
        Self {
            registry,
            driver,
            budget,
            published: Publisher::new(),
            active: BTreeMap::new(),
            cleanup: Cleanup {
                cancellations: Vec::new(),
                resources: Vec::new(),
            },
            revision: 0,
            closed: false,
        }
    }

    /// 取得可分發給服務入口的讀取端。
    pub fn reader(&self) -> Reader<T> {
        self.published.reader()
    }

    /// 驗證並依序準備受影響模組，成功後一次切換，再排空舊世代。
    /// 版本須嚴格遞增。回傳錯誤時尚未發布，清理失敗會保留資源並阻擋重載。
    ///
    /// ```
    /// use ferrum_runtime::{Budget, Lifecycle, Runtime, Selection, Outcome, RuntimeError};
    /// async fn start<D: Lifecycle>(rt: &mut Runtime<D, ()>, budget: Budget)
    ///     -> Result<Outcome, RuntimeError> {
    ///     rt.apply(std::num::NonZeroU64::MIN, &Selection::default(), (), budget).await
    /// }
    /// ```
    pub async fn apply(
        &mut self,
        revision: NonZeroU64,
        selection: &Selection,
        data: T,
        budget: Budget,
    ) -> Result<Outcome, RuntimeError> {
        let empty = BTreeSet::new();
        self.apply_with(revision, selection, &empty, budget, |_, _| Ok(data))
            .await
    }

    /// 以有狀態模組實例建構新世代快照。當 `changed` 包含設定異動的模組時，將連帶重建下游消費者。
    pub async fn apply_with<F>(
        &mut self,
        revision: NonZeroU64,
        selection: &Selection,
        changed: &BTreeSet<ModuleId>,
        budget: Budget,
        build: F,
    ) -> Result<Outcome, RuntimeError>
    where
        F: FnOnce(&Plan, &BTreeMap<ModuleId, Arc<D::Instance>>) -> Result<T, RuntimeError>,
    {
        self.check_revision(revision)?;
        let budget = budget.prepare_before(budget.deadline().into_std());
        if Instant::now() >= budget.deadline() {
            return Err(RuntimeError::Timeout(Phase::Prepare, None));
        }
        let plan = self.registry.plan(selection)?;
        let current = self.published.current()?;
        let affected = current.as_deref().map_or_else(
            || plan.order().iter().cloned().collect(),
            |old| old.plan.affected_with(&plan, changed),
        );
        let generation = match current.as_deref() {
            Some(old) => old.id.next().ok_or(RuntimeError::Capacity)?,
            None => GenerationId::FIRST,
        };
        let work = plan
            .order()
            .iter()
            .filter(|id| affected.contains(*id))
            .count();
        if self.active.len() + work > budget.instances {
            return Err(RuntimeError::Capacity);
        }
        if affected.is_empty()
            && let Some(old) = current.as_deref()
        {
            let data = build(&plan, &self.active)?;
            if Instant::now() >= budget.deadline() {
                return Err(RuntimeError::Timeout(Phase::Prepare, None));
            }
            self.revision = revision.get();
            let unchanged = old.data == data && self.budget.recurring() == budget.recurring();
            if Instant::now() >= budget.deadline() {
                return Err(RuntimeError::Timeout(Phase::Prepare, None));
            }
            if unchanged {
                return Ok(Outcome {
                    generation: old.id,
                    published: false,
                    affected: BTreeSet::new(),
                    cleanup_error: None,
                });
            }
            drop(current);
            let next = Snapshot {
                id: generation,
                published_at: Instant::now(),
                data,
                plan,
                cancellation: watch::Sender::new(false),
            };
            return self.finish_publish(next, affected, budget).await;
        }
        drop(current);
        self.revision = revision.get();
        self.prepare_and_publish(plan, affected, generation, budget, build)
            .await
    }

    async fn prepare_and_publish<F>(
        &mut self,
        plan: Plan,
        affected: BTreeSet<ModuleId>,
        generation: GenerationId,
        budget: Budget,
        build: F,
    ) -> Result<Outcome, RuntimeError>
    where
        F: FnOnce(&Plan, &BTreeMap<ModuleId, Arc<D::Instance>>) -> Result<T, RuntimeError>,
    {
        let deadline = budget.deadline();
        if let Err(error) = self.prepare(&plan, &affected, generation, deadline).await {
            return Err(self.rollback(error, budget.drain).await);
        }
        let instances = self.candidate_instances(&plan);
        let data = match build(&plan, &instances) {
            Ok(data) => data,
            Err(error) => {
                drop(instances);
                return Err(self.rollback(error, budget.drain).await);
            }
        };
        drop(instances);
        let next = Snapshot {
            id: generation,
            published_at: Instant::now(),
            data,
            plan,
            cancellation: watch::Sender::new(false),
        };
        self.finish_publish(next, affected, budget).await
    }

    fn candidate_instances(&self, plan: &Plan) -> BTreeMap<ModuleId, Arc<D::Instance>> {
        let mut instances = BTreeMap::new();
        for id in plan.order() {
            if let Some(instance) = self
                .cleanup
                .resources
                .iter()
                .rev()
                .find(|(name, _)| name == id)
                .map(|(_, item)| item)
                .or_else(|| self.active.get(id))
            {
                instances.insert(id.clone(), Arc::clone(instance));
            }
        }
        instances
    }

    async fn finish_publish(
        &mut self,
        next: Snapshot<T>,
        affected: BTreeSet<ModuleId>,
        budget: Budget,
    ) -> Result<Outcome, RuntimeError> {
        let generation = next.id;
        let current = match self.published.swap(Some((next, budget.deadline()))) {
            Ok(previous) => previous,
            Err(error) => return Err(self.rollback(error, budget.drain).await),
        };
        self.commit(current, &affected);
        self.budget = budget.recurring();
        let cleanup_error = self.recover().await.err();
        Ok(Outcome {
            generation,
            published: true,
            affected,
            cleanup_error,
        })
    }

    fn check_revision(&self, revision: NonZeroU64) -> Result<(), RuntimeError> {
        if self.closed {
            return Err(RuntimeError::Closed);
        }
        if self.cleanup.pending() {
            return Err(RuntimeError::PendingCleanup);
        }
        if revision.get() <= self.revision {
            return Err(RuntimeError::Stale);
        }
        Ok(())
    }

    async fn prepare(
        &mut self,
        plan: &Plan,
        affected: &BTreeSet<ModuleId>,
        generation: GenerationId,
        deadline: Instant,
    ) -> Result<(), RuntimeError> {
        for id in plan.order().iter().filter(|id| affected.contains(*id)) {
            let context = Preparation {
                generation,
                consumer: id,
                bindings: plan.bindings(id).ok_or(RuntimeError::InvalidState)?,
                reused: &self.active,
                prepared: &self.cleanup.resources,
            };
            let expired = || RuntimeError::Timeout(Phase::Prepare, Some(id.clone()));
            if Instant::now() >= deadline {
                return Err(expired());
            }
            let instance = timeout_at(deadline, self.driver.prepare(id, context))
                .await
                .map_err(|_| expired())?
                .map_err(|e| RuntimeError::Operation(id.clone(), Phase::Prepare, Box::new(e)))?;
            self.cleanup
                .resources
                .push((id.clone(), Arc::new(instance)));
            if Instant::now() >= deadline {
                return Err(expired());
            }
        }
        Ok(())
    }

    fn commit(&mut self, current: Option<Arc<Snapshot<T>>>, affected: &BTreeSet<ModuleId>) {
        let prepared = std::mem::take(&mut self.cleanup.resources);
        if let Some(old) = current {
            self.retire(&old, |id| affected.contains(id));
        }
        self.active.extend(prepared);
    }

    fn retire(&mut self, snapshot: &Snapshot<T>, remove: impl Fn(&ModuleId) -> bool) {
        self.cleanup
            .cancellations
            .push(snapshot.cancellation.clone());
        for id in snapshot.plan.order().iter().filter(|id| remove(id)) {
            if let Some(instance) = self.active.remove(id) {
                self.cleanup.resources.push((id.clone(), instance));
            }
        }
    }

    async fn rollback(&mut self, error: RuntimeError, budget: Duration) -> RuntimeError {
        match self.cleanup_until(Instant::now() + budget).await {
            Ok(()) => error,
            Err(cleanup) => RuntimeError::Rollback(Box::new(error), Box::new(cleanup)),
        }
    }

    /// 嘗試一次限時回收。失敗時仍隔離未釋放的實例，不重複停止成功的實例。
    ///
    /// ```
    /// async fn retry<D: ferrum_runtime::Lifecycle>(rt: &mut ferrum_runtime::Runtime<D, ()>)
    ///     -> Result<(), ferrum_runtime::RuntimeError> { rt.recover().await }
    /// ```
    pub async fn recover(&mut self) -> Result<(), RuntimeError> {
        self.cleanup_until(Instant::now() + self.budget.drain).await
    }

    /// 在父期限與本代排空期限的較早者前回收退場資源，不關閉目前服務。
    /// 逾期或停止失敗會回報錯誤，尚未完成的實例仍由本執行環境隔離。
    ///
    /// ```
    /// # #[tokio::main(flavor="current_thread")]
    /// # async fn main() -> Result<(), ferrum_runtime::RuntimeError> {
    /// use ferrum_runtime::{Budget, Lifecycle, Preparation, Registry, Runtime};
    /// use ferrum_kernel::ModuleId;
    /// use std::time::{Duration, Instant};
    /// struct Local;
    /// impl Lifecycle for Local {
    ///     type Instance = ();
    ///     type Error = std::convert::Infallible;
    ///     async fn prepare(&self, _: &ModuleId, _: Preparation<'_, ()>) -> Result<(), Self::Error> { Ok(()) }
    ///     async fn stop(&self, _: &ModuleId, _: &mut ()) -> Result<(), Self::Error> { Ok(()) }
    /// }
    /// let limit = Duration::from_secs(1);
    /// let budget = Budget::new(limit, limit, 1)?;
    /// let mut runtime: Runtime<Local, ()> = Runtime::new(Registry::default(), Local, budget);
    /// runtime.recover_until(Instant::now() + limit).await?;
    /// assert!(runtime.recover_until(Instant::now()).await.is_err());
    /// # Ok(()) }
    /// ```
    pub async fn recover_until(&mut self, end: std::time::Instant) -> Result<(), RuntimeError> {
        let deadline = Instant::from_std(end).min(Instant::now() + self.budget.drain);
        self.cleanup_until(deadline).await
    }

    async fn cleanup_until(&mut self, deadline: Instant) -> Result<(), RuntimeError> {
        if !self.cleanup.cancellations.is_empty() {
            drain_all(&self.cleanup.cancellations, deadline).await?;
            self.cleanup.cancellations.clear();
        }
        while let Some((id, instance)) = self.cleanup.resources.last_mut() {
            let expired = || RuntimeError::Timeout(Phase::Stop, Some(id.clone()));
            if Instant::now() >= deadline {
                return Err(expired());
            }
            let inner = Arc::get_mut(instance).ok_or(RuntimeError::InvalidState)?;
            timeout_at(deadline, self.driver.stop(id, inner))
                .await
                .map_err(|_| expired())?
                .map_err(|e| RuntimeError::Operation(id.clone(), Phase::Stop, Box::new(e)))?;
            let stopped = self.cleanup.resources.pop();
            if Instant::now() >= deadline {
                return Err(RuntimeError::Timeout(
                    Phase::Stop,
                    stopped.map(|(id, _)| id),
                ));
            }
        }
        if Instant::now() >= deadline {
            return Err(RuntimeError::Timeout(Phase::Drain, None));
        }
        Ok(())
    }

    /// 立即停止接單，使用同一截止時間排空及反向回收。失敗可再次呼叫以續行清理。
    ///
    /// ```
    /// async fn finish<D: ferrum_runtime::Lifecycle>(rt: &mut ferrum_runtime::Runtime<D, ()>)
    ///     -> Result<(), ferrum_runtime::RuntimeError> { rt.shutdown().await }
    /// ```
    pub async fn shutdown(&mut self) -> Result<(), RuntimeError> {
        self.shutdown_until((Instant::now() + self.budget.drain).into_std())
            .await
    }

    /// 立即停止接單，使用父截止時間與本世代排空期限的較早者。
    /// 以剩餘時間的一半等待租約自然釋放，再通知取消。逾期回報 [RuntimeError::Timeout]，
    /// 保留尚未完成的清理工作，已停止的實例不會再停止一次。
    ///
    /// ```
    /// # #[tokio::main(flavor="current_thread")]
    /// # async fn main() -> Result<(), ferrum_runtime::RuntimeError> {
    /// use ferrum_runtime::{Budget, Lifecycle, Preparation, Registry, Runtime};
    /// use ferrum_kernel::ModuleId;
    /// use std::time::{Duration, Instant};
    /// struct Local;
    /// impl Lifecycle for Local {
    ///     type Instance = ();
    ///     type Error = std::convert::Infallible;
    ///     async fn prepare(&self, _: &ModuleId, _: Preparation<'_, ()>) -> Result<(), Self::Error> { Ok(()) }
    ///     async fn stop(&self, _: &ModuleId, _: &mut ()) -> Result<(), Self::Error> { Ok(()) }
    /// }
    /// let limit = Duration::from_secs(1);
    /// let budget = Budget::new(limit, limit, 1)?;
    /// let mut runtime: Runtime<Local, ()> = Runtime::new(Registry::default(), Local, budget);
    /// runtime.shutdown_until(Instant::now() + limit).await?;
    /// assert!(runtime.reader().acquire().is_err());
    /// # Ok(()) }
    /// ```
    pub async fn shutdown_until(&mut self, end: std::time::Instant) -> Result<(), RuntimeError> {
        let deadline = Instant::from_std(end).min(Instant::now() + self.budget.drain);
        if !self.closed {
            let current = self.published.swap(None)?;
            self.closed = true;
            if let Some(old) = current {
                self.retire(&old, |_| true);
            }
        }
        self.cleanup_until(deadline).await
    }
}

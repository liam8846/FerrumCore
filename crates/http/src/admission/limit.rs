use std::collections::{BTreeSet, HashMap};
use std::hash::{BuildHasher, RandomState};
use std::net::IpAddr;
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use ferrum_config::Settings;
use ferrum_kernel::GenerationId;
use tokio::time::Instant;

use crate::RateLimitStats;
use crate::policy::{source_group, source_identity};

mod creation;
mod login;
mod source;
#[cfg(test)]
mod tests;
use creation::{CreationBudget, CreationQuota};
pub use login::LoginLimit;
use source::SourceGroup;

const SOURCE_CREATION_BURST: u32 = 64;

#[derive(Clone, Copy)]
struct Quota {
    generation: GenerationId,
    rate: u32,
    burst: u32,
}

struct Bucket {
    credit: Duration,
    settled: Instant,
    last: Instant,
    reclaim_at: Instant,
    pending: u32,
}

impl Bucket {
    fn full(now: Instant, quota: Quota, idle: Duration) -> Self {
        let mut bucket = Self {
            credit: Duration::from_secs(quota.burst.into()),
            settled: now,
            last: now,
            reclaim_at: now + idle,
            pending: 0,
        };
        bucket.reclaim_at = bucket.compute_reclaim_at(quota, idle);
        bucket
    }

    fn balance(&self, now: Instant, quota: Quota) -> Duration {
        let earned = now
            .saturating_duration_since(self.settled)
            .saturating_mul(quota.rate);
        self.credit
            .saturating_add(earned)
            .min(Duration::from_secs(quota.burst.into()))
    }

    /// 同時滿足閒置期限和完整額度的最早時間。補充時間向上取整至奈秒。
    fn compute_reclaim_at(&self, quota: Quota, idle: Duration) -> Instant {
        let missing = Duration::from_secs(quota.burst.into()).saturating_sub(self.credit);
        if missing.is_zero() {
            return self.last + idle;
        }
        let missing_nanos = missing.as_nanos();
        let rate = u128::from(quota.rate);
        let nanos = if let Ok(m) = u64::try_from(missing_nanos) {
            m.div_ceil(u64::from(quota.rate))
        } else {
            u64::try_from(missing_nanos.div_ceil(rate)).unwrap_or(u64::MAX)
        };
        let refill = Duration::from_nanos(nanos);
        (self.last + idle).max(self.settled + refill)
    }

    #[cfg(test)]
    fn reclaim_at(&self, quota: Quota, idle: Duration) -> Instant {
        self.compute_reclaim_at(quota, idle)
    }

    fn switch(&mut self, now: Instant, previous: Quota, next: Quota, idle: Duration) {
        let now = now.max(self.settled);
        self.credit = self
            .balance(now, previous)
            .min(Duration::from_secs(next.burst.into()));
        self.settled = now;
        self.reclaim_at = self.compute_reclaim_at(next, idle);
    }

    fn take(&mut self, now: Instant, quota: Quota, idle: Duration) -> bool {
        self.credit = self.balance(now, quota);
        self.settled = now;
        self.last = now;
        let admitted = if let Some(rest) = self.credit.checked_sub(Duration::from_secs(1)) {
            self.credit = rest;
            true
        } else {
            false
        };
        self.reclaim_at = self.compute_reclaim_at(quota, idle);
        admitted
    }

    fn reserve(&mut self, now: Instant, quota: Quota) -> bool {
        let reserved = Duration::from_secs(self.pending.into());
        if self.balance(now, quota) < reserved.saturating_add(Duration::from_secs(1)) {
            return false;
        }
        let Some(pending) = self.pending.checked_add(1) else {
            return false;
        };
        self.pending = pending;
        true
    }

    fn commit(&mut self, now: Instant, quota: Quota, idle: Duration) -> bool {
        if self.pending == 0 {
            return false;
        }
        self.pending -= 1;
        self.credit = self
            .balance(now, quota)
            .saturating_sub(Duration::from_secs(1));
        self.settled = now;
        self.last = now;
        self.reclaim_at = self.compute_reclaim_at(quota, idle);
        true
    }

    fn cancel(&mut self) {
        self.pending = self.pending.saturating_sub(1);
    }
}

struct Shared {
    quota: Quota,
    bucket: Bucket,
}

impl Shared {
    fn new(quota: Quota) -> Mutex<Self> {
        Mutex::new(Self {
            quota,
            bucket: Bucket::full(Instant::now(), quota, Duration::ZERO),
        })
    }

    fn switch(&mut self, next: Quota, published: Instant) {
        if next.generation > self.quota.generation {
            self.bucket
                .switch(published, self.quota, next, Duration::ZERO);
            self.quota = next;
        }
    }

    fn take(&mut self, next: Quota, published: Instant) -> bool {
        self.switch(next, published);
        self.bucket.take(Instant::now(), self.quota, Duration::ZERO)
    }
}

struct Shard {
    capacity: usize,
    quota: Quota,
    idle: Duration,
    buckets: HashMap<IpAddr, Bucket>,
    staged: HashMap<IpAddr, Bucket>,
    groups: HashMap<IpAddr, SourceGroup>,
    reclaim: BTreeSet<(Instant, IpAddr)>,
}

impl Shard {
    /// 以快照發布時間結算舊速率，保留閒置索引的實際請求時間。
    fn switch(&mut self, now: Instant, next: Quota, idle: Duration) {
        if next.generation <= self.quota.generation {
            return;
        }
        let changed = self.quota.rate != next.rate || self.quota.burst != next.burst;
        if changed || idle != self.idle {
            self.reclaim = self
                .buckets
                .iter_mut()
                .map(|(&ip, bucket)| {
                    if changed {
                        bucket.switch(now, self.quota, next, idle);
                    } else {
                        bucket.reclaim_at = bucket.compute_reclaim_at(next, idle);
                    }
                    (bucket.reclaim_at, ip)
                })
                .collect();
            if changed {
                for bucket in self.staged.values_mut() {
                    bucket.switch(now, self.quota, next, idle);
                }
            }
        }
        self.quota = next;
        self.idle = idle;
    }

    fn take(&mut self, ip: IpAddr, now: Instant, stats: &RateLimitStats) -> Result<(), StatusCode> {
        use std::collections::hash_map::Entry;
        let quota = self.quota;
        let idle = self.idle;
        let full = self.buckets.len() >= self.capacity;
        let admitted = match self.buckets.entry(ip) {
            Entry::Occupied(mut entry) => {
                let bucket = entry.get_mut();
                let old_reclaim = bucket.reclaim_at;
                let admitted = bucket.take(now, quota, idle);
                if bucket.reclaim_at != old_reclaim {
                    self.reclaim.remove(&(old_reclaim, ip));
                    self.reclaim.insert((bucket.reclaim_at, ip));
                }
                admitted
            }
            Entry::Vacant(vacant) if !full => {
                let mut bucket = Bucket::full(now, quota, idle);
                let admitted = bucket.take(now, quota, idle);
                self.reclaim.insert((bucket.reclaim_at, ip));
                vacant.insert(bucket);
                stats.sources.fetch_add(1, Relaxed);
                admitted
            }
            Entry::Vacant(_) => {
                self.reap(now, stats);
                if self.buckets.len() >= self.capacity {
                    stats.capacity.fetch_add(1, Relaxed);
                    return Err(StatusCode::SERVICE_UNAVAILABLE);
                }
                let mut bucket = Bucket::full(now, quota, idle);
                let admitted = bucket.take(now, quota, idle);
                self.reclaim.insert((bucket.reclaim_at, ip));
                self.buckets.insert(ip, bucket);
                stats.sources.fetch_add(1, Relaxed);
                admitted
            }
        };
        if !admitted {
            stats.per_ip.fetch_add(1, Relaxed);
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        Ok(())
    }
}

pub(super) struct Limits {
    hash: RandomState,
    shards: Vec<Mutex<Shard>>,
    global: Mutex<Shared>,
    preflight: Mutex<Shared>,
    creation: Mutex<CreationBudget>,
    stats: Arc<RateLimitStats>,
    #[cfg(test)]
    reject_next_commit: AtomicBool,
}

pub(super) struct SourcePermit<'a> {
    limits: &'a Limits,
    index: usize,
    ip: IpAddr,
    active: bool,
}

impl SourcePermit<'_> {
    pub(super) fn commit(mut self) -> Result<(), StatusCode> {
        let result = self.limits.commit(self.index, self.ip);
        if result.is_ok() {
            self.active = false;
        }
        result
    }
}

impl Drop for SourcePermit<'_> {
    fn drop(&mut self) {
        if self.active {
            self.limits.cancel(self.index, self.ip);
        }
    }
}

fn source_quota(settings: &Settings, generation: GenerationId) -> Quota {
    Quota {
        generation,
        rate: settings.per_ip_rate_per_sec(),
        burst: settings.per_ip_burst(),
    }
}

fn shared_quota(settings: &Settings, generation: GenerationId, preflight: bool) -> Quota {
    if preflight {
        Quota {
            generation,
            rate: settings.preflight_rate_per_sec(),
            burst: settings.preflight_burst(),
        }
    } else {
        Quota {
            generation,
            rate: settings.rate_limit_per_sec(),
            burst: settings.rate_limit_burst(),
        }
    }
}

fn creation_quota(settings: &Settings, generation: GenerationId) -> CreationQuota {
    let capacity = u32::try_from(settings.per_ip_capacity()).unwrap_or(u32::MAX);
    CreationQuota {
        generation,
        capacity,
        idle: settings.per_ip_idle(),
        burst: capacity.min(SOURCE_CREATION_BURST),
    }
}

impl Limits {
    #[cfg(feature = "redis")]
    pub(super) fn distributed(&self) -> Option<&crate::redis_support::Distributed> {
        self.stats.redis.get()
    }

    pub(super) fn new(settings: &Settings, stats: Arc<RateLimitStats>) -> Self {
        let capacity = settings.per_ip_capacity();
        let count = (capacity / 64).clamp(1, 64).next_power_of_two().min(64);
        let shards = (0..count)
            .map(|i| {
                Mutex::new(Shard {
                    capacity: capacity / count + usize::from(i < capacity % count),
                    quota: source_quota(settings, GenerationId::FIRST),
                    idle: settings.per_ip_idle(),
                    buckets: HashMap::new(),
                    staged: HashMap::new(),
                    groups: HashMap::new(),
                    reclaim: BTreeSet::new(),
                })
            })
            .collect();
        let now = Instant::now();
        Self {
            hash: RandomState::new(),
            shards,
            stats,
            global: Shared::new(shared_quota(settings, GenerationId::FIRST, false)),
            preflight: Shared::new(shared_quota(settings, GenerationId::FIRST, true)),
            creation: Mutex::new(CreationBudget::new(
                creation_quota(settings, GenerationId::FIRST),
                now,
            )),
            #[cfg(test)]
            reject_next_commit: AtomicBool::new(false),
        }
    }

    pub(super) fn publish(
        &self,
        settings: &Settings,
        generation: GenerationId,
        published: Instant,
    ) {
        for (lock, preflight) in [(&self.global, false), (&self.preflight, true)] {
            if let Ok(mut shared) = lock.lock() {
                shared.switch(shared_quota(settings, generation, preflight), published);
            }
        }
        let next = source_quota(settings, generation);
        for lock in &self.shards {
            if let Ok(mut shard) = lock.lock() {
                shard.switch(published, next, settings.per_ip_idle());
            }
        }
    }

    pub(super) fn source(
        &self,
        ip: IpAddr,
        settings: &Settings,
        generation: GenerationId,
        published: Instant,
    ) -> Result<SourcePermit<'_>, StatusCode> {
        let ip = source_identity(ip);
        let index = (self.hash.hash_one(source_group(ip)) as usize) & (self.shards.len() - 1);
        let now = Instant::now();
        if let Some(result) = self.reserve(index, ip, settings, generation, published, now)? {
            result?;
            return Ok(self.permit(index, ip));
        }
        let mut creation = self
            .creation
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        let mut shard = self.lock_shard(index, settings, generation, published)?;
        if let Some(result) = shard.reserve(ip, now, &self.stats) {
            result?;
            return Ok(self.permit(index, ip));
        }
        if !creation.reserve(creation_quota(settings, generation), published, now) {
            self.stats.capacity.fetch_add(1, Relaxed);
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        if let Err(status) = shard.stage(ip, published, now, &self.stats) {
            creation.cancel();
            return Err(status);
        }
        Ok(self.permit(index, ip))
    }

    fn reserve(
        &self,
        index: usize,
        ip: IpAddr,
        settings: &Settings,
        generation: GenerationId,
        published: Instant,
        now: Instant,
    ) -> Result<Option<Result<(), StatusCode>>, StatusCode> {
        Ok(self
            .lock_shard(index, settings, generation, published)?
            .reserve(ip, now, &self.stats))
    }

    fn lock_shard(
        &self,
        index: usize,
        settings: &Settings,
        generation: GenerationId,
        published: Instant,
    ) -> Result<std::sync::MutexGuard<'_, Shard>, StatusCode> {
        let mut shard = self
            .shards
            .get(index)
            .ok_or(StatusCode::SERVICE_UNAVAILABLE)?
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        shard.switch(
            published,
            source_quota(settings, generation),
            settings.per_ip_idle(),
        );
        Ok(shard)
    }

    fn permit(&self, index: usize, ip: IpAddr) -> SourcePermit<'_> {
        SourcePermit {
            limits: self,
            index,
            ip,
            active: true,
        }
    }

    fn commit(&self, index: usize, ip: IpAddr) -> Result<(), StatusCode> {
        #[cfg(test)]
        if self.reject_next_commit.swap(false, Relaxed) {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        let lock = self
            .shards
            .get(index)
            .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
        if let Some(result) = lock
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
            .commit_active(ip, Instant::now())
        {
            return result;
        }
        let mut creation = self
            .creation
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        lock.lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
            .commit(ip, Instant::now(), &self.stats, &mut creation)
    }

    #[cfg(test)]
    pub(super) fn reject_next_source_commit(&self) {
        self.reject_next_commit.store(true, Relaxed);
    }

    fn cancel(&self, index: usize, ip: IpAddr) {
        let Some(lock) = self.shards.get(index) else {
            return;
        };
        if lock.lock().is_ok_and(|mut shard| shard.cancel_active(ip)) {
            return;
        }
        if let Ok(mut creation) = self.creation.lock()
            && let Ok(mut shard) = lock.lock()
            && shard.cancel(ip)
        {
            creation.cancel();
        }
    }

    #[cfg(test)]
    pub(super) fn source_last(&self, ip: IpAddr) -> Option<Instant> {
        let ip = source_identity(ip);
        let index = (self.hash.hash_one(source_group(ip)) as usize) & (self.shards.len() - 1);
        let shard = self.shards.get(index)?.lock().ok()?;
        shard.buckets.get(&ip).map(|bucket| bucket.last)
    }

    pub(super) fn shared(
        &self,
        settings: &Settings,
        generation: GenerationId,
        preflight: bool,
        published: Instant,
    ) -> Result<(), StatusCode> {
        let (bucket, rejected) = if preflight {
            (&self.preflight, &self.stats.preflight)
        } else {
            (&self.global, &self.stats.global)
        };
        let next = shared_quota(settings, generation, preflight);
        if bucket
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
            .take(next, published)
        {
            return Ok(());
        }
        rejected.fetch_add(1, Relaxed);
        Err(StatusCode::TOO_MANY_REQUESTS)
    }

    pub(super) fn proxy_fallback(&self) {
        self.stats.proxy_fallback.fetch_add(1, Relaxed);
    }
}

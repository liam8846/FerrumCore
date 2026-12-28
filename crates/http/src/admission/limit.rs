use std::collections::{BTreeSet, HashMap};
use std::hash::{BuildHasher, RandomState};
use std::net::IpAddr;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use ferrum_config::Settings;
use ferrum_kernel::GenerationId;
use tokio::time::Instant;

use crate::RateLimitStats;

#[cfg(test)]
mod tests;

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
}

impl Bucket {
    fn full(now: Instant, quota: Quota, idle: Duration) -> Self {
        let mut bucket = Self {
            credit: Duration::from_secs(quota.burst.into()),
            settled: now,
            last: now,
            reclaim_at: now + idle,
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
        }
        self.quota = next;
        self.idle = idle;
    }

    fn reap(&mut self, now: Instant, stats: &RateLimitStats) {
        for _ in 0..4 {
            let Some(&(ready, ip)) = self.reclaim.first() else {
                break;
            };
            if now < ready {
                break;
            }
            self.reclaim.pop_first();
            self.buckets.remove(&ip);
            stats.sources.fetch_sub(1, Relaxed);
        }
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
    stats: Arc<RateLimitStats>,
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
                    reclaim: BTreeSet::new(),
                })
            })
            .collect();
        Self {
            hash: RandomState::new(),
            shards,
            stats,
            global: Shared::new(shared_quota(settings, GenerationId::FIRST, false)),
            preflight: Shared::new(shared_quota(settings, GenerationId::FIRST, true)),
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
    ) -> Result<(), StatusCode> {
        let ip = ip.to_canonical();
        let index = (self.hash.hash_one(ip) as usize) & (self.shards.len() - 1);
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
        shard.take(ip, Instant::now(), &self.stats)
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

/// 單一登入操作共用的來源桶。每秒補一枚，突發五次，首個半開的 60 秒區間最多 64 次。
/// 容量 16,384 個來源，用盡時拒絕新來源，閒置滿 60 秒且額度已滿才可回收。
pub struct LoginLimit {
    shard: Mutex<Shard>,
    stats: RateLimitStats,
}

impl Default for LoginLimit {
    fn default() -> Self {
        Self {
            shard: Mutex::new(Shard {
                capacity: 16384,
                quota: Quota {
                    generation: GenerationId::FIRST,
                    rate: 1,
                    burst: 5,
                },
                idle: Duration::from_secs(60),
                buckets: HashMap::new(),
                reclaim: BTreeSet::new(),
            }),
            stats: RateLimitStats::default(),
        }
    }
}

impl LoginLimit {
    /// 讀取此登入限制器的固定統計，不含來源或帳號。
    ///
    /// ```
    /// assert_eq!(ferrum_http::LoginLimit::default().stats().sources(), 0);
    /// ```
    pub fn stats(&self) -> &RateLimitStats {
        &self.stats
    }

    /// 僅接受框架解析的可信來源。超額回傳 429，無法記帳時回傳 503。
    ///
    /// ```
    /// # fn example(client:ferrum_http::ClientInfo) {
    /// assert!(ferrum_http::LoginLimit::default().admit(client).is_ok());
    /// # }
    /// ```
    pub fn admit(&self, client: crate::ClientInfo) -> Result<(), crate::ApiError> {
        let unavailable = || {
            crate::ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                ferrum_error::error_code!("http.unavailable"),
            )
        };
        self.shard
            .lock()
            .map_err(|_| unavailable())?
            .take(
                client.client_ip().to_canonical(),
                Instant::now(),
                &self.stats,
            )
            .map_err(|status| {
                if status == StatusCode::TOO_MANY_REQUESTS {
                    crate::ApiError::new(status, ferrum_error::error_code!("http.rate_limited"))
                } else {
                    unavailable()
                }
            })
    }
}

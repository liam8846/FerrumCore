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
    tokens: f64,
    last: Instant,
}

impl Bucket {
    fn full(now: Instant, burst: u32) -> Self {
        Self {
            tokens: f64::from(burst),
            last: now,
        }
    }

    fn balance(&self, now: Instant, quota: Quota) -> f64 {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        (self.tokens + elapsed * f64::from(quota.rate)).min(f64::from(quota.burst))
    }

    fn take(&mut self, now: Instant, quota: Quota) -> bool {
        self.tokens = self.balance(now, quota);
        self.last = now;
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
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
            bucket: Bucket::full(Instant::now(), quota.burst),
        })
    }

    fn take(&mut self, next: Quota) -> bool {
        if next.generation > self.quota.generation {
            self.quota = next;
        }
        self.bucket.take(Instant::now(), self.quota)
    }
}

struct Shard {
    capacity: usize,
    quota: Quota,
    idle: Duration,
    buckets: HashMap<IpAddr, Bucket>,
    oldest: BTreeSet<(Instant, IpAddr)>,
}

impl Shard {
    fn reap(&mut self, now: Instant, stats: &RateLimitStats) {
        for _ in 0..4 {
            let Some(&(last, ip)) = self.oldest.first() else {
                break;
            };
            if now.saturating_duration_since(last) < self.idle {
                break;
            }
            let Some(bucket) = self.buckets.get(&ip) else {
                break;
            };
            if bucket.balance(now, self.quota) < f64::from(self.quota.burst) {
                break;
            }
            self.oldest.pop_first();
            self.buckets.remove(&ip);
            stats.sources.fetch_sub(1, Relaxed);
        }
    }

    fn take(&mut self, ip: IpAddr, now: Instant, stats: &RateLimitStats) -> Result<(), StatusCode> {
        if let Some(bucket) = self.buckets.get(&ip) {
            self.oldest.remove(&(bucket.last, ip));
        } else {
            self.reap(now, stats);
            if self.buckets.len() >= self.capacity {
                stats.capacity.fetch_add(1, Relaxed);
                return Err(StatusCode::SERVICE_UNAVAILABLE);
            }
            stats.sources.fetch_add(1, Relaxed);
        }
        let bucket = self
            .buckets
            .entry(ip)
            .or_insert_with(|| Bucket::full(now, self.quota.burst));
        self.oldest.insert((now, ip));
        if !bucket.take(now, self.quota) {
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
    pub(super) fn new(settings: &Settings, stats: Arc<RateLimitStats>) -> Self {
        let capacity = settings.per_ip_capacity();
        let count = (capacity / 64).clamp(1, 32);
        let shards = (0..count)
            .map(|i| {
                Mutex::new(Shard {
                    capacity: capacity / count + usize::from(i < capacity % count),
                    quota: source_quota(settings, GenerationId::FIRST),
                    idle: settings.per_ip_idle(),
                    buckets: HashMap::new(),
                    oldest: BTreeSet::new(),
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

    pub(super) fn source(
        &self,
        ip: IpAddr,
        settings: &Settings,
        generation: GenerationId,
    ) -> Result<(), StatusCode> {
        let ip = ip.to_canonical();
        let index = self.hash.hash_one(ip) as usize % self.shards.len();
        let mut shard = self
            .shards
            .get(index)
            .ok_or(StatusCode::SERVICE_UNAVAILABLE)?
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        if generation > shard.quota.generation {
            shard.quota = source_quota(settings, generation);
            shard.idle = settings.per_ip_idle();
        }
        shard.take(ip, Instant::now(), &self.stats)
    }

    pub(super) fn shared(
        &self,
        settings: &Settings,
        generation: GenerationId,
        preflight: bool,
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
            .take(next)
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

/// 單一登入操作共用的來源桶。每秒補一枚，突發五次，容量用盡時拒絕新來源。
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
                oldest: BTreeSet::new(),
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

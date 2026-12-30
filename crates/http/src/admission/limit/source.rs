use std::net::IpAddr;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use axum::http::StatusCode;
use tokio::time::Instant;

use super::{Bucket, CreationBudget, CreationQuota, Shard};
use crate::RateLimitStats;
use crate::policy::source_group;

const GROUP_CAPACITY_DIVISOR: usize = 4;
const GROUP_CREATION_BURST: u32 = 16;

pub(super) struct SourceGroup {
    budget: CreationBudget,
    sources: usize,
    staged: usize,
}

impl SourceGroup {
    fn new(quota: CreationQuota, now: Instant) -> Self {
        Self {
            budget: CreationBudget::new(quota, now),
            sources: 0,
            staged: 0,
        }
    }
}

impl Shard {
    fn group_quota(&self) -> CreationQuota {
        let capacity = self.capacity.div_ceil(GROUP_CAPACITY_DIVISOR).max(1);
        let capacity = u32::try_from(capacity).unwrap_or(u32::MAX);
        CreationQuota {
            generation: self.quota.generation,
            capacity,
            idle: self.idle,
            burst: capacity.min(GROUP_CREATION_BURST),
        }
    }

    pub(super) fn reserve(
        &mut self,
        ip: IpAddr,
        now: Instant,
        stats: &RateLimitStats,
    ) -> Option<Result<(), StatusCode>> {
        let bucket = if let Some(bucket) = self.buckets.get_mut(&ip) {
            bucket
        } else {
            self.staged.get_mut(&ip)?
        };
        if bucket.reserve(now, self.quota) {
            return Some(Ok(()));
        }
        stats.per_ip.fetch_add(1, Relaxed);
        Some(Err(StatusCode::TOO_MANY_REQUESTS))
    }

    pub(super) fn stage(
        &mut self,
        ip: IpAddr,
        published: Instant,
        now: Instant,
        stats: &RateLimitStats,
    ) -> Result<(), StatusCode> {
        self.reap(now, stats);
        if self.staged.len() >= self.capacity {
            stats.capacity.fetch_add(1, Relaxed);
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        let group_id = source_group(ip);
        let quota = self.group_quota();
        let group = self
            .groups
            .entry(group_id)
            .or_insert_with(|| SourceGroup::new(quota, now));
        let capacity = usize::try_from(quota.capacity).unwrap_or(usize::MAX);
        if group.sources.saturating_add(group.staged) >= capacity
            || !group.budget.reserve(quota, published, now)
        {
            stats.capacity.fetch_add(1, Relaxed);
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        let mut bucket = Bucket::full(now, self.quota, self.idle);
        if !bucket.reserve(now, self.quota) {
            group.budget.cancel();
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        group.staged = group.staged.saturating_add(1);
        self.staged.insert(ip, bucket);
        Ok(())
    }

    pub(super) fn cancel(&mut self, ip: IpAddr) -> bool {
        if self.cancel_active(ip) {
            return false;
        }
        let remove = self.staged.get_mut(&ip).is_some_and(|bucket| {
            bucket.cancel();
            bucket.pending == 0
        });
        if !remove {
            return false;
        }
        self.staged.remove(&ip);
        let group_id = source_group(ip);
        if let Some(group) = self.groups.get_mut(&group_id) {
            group.staged = group.staged.saturating_sub(1);
            group.budget.cancel();
        }
        self.remove_empty_group(group_id);
        true
    }

    pub(super) fn cancel_active(&mut self, ip: IpAddr) -> bool {
        let Some(bucket) = self.buckets.get_mut(&ip) else {
            return false;
        };
        bucket.cancel();
        true
    }

    pub(super) fn commit(
        &mut self,
        ip: IpAddr,
        now: Instant,
        stats: &RateLimitStats,
        global: &mut CreationBudget,
    ) -> Result<(), StatusCode> {
        if let Some(result) = self.commit_active(ip, now) {
            return result;
        }
        if !self
            .staged
            .get(&ip)
            .is_some_and(|bucket| bucket.pending > 0)
        {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        let victim = self.eviction_candidate(now, stats)?;
        let group_id = source_group(ip);
        let Some(group) = self.groups.get(&group_id) else {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        };
        if !global.can_commit() || !group.budget.can_commit() {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        let Some(mut bucket) = self.staged.remove(&ip) else {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        };
        if !bucket.commit(now, self.quota, self.idle) {
            self.staged.insert(ip, bucket);
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        global.commit(now);
        if let Some(group) = self.groups.get_mut(&group_id) {
            group.budget.commit(now);
        }
        if let Some((ready, victim_ip)) = victim {
            self.reclaim.remove(&(ready, victim_ip));
            self.remove_active(victim_ip, stats);
        }
        if let Some(group) = self.groups.get_mut(&group_id) {
            group.staged = group.staged.saturating_sub(1);
            group.sources = group.sources.saturating_add(1);
        }
        self.reclaim.insert((bucket.reclaim_at, ip));
        self.buckets.insert(ip, bucket);
        stats.sources.fetch_add(1, Relaxed);
        Ok(())
    }

    pub(super) fn commit_active(
        &mut self,
        ip: IpAddr,
        now: Instant,
    ) -> Option<Result<(), StatusCode>> {
        let bucket = self.buckets.get_mut(&ip)?;
        let old_reclaim = bucket.reclaim_at;
        if !bucket.commit(now, self.quota, self.idle) {
            return Some(Err(StatusCode::SERVICE_UNAVAILABLE));
        }
        self.reclaim.remove(&(old_reclaim, ip));
        self.reclaim.insert((bucket.reclaim_at, ip));
        Some(Ok(()))
    }

    pub(super) fn reap(&mut self, now: Instant, stats: &RateLimitStats) {
        for _ in 0..4 {
            let victim = self
                .reclaim
                .iter()
                .take_while(|entry| entry.0 <= now)
                .find(|entry| {
                    self.buckets
                        .get(&entry.1)
                        .is_some_and(|bucket| bucket.pending == 0)
                })
                .copied();
            let Some((ready, ip)) = victim else {
                break;
            };
            self.reclaim.remove(&(ready, ip));
            self.remove_active(ip, stats);
        }
    }

    fn eviction_candidate(
        &mut self,
        now: Instant,
        stats: &RateLimitStats,
    ) -> Result<Option<(Instant, IpAddr)>, StatusCode> {
        self.reap(now, stats);
        if self.buckets.len() < self.capacity {
            return Ok(None);
        }
        stats.capacity.fetch_add(1, Relaxed);
        self.reclaim
            .iter()
            .filter(|entry| {
                self.buckets.get(&entry.1).is_some_and(|bucket| {
                    bucket.pending == 0
                        && bucket.balance(now, self.quota)
                            == Duration::from_secs(self.quota.burst.into())
                })
            })
            .filter_map(|&(ready, ip)| {
                self.groups
                    .get(&source_group(ip))
                    .map(|group| (group.sources, ready, ip))
            })
            .max_by(|left, right| left.0.cmp(&right.0).then_with(|| right.1.cmp(&left.1)))
            .map(|(_, ready, ip)| (ready, ip))
            .map(Some)
            .ok_or(StatusCode::SERVICE_UNAVAILABLE)
    }

    fn remove_active(&mut self, ip: IpAddr, stats: &RateLimitStats) {
        if self.buckets.remove(&ip).is_none() {
            return;
        }
        stats.sources.fetch_sub(1, Relaxed);
        let group_id = source_group(ip);
        if let Some(group) = self.groups.get_mut(&group_id) {
            group.sources = group.sources.saturating_sub(1);
        }
        self.remove_empty_group(group_id);
    }

    fn remove_empty_group(&mut self, group_id: IpAddr) {
        let empty = self
            .groups
            .get(&group_id)
            .is_some_and(|group| group.sources == 0 && group.staged == 0);
        if empty {
            self.groups.remove(&group_id);
        }
    }
}

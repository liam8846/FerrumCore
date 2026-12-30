use std::time::Duration;

use ferrum_kernel::GenerationId;
use tokio::time::Instant;

#[derive(Clone, Copy)]
pub(super) struct CreationQuota {
    pub(super) generation: GenerationId,
    pub(super) capacity: u32,
    pub(super) idle: Duration,
    pub(super) burst: u32,
}

pub(super) struct CreationBudget {
    quota: CreationQuota,
    credit: Duration,
    settled: Instant,
    pending: u32,
}

impl CreationBudget {
    pub(super) fn new(quota: CreationQuota, now: Instant) -> Self {
        Self {
            quota,
            credit: quota.idle.saturating_mul(quota.burst),
            settled: now,
            pending: 0,
        }
    }

    fn settle(&mut self, now: Instant) {
        let earned = now
            .saturating_duration_since(self.settled)
            .saturating_mul(self.quota.capacity);
        let maximum = self.quota.idle.saturating_mul(self.quota.burst);
        self.credit = self.credit.saturating_add(earned).min(maximum);
        self.settled = now;
    }

    pub(super) fn reserve(
        &mut self,
        next: CreationQuota,
        published: Instant,
        now: Instant,
    ) -> bool {
        if next.generation > self.quota.generation {
            self.settle(published.max(self.settled));
            self.quota = next;
            self.credit = self.credit.min(next.idle.saturating_mul(next.burst));
        }
        self.settle(now.max(self.settled));
        let reserved = self.quota.idle.saturating_mul(self.pending);
        if self.credit < reserved.saturating_add(self.quota.idle) {
            return false;
        }
        let Some(pending) = self.pending.checked_add(1) else {
            return false;
        };
        self.pending = pending;
        true
    }

    pub(super) fn can_commit(&self) -> bool {
        self.pending > 0
    }

    pub(super) fn commit(&mut self, now: Instant) {
        self.settle(now.max(self.settled));
        self.pending = self.pending.saturating_sub(1);
        self.credit = self.credit.saturating_sub(self.quota.idle);
    }

    pub(super) fn cancel(&mut self) {
        self.pending = self.pending.saturating_sub(1);
    }
}

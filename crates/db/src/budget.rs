use crate::Failure;
use std::num::NonZeroU16;
use std::time::Duration;

#[cfg(test)]
mod tests;

/// 單池的連線、等候者和最長時間。取得連線消耗同一筆操作的期限。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PoolBudget {
    maximum: NonZeroU16,
    waiting: u16,
    acquire: Duration,
    operation: Duration,
}

impl PoolBudget {
    /// 每池最多 256 條連線、1024 名等待者。各期限須在 1 毫秒至 60 秒內。
    ///
    /// ```
    /// use ferrum_db::PoolBudget;
    /// use std::time::Duration;
    /// let budget=PoolBudget::new(8,16,Duration::from_secs(1),Duration::from_secs(5));
    /// assert!(budget.is_ok());
    /// ```
    pub fn new(
        maximum: u16,
        waiting: u16,
        acquire: Duration,
        operation: Duration,
    ) -> Result<Self, Failure> {
        if maximum > 256
            || waiting > 1024
            || acquire < Duration::from_millis(1)
            || operation > Duration::from_secs(60)
            || acquire > operation
        {
            return Err(Failure::Budget);
        }
        Ok(Self {
            maximum: NonZeroU16::new(maximum).ok_or(Failure::Budget)?,
            waiting,
            acquire,
            operation,
        })
    }

    /// 計入所有副本、重疊世代與保留容量後核對單一節點的連線預算。保留量包括其他池及管理使用量。
    ///
    /// ```
    /// # fn main()->Result<(),ferrum_db::Failure>{
    /// use std::time::Duration;
    /// let time=Duration::from_secs(1);
    /// let budget=ferrum_db::PoolBudget::new(4,8,time,time)?;
    /// assert!(budget.check_node(20,2,2,4).is_ok());
    /// assert!(budget.check_node(19,2,2,4).is_err());
    /// # Ok(())}
    /// ```
    pub fn check_node(
        self,
        total: u32,
        instances: u32,
        generations: u32,
        reserved: u32,
    ) -> Result<(), Failure> {
        let demand = u32::from(self.maximum.get())
            .checked_mul(instances)
            .and_then(|n| n.checked_mul(generations))
            .and_then(|n| n.checked_add(reserved));
        if instances == 0 || generations == 0 || reserved == 0 || demand.is_none_or(|n| n > total) {
            return Err(Failure::Budget);
        }
        Ok(())
    }

    /// 連線池的最大連線數。
    pub const fn maximum(self) -> u16 {
        self.maximum.get()
    }
    /// 包含使用及等待中的請求總上限。
    pub fn admissions(self) -> usize {
        usize::from(self.maximum.get()) + usize::from(self.waiting)
    }
    /// 取得或建立連線的最長期限。
    pub const fn acquire(self) -> Duration {
        self.acquire
    }
    /// 單筆操作的總長度上限。
    pub const fn operation(self) -> Duration {
        self.operation
    }
}

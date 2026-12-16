//! 資料庫能力、連線預算與交易失敗契約。
//!
//! ```
//! use ferrum_db::{Engine, Isolation};
//! assert!(Engine::Postgres18.supports(Isolation::Serializable));
//! ```
#![forbid(unsafe_code)]

pub use budget::PoolBudget;
pub use error::Failure;

mod budget;
mod error;

/// 已實作的資料庫引擎及相容主版本。支援範圍僅含單一主庫。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Engine {
    /// PostgreSQL 16 至 18（相容保留系統目錄與交易式結構變更）。
    Postgres,
    /// PostgreSQL 18，具交易式結構變更與顧問鎖。
    Postgres18,
}

/// 工作單元選擇的交易隔離層級。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Isolation {
    /// 每個陳述式讀取當下已提交的資料。
    #[default]
    ReadCommitted,
    /// 在同一筆交易維持一致快照。
    RepeatableRead,
    /// 要求可序列化結果，衝突由外層依可重播性處理。
    Serializable,
}

impl Engine {
    /// 以伺服器的數值版本判斷能否使用這組方言，不自動接受未驗證的主版本。
    pub fn accepts(self, version: i32) -> bool {
        match self {
            Self::Postgres => (160_000..190_000).contains(&version),
            Self::Postgres18 => (180_000..190_000).contains(&version),
        }
    }

    /// 回傳此引擎可提供的隔離契約。
    pub const fn supports(self, isolation: Isolation) -> bool {
        matches!(
            (self, isolation),
            (
                Self::Postgres | Self::Postgres18,
                Isolation::ReadCommitted | Isolation::RepeatableRead | Isolation::Serializable
            )
        )
    }
}

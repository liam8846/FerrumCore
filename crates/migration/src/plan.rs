use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;

use crate::MigrationError;
use crate::sql::{compute_checksum, validate_sql};
use ferrum_kernel::ModuleId;

#[cfg(test)]
mod tests;

/// 資料庫結構遷移的執行交易模式。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MigrationMode {
    /// 預設模式：在單一交易內原子套用結構變更並記錄成功狀態。
    #[default]
    Transactional,
    /// 非交易模式：於交易外執行（如 `CREATE INDEX CONCURRENTLY`）。
    NonTransactional,
}

/// 一個模組內從 1 開始連續遞增的結構版本。
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Revision {
    module: ModuleId,
    version: NonZeroU32,
}

impl Revision {
    /// 從合法模組名與正整數建立穩定的遷移識別。
    ///
    /// ```
    /// assert!(ferrum_migration::Revision::new("demo", 0).is_err());
    /// ```
    pub fn new(module: &str, version: u32) -> Result<Self, MigrationError> {
        Ok(Self {
            module: module.parse().map_err(|_| MigrationError::Invalid)?,
            version: NonZeroU32::new(version).ok_or(MigrationError::Invalid)?,
        })
    }

    /// 此結構的擁有模組。
    pub fn module(&self) -> &ModuleId {
        &self.module
    }

    /// 模組內的版本。
    pub fn version(&self) -> u32 {
        self.version.get()
    }

    fn previous(&self) -> Option<Self> {
        NonZeroU32::new(self.version() - 1).map(|version| Self {
            module: self.module.clone(),
            version,
        })
    }
}

/// 經審查並編入應用的一條新增結構 SQL。
#[derive(Clone)]
pub struct Migration {
    revision: Revision,
    sql: &'static str,
    mode: MigrationMode,
    dependencies: BTreeSet<Revision>,
    checksum: [u8; 32],
}

impl Migration {
    /// 建立交易式遷移。單一檔案最多 64 KiB，最多 16 項相依版本。
    /// 校驗包含識別、相依、原始空白、註解行及換行。
    ///
    /// ```
    /// # fn main()->Result<(),ferrum_migration::MigrationError>{
    /// use ferrum_migration::{Migration,Revision};
    /// let entry=Migration::new(Revision::new("demo",1)?,"CREATE SCHEMA demo;",[])?;
    /// assert_eq!(entry.checksum().len(),32);
    /// # Ok(())}
    /// ```
    pub fn new(
        revision: Revision,
        sql: &'static str,
        requires: impl IntoIterator<Item = Revision>,
    ) -> Result<Self, MigrationError> {
        Self::build(revision, sql, MigrationMode::Transactional, requires)
    }

    /// 建立明確的非交易式遷移，僅放行 `CREATE [UNIQUE] INDEX CONCURRENTLY` 與 `DROP INDEX CONCURRENTLY`。
    ///
    /// ```
    /// # fn main()->Result<(),ferrum_migration::MigrationError>{
    /// use ferrum_migration::{Migration,MigrationMode,Revision};
    /// let step = Migration::non_transactional(
    ///     Revision::new("demo", 1)?,
    ///     "CREATE INDEX CONCURRENTLY idx_demo ON demo.items (id)",
    ///     [],
    /// )?;
    /// assert_eq!(step.mode(), MigrationMode::NonTransactional);
    /// # Ok(())}
    /// ```
    pub fn non_transactional(
        revision: Revision,
        sql: &'static str,
        requires: impl IntoIterator<Item = Revision>,
    ) -> Result<Self, MigrationError> {
        Self::build(revision, sql, MigrationMode::NonTransactional, requires)
    }

    fn build(
        revision: Revision,
        sql: &'static str,
        mode: MigrationMode,
        requires: impl IntoIterator<Item = Revision>,
    ) -> Result<Self, MigrationError> {
        validate_sql(sql, mode)?;
        let mut dependencies = BTreeSet::new();
        for dependency in requires {
            if !dependencies.insert(dependency) {
                return Err(MigrationError::Duplicate);
            }
            if dependencies.len() > 16 {
                return Err(MigrationError::Capacity);
            }
        }
        if let Some(previous) = revision.previous() {
            dependencies.insert(previous);
        }
        if dependencies.len() > 16 {
            return Err(MigrationError::Capacity);
        }
        let checksum = compute_checksum(mode, &revision, dependencies.iter(), sql);
        Ok(Self {
            revision,
            sql,
            mode,
            dependencies,
            checksum,
        })
    }

    /// 模組及版本。
    pub fn revision(&self) -> &Revision {
        &self.revision
    }

    /// 只供資料庫轉接器執行的靜態 SQL。
    pub fn sql(&self) -> &'static str {
        self.sql
    }

    /// 此遷移步驟採用的交易執行模式。
    pub fn mode(&self) -> MigrationMode {
        self.mode
    }

    /// 以 SHA-256 計算的歷史校驗碼。
    pub fn checksum(&self) -> &[u8; 32] {
        &self.checksum
    }
}

/// 在目標引擎讀取的一筆歷史。進行中與已失敗均不得視為完成。
#[derive(Debug, Clone)]
pub struct Applied {
    /// 已登錄的識別。
    pub revision: Revision,
    /// 原始檔與相依集合的校驗碼。
    pub checksum: [u8; 32],
    /// 只有資料庫確認提交才為真。
    pub succeeded: bool,
}

/// 最多 256 筆的可重現遷移計畫。獨立節點按模組名及版本排序。
#[derive(Clone)]
pub struct Plan {
    ordered: Vec<Migration>,
}

impl Plan {
    /// 驗證完整相依圖，回絕缺版、重複及循環，規劃時不接觸資料庫。
    ///
    /// ```
    /// # fn main()->Result<(),ferrum_migration::MigrationError>{
    /// use ferrum_migration::{Migration,Plan,Revision};
    /// let plan=Plan::new([Migration::new(Revision::new("demo",1)?,"CREATE SCHEMA demo",[])?])?;
    /// assert_eq!(plan.pending(&[])?.len(),1);
    /// # Ok(())}
    /// ```
    pub fn new(entries: impl IntoIterator<Item = Migration>) -> Result<Self, MigrationError> {
        let mut pending = BTreeMap::new();
        for entry in entries {
            if pending.insert(entry.revision.clone(), entry).is_some() {
                return Err(MigrationError::Duplicate);
            }
            if pending.len() > 256 {
                return Err(MigrationError::Capacity);
            }
        }
        if pending
            .values()
            .any(|m| m.dependencies.iter().any(|d| !pending.contains_key(d)))
        {
            return Err(MigrationError::Missing);
        }
        let mut ordered = Vec::with_capacity(pending.len());
        while !pending.is_empty() {
            let id = pending
                .iter()
                .find(|(_, m)| m.dependencies.iter().all(|key| !pending.contains_key(key)))
                .map(|(key, _)| key.clone())
                .ok_or(MigrationError::Cycle)?;
            ordered.push(pending.remove(&id).ok_or(MigrationError::Missing)?);
        }
        Ok(Self { ordered })
    }

    /// 合併多個模組遷移計畫並統一驗證相依、重複與 256 筆上限。
    ///
    /// ```
    /// # fn main()->Result<(),ferrum_migration::MigrationError>{
    /// use ferrum_migration::{Migration,Plan,Revision};
    /// let a = Plan::new([Migration::new(Revision::new("alpha",1)?,"CREATE SCHEMA alpha",[])?])?;
    /// let b = Plan::new([Migration::new(Revision::new("beta",1)?,"CREATE SCHEMA beta",[])?])?;
    /// assert_eq!(Plan::merge([a, b])?.ordered().len(), 2);
    /// # Ok(())}
    /// ```
    pub fn merge(plans: impl IntoIterator<Item = Plan>) -> Result<Self, MigrationError> {
        let mut combined = Vec::new();
        for plan in plans {
            if combined.len().saturating_add(plan.ordered.len()) > 256 {
                return Err(MigrationError::Capacity);
            }
            combined.extend(plan.ordered);
        }
        Self::new(combined)
    }

    /// 已依前置條件排序的全部操作。
    pub fn ordered(&self) -> &[Migration] {
        &self.ordered
    }

    /// 比對成功紀錄、依賴與校驗碼。未知版本及未成功紀錄一律阻擋後續操作。
    ///
    /// ```
    /// # fn main()->Result<(),ferrum_migration::MigrationError>{
    /// let plan=ferrum_migration::Plan::new([])?;
    /// assert!(plan.pending(&[])?.is_empty());
    /// # Ok(())}
    /// ```
    pub fn pending(&self, history: &[Applied]) -> Result<Vec<&Migration>, MigrationError> {
        if history.len() > self.ordered.len() {
            return Err(MigrationError::History);
        }
        let mut applied = BTreeMap::new();
        for row in history {
            if !row.succeeded {
                return Err(MigrationError::Unfinished);
            }
            if applied.insert(&row.revision, row.checksum).is_some() {
                return Err(MigrationError::History);
            }
        }
        let mut missing = Vec::new();
        let mut matched = 0;
        for entry in &self.ordered {
            let Some(checksum) = applied.get(&entry.revision) else {
                missing.push(entry);
                continue;
            };
            if *checksum != entry.checksum {
                return Err(MigrationError::Checksum);
            }
            if !entry
                .dependencies
                .iter()
                .all(|dep| applied.contains_key(dep))
            {
                return Err(MigrationError::History);
            }
            matched += 1;
        }
        if matched != applied.len() {
            return Err(MigrationError::History);
        }
        Ok(missing)
    }
}

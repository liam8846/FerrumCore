use ferrum_error::{ErrorCategory, ErrorMetadata, FerrumError, Retry, error_code};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

/// 初始化失敗不包含宣告者提供的原始名稱或標籤內容。
#[derive(Debug, Clone, Copy, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum MetricError {
    /// 宣告不符合穩定命名、單位或分桶規則。
    #[error("指標定義無效")]
    Invalid,
    /// 名稱已被占用。
    #[error("指標重複登錄")]
    Duplicate,
    /// 單一指標或整體組合已超出上限。
    #[error("指標超出時間序列預算")]
    Budget,
}

impl FerrumError for MetricError {
    fn metadata(&self) -> ErrorMetadata {
        let code = match self {
            Self::Invalid => error_code!("metrics.invalid"),
            Self::Duplicate => error_code!("metrics.duplicate"),
            Self::Budget => error_code!("metrics.capacity"),
        };
        ErrorMetadata::new(code, ErrorCategory::Configuration, Retry::Never)
    }
}

/// 計量單位及聚合方式。分布需跨實例合併對應分桶才可計算百分位數。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// 累積次數，依標籤加總。
    Count,
    /// 當前作業數，單一時間點跨實例加總。
    InFlight,
    /// 無標籤的即時來源桶數、批次數、秒數或微秒數，採樣時讀取當下值。
    Gauge,
    /// 秒數直方圖。依序列出有限上界，額外保留正無限、總和及樣本數。
    Seconds(&'static [u32]),
}

/// 核准的固定標籤域，呼叫者不能加入任意字串。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Labels {
    /// 全部樣本共用一組。
    None,
    /// 固定六種狀態類別，未認得的值併入其他類別。
    StatusClass,
}

impl Labels {
    pub(crate) const CLASSES: [&str; 6] = ["2xx", "3xx", "4xx", "5xx", "cancelled", "other"];

    fn size(self) -> usize {
        match self {
            Self::None => 1,
            Self::StatusClass => Self::CLASSES.len(),
        }
    }
}

/// 由擁有者編譯進應用的靜態契約。首版為實驗性，隨套件版本引入，變更以新名稱及棄用週期交接。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Definition {
    /// 具子系統及計量單位的穩定序列名稱。
    pub name: &'static str,
    /// 宣告此契約的模組。
    pub owner: &'static str,
    /// 繁體中文語意描述。
    pub description: &'static str,
    /// 指標型別、單位、聚合與有限桶界。桶界以整數毫秒設定，輸出以秒計。
    pub kind: Kind,
    /// 允許的標籤與可能值。
    pub labels: Labels,
    /// 此名稱可占用的序列上限。
    pub budget: usize,
}

impl Definition {
    /// 最壞情況下的時間序列數，包含每種可能標籤值及額外的直方圖序列。
    pub fn cost(&self) -> Result<usize, MetricError> {
        let suffix = self
            .name
            .strip_prefix("ferrum_")
            .and_then(|s| s.strip_prefix(self.owner))
            .and_then(|s| s.strip_prefix('_'));
        if !valid(self.owner)
            || !valid(self.name)
            || suffix.is_none_or(str::is_empty)
            || self.description.trim().is_empty()
            || self.description.len() > 256
            || self.description.chars().any(char::is_control)
        {
            return Err(MetricError::Invalid);
        }
        let unit = match self.kind {
            Kind::Count if self.name.ends_with("_total") => 1,
            Kind::InFlight if self.name.ends_with("_in_flight") => 1,
            Kind::Gauge
                if self.labels == Labels::None
                    && ["_sources", "_seconds", "_microseconds", "_batches"]
                        .iter()
                        .any(|unit| self.name.ends_with(unit)) =>
            {
                1
            }
            Kind::Seconds(bounds) if self.name.ends_with("_seconds") && ordered(bounds) => {
                bounds.len() + 3
            }
            _ => return Err(MetricError::Invalid),
        };
        let cost = unit * self.labels.size();
        if cost > self.budget {
            return Err(MetricError::Budget);
        }
        Ok(cost)
    }
}

fn valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 96
        && !name.contains("__")
        && !name.starts_with('_')
        && !name.ends_with('_')
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

fn ordered(bounds: &[u32]) -> bool {
    (1..=32).contains(&bounds.len())
        && !bounds.contains(&0)
        && bounds.iter().zip(bounds.iter().skip(1)).all(|(a, b)| a < b)
}

/// 僅允許應用在組裝時宣告。拒絕整批衝突，不留下部分占用的名額。
pub struct Registry {
    maximum: usize,
    used: usize,
    entries: BTreeMap<&'static str, Definition>,
}

impl Registry {
    /// 建立一份最多 4096 條序列的應用內契約清單。
    pub fn new(maximum: usize) -> Result<Self, MetricError> {
        if !(1..=4096).contains(&maximum) {
            return Err(MetricError::Budget);
        }
        Ok(Self {
            maximum,
            used: 0,
            entries: BTreeMap::new(),
        })
    }

    /// 以同一整體及各自的預算登錄一組契約。重載時沿用現有登錄結果。
    ///
    /// ```
    /// # fn main()->Result<(),ferrum_metrics::MetricError>{
    /// use ferrum_metrics::{Requests,Registry,MetricError};
    /// let mut registry=Registry::new(64)?;
    /// registry.register(Requests::definitions())?;
    /// assert_eq!(registry.register(Requests::definitions()),Err(MetricError::Duplicate));
    /// # Ok(())}
    /// ```
    pub fn register(&mut self, definitions: &[Definition]) -> Result<(), MetricError> {
        let mut added = BTreeMap::new();
        let mut total = self.used;
        for definition in definitions {
            if self.entries.contains_key(definition.name)
                || added.insert(definition.name, *definition).is_some()
            {
                return Err(MetricError::Duplicate);
            }
            total += definition.cost()?;
            if total > self.maximum {
                return Err(MetricError::Budget);
            }
        }
        self.entries.append(&mut added);
        self.used = total;
        Ok(())
    }

    /// 已保留的最大序列數。
    pub fn series(&self) -> usize {
        self.used
    }
}

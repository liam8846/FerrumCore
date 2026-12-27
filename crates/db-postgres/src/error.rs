use std::error::Error;
use std::fmt;

use ferrum_db::Failure;
use ferrum_error::{ErrorCategory, ErrorMetadata, FerrumError, Retry, error_code};
use ferrum_migration::MigrationError;

#[cfg(test)]
mod tests;

/// 資料庫連線設定失敗的具體安全原因，絕不暴露路徑、主機或憑證內容。
#[derive(Debug, Clone, Copy, thiserror::Error, Eq, PartialEq)]
#[non_exhaustive]
pub enum SettingsIssue {
    /// 缺少必要的連線環境變數或含有無效字元。
    #[error("缺少必要資料庫環境變數")]
    MissingEnv,
    /// 資料庫主機名稱或位址格式無效。
    #[error("資料庫主機設定無效")]
    InvalidHost,
    /// 資料庫連接埠無效。
    #[error("資料庫連接埠設定無效")]
    InvalidPort,
    /// 資料庫名稱不符合允許命名規範。
    #[error("資料庫名稱設定無效")]
    InvalidDatabaseName,
    /// 應用副本數量超出合法範圍。
    #[error("資料庫副本數設定無效")]
    InvalidInstances,
    /// 連線池容量、逾時或陳述式快取設定超出合法範圍。
    #[error("資料庫連線池設定無效")]
    InvalidBudget,
    /// 無法安全讀取 CA 憑證檔案。
    #[error("無法讀取資料庫 CA 憑證檔案")]
    CaFileUnreadable,
    /// CA 憑證檔案不是有效的 PEM 格式。
    #[error("資料庫 CA 憑證格式無效")]
    InvalidCaPem,
    /// 無法安全讀取角色密碼檔案。
    #[error("無法讀取資料庫密碼檔案")]
    PasswordFileUnreadable,
    /// 密碼檔案為空白、含多行或控制字元。
    #[error("資料庫密碼檔案格式無效")]
    InvalidPasswordFile,
    /// 偵測到禁止使用的 libpq 環境覆寫變數。
    #[error("偵測到不允許的資料庫環境覆寫變數")]
    ForbiddenPgEnv,
}

impl SettingsIssue {
    /// 取得設定錯誤的穩定錯誤碼。
    pub fn code(self) -> ferrum_error::ErrorCode {
        match self {
            Self::MissingEnv => error_code!("postgres.missing_env"),
            Self::InvalidHost => error_code!("postgres.invalid_host"),
            Self::InvalidPort => error_code!("postgres.invalid_port"),
            Self::InvalidDatabaseName => error_code!("postgres.invalid_database_name"),
            Self::InvalidInstances => error_code!("postgres.invalid_instances"),
            Self::InvalidBudget => error_code!("postgres.invalid_budget"),
            Self::CaFileUnreadable => error_code!("postgres.ca_file_unreadable"),
            Self::InvalidCaPem => error_code!("postgres.invalid_ca_pem"),
            Self::PasswordFileUnreadable => error_code!("postgres.password_file_unreadable"),
            Self::InvalidPasswordFile => error_code!("postgres.invalid_password_file"),
            Self::ForbiddenPgEnv => error_code!("postgres.forbidden_pg_env"),
        }
    }
}

/// 對外只保留代碼與安全分類，驅動錯誤可能含驗證資料、SQL 或資料列。
#[derive(Debug, Clone, Copy, thiserror::Error, Eq, PartialEq)]
#[non_exhaustive]
pub enum PostgresError {
    /// 未提供受保護的設定，或有衝突的驅動環境覆寫。
    #[error("PostgreSQL 設定無效")]
    Settings,
    /// 明確分類的資料庫設定錯誤，保留安全診斷代碼而不暴露敏感內容。
    #[error(transparent)]
    InvalidSetting(#[from] SettingsIssue),
    /// 資料庫操作失敗。
    #[error(transparent)]
    Database(#[from] Failure),
    /// 歷史與本次遷移計畫不相容。
    #[error(transparent)]
    Migration(#[from] MigrationError),
    /// 同一目標已有遷移正在執行。
    #[error("遷移執行權已被占用")]
    Locked,
    /// 連線池關閉已開始，尚未確認所有連線均已回收。須先查證。
    #[error("連線池關閉結果未明")]
    CloseUnknown,
}

impl FerrumError for PostgresError {
    fn metadata(&self) -> ErrorMetadata {
        match self {
            Self::Settings => ErrorMetadata::new(
                error_code!("postgres.invalid_settings"),
                ErrorCategory::Configuration,
                Retry::Never,
            ),
            Self::InvalidSetting(issue) => {
                ErrorMetadata::new(issue.code(), ErrorCategory::Configuration, Retry::Never)
            }
            Self::Database(e) => e.metadata(),
            Self::Migration(e) => e.metadata(),
            Self::CloseUnknown => ErrorMetadata::new(
                error_code!("postgres.close_unknown"),
                ErrorCategory::ResultUnknown,
                Retry::VerifyFirst,
            ),
            Self::Locked => ErrorMetadata::new(
                error_code!("postgres.migration_locked"),
                ErrorCategory::Conflict,
                Retry::Conditional,
            ),
        }
    }
}

/// 支援領域自訂錯誤的交易結果，能區分基礎設施異常與業務中止。
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum TransactionError<E> {
    /// 資料庫或連線層發生錯誤。
    Database(PostgresError),
    /// 交易內由應用層回呼回傳的領域錯誤，已觸發交易回復。
    Application(E),
}

impl<E: fmt::Debug> fmt::Debug for TransactionError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database(err) => f.debug_tuple("Database").field(err).finish(),
            Self::Application(err) => f.debug_tuple("Application").field(err).finish(),
        }
    }
}

impl<E: fmt::Display> fmt::Display for TransactionError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database(err) => fmt::Display::fmt(err, f),
            Self::Application(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl<E: Error + 'static> Error for TransactionError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Database(err) => Some(err),
            Self::Application(err) => Some(err),
        }
    }
}

impl<E: FerrumError> FerrumError for TransactionError<E> {
    fn metadata(&self) -> ErrorMetadata {
        match self {
            Self::Database(err) => err.metadata(),
            Self::Application(err) => err.metadata(),
        }
    }
}

impl<E> From<PostgresError> for TransactionError<E> {
    fn from(error: PostgresError) -> Self {
        Self::Database(error)
    }
}

impl<E> From<Failure> for TransactionError<E> {
    fn from(failure: Failure) -> Self {
        Self::Database(failure.into())
    }
}

fn classify(code: &str) -> Failure {
    match code {
        "23505" => Failure::Duplicate,
        "23503" => Failure::Relation,
        "23514" | "23502" | "22001" => Failure::Constraint,
        "40001" => Failure::Serialization,
        "40P01" => Failure::Deadlock,
        "42501" | "28000" | "28P01" => Failure::Denied,
        "57014" | "55P03" | "25P03" | "25P04" => Failure::Timeout,
        "42P01" | "3F000" | "42703" => Failure::Incompatible,
        _ => Failure::Unavailable,
    }
}

impl From<sqlx::Error> for PostgresError {
    fn from(error: sqlx::Error) -> Self {
        let failure = match error {
            sqlx::Error::Database(details) => details
                .code()
                .as_deref()
                .map_or(Failure::Unavailable, classify),
            sqlx::Error::PoolTimedOut => Failure::Timeout,
            sqlx::Error::Configuration(_) => Failure::Budget,
            sqlx::Error::RowNotFound => Failure::NotFound,
            sqlx::Error::ColumnDecode { .. } => Failure::Incompatible,
            _ => Failure::Unavailable,
        };
        Self::Database(failure)
    }
}

pub(crate) fn commit_failure(error: sqlx::Error) -> PostgresError {
    match PostgresError::from(error) {
        known @ PostgresError::Database(
            Failure::Duplicate
            | Failure::Constraint
            | Failure::Relation
            | Failure::Serialization
            | Failure::Deadlock
            | Failure::Denied,
        ) => known,
        _ => Failure::CommitUnknown.into(),
    }
}

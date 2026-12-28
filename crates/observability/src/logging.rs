use std::io::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak, mpsc};
use std::thread;
use std::time::Duration;

use ferrum_error::{ErrorCategory, ErrorCode, ErrorMetadata, FerrumError, Retry, error_code};
use tracing_subscriber::{Layer, filter::filter_fn, fmt::MakeWriter, layer::SubscriberExt};

use crate::Identifiers;

#[cfg(test)]
mod tests;

const TARGET: &str = "ferrumcore::events";
const LINE_LIMIT: usize = 4096;
const QUEUE_LIMIT: usize = 256;
const FORBIDDEN_FIELDS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "authorization",
    "cookie",
    "set_cookie",
    "credential",
    "api_key",
    "private_key",
    "dsn",
    "connection_string",
];

/// 結構化日誌訂閱器的安全過濾與 Span 設定。
#[derive(Clone, Debug)]
pub struct LogOptions {
    min_level: tracing::Level,
    with_span: bool,
    target_prefixes: Vec<&'static str>,
}

impl Default for LogOptions {
    fn default() -> Self {
        Self {
            min_level: tracing::Level::INFO,
            with_span: true,
            target_prefixes: vec!["ferrum_", "ferrumcore"],
        }
    }
}

impl LogOptions {
    /// 設定非核心事件的一般業務日誌最低輸出等級，預設為 `INFO`。
    pub fn min_level(mut self, level: tracing::Level) -> Self {
        self.min_level = level;
        self
    }

    /// 設定是否於日誌記錄當前 Span 上下文，預設為啟用。
    pub fn with_span(mut self, enabled: bool) -> Self {
        self.with_span = enabled;
        self
    }

    /// 新增允許輸出的日誌 Target 前綴，最多保留 32 個前綴。
    pub fn allow_target_prefix(mut self, prefix: &'static str) -> Self {
        if !prefix.is_empty()
            && !prefix.chars().any(char::is_whitespace)
            && self.target_prefixes.len() < 32
            && !self.target_prefixes.contains(&prefix)
        {
            self.target_prefixes.push(prefix);
        }
        self
    }
}

/// 診斷輸出無法啟動、寫入失敗或未能在期限內排空。
#[derive(Debug, thiserror::Error)]
#[error("診斷輸出無法安全完成")]
pub struct LogError;

impl FerrumError for LogError {
    fn metadata(&self) -> ErrorMetadata {
        ErrorMetadata::new(
            error_code!("observability.output_failed"),
            ErrorCategory::Unavailable,
            Retry::Never,
        )
    }
}

type Sender = mpsc::SyncSender<Vec<u8>>;

#[derive(Clone)]
struct Output {
    queue: Weak<Sender>,
    dropped: Arc<AtomicU64>,
}

struct Line {
    output: Output,
    bytes: Vec<u8>,
    oversized: bool,
}

impl<'a> MakeWriter<'a> for Output {
    type Writer = Line;
    fn make_writer(&'a self) -> Line {
        Line {
            output: self.clone(),
            bytes: Vec::with_capacity(256),
            oversized: false,
        }
    }
}

impl Write for Line {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > LINE_LIMIT.saturating_sub(self.bytes.len()) {
            self.oversized = true;
        } else if !self.oversized {
            self.bytes.extend_from_slice(buf);
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        let sent = !self.oversized
            && self
                .output
                .queue
                .upgrade()
                .is_some_and(|queue| queue.try_send(std::mem::take(&mut self.bytes)).is_ok());
        if !sent {
            self.output.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// 應用持有的輸出端。每筆最多 4 KiB，共用佇列最多 256 筆，超出即丟棄並計數。
pub struct LogGuard {
    queue: Option<Arc<Sender>>,
    dropped: Arc<AtomicU64>,
    done: Option<mpsc::Receiver<io::Result<()>>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl LogGuard {
    /// 回傳過大、佇列已滿或輸出端無法接收而丟棄的事件數。
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// 關閉輸出，最多等待一秒。寫入端失敗或逾時須由應用層回報。
    ///
    /// ```
    /// fn close(logs: ferrum_observability::LogGuard) -> Result<(), ferrum_observability::LogError> {
    ///     logs.flush()
    /// }
    /// ```
    pub fn flush(self) -> Result<(), LogError> {
        self.flush_with_timeout(Duration::from_secs(1))
    }

    /// 依指定期限關閉輸出並等待寫入執行緒完成。
    pub fn flush_with_timeout(mut self, timeout: Duration) -> Result<(), LogError> {
        self.finish(timeout)
    }

    fn finish(&mut self, timeout: Duration) -> Result<(), LogError> {
        drop(self.queue.take());
        let Some(done) = self.done.take() else {
            return Ok(());
        };
        let Some(worker) = self.worker.take() else {
            return Ok(());
        };
        done.recv_timeout(timeout)
            .map_err(|_| LogError)?
            .map_err(|_| LogError)?;
        worker.join().map_err(|_| LogError)
    }
}

impl Drop for LogGuard {
    fn drop(&mut self) {
        if self.queue.is_some() {
            let _ = self.finish(Duration::from_millis(200));
        }
    }
}

fn write_lines(lines: mpsc::Receiver<Vec<u8>>, sink: impl Write) -> io::Result<()> {
    let mut writer = io::BufWriter::with_capacity(16 * 1024, sink);
    while let Ok(bytes) = lines.recv() {
        writer.write_all(&bytes)?;
        while let Ok(next) = lines.try_recv() {
            writer.write_all(&next)?;
        }
        writer.flush()?;
    }
    writer.flush()
}

fn level_rank(level: &tracing::Level) -> u8 {
    match *level {
        tracing::Level::ERROR => 1,
        tracing::Level::WARN => 2,
        tracing::Level::INFO => 3,
        tracing::Level::DEBUG => 4,
        tracing::Level::TRACE => 5,
    }
}

fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

fn is_forbidden_field(name: &str) -> bool {
    FORBIDDEN_FIELDS
        .iter()
        .any(|word| contains_ignore_ascii_case(name, word))
}

#[cfg(test)]
fn subscriber(output: Output) -> impl tracing::Subscriber + Send + Sync {
    subscriber_with(output, LogOptions::default())
}

fn subscriber_with(output: Output, options: LogOptions) -> impl tracing::Subscriber + Send + Sync {
    let min_rank = level_rank(&options.min_level);
    let prefixes = options.target_prefixes;
    let layer = tracing_subscriber::fmt::layer()
        .json()
        .with_current_span(options.with_span)
        .with_span_list(false)
        .with_writer(output)
        .with_filter(filter_fn(move |metadata| {
            if metadata.target() == TARGET {
                return metadata.fields().iter().all(|field| {
                    matches!(
                        field.name(),
                        "event"
                            | "error_code"
                            | "request_id"
                            | "trace_id"
                            | "route_id"
                            | "status"
                            | "duration_us"
                    )
                });
            }
            level_rank(metadata.level()) <= min_rank
                && prefixes
                    .iter()
                    .any(|prefix| metadata.target().starts_with(prefix))
                && metadata
                    .fields()
                    .iter()
                    .all(|field| !is_forbidden_field(field.name()))
        }));
    tracing_subscriber::registry().with(layer)
}

/// 在應用啟動時安裝一次 JSON Lines 輸出。已安裝其他全域訂閱者時回傳錯誤。
///
/// ```
/// # fn main() -> Result<(), ferrum_observability::LogError> {
/// let logs = ferrum_observability::install()?;
/// ferrum_observability::event("service.started", None);
/// logs.flush()?;
/// # Ok(())
/// # }
/// ```
pub fn install() -> Result<LogGuard, LogError> {
    install_with(LogOptions::default())
}

/// 以自訂安全過濾選項於應用啟動時安裝一次 JSON Lines 輸出。
pub fn install_with(options: LogOptions) -> Result<LogGuard, LogError> {
    let (queue, lines) = mpsc::sync_channel(QUEUE_LIMIT);
    let queue = Arc::new(queue);
    let dropped = Arc::new(AtomicU64::new(0));
    let output = Output {
        queue: Arc::downgrade(&queue),
        dropped: Arc::clone(&dropped),
    };
    let (complete, done) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("ferrum-log".into())
        .spawn(move || {
            let _ = complete.send(write_lines(lines, io::stderr()));
        })
        .map_err(|_| LogError)?;
    let guard = LogGuard {
        queue: Some(queue),
        dropped,
        done: Some(done),
        worker: Some(worker),
    };
    if tracing::subscriber::set_global_default(subscriber_with(output, options)).is_err() {
        guard.flush()?;
        return Err(LogError);
    }
    Ok(guard)
}

/// 記錄靜態事件名稱與穩定錯誤碼，禁止傳入未受信任的外部內容。
pub fn event(name: &'static str, code: Option<ErrorCode>) {
    if let Some(code) = code {
        tracing::error!(target: TARGET,event=name,error_code=code.as_str());
    } else {
        tracing::info!(target: TARGET,event=name);
    }
}

/// 記錄一筆已完成的請求。只收集已登錄路由識別，不記錄 URL、標頭或內容。
pub fn request(ids: Identifiers, route: &'static str, status: u16, elapsed: Duration) {
    let micros = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
    let mut request_buf = [0u8; 36];
    let mut trace_buf = [0u8; 32];
    let request_id = ids.encode_request_id(&mut request_buf);
    let trace_id = ids.encode_trace_id(&mut trace_buf);
    tracing::info!(target: TARGET,event="http.request",request_id,trace_id,
        route_id=route,status,duration_us=micros);
}

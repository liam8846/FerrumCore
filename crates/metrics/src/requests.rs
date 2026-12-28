use crate::{Definition, Kind, Labels, MetricError, Registry};
use metrics::{Counter, Gauge, Histogram, Recorder, Unit};
use std::time::Duration;

#[cfg(test)]
mod tests;

const COUNT: &str = "ferrum_http_requests_total";
const IN_FLIGHT: &str = "ferrum_http_requests_in_flight";
const DURATION: &str = "ferrum_http_request_duration_seconds";
pub(crate) const BUCKETS_MS: &[u32] = &[
    1, 2, 5, 10, 25, 50, 100, 250, 500, 1000, 2500, 5000, 10000, 30000, 60000,
];
const COUNT_HELP: &str = "已結束的請求數，依 HTTP 狀態類別、取消及其他結果統計";
const ACTIVE_HELP: &str = "目前仍在處理的請求數";
const TIME_HELP: &str = "自進入請求處理至產生回應或取消的耗時，單位為秒";
const HTTP: [Definition; 3] = [
    Definition {
        name: COUNT,
        owner: "http",
        description: COUNT_HELP,
        kind: Kind::Count,
        labels: Labels::StatusClass,
        budget: 6,
    },
    Definition {
        name: IN_FLIGHT,
        owner: "http",
        description: ACTIVE_HELP,
        kind: Kind::InFlight,
        labels: Labels::None,
        budget: 1,
    },
    Definition {
        name: DURATION,
        owner: "http",
        description: TIME_HELP,
        kind: Kind::Seconds(BUCKETS_MS),
        labels: Labels::None,
        budget: 18,
    },
];

fn status_index(status: Option<u16>) -> usize {
    match status {
        Some(200..=299) => 0,
        Some(300..=399) => 1,
        Some(400..=499) => 2,
        Some(500..=599) => 3,
        None => 4,
        _ => 5,
    }
}

#[cfg(test)]
fn class(status: Option<u16>) -> &'static str {
    Labels::CLASSES
        .get(status_index(status))
        .copied()
        .unwrap_or("other")
}

/// 僅在應用組裝時註冊固定數量的控制代碼。記錄路徑不接收識別碼、網址或例外訊息。
pub struct Requests {
    counts: [Counter; 6],
    active: Gauge,
    duration: Histogram,
}

impl Requests {
    /// 本版 HTTP 指標清單，預留 25 條時間序列。
    pub const fn definitions() -> &'static [Definition] {
        &HTTP
    }

    /// 驗證後以指定記錄器建立一次共用計量。此操作不會安裝全域記錄器。
    ///
    /// ```
    /// # fn main()->Result<(),ferrum_metrics::MetricError>{
    /// let mut registry=ferrum_metrics::Registry::new(25)?;
    /// let requests=ferrum_metrics::Requests::bind(&mut registry,&metrics::NoopRecorder)?;
    /// requests.started();
    /// requests.finished(Some(204),std::time::Duration::from_millis(4));
    /// # Ok(())}
    /// ```
    pub fn bind(registry: &mut Registry, recorder: &dyn Recorder) -> Result<Self, MetricError> {
        registry.register(&HTTP)?;
        Ok(metrics::with_local_recorder(recorder, || {
            metrics::describe_counter!(COUNT, Unit::Count, COUNT_HELP);
            metrics::describe_gauge!(IN_FLIGHT, Unit::Count, ACTIVE_HELP);
            metrics::describe_histogram!(DURATION, Unit::Seconds, TIME_HELP);
            Self {
                counts: Labels::CLASSES.map(|name| metrics::counter!(COUNT,"status_class"=>name)),
                active: metrics::gauge!(IN_FLIGHT),
                duration: metrics::histogram!(DURATION),
            }
        }))
    }

    /// 記錄一次進入，包括之後在接收層遭拒絕的請求。傳輸層須保證結束與開始成對。
    pub fn started(&self) {
        self.active.increment(1.0);
    }

    /// 結束一次計量，未送出回應即被取消時傳入空值。
    pub fn finished(&self, status: Option<u16>, elapsed: Duration) {
        self.active.decrement(1.0);
        if let Some(count) = self.counts.get(status_index(status)) {
            count.increment(1);
        }
        self.duration.record(elapsed.as_secs_f64());
    }
}

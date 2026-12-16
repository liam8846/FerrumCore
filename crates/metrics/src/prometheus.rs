use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::{MetricError, Registry, Requests, requests::BUCKETS_MS};

#[cfg(test)]
mod tests;

/// 應用擁有的 Prometheus 記錄器。只提供行程內快照，不建立網路入口或常駐背景工作。
pub struct Prometheus {
    requests: Requests,
    handle: PrometheusHandle,
    observations: AtomicUsize,
}

impl Prometheus {
    /// 建立單一 HTTP 管線。使用固定分桶，最多每 256 筆彙整一次，避免等待首次輸出才回收樣本。
    ///
    /// ```
    /// # fn main()->Result<(),ferrum_metrics::MetricError>{
    /// let mut registry=ferrum_metrics::Registry::new(25)?;
    /// let output=ferrum_metrics::Prometheus::http(&mut registry)?;
    /// output.started();
    /// output.finished(None,std::time::Duration::from_millis(5));
    /// assert!(output.render().contains("cancelled"));
    /// # Ok(())}
    /// ```
    pub fn http(registry: &mut Registry) -> Result<Self, MetricError> {
        let bounds: Vec<_> = BUCKETS_MS.iter().map(|v| f64::from(*v) / 1000.0).collect();
        let recorder = PrometheusBuilder::new()
            .set_buckets(&bounds)
            .map_err(|_| MetricError::Invalid)?
            .build_recorder();
        let requests = Requests::bind(registry, &recorder)?;
        Ok(Self {
            requests,
            handle: recorder.handle(),
            observations: AtomicUsize::new(0),
        })
    }

    /// 起算一筆請求。
    pub fn started(&self) {
        self.requests.started();
    }

    /// 記錄回應或取消。固定間隔清理直方圖的暫存資料。
    pub fn finished(&self, status: Option<u16>, elapsed: Duration) {
        self.requests.finished(status, elapsed);
        if self.observations.fetch_add(1, Ordering::Relaxed) % 256 == 255 {
            self.handle.run_upkeep();
        }
    }

    /// 在授權輸出邊界取得累積的文字快照。呼叫者決定何處允許顯示。
    pub fn render(&self) -> String {
        self.handle.render()
    }
}

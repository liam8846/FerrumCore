# ferrumcore-metrics

有界指標契約與選配的 Prometheus 輸出。

在 FerrumCore 儲存庫根目錄執行 `cargo doc --locked --no-deps -p ferrumcore-metrics --open` 可查看 API 文件。

選配功能包括 `prometheus`。

## 使用範例

```rust
fn main() -> Result<(), ferrum_metrics::MetricError> {
    let mut registry = ferrum_metrics::Registry::new(64)?;
    registry.register(ferrum_metrics::Requests::definitions())?;
    assert!(registry.series() <= 64);
    Ok(())
}
```

## 授權

可選擇 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。

[FerrumCore 專案](https://github.com/liam8846/FerrumCore)

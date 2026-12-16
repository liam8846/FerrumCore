# ferrumcore-health

以最後觀測結果聚合健康快照，不在探針請求中執行外部 I/O。

在 FerrumCore 儲存庫根目錄執行 `cargo doc --locked --no-deps -p ferrumcore-health --open` 可查看 API 文件。

## 使用範例

```rust
fn main() {
    use ferrum_health::Health;
    use std::time::Instant;
    let mut health = Health::default();
    assert!(!health.snapshot(Instant::now()).ready());
    health.start();
    assert!(health.snapshot(Instant::now()).ready());
}
```

## 授權

可選擇 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。

[FerrumCore 專案](https://github.com/liam8846/FerrumCore)

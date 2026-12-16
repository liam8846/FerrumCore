# ferrumcore-config

純同步、無全域狀態的設定載入與快照驗證。

在 FerrumCore 儲存庫根目錄執行 `cargo doc --locked --no-deps -p ferrumcore-config --open` 可查看 API 文件。

## 使用範例

```rust
use ferrum_config::{Loader, Source};
fn main() -> Result<(), ferrum_config::ConfigError> {
    let settings = Loader::default()
        .toml(Source::DefaultFile, "[modules.example]\nenabled = true")?
        .load()?;
    assert_eq!(settings.enabled().count(), 1);
    Ok(())
}
```

## 授權

可選擇 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。

[FerrumCore 專案](https://github.com/liam8846/FerrumCore)

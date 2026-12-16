# ferrumcore-runtime

在發布世代前完成模組解析與準備，切換後等待舊工作結束。

在 FerrumCore 儲存庫根目錄執行 `cargo doc --locked --no-deps -p ferrumcore-runtime --open` 可查看 API 文件。

## 使用範例

```rust
use ferrum_runtime::{Registry, Selection};
fn main() -> Result<(), ferrum_runtime::RuntimeError> {
    assert!(
        Registry::default()
            .plan(&Selection::default())?
            .order()
            .is_empty()
    );
    Ok(())
}
```

## 授權

可選擇 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。

[FerrumCore 專案](https://github.com/liam8846/FerrumCore)

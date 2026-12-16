# ferrumcore-error

可獨立使用的錯誤契約。保留來源鏈供內部診斷，對外欄位由傳輸邊界另行篩選。

在 FerrumCore 儲存庫根目錄執行 `cargo doc --locked --no-deps -p ferrumcore-error --open` 可查看 API 文件。

## 使用範例

```rust
fn main() {
    use ferrum_error::{ErrorCategory, ErrorCode, FerrumError, Retry};

    if let Err(error) = ErrorCode::new("invalid") {
        assert_eq!(error.metadata().category(), ErrorCategory::Validation);
        assert_eq!(error.metadata().retry(), Retry::Never);
    }
}
```

## 授權

可選擇 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。

[FerrumCore 專案](https://github.com/liam8846/FerrumCore)

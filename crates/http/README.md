# ferrumcore-http

以不可變的設定與路由快照提供本機 HTTP 服務。

在 FerrumCore 儲存庫根目錄執行 `cargo doc --locked --no-deps -p ferrumcore-http --open` 可查看 API 文件。

## 使用範例

```rust
fn main() {
    use ferrum_http::Application;
    let app = Application::default();
    assert_eq!(app.module_count(), 0);
}
```

## 授權

可選擇 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。

[FerrumCore 專案](https://github.com/liam8846/FerrumCore)

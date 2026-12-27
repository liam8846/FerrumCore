# ferrumcore-runtime

在發布世代前完成模組解析與準備，切換後等待舊工作結束。

## 截止時間與阻塞工作

`Budget::prepare_before` 限制當次準備與發布。無變更的候選也須在期限內完成。發布在寫入鎖內再次核對截止時間，逾期先放下候選快照的參照，再反向回收準備好的實例。下一次準備不繼承前一次的絕對時間。

若上次發布已完成但排空被中斷，下一次重載先以 `Runtime::recover_until` 傳入本次準備的截止時間。回收使用父期限與已發布世代排空期限的較早者，保留目前服務。設定相同也須確認尚未逾期。

原有 `Runtime::shutdown` 依已發布世代的預算排空。若外層已有更早的截止時間，使用 `Runtime::shutdown_until`，僅以剩餘時間的一半等待租約主動結束，再發出取消。即使到期仍關閉准入、通知未釋放的租約並回報逾期。尚未完成的清理維持隔離，已成功停止的實例不重複停止。

阻塞操作須經 `Blocking`，每組可設定 1 至 32 個工作，額滿拒絕。呼叫者取消不提前釋放正在執行的工作。關閉時呼叫 `drain`，結果未明須先查證。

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

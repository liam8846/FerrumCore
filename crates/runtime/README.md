# ferrumcore-runtime

在發布世代前完成模組解析與準備，切換後等待舊工作結束。

## 截止時間與檔案邊界

`Budget::prepare_before` 限制當次準備與發布。無變更的候選也須在期限內完成。發布在寫入鎖內再次核對截止時間，逾期先放下候選快照的參照，再反向回收準備好的實例。下一次準備不繼承前一次的絕對時間。

若上次發布已完成但排空被中斷，下一次重載先以 `Runtime::recover_until` 傳入本次準備的截止時間。回收使用父期限與已發布世代排空期限的較早者，保留目前服務。設定相同也須確認尚未逾期。

原有 `Runtime::shutdown` 依已發布世代的預算排空。若外層已有更早的截止時間，使用 `Runtime::shutdown_until`，僅以剩餘時間的一半等待租約主動結束，再發出取消。即使到期仍關閉准入、通知未釋放的租約並回報逾期。尚未完成的清理維持隔離，已成功停止的實例不重複停止。

阻塞操作須經 `Blocking`，每組可設定 1 至 32 個工作，額滿拒絕。呼叫者取消不提前釋放正在執行的工作。關閉時呼叫 `drain`，結果未明須先查證。

`controlled-files` 預設關閉，由需要讀檔的 HTTP、PostgreSQL、Redis 驅動與 JWT 驗證器啟用。僅 Unix 使用 `rustix 1.1.7` 的檔案功能與標準庫支援。啟用後，`read_controlled` 在阻塞工作中逐層開啟路徑，拒絕父目錄跳轉、符號連結、空檔、特殊檔案與超限輸入。檔案上限 65,536 位元組，路徑最多 64 個元件，雙讀使用受保護的緩衝區。兩次內容或檔案資訊不穩定時整次拒絕。

Unix 使用目錄控制代碼與 `openat`、`NOFOLLOW`，核對裝置與 inode。Windows 限本機磁碟路徑，逐層拒絕重新解析點，用父目錄控制代碼阻止開啟途中改名或寫入。每次取得檔案控制代碼後都釋放直接父目錄，允許發布端於兩讀之間原子替換。更上層的目錄只在本次雙讀期間保留控制代碼，第二次開啟時核對絕對路徑及逐層屬性，重新開啟並檢查直接父目錄和檔案。不得跨請求保留路徑或內容快取。發布目錄應獨立，若檔案系統報告共用衝突，須確認狀態後再發布。兩次檔案內容、大小、建立與修改時間及屬性須相符，不以 Windows 檔案序號判斷身分。兩平台都要求維運管理整條路徑、工作目錄與掛載點的權限，拒絕其他帳號寫入。

應使用獨立目錄，先關閉並同步同目錄內的暫存檔再原子替換。Windows 正在走訪目錄時，競爭的改名操作可能取得分享違規。發布端須核對目前內容及生效世代後再決定下一步，禁止假設失敗後可以重送或改用直接覆寫。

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

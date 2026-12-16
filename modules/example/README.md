# ferrumcore-module-example

無外部服務相依的示範業務模組，作為新建 FerrumCore 業務模組的最小參考起點。

## 職責與公開操作

- `descriptor()`：回傳模組中繼資料（識別碼 `example`），供執行期註冊與相依解析驗證。
- `greet(name)` / `greet_with(prefix, name)`：執行名稱規則驗證（1 至 64 個文數字，允許單一空格）並產生問候訊息；拒絕無效或含控制字元輸入，錯誤訊息絕不回顯原始未受信任內容。
- `ExampleConfig`：模組選配自訂設定契約，支援可選的問候前綴驗證。
- `migrations()`（選配 Feature `migration`）：宣告 `ferrum_example` schema 與 `ferrum_example.greetings` 資料表之結構遷移計畫。

## 跨模組與生命週期說明

- **必要能力與提供者**：本模組無跨模組 Trait 需求，亦不發布事件。
- **選配 Cargo Feature**：
  - 預設（無 feature）：不引入遷移與資料庫依賴，可在無外部服務環境單獨建置與測試。
  - `migration`：啟用 `ferrumcore-migration` 以輸出模組結構遷移清單。
- **執行期設定**：於 `[modules.example]` 設定 `enabled = true` 啟用（預設為 `false`）。
- **熱重載行為**：屬純無狀態規則模組，停用或重載時不保留背景工作或連線資源。

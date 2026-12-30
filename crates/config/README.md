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

## HTTP 限流設定

| `[http]` 欄位 | 預設值 | 合法範圍 |
| --- | ---: | --- |
| `rate_limit_per_sec`、`rate_limit_burst` | 128、256 | 各 1 至 100,000 |
| `per_ip_rate_per_sec`、`per_ip_burst` | 16、32，分別受全域值限制 | 各 1 至對應全域值 |
| `per_ip_capacity` | 16,384 | 1 至 1,048,576 |
| `per_ip_idle_secs` | 300 | 1 至 86,400 秒 |
| `preflight_rate_per_sec`、`preflight_burst` | 64、128 | 各 1 至 100,000 |

環境變數沿用 `FERRUM__HTTP__` 加大寫欄位名稱，例如 `FERRUM__HTTP__PER_IP_BURST=20`。明確指定的來源上限若超過全域設定，合併後整批拒絕。`per_ip_capacity` 是每個程序保留的來源桶上限；新增來源會先回收同片閒置且補滿的桶，分片仍滿載時優先替換來源最多群組中額度已補滿且沒有待處理保留的桶，無合適候選時拒絕新桶。只有此欄位需要重啟，其他限流設定可熱重載。舊桶沿用餘額，下一次扣款時套用新上限。

## 授權

可選擇 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。

[FerrumCore 專案](https://github.com/liam8846/FerrumCore)

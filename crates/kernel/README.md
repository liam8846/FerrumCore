# ferrumcore-kernel

跨模組共用的最小型別與生命週期契約，實際的註冊與組裝由執行環境負責。

在 FerrumCore 儲存庫根目錄執行 `cargo doc --locked --no-deps -p ferrumcore-kernel --open` 可查看 API 文件。

## 使用範例

```rust
use ferrum_kernel::{CapabilityId, ModuleId, SourceIdentity};

fn main() -> Result<(), ferrum_kernel::KernelError> {
    let owner: ModuleId = "user".parse()?;
    let lookup: CapabilityId = "user.account_lookup".parse()?;
    assert_ne!(owner.as_str(), lookup.as_str());
    let source = SourceIdentity::new("2001:db8:1::1234".parse().expect("來源位址"));
    assert_eq!(source.address(), "2001:db8:1::".parse().expect("來源前綴"));
    Ok(())
}
```

## 授權

可選擇 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE)。

[FerrumCore 專案](https://github.com/liam8846/FerrumCore)

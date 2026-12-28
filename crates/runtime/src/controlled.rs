use crate::RuntimeError;
use secrecy::{ExposeSecret, ExposeSecretMut, SecretSlice};
use std::fs::{File, Metadata};
use std::io::Read;
use std::path::{Component, Path};
use std::time::Instant;

#[cfg(unix)]
#[path = "controlled/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "controlled/windows.rs"]
mod platform;

#[cfg(not(any(unix, windows)))]
mod platform {
    use super::*;

    pub(super) fn open(_: &Path) -> Result<Handle, RuntimeError> {
        Err(INVALID)
    }
}

#[cfg(test)]
mod tests;

const INVALID: RuntimeError = RuntimeError::InvalidSource;

struct Handle {
    file: File,
    #[cfg(windows)]
    parents: Vec<File>,
    #[cfg(windows)]
    pinned: std::path::PathBuf,
}

struct Observation {
    handle: Handle,
    before: Metadata,
    bytes: SecretSlice<u8>,
}

impl Observation {
    fn open(path: &Path, maximum: usize) -> Result<Self, RuntimeError> {
        let mut handle = platform::open(path)?;
        #[cfg(windows)]
        drop(handle.parents.pop().ok_or(INVALID)?);
        let (before, bytes) = Self::read(&mut handle.file, maximum)?;
        Ok(Self {
            handle,
            before,
            bytes,
        })
    }

    fn read(file: &mut File, maximum: usize) -> Result<(Metadata, SecretSlice<u8>), RuntimeError> {
        let before = file.metadata().map_err(|_| INVALID)?;
        let size = usize::try_from(before.len()).map_err(|_| INVALID)?;
        if !before.is_file() || size == 0 || size > maximum {
            return Err(INVALID);
        }
        let mut bytes = SecretSlice::from(vec![0u8; size]);
        file.read_exact(bytes.expose_secret_mut())
            .map_err(|_| INVALID)?;
        Self::validate(file, &before)?;
        Ok((before, bytes))
    }

    fn validate(file: &File, before: &Metadata) -> Result<(), RuntimeError> {
        let after = file.metadata().map_err(|_| INVALID)?;
        if !after.is_file() || !same(before, &after)? {
            return Err(INVALID);
        }
        Ok(())
    }

    fn confirm(self, path: &Path, maximum: usize) -> Result<SecretSlice<u8>, RuntimeError> {
        #[cfg(windows)]
        let mut next = platform::reopen(path, &self.handle)?;
        #[cfg(not(windows))]
        let mut next = platform::open(path)?.file;
        let (before, bytes) = Self::read(&mut next, maximum)?;
        Self::validate(&self.handle.file, &self.before)?;
        if !same(&self.before, &before)? || self.bytes.expose_secret() != bytes.expose_secret() {
            return Err(INVALID);
        }
        Ok(bytes)
    }
}

fn same(a: &Metadata, b: &Metadata) -> Result<bool, RuntimeError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if a.dev() != b.dev()
            || a.ino() != b.ino()
            || (a.ctime(), a.ctime_nsec()) != (b.ctime(), b.ctime_nsec())
        {
            return Ok(false);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if a.creation_time() != b.creation_time() || a.file_attributes() != b.file_attributes() {
            return Ok(false);
        }
    }
    Ok(a.len() == b.len()
        && a.modified().map_err(|_| INVALID)? == b.modified().map_err(|_| INVALID)?)
}

/// 在受限阻塞池內逐層開啟受控檔案並核對兩次觀察，拒絕連結、特殊檔案及不穩定輸入。
/// Windows 兩次讀取共用仍鎖定的父目錄鏈，重查其屬性並再次開啟末端檔案。Unix 兩次獨立逐層解析。
/// 上限為 1 至 65,536 位元組，檔案不得為空。路徑不得包含父目錄，最多 64 個元件。
/// 不取代目錄權限控管。維運端必須以同一目錄內的原子替換發布，禁止非管理者寫入。
/// 逾期拒絕交付結果，失敗只回報 [RuntimeError::InvalidSource]，不洩漏路徑或內容。
///
/// ```
/// # #[tokio::main(flavor="current_thread")]
/// # async fn main() -> Result<(), ferrum_runtime::RuntimeError> {
/// use ferrum_runtime::{Blocking, read_controlled};
/// use std::time::{Duration, Instant};
/// let pool = Blocking::new(1)?;
/// let end = Instant::now() + Duration::from_secs(2);
/// let result = pool.run(end, move || read_controlled(std::path::Path::new("../outside"), 512, end)).await?;
/// assert!(result.is_err());
/// pool.drain(end).await?;
/// # Ok(()) }
/// ```
pub fn read_controlled(
    path: &Path,
    maximum: usize,
    end: Instant,
) -> Result<SecretSlice<u8>, RuntimeError> {
    if Instant::now() >= end
        || !(1..=65_536).contains(&maximum)
        || path.as_os_str().len() > 4096
        || path.components().count() > 64
        || path.components().any(|v| v == Component::ParentDir)
        || path.file_name().is_none()
    {
        return Err(INVALID);
    }
    let first = Observation::open(path, maximum)?;
    if Instant::now() >= end {
        return Err(INVALID);
    }
    let result = first.confirm(path, maximum)?;
    if Instant::now() >= end {
        return Err(INVALID);
    }
    Ok(result)
}

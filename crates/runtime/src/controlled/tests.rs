use super::*;
use std::fs;
use std::io;
use std::path::PathBuf;

struct Folder(PathBuf);

fn read_controlled(path: &Path, limit: usize) -> Result<SecretSlice<u8>, RuntimeError> {
    super::read_controlled(
        path,
        limit,
        Instant::now() + std::time::Duration::from_secs(3),
    )
}

impl Folder {
    fn new(test: &str) -> io::Result<Self> {
        let dir = std::env::temp_dir().join(format!("ferrum-guard-{test}-{}", std::process::id()));
        fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).expect("清除本測試建立的隔離目錄");
    }
}

#[test]
fn only_bounded_regular_files_are_accepted() -> Result<(), Box<dyn std::error::Error>> {
    let temp = Folder::new("bounds")?;
    let file = temp.0.join("key");
    assert!(read_controlled(&temp.0, 8).is_err());
    fs::write(&file, b"")?;
    assert!(read_controlled(&file, 8).is_err());
    fs::write(&file, b"value")?;
    for limit in [0, 4, 65537, usize::MAX] {
        assert!(read_controlled(&file, limit).is_err());
    }
    assert!(super::read_controlled(&file, 5, Instant::now()).is_err());
    assert_eq!(read_controlled(&file, 5)?.expose_secret(), b"value");
    assert!(read_controlled(&temp.0.join("ok/../key"), 8).is_err());
    let staged = temp.0.join("pending");
    fs::write(&staged, b"other")?;
    fs::rename(&staged, &file)?;
    assert_eq!(read_controlled(&file, 5)?.expose_secret(), b"other");
    Ok(())
}

#[test]
fn same_length_substitution_between_opens_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let temp = Folder::new("replace")?;
    let file = temp.0.join("key");
    fs::write(&file, b"prior")?;
    let staged = temp.0.join("pending");
    fs::write(&staged, b"newer")?;
    let first = Observation::open(&file, 5)?;
    fs::rename(&staged, &file)?;
    assert!(first.confirm(&file, 5).is_err());
    assert_eq!(read_controlled(&file, 5)?.expose_secret(), b"newer");
    Ok(())
}

#[cfg(unix)]
#[test]
fn unix_openat_rejects_leaf_links_parent_swaps_and_fifos() -> Result<(), Box<dyn std::error::Error>>
{
    use std::os::unix::fs::symlink;
    let folder = Folder::new("links")?;
    let inner = folder.0.join("data");
    let swapped = folder.0.join("previous");
    let leaf = folder.0.join("leaf");
    let file = inner.join("active");
    fs::create_dir(&inner)?;
    fs::write(&file, b"safe")?;
    symlink(&file, &leaf)?;
    assert!(read_controlled(&leaf, 10).is_err());
    let first = Observation::open(&file, 10)?;
    fs::rename(&inner, &swapped)?;
    symlink(&swapped, &inner)?;
    assert!(read_controlled(&file, 10).is_err());
    assert!(first.confirm(&file, 10).is_err());
    fs::remove_file(&inner)?;
    fs::create_dir(&inner)?;
    fs::write(&file, b"safe")?;
    let second = Observation::open(&file, 10)?;
    fs::rename(&inner, folder.0.join("replacement"))?;
    fs::rename(&swapped, &inner)?;
    assert!(second.confirm(&file, 10).is_err());
    let fifo = folder.0.join("pipe");
    rustix::fs::mkfifoat(rustix::fs::CWD, &fifo, rustix::fs::Mode::RUSR)?;
    assert!(read_controlled(&fifo, 10).is_err());
    Ok(())
}

#[cfg(windows)]
#[test]
fn windows_pins_ancestors_rejects_reparse_points_and_device_names()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = Folder::new("reparse")?;
    let inner = folder.0.join("data");
    let alias = folder.0.join("junction");
    let file = inner.join("active");
    fs::create_dir(&inner)?;
    fs::write(&file, b"safe")?;
    let pinned = platform::open(&file)?;
    let failure = fs::rename(&inner, folder.0.join("changed")).expect_err("父目錄必須鎖定");
    assert!(matches!(failure.raw_os_error(), Some(5 | 32)));
    let sibling = folder.0.join("other");
    fs::create_dir(&sibling)?;
    fs::write(sibling.join("pending"), b"other")?;
    fs::rename(sibling.join("pending"), sibling.join("active"))?;
    assert_eq!(
        read_controlled(&sibling.join("active"), 5)?.expose_secret(),
        b"other"
    );
    drop(pinned);
    assert_eq!(read_controlled(&file, 10)?.expose_secret(), b"safe");
    fs::rename(&inner, folder.0.join("changed"))?;
    fs::rename(folder.0.join("changed"), &inner)?;
    let status = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "$ErrorActionPreference='Stop'; New-Item -ItemType Junction -Path $env:FC_LINK -Target $env:FC_TARGET | Out-Null"])
        .env("FC_LINK", &alias)
        .env("FC_TARGET", &inner)
        .status()?;
    assert!(status.success());
    assert!(read_controlled(&alias.join("active"), 10).is_err());
    assert!(read_controlled(&alias, 10).is_err());
    fs::remove_dir(&alias)?;
    for name in [
        "NUL",
        "aux.txt",
        "COM1",
        "LPT³",
        "active:stream",
        "active.",
        "active ",
    ] {
        assert!(read_controlled(&inner.join(name), 10).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn blocked_read_cannot_publish_after_cancellation_or_expiration()
-> Result<(), Box<dyn std::error::Error>> {
    use std::time::{Duration, Instant};
    let folder = Folder::new("cancel")?;
    let path = folder.0.join("sample");
    fs::write(&path, b"safe")?;
    let pool = crate::Blocking::new(1)?;
    let expired = path.clone();
    assert!(matches!(
        pool.run(Instant::now(), move || read_controlled(&expired, 10))
            .await,
        Err(RuntimeError::Timeout(..))
    ));
    let (arrived, wait) = tokio::sync::oneshot::channel();
    let (release, parked) = std::sync::mpsc::sync_channel(1);
    let deadline = Instant::now() + Duration::from_secs(4);
    {
        let read = pool.run(deadline, move || {
            let first = Observation::open(&path, 10)?;
            arrived.send(()).expect("第一筆觀察完成");
            parked
                .recv_timeout(Duration::from_secs(3))
                .expect("受限等待取消");
            first.confirm(&path, 10)
        });
        tokio::select! {
            reached = wait => reached?,
            done = read => assert!(done.is_ok(), "讀取必須受控"),
        }
    }
    assert!(matches!(
        pool.run(deadline, || ()).await,
        Err(RuntimeError::Capacity)
    ));
    release.send(())?;
    pool.drain(deadline).await?;
    Ok(())
}

#[cfg(windows)]
#[test]
fn windows_guards_ancestors_but_allows_atomic_publication_between_leaf_opens()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = Folder::new("both-opens")?;
    let inner = folder.0.join("data");
    let next = folder.0.join("moved");
    let file = inner.join("leaf/active");
    fs::create_dir_all(inner.join("leaf"))?;
    fs::write(&file, b"live")?;
    let first = Observation::open(&file, 4)?;
    let failure = fs::rename(&inner, &next).expect_err("雙讀完成前不可替換父目錄");
    assert!(matches!(failure.raw_os_error(), Some(5 | 32)));
    assert_eq!(first.confirm(&file, 4)?.expose_secret(), b"live");
    fs::rename(&inner, &next)?;
    let path = next.join("leaf/active");
    let staged = next.join("leaf/next");
    fs::write(&staged, b"stop")?;
    let first = Observation::open(&path, 4)?;
    fs::rename(&staged, &path)?;
    assert!(first.confirm(&path, 4).is_err());
    fs::rename(&next, &inner)?;
    assert_eq!(read_controlled(&file, 4)?.expose_secret(), b"stop");
    Ok(())
}

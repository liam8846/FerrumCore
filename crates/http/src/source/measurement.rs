//! 僅供隔離的 Release 量測程序使用。在兩次監看迴圈之間交接發布權，
//! 不介入通知、雙讀、驗證或快照切換。任何交接或證據寫入失敗均終止量測。

use super::{Duration, Input, Instant, ServerError, Service, sleep};
use std::{fs, io::Write};

pub(super) async fn rendezvous(input: &Input) -> Result<(), ServerError> {
    let end = Instant::now() + Duration::from_secs(5);
    let request = input.file.with_extension("arm");
    let idle = input.file.with_extension("idle");
    let by = end.into_std();
    let armed = input
        .jobs
        .run(by, move || {
            if !request.try_exists()? {
                return Ok(false);
            }
            if std::time::Instant::now() >= by {
                return Err(ServerError::Unstable);
            }
            fs::rename(request, idle)?;
            Ok(true)
        })
        .await??;
    if armed {
        loop {
            let path = input.file.with_extension("idle");
            if !input.jobs.run(by, move || path.try_exists()).await?? {
                break;
            }
            tokio::time::timeout_at(end, sleep(Duration::from_millis(5)))
                .await
                .map_err(|_| ServerError::Unstable)?;
        }
    }
    Ok(())
}

pub(super) async fn record(
    input: &Input,
    service: &Service,
    result: &Result<bool, ServerError>,
) -> Result<(), ServerError> {
    let end = Instant::now() + Duration::from_secs(5);
    let event = match result {
        Ok(false) => return Ok(()),
        Ok(true) => {
            let (generation, rate, burst) = service.published_limits()?;
            format!("{generation} {rate} {burst}\n")
        }
        Err(_) => "rejected\n".to_owned(),
    };
    let path = input.file.with_extension("observed");
    input
        .jobs
        .run(end.into_std(), move || {
            let mut file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)?;
            file.write_all(event.as_bytes())?;
            file.flush()?;
            Ok(())
        })
        .await?
}

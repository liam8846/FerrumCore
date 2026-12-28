use std::io::{self, BufRead, BufReader, Read, Write};

pub(super) struct Report {
    commands: Vec<String>,
    executed: Vec<bool>,
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "功能矩陣紀錄不完整、分片計畫不一致或命令重複執行",
    )
}

pub(super) fn read(input: impl Read, directory: &str, mut log: impl Write) -> io::Result<Report> {
    let mut report = Report {
        commands: Vec::new(),
        executed: Vec::new(),
    };
    let mut reader = BufReader::new(input);
    let mut line = Vec::new();
    let target = format!(" --target-dir {directory}");
    let mut total = None;
    loop {
        line.clear();
        if reader
            .by_ref()
            .take(1024 * 1024)
            .read_until(b'\n', &mut line)?
            == 0
        {
            break;
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end();
        let (command, executed) =
            if let Some(command) = text.strip_prefix("info: running `cargo check ") {
                (command, true)
            } else if let Some(command) = text.strip_prefix("info: skipping `cargo check ") {
                (command, false)
            } else {
                if !text.is_empty() {
                    log.write_all(&line)?;
                }
                continue;
            };
        let (command, position) = command.rsplit_once(" (").ok_or_else(invalid)?;
        let (index, count) = position
            .strip_suffix(')')
            .and_then(|s| s.split_once('/'))
            .ok_or_else(invalid)?;
        let count = count.parse::<usize>().map_err(|_| invalid())?;
        if index.parse::<usize>().ok() != Some(report.commands.len() + 1)
            || total.is_some_and(|n| n != count)
        {
            return Err(invalid());
        }
        total = Some(count);
        let (before, after) = command.split_once(&target).ok_or_else(invalid)?;
        report.commands.push(format!("{before}{after}"));
        report.executed.push(executed);
        if executed {
            log.write_all(&line)?;
        }
    }
    if total != Some(report.commands.len()) {
        return Err(invalid());
    }
    Ok(report)
}

pub(super) fn verify(reports: &[Report]) -> io::Result<usize> {
    let reference = reports.first().ok_or_else(invalid)?;
    let mut covered = vec![false; reference.commands.len()];
    for report in reports {
        if report.commands != reference.commands {
            return Err(invalid());
        }
        for (seen, executed) in covered.iter_mut().zip(&report.executed) {
            if *seen && *executed {
                return Err(invalid());
            }
            *seen |= executed;
        }
    }
    if !covered.iter().all(|seen| *seen) {
        return Err(invalid());
    }
    Ok(covered.len())
}

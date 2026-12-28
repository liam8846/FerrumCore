use serde_json::{Value, json};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::net::SocketAddr;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use super::{Result, wire::Client};

#[cfg(test)]
mod tests;

pub(super) const COUNT: usize = 1000;
pub(super) const WORKERS: usize = 4;
pub(super) const RATE: u32 = 100;
pub(super) const BURST: usize = 512;

struct Sample {
    index: usize,
    status: u16,
    scheduled_us: u128,
    elapsed_us: u128,
    timeout: bool,
}

pub(super) struct Load {
    samples: Vec<Sample>,
    time: Duration,
}

pub(super) fn run(address: SocketAddr) -> Result<Load> {
    let connections = (0..WORKERS)
        .map(|_| Client::open(address))
        .collect::<io::Result<Vec<_>>>()?;
    let start = Instant::now() + Duration::from_millis(40);
    let mut samples = thread::scope(|scope| -> Result<_> {
        let mut jobs = Vec::with_capacity(WORKERS);
        for (worker, connection) in connections.into_iter().enumerate() {
            jobs.push(
                thread::Builder::new()
                    .spawn_scoped(scope, move || send(connection, start, worker))?,
            );
        }
        let mut samples = Vec::with_capacity(COUNT);
        for job in jobs {
            samples.extend(job.join().map_err(|_| "量測工作失敗")??);
        }
        Ok(samples)
    })?;
    let time = start.elapsed();
    samples.sort_unstable_by_key(|sample| sample.index);
    Ok(Load { samples, time })
}

fn send(mut client: Client, start: Instant, worker: usize) -> Result<Vec<Sample>> {
    let mut samples = Vec::with_capacity(COUNT / WORKERS);
    for index in (worker..COUNT).step_by(WORKERS) {
        let scheduled = start + Duration::from_secs(1) / RATE * u32::try_from(index)?;
        thread::sleep(scheduled.saturating_duration_since(Instant::now()));
        let sent = Instant::now();
        let reply = client.greet();
        let done = Instant::now();
        let (status, timeout) = match reply {
            Ok(reply) => (reply.status, matches!(reply.status, 408 | 504)),
            Err(error) => (
                0,
                matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ),
            ),
        };
        samples.push(Sample {
            index,
            status,
            scheduled_us: done.duration_since(scheduled).as_micros(),
            elapsed_us: done.duration_since(sent).as_micros(),
            timeout,
        });
        if status == 0 {
            break;
        }
    }
    Ok(samples)
}

impl Load {
    pub(super) fn succeeded(&self) -> bool {
        self.samples.len() == COUNT && self.samples.iter().all(|s| s.status == 200)
    }

    pub(super) fn report(&self, path: &Path) -> Result<Value> {
        let mut writer = BufWriter::new(File::create_new(path.join("samples.csv"))?);
        writeln!(writer, "index,status,scheduled_us,request_us,timed_out")?;
        for sample in &self.samples {
            writeln!(
                writer,
                "{},{},{},{},{}",
                sample.index, sample.status, sample.scheduled_us, sample.elapsed_us, sample.timeout
            )?;
        }
        writer.flush()?;
        let good = || self.samples.iter().filter(|s| s.status == 200);
        let count = good().count();
        let rate = count as f64 / self.time.as_secs_f64();
        Ok(json!({
            "requests":self.samples.len(),"success":count,"seconds":self.time.as_secs_f64(),
            "success_per_second":rate,"errors":self.samples.len()-count,
            "timeouts":self.samples.iter().filter(|s|s.timeout).count(),
            "rejections":self.samples.iter().filter(|s|matches!(s.status,429|503)).count(),
            "scheduled_us":percentiles(good().map(|s|s.scheduled_us).collect()),
            "request_us":percentiles(good().map(|s|s.elapsed_us).collect())
        }))
    }
}

fn percentiles(mut times: Vec<u128>) -> Value {
    times.sort_unstable();
    let quantile = |per_mille: usize| {
        let rank = (times.len() * per_mille).div_ceil(1000);
        times.get(rank.saturating_sub(1)).copied()
    };
    json!({"p50":quantile(500),"p95":quantile(950),"p99":quantile(990),"p999":quantile(999)})
}

pub(super) fn overload(probe: &mut Client) -> Result<usize> {
    let mut rejected = 0;
    for _ in 0..BURST {
        let reply = probe.greet()?;
        if reply.status == 429 {
            rejected += 1;
        } else {
            reply.expect_ok()?;
        }
    }
    thread::sleep(Duration::from_millis(200));
    probe.greet()?.expect_ok()?;
    Ok(rejected)
}

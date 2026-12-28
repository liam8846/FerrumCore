use super::Step;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;

mod evidence;
#[cfg(test)]
mod tests;

pub(super) const WORKSPACE: Step = ("features", "workspace-matrix");
pub(super) const STANDARD: Step = ("standard-combinations", "standard-matrix");

#[derive(Clone, Copy)]
pub(super) enum Matrix {
    Workspace,
    Standard,
}

impl Matrix {
    pub(super) fn parse(command: &str) -> Option<Self> {
        match command {
            "workspace-matrix" => Some(Self::Workspace),
            "standard-matrix" => Some(Self::Standard),
            _ => None,
        }
    }

    pub(super) fn check(self, root: &Path) -> io::Result<bool> {
        let cpus = thread::available_parallelism().map_or(1, usize::from);
        let workers = self.workers(cpus)?;
        let jobs = (cpus / workers).max(1);
        writeln!(
            io::stderr(),
            "功能矩陣共 {workers} 個分片，每片最多 {jobs} 個建置工作"
        )?;
        let reports = thread::scope(|scope| {
            let mut handles = Vec::new();
            for index in 1..=workers {
                let shard = Shard {
                    matrix: self,
                    index,
                    workers,
                    jobs,
                };
                handles.push(thread::Builder::new().spawn_scoped(scope, move || shard.run(root))?);
            }
            handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .map_err(|_| io::Error::other("功能矩陣分片異常結束"))?
                })
                .collect::<io::Result<Vec<_>>>()
        })?;
        let total = evidence::verify(&reports)?;
        writeln!(io::stderr(), "功能矩陣 {total} 條編譯命令均執行一次")?;
        Ok(true)
    }

    fn workers(self, cpus: usize) -> io::Result<usize> {
        let maximum = match self {
            Self::Workspace => 2,
            Self::Standard => 4,
        };
        match std::env::var("FERRUM_MATRIX_WORKERS") {
            Ok(raw) => raw
                .parse::<usize>()
                .ok()
                .filter(|n| (1..=4).contains(n))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "FERRUM_MATRIX_WORKERS 須為 1 至 4",
                    )
                }),
            Err(std::env::VarError::NotPresent) => Ok((cpus / 2).clamp(1, maximum)),
            Err(_) => Err(io::ErrorKind::InvalidInput.into()),
        }
    }
}

struct Shard {
    matrix: Matrix,
    index: usize,
    workers: usize,
    jobs: usize,
}

impl Shard {
    fn directory(&self) -> String {
        let name = match self.matrix {
            Matrix::Workspace => "workspace",
            Matrix::Standard => "standard",
        };
        format!("target/matrix/{name}/{}", self.index)
    }

    fn command(&self, root: &Path) -> Command {
        let mut command = Command::new("cargo");
        command.current_dir(root).args(["hack", "check"]);
        if matches!(self.matrix, Matrix::Standard) {
            command.args(["--manifest-path", "templates/standard/Cargo.toml"]);
        }
        command.args(["--locked", "--workspace", "--feature-powerset"]);
        if matches!(self.matrix, Matrix::Workspace) {
            command.args(["--depth", "2"]);
        }
        command
            .args(["--all-targets", "--target-dir"])
            .arg(self.directory())
            .arg("--partition")
            .arg(format!("{}/{}", self.index, self.workers))
            .args(["--log-group", "none"])
            .env("CARGO_INCREMENTAL", "0")
            .env("CARGO_BUILD_JOBS", self.jobs.to_string())
            .env("CARGO_TERM_COLOR", "never");
        command
    }

    fn run(&self, root: &Path) -> io::Result<evidence::Report> {
        let mut child = self
            .command(root)
            .stdout(io::stderr())
            .stderr(Stdio::piped())
            .spawn()?;
        let report = child
            .stderr
            .take()
            .ok_or(io::ErrorKind::BrokenPipe)
            .map_err(io::Error::from)
            .and_then(|pipe| evidence::read(pipe, &self.directory(), io::stderr()));
        if !child.wait()?.success() {
            return Err(io::Error::other(format!(
                "功能矩陣第 {} 片編譯失敗",
                self.index
            )));
        }
        report
    }
}

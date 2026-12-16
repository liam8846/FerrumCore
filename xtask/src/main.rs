//! 工作區驗證命令列入口。
#![forbid(unsafe_code)]

fn main() -> std::io::Result<std::process::ExitCode> {
    xtask::run(std::env::args_os().skip(1))
}

//! 從標準輸入讀取一次性合成權杖，在本機驗證輪替與量測。
#![forbid(unsafe_code)]
use ferrum_jwt::Verifier;
use secrecy::SecretString;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

async fn load(path: &Path) -> Result<Verifier> {
    Ok(Verifier::load(path, Instant::now() + Duration::from_secs(2)).await?)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result {
    let root = std::env::args_os().nth(1).ok_or("缺少隔離目錄")?;
    let root = Path::new(&root);
    let mut input = String::new();
    io::stdin().take(131072).read_to_string(&mut input)?;
    let mut lines = input
        .lines()
        .map(|line| SecretString::from(line.to_owned()));
    let first = lines.next().ok_or("缺少第一把金鑰樣本")?;
    let second = lines.next().ok_or("缺少第二把金鑰樣本")?;
    let old = load(&root.join("old")).await?;
    let overlap = load(&root.join("both")).await?;
    let current = load(&root.join("new")).await?;
    assert!(load(&root.join("bad")).await.is_err());
    assert!(old.verify(&second).is_err());
    assert!(current.verify(&first).is_err());
    assert!(overlap.verify(&first).is_ok() && overlap.verify(&second).is_ok());
    assert!(old.verify(&first).is_ok());
    let mut rejected = 0;
    for token in lines {
        assert!(
            overlap.verify(&token).is_err(),
            "無效樣本 {rejected} 竟被接受"
        );
        rejected += 1;
    }
    assert!(rejected >= 20);
    writeln!(io::stdout().lock(), "PASS rotation rejected={rejected}")?;
    measure(&current, &second)
}

fn measure(verifier: &Verifier, token: &SecretString) -> Result {
    let mut samples = Vec::with_capacity(10000);
    for i in 0..10100 {
        let start = Instant::now();
        let identity = verifier.verify(token)?;
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(identity.subject(), "caller");
        assert!(identity.scopes().contains("orders.read"));
        if i >= 100 {
            samples.push(elapsed);
        }
    }
    samples.sort_unstable();
    let p = |q: usize| samples.get(q * 100 - 1).ok_or("缺少樣本");
    writeln!(
        io::stdout().lock(),
        "JWT n=10000 ns p50={} p95={} p99={}",
        p(50)?,
        p(95)?,
        p(99)?
    )?;
    Ok(())
}

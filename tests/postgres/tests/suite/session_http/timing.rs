use super::{Duration, Fixture, Result, SAFE, Server};
use std::time::Instant;

const CASES: [&str; 4] = [
    "timing.absent",
    "timing.wrong",
    "timing.disabled",
    "timing.cooling",
];

pub(super) async fn measure(fixture: &Fixture<'_>, server: &Server) -> Result {
    let mut admin = fixture.admin().await?;
    for name in CASES.into_iter().skip(1) {
        let created = sqlx::query(
            "INSERT INTO ferrum_auth.accounts (login,phc,disabled,blocked_until)
             SELECT $1,phc,$2,$3 FROM ferrum_auth.accounts WHERE login='test.identity'",
        )
        .bind(name)
        .bind(name == "timing.disabled")
        .bind((name == "timing.cooling").then_some(i64::MAX))
        .execute(&mut admin)
        .await?;
        assert_eq!(created.rows_affected(), 1);
    }
    let rounds = if cfg!(debug_assertions) { 1 } else { 200 };
    for parallel in [false, true] {
        let mut samples = CASES.map(|name| (name, Vec::with_capacity(rounds)));
        let window =
            crate::meter::Window::start(server.child.id().ok_or("測試程序未執行")?).await?;
        for round in 0..rounds {
            let reset = sqlx::query(
                "UPDATE ferrum_auth.accounts SET started=NULL,failures=0,blocked_until=NULL
                 WHERE login='timing.wrong'",
            )
            .execute(&mut admin)
            .await?;
            assert_eq!(reset.rows_affected(), 1);
            samples.rotate_left(1);
            for (pair, [(a, left), (b, right)]) in
                samples.as_chunks_mut::<2>().0.iter_mut().enumerate()
            {
                let client = (round % 16) * 4 + pair * 2 + 1;
                let first = sample(server, a, client);
                let second = sample(server, b, client + 1);
                let (x, y) = if parallel {
                    tokio::try_join!(first, second)?
                } else {
                    (first.await?, second.await?)
                };
                left.push(x);
                right.push(y);
            }
        }
        window
            .finish(&format!("timing.{parallel}"), rounds * CASES.len())
            .await?;
        if rounds >= 100 {
            for (name, values) in samples {
                super::super::report(&format!("{name} parallel={parallel}"), values);
            }
        }
    }
    Ok(())
}

async fn sample(server: &Server, name: &str, client: usize) -> Result<Duration> {
    let headers = format!("{SAFE}X-Forwarded-For: 198.51.100.{client}\r\n");
    let input = format!(r#"{{"username":"{name}","password":"synthetic-rejected-input"}}"#);
    let start = Instant::now();
    let response = server.request("login", "", &headers, &input).await?;
    let elapsed = start.elapsed();
    response.expect_status(401);
    assert!(response.body.contains("http.unauthorized"));
    assert!(!response.body.contains(name));
    Ok(elapsed)
}

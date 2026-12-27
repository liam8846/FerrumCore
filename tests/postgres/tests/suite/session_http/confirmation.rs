use super::*;
use sqlx::PgConnection;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::{Notify, watch};
use tokio::task::JoinSet;

pub(super) async fn check(fixture: &Fixture<'_>, program: &Path) -> Result {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let (hold, paused) = watch::channel(false);
    let lost = Arc::new(Notify::new());
    let mut tasks = JoinSet::new();
    let mut admin = fixture.admin().await?;
    let mut gate = Gate {
        admin: &mut admin,
        hold,
        lost: lost.clone(),
    };
    let run = async move {
        let server = start(fixture, port, program).await?;
        gate.exercise(&server).await?;
        assert!(!*gate.hold.borrow());
        drop(gate.hold);
        Result::<Server>::Ok(server)
    };
    tokio::pin!(run);
    let server = loop {
        tokio::select! {
            result = &mut run => break result?,
            socket = listener.accept(), if tasks.len() < 12 => {
                let (socket, _) = socket?;
                tasks.spawn(relay(socket, fixture.cluster.port, paused.clone(), lost.clone()));
            }
            Some(result) = tasks.join_next(), if !tasks.is_empty() => result??,
        }
    };
    drop(listener);
    while let Some(done) = tasks.join_next().await {
        done??;
    }
    server.stop().await
}

/// 只轉送本機 TLS 位元組。暫停期間若資料庫先關閉連線，丟棄尚未送達的確認。
async fn relay(
    mut app: TcpStream,
    port: u16,
    mut paused: watch::Receiver<bool>,
    lost: Arc<Notify>,
) -> std::io::Result<()> {
    let mut db = TcpStream::connect(("127.0.0.1", port)).await?;
    app.set_nodelay(true)?;
    db.set_nodelay(true)?;
    let (mut request, mut reply) = app.split();
    let (mut response, mut upstream) = db.split();
    let downstream = async {
        let mut pending = Vec::new();
        let mut buffer = [0; 8192];
        loop {
            tokio::select! {
                changed = paused.changed() => if changed.is_err() {
                    if !pending.is_empty() || *paused.borrow() {
                        return Err(std::io::Error::other("尚有未確認的回覆"));
                    }
                    break;
                },
                result = response.read(&mut buffer) => {
                    let count = result?;
                    if count == 0 {
                        if *paused.borrow() && !pending.is_empty() {
                            lost.notify_one();
                        }
                        break;
                    }
                    if pending.len() + count > 65536 {
                        return Err(std::io::Error::other("測試暫存超過上限"));
                    }
                    pending.extend_from_slice(buffer.get(..count).ok_or(std::io::ErrorKind::InvalidData)?);
                }
            }
            if !*paused.borrow() && !pending.is_empty() {
                reply.write_all(&pending).await?;
                pending.clear();
            }
        }
        Ok(())
    };
    tokio::select! {
        result = downstream => result,
        result = tokio::io::copy(&mut request,&mut upstream) => result.map(|_| ()),
    }
}

struct Gate<'a> {
    admin: &'a mut PgConnection,
    hold: watch::Sender<bool>,
    lost: Arc<Notify>,
}

impl Gate<'_> {
    async fn count(&mut self) -> Result<i64> {
        Ok(
            sqlx::query_scalar("SELECT count(*) FROM ferrum_auth.operations")
                .fetch_one(&mut *self.admin)
                .await?,
        )
    }

    async fn interrupt(&mut self) -> Result {
        let pid = loop {
            let pid = sqlx::query_scalar::<_, i32>(
                "SELECT pid FROM pg_stat_activity WHERE datname=current_database()
                 AND usename='ferrum_service' AND pg_backend_pid()=ANY(pg_blocking_pids(pid))
                 AND query='COMMIT'",
            )
            .fetch_optional(&mut *self.admin)
            .await?;
            if let Some(pid) = pid {
                break pid;
            }
            sleep(Duration::from_millis(5)).await;
        };
        self.hold.send(true)?;
        let unlocked: bool = sqlx::query_scalar("SELECT pg_advisory_unlock(12001)")
            .fetch_one(&mut *self.admin)
            .await?;
        assert!(unlocked);
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE pid=$1 AND state='idle' AND query='COMMIT')"
        ).bind(pid).fetch_one(&mut *self.admin).await? {
            sleep(Duration::from_millis(5)).await;
        }
        let closed: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1,1000)")
            .bind(pid)
            .fetch_one(&mut *self.admin)
            .await?;
        assert!(closed);
        self.lost.notified().await;
        self.hold.send(false)?;
        Ok(())
    }

    async fn lose(
        &mut self,
        request: impl Future<Output = Result<Response>>,
        writes_operation: bool,
    ) -> Result<Response> {
        let before = self.count().await?;
        sqlx::query("SELECT pg_advisory_lock(12001)")
            .execute(&mut *self.admin)
            .await?;
        let (reply, ()) = timeout(Duration::from_secs(8), async {
            tokio::try_join!(request, self.interrupt())
        })
        .await??;
        assert_eq!(self.count().await?, before + i64::from(writes_operation));
        Ok(reply)
    }

    async fn exercise(&mut self, server: &Server) -> Result {
        sqlx::query("CREATE FUNCTION ferrum_auth.wait_for_confirmation() RETURNS trigger LANGUAGE plpgsql AS
            $$ BEGIN PERFORM pg_advisory_xact_lock(12001); RETURN NEW; END; $$")
            .execute(&mut *self.admin).await?;
        sqlx::query("CREATE CONSTRAINT TRIGGER wait_for_confirmation AFTER INSERT ON ferrum_auth.operations
            DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION ferrum_auth.wait_for_confirmation()")
            .execute(&mut *self.admin).await?;
        let login = self.lose(server.sign_in(), true).await?;
        let old = login.credential()?;
        server.session("me", old).await?.expect_status(200);
        let renew = self.lose(server.session("renew", old), true).await?;
        let key = renew.credential()?;
        server.session("me", old).await?.expect_status(401);
        server.session("me", key).await?.expect_status(200);
        self.lose(server.session("logout", key), true)
            .await?
            .cleared();
        server.session("me", key).await?.expect_status(401);
        let one = server.sign_in().await?;
        let two = server.sign_in().await?;
        self.lose(server.session("logout-all", one.credential()?), true)
            .await?
            .cleared();
        for session in [&one, &two] {
            server
                .session("me", session.credential()?)
                .await?
                .expect_status(401);
        }
        sqlx::query("DROP TRIGGER wait_for_confirmation ON ferrum_auth.operations")
            .execute(&mut *self.admin)
            .await?;
        self.activity(server).await?;
        eprintln!("通過真實提交後遺失確認，登入、輪替、單一及全部撤銷、活動時間");
        Ok(())
    }

    async fn activity(&mut self, server: &Server) -> Result {
        let response = server.sign_in().await?;
        let key = response.credential()?;
        let id = sqlx::query_scalar::<_, i64>(
            "UPDATE ferrum_auth.sessions SET created=created-61000000,last_used=last_used-61000000
            WHERE id=(SELECT max(id) FROM ferrum_auth.sessions) RETURNING id",
        )
        .fetch_one(&mut *self.admin)
        .await?;
        sqlx::query("CREATE CONSTRAINT TRIGGER wait_for_activity AFTER UPDATE OF last_used ON ferrum_auth.sessions
            DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION ferrum_auth.wait_for_confirmation()")
            .execute(&mut *self.admin).await?;
        let result = self.lose(server.session("me", key), false).await?;
        result.expect_status(503);
        assert!(result.body.contains("auth.result_unknown"));
        let confirmed: bool = sqlx::query_scalar(
            "SELECT last_used-created>=60000000 FROM ferrum_auth.sessions WHERE id=$1",
        )
        .bind(id)
        .fetch_one(&mut *self.admin)
        .await?;
        assert!(confirmed);
        server.session("me", key).await?.expect_status(200);
        sqlx::query("DROP TRIGGER wait_for_activity ON ferrum_auth.sessions")
            .execute(&mut *self.admin)
            .await?;
        sqlx::query("DROP FUNCTION ferrum_auth.wait_for_confirmation()")
            .execute(&mut *self.admin)
            .await?;
        Ok(())
    }
}

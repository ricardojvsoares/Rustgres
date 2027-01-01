//! Stopping a statement when the server accepts the request and then says nothing.

mod common;

use common::{
    Output, TestDb,
    app::{App, HELD, Hold, form, running, sleeping, until},
    both, collect,
    importing::{NO_CONNECTION, begin, same},
    run, word,
};
use rustgres::{
    pg::{
        connect::ConnConfig,
        edit::{ApplyFail, EditSql},
        event::{Event, FailKind, PgFail, Tx},
        export::{Choices, Format},
        exports::{Order, Part},
        import::ImportFail,
        registry::{Limits, Registry},
        session::{Options, Parts, RowCells, Session},
    },
    store::SslMode,
};
use serde_json::json;
use std::{
    future::pending,
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy, copy_bidirectional},
    net::{TcpListener, TcpStream, UnixListener, lookup_host},
    sync::{Notify, mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet, yield_now},
    time::{sleep, timeout},
};

/// The numbers with which Postgres tells these requests from a login.
const CANCEL_REQUEST: u32 = 80_877_102;
const TLS_REQUEST: u32 = 80_877_103;

/// What Postgres runs while a query with a cursor works out its first rows.
const FIRST_ROWS: &str = "FETCH 10 ";

/// Ends by itself before a request that is late can stop it. Nothing has to be sent after it.
const ENDS: &str = "do 'begin perform held(); end'";

/// Longer than the limit of 10 seconds, and much shorter than the statements here.
const LATE: Duration = Duration::from_secs(20);

/// A table that takes a minute for each new row.
const SLOW_TABLE: &str = "
    create table t(a int);
    create function slow() returns trigger language plpgsql
        as $$ begin perform pg_sleep(60); return new; end $$;
    create trigger slow before insert on t for each row execute function slow();";

/// Stands between Rustgres and Postgres. It can accept connections without answering them, as a
/// server does that is frozen.
struct Between {
    /// Leads to the same database, through here.
    db: TestDb,
    /// How many of the next connections get no answer.
    silent: Arc<AtomicUsize>,
    /// How many of the next connections are held back until `let_go`.
    held: Arc<AtomicUsize>,
    go: Arc<Notify>,
    /// Tells that one of those has ended.
    through: Arc<Notify>,
    /// Goes up when the connections that are open now have to stand still, until `thaw`.
    frozen: watch::Sender<usize>,
    thawed: Arc<Notify>,
    /// Tells that something was sent on one of those.
    stuck: Arc<Notify>,
    /// What the silent ones asked for first.
    asked: Arc<Mutex<Vec<u32>>>,
}

impl Between {
    async fn new(mut db: TestDb, ssl_mode: SslMode) -> Between {
        let ConnConfig { host, port, .. } = db.config.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        db.config.host = "127.0.0.1".into();
        db.config.port = listener.local_addr().unwrap().port();
        db.config.ssl_mode = ssl_mode;
        let (silent, asked) = (Arc::new(AtomicUsize::new(0)), Arc::<Mutex<Vec<u32>>>::default());
        let (held, go) = (Arc::new(AtomicUsize::new(0)), Arc::new(Notify::new()));
        let between = Between {
            db,
            silent: silent.clone(),
            held: held.clone(),
            go: go.clone(),
            frozen: watch::Sender::new(0),
            through: Arc::default(),
            thawed: Arc::default(),
            stuck: Arc::default(),
            asked: asked.clone(),
        };
        let (freeze, stuck) = (between.frozen.clone(), between.stuck.clone());
        let (thawed, through) = (between.thawed.clone(), between.through.clone());
        tokio::spawn(async move {
            loop {
                let (mut from, _) = listener.accept().await.unwrap();
                let less = |left: usize| left.checked_sub(1);
                if silent.try_update(Ordering::SeqCst, Ordering::SeqCst, less).is_ok() {
                    let asked = asked.clone();
                    tokio::spawn(async move {
                        let _length = from.read_u32().await.unwrap();
                        let request = from.read_u32().await.unwrap();
                        asked.lock().unwrap().push(request);
                        // Keeps the connection open until the other side gives up.
                        let _ = from.read_to_end(&mut Vec::new()).await;
                    });
                    continue;
                }
                let wait = held.try_update(Ordering::SeqCst, Ordering::SeqCst, less).is_ok();
                let (host, go) = (host.clone(), go.clone());
                let (stuck, thawed) = (stuck.clone(), thawed.clone());
                let through = through.clone();
                let mut frozen = freeze.subscribe();
                tokio::spawn(async move {
                    if wait {
                        go.notified().await;
                    }
                    let mut to = TcpStream::connect((host.as_str(), port)).await.unwrap();
                    loop {
                        tokio::select! {
                            _ = copy_bidirectional(&mut from, &mut to) => {
                                if wait {
                                    through.notify_one();
                                }
                                return;
                            }
                            _ = frozen.changed() => {}
                        }
                        // Nothing means that it was closed.
                        if !matches!(from.peek(&mut [0]).await, Ok(1)) {
                            return;
                        }
                        stuck.notify_one();
                        thawed.notified().await;
                    }
                });
            }
        });
        between
    }

    async fn session(&self) -> Arc<Session> {
        self.db.session().await
    }

    fn be_silent(&self, connections: usize) {
        self.silent.store(connections, Ordering::SeqCst);
    }

    fn asked(&self) -> Vec<u32> {
        self.asked.lock().unwrap().clone()
    }

    /// Holds back the next connection, as a slow way does.
    fn hold(&self) {
        self.held.store(1, Ordering::SeqCst);
    }

    /// Waits until the connection that is to be held back has come.
    async fn until_asked(&self) {
        while self.held.load(Ordering::SeqCst) > 0 {
            sleep(Duration::from_millis(5)).await;
        }
    }

    /// Nothing arrives any more from the connections that are open now.
    fn freeze(&self) {
        self.frozen.send_modify(|times| *times += 1);
    }

    fn thaw(&self) {
        self.thawed.notify_one();
    }

    fn let_go(&self) {
        self.go.notify_one();
    }

    /// Stops a statement that calls `held()`, and ends before the request is there. Returns what the
    /// statement sent, and how the request ends, for which nobody has waited yet.
    async fn stop_late(
        &self,
        session: &Arc<Session>,
        script: &'static str,
    ) -> (Output, JoinHandle<Result<(), PgFail>>) {
        let hold = Hold::new(&self.db).await;
        let events = start(session, script, Options::default());
        hold.until_reached().await;
        self.hold();
        let session = session.clone();
        let stopped = tokio::spawn(async move { session.cancel().await });
        self.until_asked().await;
        hold.release().await;
        (ended(events).await.ok(), stopped)
    }
}

/// Leads to the same database, but after `before` messages `from`, the next one becomes `to`. This is
/// how a stop hits exactly that message, which is a matter of luck otherwise.
async fn instead(mut db: TestDb, mut before: usize, from: &'static [u8], to: Vec<u8>) -> TestDb {
    let ConnConfig { host, port, .. } = db.config.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    db.config.host = "127.0.0.1".into();
    db.config.port = listener.local_addr().unwrap().port();
    db.config.ssl_mode = SslMode::Disable;
    tokio::spawn(async move {
        let (client, _) = listener.accept().await.unwrap();
        let server = TcpStream::connect((host.as_str(), port)).await.unwrap();
        // The other connections are requests to stop.
        pass_on(listener, (host, port));
        let (mut asks, mut hears) = client.into_split();
        let (mut answers, mut gets) = server.into_split();
        tokio::spawn(async move { copy(&mut answers, &mut hears).await });
        let (mut part, mut to) = (vec![0; 64 * 1024], Some(to));
        while let Ok(length @ 1..) = asks.read(&mut part).await {
            let part = &part[..length];
            let found = part.windows(from.len()).position(|bytes| bytes == from);
            let is_next = found.is_some() && before == 0;
            before = before.saturating_sub(usize::from(found.is_some()));
            match found.filter(|_| is_next).and_then(|at| Some((at, to.take()?))) {
                Some((at, to)) => {
                    let rest = &part[at + from.len()..];
                    gets.write_all(&[&part[..at], &to, rest].concat()).await.unwrap();
                }
                None => gets.write_all(part).await.unwrap(),
            }
        }
    });
    db
}

/// `COMMIT` that is stopped after Postgres has read it, and before it has begun to commit.
async fn without_commit(db: TestDb) -> TestDb {
    db.client().await.batch_execute(HELD).await.unwrap();
    let stopped = b"do 'begin perform held(); raise query_canceled; end'\0";
    let length = u32::try_from(4 + stopped.len()).unwrap().to_be_bytes();
    instead(db, 0, b"Q\0\0\0\x0bCOMMIT\0", [b"Q", &length[..], stopped].concat()).await
}

/// Starts a script whose events nobody reads yet.
fn start(session: &Arc<Session>, script: &'static str, options: Options) -> mpsc::Receiver<Event> {
    let (out, events) = mpsc::channel(64);
    let session = session.clone();
    tokio::spawn(async move { session.run(script, options, out).await });
    events
}

/// The client library tells Postgres by itself that it needs a statement no more, which can come
/// after the end of a run. Everything goes in order, so nothing is left to come after this.
async fn be_quiet(session: &Session, out: &Output) {
    let columns = out.all("columns");
    if let Some(result) = columns.last().and_then(|event| event["resultId"].as_u64()) {
        session.count(result).await.unwrap();
    }
}

/// Everything that the script sends, up to its end.
async fn ended(mut events: mpsc::Receiver<Event>) -> Output {
    let mut values = Vec::new();
    while let Some(event) = events.recv().await {
        values.push(serde_json::from_slice(&event.to_line()).unwrap());
    }
    Output::new(values)
}

/// How the script ended.
async fn failure(mut events: mpsc::Receiver<Event>) -> (FailKind, String) {
    while let Some(event) = events.recv().await {
        if let Event::Failed { error, .. } = event {
            return (error.kind, error.message);
        }
    }
    panic!("it did not fail");
}

#[tokio::test]
async fn a_stop_without_an_answer_ends() {
    both(|db| async move {
        let between = Between::new(db.clone(), SslMode::Prefer).await;
        let s = between.session().await;
        let events = start(&s, "select pg_sleep(60)", Options::default());
        until(&db.client().await, &running(FIRST_ROWS)).await;

        between.be_silent(usize::MAX);
        let started = Instant::now();
        let stopped = timeout(LATE, s.cancel()).await.expect("the request must end");
        let fail = stopped.unwrap_err();
        assert_eq!(fail.kind, FailKind::Connection);
        let address = format!("127.0.0.1:{}", between.db.config.port);
        assert_eq!(fail.message, format!("{address} did not answer in 10 seconds."));
        assert!(started.elapsed() > Duration::from_secs(9), "{:?}", started.elapsed());

        // The statement is stopped as soon as the server answers again.
        between.be_silent(0);
        let (kind, message) = timeout(LATE, failure(events)).await.expect("it must be stopped");
        assert_eq!((kind, message.as_str()), (FailKind::Cancelled, "The statement was cancelled."));
        run(&s, "select 1").await.ok();
    })
    .await;
}

#[tokio::test]
async fn a_stop_without_an_answer_is_asked_again() {
    both(|db| async move {
        let between = Between::new(db, SslMode::Prefer).await;
        let s = between.session().await;
        between.be_silent(1);
        let options = Options { timeout_ms: Some(100), ..Options::default() };
        let events = start(&s, "select pg_sleep(60)", options);
        let (_, message) = timeout(LATE, failure(events)).await.expect("it must be stopped");
        assert_eq!(message, "Stopped after 0.1 s, the time limit in Settings.");
        assert_eq!(between.asked(), [TLS_REQUEST]);
        run(&s, "select 1").await.ok();
    })
    .await;
}

#[tokio::test]
async fn a_tab_can_be_used_after_a_stop_without_an_answer() {
    both(|db| async move {
        let between = Between::new(db.clone(), SslMode::Prefer).await;
        let s = between.session().await;
        let events = start(&s, "select pg_sleep(3)", Options::default());
        until(&db.client().await, &running(FIRST_ROWS)).await;
        between.be_silent(usize::MAX);
        // The browser has gone, so the tab stops the statement by itself.
        drop(events);
        let next = timeout(LATE, run(&s, "select 1")).await.expect("the tab must be free again");
        next.ok();
        assert_eq!(between.asked(), [TLS_REQUEST]);
    })
    .await;
}

/// Postgres stops whatever runs when the request arrives, not what ran when it was sent.
#[tokio::test]
async fn a_request_that_is_late_does_not_stop_the_next_statement() {
    both(|db| async move {
        for ssl_mode in [SslMode::Disable, SslMode::Prefer] {
            let between = Between::new(db.clone(), ssl_mode).await;
            let s = between.session().await;
            let (_, stopped) = between.stop_late(&s, ENDS).await;
            let (out, ()) = tokio::join!(run(&s, "select pg_sleep(1)"), async {
                sleep(Duration::from_millis(500)).await;
                between.let_go();
            });
            out.ok();
            stopped.await.unwrap().unwrap();
        }
    })
    .await;
}

/// The next statement waits for the request, and that can be stopped too.
#[tokio::test]
async fn waiting_for_a_late_request_can_end_early() {
    both(|db| async move {
        let between = Between::new(db.clone(), SslMode::Disable).await;
        let s = between.session().await;
        let began = Instant::now();
        let (_, first) = between.stop_late(&s, ENDS).await;

        let limit = Options { timeout_ms: Some(300), ..Options::default() };
        let (_, message) = failure(start(&s, "create table a()", limit)).await;
        assert_eq!(message, "Stopped after 0.3 s, the time limit in Settings.");

        // The browser goes, and the tab is free at once.
        let mut events = start(&s, "create table b()", Options::default());
        assert!(matches!(events.recv().await, Some(Event::Statement { .. })));
        drop(events);
        let mut events = start(&s, "create table c()", Options::default());
        assert!(matches!(events.recv().await, Some(Event::Statement { .. })));
        // This press waits for the first request, not for one more.
        let second = tokio::spawn({
            let s = s.clone();
            async move { s.cancel().await }
        });
        let (kind, message) = failure(events).await;
        assert_eq!(kind, FailKind::Cancelled);
        assert_eq!(message, "Cancelled before this statement ran.");
        assert!(began.elapsed() < Duration::from_secs(5), "{:?}", began.elapsed());

        for stopped in [first, second] {
            assert_eq!(stopped.await.unwrap().unwrap_err().kind, FailKind::Connection);
        }
        assert!(began.elapsed() < Duration::from_secs(15), "{:?}", began.elapsed());
        between.let_go();
        let made = "select from pg_class where relname in ('a', 'b', 'c')";
        assert_eq!(db.client().await.query(made, &[]).await.unwrap().len(), 0);
    })
    .await;
}

const REFUSED: &str = "Postgres has not confirmed yet that it got the request to stop, which could \
                       still stop this statement. The transaction is still open. Try again in a \
                       moment, or roll back to give it up.";

#[tokio::test]
async fn an_open_transaction_is_kept_until_the_request_is_confirmed() {
    both(|db| async move {
        let between = Between::new(db.clone(), SslMode::Disable).await;
        let s = between.session().await;
        run(&s, "begin; create table kept(a int); insert into kept values (1)").await.ok();
        let script = "select g from generate_series(1, 600) g, held()";
        let (out, stopped) = between.stop_late(&s, script).await;
        let result = out.one("columns")["resultId"].as_u64().unwrap();
        stopped.await.unwrap().unwrap_err();

        for script in ["insert into kept values (2)", "commit", "rollback to savepoint a"] {
            let out = run(&s, script).await;
            let error = &out.one("failed")["error"];
            assert_eq!((&error["kind"], &error["message"]), (&json!("rejected"), &json!(REFUSED)));
            assert_eq!(out.one("tx")["state"], "open");
        }
        let page = collect(|out| s.rows(result, 500, out)).await;
        assert_eq!(page.one("failed")["error"]["message"], REFUSED);
        let cells = [RowCells { row: 0, columns: vec![0] }];
        assert_eq!(s.cells(result, &cells).await.unwrap_err().message, REFUSED);
        let choices = Choices { format: Format::Csv, table: None, harmless_formulas: false };
        let part = Some(Part { first: 1, rows: 1, columns: vec![0] });
        let order = Order { result_id: result, name: "t".into(), choices, part };
        assert_eq!(s.prepare_export(order).await.unwrap_err().message, REFUSED);
        assert_eq!(s.tx(), Tx::Open);

        between.let_go();
        between.through.notified().await;
        sleep(Duration::from_secs(1)).await;
        // The result is still open too.
        assert_eq!(collect(|out| s.rows(result, 500, out)).await.ok().rows().len(), 100);
        run(&s, "commit").await.ok();
        let kept = db.client().await.query("select from kept", &[]).await.unwrap();
        assert_eq!(kept.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_rollback_in_doubt_closes_the_connection() {
    both(|db| async move {
        let between = Between::new(db.clone(), SslMode::Disable).await;
        let registry = Registry::new(Limits::default());
        let s = registry.get_or_open("t", "shop", &between.db.config).await.unwrap();
        run(&s, "begin; create table undone()").await.ok();
        between.stop_late(&s, ENDS).await.1.await.unwrap().unwrap_err();
        let out = run(&s, "rollback").await.ok();
        let message = "Postgres did not confirm that it got the request to stop. It could still \
                       stop a later statement, so this tab's connection was closed, which rolled \
                       the transaction back. Try again to get a new one.";
        assert_eq!(out.one("notice")["message"], message);
        assert_eq!(out.one("tx")["state"], "auto");
        assert!(s.is_lost());

        // The user knows, so the next statement just runs.
        let s = registry.get_or_open("t", "shop", &between.db.config).await.unwrap();
        let out = run(&s, "select to_regclass('undone')").await.ok();
        assert_eq!(out.rows(), [&json!([null])]);
    })
    .await;
}

/// Its transaction would keep the locks for as long as the tab is open.
#[tokio::test]
async fn an_unused_result_in_doubt_keeps_no_locks() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int); set lock_timeout = '5s'").await.unwrap();
        let between = Between::new(db.clone(), SslMode::Disable).await;
        let s = between.session().await;
        let script = "select g from generate_series(1, 600) g left join t on true, held()";
        let (_, stopped) = between.stop_late(&s, script).await;
        // It cannot be closed yet, and may still turn out to be in order.
        s.close_idle_cursor(Duration::ZERO).await;
        assert!(!s.is_lost());
        stopped.await.unwrap().unwrap_err();
        s.close_idle_cursor(Duration::from_secs(300)).await;
        assert!(!s.is_lost());
        s.close_idle_cursor(Duration::ZERO).await;
        client.batch_execute("drop table t").await.unwrap();

        // What the user has begun is not given up.
        let s = between.session().await;
        run(&s, "begin; create table kept()").await.ok();
        let (_, stopped) =
            between.stop_late(&s, "select g from generate_series(1, 600) g, held()").await;
        stopped.await.unwrap().unwrap_err();
        s.close_idle_cursor(Duration::ZERO).await;
        assert_eq!((s.is_lost(), s.tx()), (false, Tx::Open));
    })
    .await;
}

/// Postgres ends the transaction only when it has begun to commit.
#[tokio::test]
async fn a_commit_that_is_stopped_early_leaves_no_transaction() {
    both(|db| async move {
        let s = without_commit(db.clone()).await.session().await;
        let out = run(&s, "begin; create table never(); COMMIT").await;
        assert_eq!(out.one("failed")["error"]["sqlstate"], "57014");
        assert_eq!(
            out.one("failed")["error"]["message"],
            "query_canceled. The transaction was rolled back."
        );
        assert_eq!(out.one("tx")["state"], "auto");
        let out = run(&s, "select to_regclass('never')").await.ok();
        assert_eq!(out.rows(), [&json!([null])]);

        // Here it ends by itself, so nothing is left to roll back, which Postgres would warn about.
        let script = "create table t(a int unique deferrable initially deferred);
            begin; insert into t values (1), (1); commit";
        assert_eq!(run(&s, script).await.one("failed")["error"]["sqlstate"], "23505");
        assert_eq!(run(&s, "select 1").await.ok().all("notice"), [&json!(null); 0]);

        // Without a transaction there is none to speak of.
        let s = without_commit(db).await.session().await;
        let out = run(&s, "COMMIT").await;
        assert_eq!(out.one("failed")["error"]["message"], "query_canceled");
    })
    .await;
}

/// Deferred triggers run when the user commits, and say something. Those of 2 also fail.
const TOLD: &str = "create table kept(a int);
    create function told() returns trigger language plpgsql as $$ begin
        perform held();
        raise notice 'told';
        if new.a = 2 then raise 'no'; end if;
        return null;
    end $$;
    create constraint trigger told after insert on kept deferrable initially deferred
        for each row when (new.a < 3) execute function told()";

#[tokio::test]
async fn a_stopped_commit_says_that_the_transaction_was_rolled_back() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(TOLD).await.unwrap();
        let s = db.session().await;
        let hold = Hold::new(&db).await;
        let (out, ()) =
            tokio::join!(run(&s, "begin; insert into kept values (1); commit"), async {
                hold.until_reached().await;
                s.cancel().await.unwrap();
            });
        assert_eq!(
            out.one("failed")["error"]["message"],
            "The statement was cancelled. The transaction was rolled back."
        );
        assert_eq!(out.one("tx")["state"], "auto");
        let out = run(&s, "select count(*)::int from kept").await.ok();
        assert_eq!(out.rows(), [&json!(["0"])]);
    })
    .await;
}

/// The page is loaded again while Postgres commits, so nobody hears what the commit has to say.
#[tokio::test]
async fn a_commit_without_a_reader_ends_the_transaction() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(TOLD).await.unwrap();
        let s = db.session().await;
        for (script, saved) in [
            ("begin; insert into kept values (1); commit", 1_i64),
            ("begin; insert into kept values (2); commit", 0),
        ] {
            let hold = Hold::new(&db).await;
            let events = start(&s, script, Options::default());
            hold.until_reached().await;
            drop(events);
            hold.release().await;
            // A tab that still says "Transaction open" would save this at once.
            let out = run(&s, "insert into kept values (3)").await.ok();
            assert_eq!(out.one("tx")["state"], "auto", "{script}");
            let sql = "select count(*) from kept where a < 3";
            let kept: i64 = client.query_one(sql, &[]).await.unwrap().get(0);
            assert_eq!(kept, saved, "{script}");
            client.batch_execute("truncate kept").await.unwrap();
        }
    })
    .await;
}

/// The same for a query with side effects, which Rustgres commits by itself.
#[tokio::test]
async fn side_effects_whose_commit_is_stopped_leave_no_transaction() {
    both(|db| async move {
        let made = "create table t(a int); create function writes() returns int language sql
            as 'insert into t values (1) returning a'";
        db.client().await.batch_execute(made).await.unwrap();
        let s = without_commit(db.clone()).await.session().await;
        let out = run(&s, "select writes()").await;
        assert_eq!(out.one("failed")["error"]["sqlstate"], "57014");
        assert_eq!(out.one("tx")["state"], "auto");
        let out = run(&s, "select count(*)::int from t").await.ok();
        assert_eq!(out.rows(), [&json!(["0"])]);

        // The browser goes away meanwhile.
        let s = without_commit(db.clone()).await.session().await;
        let hold = Hold::new(&db).await;
        let events = start(&s, "select writes()", Options::default());
        hold.until_reached().await;
        drop(events);
        hold.release().await;
        run(&s, "select 1").await.ok();
    })
    .await;
}

/// They are committed before their rows are read. Who only hears of a stop runs them again.
#[tokio::test]
async fn a_stop_after_side_effects_were_saved_says_so() {
    both(|db| async move {
        let client = db.client().await;
        let made = "create table t(a int); create function writes() returns int language sql
            as 'insert into t values (1) returning a'";
        client.batch_execute(made).await.unwrap();
        // The first rows take so long that the stop hits their reading.
        let fetch = b"Q\0\0\0\x1dFETCH 10 FROM rustgres_c\0";
        let slow = b"Q\0\0\0\x18select pg_sleep(60)\0".to_vec();
        for (script, told) in [
            ("select writes()", "The statement was cancelled. Its changes were saved."),
            ("select 1", "The statement was cancelled."),
        ] {
            let s = instead(db.clone(), 0, fetch, slow.clone()).await.session().await;
            let (out, ()) = tokio::join!(run(&s, script), async {
                until(&client, &sleeping(1)).await;
                s.cancel().await.unwrap();
            });
            let error = &out.one("failed")["error"];
            assert_eq!(error["message"], told);
            assert_eq!((&error["kind"], s.tx()), (&json!("cancelled"), Tx::Auto));
        }
        let s = db.session().await;
        let out = run(&s, "select count(*)::int from t").await.ok();
        assert_eq!(out.rows(), [&json!(["1"])]);
    })
    .await;
}

/// It is asked before the statement itself, and makes that fail too.
#[tokio::test]
async fn a_stop_that_hits_the_look_at_the_settings_is_told_as_one() {
    both(|db| async move {
        let made = "create function stop() returns text language plpgsql
            as 'begin raise query_canceled; end'";
        db.client().await.batch_execute(made).await.unwrap();
        let setting = b"SHOW extra_float_digits";
        let stop = b"SELECT public.stop()   ".to_vec();
        let s = instead(db.clone(), 0, setting, stop.clone()).await.session().await;
        let out = run(&s, "select 1").await;
        assert_eq!(out.one("failed")["error"]["sqlstate"], "57014");
        run(&s, "select 1").await.ok();

        // An export looks at them again, in the transaction of its result.
        let s = instead(db, 1, setting, stop).await.session().await;
        let script = "begin; select 1.5::float8 from generate_series(1, 600)";
        let result_id = run(&s, script).await.ok().one("columns")["resultId"].as_u64().unwrap();
        let choices = Choices { format: Format::Csv, table: None, harmless_formulas: false };
        let order = Order { result_id, name: "t".into(), choices, part: None };
        let failed = s.prepare_export(order).await.unwrap_err();
        assert_eq!((failed.sqlstate.as_deref(), s.tx()), (Some("57014"), Tx::Failed));
    })
    .await;
}

/// The first request gets no answer. Counting does not ask again by itself.
#[tokio::test]
async fn the_end_of_a_session_asks_again_to_stop() {
    both(|db| async move {
        let between = Between::new(db.clone(), SslMode::Disable).await;
        let s = between.session().await;
        let slow =
            "select g, case when g > 550 then pg_sleep(1) end from generate_series(1, 600) g";
        let id = run(&s, slow).await.ok().one("columns")["resultId"].as_u64().unwrap();
        let counting = s.clone();
        let count = tokio::spawn(async move { counting.count(id).await });
        until(&db.client().await, &sleeping(1)).await;
        between.be_silent(1);
        timeout(LATE, s.end("ENDED")).await.expect("it must end");
        assert_eq!(count.await.unwrap().unwrap_err().kind, FailKind::Cancelled);
    })
    .await;
}

#[tokio::test]
async fn a_session_that_has_ended_has_no_transaction() {
    both(|db| async move {
        let client = db.client().await;
        let slow =
            "select g, case when g > 550 then pg_sleep(60) end from generate_series(1, 600) g";
        let refinement = || serde_json::from_str(r#"{"sort":[],"filters":[]}"#).unwrap();
        for what in ["run", "browse", "refine", "rows"] {
            let s = db.session().await;
            let begun = run(&s, &format!("begin; {slow}")).await.ok();
            let id = begun.all("columns")[0]["resultId"].as_u64().unwrap();
            let work = collect(async |out| match what {
                "run" => s.run("select pg_sleep(60)", Options::default(), out).await,
                "browse" => s.browse("select pg_sleep(60)".into(), 0, Vec::new(), out).await,
                "refine" => {
                    s.refine("select pg_sleep(60)", refinement(), Options::default(), out).await;
                }
                _ => s.rows(id, 500, out).await,
            });
            let (out, ()) = tokio::join!(work, async {
                until(&client, &sleeping(1)).await;
                s.clone().end("ENDED").await;
            });
            assert_eq!(out.one("tx")["state"], "auto", "{what}");
        }
    })
    .await;
}

/// Doubt after this script, without a transaction. `too` is what is said of its result.
async fn doubt_after(db: TestDb, script: &'static str, too: &str) {
    let between = Between::new(db, SslMode::Disable).await;
    let registry = Registry::new(Limits::default());
    let s = registry.get_or_open("t", "shop", &between.db.config).await.unwrap();
    let (_, stopped) = between.stop_late(&s, script).await;
    stopped.await.unwrap().unwrap_err();

    let out = run(&s, "create table never()").await;
    let error = &out.one("failed")["error"];
    let message = format!(
        "Postgres did not confirm that it got the request to stop. It could still stop a later \
         statement, so this tab's connection was closed{too}. Try again to get a new one."
    );
    assert_eq!((&error["kind"], &error["message"]), (&json!("connection"), &json!(message)));
    assert!(s.is_lost());
    let s = registry.get_or_open("t", "shop", &between.db.config).await.unwrap();
    let out = run(&s, "select to_regclass('never')").await.ok();
    assert_eq!(out.rows(), [&json!([null])]);
}

#[tokio::test]
async fn without_a_transaction_doubt_costs_the_connection() {
    both(|db| doubt_after(db, ENDS, "")).await;
}

#[tokio::test]
async fn doubt_costs_an_open_result_too() {
    let script = "select g from generate_series(1, 600) g, held()";
    both(|db| doubt_after(db, script, ", and its open result with it")).await;
}

/// They would run into the request that is still on its way.
#[tokio::test]
async fn no_changes_are_applied_in_doubt() {
    both(|db| async move {
        let between = Between::new(db, SslMode::Disable).await;
        let registry = Registry::new(Limits::default());
        let s = registry.get_or_open("t", "shop", &between.db.config).await.unwrap();
        run(&s, "create table goods(a int)").await.ok();
        between.stop_late(&s, ENDS).await.1.await.unwrap().unwrap_err();

        // That nothing was saved is known, also when the connection is gone.
        let fail = applying(&s, &["insert into goods values (1)"]).await.unwrap().unwrap_err();
        assert_eq!((fail.0, fail.1), (None, FailKind::Connection));
        assert!(fail.2.starts_with("Postgres did not confirm that it got the request"), "{fail:?}");
        let count = between.db.client().await.query_one("select count(*) from goods", &[]).await;
        assert_eq!(count.unwrap().get::<_, i64>(0), 0);
    })
    .await;
}

/// It is asked after a change was refused, and is no exception. Its statement could be stopped instead
/// of the one that the request was for.
#[tokio::test]
async fn a_question_about_a_row_is_not_asked_in_doubt() {
    both(|db| async move {
        let between = Between::new(db, SslMode::Disable).await;
        let s = between.session().await;
        between.stop_late(&s, ENDS).await.1.await.unwrap().unwrap_err();
        assert!(!s.finds("select 1").await);
        assert!(s.is_lost());
    })
    .await;
}

/// Nobody waits for the server, whatever the tab was doing.
#[tokio::test]
async fn closing_a_tab_does_not_wait_for_a_late_request() {
    both(|db| async move {
        for (before, runs_on) in [("select 1", false), ("begin", false), ("select 1", true)] {
            let between = Between::new(db.clone(), SslMode::Disable).await;
            let registry = Registry::new(Limits::default());
            let s = registry.get_or_open("t", "shop", &between.db.config).await.unwrap();
            run(&s, before).await.ok();
            let _events = if runs_on {
                let script = "do 'begin perform pg_sleep(4); end'";
                let events = start(&s, script, Options::default());
                until(&db.client().await, &sleeping(1)).await;
                between.hold();
                Some(events)
            } else {
                between.stop_late(&s, ENDS).await;
                None
            };
            drop(s);
            let began = Instant::now();
            registry.close("t").await;
            assert!(began.elapsed() < Duration::from_secs(3), "{:?}", began.elapsed());
            // Its connection ends as soon as its statement does, and not when the request does.
            until(&db.client().await, NO_CONNECTION).await;
            assert!(began.elapsed() < Duration::from_secs(8), "{:?}", began.elapsed());
        }
    })
    .await;
}

/// A name can have several addresses, and the first ones need not work.
#[tokio::test]
async fn a_host_is_tried_at_all_of_its_addresses() {
    both(|db| async move {
        let found: Vec<_> = lookup_host(("localhost", 0)).await.unwrap().collect();
        let [first, .., last] = found.as_slice() else { panic!("one address only: {found:?}") };
        let target = (db.config.host.clone(), db.config.port);
        for hangs_up in [false, true] {
            let works = TcpListener::bind(last).await.unwrap();
            let port = works.local_addr().unwrap().port();
            let calls = pass_on(works, target.clone());
            let other = SocketAddr::new(first.ip(), port);
            if hangs_up {
                let listener = TcpListener::bind(other).await.unwrap();
                tokio::spawn(async move {
                    loop {
                        drop(listener.accept().await);
                    }
                });
            } else {
                assert!(TcpStream::connect(other).await.is_err());
            }
            let config = ConnConfig { host: "localhost".into(), port, ..db.config.clone() };
            let s = TestDb { config, ..db.clone() }.session().await;
            let events = start(&s, "select pg_sleep(60)", Options::default());
            until(&db.client().await, &running(FIRST_ROWS)).await;
            s.cancel().await.unwrap();
            let (kind, _) = timeout(LATE, failure(events)).await.expect("it must be stopped");
            assert_eq!(kind, FailKind::Cancelled);
            assert_eq!(calls.load(Ordering::SeqCst), 2, "the request goes where Postgres is");
        }
    })
    .await;
}

#[tokio::test]
async fn a_statement_is_stopped_through_a_unix_socket() {
    both(|db| async move {
        let dir = std::env::temp_dir().join(word());
        std::fs::create_dir(&dir).unwrap();
        let listener = UnixListener::bind(dir.join(".s.PGSQL.77")).unwrap();
        let target = (db.config.host.clone(), db.config.port);
        tokio::spawn(async move {
            while let Ok((mut from, _)) = listener.accept().await {
                let mut to = TcpStream::connect(target.clone()).await.unwrap();
                tokio::spawn(async move { copy_bidirectional(&mut from, &mut to).await });
            }
        });
        for ssl_mode in [SslMode::Disable, SslMode::Prefer] {
            let host = dir.to_str().unwrap().to_owned();
            let config = ConnConfig { host, port: 77, ssl_mode, ..db.config.clone() };
            let s = TestDb { config, ..db.clone() }.session().await;
            let events = start(&s, "select pg_sleep(60)", Options::default());
            until(&db.client().await, &running(FIRST_ROWS)).await;
            s.cancel().await.unwrap();
            let (kind, _) = timeout(LATE, failure(events)).await.expect("it must be stopped");
            assert_eq!(kind, FailKind::Cancelled);
            run(&s, "select 1").await.ok();
        }
        std::fs::remove_dir_all(dir).unwrap();
    })
    .await;
}

/// Passes connections on, and counts them.
fn pass_on(listener: TcpListener, target: (String, u16)) -> Arc<AtomicUsize> {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    tokio::spawn(async move {
        while let Ok((mut from, _)) = listener.accept().await {
            count.fetch_add(1, Ordering::SeqCst);
            let mut to = TcpStream::connect(target.clone()).await.unwrap();
            tokio::spawn(async move { copy_bidirectional(&mut from, &mut to).await });
        }
    });
    calls
}

/// A condition: no tab has a statement that runs.
const IDLE: &str = "NOT EXISTS (SELECT FROM pg_stat_activity WHERE datname = current_database()
    AND state = 'active' AND application_name = 'Rustgres')";

/// The time limit of one statement must not end the next one, which has its own.
#[tokio::test]
async fn a_limit_that_came_too_late_is_over() {
    both(|db| async move {
        let between = Between::new(db.clone(), SslMode::Disable).await;
        let s = between.session().await;
        between.hold();
        // The second statement gets as long to wait for the request.
        let options = Options { timeout_ms: Some(2000), ..Options::default() };
        let hold = Hold::new(&db).await;
        let events = start(&s, "do 'begin perform held(); end'; select 1", options);
        between.until_asked().await;
        hold.release().await;
        until(&db.client().await, IDLE).await;
        between.let_go();
        assert_eq!(ended(events).await.ok().rows(), [&json!(["1"])]);
    })
    .await;
}

/// Whatever moment a stop hits, the tab knows what became of its transaction, and what comes next
/// is not stopped.
#[tokio::test]
async fn a_stop_at_any_moment_leaves_the_tab_in_order() {
    both(|db| async move {
        let s = db.session().await;
        // Nearly all of their time goes into what Rustgres sends around the statements.
        let small = "select 1; select 2; select 3; select 4; select 5; select 6; select 7";
        let mut stopped = 0;
        for round in 0..600_u64 {
            let begun = round % 2 == 0;
            if begun {
                run(&s, "begin").await.ok();
            }
            let work = async {
                if round % 4 < 2 {
                    return !run(&s, small).await.all("failed").is_empty();
                }
                let mut failed = false;
                for _ in 0..3 {
                    failed |= s.explain("select 1", false, pending()).await.is_err();
                }
                failed
            };
            let (failed, ()) = tokio::join!(work, async {
                sleep(Duration::from_micros(round * 7919 % 10_000)).await;
                s.cancel().await.unwrap();
            });
            stopped += usize::from(failed);
            let tx = s.tx();
            let next = run(&s, "select 8").await;
            if tx == Tx::Failed {
                assert!(failed);
                assert_eq!(next.one("failed")["error"]["sqlstate"], "25P02", "round {round}");
            } else {
                next.ok();
            }
            if begun {
                run(&s, "rollback").await.ok();
            }
            assert_eq!(s.tx(), Tx::Auto, "round {round}");
            // Postgres warns when a transaction is open already.
            let fresh = run(&s, "begin; rollback").await.ok();
            assert!(fresh.all("notice").is_empty(), "round {round}: {fresh:?}");
        }
        assert!(stopped > 50, "only {stopped} were stopped");
    })
    .await;
}

/// Before `drop table`, the open results of the other tabs are closed. That can take for ever when
/// their server does not answer, and is a part of the run like any other.
#[tokio::test]
async fn waiting_for_the_results_of_other_tabs_can_be_stopped() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table kept()").await.unwrap();
        for leaves in [false, true] {
            let between = Between::new(db.clone(), SslMode::Disable).await;
            let app = App::new().login().await;
            let saved = app.post("/api/connections", form(&between.db)).await.ok().json();
            let run = |script: &str| json!({ "connectionId": saved["id"], "script": script });
            let open = run("select generate_series(1, 600)");
            let out = app.post("/api/tabs/other/run", open).await.ok().lines().ok();
            // As in `be_quiet`.
            let result = &out.one("columns")["resultId"];
            app.get(&format!("/api/tabs/other/results/{result}/count")).await.ok();
            between.freeze();
            let drops = tokio::spawn({
                let (app, body) = (app.clone(), run("drop table kept"));
                async move { app.post("/api/tabs/t/run", body).await }
            });
            timeout(LATE, between.stuck.notified()).await.expect("the result must be closed");
            if leaves {
                drops.abort();
                let _ = drops.await;
            } else {
                // Nothing of this tab is with Postgres, so the stop needs no answer from there.
                between.hold();
                app.post("/api/tabs/t/cancel", json!({})).await.ok();
                let out = timeout(LATE, drops).await.expect("the stop was lost").unwrap();
                let out = out.ok().lines();
                let message = "Cancelled before this statement ran.";
                assert_eq!(out.one("failed")["error"]["message"], message);
            }
            // The tab is free, and the statement was never sent.
            let next = app.post("/api/tabs/t/run", run("select to_regclass('kept')"));
            let next = timeout(LATE, next).await.expect("the tab must be free");
            assert_eq!(next.ok().lines().ok().rows(), [&json!(["kept"])]);
        }
    })
    .await;
}

/// The tab does nothing for the user then, so a stop can only mean what waits.
#[tokio::test]
async fn a_statement_that_waits_for_an_unused_result_to_close_can_be_stopped() {
    both(|db| async move {
        let not_run = |kind| (kind, "Cancelled before this statement ran.".to_owned());
        let between = Between::new(db, SslMode::Disable).await;
        let s = between.session().await;
        let out = run(&s, "select generate_series(1, 600)").await;
        be_quiet(&s, &out).await;
        let result = out.one("columns")["resultId"].as_u64().unwrap();
        between.freeze();
        let closing = tokio::spawn({
            let s = s.clone();
            async move { s.close_idle_cursor(Duration::ZERO).await }
        });
        timeout(LATE, between.stuck.notified()).await.expect("the result must be closed");
        let statement = start(&s, "create table t()", Options::default());
        let (out, page) = mpsc::channel(64);
        tokio::spawn({
            let s = s.clone();
            async move { s.rows(result, 500, out).await }
        });
        yield_now().await;
        s.cancel().await.unwrap();
        let fail = timeout(LATE, failure(statement)).await.expect("the stop was lost");
        assert_eq!(fail, not_run(FailKind::Cancelled));
        // Nothing was read, which leaves the result as it is.
        let fail = timeout(LATE, failure(page)).await.expect("the stop was lost");
        assert_eq!(fail, not_run(FailKind::Rejected));
        assert!(!closing.is_finished());
        closing.abort();
    })
    .await;
}

/// What a stop has to end that comes while something is sent before the statement itself.
#[derive(Clone, Copy, Debug)]
enum Early {
    Cancel,
    Limit,
    Leave,
}

/// Before a statement, the tab's open result is closed, and the statement is looked at. A request to
/// stop that arrives when Postgres has nothing to do then has no effect.
#[tokio::test]
async fn a_stop_before_the_statement_itself_is_sent_is_enough() {
    both(|db| async move {
        let client = db.client().await;
        let made = "create table kept(); create table written(a int);
            create function writes() returns int language sql
                as 'insert into written values (1) returning a'";
        client.batch_execute(made).await.unwrap();
        // What comes first, and the statement.
        let scripts = [
            ("select generate_series(1, 600)", "drop table kept"),
            ("rollback", "drop table kept"),
            ("rollback", "select writes()"),
            ("begin", "drop table kept"),
            ("begin", "select writes()"),
            ("begin; select generate_series(1, 600)", "drop table kept"),
            ("begin; select generate_series(1, 600)", "commit"),
        ];
        for (first, script) in scripts {
            for early in [Early::Cancel, Early::Limit, Early::Leave] {
                let what = format!("{first}, {script}, {early:?}");
                let between = Between::new(db.clone(), SslMode::Disable).await;
                let s = between.session().await;
                be_quiet(&s, &run(&s, first).await.ok()).await;
                let tx = s.tx();
                between.freeze();
                let limit = matches!(early, Early::Limit).then_some(100);
                if limit.is_some() {
                    between.hold();
                }
                let events = start(&s, script, Options { timeout_ms: limit, ..Options::default() });
                timeout(LATE, between.stuck.notified()).await.expect(&what);
                let mut kept = Some(events);
                match early {
                    Early::Cancel => s.cancel().await.unwrap(),
                    // It has been reached when the request comes.
                    Early::Limit => {
                        between.until_asked().await;
                        between.let_go();
                        between.through.notified().await;
                    }
                    Early::Leave => drop(kept.take()),
                }
                between.thaw();
                if let Some(events) = kept {
                    let (_, message) = timeout(LATE, failure(events)).await.expect(&what);
                    let expected = match early {
                        Early::Limit => "Stopped after 0.1 s, the time limit in Settings.",
                        _ => "Cancelled before this statement ran.",
                    };
                    assert_eq!(message, expected, "{what}");
                }
                // The tab works, and a transaction is as it was.
                let next = timeout(LATE, run(&s, "select to_regclass('kept')")).await;
                let next = next.expect(&what);
                assert_eq!(next.rows(), [&json!(["kept"])], "{what}: {next:?}");
                assert_eq!(s.tx(), tx, "{what}");
                if tx == Tx::Open {
                    run(&s, "commit").await.ok();
                }
                let written = client.query_one("select count(*) from written", &[]).await.unwrap();
                assert_eq!(written.get::<_, i64>(0), 0, "{what}");
            }
        }
    })
    .await;
}

/// The same for a plan, which runs the statement when it is analyzed.
#[tokio::test]
async fn a_plan_that_is_stopped_early_is_not_made() {
    both(|db| async move {
        for first in ["select generate_series(1, 600)", "rollback", "begin"] {
            for leaves in [false, true] {
                let between = Between::new(db.clone(), SslMode::Disable).await;
                let s = between.session().await;
                be_quiet(&s, &run(&s, first).await.ok()).await;
                let tx = s.tx();
                between.freeze();
                let (browser, gone) = oneshot::channel::<()>();
                let plan = tokio::spawn({
                    let s = s.clone();
                    async move { s.explain("select 1", true, async { drop(gone.await) }).await }
                });
                timeout(LATE, between.stuck.notified()).await.expect(first);
                let browser = (!leaves).then_some(browser);
                if browser.is_some() {
                    s.cancel().await.unwrap();
                }
                between.thaw();
                let fail = timeout(LATE, plan).await.expect(first).unwrap().unwrap_err();
                assert_eq!(fail.message, "Cancelled before this statement ran.", "{first}");
                run(&s, "select 1").await.ok();
                assert_eq!(s.tx(), tx, "{first}");
            }
        }
    })
    .await;
}

const COUNTED: &str = "create table t(a int, b int); insert into t values (1, 0), (2, 0)";

/// Which statement failed, if it was one, and what the user reads.
type Told = (Option<usize>, FailKind, String);

fn applying(session: &Arc<Session>, statements: &[&str]) -> JoinHandle<Result<(), Told>> {
    let session = session.clone();
    let statements = statements.iter().map(|&s| s.to_owned()).collect();
    let script = EditSql { statements, rewritten: None };
    tokio::spawn(async move {
        session.apply(&script).await.map_err(|fail| match fail {
            ApplyFail::Error { index, error } => (index, error.kind, error.message),
            other => panic!("{other:?}"),
        })
    })
}

async fn applied(client: &tokio_postgres::Client) -> i64 {
    client.query_one("select sum(b) from t", &[]).await.unwrap().get(0)
}

/// A request to stop that arrives between two statements has no effect in Postgres.
#[tokio::test]
async fn changes_that_are_stopped_between_two_statements_are_not_applied() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(COUNTED).await.unwrap();
        let slow = "update t set b = 1 from held() where a = 1";
        // After the last one comes only the commit.
        for statements in [&[slow, "update t set b = 1 where a = 2"][..], &[slow]] {
            let between = Between::new(db.clone(), SslMode::Disable).await;
            let s = between.session().await;
            let hold = Hold::new(&db).await;
            let applying = applying(&s, statements);
            hold.until_reached().await;
            between.hold();
            let stopped = tokio::spawn({
                let s = s.clone();
                async move { s.cancel().await }
            });
            between.until_asked().await;
            hold.release().await;
            let idle = "EXISTS (SELECT FROM pg_stat_activity WHERE datname = current_database()
                AND state = 'idle in transaction')";
            until(&client, idle).await;
            between.let_go();
            stopped.await.unwrap().unwrap();
            let fail = applying.await.unwrap().expect_err("it was applied after the stop");
            let told = (None, FailKind::Cancelled, "Stopped. Nothing was applied.".to_owned());
            assert_eq!(fail, told);
            assert_eq!(applied(&client).await, 0);
            assert_eq!(s.tx(), Tx::Auto);
            run(&s, "update t set b = 0").await.ok();
        }
    })
    .await;
}

/// The first request gets no answer, as when it is lost between two statements.
#[tokio::test]
async fn changes_are_asked_to_stop_again() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(COUNTED).await.unwrap();
        let between = Between::new(db, SslMode::Prefer).await;
        let s = between.session().await;
        let applying = applying(&s, &["update t set b = 1 from pg_sleep(60) where a = 1"]);
        until(&client, &sleeping(1)).await;
        between.be_silent(1);
        let _ = s.cancel().await;
        let fail = timeout(LATE, applying).await.expect("it must be stopped").unwrap();
        assert_eq!(fail.unwrap_err().1, FailKind::Cancelled);
        assert_eq!(applied(&client).await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_question_about_a_row_is_asked_to_stop_again() {
    both(|db| async move {
        let client = db.client().await;
        let between = Between::new(db, SslMode::Prefer).await;
        let s = between.session().await;
        let asked = s.clone();
        let asked = tokio::spawn(async move { asked.finds("select pg_sleep(60)").await });
        until(&client, &sleeping(1)).await;
        between.be_silent(1);
        let _ = s.cancel().await;
        assert!(!timeout(LATE, asked).await.expect("it must be stopped").unwrap());
    })
    .await;
}

/// Whether a commit that has begun can still be stopped is up to Postgres, and the answer is true.
#[tokio::test]
async fn a_stop_during_the_commit_of_changes_tells_what_became_of_them() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(COUNTED).await.unwrap();
        let late = "create function late() returns trigger language plpgsql
                as $$ begin perform held(); return null; end $$;
            create constraint trigger late after update on t deferrable initially deferred
                for each row execute function late()";
        client.batch_execute(late).await.unwrap();
        let between = Between::new(db.clone(), SslMode::Disable).await;
        let s = between.session().await;
        for arrives in [true, false] {
            let hold = Hold::new(&db).await;
            let applying = applying(&s, &["update t set b = 1 where a = 1"]);
            hold.until_reached().await;
            if !arrives {
                between.hold();
            }
            let stopped = tokio::spawn({
                let s = s.clone();
                async move { s.cancel().await }
            });
            if !arrives {
                between.until_asked().await;
                hold.release().await;
            }
            let end = timeout(LATE, applying).await.expect("it must end").unwrap();
            assert_eq!(
                end.map_err(|fail| fail.1),
                if arrives { Err(FailKind::Cancelled) } else { Ok(()) }
            );
            assert_eq!(applied(&client).await, if arrives { 0 } else { 1 });
            if !arrives {
                between.let_go();
            }
            stopped.await.unwrap().unwrap();
        }
    })
    .await;
}

/// An export that is stopped ends without Postgres, so the next statement can come first.
#[tokio::test]
async fn the_stop_of_an_export_does_not_reach_the_next_statement() {
    both(|db| async move {
        let s = db.session().await;
        let mut stopped = 0;
        for round in 0..200_u64 {
            let out = run(&s, "select g from generate_series(1, 10000) g").await.ok();
            let result_id = out.one("columns")["resultId"].as_u64().unwrap();
            let choices = Choices { format: Format::Csv, table: None, harmless_formulas: false };
            let some = Part { first: 1000, rows: 8000, columns: vec![0] };
            let part = (round % 2 == 0).then_some(some);
            let order = Order { result_id, name: "t".into(), choices, part };
            let key = s.prepare_export(order).await.unwrap();
            let download = s.begin_export(&key).unwrap();
            let (out, mut parts): (Parts, _) = mpsc::channel(4);
            let read = async { while parts.recv().await.is_some() {} };
            let cancel = async {
                sleep(Duration::from_micros(round * 7919 % 20_000)).await;
                s.cancel().await.unwrap();
            };
            // This waits until the export has ended.
            let next = run(&s, "select pg_sleep(0.01)");
            let ((), (), (), next) = tokio::join!(s.export(download, out), read, cancel, next);
            let end = s.export_end(&key).unwrap().unwrap();
            if end.error.as_deref() == Some("The export was cancelled.") {
                next.ok();
                stopped += 1;
            }
        }
        assert!(stopped > 10, "only {stopped} were stopped between two statements");
    })
    .await;
}

/// The way to the first row of a part can take long. The first request gets no answer.
#[tokio::test]
async fn an_export_is_stopped_on_the_way_to_its_part() {
    both(|db| async move {
        let between = Between::new(db.clone(), SslMode::Disable).await;
        let s = between.session().await;
        let slow =
            "select g, case when g > 550 then pg_sleep(60) end from generate_series(1, 600) g";
        let result_id = run(&s, slow).await.ok().one("columns")["resultId"].as_u64().unwrap();
        let choices = Choices { format: Format::Csv, table: None, harmless_formulas: false };
        let part = Some(Part { first: 580, rows: 10, columns: vec![0] });
        let order = Order { result_id, name: "t".into(), choices, part };
        let key = s.prepare_export(order).await.unwrap();
        let download = s.begin_export(&key).unwrap();
        let (exporting, (out, mut parts)) = (s.clone(), mpsc::channel(4));
        let export = tokio::spawn(async move { exporting.export(download, out).await });
        until(&db.client().await, &sleeping(1)).await;
        between.be_silent(1);
        let _ = timeout(LATE, s.cancel()).await.expect("the request must end");
        timeout(LATE, export).await.expect("it must be stopped").unwrap();
        assert!(parts.recv().await.is_none());
        let ended = s.export_end(&key).unwrap().unwrap();
        assert_eq!((ended.rows, ended.error.as_deref()), (0, Some("The statement was cancelled.")));
    })
    .await;
}

/// The browser has gone, so nobody else would stop the statement.
#[tokio::test]
async fn a_statement_without_a_reader_is_asked_again() {
    both(|db| async move {
        let mut tabs = Vec::new();
        for script in ["select pg_sleep(60)", "do 'begin perform pg_sleep(60); end'"] {
            for before in ["", "begin"] {
                let between = Between::new(db.clone(), SslMode::Prefer).await;
                let s = between.session().await;
                run(&s, before).await.ok();
                between.be_silent(1);
                let events = start(&s, script, Options::default());
                tabs.push((between, s, before, events));
            }
        }
        until(&db.client().await, &sleeping(4)).await;
        let mut stopping = JoinSet::new();
        for (between, s, before, events) in tabs {
            drop(events);
            stopping.spawn(async move {
                let next = timeout(LATE, run(&s, "select 1")).await.expect("it must be stopped");
                assert_eq!(between.asked(), [TLS_REQUEST]);
                if before.is_empty() {
                    next.ok();
                } else {
                    // The user's transaction has failed with the statement.
                    assert_eq!(next.one("failed")["error"]["sqlstate"], "25P02");
                    assert_eq!(s.tx(), Tx::Failed);
                }
            });
        }
        stopping.join_all().await;
    })
    .await;
}

/// A saved connection with three tabs that run a statement each. Their browser stays.
async fn three_busy_tabs(between: &Between) -> (App, String) {
    let app = App::new().login().await;
    let mut form = form(&between.db);
    // Only with TLS does a request to stop wait for an answer.
    form["sslMode"] = json!("prefer");
    let saved = app.post("/api/connections", form).await.ok().json();
    let id = saved["id"].as_str().unwrap().to_owned();
    for n in 0..3 {
        let tab =
            json!({ "connectionId": id, "title": "t", "sql": "", "position": n, "revision": 0 });
        app.put(&format!("/api/tabs/t{n}"), tab).await.ok();
        let run = json!({ "connectionId": id, "script": "select pg_sleep(60)" });
        let path = format!("/api/tabs/t{n}/run");
        let app = app.clone();
        tokio::spawn(async move { app.post(&path, run).await });
    }
    until(&between.db.client().await, &sleeping(3)).await;
    (app, id)
}

/// Each tab waits for the server, but not for the other tabs.
#[tokio::test]
async fn the_tabs_of_a_deleted_connection_are_stopped_together() {
    both(|db| async move {
        let between = Between::new(db, SslMode::Prefer).await;
        let (app, id) = three_busy_tabs(&between).await;
        between.be_silent(usize::MAX);
        let deleted = timeout(LATE, app.delete(&format!("/api/connections/{id}"))).await;
        assert_eq!(deleted.expect("it must end").status, 204);
    })
    .await;
}

/// The same for imports that are writing.
#[tokio::test]
async fn the_imports_of_a_deleted_connection_are_undone_together() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(SLOW_TABLE).await.unwrap();
        let between = Between::new(db, SslMode::Prefer).await;
        let app = App::new().login().await;
        let mut form = form(&between.db);
        form["sslMode"] = json!("prefer");
        let saved = app.post("/api/connections", form).await.ok().json();
        let connection = format!("/api/connections/{}", saved["id"].as_str().unwrap());
        let (mut finishing, mut imports) = (JoinSet::new(), Vec::new());
        for _ in 0..3 {
            let request = same("csv", "t", &["a"]);
            let begun = app.post(&format!("{connection}/imports"), request).await.ok().json();
            let import = format!("/api/imports/{}", begun["id"].as_str().unwrap());
            app.put_bytes(&format!("{import}/chunks/0"), "a\n1\n").await.ok();
            imports.push(import.clone());
            let app = app.clone();
            finishing.spawn(async move {
                app.post(&format!("{import}/finish"), json!({ "parts": 1 })).await
            });
        }
        until(&client, &sleeping(3)).await;
        between.be_silent(usize::MAX);
        let deleted = timeout(LATE, app.delete(&connection)).await;
        assert_eq!(deleted.expect("it must end").status, 204);
        for finished in finishing.join_all().await {
            assert_ne!(finished.status, 200);
        }
        for import in imports {
            assert_eq!(app.delete(&import).await.status, 410, "it is forgotten");
        }
        assert_eq!(client.query("select from t", &[]).await.unwrap().len(), 0);
    })
    .await;
}

/// The request is dropped right after it began, as when the browser is closed.
#[tokio::test]
async fn a_connection_is_deleted_to_the_end() {
    both(|db| async move {
        let between = Between::new(db.clone(), SslMode::Prefer).await;
        let (app, id) = three_busy_tabs(&between).await;
        let path = format!("/api/connections/{id}");
        let delete = app.delete(&path);
        assert!(timeout(Duration::ZERO, delete).await.is_err(), "it was too fast");
        until(&db.client().await, &sleeping(0)).await;
        assert_eq!(app.get("/api/connections").await.ok().json(), json!([]));
    })
    .await;
}

#[tokio::test]
async fn an_import_is_stopped_by_a_later_request() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(SLOW_TABLE).await.unwrap();
        let between = Between::new(db, SslMode::Prefer).await;
        let import = begin(&between.db, same("csv", "t", &["a"])).await.unwrap();
        import.part(0, b"a\n1\n").await.unwrap();
        between.be_silent(1);
        let finish = import.finish(1);
        let cancel = async {
            // Between the statements before it no request is needed to stop the import.
            until(&client, &sleeping(1)).await;
            timeout(LATE, import.cancel()).await.expect("the import must be stopped")
        };
        let (finished, undone) = tokio::join!(finish, cancel);
        assert!(undone);
        let Err(ImportFail::Pg(fail)) = finished else { panic!("{finished:?}") };
        // It has stopped, and was not given up.
        let message = "The import was cancelled, and nothing was written.";
        assert_eq!((fail.kind, fail.message.as_str()), (FailKind::Cancelled, message));
        assert_eq!(between.asked(), [TLS_REQUEST]);
    })
    .await;
}

/// A server that is frozen cannot keep the user waiting. When it goes on, it undoes the import.
#[tokio::test]
async fn an_import_that_cannot_be_stopped_is_given_up() {
    both(|db| async move {
        let client = db.client().await;
        // New rows wait for this session.
        let setup = "create table t(a int);
            create function held() returns trigger language plpgsql
                as $$ begin perform pg_advisory_xact_lock(1); return new; end $$;
            create trigger held before insert on t for each row execute function held();
            select pg_advisory_lock(1)";
        client.batch_execute(setup).await.unwrap();
        let between = Between::new(db, SslMode::Prefer).await;
        let import = begin(&between.db, same("csv", "t", &["a"])).await.unwrap();
        import.part(0, b"a\n1\n").await.unwrap();
        between.be_silent(usize::MAX);
        let cancel = async {
            // Not only until it is prepared, because the import can still end by itself then.
            let waits = "EXISTS (SELECT FROM pg_stat_activity WHERE datname = current_database()
                AND state = 'active' AND wait_event = 'advisory')";
            until(&client, waits).await;
            import.cancel().await
        };
        let ended = timeout(LATE, async { tokio::join!(import.finish(1), cancel) }).await;
        let (finished, undone) = ended.expect("it must end");
        assert!(undone);
        let Err(ImportFail::Pg(fail)) = finished else { panic!("{finished:?}") };
        let message = "The import was cancelled, and nothing was written. Postgres did not stop \
                       its work within 10 seconds, so the table may stay locked until it does.";
        assert_eq!((fail.kind, fail.message.as_str()), (FailKind::Cancelled, message));
        assert!(matches!(import.finish(1).await, Err(ImportFail::Ended)));

        // When the INSERT can go on and succeeds, it is undone.
        client.batch_execute("select pg_advisory_unlock(1)").await.unwrap();
        until(&client, NO_CONNECTION).await;
        assert_eq!(client.query("select from t", &[]).await.unwrap().len(), 0);
    })
    .await;
}

/// Once `COMMIT` was sent, only its answer tells how the import ended.
#[tokio::test]
async fn an_import_that_is_given_up_while_saving_is_not_called_undone() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(SLOW_TABLE).await.unwrap();
        let deferred = "drop trigger slow on t;
            create constraint trigger slow after insert on t deferrable initially deferred
                for each row execute function slow()";
        client.batch_execute(deferred).await.unwrap();
        let between = Between::new(db, SslMode::Prefer).await;
        let import = begin(&between.db, same("csv", "t", &["a"])).await.unwrap();
        import.part(0, b"a\n1\n").await.unwrap();
        between.be_silent(usize::MAX);
        let cancel = async {
            until(&client, &running("COMMIT")).await;
            import.cancel().await
        };
        let ended = timeout(LATE, async { tokio::join!(import.finish(1), cancel) }).await;
        let (finished, undone) = ended.expect("it must end");
        assert!(!undone);
        let Err(ImportFail::Pg(fail)) = finished else { panic!("{finished:?}") };
        let message = "The connection was lost while Postgres was saving the rows, so they may be \
                       in the table or not. Look before you import them again. (Postgres did not \
                       stop its work within 10 seconds.)";
        assert_eq!((fail.kind, fail.message.as_str()), (FailKind::Connection, message));
        // Asking again must not sound more certain.
        let Err(ImportFail::Pg(again)) = import.finish(1).await else { panic!("no answer") };
        assert_eq!((again.kind, again.message), (fail.kind, fail.message));
        assert!(!import.cancel().await);
    })
    .await;
}

#[tokio::test]
async fn the_request_keeps_the_tls_mode() {
    both(|db| async move {
        let between = Between::new(db.clone(), SslMode::Disable).await;
        let s = between.session().await;
        let events = start(&s, "select pg_sleep(60)", Options::default());
        until(&db.client().await, &running(FIRST_ROWS)).await;
        between.be_silent(1);
        let _ = timeout(LATE, s.cancel()).await.expect("the request must end");
        let (kind, _) = timeout(LATE, failure(events)).await.expect("it must be stopped");
        assert_eq!(kind, FailKind::Cancelled);
        assert_eq!(between.asked(), [CANCEL_REQUEST]);
    })
    .await;
}

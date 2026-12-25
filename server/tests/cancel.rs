//! Stopping a statement when the server accepts the request and then says nothing.

mod common;

use common::{
    TestDb,
    app::{App, form, running, until},
    both,
    importing::{NO_CONNECTION, begin, same},
    run,
};
use rustgres::{
    pg::{
        connect::ConnConfig,
        event::{Event, FailKind, Tx},
        import::ImportFail,
        session::{Options, Session},
    },
    store::SslMode,
};
use serde_json::json;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    task::JoinSet,
    time::timeout,
};

/// The numbers with which Postgres tells these requests from a login.
const CANCEL_REQUEST: u32 = 80_877_102;
const TLS_REQUEST: u32 = 80_877_103;

/// What Postgres runs while a query with a cursor works out its first rows.
const FIRST_ROWS: &str = "FETCH 10 ";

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
        let between = Between { db, silent: silent.clone(), asked: asked.clone() };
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
                let mut to = TcpStream::connect((host.as_str(), port)).await.unwrap();
                tokio::spawn(async move { copy_bidirectional(&mut from, &mut to).await });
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
}

/// Starts a script whose events nobody reads yet.
fn start(session: &Arc<Session>, script: &'static str, options: Options) -> mpsc::Receiver<Event> {
    let (out, events) = mpsc::channel(64);
    let session = session.clone();
    tokio::spawn(async move { session.run(script, options, out).await });
    events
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

/// A condition: this many tabs run one of the sleeping statements.
fn sleeping(tabs: usize) -> String {
    format!(
        "(SELECT count(*) FROM pg_stat_activity WHERE datname = current_database()
          AND state = 'active' AND wait_event = 'PgSleep') = {tabs}"
    )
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
            until(&client, &running("INSERT INTO")).await;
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

/// Without TLS there is no answer to wait for, so the request is sent and that is all.
#[tokio::test]
async fn the_request_keeps_the_tls_mode() {
    both(|db| async move {
        let between = Between::new(db.clone(), SslMode::Disable).await;
        let s = between.session().await;
        let events = start(&s, "select pg_sleep(60)", Options::default());
        until(&db.client().await, &running(FIRST_ROWS)).await;
        between.be_silent(1);
        timeout(Duration::from_secs(5), s.cancel()).await.expect("nothing to wait for").unwrap();
        let (kind, _) = timeout(LATE, failure(events)).await.expect("it must be stopped");
        assert_eq!(kind, FailKind::Cancelled);
        assert_eq!(between.asked(), [CANCEL_REQUEST]);
    })
    .await;
}

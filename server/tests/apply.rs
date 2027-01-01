//! How applying reviewed changes ends when it is stopped or the connection breaks.

mod common;

use common::{
    TestDb,
    app::{App, form, running, until},
    both, run,
};
use rustgres::pg::{
    catalog,
    edit::{ApplyFail, Change, EditSql, edit_sql},
    event::{FailKind, PgFail, Tx},
    session::Session,
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::{sleep, timeout},
};
use tokio_postgres::Client;

/// The number with which Postgres tells a request to stop from a login.
const CANCEL_REQUEST: u32 = 80_877_102;
/// Longer than a request to stop is waited for before it is sent again.
const SOON: Duration = Duration::from_secs(20);
const STOPPED: &str = "Stopped. Nothing was applied.";

/// Where the connection breaks.
#[derive(Clone, Copy, PartialEq)]
enum Cut {
    /// `COMMIT` does not reach Postgres.
    Commit,
    /// Postgres saves, but its answer gets lost.
    Answer,
}

/// Stands between Rustgres and Postgres.
struct Between {
    /// Leads to the same database, through here.
    db: TestDb,
    /// How many of the next requests to stop get lost. The statement then goes on, as it does when
    /// such a request arrives between two of them.
    deaf: Arc<AtomicUsize>,
    cut: Arc<Mutex<Option<Cut>>>,
}

impl Between {
    async fn new(mut db: TestDb) -> Between {
        let (host, port) = (db.config.host.clone(), db.config.port);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        db.config.host = "127.0.0.1".into();
        db.config.port = listener.local_addr().unwrap().port();
        let between = Between { db, deaf: Arc::default(), cut: Arc::default() };
        let (deaf, cut) = (between.deaf.clone(), between.cut.clone());
        tokio::spawn(async move {
            while let Ok((from, _)) = listener.accept().await {
                let to = TcpStream::connect((host.as_str(), port)).await.unwrap();
                tokio::spawn(pass(from, to, deaf.clone(), cut.clone()));
            }
        });
        between
    }
}

/// Passes on what both sides send. The end of this breaks both connections.
async fn pass(
    mut from: TcpStream,
    mut to: TcpStream,
    deaf: Arc<AtomicUsize>,
    cut: Arc<Mutex<Option<Cut>>>,
) -> std::io::Result<()> {
    let (length, code) = (from.read_u32().await?, from.read_u32().await?);
    let less = |left: usize| left.checked_sub(1);
    if code == CANCEL_REQUEST && deaf.try_update(Ordering::SeqCst, Ordering::SeqCst, less).is_ok() {
        return Ok(());
    }
    to.write_u32(length).await?;
    to.write_u32(code).await?;
    let (mut asked, mut answered) = ([0; 16 * 1024], [0; 16 * 1024]);
    loop {
        tokio::select! {
            read = from.read(&mut asked) => {
                let part = &asked[..read?];
                let saves = part.windows(7).any(|bytes| bytes == b"COMMIT\0");
                let cut = cut.lock().unwrap().filter(|_| saves);
                if part.is_empty() || cut == Some(Cut::Commit) {
                    return Ok(());
                }
                to.write_all(part).await?;
                if cut == Some(Cut::Answer) {
                    let _lost = to.read(&mut answered).await?;
                    return Ok(());
                }
            }
            read = to.read(&mut answered) => {
                let part = &answered[..read?];
                if part.is_empty() {
                    return Ok(());
                }
                from.write_all(part).await?;
            }
        }
    }
}

const ROWS: &str = "create table t(id int primary key, a text);
    insert into t select g, 'old' from generate_series(1, 3) g";

/// Postgres does this at `COMMIT`.
const SLOW_CHECK: &str = "
    create function slow() returns trigger language plpgsql
        as $$ begin perform pg_sleep(60); return new; end $$;
    create constraint trigger slow after update on t deferrable initially deferred
        for each row execute function slow()";

const REFUSED_CHECK: &str = "
    create function refuse() returns trigger language plpgsql
        as $$ begin raise 'not on a Sunday'; end $$;
    create constraint trigger refuse after update on t deferrable initially deferred
        for each row execute function refuse()";

/// Statements that write into these rows, in this order.
async fn updates(db: &TestDb, ids: &[i32]) -> EditSql {
    let client = catalog::open(&db.config).await.unwrap();
    let meta = catalog::table_meta(&client, "public", "t").await.unwrap();
    edit_sql(&meta, &serde_json::from_value::<Vec<Change>>(changes(db, ids).await).unwrap())
        .unwrap()
}

async fn changes(db: &TestDb, ids: &[i32]) -> Value {
    let rows = "select xmin::text || ' ' || tableoid || ' ' || ctid || ' ' || pg_relation_filenode(tableoid) from t where id = $1";
    let client = db.client().await;
    let mut changes = Vec::new();
    for id in ids {
        let version: String = client.query_one(rows, &[id]).await.unwrap().get(0);
        let set = json!({ "a": format!("new {id}") });
        changes.push(
            json!({ "type": "update", "key": [id.to_string()], "xmin": version, "set": set }),
        );
    }
    json!(changes)
}

async fn written(client: &Client) -> i64 {
    client.query_one("select count(*) from t where a <> 'old'", &[]).await.unwrap().get(0)
}

type Applying = JoinHandle<Result<(), ApplyFail>>;

fn apply(session: &Arc<Session>, script: EditSql) -> Applying {
    let session = session.clone();
    tokio::spawn(async move { session.apply(&script).await })
}

/// Makes changes to one row wait until the client commits.
async fn lock(client: &Client, id: i32) {
    client
        .batch_execute(&format!("begin; select from t where id = {id} for update"))
        .await
        .unwrap();
}

#[track_caller]
fn assert_stopped(ended: Result<(), ApplyFail>) {
    match ended {
        Err(ApplyFail::Error { index: None, error }) => {
            assert_eq!((error.kind, error.message.as_str()), (FailKind::Cancelled, STOPPED));
        }
        other => panic!("{other:?}"),
    }
}

/// Nothing was written, no transaction is open, and the session can be used.
async fn assert_undone(db: &TestDb, session: &Session) {
    let client = db.client().await;
    assert_eq!(written(&client).await, 0);
    let open = "select count(*) from pg_stat_activity
        where datname = current_database() and state like 'idle in transaction%'";
    assert_eq!(client.query_one(open, &[]).await.unwrap().get::<_, i64>(0), 0);
    assert_eq!(session.tx(), Tx::Auto);
    let out = run(session, "update t set a = 'after' where id = 1").await;
    assert!(out.all("failed").is_empty(), "{out:?}");
    assert_eq!(written(&client).await, 1);
}

#[tokio::test]
async fn a_stop_undoes_what_was_applied() {
    both(|db| async move {
        let (client, s) = (db.client().await, db.session().await);
        client.batch_execute(ROWS).await.unwrap();
        let statements = updates(&db, &[1, 2, 3]).await;
        lock(&client, 2).await;
        let applying = apply(&s, statements);
        until(&db.client().await, &running("new 2")).await;
        s.cancel().await.unwrap();
        assert_stopped(applying.await.unwrap());
        client.batch_execute("commit").await.unwrap();
        assert_undone(&db, &s).await;
    })
    .await;
}

/// Postgres does not notice a request that arrives while no statement runs.
#[tokio::test]
async fn a_stop_between_two_statements_counts() {
    both(|db| async move {
        let (client, watcher, other) = (db.client().await, db.client().await, db.client().await);
        client.batch_execute(ROWS).await.unwrap();
        let between = Between::new(db.clone()).await;
        between.deaf.store(usize::MAX, Ordering::SeqCst);
        // After the last one comes `COMMIT`.
        for ids in [&[1, 2, 3][..], &[1]] {
            let s = between.db.session().await;
            let statements = updates(&db, ids).await;
            lock(&client, 1).await;
            // The second statement would wait for this, so it must not begin.
            lock(&other, 2).await;
            let applying = apply(&s, statements);
            until(&watcher, &running("new 1")).await;
            s.cancel().await.unwrap();
            client.batch_execute("commit").await.unwrap();
            assert_stopped(timeout(SOON, applying).await.unwrap().unwrap());
            other.batch_execute("commit").await.unwrap();
            assert_undone(&db, &s).await;
            client.batch_execute("update t set a = 'old'").await.unwrap();
        }
    })
    .await;
}

/// Two tables can exchange their names while a change waits for one of them. The name then leads to the
/// other, and its row can look the same when one transaction has filled both.
#[tokio::test]
async fn a_table_that_got_the_name_of_another_is_not_written() {
    both(|db| async move {
        let client = db.client().await;
        let heirs = "create table t(id int primary key, a text);
            create table one() inherits (t); create table two() inherits (t)";
        for (tables, [read, other]) in [
            ("create table t(id int primary key, a text); create table u(like t including all)", ["t", "u"]),
            (heirs, ["one", "two"]),
        ] {
            for exchanged in [true, false] {
                let (s, holder) = (db.session().await, db.client().await);
                client.batch_execute("drop table if exists t cascade; drop table if exists u").await.unwrap();
                let filled = format!("insert into {read} values (1, 'old'); insert into {other} values (1, 'old')");
                client.batch_execute(&format!("{tables}; begin; {filled}; commit")).await.unwrap();
                let version = format!(
                    "select xmin::text || ' ' || tableoid || ' ' || ctid || ' ' || pg_relation_filenode(tableoid) from only {read}"
                );
                let version: String = client.query_one(&version, &[]).await.unwrap().get(0);
                let change = json!([{ "type": "update", "key": ["1"], "xmin": version, "set": { "a": "new" } }]);
                let catalog = catalog::open(&db.config).await.unwrap();
                let meta = catalog::table_meta(&catalog, "public", "t").await.unwrap();
                let script = edit_sql(&meta, &serde_json::from_value::<Vec<Change>>(change).unwrap()).unwrap();

                let exchange = format!(
                    "alter table {read} rename to x; alter table {other} rename to {read}; alter table x rename to {other}"
                );
                holder.batch_execute("begin; lock table t").await.unwrap();
                if exchanged {
                    holder.batch_execute(&exchange).await.unwrap();
                }
                let applying = apply(&s, script);
                let waits = "EXISTS (SELECT FROM pg_stat_activity WHERE datname = current_database()
                    AND wait_event_type = 'Lock' AND query LIKE 'UPDATE%')";
                until(&client, waits).await;
                holder.batch_execute("commit").await.unwrap();
                let ended = timeout(SOON, applying).await.unwrap().unwrap();
                let conflict = matches!(ended, Err(ApplyFail::Conflict { index: 0 }));
                assert_eq!((conflict, ended.is_ok()), (exchanged, !exchanged), "{read}: {ended:?}");
                let all = format!("select a from only {read} union all select a from only {other}");
                let rows = client.query(&all, &[]).await.unwrap();
                let rows: Vec<&str> = rows.iter().map(|row| row.get(0)).collect();
                assert_eq!(rows, [if exchanged { "old" } else { "new" }, "old"], "{read}");
            }
        }
    })
    .await;
}

/// Postgres would answer `COMMIT` as if all was well, although it rolls back then.
#[tokio::test]
async fn a_comparison_that_fails_is_told() {
    both(|db| async move {
        let (client, s) = (db.client().await, db.session().await);
        client.batch_execute(ROWS).await.unwrap();
        let mut script = updates(&db, &[1]).await;
        script.rewritten = Some("select 1 / 0".into());
        match s.apply(&script).await {
            Err(ApplyFail::Error { index: None, error }) => {
                assert_eq!(error.sqlstate.as_deref(), Some("22012"));
            }
            other => panic!("{other:?}"),
        }
        assert_undone(&db, &s).await;
    })
    .await;
}

/// It is the last statement before `COMMIT`.
#[tokio::test]
async fn a_stop_while_the_tables_are_compared_counts() {
    both(|db| async move {
        let (client, watcher) = (db.client().await, db.client().await);
        client.batch_execute(ROWS).await.unwrap();
        let between = Between::new(db.clone()).await;
        // The request gets lost in one case, and the comparison ends as if nobody had asked.
        for lost in [0, usize::MAX] {
            between.deaf.store(lost, Ordering::SeqCst);
            let s = between.db.session().await;
            let mut script = updates(&db, &[1]).await;
            lock(&client, 2).await;
            let waits = "select 0 from t as compared where id = 2 for update offset 1";
            script.rewritten = Some(waits.into());
            let applying = apply(&s, script);
            until(&watcher, &running("as compared")).await;
            s.cancel().await.unwrap();
            client.batch_execute("commit").await.unwrap();
            assert_stopped(timeout(SOON, applying).await.unwrap().unwrap());
            assert_undone(&db, &s).await;
            client.batch_execute("update t set a = 'old'").await.unwrap();
        }
    })
    .await;
}

/// Why a change was refused is asked after applying has ended, and somebody can have locked the table.
#[tokio::test]
async fn a_question_about_a_row_ends_with_a_stop_and_with_the_session() {
    both(|db| async move {
        let (client, watcher) = (db.client().await, db.client().await);
        client.batch_execute(ROWS).await.unwrap();
        for ends in [false, true] {
            let s = db.session().await;
            client.batch_execute("begin; lock table t").await.unwrap();
            let asked = s.clone();
            let asked = tokio::spawn(async move { asked.finds("select 1 from t as asked").await });
            until(&watcher, &running("as asked")).await;
            if ends {
                s.clone().end("It is over.").await;
            } else {
                s.cancel().await.unwrap();
            }
            assert!(!timeout(SOON, asked).await.unwrap().unwrap());
            client.batch_execute("commit").await.unwrap();
            assert_eq!(s.finds("select 1 from t").await, !ends);
        }
    })
    .await;
}

/// A request to stop can get lost, and the user presses the button only once.
#[tokio::test]
async fn a_stop_is_asked_again() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(ROWS).await.unwrap();
        let between = Between::new(db.clone()).await;
        let s = between.db.session().await;
        let statements = updates(&db, &[1]).await;
        lock(&client, 1).await;
        let applying = apply(&s, statements);
        until(&db.client().await, &running("new 1")).await;
        between.deaf.store(1, Ordering::SeqCst);
        s.cancel().await.unwrap();
        assert_stopped(timeout(SOON, applying).await.unwrap().unwrap());
        client.batch_execute("commit").await.unwrap();
        assert_undone(&db, &s).await;
    })
    .await;
}

#[tokio::test]
async fn a_stop_ends_the_checks_before_saving() {
    both(|db| async move {
        let (client, s) = (db.client().await, db.session().await);
        client.batch_execute(ROWS).await.unwrap();
        client.batch_execute(SLOW_CHECK).await.unwrap();
        let applying = apply(&s, updates(&db, &[1]).await);
        until(&client, &running("COMMIT")).await;
        s.cancel().await.unwrap();
        assert_stopped(applying.await.unwrap());
        client.batch_execute("drop trigger slow on t").await.unwrap();
        assert_undone(&db, &s).await;
    })
    .await;
}

#[tokio::test]
async fn a_stop_after_the_end_changes_nothing() {
    both(|db| async move {
        let (client, s) = (db.client().await, db.session().await);
        client.batch_execute(ROWS).await.unwrap();
        s.apply(&updates(&db, &[1, 2]).await).await.unwrap();
        s.cancel().await.unwrap();
        assert_eq!(written(&client).await, 2);
        // The wish to stop was for what was running then.
        s.apply(&updates(&db, &[3]).await).await.unwrap();
        assert_eq!(written(&client).await, 3);
    })
    .await;
}

#[tokio::test]
async fn only_a_statement_at_fault_is_named() {
    both(|db| async move {
        let (client, s) = (db.client().await, db.session().await);
        client.batch_execute(ROWS).await.unwrap();
        // It could be the check of any row.
        client.batch_execute(REFUSED_CHECK).await.unwrap();
        match s.apply(&updates(&db, &[1, 2]).await).await {
            Err(ApplyFail::Error { index: None, error }) => {
                assert_eq!((error.kind, error.message.as_str()), (FailKind::Sql, "not on a Sunday"));
            }
            other => panic!("{other:?}"),
        }
        client.batch_execute("drop trigger refuse on t").await.unwrap();

        let ended = |fail: PgFail| (fail.kind, fail.sqlstate);
        let statements = updates(&db, &[1, 2]).await;
        lock(&client, 2).await;
        let applying = apply(&s, statements);
        until(&db.client().await, &running("new 2")).await;
        let end = "select pg_terminate_backend(pid) from pg_stat_activity
            where datname = current_database() and query like '%new 2%' and pid <> pg_backend_pid()";
        client.query(end, &[]).await.unwrap();
        match applying.await.unwrap() {
            Err(ApplyFail::Error { index: None, error }) => {
                assert_eq!(ended(*error), (FailKind::Connection, Some("57P01".into())));
            }
            other => panic!("{other:?}"),
        }
        client.batch_execute("commit").await.unwrap();
        assert_eq!(written(&client).await, 0);
    })
    .await;
}

/// Only Postgres knows whether it has saved, and its answer did not come.
#[tokio::test]
async fn a_connection_lost_while_saving_leaves_the_end_open() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(ROWS).await.unwrap();
        for (cut, saved) in [(Cut::Commit, 0), (Cut::Answer, 2)] {
            let between = Between::new(db.clone()).await;
            let s = between.db.session().await;
            *between.cut.lock().unwrap() = Some(cut);
            match s.apply(&updates(&db, &[1, 2]).await).await {
                Err(ApplyFail::Unknown { error }) => assert_eq!(error.kind, FailKind::Connection),
                other => panic!("{other:?}"),
            }
            assert_eq!(written(&client).await, saved);
        }
    })
    .await;
}

/// A tab with a session, whose changes to these rows were reviewed. Returns what applies them.
async fn reviewed(app: &App, between: &Between, db: &TestDb, ids: &[i32]) -> Value {
    let id = app.post("/api/connections", form(&between.db)).await.ok().json()["id"].clone();
    let mut edits = json!({ "connectionId": id, "schema": "public", "table": "t" });
    app.post("/api/tabs/t/table", edits.clone()).await.ok().lines().ok();
    edits["changes"] = changes(db, ids).await;
    let review = app.post("/api/tabs/t/edits/preview", edits.clone()).await.ok().json();
    edits["digest"] = review["digest"].clone();
    edits
}

#[tokio::test]
async fn an_open_end_is_told_over_http() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(ROWS).await.unwrap();
        let between = Between::new(db.clone()).await;
        let app = App::new().login().await;
        let edits = reviewed(&app, &between, &db, &[1]).await;
        // Without this, closing the rows that were read would be the first `COMMIT`.
        app.post("/api/tabs/t/disconnect", json!({})).await.ok();
        *between.cut.lock().unwrap() = Some(Cut::Answer);
        let reply = app.post("/api/tabs/t/edits/apply", edits).await;
        assert_eq!(reply.status, 422);
        let body = reply.json();
        assert_eq!(
            (&body["error"]["code"], &body["index"]),
            (&json!("apply_unknown"), &json!(null))
        );
        assert_eq!(body["error"]["pg"]["kind"], "connection");
        assert_eq!(written(&client).await, 1);
    })
    .await;
}

/// The ways in which a session ends while something still uses it.
async fn end_session(app: &App, how: &str, connection: &Value) {
    match how {
        "close the tab" => app.delete("/api/tabs/t").await.ok(),
        "disconnect" => app.post("/api/tabs/t/disconnect", json!({})).await.ok(),
        _ => {
            let id = connection.as_str().unwrap();
            app.delete(&format!("/api/connections/{id}")).await.ok()
        }
    };
}

const ENDS: [&str; 3] = ["close the tab", "disconnect", "delete the connection"];

#[tokio::test]
async fn the_end_of_the_session_undoes_what_was_applied() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(ROWS).await.unwrap();
        for how in ENDS {
            let between = Between::new(db.clone()).await;
            let app = App::new().login().await;
            let edits = reviewed(&app, &between, &db, &[1, 2, 3]).await;
            let connection = edits["connectionId"].clone();
            between.deaf.store(usize::MAX, Ordering::SeqCst);
            lock(&client, 1).await;
            let applying = {
                let app = app.clone();
                tokio::spawn(async move { app.post("/api/tabs/t/edits/apply", edits).await })
            };
            until(&db.client().await, &running("new 1")).await;
            end_session(&app, how, &connection).await;
            client.batch_execute("commit").await.unwrap();
            let body = timeout(SOON, applying).await.unwrap().unwrap().json();
            let told = (&body["error"]["message"], &body["index"]);
            assert_eq!(told, (&json!(STOPPED), &json!(null)), "{how}");
            assert_eq!(body["error"]["pg"]["kind"], "cancelled");
            assert_eq!(written(&client).await, 0, "{how}");
        }
    })
    .await;
}

/// They wait for a statement of their tab, and get the session only when that has ended.
#[tokio::test]
async fn changes_that_wait_are_not_applied_after_the_end_of_the_session() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(ROWS).await.unwrap();
        for how in ENDS {
            let between = Between::new(db.clone()).await;
            let app = App::new().login().await;
            let edits = reviewed(&app, &between, &db, &[1]).await;
            let connection = edits["connectionId"].clone();
            let script = "do $$ begin perform pg_sleep(60); end $$";
            let script = json!({ "connectionId": connection, "script": script });
            let end = async {
                until(&client, &running("pg_sleep(60)")).await;
                let apply = app.post("/api/tabs/t/edits/apply", edits);
                let end = async {
                    sleep(Duration::from_millis(500)).await;
                    end_session(&app, how, &connection).await;
                };
                tokio::join!(apply, end).0
            };
            let (_, reply) = tokio::join!(app.post("/api/tabs/t/run", script), end);
            let why = match how {
                "delete the connection" => "The connection was deleted, so nothing was run.",
                _ => "This tab's connection was closed, so nothing was run.",
            };
            assert_eq!(reply.status, 422);
            let body = reply.json();
            // Not `apply_unknown`, because it has not begun.
            let told = (&body["error"]["code"], &body["error"]["message"], &body["index"]);
            assert_eq!(told, (&json!("postgres"), &json!(why), &json!(null)), "{how}");
            assert_eq!(written(&client).await, 0, "{how}");
        }
    })
    .await;
}

/// The request to apply is no larger than the one for the review, apart from the digest.
#[tokio::test]
async fn what_can_be_reviewed_can_be_applied() {
    both(|db| async move {
        const LIMIT: usize = 16 * 1024 * 1024;
        let client = db.client().await;
        client.batch_execute(ROWS).await.unwrap();
        let between = Between::new(db.clone()).await;
        let app = App::new().login().await;
        let mut edits = reviewed(&app, &between, &db, &[1]).await;
        edits.as_object_mut().unwrap().remove("digest");
        edits["changes"][0]["set"]["a"] = json!("");
        let filled = |more: usize| {
            let mut edits = edits.clone();
            let length = LIMIT - edits.to_string().len() + more;
            edits["changes"][0]["set"]["a"] = json!("x".repeat(length));
            edits
        };
        let too_large = app.post("/api/tabs/t/edits/preview", filled(1)).await;
        assert_eq!(too_large.status, 413);
        let mut largest = filled(0);
        let review = app.post("/api/tabs/t/edits/preview", largest.clone()).await.ok().json();
        largest["digest"] = review["digest"].clone();
        app.post("/api/tabs/t/edits/apply", largest).await.ok();
        assert_eq!(written(&client).await, 1);
    })
    .await;
}

/// The same rows can also be in the database that the connection leads to later, such as a copy.
#[tokio::test]
async fn changes_go_only_where_they_were_reviewed() {
    both(|db| async move {
        let copy = db.another().await;
        for db in [&db, &copy] {
            db.client()
                .await
                .batch_execute("create table t(id int primary key, a text)")
                .await
                .unwrap();
        }
        let app = App::new().login().await;
        let id = app.post("/api/connections", form(&db)).await.ok().json()["id"].clone();
        let connection = format!("/api/connections/{}", id.as_str().unwrap());
        let insert = json!({ "type": "insert", "values": { "id": "1", "a": "new" } });
        let mut edits =
            json!({ "connectionId": id, "schema": "public", "table": "t", "changes": [insert] });
        let review = app.post("/api/tabs/t/edits/preview", edits.clone()).await.ok().json();
        edits["digest"] = review["digest"].clone();

        app.put(&connection, form(&copy)).await.ok();
        let refused = app.post("/api/tabs/t/edits/apply", edits.clone()).await;
        assert_eq!(refused.status, 409);
        let error = refused.json()["error"].clone();
        assert_eq!(error["code"], "target_changed");
        let place = |db: &TestDb| db.config.place();
        assert_eq!(review["place"], place(&db));
        assert!(error["message"].as_str().unwrap().contains(&place(&copy)), "{error}");
        let count = async |db: &TestDb| written(&db.client().await).await;
        assert_eq!((count(&db).await, count(&copy).await), (0, 0));

        // What does not lead elsewhere needs no other review.
        let mut same = form(&db);
        same["name"] = json!("renamed");
        app.put(&connection, same).await.ok();
        app.post("/api/tabs/t/edits/apply", edits).await.ok();
        assert_eq!((count(&db).await, count(&copy).await), (1, 0));
        copy.drop().await;
    })
    .await;
}

/// Such a copy has the same versions of the rows, so those do not tell it from the original. What does is
/// the review, which names the database.
#[tokio::test]
async fn a_copy_of_the_database_takes_changes_after_another_review() {
    both(|db| async move {
        db.client().await.batch_execute(ROWS).await.unwrap();
        let statements = updates(&db, &[1]).await;
        let copy = db.duplicate().await;
        assert_eq!(updates(&copy, &[1]).await.statements, statements.statements);
        let app = App::new().login().await;
        let id = app.post("/api/connections", form(&db)).await.ok().json()["id"].clone();
        let mut edits =
            json!({ "connectionId": id, "schema": "public", "table": "t", "changes": changes(&db, &[1]).await });
        let connection = format!("/api/connections/{}", id.as_str().unwrap());
        app.put(&connection, form(&copy)).await.ok();
        let review = app.post("/api/tabs/t/edits/preview", edits.clone()).await.ok().json();
        assert_eq!(review["place"], copy.config.place());
        edits["digest"] = review["digest"].clone();
        app.post("/api/tabs/t/edits/apply", edits).await.ok();
        assert_eq!(written(&db.client().await).await, 0);
        assert_eq!(written(&copy.client().await).await, 1);
        copy.drop().await;
    })
    .await;
}

/// Postgres does not say whether it had saved by then, so Rustgres does not claim to know.
#[tokio::test]
async fn a_backend_that_ends_during_the_checks_leaves_the_end_open() {
    both(|db| async move {
        let (client, s) = (db.client().await, db.session().await);
        client.batch_execute(ROWS).await.unwrap();
        client.batch_execute(SLOW_CHECK).await.unwrap();
        let applying = apply(&s, updates(&db, &[1]).await);
        until(&client, &running("COMMIT")).await;
        let end = "select pg_terminate_backend(pid) from pg_stat_activity
            where datname = current_database() and query = 'COMMIT' and state = 'active'";
        client.query(end, &[]).await.unwrap();
        match timeout(SOON, applying).await.unwrap().unwrap() {
            Err(ApplyFail::Unknown { error }) => assert_eq!(error.kind, FailKind::Connection),
            other => panic!("{other:?}"),
        }
        assert_eq!(written(&client).await, 0);
    })
    .await;
}

/// Whenever a stop comes, the answer says what is in the table.
#[tokio::test]
async fn a_stop_at_any_moment_tells_the_truth() {
    both(|db| async move {
        let (client, s) = (db.client().await, db.session().await);
        client.batch_execute(ROWS).await.unwrap();
        // Each statement takes a little, and so does each check during `COMMIT`.
        let short = SLOW_CHECK.replace("pg_sleep(60)", "pg_sleep(0.004)");
        client.batch_execute(&short).await.unwrap();
        let before = "create trigger short before update on t for each row execute function slow()";
        client.batch_execute(before).await.unwrap();
        let (mut saved, mut stopped) = (0, 0);
        for round in 0..60 {
            let applying = apply(&s, updates(&db, &[1, 2, 3]).await);
            // From before the first statement to after the end.
            tokio::time::sleep(Duration::from_micros(round * 700)).await;
            s.cancel().await.unwrap();
            let ended = timeout(SOON, applying).await.unwrap().unwrap();
            let found = written(&client).await;
            if ended.is_ok() {
                assert_eq!(found, 3, "round {round}");
                saved += 1;
            } else {
                assert_stopped(ended);
                assert_eq!(found, 0, "round {round}");
                stopped += 1;
            }
            assert_eq!(s.tx(), Tx::Auto);
            let open = "select count(*) from pg_stat_activity
                where datname = current_database() and state like 'idle in transaction%'";
            assert_eq!(client.query_one(open, &[]).await.unwrap().get::<_, i64>(0), 0);
            client
                .batch_execute(
                    "alter table t disable trigger all; update t set a = 'old';
                    alter table t enable trigger all",
                )
                .await
                .unwrap();
        }
        assert!(saved > 0 && stopped > 0, "{saved} saved and {stopped} stopped");
    })
    .await;
}

/// A role or a database can have limits of its own. Nobody stopped anything then.
#[tokio::test]
async fn limits_of_postgres_are_told_in_its_words() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(ROWS).await.unwrap();
        let name = &db.config.database;
        let limited = async |limit: &str| {
            let reset = format!("alter database {name} reset all");
            client
                .batch_execute(&format!("{reset}; alter database {name} set {limit}"))
                .await
                .unwrap();
            db.session().await
        };
        let failed = |ended: Result<(), ApplyFail>| match ended {
            Err(ApplyFail::Error { index, error }) => {
                assert_eq!(error.kind, FailKind::Sql, "{error:?}");
                (index, error.sqlstate.clone().unwrap(), error.message.clone())
            }
            other => panic!("{other:?}"),
        };
        let statement =
            ("57014".to_owned(), "canceling statement due to statement timeout".to_owned());
        let locked = ("55P03".to_owned(), "canceling statement due to lock timeout".to_owned());

        // While a statement waits for a row.
        for (limit, (state, message)) in
            [("statement_timeout = 300", &statement), ("lock_timeout = 300", &locked)]
        {
            let s = limited(limit).await;
            let statements = updates(&db, &[1, 2]).await;
            lock(&client, 2).await;
            let ended = timeout(SOON, s.apply(&statements)).await.unwrap();
            client.batch_execute("commit").await.unwrap();
            assert_eq!(failed(ended), (Some(1), state.clone(), message.clone()));
            assert_eq!((written(&client).await, s.tx()), (0, Tx::Auto));
        }

        // While Postgres checks before it saves. It does not count that towards `statement_timeout`.
        client
            .batch_execute("create table other(id int); insert into other values (1)")
            .await
            .unwrap();
        let waits = SLOW_CHECK.replace("perform pg_sleep(60)", "perform from other for update");
        client.batch_execute(&waits).await.unwrap();
        let s = limited("lock_timeout = 300").await;
        let statements = updates(&db, &[1]).await;
        client.batch_execute("begin; select from other for update").await.unwrap();
        let ended = timeout(SOON, s.apply(&statements)).await.unwrap();
        client.batch_execute("commit").await.unwrap();
        assert_eq!(failed(ended), (None, locked.0, locked.1));
        assert_eq!((written(&client).await, s.tx()), (0, Tx::Auto));
    })
    .await;
}

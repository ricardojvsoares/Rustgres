mod common;

use common::{TestDb, both, run};
use rustgres::{
    pg::{
        connect::ConnConfig,
        event::{FailKind, Tx},
        session::Session,
    },
    store::SslMode,
};
use serde_json::json;
use std::time::{Duration, Instant};

async fn count(db: &TestDb, table: &str) -> i64 {
    let row = db.client().await.query_one(&format!("select count(*) from {table}"), &[]).await;
    row.unwrap().get(0)
}

#[tokio::test]
async fn small_select() {
    both(|db| async move {
        let s = db.session().await;
        let out = run(&s, "select 1 as a, null, ''").await.ok();
        assert_eq!(out.rows(), [&json!(["1", null, ""])]);
        assert_eq!(out.one("columns")["columns"][0], json!({ "name": "a", "typeName": "int4" }));
        assert_eq!(out.one("done")["rows"], 1);
        assert_eq!(out.one("done")["end"], "all");
        assert_eq!(out.one("tx")["state"], "auto");
        assert_eq!(s.tx(), Tx::Auto);
    })
    .await;
}

#[tokio::test]
async fn duplicate_and_missing_columns() {
    both(|db| async move {
        let s = db.session().await;
        let out = run(&s, "select 1 as a, 2 as a").await.ok();
        assert_eq!(out.rows(), [&json!(["1", "2"])]);
        assert_eq!(out.one("columns")["columns"].as_array().unwrap().len(), 2);
        let out = run(&s, "select").await.ok();
        assert_eq!(out.rows(), [&json!([])]);
        assert_eq!(out.one("columns")["columns"], json!([]));
    })
    .await;
}

#[tokio::test]
async fn long_select_stops_after_one_page() {
    both(|db| async move {
        let s = db.session().await;
        let out = run(&s, "select g from generate_series(1,600) g").await.ok();
        assert_eq!(out.rows().len(), 500);
        assert_eq!(out.one("done")["end"], "more");
        assert!(out.one("columns")["resultId"].is_u64());
        assert_eq!(s.tx(), Tx::Auto);
    })
    .await;
}

#[tokio::test]
async fn script_runs_every_statement() {
    both(|db| async move {
        let s = db.session().await;
        let script = "create table t(a int); insert into t values (1),(2) returning a; \
                      select count(*) from t";
        let out = run(&s, script).await.ok();
        assert_eq!(out.all("statement").len(), 3);
        assert_eq!(out.rows(), [&json!(["1"]), &json!(["2"]), &json!(["2"])]);
        assert_eq!(out.all("done")[1]["rows"], 2);
        assert_eq!(out.all("columns")[0].get("resultId"), None);
    })
    .await;
}

#[tokio::test]
async fn queries_a_cursor_cannot_run_run_directly_once() {
    both(|db| async move {
        let s = db.session().await;
        run(&s, "create table t(a int)").await.ok();
        let write = "with x as (insert into t values (3) returning a) select * from x";
        let out = run(&s, write).await.ok();
        assert_eq!(out.rows(), [&json!(["3"])]);
        assert_eq!(count(&db, "t").await, 1);
        assert_eq!(run(&s, "select * from t for update").await.ok().rows().len(), 1);

        run(&s, &format!("begin; {write}; commit")).await.ok();
        assert_eq!(count(&db, "t").await, 2);
        assert_eq!(s.tx(), Tx::Auto);
    })
    .await;
}

#[tokio::test]
async fn direct_results_are_limited_but_complete() {
    both(|db| async move {
        let s = db.session().await;
        run(&s, "create table t(a int)").await.ok();
        let sql = "insert into t select generate_series(1,10050) returning a";
        let out = run(&s, sql).await.ok();
        assert_eq!(out.rows().len(), 10_000);
        assert_eq!(out.one("done")["rows"], 10_050);
        assert_eq!(out.one("done")["end"], "discarded");
        assert_eq!(count(&db, "t").await, 10_050);
    })
    .await;
}

#[tokio::test]
async fn error_has_position_and_stops_the_script() {
    both(|db| async move {
        let s = db.session().await;
        let out = run(&s, "select '😀é', nope; select 2").await;
        let error = &out.one("failed")["error"];
        assert_eq!(error["position"], 14);
        assert_eq!(error["sqlstate"], "42703");
        assert_eq!(error["kind"], "sql");
        assert_eq!(out.all("statement").len(), 1);
        let out = run(&s, "select 1; select 1/0").await;
        assert_eq!(out.one("failed")["index"], 1);
        assert_eq!(out.one("failed")["error"]["sqlstate"], "22012");
        run(&s, "select 1").await.ok();
    })
    .await;
}

#[tokio::test]
async fn transaction_state_follows_statements() {
    both(|db| async move {
        let s = db.session().await;
        run(&s, "begin; create table t(a int primary key deferrable initially deferred)")
            .await
            .ok();
        assert_eq!(s.tx(), Tx::Open);
        let out = run(&s, "select nope").await;
        assert_eq!(out.one("tx")["state"], "failed");
        let out = run(&s, "select 1").await;
        assert_eq!(out.one("failed")["error"]["sqlstate"], "25P02");
        let out = run(&s, "commit").await.ok();
        assert!(out.one("notice")["message"].as_str().unwrap().contains("rolled back"));
        assert_eq!(s.tx(), Tx::Auto);

        run(&s, "begin; savepoint a; select 1").await.ok();
        run(&s, "select nope").await;
        run(&s, "rollback to a").await.ok();
        assert_eq!(s.tx(), Tx::Open);
        run(&s, "commit and chain").await.ok();
        assert_eq!(s.tx(), Tx::Open);
        run(&s, "rollback").await.ok();
        assert_eq!(s.tx(), Tx::Auto);

        // A failed COMMIT ends the transaction.
        run(&s, "create table t(a int primary key deferrable initially deferred)").await.ok();
        let out = run(&s, "begin; insert into t values (1),(1); commit").await;
        assert_eq!(out.one("failed")["error"]["sqlstate"], "23505");
        assert_eq!(s.tx(), Tx::Auto);
        run(&s, "select 1").await.ok();
    })
    .await;
}

#[tokio::test]
async fn statements_that_refuse_transactions_work() {
    both(|db| async move {
        let s = db.session().await;
        run(&s, "vacuum").await.ok();
        run(&s, "create type mood as enum ('ok'); select 'ok'::mood; discard all").await.ok();
        run(&s, "create type mood2 as enum ('ok'); select 'ok'::mood2, '{a}'::text[]").await.ok();
    })
    .await;
}

#[tokio::test]
async fn discard_and_deallocate_all_reset_the_users_state() {
    both(|db| async move {
        let s = db.session().await;
        for reset in [
            "discard all",
            "deallocate all; reset all; drop table temp_t",
            "begin; deallocate all; reset all; drop table temp_t; commit",
        ] {
            run(&s, "prepare p as select 1; set work_mem = '7MB'; create temp table temp_t()")
                .await
                .ok();
            run(&s, reset).await.ok();
            let out = run(&s, "execute p").await;
            assert_eq!(out.one("failed")["error"]["sqlstate"], "26000", "{reset}");
            assert_ne!(run(&s, "show work_mem").await.ok().rows()[0][0], "7MB");
            assert_eq!(
                run(&s, "select to_regclass('temp_t')").await.ok().rows()[0][0],
                json!(null)
            );
        }
    })
    .await;
}

#[tokio::test]
async fn unsupported_statements_are_rejected() {
    both(|db| async move {
        let s = db.session().await;
        let out = run(&s, "select $1::int").await;
        let error = &out.one("failed")["error"];
        assert_eq!(error["kind"], "rejected");
        assert!(error["message"].as_str().unwrap().contains("parameters"));
        run(&s, "create table t(a int)").await.ok();
        assert_eq!(run(&s, "copy t from stdin").await.one("failed")["error"]["kind"], "rejected");
        run(&s, "select 1").await.ok();
        assert_eq!(s.tx(), Tx::Auto);
    })
    .await;
}

#[tokio::test]
async fn notices_are_forwarded() {
    both(|db| async move {
        let s = db.session().await;
        let out = run(&s, "do $$ begin raise notice 'hi'; end $$").await.ok();
        assert_eq!(out.one("notice")["message"], "hi");
        assert_eq!(out.one("notice")["severity"], "NOTICE");
    })
    .await;
}

#[tokio::test]
async fn large_cells_are_shortened() {
    both(|db| async move {
        let s = db.session().await;
        let out = run(&s, "select 'a' || repeat('é', 6000)").await.ok();
        assert_eq!(out.rows()[0][0].as_str().unwrap().len(), 12_001);
        assert_eq!(out.one("done")["open"], false);

        // The first megabyte of long values is complete. Later ones are shortened.
        let sql =
            "select 'a' || repeat('é', 6000), repeat('x', 10240) from generate_series(1, 100)";
        let out = run(&s, sql).await.ok();
        assert!(out.rows()[0][0].is_string());
        let last = out.rows()[99].clone();
        assert_eq!(last[0]["bytes"], 12_001);
        assert_eq!(last[0]["short"].as_str().unwrap().len(), 10_239);
        assert_eq!(last[1].as_str().unwrap().len(), 10_240);

        // The result stays open, so that they can be read in full.
        assert_eq!(
            (&out.one("done")["end"], &out.one("done")["open"]),
            (&json!("all"), &json!(true))
        );
        let id = out.one("columns")["resultId"].as_u64().unwrap();
        assert_eq!(s.cell(id, 99, 0).await.unwrap().unwrap().len(), 12_001);
    })
    .await;
}

#[tokio::test]
async fn earlier_results_keep_their_first_page() {
    both(|db| async move {
        let s = db.session().await;
        let out = run(&s, "select g from generate_series(1,600) g; select 1").await.ok();
        assert_eq!(out.all("done")[0]["end"], "firstPage");
        assert_eq!(out.rows().len(), 501);
    })
    .await;
}

#[tokio::test]
async fn read_only_connections_refuse_writes() {
    both(|mut db| async move {
        db.config.read_only = true;
        let s = db.session().await;
        let out = run(&s, "reset all; create table z(a int)").await;
        assert_eq!(out.one("failed")["error"]["sqlstate"], "25006");
    })
    .await;
}

#[tokio::test]
async fn connection_failures_are_explained() {
    both(|db| async move {
        let mut config = db.config.clone();
        config.port = 1;
        let started = Instant::now();
        assert_eq!(Session::open(&config).await.err().unwrap().kind, FailKind::Refused);
        assert!(started.elapsed() < Duration::from_secs(10));

        let mut config = db.config.clone();
        config.password = Some("wrong".into());
        let fail = Session::open(&config).await.err().unwrap();
        assert_eq!(fail.sqlstate.as_deref(), Some("28P01"));

        let mut config = db.config.clone();
        config.ssl_mode = SslMode::Require;
        assert!(Session::open(&config).await.is_err());
        config.ssl_mode = SslMode::Prefer;
        assert!(Session::open(&config).await.is_ok());
    })
    .await;
}

#[test]
fn urls_are_parsed() {
    let c = ConnConfig::from_url("postgres://u:p%40x@h:5433/d?sslmode=require").unwrap();
    assert_eq!((c.host.as_str(), c.port, c.database.as_str()), ("h", 5433, "d"));
    assert_eq!((c.user.as_str(), c.password), ("u", Some("p@x".into())));
    assert_eq!(c.ssl_mode, SslMode::Require);
    let c =
        ConnConfig::from_url("postgresql://me@h?application_name=x&sslmode=verify-full").unwrap();
    assert_eq!((c.port, c.database.as_str(), c.password), (5432, "me", None));
    assert_eq!(c.ssl_mode, SslMode::VerifyFull);
    assert_eq!(ConnConfig::from_url("postgres://h/d").unwrap().ssl_mode, SslMode::Prefer);
    for bad in ["mysql://h/d", "h", "postgres://h/d?sslmode=maybe"] {
        assert!(ConnConfig::from_url(bad).is_err(), "{bad}");
    }
}

/// An `@` that is not written as a code moves a part of the password into the name of the host or
/// the database, and a `?` moves it into the options.
#[test]
fn an_address_that_can_be_read_in_two_ways_is_refused() {
    for bad in [
        "postgres://ana:pa@ss@db/shop",
        "postgres://ana:pa@ss/x@db/shop",
        "postgres://ana:pa@x/ss@db/shop",
        "postgres://ana:pa@x:55/ss@db/shop",
        "postgres://ana:pa@ss:5@db/shop",
        "postgres://ana:pa@ss,x@db/shop",
        "postgres://ana:pa@@db/shop",
        "postgres://ana:pa@ss?x@db/shop",
        "postgres://ana:4711?ss@db/shop",
        "postgres://ana:4711?ss@db/shop?application_name=me@work",
        "postgres://ana:4711?x=ss@db/shop",
        "postgres://ana:47/11?ss&x=y@db/shop",
        "postgres://ana@mail.example:pa@db/shop",
        "postgres://ana:pa@db/sh@op",
    ] {
        let message = "It is not clear what an @ in this address belongs to. In the user, \
                       password, database and options, write @ as %40, : as %3A, / as %2F, ? as \
                       %3F, # as %23 and % as %25.";
        assert_eq!(ConnConfig::from_url(bad).unwrap_err(), message, "{bad}");
    }

    let read = |url: &str| {
        let c = ConnConfig::from_url(url).unwrap_or_else(|e| panic!("{url}: {e}"));
        let password = c.password.map(|password| password.expose().clone());
        (c.user, password.unwrap_or_default(), c.host, c.port, c.database)
    };
    let is = |user: &str, password: &str, host: &str, port, database: &str| {
        (user.into(), password.into(), host.into(), port, database.into())
    };
    let codes = "postgres://a%40b:%40%3A%2F%3F%23%25@db/sh%40op";
    assert_eq!(read(codes), is("a@b", "@:/?#%", "db", 5432, "sh@op"));
    // These stay in the password, so nothing is moved.
    assert_eq!(read("postgres://ana:a:b/c#d%@db/shop"), is("ana", "a:b/c#d%", "db", 5432, "shop"));
    assert_eq!(read("postgres://ana:pa@[::1]:5433/shop"), is("ana", "pa", "::1", 5433, "shop"));
    assert_eq!(read("postgres://ana:pa@[fe80::1]/shop"), is("ana", "pa", "fe80::1", 5432, "shop"));
    assert_eq!(read("postgres://ana@db"), is("ana", "", "db", 5432, "ana"));
    assert_eq!(read("postgres://db:5433/shop"), is("postgres", "", "db", 5433, "shop"));
    // The value of an option may have an `@`.
    for options in [
        "application_name=me@work",
        "sslmode=require&application_name=me@work@home",
        "options=-csearch_path%3Da@b&connect_timeout=5",
        "sslrootcert=/certs/a@b.pem&schema=public",
    ] {
        let url = format!("postgres://ana:pa@db/shop?{options}");
        assert_eq!(read(&url), is("ana", "pa", "db", 5432, "shop"), "{options}");
        let url = format!("postgres://db/shop?{options}");
        assert_eq!(read(&url), is("postgres", "", "db", 5432, "shop"), "{options}");
    }
}

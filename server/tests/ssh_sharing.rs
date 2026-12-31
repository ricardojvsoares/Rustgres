//! One tunnel for each saved connection: who shares it, and what becomes of it and its users when
//! the connection is changed or deleted.

mod common;

use common::{
    TestDb,
    app::{App, form, running, sleeping, until},
    both,
    ssh::{Line, Odd, Running, file, made_public},
    word,
};
use serde_json::{Value, json};
use std::{
    pin::pin,
    time::{Duration, Instant},
};
use tokio::time::sleep;

const CHANGED: &str =
    "The connection's settings were changed, so this tab's connection was closed.";

/// The database's connection through this line, without its secrets when it is saved already.
fn behind(db: &TestDb, line: &Line) -> Value {
    let server = line.server();
    let mut form = form(db);
    form["ssh"] = json!({
        "host": server.host, "port": server.port, "user": server.user, "login": "key",
        "privateKey": file("ed25519-openssh.plain"),
        "approvedKey": file("host-a-ed25519.pub"),
    });
    form
}

/// A logged-in app with this connection, and its id.
async fn connected(form: Value) -> (App, String) {
    let app = App::new().login().await;
    let saved = app.post("/api/connections", form).await.ok().json();
    let id = saved["id"].as_str().unwrap().to_owned();
    (app, id)
}

async fn run(app: &App, id: &str, tab: &str, script: &str) -> common::Output {
    let body = json!({ "connectionId": id, "script": script });
    app.post(&format!("/api/tabs/{tab}/run"), body).await.ok().lines()
}

async fn begin_import(app: &App, id: &str) -> String {
    let columns = json!([{ "from": "a", "to": "a" }]);
    let request = json!({ "schema": "public", "table": "t", "format": { "type": "csv" },
        "columns": columns, "seen": ["a"] });
    let begun = app.post(&format!("/api/connections/{id}/imports"), request).await.ok().json();
    format!("/api/imports/{}/chunks/0", begun["id"].as_str().unwrap())
}

async fn tree(app: &App, id: &str) -> common::app::Response {
    app.get(&format!("/api/connections/{id}/catalog/schemas")).await
}

#[tokio::test]
async fn all_who_need_the_tunnel_at_once_share_one_login() {
    both(|db| async move {
        db.client().await.batch_execute("create table t(a int)").await.unwrap();
        let line = Line::new().await;
        let (app, id) = connected(behind(&db, &line)).await;
        let tabs = futures_util::future::join_all((0..8).map(|n| {
            let (app, id) = (&app, &id);
            async move { run(app, id, &format!("t{n}"), "select 1").await.ok() }
        }));
        let (_, tree, _) = tokio::join!(tabs, tree(&app, &id), begin_import(&app, &id));
        tree.ok();
        assert_eq!(line.made(), 1);
        // A test has a tunnel of its own, and closes it.
        let mut same = behind(&db, &line);
        same["id"] = json!(id);
        app.post("/api/connections/test", same).await.ok();
        assert_eq!(line.made(), 2);
        while line.open() > 1 {
            sleep(Duration::from_millis(20)).await;
        }
        run(&app, &id, "t0", "select 1").await.ok();
        assert_eq!(line.made(), 2);
    })
    .await;
}

#[tokio::test]
async fn a_change_that_does_not_concern_the_way_keeps_everything() {
    both(|db| async move {
        let line = Line::new().await;
        let (app, id) = connected(behind(&db, &line)).await;
        run(&app, &id, "t", "create temp table mine as select 1").await.ok();
        let mut renamed = behind(&db, &line);
        (renamed["name"], renamed["color"]) = (json!("other"), json!("red"));
        app.put(&format!("/api/connections/{id}"), renamed).await.ok();
        run(&app, &id, "t", "select * from mine").await.ok();
        assert_eq!(line.made(), 1);
    })
    .await;
}

#[tokio::test]
async fn after_a_change_everybody_moves_to_the_new_tunnel() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int)").await.unwrap();
        let (old, new) = (Line::new().await, Line::new().await);
        let (app, id) = connected(behind(&db, &old)).await;
        run(&app, &id, "idle", "select 1").await.ok();
        run(&app, &id, "open", "begin; insert into t values (1)").await.ok();
        tree(&app, &id).await.ok();
        let part = begin_import(&app, &id).await;

        // What runs goes on to its end.
        let slow = run(&app, &id, "busy", "select 'done', pg_sleep(2)");
        let change = async {
            until(&client, &running("FETCH")).await;
            app.put(&format!("/api/connections/{id}"), behind(&db, &new)).await.ok();
        };
        let (slow, ()) = tokio::join!(slow, change);
        assert_eq!(slow.ok().rows()[0][0], "done");
        // Everything else has closed meanwhile, without another request.
        old.until_closed().await;
        assert_eq!((old.made(), new.made()), (1, 0));

        run(&app, &id, "idle", "select 1").await.ok();
        assert_eq!(new.made(), 1);
        let body = json!({ "connectionId": id, "script": "select 1" });
        let lost = app.post("/api/tabs/open/run", body).await;
        assert_eq!(
            (lost.status.as_u16(), &lost.json()["error"]["message"]),
            (422, &json!(CHANGED))
        );
        let rows = run(&app, &id, "open", "select * from t").await.ok();
        assert!(rows.rows().is_empty(), "the transaction was rolled back");
        let import = app.put_bytes(&part, "a\n1\n").await;
        assert_eq!(
            (import.status.as_u16(), &import.json()["error"]["code"]),
            (410, &json!("import_ended"))
        );
        tree(&app, &id).await.ok();
        run(&app, &id, "busy", "select 1").await.ok();
        assert_eq!((old.made(), new.made()), (1, 1));
    })
    .await;
}

#[tokio::test]
async fn deleting_a_connection_closes_all_its_tunnels() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int)").await.unwrap();
        let (old, new) = (Line::new().await, Line::new().await);
        let (app, id) = connected(behind(&db, &old)).await;
        let path = format!("/api/connections/{id}");
        let tab = json!({ "connectionId": id, "title": "query1", "sql": "", "position": 0,
            "revision": 0 });
        app.put("/api/tabs/before", tab.clone()).await.ok();
        app.put("/api/tabs/busy", tab).await.ok();
        // This one still uses the tunnel from before the change.
        let mut before = pin!(run(&app, &id, "before", "do $$ begin perform pg_sleep(61); end $$"));
        let started = running("pg_sleep(61)");
        tokio::select! {
            _ = &mut before => panic!("it ended too soon"),
            () = until(&client, &started) => {}
        }
        app.put(&path, behind(&db, &new)).await.ok();
        // The browser has not saved this one.
        run(&app, &id, "open", "begin; insert into t values (2)").await.ok();
        tree(&app, &id).await.ok();
        let part = begin_import(&app, &id).await;
        assert_eq!((old.open(), new.open()), (1, 1));

        let busy = run(&app, &id, "busy", "do $$ begin perform pg_sleep(60); end $$");
        let delete = async {
            until(&client, &running("pg_sleep(60)")).await;
            app.delete(&path).await.ok();
            Instant::now()
        };
        let (busy, before, deleted) = tokio::join!(busy, before, delete);
        assert!(deleted.elapsed() < Duration::from_secs(5), "{:?}", deleted.elapsed());
        assert_eq!(busy.one("failed")["error"]["sqlstate"], "57014");
        assert_eq!(before.one("failed")["error"]["sqlstate"], "57014");
        old.until_closed().await;
        new.until_closed().await;
        assert_eq!((old.made(), new.made()), (1, 1));
        until(&client, common::importing::NO_CONNECTION).await;
        let rows = client.query("select * from t", &[]).await.unwrap();
        assert!(rows.is_empty(), "open transactions are rolled back");
        assert_eq!(app.put_bytes(&part, "a\n1\n").await.status, 410);
    })
    .await;
}

/// The database's connection through these servers, which let everybody in.
fn through(db: &TestDb, servers: &[Running]) -> Value {
    let behind = |through: Value, server: &Running| {
        json!({ "host": "127.0.0.1", "port": server.port, "user": "ana", "login": "password",
            "password": word(), "approvedKey": made_public(9), "through": through })
    };
    let mut form = form(db);
    form["ssh"] = servers.iter().fold(Value::Null, behind);
    form
}

/// The request to stop goes through the tunnel too, and takes longer than anybody waits for it.
#[tokio::test]
async fn a_tunnel_ends_after_what_ran_through_it_was_stopped() {
    end_after_a_stop(0).await;
}

/// The jump hosts have to stay as long as the server behind them.
#[tokio::test]
async fn the_whole_way_ends_after_what_ran_through_it_was_stopped() {
    end_after_a_stop(2).await;
}

async fn end_after_a_stop(jump_hosts: usize) {
    both(move |db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int)").await.unwrap();
        let later = Duration::from_secs(4);
        let mut servers = Vec::new();
        for _ in 0..jump_hosts {
            servers.push(Odd::default().start().await);
        }
        servers.push(Odd { later, ..Odd::default() }.start().await);
        let (app, id) = connected(through(&db, &servers)).await;
        let mut writes = pin!(run(&app, &id, "t", "insert into t select 1 from pg_sleep(60)"));
        let started = sleeping(1);
        tokio::select! {
            _ = &mut writes => panic!("it ended too soon"),
            () = until(&client, &started) => {}
        }
        let delete = async {
            let started = Instant::now();
            app.delete(&format!("/api/connections/{id}")).await.ok();
            assert!(started.elapsed() < later, "{:?}", started.elapsed());
        };
        let (writes, ()) = tokio::join!(writes, delete);
        assert_eq!(writes.one("failed")["error"]["sqlstate"], "57014");
        until(&client, common::importing::NO_CONNECTION).await;
        assert!(client.query("select from t", &[]).await.unwrap().is_empty());
        let stopped = Instant::now();
        while servers.iter().any(|server| server.ended() == 0) {
            assert!(stopped.elapsed() < Duration::from_secs(5), "the tunnel is still open");
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
}

/// Without a database: the SSH server takes its time to reach one, and the connection is deleted
/// meanwhile.
#[tokio::test]
async fn a_request_on_its_way_ends_with_its_connection() {
    let slow = Odd { answers_after: Some(Duration::from_secs(8)), ..Odd::default() };
    let server = slow.start().await;
    let form = json!({
        "name": "shop", "host": "127.0.0.1", "port": 1, "database": "shop", "user": "me",
        "password": "", "sslMode": "disable", "caCert": null, "readOnly": false, "color": null,
        "ssh": { "host": "127.0.0.1", "port": server.port, "user": "ana", "login": "password",
            "password": "x", "approvedKey": made_public(9) },
    });
    let (app, id) = connected(form).await;
    let body = json!({ "connectionId": id, "script": "select 1" });
    let started = Instant::now();
    let delete = async {
        while !server.heard().iter().any(|heard| heard.starts_with("open ")) {
            sleep(Duration::from_millis(20)).await;
        }
        app.delete(&format!("/api/connections/{id}")).await.ok();
    };
    let (answer, ()) = tokio::join!(app.post("/api/tabs/t/run", body.clone()), delete);
    assert_eq!(answer.status, 422);
    let message = format!("The SSH connection to 127.0.0.1:{} was lost.", server.port);
    assert_eq!(answer.json()["error"]["message"], message);
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    while server.ended() == 0 {
        assert!(started.elapsed() < Duration::from_secs(5), "the tunnel is still open");
        sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(app.post("/api/tabs/t/run", body).await.status, 404);
    assert_eq!(server.heard().iter().filter(|heard| *heard == "connected").count(), 1);
}

//! What becomes of everything that is open on a saved connection when that is changed or deleted.
//! The tests with an SSH server are in `ssh_sharing.rs`.

mod common;

use common::{
    Output, TestDb,
    app::{App, connected, form, running, until},
    both,
    importing::{NO_CONNECTION, begin, same},
    way::Way,
};
use rustgres::pg::imports::{Entry, Imports};
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
    time::sleep,
};

const CHANGED: &str =
    "The connection's settings were changed, so this tab's connection was closed.";

async fn run(app: &App, id: &str, tab: &str, script: &str) -> Output {
    let body = json!({ "connectionId": id, "script": script });
    app.post(&format!("/api/tabs/{tab}/run"), body).await.ok().lines()
}

/// The path of a result that is read in pages.
async fn open(app: &App, id: &str, tab: &str) -> String {
    let out = run(app, id, tab, "select g from generate_series(1, 2000) g").await.ok();
    format!("/api/tabs/{tab}/results/{}", out.one("columns")["resultId"])
}

/// The path of an import into the column `a` of the table `t`.
async fn begin_import(app: &App, id: &str) -> String {
    let columns = json!([{ "from": "a", "to": "a" }]);
    let request = json!({ "schema": "public", "table": "t", "format": { "type": "csv" },
        "columns": columns, "seen": ["a"] });
    let begun = app.post(&format!("/api/connections/{id}/imports"), request).await.ok().json();
    format!("/api/imports/{}", begun["id"].as_str().unwrap())
}

async fn put(app: &App, id: &str, form: &Value) {
    app.put(&format!("/api/connections/{id}"), form.clone()).await.ok();
}

/// A condition: Rustgres has this many connections to the database.
fn connections(count: usize) -> String {
    format!(
        "(SELECT count(*) = {count} FROM pg_stat_activity
          WHERE datname = current_database() AND application_name = 'Rustgres')"
    )
}

#[tokio::test]
async fn a_change_closes_what_nothing_uses() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int)").await.unwrap();
        let (app, id) = connected(&db).await;
        let result = open(&app, &id, "idle").await;
        run(&app, &id, "open", "begin; insert into t values (1)").await.ok();
        app.get(&format!("/api/connections/{id}/catalog/schemas")).await.ok();
        let import = begin_import(&app, &id).await;
        until(&client, &connections(4)).await;

        // A new name or colour closes nothing.
        let mut settings = form(&db);
        (settings["name"], settings["color"]) = (json!("other"), json!("red"));
        put(&app, &id, &settings).await;
        sleep(Duration::from_millis(500)).await;
        until(&client, &connections(4)).await;
        app.get(&format!("{result}/rows?offset=500")).await.ok().lines().ok();

        settings["readOnly"] = json!(true);
        put(&app, &id, &settings).await;
        // The page says that its tabs are still there, and asks for nothing.
        app.post("/api/ping", json!({ "tabIds": ["idle", "open"] })).await.ok();
        until(&client, NO_CONNECTION).await;

        let page = app.get(&format!("{result}/rows?offset=1000")).await.ok().lines();
        assert_eq!(page.one("failed")["error"]["kind"], "expired");
        assert_eq!(app.get(&format!("{result}/count")).await.json()["error"]["code"], "expired");
        let export = json!({ "format": "csv", "name": "t" });
        let export = app.post(&format!("{result}/exports"), export).await;
        assert_eq!(export.json()["error"]["code"], "expired");

        let out = run(&app, &id, "idle", "show default_transaction_read_only").await.ok();
        assert_eq!(out.rows(), [&json!(["on"])]);
        assert!(out.one("notice")["message"].as_str().unwrap().contains("reopened"));
        let body = json!({ "connectionId": id, "script": "select 1" });
        let lost = app.post("/api/tabs/open/run", body).await;
        assert_eq!(
            (lost.status.as_u16(), &lost.json()["error"]["message"]),
            (422, &json!(CHANGED))
        );
        assert!(run(&app, &id, "open", "select * from t").await.ok().rows().is_empty());
        let part = app.put_bytes(&format!("{import}/chunks/0"), "a\n1\n").await;
        let message = "The connection's settings were changed, so the import was undone.";
        assert_eq!(
            (part.status.as_u16(), &part.json()["error"]["message"]),
            (410, &json!(message))
        );
    })
    .await;
}

#[tokio::test]
async fn an_export_that_was_ordered_or_runs_is_finished() {
    both(|db| async move {
        let client = db.client().await;
        let (app, id) = connected(&db).await;
        let result = open(&app, &id, "t").await;
        let order = json!({ "format": "csv", "name": "t" });
        let order = app.post(&format!("{result}/exports"), order).await.ok().json();
        let key = format!("/api/tabs/t/exports/{}", order["key"].as_str().unwrap());
        let mut settings = form(&db);
        settings["readOnly"] = json!(true);
        put(&app, &id, &settings).await;
        sleep(Duration::from_millis(500)).await;
        let file = format!("{key}/file");
        let file = app.get(&file).await.ok();
        assert_eq!(file.body.iter().filter(|byte| **byte == b'\n').count(), 2001);
        assert_eq!(app.get(&key).await.ok().json(), json!({ "rows": 2000, "error": null }));
        until(&client, NO_CONNECTION).await;

        let slow =
            "select g, case when g > 1990 then pg_sleep(0.2) end from generate_series(1, 2000) g";
        let out = run(&app, &id, "t", slow).await.ok();
        let path = format!("/api/tabs/t/results/{}/exports", out.one("columns")["resultId"]);
        let order = json!({ "format": "csv", "name": "t" });
        let order = app.post(&path, order).await.ok().json();
        let path = format!("/api/tabs/t/exports/{}/file", order["key"].as_str().unwrap());
        settings["readOnly"] = json!(false);
        let change = async {
            until(&client, &running("FETCH")).await;
            put(&app, &id, &settings).await;
        };
        let (file, ()) = tokio::join!(app.get(&path), change);
        assert_eq!(file.ok().body.iter().filter(|byte| **byte == b'\n').count(), 2001);
        until(&client, NO_CONNECTION).await;
    })
    .await;
}

/// The page may ask how its export ended when the file is there already.
#[tokio::test]
async fn an_export_that_has_ended_can_still_be_asked_about_after_a_change() {
    both(|db| async move {
        let client = db.client().await;
        let (app, id) = connected(&db).await;
        let mut settings = form(&db);
        for (is_asked, read_only) in [(true, true), (false, false)] {
            let result = open(&app, &id, "t").await;
            let order = json!({ "format": "csv", "name": "t" });
            let order = app.post(&format!("{result}/exports"), order).await.ok().json();
            let key = format!("/api/tabs/t/exports/{}", order["key"].as_str().unwrap());
            settings["readOnly"] = json!(read_only);
            put(&app, &id, &settings).await;
            app.get(&format!("{key}/file")).await.ok();
            let ended = Instant::now();
            if is_asked {
                sleep(Duration::from_millis(700)).await;
                assert_eq!(app.get(&key).await.ok().json(), json!({ "rows": 2000, "error": null }));
            }
            until(&client, NO_CONNECTION).await;
            // Nobody has to wait once it was told, and it does not wait for ever.
            let limit = if is_asked { 2 } else { 7 };
            assert!(ended.elapsed() < Duration::from_secs(limit), "{:?}", ended.elapsed());
        }
    })
    .await;
}

#[tokio::test]
async fn an_import_that_is_being_saved_is_finished() {
    both(|db| async move {
        let client = db.client().await;
        let slow = "create table t(a int);
            create function slow() returns trigger language plpgsql
                as $$ begin perform pg_sleep(1); return new; end $$;
            create trigger slow before insert on t for each row execute function slow()";
        client.batch_execute(slow).await.unwrap();
        let (app, id) = connected(&db).await;
        let import = begin_import(&app, &id).await;
        app.put_bytes(&format!("{import}/chunks/0"), "a\n1\n").await.ok();
        let mut settings = form(&db);
        settings["readOnly"] = json!(true);
        let change = async {
            until(&client, &running("INSERT INTO")).await;
            put(&app, &id, &settings).await;
        };
        let finish = format!("{import}/finish");
        let (saved, ()) = tokio::join!(app.post(&finish, json!({ "parts": 1 })), change);
        assert_eq!(saved.ok().json()["inserted"], 1);
        until(&client, NO_CONNECTION).await;
        // Asking again gives the same answer.
        assert_eq!(app.post(&finish, json!({ "parts": 1 })).await.ok().json()["inserted"], 1);
    })
    .await;
}

/// The address of a way to this server that takes a second to begin.
async fn slow_way(db: &TestDb) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = (db.config.host.clone(), db.config.port);
    tokio::spawn(async move {
        loop {
            let (mut near, _) = listener.accept().await.unwrap();
            let server = server.clone();
            tokio::spawn(async move {
                sleep(Duration::from_secs(1)).await;
                let mut far = TcpStream::connect(server).await.unwrap();
                let _ = copy_bidirectional(&mut near, &mut far).await;
            });
        }
    });
    port
}

/// The change cannot see them yet.
#[tokio::test]
async fn what_was_opening_during_a_change_closes_after_its_work() {
    both(|db| async move {
        let client = db.client().await;
        let mut settings = form(&db);
        (settings["host"], settings["port"]) = (json!("127.0.0.1"), json!(slow_way(&db).await));
        let app = App::new().login().await;
        let saved = app.post("/api/connections", settings.clone()).await.ok().json();
        let id = saved["id"].as_str().unwrap();
        settings["readOnly"] = json!(true);
        let change = async {
            sleep(Duration::from_millis(400)).await;
            put(&app, id, &settings).await;
        };
        let tree = format!("/api/connections/{id}/catalog/schemas");
        let (out, tree, ()) =
            tokio::join!(run(&app, id, "t", "select 'done'"), app.get(&tree), change);
        assert_eq!(out.ok().rows(), [&json!(["done"])]);
        tree.ok();
        until(&client, NO_CONNECTION).await;
    })
    .await;
}

/// Both read the table's description between the settings and the session.
#[tokio::test]
async fn a_slow_look_at_a_table_leaves_the_session_of_a_later_request() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int primary key)").await.unwrap();
        let insert = json!([{ "type": "insert", "values": { "a": "1" } }]);
        for work in ["table", "edits/apply"] {
            let way = Way::to(&db).await;
            let mut settings = form(&db);
            (settings["host"], settings["port"]) = (json!(way.config.host), json!(way.config.port));
            let app = App::new().login().await;
            let saved = app.post("/api/connections", settings).await.ok().json();
            let id = saved["id"].as_str().unwrap();
            let mut body = json!({ "connectionId": id, "schema": "public", "table": "t",
                "changes": insert });
            let preview = app.post("/api/tabs/t/edits/preview", body.clone()).await.ok().json();
            body["digest"] = preview["digest"].clone();
            // The connection for descriptions exists already.
            way.hold();
            let later = async {
                sleep(Duration::from_millis(300)).await;
                put(&app, id, &form(&db)).await;
                run(&app, id, "t", "begin; insert into t values (2)").await.ok();
                way.release();
            };
            let path = format!("/api/tabs/t/{work}");
            let (refused, ()) = tokio::join!(app.post(&path, body), later);
            assert_eq!(
                (refused.status.as_u16(), &refused.json()["error"]["message"]),
                (422, &json!("This tab got another connection meanwhile, so nothing was run."))
            );
            run(&app, id, "t", "commit").await.ok();
            let rows = client.query("delete from t returning a", &[]).await.unwrap();
            assert_eq!(rows.iter().map(|row| row.get(0)).collect::<Vec<i32>>(), [2]);
        }
    })
    .await;
}

/// The settings are right again before the next request, but the import is gone.
#[tokio::test]
async fn an_import_that_was_undone_says_why_when_the_change_was_taken_back() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int)").await.unwrap();
        let (app, id) = connected(&db).await;
        let import = begin_import(&app, &id).await;
        app.put_bytes(&format!("{import}/chunks/0"), "a\n1\n").await.ok();
        let mut settings = form(&db);
        settings["readOnly"] = json!(true);
        put(&app, &id, &settings).await;
        until(&client, NO_CONNECTION).await;
        put(&app, &id, &form(&db)).await;
        let message = "The connection's settings were changed, so the import was undone.";
        for _ in 0..2 {
            let part = app.put_bytes(&format!("{import}/chunks/1"), "2\n").await;
            let finish = app.post(&format!("{import}/finish"), json!({ "parts": 1 })).await;
            for refused in [part, finish] {
                assert_eq!(
                    (refused.status.as_u16(), &refused.json()["error"]["message"]),
                    (410, &json!(message))
                );
            }
        }
        app.delete(&import).await.ok();
        assert!(client.query("select from t", &[]).await.unwrap().is_empty());
    })
    .await;
}

/// Its settings are right again when the part ends.
#[tokio::test]
async fn an_import_goes_on_when_a_change_was_taken_back() {
    both(|db| async move {
        db.client().await.batch_execute("create table t(a int)").await.unwrap();
        let way = Way::to(&db).await;
        let mut far = db.clone();
        far.config = way.config.clone();
        let imports = Imports::new(Duration::from_secs(60));
        let import = begin(&far, same("csv", "t", &["a"])).await.unwrap();
        let entry = Entry { connection: "shop".into(), config: far.config.clone(), import };
        let id = imports.add(entry).unwrap();
        let entry = imports.get(&id).unwrap();
        way.hold();
        let part = tokio::spawn({
            let entry: Arc<Entry> = entry.clone();
            async move { entry.import.part(0, b"a\n1\n").await }
        });
        sleep(Duration::from_millis(200)).await;
        let mut changed = far.config.clone();
        changed.read_only = true;
        imports.follow("shop", Some(&changed));
        sleep(Duration::from_millis(200)).await;
        imports.follow("shop", Some(&far.config));
        way.release();
        part.await.unwrap().unwrap();
        sleep(Duration::from_millis(300)).await;
        entry.import.part(1, b"2\n").await.unwrap();
        assert_eq!(entry.import.finish(2).await.unwrap().inserted, 2);
    })
    .await;
}

#[tokio::test]
async fn deleting_a_connection_closes_every_session_of_it() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int)").await.unwrap();
        let (app, id) = connected(&db).await;
        let other = app.post("/api/connections", form(&db)).await.ok().json();
        let other = other["id"].as_str().unwrap();
        // The browser has saved none of these tabs.
        run(&app, &id, "open", "begin; insert into t values (1)").await.ok();
        open(&app, &id, "idle").await;
        run(&app, other, "other", "create temp table mine as select 1").await.ok();
        // This one has moved to the other connection, which the store does not know yet.
        let tab = json!({ "connectionId": id, "title": "query1", "sql": "", "position": 0,
            "revision": 0 });
        app.put("/api/tabs/moved", tab).await.ok();
        run(&app, other, "moved", "create temp table mine as select 1").await.ok();
        let busy = run(&app, &id, "busy", "do $$ begin perform pg_sleep(60); end $$");
        let delete = async {
            until(&client, &running("pg_sleep(60)")).await;
            app.delete(&format!("/api/connections/{id}")).await.ok();
        };
        let (busy, ()) = tokio::join!(busy, delete);
        assert_eq!(busy.one("failed")["error"]["sqlstate"], "57014");
        until(&client, &connections(2)).await;
        for tab in ["other", "moved"] {
            run(&app, other, tab, "select * from mine").await.ok();
        }
    })
    .await;
}

/// It has its session, but waits for a result of a tab whose server is silent.
#[tokio::test]
async fn a_statement_that_waits_is_not_run_after_its_tab_or_connection_has_ended() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int)").await.unwrap();
        let (tab, disconnect) = ("/api/tabs/t", "/api/tabs/t/disconnect");
        for how in ["close the tab", "disconnect", "delete the connection"] {
            let way = Way::to(&db).await;
            let mut settings = form(&db);
            (settings["host"], settings["port"]) = (json!(way.config.host), json!(way.config.port));
            let app = App::new().login().await;
            let saved = app.post("/api/connections", settings).await.ok().json();
            let id = saved["id"].as_str().unwrap();
            open(&app, id, "silent").await;
            way.hold();
            run(&app, id, "t", "select 1").await.ok();

            let end = async {
                sleep(Duration::from_millis(500)).await;
                match how {
                    "close the tab" => app.delete(tab).await.ok(),
                    "disconnect" => app.post(disconnect, json!({})).await.ok(),
                    _ => app.delete(&format!("/api/connections/{id}")).await.ok(),
                }
            };
            let (out, _) = tokio::join!(run(&app, id, "t", "drop table t"), end);
            let why = match how {
                "delete the connection" => "The connection was deleted, so nothing was run.",
                _ => "This tab's connection was closed, so nothing was run.",
            };
            assert_eq!(out.one("failed")["error"]["message"], why, "{how}");
            client.query("select from t", &[]).await.unwrap();
        }
    })
    .await;
}

/// The deletion cannot see them yet.
#[tokio::test]
async fn what_was_opening_when_the_connection_was_deleted_is_refused() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int)").await.unwrap();
        let mut settings = form(&db);
        (settings["host"], settings["port"]) = (json!("127.0.0.1"), json!(slow_way(&db).await));
        let app = App::new().login().await;
        let saved = app.post("/api/connections", settings).await.ok().json();
        let id = saved["id"].as_str().unwrap();
        let delete = async {
            sleep(Duration::from_millis(400)).await;
            app.delete(&format!("/api/connections/{id}")).await.ok();
        };
        let tree = format!("/api/connections/{id}/catalog/schemas");
        let imports = format!("/api/connections/{id}/imports");
        let script = json!({ "connectionId": id, "script": "insert into t values (1)" });
        let (run, tree, import, ()) = tokio::join!(
            app.post("/api/tabs/t/run", script),
            app.get(&tree),
            app.post(&imports, same("csv", "t", &["a"])),
            delete
        );
        for refused in [run, tree] {
            assert_eq!(refused.status, 404);
            assert_eq!(refused.json()["error"]["message"], "The connection was not found.");
        }
        let message = "The connection was deleted, so the import was undone.";
        assert_eq!(
            (import.status.as_u16(), &import.json()["error"]["message"]),
            (410, &json!(message))
        );
        until(&client, NO_CONNECTION).await;
        assert!(client.query("select from t", &[]).await.unwrap().is_empty());
    })
    .await;
}

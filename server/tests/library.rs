//! History, statistics and saved queries, over HTTP.

mod common;

use common::{TestDb, app::App, both};
use serde_json::{Value, json};
use std::time::Duration;

async fn connected(db: &TestDb) -> (App, String) {
    let app = App::new().login().await;
    let c = &db.config;
    let form = json!({
        "name": "shop", "host": c.host, "port": c.port, "database": c.database, "user": c.user,
        "password": db.password(), "sslMode": "disable", "caCert": null, "readOnly": false,
        "color": null, "defaultSchema": " ",
    });
    let saved = app.post("/api/connections", form).await.ok().json();
    assert_eq!(saved["defaultSchema"], json!(null));
    (app, saved["id"].as_str().unwrap().into())
}

async fn run(app: &App, connection: &str, script: &str, options: Value) -> common::Output {
    let body = json!({ "connectionId": connection, "script": script, "options": options });
    app.post("/api/tabs/t/run", body).await.ok().lines()
}

#[tokio::test]
async fn history_says_how_each_statement_ended() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        run(&app, &id, "select 1; select g from generate_series(1, 900) g", json!({})).await.ok();
        run(&app, &id, "select nope", json!({})).await;
        tokio::join!(run(&app, &id, "select pg_sleep(30)", json!({})), async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            app.post("/api/tabs/t/cancel", json!({})).await.ok()
        });
        let items = app.get("/api/history").await.ok().json();
        let field = |name: &str| -> Vec<Value> {
            items.as_array().unwrap().iter().map(|item| item[name].clone()).collect()
        };
        assert_eq!(field("status"), ["cancelled", "failed", "ok", "ok"].map(|s| json!(s)));
        assert_eq!(field("rows"), [json!(null), json!(null), json!(500), json!(1)]);
        assert_eq!(field("rowsPartial"), [false, false, true, false].map(|b| json!(b)));
        assert!(field("ms").iter().all(Value::is_i64), "{items}");
        assert_eq!(items[0]["connectionId"], json!(id));

        let failed = app.get("/api/history?status=failed").await.ok().json();
        assert_eq!(
            (failed.as_array().unwrap().len(), &failed[0]["sql"]),
            (1, &json!("select nope"))
        );
        let before = format!("/api/history?limit=1&before={}", items[1]["id"]);
        assert_eq!(app.get(&before).await.ok().json()[0]["id"], items[2]["id"]);

        let entry = format!("/api/history/{}", items[3]["id"]);
        app.put(&entry, json!({ "pinned": true })).await.ok();
        assert_eq!(app.get("/api/history?pinned=true").await.ok().json()[0]["sql"], "select 1");
        app.delete(&format!("/api/history/{}", items[0]["id"])).await.ok();
        assert_eq!(app.delete(&format!("/api/history/{}", items[0]["id"])).await.status, 404);
        let cleared = app.delete(&format!("/api/history?connectionId={id}")).await.ok().json();
        assert_eq!(cleared, json!({ "deleted": 2 }));
        let cleared = app.delete("/api/history?pinned=true").await.ok().json();
        assert_eq!(cleared, json!({ "deleted": 1 }));
    })
    .await;
}

#[tokio::test]
async fn run_options_come_from_the_browser() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let options = json!({ "rowLimit": 3, "autocommit": false, "timeoutMs": 60000 });
        let out = run(&app, &id, "select generate_series(1, 9)", options).await.ok();
        assert_eq!((out.rows().len(), &out.one("tx")["state"]), (3, &json!("open")));
    })
    .await;
}

#[tokio::test]
async fn statistics_and_runs_are_served() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        for _ in 0..2 {
            run(&app, &id, "select 1", json!({})).await.ok();
        }
        let stats = app.get(&format!("/api/statistics?connectionId={id}")).await.ok().json();
        assert_eq!((&stats[0]["sql"], &stats[0]["runs"]), (&json!("select 1"), &json!(2)));
        let body = json!({ "connectionId": id, "sql": "select 1" });
        let runs = app.post("/api/statistics/runs", body).await.ok().json();
        assert_eq!(runs.as_array().unwrap().len(), 2);
    })
    .await;
}

#[tokio::test]
async fn saved_queries_are_managed() {
    let app = App::new().login().await;
    let query = json!({ "name": " Late orders ", "folder": " Reports ", "sql": "select 1" });
    let saved = app.post("/api/saved", query.clone()).await.ok().json();
    assert_eq!((&saved["name"], &saved["folder"]), (&json!("Late orders"), &json!("Reports")));
    let path = format!("/api/saved/{}", saved["id"]);
    let mut change = query;
    change["favorite"] = json!(true);
    assert_eq!(app.put(&path, change.clone()).await.ok().json()["favorite"], true);
    assert_eq!(app.get("/api/saved").await.ok().json().as_array().unwrap().len(), 1);
    change["name"] = json!("  ");
    assert_eq!(app.post("/api/saved", change.clone()).await.status, 400);
    app.delete(&path).await.ok();
    assert_eq!(app.delete(&path).await.status, 404);
    change["name"] = json!("x");
    assert_eq!(app.put(&path, change).await.status, 404);
}

#[tokio::test]
async fn preferences_and_diagrams_are_settings() {
    let app = App::new().login().await;
    for name in ["preferences", "diagram.c1.my%20schema"] {
        let path = format!("/api/settings/{name}");
        app.put(&path, json!({ "value": "{}" })).await.ok();
        assert_eq!(app.get(&path).await.ok().json()["value"], "{}");
    }
    assert_eq!(app.get("/api/settings/diagram.").await.status, 404);
}

#[tokio::test]
async fn history_needs_a_login() {
    let app = App::new();
    for path in ["/api/history", "/api/saved", "/api/statistics?connectionId=a"] {
        assert_eq!(app.get(path).await.status, 401, "{path}");
    }
}

mod common;

use common::{
    TestDb,
    app::{App, Response, connected, form, hang_up, running, until},
    both,
};
use serde_json::{Value, json};
use std::{pin::pin, time::Duration};
use tokio_postgres::Client;

/// A condition: Rustgres has no connection to this database.
const NO_CONNECTION: &str = "NOT EXISTS (SELECT FROM pg_stat_activity
    WHERE datname = current_database() AND application_name = 'Rustgres')";

/// A table in which every row takes a second.
const SLOW: &str = "
    create table t(a int);
    create function slow() returns trigger language plpgsql
        as $$ begin perform pg_sleep(1); return new; end $$;
    create trigger slow before insert on t for each row execute function slow();";

/// The same, but every row waits for as long as another session holds the lock 1.
fn held() -> String {
    SLOW.replace("pg_sleep(1)", "pg_advisory_xact_lock(1)")
}

fn request(table: &str, columns: &[&str]) -> Value {
    let mapped: Vec<Value> =
        columns.iter().map(|name| json!({ "from": name, "to": name })).collect();
    json!({ "schema": "public", "table": table, "format": { "type": "csv" },
        "columns": mapped, "seen": columns })
}

/// Begins an import, and returns the path of its routes.
async fn begin(app: &App, connection: &str, request: Value) -> String {
    let path = format!("/api/connections/{connection}/imports");
    let begun = app.post(&path, request).await.ok().json();
    format!("/api/imports/{}", begun["id"].as_str().unwrap())
}

async fn part(app: &App, import: &str, number: u64, text: &str) -> Response {
    app.put_bytes(&format!("{import}/chunks/{number}"), text.to_owned()).await
}

async fn finish(app: &App, import: &str, parts: u64) -> Response {
    app.post(&format!("{import}/finish"), json!({ "parts": parts })).await
}

/// Finishes an import, and deletes its connection as soon as `step` runs. That has to wait for
/// something, or a slow computer could miss it.
async fn finish_and_delete(
    app: &App,
    import: &str,
    client: &Client,
    step: &str,
    connection: &str,
) -> (Response, Response) {
    let started = running(step);
    let mut finished = pin!(finish(app, import, 1));
    tokio::select! {
        end = &mut finished => panic!("it ended before {step}: {}", end.json()),
        () = until(client, &started) => {}
    }
    let both = async { tokio::join!(finished, app.delete(connection)) };
    let ended = tokio::time::timeout(Duration::from_secs(30), both).await;
    ended.expect("the import goes on without its connection")
}

async fn count(db: &TestDb) -> i64 {
    db.client().await.query_one("select count(*) from t", &[]).await.unwrap().get(0)
}

/// Checks how a request failed, and returns the whole answer.
#[track_caller]
fn failed(response: &Response, status: u16, code: &str) -> Value {
    let found = response.status.as_u16();
    assert_eq!(found, status, "{}", String::from_utf8_lossy(&response.body));
    let body = response.json();
    assert_eq!(body["error"]["code"], code, "{body}");
    body
}

#[tokio::test]
async fn a_file_is_imported_over_http() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(id int, name text)").await.unwrap();
        let (app, id) = connected(&db).await;
        let file = "id;name\n1;one\n2;\n3";
        let format = json!({ "type": "csv", "delimiter": ";" });
        let preview = json!({ "format": format, "text": file, "last": false });
        let path = format!("/api/connections/{id}/imports/preview");
        let preview = app.post(&path, preview).await.ok().json();
        let expected = json!({
            "columns": [{ "name": "id", "kind": "bigint" }, { "name": "name", "kind": "text" }],
            "rows": [
                { "row": 1, "line": 2, "values": ["1", "one"], "error": null },
                { "row": 2, "line": 3, "values": ["2", null], "error": null },
            ],
            "broken": null,
            "warnings": [],
            "reason": null,
            "delimiter": ";",
        });
        assert_eq!(preview, expected);

        let mut wanted = request("t", &["id", "name"]);
        wanted["format"] = format;
        let begun = app.post(&format!("/api/connections/{id}/imports"), wanted).await.ok().json();
        let sql = "INSERT INTO \"public\".\"t\" (\"id\", \"name\")\n\
                   SELECT r.c1, r.c2\nFROM pg_temp.rustgres_import AS i\n\
                   CROSS JOIN LATERAL pg_catalog.json_to_record(i.data) \
                   AS r(c1 integer, c2 pg_catalog.text)";
        assert_eq!(begun["sql"], sql);
        let import = format!("/api/imports/{}", begun["id"].as_str().unwrap());
        assert_eq!(part(&app, &import, 0, file).await.ok().json(), json!({ "rows": 2 }));
        assert_eq!(part(&app, &import, 1, ";three\n").await.ok().json(), json!({ "rows": 3 }));
        assert_eq!(count(&db).await, 0);
        let done = finish(&app, &import, 2).await.ok().json();
        let expected = json!({
            "read": 3, "inserted": 3, "updated": 0, "kept": 0, "deleted": 0,
            "invalid": { "rows": 0, "first": [] }, "unexpected": [],
        });
        assert_eq!(done, expected);
        assert_eq!(count(&db).await, 3);

        // It cannot be undone any more, however often one asks.
        for _ in 0..2 {
            failed(&app.delete(&import).await, 409, "already_imported");
        }
        assert_eq!(finish(&app, &import, 2).await.ok().json(), done);
        assert_eq!(count(&db).await, 3);
        until(&client, NO_CONNECTION).await;
    })
    .await;
}

#[tokio::test]
async fn a_preview_shows_a_hundred_rows() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let preview = async |format: Value, text: &str, last: bool| {
            let body = json!({ "format": format, "text": text, "last": last });
            app.post(&format!("/api/connections/{id}/imports/preview"), body).await
        };
        let csv = json!({ "type": "csv" });
        // Nothing after the last row that is shown is mentioned.
        let file = "{\"a\":1}\n".repeat(98) + "[]\n{\"b\":[1, 2]}\n{\"c\":1}\n";
        let shown = preview(json!({ "type": "jsonl" }), &file, true).await.ok().json();
        let columns = json!([{ "name": "a", "kind": "bigint" }, { "name": "b", "kind": "jsonb" }]);
        assert_eq!((&shown["columns"], &shown["delimiter"]), (&columns, &json!(null)));
        let rows = shown["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 100);
        // A row that came before a name has no value for it.
        assert_eq!(rows[0]["values"], json!(["1", null]));
        assert_eq!(rows[98]["error"], "The line holds JSON, but not an object.");
        assert_eq!(rows[98]["values"], json!(null));
        assert_eq!(rows[99]["values"], json!([null, "[1, 2]"]));

        let file = "a,b\n1,2\n3,\"4";
        let shown = preview(csv.clone(), file, false).await.ok().json();
        assert_eq!((shown["rows"].as_array().unwrap().len(), &shown["broken"]), (1, &json!(null)));
        let shown = preview(csv.clone(), file, true).await.ok().json();
        assert_eq!(shown["broken"]["line"], 3);
        let shown = preview(csv, "a;b;c\n", true).await.ok().json();
        assert_eq!((&shown["delimiter"], &shown["rows"]), (&json!(";"), &json!([])));
        assert_eq!(shown["columns"][0]["name"], "a;b;c");
        let wrong = preview(json!({ "type": "csv", "delimiter": "é" }), "a", true).await;
        failed(&wrong, 400, "invalid");
        let path = "/api/connections/gone/imports/preview";
        let body = json!({ "format": { "type": "json" }, "text": "[]", "last": true });
        failed(&app.post(path, body).await, 404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn parts_must_come_in_order() {
    both(|db| async move {
        db.client().await.batch_execute("create table t(a int)").await.unwrap();
        let (app, id) = connected(&db).await;
        let import = begin(&app, &id, request("t", &["a"])).await;
        let part = async |number, text| part(&app, &import, number, text).await;
        assert_eq!(failed(&part(1, "a\n").await, 409, "out_of_order")["expected"], 0);
        part(0, "a\n1\n").await.ok();
        assert_eq!(failed(&part(0, "a\n1\n").await, 409, "out_of_order")["expected"], 1);
        assert_eq!(failed(&part(2, "3\n").await, 409, "out_of_order")["expected"], 1);
        // The same part twice at once is read once.
        let (one, two) = tokio::join!(part(1, "2\n"), part(1, "2\n"));
        let mut statuses = [one.status.as_u16(), two.status.as_u16()];
        statuses.sort_unstable();
        assert_eq!(statuses, [200, 409]);
        // A part that got lost on the way is noticed.
        for wrong in [1, 3] {
            let answer = finish(&app, &import, wrong).await;
            assert_eq!(failed(&answer, 409, "out_of_order")["expected"], 2);
        }
        assert_eq!(count(&db).await, 0);
        assert_eq!(finish(&app, &import, 2).await.ok().json()["inserted"], 2);
        assert_eq!(count(&db).await, 2);
    })
    .await;
}

#[tokio::test]
async fn cancelling_undoes_everything() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(SLOW).await.unwrap();
        // This one is slow while the transaction is being committed.
        let later = "create table later(a int);
                     create constraint trigger slow after insert on later
                     deferrable initially deferred for each row execute function slow()";
        client.batch_execute(later).await.unwrap();
        let (app, id) = connected(&db).await;
        let file = format!("a\n{}", "1\n".repeat(60));
        for (table, statement) in [("t", "INSERT INTO"), ("later", "COMMIT")] {
            let import = begin(&app, &id, request(table, &["a"])).await;
            part(&app, &import, 0, &file).await.ok();
            let (finished, cancelled) = tokio::join!(finish(&app, &import, 1), async {
                until(&client, &running(statement)).await;
                app.delete(&import).await
            });
            assert_eq!(cancelled.status, 204, "{table}");
            let error = failed(&finished, 422, "postgres");
            assert_eq!(error["error"]["pg"]["kind"], "cancelled");
            until(&client, NO_CONNECTION).await;
            failed(&finish(&app, &import, 1).await, 410, "import_ended");
            let sql = format!("select count(*) from {table}");
            assert_eq!(client.query_one(&sql, &[]).await.unwrap().get::<_, i64>(0), 0);
        }

        // Between two parts nothing runs that could be stopped.
        let import = begin(&app, &id, request("t", &["a"])).await;
        part(&app, &import, 0, "a\n1\n").await.ok();
        assert_eq!(app.delete(&import).await.status, 204);
        failed(&part(&app, &import, 1, "2\n").await, 410, "import_ended");
        until(&client, NO_CONNECTION).await;
        assert_eq!(count(&db).await, 0);
    })
    .await;
}

#[tokio::test]
async fn an_idle_import_is_undone() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(SLOW).await.unwrap();
        let app = App::with_import_limit(Duration::from_millis(800)).login().await;
        let saved = app.post("/api/connections", form(&db)).await.ok().json();
        let id = saved["id"].as_str().unwrap();
        let import = begin(&app, id, request("t", &["a"])).await;
        // Each part starts the time again.
        part(&app, &import, 0, "a\n").await.ok();
        for number in 1..4 {
            tokio::time::sleep(Duration::from_millis(400)).await;
            part(&app, &import, number, "1\n").await.ok();
        }
        // Writing takes three seconds, and that is not idle.
        finish(&app, &import, 4).await.ok();
        assert_eq!(count(&db).await, 3);

        let import = begin(&app, id, request("t", &["a"])).await;
        part(&app, &import, 0, "a\n1\n").await.ok();
        until(&client, NO_CONNECTION).await;
        let error = failed(&finish(&app, &import, 1).await, 410, "import_ended");
        assert_eq!(error["error"]["message"], "This import has ended and cannot go on.");
        failed(&app.delete(&import).await, 410, "import_ended");
        assert_eq!(count(&db).await, 3);
    })
    .await;
}

#[tokio::test]
async fn an_import_finishes_when_the_browser_leaves() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(SLOW).await.unwrap();
        let (app, id) = connected(&db).await;
        let import = begin(&app, &id, request("t", &["a"])).await;
        part(&app, &import, 0, "a\n1\n2\n").await.ok();
        let request = format!("POST {import}/finish");
        hang_up(&app, (&request, json!({ "parts": 1 })), &client, &running("INSERT INTO")).await;
        until(&client, "(SELECT count(*) = 2 FROM t)").await;
        until(&client, NO_CONNECTION).await;
        assert_eq!(finish(&app, &import, 1).await.ok().json()["inserted"], 2);
    })
    .await;
}

#[tokio::test]
async fn a_failed_import_leaves_no_connection() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int)").await.unwrap();
        let (app, id) = connected(&db).await;
        let import = begin(&app, &id, request("t", &["a"])).await;
        let broken = part(&app, &import, 0, "a\n1\n\"2\"x\n").await;
        let message = "There is text between a closing quote and the next delimiter.";
        let error = failed(&broken, 422, "broken_file");
        assert_eq!(error["error"]["message"], format!("Line 3: {message}"));
        assert_eq!(error["broken"], json!({ "line": 3, "message": message }));
        until(&client, NO_CONNECTION).await;
        failed(&finish(&app, &import, 1).await, 410, "import_ended");

        let import = begin(&app, &id, request("t", &["a"])).await;
        part(&app, &import, 0, "a\nx\n").await.ok();
        let error = failed(&finish(&app, &import, 1).await, 422, "invalid_rows");
        let problem = json!({ "row": 1, "line": 2, "column": "a",
            "message": "invalid input syntax for type integer: \"x\"" });
        assert_eq!(error["problems"], json!({ "rows": 1, "first": [problem] }));
        let message = "1 row is invalid, so nothing was imported.";
        assert_eq!(error["error"]["message"], message);
        until(&client, NO_CONNECTION).await;
        assert_eq!(app.delete(&import).await.status, 204);
        assert_eq!(count(&db).await, 0);

        // A part that is too large never reaches the import, which can go on.
        let import = begin(&app, &id, request("t", &["a"])).await;
        let large = "\n".repeat(8 * 1024 * 1024 + 1);
        assert_eq!(part(&app, &import, 0, &large).await.status, 413);
        part(&app, &import, 0, "a\n1\n").await.ok();
        assert_eq!(finish(&app, &import, 1).await.ok().json()["inserted"], 1);
    })
    .await;
}

#[tokio::test]
async fn a_role_without_temporary_tables_is_told() {
    both(|db| async move {
        let client = db.client().await;
        let (name, role) = (&db.config.database, format!("r_{}", db.config.database));
        let setup = format!(
            "create table t(a int); create role {role} login password 'test';
             grant insert on t to {role}; revoke temporary on database {name} from public"
        );
        client.batch_execute(&setup).await.unwrap();
        let app = App::new().login().await;
        let mut limited = form(&db);
        limited["user"] = json!(role);
        let saved = app.post("/api/connections", limited).await.ok().json();
        let path = format!("/api/connections/{}/imports", saved["id"].as_str().unwrap());
        let error = failed(&app.post(&path, request("t", &["a"])).await, 422, "postgres");
        let message = "This role may not create temporary tables, which an import needs. Ask for \
                       the TEMPORARY privilege on the database.";
        assert_eq!(error["error"]["message"], message);
        until(&client, NO_CONNECTION).await;
        client.batch_execute(&format!("drop owned by {role}; drop role {role}")).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn imports_need_a_login() {
    let app = App::new();
    for path in ["/api/connections/env/imports/preview", "/api/connections/env/imports"] {
        assert_eq!(app.post(path, json!({})).await.status, 401);
    }
    assert_eq!(part(&app, "/api/imports/x", 0, "a").await.status, 401);
    assert_eq!(finish(&app, "/api/imports/x", 1).await.status, 401);
    assert_eq!(app.delete("/api/imports/x").await.status, 401);
    // The same requests exist for people who have logged in.
    let app = app.login().await;
    failed(&part(&app, "/api/imports/x", 0, "a").await, 410, "import_ended");
    failed(&finish(&app, "/api/imports/x", 1).await, 410, "import_ended");
    failed(&app.delete("/api/imports/x").await, 410, "import_ended");
}

/// The browser asks for more than a table on the screen can show.
#[tokio::test]
async fn a_preview_shortens_long_values() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        // Values of up to 10 KB stay whole, and so does the first longer one.
        let (whole, large) = ("w".repeat(10_240), "é".repeat(4 * 1024 * 1024));
        let some = "s".repeat(1_000_000);
        let file = format!("a,b\n{whole},{some}\n{large},{some}\n");
        let body = json!({ "format": { "type": "csv" }, "text": file, "last": true });
        let path = format!("/api/connections/{id}/imports/preview");
        let shown = app.post(&path, body).await.ok();
        assert!(shown.body.len() < 1_100_000, "{}", shown.body.len());
        let rows = &shown.json()["rows"];
        assert_eq!(rows[0]["values"], json!([whole, some]));
        let short = json!({ "short": "é".repeat(5120), "bytes": 8 * 1024 * 1024 });
        assert_eq!(rows[1]["values"][0], short);
        assert_eq!(rows[1]["values"][1]["bytes"], 1_000_000);
    })
    .await;
}

#[tokio::test]
async fn an_import_ends_with_its_connection() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(&held()).await.unwrap();
        let (app, id) = connected(&db).await;
        let path = format!("/api/connections/{id}");
        let start = async || {
            let import = begin(&app, &id, request("t", &["a"])).await;
            part(&app, &import, 0, "a\n1\n").await.ok();
            import
        };
        let changed = "The connection's settings were changed, so the import was undone.";

        // A new name or colour changes nothing for the database.
        let import = start().await;
        let mut settings = form(&db);
        settings["name"] = json!("another name");
        app.put(&path, settings.clone()).await.ok();
        part(&app, &import, 1, "2\n").await.ok();
        settings["readOnly"] = json!(true);
        app.put(&path, settings.clone()).await.ok();
        let error = failed(&finish(&app, &import, 2).await, 410, "import_ended");
        assert_eq!(error["error"]["message"], changed);
        until(&client, NO_CONNECTION).await;
        failed(&finish(&app, &import, 2).await, 410, "import_ended");
        settings["readOnly"] = json!(false);
        app.put(&path, settings.clone()).await.ok();

        let import = start().await;
        settings["defaultSchema"] = json!("public");
        app.put(&path, settings.clone()).await.ok();
        let error = failed(&part(&app, &import, 1, "2\n").await, 410, "import_ended");
        assert_eq!(error["error"]["message"], changed);
        until(&client, NO_CONNECTION).await;
        assert_eq!(count(&db).await, 0);

        // What was saved stays so.
        let saved = start().await;
        finish(&app, &saved, 1).await.ok();
        // One waits, and one is being written.
        let (waiting, writing) = (start().await, start().await);
        client.batch_execute("select pg_advisory_lock(1)").await.unwrap();
        let (finished, deleted) =
            finish_and_delete(&app, &writing, &client, "INSERT INTO", &path).await;
        assert_eq!(deleted.status, 204);
        assert_eq!(failed(&finished, 422, "postgres")["error"]["pg"]["kind"], "cancelled");
        until(&client, NO_CONNECTION).await;
        for import in [&waiting, &writing] {
            failed(&finish(&app, import, 1).await, 410, "import_ended");
        }
        assert_eq!(finish(&app, &saved, 1).await.ok().json()["inserted"], 1);
        assert_eq!(count(&db).await, 1);
    })
    .await;
}

/// Nothing may be half replaced or half updated.
#[tokio::test]
async fn deleting_the_connection_keeps_the_old_rows() {
    both(|db| async move {
        let client = db.client().await;
        // Only this client can write.
        let held = held().replace("a int", "a int primary key, b text")
            + "create trigger later before update on t for each row execute function slow();
               select pg_advisory_lock(1);
               insert into t values (1, 'old'), (2, 'old')";
        client.batch_execute(&held).await.unwrap();
        let by_key = |update| json!({ "rows": "match", "key": ["a"], "update": update });
        for existing in [json!({ "rows": "replace" }), by_key(true), by_key(false)] {
            // One waits for a lock, and one writes.
            for step in ["LOCK TABLE", "INSERT INTO"] {
                if step == "LOCK TABLE" && existing["rows"] != "replace" {
                    continue;
                }
                let (app, id) = connected(&db).await;
                let mut wanted = request("t", &["a", "b"]);
                wanted["existing"] = existing.clone();
                let import = begin(&app, &id, wanted).await;
                part(&app, &import, 0, "a,b\n1,new\n3,new\n4,new\n").await.ok();
                let writer = db.client().await;
                if step == "LOCK TABLE" {
                    let hold = "begin; lock table t in row exclusive mode";
                    writer.batch_execute(hold).await.unwrap();
                }
                let path = format!("/api/connections/{id}");
                let (finished, deleted) =
                    finish_and_delete(&app, &import, &client, step, &path).await;
                assert_eq!(deleted.status, 204);
                let error = failed(&finished, 422, "postgres");
                assert_eq!(error["error"]["pg"]["kind"], "cancelled", "{existing} {step}");
                until(&client, NO_CONNECTION).await;
                writer.batch_execute("rollback").await.unwrap();
                failed(&finish(&app, &import, 1).await, 410, "import_ended");
                let rows = client.query("select b from t order by a", &[]).await.unwrap();
                let rows: Vec<&str> = rows.iter().map(|row| row.get(0)).collect();
                assert_eq!(rows, ["old", "old"], "{existing} {step}");
            }
        }
    })
    .await;
}

/// The connection can be deleted or changed before anybody knows the id of the import.
#[tokio::test]
async fn an_import_does_not_begin_on_a_connection_that_is_gone() {
    both(|db| async move {
        let client = db.client().await;
        // Creating the temporary table waits until this test lets it go on.
        let hold = "create table t(a int);
                    create function hold() returns event_trigger language plpgsql
                        as $$ begin perform pg_advisory_xact_lock(1); end $$;
                    create event trigger hold on ddl_command_start execute function hold()";
        client.batch_execute(hold).await.unwrap();
        for change in ["name", "readOnly", "delete"] {
            let (app, id) = connected(&db).await;
            let path = format!("/api/connections/{id}");
            client.batch_execute("select pg_advisory_lock(1)").await.unwrap();
            let imports = format!("{path}/imports");
            let (begun, ()) = tokio::join!(app.post(&imports, request("t", &["a"])), async {
                until(&client, &running("CREATE TEMPORARY TABLE")).await;
                let mut settings = form(&db);
                match change {
                    "name" => settings["name"] = json!("another name"),
                    _ => settings["readOnly"] = json!(true),
                }
                match change {
                    "delete" => assert_eq!(app.delete(&path).await.status, 204),
                    _ => drop(app.put(&path, settings).await.ok()),
                }
                client.batch_execute("select pg_advisory_unlock(1)").await.unwrap();
            });
            if change == "name" {
                let import = format!("/api/imports/{}", begun.ok().json()["id"].as_str().unwrap());
                assert_eq!(app.delete(&import).await.status, 204);
            } else {
                failed(&begun, 410, "import_ended");
            }
            until(&client, NO_CONNECTION).await;
        }
    })
    .await;
}

/// The browser asks again when it got no answer, and must not hear that nothing happened.
#[tokio::test]
async fn an_uncertain_end_stays_uncertain() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table t(a int);
                 create function slow() returns trigger language plpgsql
                     as $$ begin perform pg_sleep(60); return new; end $$;
                 create constraint trigger slow after insert on t deferrable initially deferred
                     for each row execute function slow()",
            )
            .await
            .unwrap();
        let (app, id) = connected(&db).await;
        let import = begin(&app, &id, request("t", &["a"])).await;
        part(&app, &import, 0, "a\n1\n").await.ok();
        let (first, ()) = tokio::join!(finish(&app, &import, 1), async {
            until(&client, &running("COMMIT")).await;
            let end = "select pg_terminate_backend(pid) from pg_stat_activity
                       where datname = current_database() and application_name = 'Rustgres'";
            client.batch_execute(end).await.unwrap();
        });
        let message = first.json()["error"]["message"].as_str().unwrap().to_owned();
        assert!(message.contains("may be in the table or not"), "{message}");
        for _ in 0..2 {
            let again = finish(&app, &import, 1).await;
            assert_eq!((again.status, again.json()), (first.status, first.json()));
        }
    })
    .await;
}

#[tokio::test]
async fn repeated_keys_are_listed_over_http() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(id int primary key, a text)").await.unwrap();
        let (app, id) = connected(&db).await;
        for (file, message, rows) in [
            ("id,a\n1,x\n1,y\n", "1 row repeats a key, so nothing was imported.", vec![(2, 3)]),
            (
                "id,a\n1,x\n1,y\n01,z\n",
                "2 rows repeat a key, so nothing was imported.",
                vec![(2, 3), (3, 4)],
            ),
        ] {
            let mut request = request("t", &["id", "a"]);
            request["existing"] = json!({ "rows": "match", "key": ["id"], "update": true });
            let import = begin(&app, &id, request).await;
            part(&app, &import, 0, file).await.ok();
            let answer = finish(&app, &import, 1).await;
            let answer = failed(&answer, 422, "repeated_keys");
            assert_eq!(answer["error"]["message"], message);
            let first: Vec<Value> = rows
                .iter()
                .map(|(row, line)| {
                    let message = "The same key is in line 2.";
                    json!({ "row": row, "line": line, "column": "id", "message": message })
                })
                .collect();
            assert_eq!(answer["problems"], json!({ "rows": rows.len(), "first": first }));
            assert_eq!(count(&db).await, 0);
        }
    })
    .await;
}

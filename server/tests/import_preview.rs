//! What a preview says about the values before an import begins, and about their target.

mod common;

use common::{
    TestDb,
    app::{App, connected, form, running, until},
    both,
    importing::{NO_CONNECTION, RAISING, begin, invalid, listed, same, texts},
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// Asks for a preview of a whole file whose names are those of the table.
async fn preview(app: &App, id: &str, request: &Value, text: &str) -> Value {
    let body = json!({
        "format": request["format"], "text": text, "last": true,
        "into": {
            "schema": request["schema"], "table": request["table"], "columns": request["columns"],
        },
    });
    app.post(&format!("/api/connections/{id}/imports/preview"), body).await.ok().json()
}

/// The warnings of one kind, as row, column and message.
fn warnings<'a>(preview: &'a Value, kind: &str) -> Vec<(u64, &'a str, &'a str)> {
    let warnings = preview["warnings"].as_array().unwrap().iter();
    warnings
        .filter(|warning| warning["kind"] == kind)
        .map(|w| {
            let text = |name: &str| w[name].as_str().unwrap();
            (w["row"].as_u64().unwrap(), text("column"), text("message"))
        })
        .collect()
}

/// The same file goes through both.
#[tokio::test]
async fn a_preview_warns_as_the_import_would() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(RAISING).await.unwrap();
        client
            .batch_execute(
                "create type mood as enum ('good'); create type spot as (x int, y varchar(2));
                 create domain small as int check (value < 10);
                 create domain words as varchar(3)[]",
            )
            .await
            .unwrap();
        // Each type, with a valid and an invalid value.
        let types = [
            ("varchar(3)", "abc", "abcd"),
            ("char(3)", "abc", "abcd"),
            ("name", "x", &"x".repeat(70)),
            ("\"char\"", "x", "xy"),
            ("int", "1", "x"),
            ("smallint", "1", "99999"),
            ("numeric(3,1)", "1.5", "1000"),
            ("bool", "t", "maybe"),
            ("date", "2026-01-02", "2026-02-30"),
            ("timestamptz", "2026-01-02 03:04Z", "yesterday at noon"),
            ("interval year", "5", "5 bananas"),
            ("uuid", "00000000-0000-0000-0000-000000000000", "0"),
            ("jsonb", "{}", "{"),
            ("bytea", "\\x00", "\\x0"),
            ("inet", "::1", "::x"),
            ("int4range", "[1,2)", "[2,1)"),
            ("mood", "good", "bad"),
            ("spot", "(1,ab)", "(1,abc)"),
            ("small", "9", "10"),
            ("int[]", "{1}", "{x}"),
            ("words", "{abc}", "{abcd}"),
            // Postgres 19 cannot check the last one the quick way.
            ("lucky", "1", "13"),
        ];
        let (app, id) = connected(&db).await;
        for count in [types.len() - 1, types.len()] {
            let types = &types[..count];
            let columns: Vec<String> = (0..count).map(|n| format!("c{n}")).collect();
            let columns: Vec<&str> = columns.iter().map(String::as_str).collect();
            let list = columns.iter().zip(types).map(|(name, (kind, ..))| format!("{name} {kind}"));
            let list = list.collect::<Vec<_>>().join(", ");
            let create = format!("drop table if exists t; create table t({list})");
            client.batch_execute(&create).await.unwrap();

            // One row for each wrong value, one with all of them, and one that is too short.
            let good: Vec<&str> = types.iter().map(|(_, good, _)| *good).collect();
            let mut rows = vec![good.clone()];
            rows.extend((0..count).map(|n| {
                let mut row = good.clone();
                row[n] = types[n].2;
                row
            }));
            rows.push(types.iter().map(|(.., bad)| *bad).collect());
            let quoted = |row: &Vec<&str>| {
                let fields = row.iter().map(|text| format!("\"{}\"", text.replace('"', "\"\"")));
                fields.collect::<Vec<_>>().join(",") + "\n"
            };
            let csv: String = rows.iter().map(quoted).collect();
            let csv = format!("{}\n{csv}1\n", columns.join(","));
            let object = |row: &Vec<&str>| {
                let fields = columns.iter().zip(row);
                let fields = fields.map(|(name, text)| ((*name).to_owned(), json!(text)));
                json!(fields.collect::<serde_json::Map<_, _>>()).to_string() + "\n"
            };
            // An object cannot become an array.
            let jsonl = rows.iter().map(object).collect::<String>() + "{\"c19\":{}}\n[]\n";
            for (format, file) in [("csv", csv), ("jsonl", jsonl)] {
                let request = same(format, "t", &columns);
                let preview = preview(&app, &id, &request, &file).await;
                assert_eq!(preview["reason"], Value::Null);
                let import = begin(&db, request).await.unwrap();
                import.part(0, file.as_bytes()).await.unwrap();
                let problems = invalid(import.finish(1).await);
                assert!(problems.first.len() >= 2 * count, "{problems:?}");
                // The preview already says what is wrong with a row as a whole.
                let expected: Vec<_> = listed(&problems)
                    .into_iter()
                    .filter(|(_, _, column, _)| *column != "-")
                    .map(|(row, _, column, message)| (row, column, message))
                    .collect();
                assert_eq!(warnings(&preview, "invalid"), expected, "{format}");
                assert_eq!(warnings(&preview, "changed"), []);
                let errors = preview["rows"].as_array().unwrap().iter();
                assert_eq!(errors.filter(|row| !row["error"].is_null()).count(), 1);
            }
        }
        assert_eq!(texts(&client, "select count(*) from t").await, ["(0)"]);
    })
    .await;
}

const NO_NULL: &str = "This column does not allow NULL.";

#[tokio::test]
async fn a_preview_warns_about_null_and_decimals() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create domain filled as numeric(5,1) not null;
                 create domain price as numeric(5,2); create domain prices as price[];
                 create table t(a int not null, b filled, c numeric(4,2), d price, e prices,
                                f numeric, g numeric(4,2)[], h serial, i numeric(4,-2))",
            )
            .await
            .unwrap();
        let (app, id) = connected(&db).await;
        let names = ["a", "b", "c", "d", "e", "f", "g", "i"];
        let request = same("csv", "t", &names);
        let file = "a,b,c,d,e,f,g,i\n\
                    1,1.25,12.345,1.005,\"{1.119,2,NULL}\",1,\"{{1},{2.555}}\",149\n\
                    ,,12.345,1.005,,,,\n\
                    ,1.25,12.3400,1.23,,,,\n\
                    1,,x,1.234,,,,\n\
                    1,1.5,12.34,1,\"{1,2.50}\",1.23456,{1.10},100\n";
        let answer = preview(&app, &id, &request, file).await;
        assert_eq!(answer["reason"], Value::Null);
        let expected = [
            (2, "a", NO_NULL),
            (2, "b", NO_NULL),
            (3, "a", NO_NULL),
            (4, "b", NO_NULL),
            (4, "c", "invalid input syntax for type numeric: \"x\""),
        ];
        assert_eq!(warnings(&answer, "invalid"), expected);
        let expected = [
            (1, "b", "Will be rounded to 1.3."),
            (1, "c", "Will be rounded to 12.35."),
            (1, "d", "Will be rounded to 1.01."),
            (1, "e", "Will be rounded to {1.12,2.00,NULL}."),
            (1, "g", "Will be rounded to {{1.00},{2.56}}."),
            (1, "i", "Will be rounded to 100."),
        ];
        // The import would stop at the other rows or skip them.
        assert_eq!(warnings(&answer, "changed"), expected);

        // A name that is missing is NULL too, and numbers of JSON are as they were written.
        let request = same("jsonl", "t", &["a", "b", "c"]);
        let file = "{\"a\":1,\"b\":1,\"c\":1.005}\n{\"b\":1,\"c\":1}\n{\"a\":null,\"b\":1}\n";
        let answer = preview(&app, &id, &request, file).await;
        assert_eq!(warnings(&answer, "invalid"), [(2, "a", NO_NULL), (3, "a", NO_NULL)]);
        assert_eq!(warnings(&answer, "changed"), [(1, "c", "Will be rounded to 1.01.")]);

        // The import would refuse this before it reads a row.
        let answer =
            preview(&app, &id, &same("csv", "t", &["a", "c"]), "a,c\n1,1.005\nx,\n,\n").await;
        let reason = "Every new row needs a value for the column b, but none was chosen.";
        assert_eq!(answer["reason"], reason);
        // The chosen columns are still checked.
        let expected =
            [(2, "a", "invalid input syntax for type integer: \"x\""), (3, "a", NO_NULL)];
        assert_eq!(warnings(&answer, "invalid"), expected);
        assert_eq!(warnings(&answer, "changed"), [(1, "c", "Will be rounded to 1.01.")]);

        // A trigger can set a value before Postgres looks for NULL, but not before it reads one.
        let trigger = "create function f() returns trigger language plpgsql
                           as $$ begin new.a = 1; return new; end $$;
                       create trigger f before insert on t for each row execute function f()";
        client.batch_execute(trigger).await.unwrap();
        let request = same("csv", "t", &["a", "b"]);
        let answer = preview(&app, &id, &request, "a,b\n,\n").await;
        assert_eq!(warnings(&answer, "invalid"), [(1, "b", NO_NULL)]);
    })
    .await;
}

/// What is wrong with a row can depend on what happens to the rows that are there.
#[tokio::test]
async fn a_preview_knows_the_choice_for_existing_rows() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(id int primary key, a text)").await.unwrap();
        let (app, id) = connected(&db).await;
        let ask = async |existing: Value| {
            let mut into = json!({
                "schema": "public", "table": "t",
                "columns": [{ "from": "id", "to": "id" }, { "from": "a", "to": "a" }],
            });
            if !existing.is_null() {
                into["existing"] = existing;
            }
            let text = "{\"id\":1}\n{\"id\":2,\"a\":null}\n";
            let body =
                json!({ "format": { "type": "jsonl" }, "text": text, "last": true, "into": into });
            app.post(&format!("/api/connections/{id}/imports/preview"), body).await.ok().json()
        };
        let by = |key: &str, update| json!({ "rows": "match", "key": [key], "update": update });
        for existing in [Value::Null, json!({ "rows": "replace" }), by("id", false)] {
            let answer = ask(existing).await;
            assert_eq!((&answer["warnings"], &answer["reason"]), (&json!([]), &Value::Null));
        }
        let message = "The row has no \"a\", and updating would clear it. Write null to do that.";
        assert_eq!(warnings(&ask(by("id", true)).await, "invalid"), [(1, "a", message)]);
        // What the import would refuse from the start is said as well.
        let answer = ask(by("a", true)).await;
        assert!(answer["reason"].as_str().unwrap().starts_with("No primary key"), "{answer}");
        assert_eq!(answer["rows"].as_array().unwrap().len(), 2);
    })
    .await;
}

/// A hundred rows can have far more wrong values than anybody reads.
#[tokio::test]
async fn a_preview_says_when_it_leaves_warnings_out() {
    both(|db| async move {
        let client = db.client().await;
        let names: Vec<String> = (1..=101).map(|n| format!("c{n}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        // One column is only rounded, so both kinds count.
        let create =
            format!("create table t({} int, c101 numeric(3,1))", names[..100].join(" int, "));
        client.batch_execute(&create).await.unwrap();
        let (app, id) = connected(&db).await;
        let line = |value: &str, last: &str| vec![value; 100].join(",") + "," + last + "\n";
        let ask = async |rows: String| {
            let file = names.join(",") + "\n" + &rows;
            preview(&app, &id, &same("csv", "t", &names), &file).await
        };
        let answer = ask(line("x", "1").repeat(100)).await;
        assert_eq!(answer["warnings"].as_array().unwrap().len(), 10_000);
        assert_eq!(answer["reason"], Value::Null);

        let answer = ask(line("1", "1.55") + &line("x", "1").repeat(99) + &line("x", "1")).await;
        assert_eq!(answer["reason"], Value::Null, "only a hundred rows count");
        let answer = ask(line("1", "1.55") + &line("x", "x").repeat(99)).await;
        assert_eq!(answer["reason"], Value::Null, "10,000 in all");
        let many = "More than 10,000 values do not fit. The first ones are shown.";
        let answer = ask(line("x", "x").repeat(100)).await;
        assert_eq!(answer["reason"], many);
        let found = warnings(&answer, "invalid");
        assert_eq!(found.len(), 10_000);
        // 99 rows with 101 values, and then the first one.
        assert_eq!((found[9_998].0, found[9_999].0, found[9_999].1), (99, 100, "c1"));

        // Both reasons are told.
        client.batch_execute("alter table t add needed int not null").await.unwrap();
        let answer = ask(line("x", "x").repeat(100)).await;
        let needed = "Every new row needs a value for the column needed, but none was chosen.";
        assert_eq!(answer["reason"], format!("{needed} {many}"));
        assert_eq!(answer["warnings"].as_array().unwrap().len(), 10_000);
    })
    .await;
}

/// Nothing is said about rows that are not shown.
#[tokio::test]
async fn a_preview_warns_about_a_hundred_rows() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int)").await.unwrap();
        let (app, id) = connected(&db).await;
        let long = "n".repeat(700);
        client.batch_execute("alter table t add b int").await.unwrap();
        let mut request = same("csv", "t", &["a"]);
        request["columns"] = json!([{ "from": long, "to": "a" }]);
        // A mistake in the file after the shown rows is not reported yet either.
        let file = format!("{long}\n{}\"", "x\n".repeat(150));
        let answer = preview(&app, &id, &request, &file).await;
        assert_eq!((&answer["reason"], &answer["broken"]), (&Value::Null, &Value::Null));
        let found = warnings(&answer, "invalid");
        assert_eq!(found.len(), 100);
        assert_eq!((found[99].0, found[99].1), (100, long.as_str()));

        // The same for what only the reader knows, and for what is valid but changed.
        client.batch_execute("create table more(a int[], n numeric(3,1))").await.unwrap();
        let file = "{\"a\":{},\"n\":1.55}\n{\"n\":1.55}\n".repeat(75);
        let answer = preview(&app, &id, &same("jsonl", "more", &["a", "n"]), &file).await;
        for kind in ["invalid", "changed"] {
            assert_eq!(warnings(&answer, kind).len(), 50, "{kind}");
        }

        // The rows before a mistake are shown, so they are checked too.
        let file = format!("{long}\nx\n1\n\"");
        let answer = preview(&app, &id, &request, &file).await;
        assert_eq!(answer["broken"]["line"], 4);
        assert_eq!(answer["rows"].as_array().unwrap().len(), 2);
        assert_eq!(warnings(&answer, "invalid").len(), 1);

        // The last row may go on in the next part.
        let body = json!({
            "format": { "type": "csv" }, "text": "a\nx\ny", "last": false,
            "into": { "schema": "public", "table": "t", "columns": [{ "from": "a", "to": "a" }] },
        });
        let path = format!("/api/connections/{id}/imports/preview");
        let answer = app.post(&path, body).await.ok().json();
        assert_eq!(warnings(&answer, "invalid").len(), 1);
    })
    .await;
}

/// Saves a connection of its own for a role with these rights.
async fn limited(db: &TestDb, app: &App, grants: &str) -> (String, String) {
    let role = format!("r_{}", db.config.database);
    let grants = grants.replace("ROLE", &role);
    let sql = format!("create role {role} login password 'test'; {grants}");
    db.client().await.batch_execute(&sql).await.unwrap();
    let mut form = form(db);
    form["user"] = json!(role);
    let saved = app.post("/api/connections", form).await.ok().json();
    (role, saved["id"].as_str().unwrap().to_owned())
}

#[tokio::test]
async fn a_preview_without_rights_still_shows_rows() {
    both(|db| async move {
        let client = db.client().await;
        let setup = format!(
            "create table t(a int); create table closed(a int); create view v as select 1 as a;
             revoke temporary on database {} from public",
            db.config.database
        );
        client.batch_execute(&setup).await.unwrap();
        let (app, id) = connected(&db).await;
        let (role, weak) = limited(&db, &app, "grant insert on t to ROLE").await;
        let mut form = form(&db);
        form["readOnly"] = json!(true);
        let read_only = app.post("/api/connections", form).await.ok().json();
        let read_only = read_only["id"].as_str().unwrap();
        let temporary = "This role may not create temporary tables, which an import needs. Ask \
                         for the TEMPORARY privilege on the database.";
        for (id, table, column, reason) in [
            (weak.as_str(), "t", "a", temporary),
            (&weak, "closed", "a", "This role may not insert into the column a."),
            (&id, "v", "a", "Rows cannot be imported into a view."),
            (&id, "gone", "a", "The table public.gone was not found."),
            (&id, "t", "b", "The table has no column b."),
            (read_only, "t", "a", "This connection is read-only."),
        ] {
            let mut request = same("csv", table, &["a"]);
            request["columns"][0]["to"] = json!(column);
            let answer = preview(&app, id, &request, "a\nx\n").await;
            assert_eq!(answer["reason"], reason);
            assert_eq!(answer["warnings"], json!([]));
            assert_eq!(answer["rows"][0]["values"], json!(["x"]));
        }
        until(&client, NO_CONNECTION).await;
        client.batch_execute(&format!("drop owned by {role}; drop role {role}")).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_preview_writes_nothing() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create function slow(n int) returns bool language plpgsql
                     as $$ begin perform pg_sleep(1); return true; end $$;
                 create domain slow as int check (slow(value));
                 create table t(a slow, n serial)",
            )
            .await
            .unwrap();
        let (app, id) = connected(&db).await;
        let request = same("csv", "t", &["a"]);
        let sleeping = "EXISTS (SELECT FROM pg_stat_activity WHERE wait_event = 'PgSleep'
                            AND application_name = 'Rustgres' AND datname = current_database())";
        let ((), answer) = tokio::join!(
            async {
                until(&client, sleeping).await;
                // Not even the owner has to wait to change the table.
                let change = "set lock_timeout = '100ms'; alter table t add b int;
                              insert into t(n) values (default)";
                client.batch_execute(change).await.unwrap();
                until(&client, sleeping).await;
            },
            preview(&app, &id, &request, "a\n1\n")
        );
        assert_eq!((&answer["reason"], &answer["warnings"]), (&Value::Null, &json!([])));
        assert_eq!(texts(&client, "select * from t").await, ["(,1,)"]);
        until(&client, NO_CONNECTION).await;
        let next = "select nextval('t_n_seq')";
        assert_eq!(texts(&client, next).await, ["(2)"]);
        assert_eq!(
            texts(&client, "select * from pg_class where relname like 'rustgres%'").await,
            Vec::<String>::new()
        );
    })
    .await;
}

#[tokio::test]
async fn a_preview_gives_up_after_ten_seconds() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create function slow(n int) returns bool language plpgsql
                     as $$ begin perform pg_sleep(n); return true; end $$;
                 create domain slow as int check (slow(value)); create table t(a slow)",
            )
            .await
            .unwrap();
        let (app, id) = connected(&db).await;
        let request = same("csv", "t", &["a"]);
        let start = Instant::now();
        let answer = preview(&app, &id, &request, "a\n60\n").await;
        let took = start.elapsed();
        assert!(took > Duration::from_secs(9) && took < Duration::from_secs(14), "{took:?}");
        assert_eq!(answer["reason"], "Postgres needed more than 10 seconds.");
        assert_eq!(answer["rows"][0]["values"], json!(["60"]));
        // Nothing goes on in the server.
        until(&client, &format!("NOT {}", running("pg_input_is_valid"))).await;
        until(&client, NO_CONNECTION).await;
    })
    .await;
}

#[tokio::test]
async fn target_describes_a_table() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table t(id int generated by default as identity primary key,
                                always int generated always as identity,
                                made int generated always as (1) stored,
                                needed varchar(9) not null, filled text not null default 'x',
                                free numeric(5,2), late int unique deferrable,
                                unique (needed, free), unique (free) include (filled));
                 create view v as select 1 as a; create table ruled(a int primary key);
                 create rule r as on insert to ruled do also select 1",
            )
            .await
            .unwrap();
        let (app, id) = connected(&db).await;
        let target = async |id: &str, table: &str| {
            let path = format!("/api/connections/{id}/imports/target?schema=public&table={table}");
            app.get(&path).await
        };
        let column = |name: &str, kind: &str, writable: bool, required: bool| {
            json!({ "name": name, "typeName": kind, "writable": writable, "required": required })
        };
        let expected = json!({
            "columns": [
                column("id", "integer", true, false),
                column("always", "integer", false, false),
                column("made", "integer", false, false),
                column("needed", "character varying(9)", true, true),
                column("filled", "text", true, false),
                column("free", "numeric(5,2)", true, false),
                column("late", "integer", true, false),
            ],
            "keys": [
                { "name": "t_pkey", "primary": true, "columns": ["id"] },
                { "name": "t_free_filled_key", "primary": false, "columns": ["free"] },
                { "name": "t_needed_free_key", "primary": false, "columns": ["needed", "free"] },
            ],
            "reason": null,
        });
        assert_eq!(target(&id, "t").await.ok().json(), expected);
        let view = target(&id, "v").await.ok().json();
        assert_eq!(view["reason"], "Rows cannot be imported into a view.");
        assert_eq!(view["keys"], json!([]));
        assert_eq!(target(&id, "ruled").await.ok().json()["keys"], json!([]));

        let (role, weak) = limited(&db, &app, "grant select on t to ROLE").await;
        let message = "This role may not insert into this table.";
        assert_eq!(target(&weak, "t").await.ok().json()["reason"], message);
        client.batch_execute(&format!("grant insert (free) on t to {role}")).await.unwrap();
        assert_eq!(target(&weak, "t").await.ok().json()["reason"], Value::Null);
        client.batch_execute(&format!("drop owned by {role}; drop role {role}")).await.unwrap();

        let mut form = form(&db);
        form["readOnly"] = json!(true);
        let saved = app.post("/api/connections", form).await.ok().json();
        let answer = target(saved["id"].as_str().unwrap(), "t").await.ok().json();
        assert_eq!(answer["reason"], "This connection is read-only.");

        let missing = target(&id, "gone").await;
        assert_eq!(missing.json()["error"]["message"], "The table public.gone was not found.");
        // The screen tells an old server without this route by another message.
        let missing = target("none", "t").await;
        assert_eq!(missing.status, 404);
        assert_eq!(missing.json()["error"]["message"], "The connection was not found.");
    })
    .await;
}

/// Tables whose rows a DELETE in `t` changes in every way, and some that it leaves alone.
const FAMILY: &str = "
    create schema other;
    create table t(id int primary key, up int references t on delete cascade);
    create table gone(id int primary key, t int references t on delete cascade);
    alter table t add circle int references gone on delete cascade;
    create table \"Two\"(a int references t on delete set null, d int references t on delete set null,
                       c int references t on delete cascade,
                       b int references gone on delete cascade);
    create table other.gone(id int primary key, gone int references gone on delete cascade);
    alter table gone add other int references other.gone on delete cascade;
    create table nulls(id int primary key, other int references other.gone on delete set null);
    alter table gone add nothing int references nulls on delete set null;
    create table defaults(other int default 0 references other.gone on delete set default);
    create table after(nulls int references nulls on delete cascade);
    create table stays(a int references t, b int references t on delete restrict);
    create table off(t int references t on delete cascade);

    create table parts(id int primary key, t int references t on delete cascade)
        partition by range (id);
    create table low partition of parts for values from (0) to (10) partition by range (id);
    create table lowest partition of low for values from (0) to (5);
    create table high partition of parts for values from (10) to (20);
    create table of_parts(part int references parts on delete set null);
    create table of_lowest(part int references lowest on delete cascade);
    create table half(id int, t int) partition by range (id);
    create table half_low partition of half for values from (0) to (10);
    create table half_high partition of half for values from (10) to (20);
    alter table half_low add foreign key (t) references t on delete set null;
    alter table half_high add primary key (id);
    create table of_high(id int references half_high on delete cascade);
    create table heir(primary key (id)) inherits (gone);
    create table of_heir(id int references heir on delete cascade);

    insert into t values (0), (1);
    insert into gone values (0, 0), (1, 1);
    insert into \"Two\" values (1, 1, null, null), (null, null, null, 1);
    insert into other.gone values (0, null), (1, 1);
    insert into nulls values (1, 1);
    insert into defaults values (1);
    insert into after values (1);
    insert into parts values (1, 1), (11, 1);
    insert into of_parts values (11);
    insert into of_lowest values (1);
    insert into half values (1, 1), (11, 1);
";

#[tokio::test]
async fn begin_names_the_tables_that_change_with_it() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(FAMILY).await.unwrap();
        // A foreign key that does nothing changes nothing.
        client.batch_execute("alter table t disable trigger all").await.unwrap();
        let (app, id) = connected(&db).await;
        let affects = async |id: &str, table: &str| {
            let column = if table == "stays" { "a" } else { "id" };
            let mut request = same("csv", table, &[column]);
            request["existing"] = json!({ "rows": "replace" });
            let path = format!("/api/connections/{id}/imports");
            let mut begun = app.post(&path, request).await.ok().json();
            app.delete(&format!("/api/imports/{}", begun["id"].as_str().unwrap())).await.ok();
            begun["affects"].take()
        };
        assert_eq!(affects(&id, "t").await, json!([]));
        client.batch_execute("alter table t enable trigger all").await.unwrap();
        client.batch_execute("alter table off drop constraint off_t_fkey").await.unwrap();
        if db.version > 17 {
            let idle = "alter table off add foreign key (t) references t on delete cascade \
                        not enforced";
            client.batch_execute(idle).await.unwrap();
        }

        let affected = |schema: &str, table: &str, action: &str| {
            json!({ "schema": schema, "table": table, "action": action })
        };
        let expected = json!([
            affected("other", "gone", "delete"),
            affected("public", "Two", "delete"),
            affected("public", "Two", "setNull"),
            affected("public", "defaults", "setDefault"),
            affected("public", "gone", "delete"),
            affected("public", "half", "setNull"),
            affected("public", "nulls", "setNull"),
            affected("public", "of_lowest", "delete"),
            affected("public", "of_parts", "setNull"),
            affected("public", "parts", "delete"),
        ]);
        assert_eq!(affects(&id, "t").await, expected);
        // The catalogs show the names to everybody.
        let (role, weak) = limited(&db, &app, "grant select, insert, delete on t to ROLE").await;
        assert_eq!(affects(&weak, "t").await, expected);
        client.batch_execute(&format!("drop owned by {role}; drop role {role}")).await.unwrap();

        // A partitioned table is one table, and so are the others with its partitions.
        let parts = json!([
            affected("public", "of_lowest", "delete"),
            affected("public", "of_parts", "setNull"),
        ]);
        assert_eq!(affects(&id, "parts").await, parts);
        assert_eq!(affects(&id, "lowest").await, parts);
        assert_eq!(affects(&id, "high").await, json!([affected("public", "of_parts", "setNull")]));
        assert_eq!(affects(&id, "stays").await, json!([]));
        // Somebody takes the partition out at this moment, and no DELETE comes to it any more.
        let detaching = async |pending: bool| {
            let sql = format!(
                "update pg_inherits set inhdetachpending = {pending}
                 where inhrelid = 'lowest'::regclass"
            );
            client.batch_execute(&sql).await.unwrap();
        };
        detaching(true).await;
        let without = json!([affected("public", "of_parts", "setNull")]);
        assert_eq!(affects(&id, "parts").await, without);
        detaching(false).await;

        // What Postgres does is what was said.
        let tables = "select format('%I.%I', nspname, relname) from pg_class c
                      join pg_namespace n on n.oid = relnamespace
                      where relkind in ('r', 'p') and not relispartition
                        and nspname in ('public', 'other') and c.oid <> 't'::regclass order by 1";
        let tables = client.query(tables, &[]).await.unwrap();
        let tables: Vec<&str> = tables.iter().map(|row| row.get(0)).collect();
        let rows = async || {
            let mut all = Vec::new();
            for table in &tables {
                all.push(texts(&client, &format!("select * from {table} order by 1")).await);
            }
            all
        };
        let before = rows().await;
        client.batch_execute("delete from t where id = 1").await.unwrap();
        let after = rows().await;
        let changed = (0..tables.len()).filter(|&n| before[n] != after[n]).map(|n| tables[n]);
        let name = |one: &Value| {
            let (schema, table) = (one["schema"].as_str().unwrap(), one["table"].as_str().unwrap());
            format!("{schema}.{table}").replace("Two", "\"Two\"")
        };
        let mut named: Vec<String> = expected.as_array().unwrap().iter().map(name).collect();
        named.dedup();
        named.sort();
        assert_eq!(changed.collect::<Vec<_>>(), named);
    })
    .await;
}

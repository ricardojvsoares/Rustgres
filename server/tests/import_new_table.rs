//! What `pg/import/create.rs` does: the table of an import comes with its rows, or not at all.

mod common;

use common::{
    TestDb,
    app::{connected, until},
    both,
    importing::{NO_CONNECTION, begin, import, invalid, listed, refused, request, same, texts},
};
use rustgres::{
    import::{Value as Cell, detect::Detector},
    pg::import::{ImportFail, Outcome},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use tokio_postgres::Client;

/// A request for a new table in `public`. Each column has its name in the file, its own and a type.
fn new(format: &str, table: &str, columns: &[(&str, &str, &str)]) -> Value {
    let names: Vec<_> = columns.iter().map(|(from, to, _)| (*from, *to)).collect();
    let mut request = request(format, table, &names);
    for (n, (_, _, kind)) in columns.iter().enumerate() {
        request["columns"][n]["kind"] = json!(kind);
    }
    request["create"] = json!(true);
    request
}

/// A new table with one column of numbers.
fn numbers(table: &str) -> Value {
    new("csv", table, &[("a", "a", "bigint")])
}

/// The names in `public`, except those of array types.
async fn names(client: &Client) -> Vec<String> {
    let sql = "select relname from pg_class where relnamespace = 'public'::regnamespace
               union select typname from pg_type
                     where typnamespace = 'public'::regnamespace and typelem = 0 order by 1";
    client.query(sql, &[]).await.unwrap().iter().map(|row| row.get(0)).collect()
}

/// A condition: this many statements wait for a lock.
fn waiting(count: u32) -> String {
    format!(
        "(select count(*) from pg_stat_activity
          where wait_event_type = 'Lock' and datname = current_database()) = {count}"
    )
}

#[tokio::test]
async fn a_new_table_gets_every_type() {
    both(|db| async move {
        let client = db.client().await;
        // What comes out does not depend on how the role writes and reads dates.
        let name = &db.config.database;
        let style = format!(
            "alter database {name} set datestyle = 'SQL, DMY';
             alter database {name} set timezone = 'Asia/Kolkata'"
        );
        client.batch_execute(&style).await.unwrap();
        let kinds = [
            ("yes", "boolean", "boolean", "true"),
            ("big", "bigint", "bigint", "-9223372036854775808"),
            ("num", "numeric", "numeric", "12345678901234567890.123456789"),
            ("day", "date", "date", "2024-02-03"),
            ("at", "timestamp", "timestamp without time zone", "2024-02-03 04:05:06.123456"),
            ("zone", "timestamptz", "timestamp with time zone", "2024-02-03T04:05:06.123456+02:00"),
            ("id", "uuid", "uuid", "00112233-4455-6677-8899-aabbccddeeff"),
            ("doc", "jsonb", "jsonb", "{\"a\": [1, null]}"),
            ("note", "text", "text", " x\\ty\n"),
        ];
        let columns = kinds.map(|(name, kind, _, _)| (name, name, kind));
        let quoted: Vec<String> =
            kinds.iter().map(|(.., text)| format!("\"{}\"", text.replace('"', "\"\""))).collect();
        let header = kinds.map(|(name, ..)| name).join(",");
        let csv = format!("{header}\n{}\n,,,,,,,,\n", quoted.join(","));
        let object: serde_json::Map<String, Value> = kinds
            .iter()
            .map(|(name, kind, _, text)| {
                let raw = matches!(*kind, "boolean" | "jsonb").then(|| serde_json::from_str(text));
                (name.to_string(), raw.map_or(json!(text), Result::unwrap))
            })
            .collect();
        let jsonl = format!("{}\n{{\"yes\":null}}\n", json!(object));
        for (format, file) in [("csv", csv), ("jsonl", jsonl)] {
            let done = import(&db, new(format, format, &columns), &file).await.unwrap();
            assert_eq!((done.read, done.inserted), (2, 2));
            let found = "select format_type(atttypid, atttypmod), attnotnull, atthasdef
                         from pg_attribute where attrelid = $1::text::regclass and attnum > 0
                         order by attnum";
            let found = client.query(found, &[&format]).await.unwrap();
            let expected = kinds.map(|(_, _, written, _)| (written, false, false));
            let found: Vec<(&str, bool, bool)> =
                found.iter().map(|row| (row.get(0), row.get(1), row.get(2))).collect();
            assert_eq!(found, expected);
            let same = kinds.map(|(name, _, written, text)| {
                format!("coalesce({name} = $x${text}$x$::{written}, false)")
            });
            let sql = format!("select {} from {format}", same.join(" and "));
            assert_eq!(texts(&client, &sql).await, ["(t)", "(f)"], "{format}");
            let empty = format!("select count(*) from {format} where num_nulls({header}) = 9");
            assert_eq!(texts(&client, &empty).await, ["(1)"]);
        }
        // No key, index or anything else came with them.
        assert_eq!(names(&client).await, ["csv", "jsonl"]);

        // A text in a JSON file is a text in JSON too. One in a CSV file is written as JSON.
        for (format, file) in [("jsonl", "{\"doc\":\"[1]\"}"), ("csv", "doc\n\"\"\"[1]\"\"\"\n")] {
            let table = format!("texts_{format}");
            import(&db, new(format, &table, &[("doc", "doc", "jsonb")]), file).await.unwrap();
            let sql = format!("select doc = to_jsonb('[1]'::text) from {table}");
            assert_eq!(texts(&client, &sql).await, ["(t)"], "{format}");
        }
        until(&client, NO_CONNECTION).await;
    })
    .await;
}

#[tokio::test]
async fn the_shown_sql_creates_the_table() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table log(ran text);
                 create function note() returns event_trigger language plpgsql
                     as $$ begin insert into log values (current_query()); end $$;
                 create event trigger note on ddl_command_end when tag in ('CREATE TABLE')
                     execute function note()",
            )
            .await
            .unwrap();
        let columns =
            [("n", "Order's", "bigint"), ("t", "a\"b", "timestamptz"), ("j", "j", "jsonb")];
        let begun = begin(&db, new("csv", "My \"T", &columns)).await.unwrap();
        let sql = "CREATE TABLE \"public\".\"My \"\"T\" (\n    \
                       \"Order's\" bigint,\n    \
                       \"a\"\"b\" timestamp with time zone,\n    \
                       \"j\" pg_catalog.jsonb\n);\n\
                   INSERT INTO \"public\".\"My \"\"T\" (\"Order's\", \"a\"\"b\", \"j\")\n\
                   SELECT r.c1, r.c2, pg_catalog.jsonb_in(pg_catalog.textout(r.c3))\n\
                   FROM pg_temp.rustgres_import AS i\n\
                   CROSS JOIN LATERAL pg_catalog.json_to_record(i.data) \
                   AS r(c1 bigint, c2 timestamp with time zone, c3 pg_catalog.text)";
        assert_eq!(begun.sql(), sql);
        begun.part(0, b"n,t,j\n1,,2\n").await.unwrap();

        assert_eq!(names(&client).await, ["log"]);
        let done = begun.finish(1).await.unwrap();
        let ran = "select ran from log where ran like '%public%'";
        let ran: String = client.query_one(ran, &[]).await.unwrap().get(0);
        assert_eq!(Some(&*ran), sql.split(";\n").next());
        let oid = "select '\"My \"\"T\"'::regclass::oid";
        let oid: u32 = client.query_one(oid, &[]).await.unwrap().get(0);
        let created = json!({ "oid": oid, "schema": "public", "name": "My \"T", "kind": "table" });
        assert_eq!(json!(done)["created"], created);
        // Asking again gives the same answer.
        assert_eq!(begun.finish(1).await.unwrap(), done);

        // An import into a table that exists says nothing about it.
        let done = import(&db, request("csv", "My \"T", &[("n", "Order's")]), "n\n2\n").await;
        assert_eq!(json!(done.unwrap()).get("created"), None);
    })
    .await;
}

#[tokio::test]
async fn awkward_names_are_kept() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create schema \"a.\"\"B\"").await.unwrap();
        let longest = format!("{}é", "ü".repeat(30) + "x");
        assert_eq!(longest.len(), 63);
        let awkward = [
            "select",
            "Upper",
            " space ",
            "quote\"",
            "it's",
            "a.b",
            "$1",
            "%s",
            "\\",
            "é",
            "new\nline",
            "--",
            "/*",
            "oid",
            "CTID",
            "1",
            &longest,
        ];
        let columns: Vec<_> = awkward.iter().map(|name| (*name, *name, "text")).collect();
        let row = format!("{{{}}}\n", {
            let pairs: Vec<_> =
                awkward.iter().map(|name| format!("{}:{}", json!(name), json!(name))).collect();
            pairs.join(",")
        });
        for schema in ["public", "a.\"B"] {
            for table in awkward {
                let mut request = new("jsonl", table, &columns);
                request["schema"] = json!(schema);
                let done = import(&db, request, &row).await.unwrap();
                assert_eq!(done.inserted, 1, "{table}");
                let sql = "select array(select attname::text from pg_attribute
                                        where attrelid = c.oid and attnum > 0 order by attnum)
                           from pg_class c join pg_namespace n on n.oid = relnamespace
                           where nspname = $1 and relname = $2";
                let found = client.query_one(sql, &[&schema, &table]).await.unwrap();
                assert_eq!(found.get::<_, Vec<String>>(0), awkward, "{table}");
            }
        }
    })
    .await;
}

#[tokio::test]
async fn names_that_cannot_be_are_refused() {
    both(|db| async move {
        let client = db.client().await;
        let why = async |request: Value| refused(begin(&db, request).await);
        let long = "ü".repeat(32);
        let cut = |name: &str| {
            format!("The name \"{name}\" is longer than 63 bytes, and Postgres would cut it.")
        };
        assert_eq!(why(numbers(&long)).await, cut(&long));
        assert_eq!(why(numbers(&"x".repeat(64))).await, cut(&"x".repeat(64)));
        assert_eq!(why(numbers("")).await, "The new table needs a name.");
        assert_eq!(why(numbers("a\0b")).await, "A name cannot have a zero character.");

        let column = |name: &str| new("csv", "t", &[("a", name, "bigint"), ("b", "b", "text")]);
        assert_eq!(why(column(&long)).await, cut(&long));
        assert_eq!(why(column("")).await, "The column for \"a\" needs a name.");
        assert_eq!(why(column("a\0")).await, "A name cannot have a zero character.");
        assert_eq!(why(column("b")).await, "The column b of the table was chosen twice.");
        for name in ["tableoid", "cmax", "xmax", "cmin", "xmin", "ctid"] {
            let message = format!("Every table of Postgres has a hidden column {name} already.");
            assert_eq!(why(column(name)).await, message);
            let sql = format!("create table t({name} int)");
            assert!(client.batch_execute(&sql).await.is_err(), "{name}");
        }

        let mut schema = numbers("t");
        schema["schema"] = json!("none");
        assert_eq!(why(schema.clone()).await, "There is no schema none.");
        client.batch_execute("create temporary table x()").await.unwrap();
        let temporary = texts(&client, "select pg_my_temp_schema()::regnamespace").await;
        for name in ["pg_catalog", "pg_toast", "pg_temp", temporary[0].trim_matches(['(', ')'])] {
            schema["schema"] = json!(name);
            let message = format!("The schema {name} belongs to Postgres itself.");
            assert_eq!(why(schema.clone()).await, message);
        }

        assert_eq!(why(new("csv", "t", &[])).await, "Choose at least one column.");
        let many: Vec<String> = (1..=1601).map(|n| format!("c{n}")).collect();
        let many: Vec<_> = many.iter().map(|name| (&**name, &**name, "boolean")).collect();
        assert_eq!(why(new("csv", "t", &many)).await, "A table can have at most 1,600 columns.");
        begin(&db, new("csv", "t", &many[1..])).await.unwrap();

        let mut wrong = numbers("t");
        wrong["columns"][0]["kind"] = Value::Null;
        assert_eq!(why(wrong).await, "The new column a needs a type.");
        let mut wrong = numbers("t");
        wrong["create"] = json!(false);
        let message = "Only a new table can get a type for the column a.";
        assert_eq!(why(wrong).await, message);
        for existing in
            [json!({ "rows": "replace" }), json!({ "rows": "match", "key": ["a"], "update": true })]
        {
            let mut wrong = numbers("t");
            wrong["existing"] = existing;
            assert_eq!(why(wrong).await, "A new table has no rows to replace or to match.");
        }
        // No other text is a type.
        let mut wrong = numbers("t");
        for kind in ["int", "BIGINT", "text; drop table x", "varchar(3)"] {
            wrong["columns"][0]["kind"] = json!(kind);
            let read = serde_json::from_value::<rustgres::pg::import::Request>(wrong.clone());
            assert!(read.is_err(), "{kind}");
        }

        let mut read_only = db.clone();
        read_only.config.read_only = true;
        let message = refused(begin(&read_only, numbers("t")).await);
        assert_eq!(message, "This connection is read-only.");
        assert_eq!(names(&client).await, Vec::<String>::new());
    })
    .await;
}

/// Postgres converts names to the encoding of the database, and not every one has all characters.
#[tokio::test]
async fn a_name_that_the_database_cannot_store_is_refused() {
    both(|db| async move {
        let client = db.client().await;
        let mut latin = db.clone();
        latin.config.database += "_names";
        let name = latin.config.database.clone();
        let create =
            format!("create database {name} encoding 'LATIN1' locale 'C' template template0");
        client.batch_execute(&create).await.unwrap();
        let inside = latin.client().await;
        inside.batch_execute("create table old(a text)").await.unwrap();
        let message = |name: &str, character: &str| {
            format!(
                "The name \"{name}\" has the character {character}, which this database cannot \
                 store."
            )
        };

        let table = message("x😀 €", "\"😀\" (U+1F600)");
        assert_eq!(refused(begin(&latin, numbers("x😀 €")).await), table);
        let columns = [("a", "é", "text"), ("b", "b€", "text"), ("c", "c😀", "text")];
        let column = message("b€", "\"€\" (U+20AC)");
        let wanted = new("csv", "t", &columns);
        assert_eq!(refused(begin(&latin, wanted).await), column);
        let mut wanted = numbers("t");
        wanted["schema"] = json!("s\u{200b}");
        let schema = message("s\u{200b}", "\"\\u{200b}\" (U+200B)");
        assert_eq!(refused(begin(&latin, wanted).await), schema);

        // The preview still says what is wrong with the values.
        let (app, id) = connected(&latin).await;
        let columns = json!([{ "from": "a", "to": "b€", "kind": "bigint" }]);
        let body = json!({
            "format": numbers("t")["format"], "text": "a\nx\n", "last": true,
            "into": { "schema": "public", "table": "t", "create": true, "columns": columns },
        });
        let path = format!("/api/connections/{id}/imports/preview");
        let answer = app.post(&path, body).await.ok().json();
        assert_eq!(answer["reason"], column);
        assert_eq!(answer["warnings"][0]["message"], BIGINT);

        // No table that exists has such a name.
        assert_eq!(refused(begin(&latin, same("csv", "x😀 €", &["a"])).await), table);
        let mut wanted = same("csv", "old", &["a"]);
        wanted["schema"] = json!("s\u{200b}");
        assert_eq!(refused(begin(&latin, wanted).await), schema);
        let target = format!("/api/connections/{id}/imports/target?schema=public&table=%E2%82%AC");
        let answer = app.get(&target).await;
        assert_eq!(answer.status, 400);
        assert_eq!(answer.json()["error"]["message"], message("€", "\"€\" (U+20AC)"));
        let missing = refused(begin(&latin, same("csv", "old", &["b€"])).await);
        assert!(missing.contains("b€") && !missing.contains("encoding"), "{missing}");

        // The names in the file may have any character, and other names work.
        let wanted = new("csv", "tä", &[("a😀", "é", "text")]);
        assert_eq!(import(&latin, wanted, "a😀\nü\n").await.unwrap().inserted, 1);
        assert_eq!(texts(&inside, "select \"é\" from \"tä\"").await, ["(ü)"]);
        client.batch_execute(&format!("drop database {name} with (force)")).await.unwrap();
    })
    .await;
}

/// Postgres itself is asked about the same names.
#[tokio::test]
async fn begin_and_postgres_agree_about_names() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table tab(a int primary key, s serial); create table part(a int)
                     partition by range (a);
                 create view view as select 1; create materialized view mat as select 1;
                 create sequence seq; create index idx on tab(s);
                 create index part_idx on part(a);
                 create type mood as enum ('a'); create domain dom as int;
                 create type comp as (a int); create type span as range (subtype = int);
                 create type shell; create function func() returns int language sql as 'select 1';
                 create foreign data wrapper w; create server far foreign data wrapper w;
                 create foreign table outside(a int) server far;
                 create schema other; create table other.elsewhere(a int)",
            )
            .await
            .unwrap();
        let taken = |kind: &str, name: &str| {
            Some(format!("The schema public has {kind} with the name {name} already."))
        };
        for (name, expected) in [
            ("tab", taken("a table", "tab")),
            ("part", taken("a table", "part")),
            ("view", taken("a view", "view")),
            ("mat", taken("a materialized view", "mat")),
            ("seq", taken("a sequence", "seq")),
            ("tab_s_seq", taken("a sequence", "tab_s_seq")),
            ("idx", taken("an index", "idx")),
            ("tab_pkey", taken("an index", "tab_pkey")),
            ("part_idx", taken("an index", "part_idx")),
            ("outside", taken("a foreign table", "outside")),
            ("mood", taken("a type", "mood")),
            ("dom", taken("a type", "dom")),
            ("comp", taken("a type", "comp")),
            ("span", taken("a type", "span")),
            ("span_multirange", taken("a type", "span_multirange")),
            // Postgres gives the type of an array another name.
            ("_tab", None),
            ("_mood", None),
            ("shell", None),
            ("func", None),
            ("w", None),
            ("Tab", None),
            ("elsewhere", None),
            ("other", None),
        ] {
            let begun = begin(&db, numbers(name)).await;
            let sql = format!("begin; create table \"{name}\"(a bigint)");
            let created = client.batch_execute(&sql).await;
            client.batch_execute("rollback").await.unwrap();
            assert_eq!(created.is_err(), expected.is_some(), "{name}: {created:?}");
            match expected {
                Some(message) => assert_eq!(refused(begun), message),
                None => {
                    let begun = begun.unwrap();
                    begun.part(0, b"a\n1\n").await.unwrap();
                    begun.finish(1).await.unwrap();
                    client.batch_execute(&format!("drop table \"{name}\"")).await.unwrap();
                }
            }
        }
    })
    .await;
}

/// The message for a name that was free when the import began.
fn taken_meanwhile(name: &str) -> String {
    format!(
        "Something else in the schema public got the name {name} after this import began, so \
         nothing was written. Choose another name and import the file again."
    )
}

#[tokio::test]
async fn a_name_that_is_taken_meanwhile() {
    both(|db| async move {
        let client = db.client().await;
        for (create, drop) in [
            ("create table t(a text)", "drop table t"),
            ("create view t as select 1", "drop view t"),
            ("create sequence t", "drop sequence t"),
            ("create type t as enum ()", "drop type t"),
            ("create table x(a int); create index t on x(a)", "drop table x"),
        ] {
            // Somebody was faster.
            let begun = begin(&db, numbers("t")).await.unwrap();
            begun.part(0, b"a\n1\n").await.unwrap();
            client.batch_execute(create).await.unwrap();
            assert_eq!(refused(begun.finish(1).await), taken_meanwhile("t"), "{create}");
            assert!(matches!(begun.finish(1).await, Err(ImportFail::Ended)));
            client.batch_execute(drop).await.unwrap();

            // Somebody is about to be, and nobody can know yet how that ends.
            for (end, wins) in [("commit", true), ("rollback", false)] {
                let begun = begin(&db, numbers("t")).await.unwrap();
                begun.part(0, b"a\n1\n").await.unwrap();
                let other = db.client().await;
                other.batch_execute(&format!("begin; {create}")).await.unwrap();
                let (done, ()) = tokio::join!(begun.finish(1), async {
                    until(&client, &waiting(1)).await;
                    other.batch_execute(end).await.unwrap();
                });
                if wins {
                    assert_eq!(refused(done), taken_meanwhile("t"), "{create}");
                    client.batch_execute(drop).await.unwrap();
                } else {
                    assert_eq!(done.unwrap().inserted, 1, "{create}");
                    client.batch_execute("drop table t").await.unwrap();
                }
            }
        }
        // The rows of the other one are never touched, also when it looks the same.
        let begun = begin(&db, numbers("t")).await.unwrap();
        begun.part(0, b"a\n1\n").await.unwrap();
        client.batch_execute("create table t(a bigint)").await.unwrap();
        assert_eq!(refused(begun.finish(1).await), taken_meanwhile("t"));
        assert_eq!(texts(&client, "select * from t").await, Vec::<String>::new());

        // The schema can go too.
        client.batch_execute("create schema s").await.unwrap();
        let mut request = numbers("t");
        request["schema"] = json!("s");
        let begun = begin(&db, request).await.unwrap();
        begun.part(0, b"a\n1\n").await.unwrap();
        client.batch_execute("drop schema s").await.unwrap();
        assert_eq!(refused(begun.finish(1).await), "There is no schema s any more.");
        until(&client, NO_CONNECTION).await;
    })
    .await;
}

/// Two imports want the same name, and one gets it.
#[tokio::test]
async fn two_imports_of_one_name() {
    both(|db| async move {
        let client = db.client().await;
        for _ in 0..5 {
            let ready = async || {
                let begun = begin(&db, numbers("t")).await.unwrap();
                begun.part(0, b"a\n1\n").await.unwrap();
                begun
            };
            let (one, two) = tokio::join!(ready(), ready());
            let (one, two) = tokio::join!(one.finish(1), two.finish(1));
            let (won, lost) = if one.is_ok() { (one, two) } else { (two, one) };
            assert_eq!(won.unwrap().inserted, 1);
            assert_eq!(refused(lost), taken_meanwhile("t"));
            assert_eq!(texts(&client, "select * from t").await, ["(1)"]);
            client.batch_execute("drop table t").await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn a_failure_leaves_no_table() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table log(tag text);
                 create function slow() returns event_trigger language plpgsql
                     as $$ begin perform pg_sleep(1); end $$;
                 create event trigger slow on ddl_command_end when tag in ('CREATE TABLE')
                     execute function slow()",
            )
            .await
            .unwrap();
        let ready = async |file: &str| {
            let begun = begin(&db, numbers("t")).await.unwrap();
            begun.part(0, file.as_bytes()).await.unwrap();
            begun
        };
        let nothing = async || {
            assert_eq!(names(&client).await, ["log"]);
            until(&client, NO_CONNECTION).await;
        };

        // A wrong value, a broken file, a lost part, and nobody who goes on.
        let problems = invalid(ready("a\n1\nx\n").await.finish(1).await);
        assert_eq!(problems.rows, 1);
        nothing().await;
        let broken = ready("a\n1\n\"x").await.finish(1).await;
        assert!(matches!(broken, Err(ImportFail::Broken(_))), "{broken:?}");
        nothing().await;
        assert!(matches!(
            ready("a\n1\n").await.finish(2).await,
            Err(ImportFail::OutOfOrder { expected: 1 })
        ));
        nothing().await;

        // Cancelled while the file is sent, and while the table is being created.
        let begun = ready("a\n1\n").await;
        assert!(begun.cancel().await);
        nothing().await;
        let begun = ready("a\n1\n").await;
        let sleeping = "EXISTS (SELECT FROM pg_stat_activity WHERE wait_event = 'PgSleep'
                            AND application_name = 'Rustgres' AND datname = current_database())";
        let (done, undone) = tokio::join!(begun.finish(1), async {
            until(&client, sleeping).await;
            begun.cancel().await
        });
        assert!(undone, "{done:?}");
        nothing().await;

        // Dropped halfway.
        let begun = ready("a\n1\n").await;
        let work = tokio::time::timeout(Duration::from_millis(300), begun.finish(1)).await;
        assert!(work.is_err());
        nothing().await;

        // An error after the table was created.
        let wide: Vec<String> = (1..=1600).map(|n| format!("c{n}")).collect();
        let columns: Vec<_> = wide.iter().map(|name| (&**name, &**name, "bigint")).collect();
        let file = format!("{}\n{}\n", wide.join(","), vec!["1"; 1600].join(","));
        let failed = import(&db, new("csv", "t", &columns), &file).await;
        let Err(ImportFail::Pg(fail)) = failed else { panic!("{failed:?}") };
        assert_eq!(fail.sqlstate.as_deref(), Some("54000"));
        let why = "A row takes more space than Postgres has for one, so nothing was written. That \
                   happens with very many columns, so leave some of them out. (row is too big: ";
        assert!(fail.message.starts_with(why), "{}", fail.message);
        nothing().await;
    })
    .await;
}

/// Only the end of an import takes the name.
#[tokio::test]
async fn an_upload_makes_nobody_wait() {
    both(|db| async move {
        let client = db.client().await;
        let begun = begin(&db, numbers("t")).await.unwrap();
        begun.part(0, b"a\n1\n").await.unwrap();
        client
            .batch_execute(
                "set lock_timeout = '100ms'; create table t(a int); drop table t;
                 alter schema public rename to gone; alter schema gone rename to public",
            )
            .await
            .unwrap();
        begun.part(1, b"2\n").await.unwrap();
        assert_eq!(begun.finish(2).await.unwrap().inserted, 2);
    })
    .await;
}

/// A connection of a new role with the search path of nobody else, after `grants` for `ROLE`.
async fn limited(db: &TestDb, client: &Client, grants: &str) -> TestDb {
    let name = format!("r_{}", db.config.database);
    client
        .batch_execute(&format!(
            "drop role if exists {name}; create role {name} login password 'test'; {}",
            grants.replace("ROLE", &name)
        ))
        .await
        .unwrap();
    let mut limited = db.clone();
    limited.config.user = name;
    limited
}

#[tokio::test]
async fn a_role_that_may_not_create_is_told() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute("create schema s; revoke all on schema public from public")
            .await
            .unwrap();
        let limited = limited(&db, &client, "").await;
        let user = &limited.config.user;
        let mut request = numbers("t");
        request["schema"] = json!("s");
        for grant in [
            "grant usage on schema s to",
            "revoke all on schema s from",
            "grant create on schema s to",
        ] {
            client.batch_execute(&format!("{grant} {user}")).await.unwrap();
            let message = "This role may not create tables in the schema s. Ask for the CREATE and \
                           USAGE privileges on it.";
            assert_eq!(refused(begin(&limited, request.clone()).await), message, "{grant}");
        }
        client.batch_execute(&format!("grant usage on schema s to {user}")).await.unwrap();
        assert_eq!(import(&limited, request.clone(), "a\n1\n").await.unwrap().inserted, 1);
        let owner = "select tableowner from pg_tables where schemaname = 's'";
        assert_eq!(texts(&client, owner).await, [format!("({user})")]);

        // A right that is lost meanwhile.
        request["table"] = json!("u");
        let begun = begin(&limited, request).await.unwrap();
        begun.part(0, b"a\n1\n").await.unwrap();
        client.batch_execute(&format!("revoke create on schema s from {user}")).await.unwrap();
        let failed = begun.finish(1).await;
        let Err(ImportFail::Pg(fail)) = failed else { panic!("{failed:?}") };
        assert_eq!(fail.message, "permission denied for schema s");
        client.batch_execute(&format!("drop owned by {user}; drop role {user}")).await.unwrap();
    })
    .await;
}

/// Default privileges can take rights on new tables away from the role that creates them, also on
/// the temporary one of the import.
#[tokio::test]
async fn a_role_that_may_not_use_its_new_tables() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table old(a bigint)").await.unwrap();
        let grants = "grant create on schema public to ROLE; grant select, insert on old to ROLE;
                      alter default privileges for role ROLE revoke insert on tables from ROLE";
        let limited = limited(&db, &client, grants).await;
        let user = &limited.config.user;
        let rights = async |change: &str| {
            let sql = format!("alter default privileges for role {user} {change} {user}");
            client.batch_execute(&sql).await.unwrap();
        };

        // The table of the import is nobody else's business.
        let done = import(&limited, same("csv", "old", &["a"]), "a\n1\n").await.unwrap();
        assert_eq!(done.inserted, 1);
        let message = "This role may not insert into the new table, because default privileges or \
                       an event trigger of this database took that right away. Nothing was \
                       written.";
        assert_eq!(refused(import(&limited, numbers("t"), "a\n1\n").await), message);
        let problems = invalid(import(&limited, numbers("t"), "a\nx\n").await);
        assert_eq!(listed(&problems), [(1, 2, "a", BIGINT)]);
        assert_eq!(names(&client).await, ["old"]);

        // Writing needs only this one.
        rights("grant insert on tables to").await;
        rights("revoke select, update, delete on tables from").await;
        assert_eq!(import(&limited, numbers("t"), "a\n1\n").await.unwrap().inserted, 1);
        assert_eq!(texts(&client, "select a from t").await, ["(1)"]);
        client.batch_execute(&format!("drop owned by {user}; drop role {user}")).await.unwrap();
    })
    .await;
}

/// Everything that a database does with a new table happens here too.
#[tokio::test]
async fn a_new_table_is_made_as_postgres_does() {
    both(|db| async move {
        let client = db.client().await;
        let name = &db.config.database;
        client
            .batch_execute(&format!(
                "alter default privileges grant select on tables to public;
                 alter database {name} set default_table_access_method = 'heap';
                 create table log(what text);
                 create function note() returns event_trigger language plpgsql as $$
                     begin insert into log select tg_tag || ' ' || object_identity
                           from pg_event_trigger_ddl_commands() where object_type = 'table'; end $$;
                 create event trigger note on ddl_command_end execute function note()"
            ))
            .await
            .unwrap();
        assert_eq!(import(&db, numbers("t"), "a\n1\n").await.unwrap().inserted, 1);
        let logged = texts(&client, "select * from log where what like '%public%'").await;
        assert_eq!(logged, ["(\"CREATE TABLE public.t\")"]);
        let readable = "select grantee, privilege_type from information_schema.role_table_grants
                        where table_name = 't' and grantee = 'PUBLIC'";
        assert_eq!(texts(&client, readable).await, ["(PUBLIC,SELECT)"]);

        // An event trigger that adds a column is as good as one that writes to a log.
        let change = async |sql: &str| {
            let sql = format!(
                "create or replace function note() returns event_trigger language plpgsql as $$
                 begin
                     if exists (select from pg_event_trigger_ddl_commands()
                                where command_tag = 'CREATE TABLE'
                                  and object_identity like 'public.%') then {sql}; end if;
                 end $$"
            );
            client.batch_execute(&sql).await.unwrap();
        };
        change("alter table public.u add at date default '2020-01-01'").await;
        assert_eq!(import(&db, numbers("u"), "a\n1\n").await.unwrap().inserted, 1);
        assert_eq!(texts(&client, "select * from u").await, ["(1,2020-01-01)"]);

        // One that changes a chosen column is not: numbers would be rounded without a word.
        change("alter table public.v alter a type numeric(9,1)").await;
        let request = new("csv", "v", &[("a", "a", "numeric")]);
        let message = "An event trigger of this database changed the new table, so its columns are \
                       not the chosen ones. Nothing was written.";
        assert_eq!(refused(import(&db, request.clone(), "a\n1.26\n").await), message);
        change("alter table public.v rename to w").await;
        assert_eq!(refused(import(&db, request.clone(), "a\n1.26\n").await), message);
        change("alter table public.v rename a to b").await;
        assert_eq!(refused(import(&db, request.clone(), "a\n1.26\n").await), message);
        // One that forbids it says so in its own words.
        change("raise 'no tables today' using errcode = 'duplicate_table'").await;
        let failed = import(&db, request, "a\n1.26\n").await;
        let Err(ImportFail::Pg(fail)) = failed else { panic!("{failed:?}") };
        assert_eq!(fail.message, "no tables today");
        assert_eq!(names(&client).await, ["log", "t", "u"]);

        // The role may not use this tablespace.
        client.batch_execute("drop event trigger note").await.unwrap();
        let limited = limited(&db, &client, "grant create on schema public to ROLE").await;
        let user = &limited.config.user;
        let space = format!("alter role {user} set default_tablespace = 'pg_global'");
        client.batch_execute(&space).await.unwrap();
        let failed = import(&limited, numbers("w"), "a\n1\n").await;
        let Err(ImportFail::Pg(fail)) = failed else { panic!("{failed:?}") };
        assert!(fail.message.contains("pg_global"), "{}", fail.message);
        client.batch_execute(&format!("drop owned by {user}; drop role {user}")).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_search_path_does_not_change_the_types() {
    both(|db| async move {
        let client = db.client().await;
        let name = &db.config.database;
        client
            .batch_execute(&format!(
                "create schema evil; create domain evil.text as varchar(1);
                 create domain evil.numeric as pg_catalog.numeric(3,1);
                 create domain evil.date as int; create domain evil.uuid as int;
                 create domain evil.jsonb as int; create domain evil.int8 as int;
                 alter database {name} set search_path = evil, pg_catalog"
            ))
            .await
            .unwrap();
        let columns = [
            ("a", "a", "text"),
            ("b", "b", "numeric"),
            ("c", "c", "date"),
            ("d", "d", "jsonb"),
            ("e", "e", "bigint"),
        ];
        let file = "a,b,c,d,e\nlong,1234.56,2024-01-02,[],1\n";
        assert_eq!(import(&db, new("csv", "t", &columns), file).await.unwrap().inserted, 1);
        assert_eq!(texts(&client, "select * from t").await, ["(long,1234.56,2024-01-02,[],1)"]);
    })
    .await;
}

/// The SQL says that a table will be created, so it is, however many rows there are.
#[tokio::test]
async fn no_rows_make_an_empty_table() {
    both(|db| async move {
        let client = db.client().await;
        let done = import(&db, numbers("header"), "a\n").await.unwrap();
        assert_eq!((done.read, done.inserted), (0, 0));
        assert_eq!(json!(done)["created"]["name"], "header");
        let list = new("json", "list", &[("a", "a", "bigint")]);
        assert_eq!(json!(import(&db, list, "[]").await.unwrap())["created"]["name"], "list");
        let mut skipping = numbers("skipped");
        skipping["skipInvalid"] = json!(true);
        let done = import(&db, skipping, "a\nx\n").await.unwrap();
        assert_eq!((done.read, done.inserted, done.invalid.rows), (1, 0, 1));
        assert_eq!(names(&client).await, ["header", "list", "skipped"]);
        // A wrong name is still an error.
        let message = refused(import(&db, numbers("t"), "b\n1\n").await);
        assert_eq!(message, "The file has no column \"a\".");
    })
    .await;
}

#[tokio::test]
async fn a_new_table_can_be_opened() {
    both(|db| async move {
        let client = db.client().await;
        let (app, id) = connected(&db).await;
        let api = format!("/api/connections/{id}");
        let objects = format!("{api}/catalog/objects?schema=public");
        // From here on the connection for the catalog is open.
        assert_eq!(app.get(&objects).await.ok().json(), json!([]));
        let mut request = numbers("t");
        let begun = app.post(&format!("{api}/imports"), request.clone()).await.ok().json();
        let import = format!("/api/imports/{}", begun["id"].as_str().unwrap());
        app.put_bytes(&format!("{import}/chunks/0"), "a\n1\n2\n").await.ok();
        assert_eq!(app.get(&objects).await.ok().json(), json!([]));
        let done = app.post(&format!("{import}/finish"), json!({ "parts": 1 })).await.ok().json();
        let oid: u32 = client.query_one("select 't'::regclass::oid", &[]).await.unwrap().get(0);
        let created = json!({ "oid": oid, "schema": "public", "name": "t", "kind": "table" });
        assert_eq!(done["created"], created);
        // The same as in the tree.
        assert_eq!(app.get(&objects).await.ok().json(), json!([created]));
        let one = app.get(&format!("{api}/catalog/object?kind=table&oid={oid}")).await.ok().json();
        assert_eq!(one, created);
        let target = format!("{api}/imports/target?schema=public&table=t");
        assert_eq!(app.get(&target).await.ok().json()["columns"][0]["typeName"], "bigint");

        // A type that is not in the list never gets as far as Postgres.
        request["columns"][0]["kind"] = json!("money");
        let answer = app.post(&format!("{api}/imports"), request).await;
        assert_eq!(answer.status.as_u16(), 422);
    })
    .await;
}

#[tokio::test]
async fn invalid_rows_are_skipped_in_a_new_table_too() {
    both(|db| async move {
        let client = db.client().await;
        let columns = [("n", "n", "bigint"), ("d", "d", "date"), ("u", "u", "uuid")];
        let mut request = new("csv", "t", &columns);
        let good = "1,2024-01-02,00112233-4455-6677-8899-aabbccddeeff\n";
        let file = format!("n,d,u\n{}1.5,2024-02-30,\n1,2024-01-02,x\n1\n{good}", good.repeat(150));
        let problems = invalid(import(&db, request.clone(), &file).await);
        let expected = [
            (151, 152, "n", WHOLE),
            (151, 152, "d", DATE),
            (152, 153, "u", "invalid input syntax for type uuid: \"x\""),
            (153, 154, "-", "The row has 1 value, but the first one has 3."),
        ];
        assert_eq!(problems.rows, 3);
        assert_eq!(listed(&problems)[..3], expected[..3]);
        assert_eq!(listed(&problems)[3].0, 153);
        assert_eq!(names(&client).await, Vec::<String>::new());
        request["skipInvalid"] = json!(true);
        let done: Outcome = import(&db, request, &file).await.unwrap();
        assert_eq!((done.read, done.inserted, &done.invalid), (154, 151, &problems));
        assert_eq!(texts(&client, "select count(*) from t").await, ["(151)"]);
    })
    .await;
}

const WHOLE: &str = "Whole numbers must be written like 1234 here and fit into 64 bits, or import \
                     the column as numeric.";
const BIGINT: &str = "Whole numbers must be written like 1234 here, without zeros or a plus sign \
                      at the start, or import the column as text.";
const NUMERIC: &str = "Numbers must be written like 1234.5 here, without zeros or a plus sign at \
                       the start, or import the column as text.";
const DATE: &str = "Dates must be written like 2024-01-31 here, or import the column as text.";
const HAS_TIME: &str = "This value has a time, so import the column as timestamp or text.";
const HAS_BOTH: &str =
    "This value has a time and a time zone, so import the column as timestamptz or text.";
const TIMESTAMP: &str = "Times must be written like 2024-01-31 10:30:00 here, with at most six \
                         decimals, or import the column as text.";
const HAS_ZONE: &str = "This value has a time zone, so import the column as timestamptz or text.";
const TIMESTAMPTZ: &str = "Times must be written like 2024-01-31 10:30:00+02 here, with at most \
                           six decimals, or import the column as text.";
const NO_ZONE: &str = "This value has no time zone, so import the column as timestamp or text.";

/// A type, values that it does not take with the message for each, and values that it takes with
/// what Postgres then writes.
type Case = (
    &'static str,
    &'static [(&'static str, &'static [&'static str])],
    &'static [(&'static str, &'static str)],
);

const CASES: [Case; 5] = [
    (
        "bigint",
        &[
            (WHOLE, &["1.0", "1e3", "9223372036854775808"]),
            (
                BIGINT,
                &[
                    "007",
                    "-01",
                    " 00",
                    "+49301234",
                    "0x1F",
                    "infinity",
                    "0b1",
                    "0o7",
                    "12_34",
                    "0_7",
                    "x",
                    "- 1",
                ],
            ),
        ],
        &[
            ("0", "0"),
            ("-10", "-10"),
            (" 7 ", "7"),
            ("-9223372036854775808", "-9223372036854775808"),
        ],
    ),
    (
        "numeric",
        &[(
            NUMERIC,
            &["01.5", "+1.5", ".5", "5.", "0x1F", "1_000.5", "1e200000", "inf", "1,5", "$1", "x"],
        )],
        &[
            ("7", "7"),
            ("0.05", "0.05"),
            ("-1.50", "-1.50"),
            ("1e3", "1000"),
            ("NaN", "NaN"),
            ("Infinity", "Infinity"),
            ("-infinity", "-Infinity"),
        ],
    ),
    (
        "date",
        &[
            (
                HAS_TIME,
                &["2024-01-02 03:04", "2024-01-02 00:00:00.0000000", "2024-01-02T03:04:05 BC"],
            ),
            (HAS_BOTH, &["2024-01-02T03:04:05Z", "2024-01-02 03:04+02"]),
            (
                DATE,
                &[
                    "2/1/2024",
                    "1/2/2024",
                    "2/1/2024 10:30",
                    "2024-1-2",
                    "2024-1-2 10:30",
                    "20240102",
                    "20240102 10:30",
                    "20240102T103000",
                    "2024/01/02",
                    "2024.01.02",
                    "Jan 2 2024",
                    "Jan 2 2024 10:30",
                    "2024-02-30",
                    "2024-01-02 24:00",
                    "2024-01-02 03:04 PM",
                    "2024-01-02 Tue",
                    "J2451187",
                    "today",
                    "now",
                    "yesterday",
                    "tomorrow",
                    "epoch",
                    "NaN",
                    "2024",
                    "x",
                ],
            ),
        ],
        &[
            ("2024-01-02", "2024-01-02"),
            (" 2024-01-02 ", "2024-01-02"),
            ("2024-01-02 BC", "2024-01-02 BC"),
            ("0001-02-29 bc", "0001-02-29 BC"),
            ("infinity", "infinity"),
            ("-Infinity", "-infinity"),
        ],
    ),
    (
        "timestamp",
        &[
            (
                HAS_ZONE,
                &[
                    "2024-01-02 03:04Z",
                    "2024-01-02T03:04:05.123+02",
                    "2024-01-02 03:04:05-02:30 BC",
                ],
            ),
            (
                TIMESTAMP,
                &[
                    "2024-1-2 03:04+05",
                    "1/2/2024 03:04+05",
                    "20240102T030405Z",
                    "20240102T030405",
                    "2024/01/02 03:04",
                    "Jan 2 2024 03:04 PST",
                    "2024-01-02 03:04 UTC",
                    "2024-01-02 03:04 am BC",
                    "2024-01-02t03:04",
                    "2024-01-02, 03:04",
                    "2024-01-02 03:04 PM",
                    "2024-01-02 Tue 03:04",
                    "2024-01-02 24:00:00",
                    "2024-01-02 03:04:60",
                    "2024-01-02 03:04:05.9999999",
                    "now",
                    "today",
                    "x",
                ],
            ),
        ],
        &[
            ("2024-01-02", "2024-01-02 00:00:00"),
            ("2024-01-02 BC", "2024-01-02 00:00:00 BC"),
            ("2024-01-02 03:04", "2024-01-02 03:04:00"),
            ("2024-01-02T03:04:05.123456", "2024-01-02 03:04:05.123456"),
            ("2024-01-02 03:04:05.1234560", "2024-01-02 03:04:05.123456"),
            ("2024-01-02 03:04:05.000000000", "2024-01-02 03:04:05"),
            ("2024-01-02 03:04:05.5 BC", "2024-01-02 03:04:05.5 BC"),
            ("infinity", "infinity"),
            ("-infinity", "-infinity"),
        ],
    ),
    (
        "timestamptz",
        &[
            (NO_ZONE, &["2024-01-02", "2024-01-02 03:04", "2024-01-02 BC"]),
            (
                TIMESTAMPTZ,
                &[
                    "2/1/2024 03:04+02",
                    "20240102T030405Z",
                    "2024-01-02 03:04 UTC",
                    "2024-01-02 03:04 Europe/Berlin",
                    "2024-01-02 03:04:05.9999999Z",
                    "2024-01-02 03:04+16",
                    "now",
                    "x",
                ],
            ),
        ],
        &[
            ("2024-01-02 03:04:05Z", "2024-01-02 03:04:05+00"),
            ("2024-01-02T03:04:05.123456+02:30", "2024-01-02 00:34:05.123456+00"),
            ("2024-01-02 03:04:05.0000000-0500", "2024-01-02 08:04:05+00"),
            // The longest that is suggested.
            (
                "2024-01-02T03:04:05.123456000000000000000000000000+15:59",
                "2024-01-01 11:05:05.123456+00",
            ),
            ("0044-03-15 12:00:00+00 BC", "0044-03-15 12:00:00+00 BC"),
            ("infinity", "infinity"),
        ],
    ),
];

/// The types come from the first rows. How Postgres would read a later value that is written in
/// another way depends on its settings and version, or a part is lost.
#[tokio::test]
async fn a_new_table_takes_only_clear_values() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("set datestyle = 'ISO'; set timezone = 'UTC'").await.unwrap();
        for (style, zone) in [("SQL, DMY", "Asia/Kolkata"), ("Postgres, MDY", "UTC")] {
            let name = &db.config.database;
            let settings = format!(
                "alter database {name} set datestyle = '{style}';
                 alter database {name} set timezone = '{zone}'"
            );
            client.batch_execute(&settings).await.unwrap();
            for (kind, bad, good) in CASES {
                for format in ["csv", "jsonl"] {
                    let line = |text: &str| match format {
                        "csv" => format!("\"{text}\"\n"),
                        _ => format!("{{\"a\":\"{text}\"}}\n"),
                    };
                    let bad: Vec<(&str, &str)> = bad
                        .iter()
                        .flat_map(|(message, texts)| texts.iter().map(|text| (*text, *message)))
                        .collect();
                    let texts = good.iter().chain(&bad).map(|(text, _)| line(text));
                    let head = if format == "csv" { "a\n" } else { "" };
                    let file = head.to_owned() + &texts.collect::<String>();
                    let mut wanted = new(format, "t", &[("a", "a", kind)]);
                    wanted["skipInvalid"] = json!(true);
                    let done = import(&db, wanted, &file).await.unwrap();
                    let found: Vec<(u64, &str, &str)> = listed(&done.invalid)
                        .into_iter()
                        .map(|(row, _, column, message)| (row, column, message))
                        .collect();
                    let rows = good.len() as u64 + 1..;
                    let expected: Vec<(u64, &str, &str)> =
                        rows.zip(&bad).map(|(row, (_, message))| (row, "a", *message)).collect();
                    assert_eq!(found, expected, "{kind} from {format}");
                    let written = client.query("select a::text from t", &[]).await.unwrap();
                    let written: Vec<&str> = written.iter().map(|row| row.get(0)).collect();
                    let expected: Vec<&str> = good.iter().map(|(_, written)| *written).collect();
                    assert_eq!(written, expected, "{kind} from {format}");
                    client.batch_execute("drop table t").await.unwrap();
                }
            }
        }

        // The other types take what Postgres takes, and so does every type of a table that exists.
        let kinds = [("b", "b", "boolean"), ("j", "j", "jsonb"), ("t", "t", "text")];
        let file = "b,j,t\nyes, 1 ,007\n1,\"\"\"2/1/2024\"\"\",now\n";
        assert_eq!(import(&db, new("csv", "u", &kinds), file).await.unwrap().inserted, 2);
        client.batch_execute("create table old(n bigint, d date, s timestamp)").await.unwrap();
        let file = "n,d,s\n007,2/1/2024 10:30,2024-01-02 03:04:05.9999999Z\n";
        let done = import(&db, same("csv", "old", &["n", "d", "s"]), file).await.unwrap();
        assert_eq!(done.inserted, 1);
        // Numbers of a JSON file are written in the same ways.
        let wanted = new("jsonl", "v", &[("a", "a", "date")]);
        let problems = invalid(import(&db, wanted, "{\"a\":20240102}\n{\"a\":true}").await);
        assert_eq!(listed(&problems), [(1, 1, "a", DATE), (2, 2, "a", DATE)]);
    })
    .await;
}

/// Whatever two rows lead to a type, an import with that type takes both.
#[tokio::test]
async fn a_suggested_type_takes_its_own_rows() {
    both(|db| async move {
        let client = db.client().await;
        let texts: Vec<&str> = CASES
            .iter()
            .flat_map(|(_, bad, good)| {
                let bad = bad.iter().flat_map(|(_, texts)| texts.iter().copied());
                bad.chain(good.iter().map(|(text, _)| *text))
            })
            .collect();
        for format in ["csv", "jsonl"] {
            let mut suggested: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
            for (n, one) in texts.iter().enumerate() {
                for other in &texts[n..] {
                    let mut detector = Detector::new(format == "jsonl");
                    detector.add(&Cell::Text((*one).into()));
                    detector.add(&Cell::Text((*other).into()));
                    let kind = json!(detector.kind()).as_str().unwrap().to_owned();
                    suggested.entry(kind).or_default().extend([*one, *other]);
                }
            }
            // Texts of a JSON file are no numbers.
            assert_eq!(suggested.len(), if format == "csv" { 6 } else { 4 });
            for (kind, texts) in suggested {
                let (head, line): (&str, fn(&str) -> String) = match format {
                    "csv" => ("a\n", |text| format!("\"{text}\"\n")),
                    _ => ("", |text| format!("{}\n", json!({ "a": text }))),
                };
                let file = texts.iter().fold(head.to_owned(), |file, text| file + &line(text));
                let done = import(&db, new(format, "t", &[("a", "a", &kind)]), &file).await;
                assert_eq!(done.unwrap().inserted, texts.len() as u64, "{kind}");
                client.batch_execute("drop table t").await.unwrap();
            }
        }
    })
    .await;
}

/// The preview marks each cell, so no mistake may hide another one.
#[tokio::test]
async fn every_mistake_of_a_row_is_listed() {
    both(|db| async move {
        let columns = [("n", "n", "bigint"), ("d", "d", "date"), ("s", "s", "timestamp")];
        let file = "s,d,n\nx,x,x\n2024-01-02,2024-01-02,1\nx,2024-01-02,x\n";
        let problems = invalid(import(&db, new("csv", "t", &columns), file).await);
        assert_eq!(problems.rows, 2);
        let expected = [
            (1, 2, "s", TIMESTAMP),
            (1, 2, "d", DATE),
            (1, 2, "n", BIGINT),
            (3, 4, "s", TIMESTAMP),
            (3, 4, "n", BIGINT),
        ];
        assert_eq!(listed(&problems), expected);

        // Also when there are more than an import lists.
        let (app, id) = connected(&db).await;
        let ask = async |columns: usize| {
            let names: Vec<String> = (1..=columns).map(|n| format!("c{n}")).collect();
            let kinds: Vec<_> = names.iter().map(|name| (&**name, &**name, "bigint")).collect();
            let file = names.join(",") + &format!("\n{}", vec!["x"; columns].join(",")).repeat(100);
            let wanted = new("csv", "t", &kinds);
            let into = json!({
                "schema": "public", "table": "t", "create": true, "columns": wanted["columns"],
            });
            let body = json!({
                "format": wanted["format"], "text": file, "last": true, "into": into,
            });
            let path = format!("/api/connections/{id}/imports/preview");
            let answer = app.post(&path, body).await.ok().json();
            (answer["warnings"].as_array().unwrap().len(), answer["reason"].clone())
        };
        assert_eq!(ask(100).await, (10_000, Value::Null));
        let many = "More than 10,000 values do not fit. The first ones are shown.";
        assert_eq!(ask(101).await, (10_000, json!(many)));
    })
    .await;
}

#[tokio::test]
async fn a_preview_of_a_new_table() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create view taken as select 1").await.unwrap();
        let (app, id) = connected(&db).await;
        let ask = async |wanted: &Value, file: &str| {
            let mut into = wanted.clone();
            into.as_object_mut().unwrap().retain(|name, _| name != "format" && name != "seen");
            let body =
                json!({ "format": wanted["format"], "text": file, "last": true, "into": into });
            let path = format!("/api/connections/{id}/imports/preview");
            app.post(&path, body).await.ok().json()
        };
        let columns = [("n", "n", "bigint"), ("d", "Day", "date"), ("j", "j", "jsonb")];
        let mut wanted = new("csv", "t", &columns);
        let file = "n,d,j\n1,2024-01-02,{}\nx,2024-01-02 03:04,{}\n007,,{\n";

        // Somebody creates the same table meanwhile, and nobody waits.
        let other = db.client().await;
        other.batch_execute("begin; create table t(a int)").await.unwrap();
        let answer = ask(&wanted, file).await;
        other.batch_execute("rollback").await.unwrap();
        assert_eq!(answer["reason"], Value::Null);
        let warnings = answer["warnings"].as_array().unwrap();
        assert!(warnings.iter().all(|warning| warning["kind"] == "invalid"));
        let found: Vec<(u64, &str, &str)> = warnings
            .iter()
            .map(|w| {
                let text = |name: &str| w[name].as_str().unwrap();
                (w["row"].as_u64().unwrap(), text("column"), text("message"))
            })
            .collect();
        let expected = [(2, "n", BIGINT), (2, "d", HAS_TIME), (3, "n", BIGINT)];
        assert_eq!(found, expected);
        // The import says the same.
        let problems = invalid(import(&db, wanted.clone(), file).await);
        let listed: Vec<_> = listed(&problems).into_iter().map(|p| (p.0, p.2, p.3)).collect();
        assert_eq!(listed, expected);
        assert_eq!(names(&client).await, ["taken"]);

        // The values are checked while the name is still wrong.
        for (table, reason) in [
            ("taken", "The schema public has a view with the name taken already."),
            ("", "The new table needs a name."),
        ] {
            wanted["table"] = json!(table);
            let answer = ask(&wanted, file).await;
            assert_eq!(answer["reason"], reason);
            assert_eq!(answer["warnings"], json!(warnings));
        }
        // A type is needed for that.
        wanted["columns"][0]["kind"] = Value::Null;
        let answer = ask(&wanted, file).await;
        assert_eq!(answer["reason"], "The new column n needs a type.");
        assert_eq!(answer["warnings"], json!([]));
        assert_eq!(names(&client).await, ["taken"]);
        until(&client, NO_CONNECTION).await;
    })
    .await;
}

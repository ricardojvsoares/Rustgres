mod common;

use common::{
    TestDb,
    app::{running, until},
    both,
};
use rustgres::pg::{
    event::{FailKind, PgFail},
    import::{Import, ImportFail, Outcome, Problem, Problems, Progress, Request, Unexpected},
    imports::{Entry, Imports},
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tokio_postgres::Client;

/// A request for a table in `public`. Each pair names a column of the file and one of the table.
fn request(format: &str, table: &str, columns: &[(&str, &str)]) -> Value {
    let mapped = columns.iter().map(|(from, to)| json!({ "from": from, "to": to }));
    json!({
        "schema": "public",
        "table": table,
        "format": { "type": format },
        "columns": mapped.collect::<Vec<_>>(),
        "seen": columns.iter().map(|(from, _)| from).collect::<Vec<_>>(),
    })
}

/// A request that leaves every name as it is.
fn same(format: &str, table: &str, columns: &[&str]) -> Value {
    request(format, table, &columns.iter().map(|name| (*name, *name)).collect::<Vec<_>>())
}

async fn begin(db: &TestDb, request: Value) -> Result<Import, ImportFail> {
    Import::begin(&db.config, serde_json::from_value::<Request>(request).unwrap()).await
}

/// Imports a file that arrives in one part.
async fn import(db: &TestDb, request: Value, file: &str) -> Result<Outcome, ImportFail> {
    let import = begin(db, request).await?;
    import.part(0, file.as_bytes()).await?;
    import.finish(1).await
}

/// Why something was refused.
#[track_caller]
fn refused<T>(result: Result<T, ImportFail>) -> String {
    match result {
        Err(ImportFail::Refused(message)) => message,
        Err(other) => panic!("another failure: {other:?}"),
        Ok(_) => panic!("it was not refused"),
    }
}

/// A condition: Rustgres has no connection to this database.
const NO_CONNECTION: &str = "NOT EXISTS (SELECT FROM pg_stat_activity
    WHERE datname = current_database() AND application_name = 'Rustgres')";

/// Everything that a query returns, as Postgres writes it.
async fn texts(client: &Client, sql: &str) -> Vec<String> {
    let sql = format!("SELECT coalesce(q::text, 'NULL') FROM ({sql}) q");
    client.query(&sql, &[]).await.unwrap().iter().map(|row| row.get(0)).collect()
}

fn outcome(read: u64) -> Outcome {
    Outcome { read, inserted: read, unexpected: Vec::new() }
}

#[tokio::test]
async fn a_csv_file_is_appended() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute("create table t(id int, name text); insert into t values (1, 'old')")
            .await
            .unwrap();
        let import = begin(&db, same("csv", "t", &["id", "name"])).await.unwrap();
        let parts = ["id,name\n2,on", "e\n3,\"t", "wo\"\n4,three"];
        let read = [0, 1, 2];
        for (number, (part, rows)) in (0..).zip(parts.into_iter().zip(read)) {
            let progress = import.part(number, part.as_bytes()).await.unwrap();
            assert_eq!(progress, Progress { rows });
        }
        assert_eq!(texts(&client, "select * from t").await, ["(1,old)"]);
        assert_eq!(import.finish(3).await.unwrap(), outcome(3));
        let rows = texts(&client, "select * from t order by id").await;
        assert_eq!(rows, ["(1,old)", "(2,one)", "(3,two)", "(4,three)"]);
        // Asking again tells the same, and adds nothing.
        assert_eq!(import.finish(3).await.unwrap(), outcome(3));
        assert!(matches!(import.part(3, b"5,x\n").await, Err(ImportFail::Ended)));
        assert_eq!(texts(&client, "select count(*) from t").await, ["(4)"]);
    })
    .await;
}

#[tokio::test]
async fn texts_arrive_unchanged() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(n serial, v text)").await.unwrap();
        let values = [
            Some("a\tb"),
            Some("a\nb"),
            Some("a\r\nb\rc"),
            Some("\\"),
            Some("\\N"),
            Some("\\."),
            Some("x\n\\.\ny"),
            Some("\\t\\n\\x41\\101"),
            Some("say \"hi\", 'you'"),
            Some("🦀 é \u{feff}"),
            Some(" spaces "),
            Some("NULL"),
            Some(""),
            None,
        ];
        let csv = values.map(|value| match value {
            Some(text) => format!("\"{}\"\n", text.replace('"', "\"\"")),
            None => "\n".to_owned(),
        });
        let json = values.map(|value| json!({ "v": value }));
        let files = [
            ("csv", format!("v\n{}", csv.concat())),
            ("json", json!(json).to_string()),
            ("jsonl", json.map(|row| format!("{row}\n")).concat()),
        ];
        for (format, file) in files {
            import(&db, same(format, "t", &["v"]), &file).await.unwrap();
            let rows = client.query("select v from t order by n", &[]).await.unwrap();
            let found: Vec<Option<&str>> = rows.iter().map(|row| row.get(0)).collect();
            assert_eq!(found, values, "{format}");
            client.batch_execute("truncate t").await.unwrap();
        }
    })
    .await;
}

/// Texts of more than 1,024 bytes are escaped only while they are sent, in pieces of 65,536 bytes.
#[tokio::test]
async fn long_texts_and_control_characters_arrive_unchanged() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(n int, v text)").await.unwrap();
        let control: String = ('\u{1}'..='\u{1f}').collect();
        let mut values: Vec<String> = ('\u{1}'..='\u{1f}').map(String::from).collect();
        values.push(control.clone() + "\u{7f}\"\\");
        for limit in [1024, 65_536, 131_072] {
            values.push(control.repeat(limit / control.len() + 1));
            for size in limit - 1..=limit + 1 {
                values.push("\\".repeat(size));
                // Each of the four bytes of a character comes last before the limit once.
                for before in 0..4 {
                    let mut text = "x".repeat(before) + &"🦀".repeat((size - before) / 4);
                    text += &"y".repeat(size - text.len());
                    values.push(text);
                }
            }
        }
        let quoted = |text: &String| format!("\"{}\"", text.replace('"', "\"\""));
        let csv = (0..).zip(&values).map(|(n, value): (i32, _)| format!("{n},{}\n", quoted(value)));
        let rows: Vec<Value> =
            (0..).zip(&values).map(|(n, value): (i32, _)| json!({ "n": n, "v": value })).collect();
        let files = [
            ("csv", format!("n,v\n{}", csv.collect::<String>())),
            ("json", json!(rows).to_string()),
            ("jsonl", rows.iter().map(|row| format!("{row}\n")).collect()),
        ];
        for (format, file) in files {
            import(&db, same(format, "t", &["n", "v"]), &file).await.unwrap();
            let rows = client.query("select v from t order by n", &[]).await.unwrap();
            assert_eq!(rows.len(), values.len(), "{format}");
            for (row, value) in rows.iter().zip(&values) {
                let start: String = value.chars().take(5).collect();
                assert!(row.get::<_, &str>(0) == value, "{format}: {start:?}, {}", value.len());
            }
            client.batch_execute("truncate t").await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn every_kind_of_type() {
    both(|db| async move {
        let client = db.client().await;
        let columns = [
            ("ints", "int4[]", r#"{1,NULL,3}"#),
            ("grid", "text[][]", r#"{{"a b","c,d"},{"e\"f\\",NULL}}"#),
            ("doc", "jsonb", r#"{"a": [1, "x"]}"#),
            ("raw", "json", r#"{"b" :  1, "b": 2}"#),
            ("mood", "mood", "very happy"),
            ("small", "small", "5"),
            ("bytes", "bytea", r"\xdeadbeef"),
            ("span", "int4range", "[1,5)"),
            ("price", "numeric(20,5)", "123456789012345.12345"),
            ("at", "timestamptz(3)", "2026-01-02 03:04:05.678+00"),
            ("id", "uuid", "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"),
            ("ip", "inet", "10.0.0.1/8"),
            ("bits", "bit(3)", "101"),
            ("pause", "interval", "1 day 02:03:04"),
            ("spot", "spot", r#"(1,"a b")"#),
            ("spots", "spot[]", r#"{"(1,\"a b\")",NULL}"#),
            ("shade", "other.\"Shade\"", "dark, blue"),
            ("letters", "varchar(3)[]", "{abc,NULL}"),
            ("code", "char(3)", "ab"),
            ("initial", "\"char\"", "x"),
            ("label", "name", "a label"),
            ("boxes", "box[]", "{(1,1),(0,0);(3,3),(2,2)}"),
        ];
        let definitions = columns.map(|(name, kind, _)| format!("\"{name}\" {kind}")).join(", ");
        let literals = columns.map(|(.., v)| format!("'{}'", v.replace('\'', "''"))).join(", ");
        client
            .batch_execute(&format!(
                "create type mood as enum ('sad', 'very happy');
                 create domain small as int check (value < 10);
                 create type spot as (x int, label text);
                 create schema other; create type other.\"Shade\" as enum ('dark, blue');
                 create table t({definitions}); create table expected({definitions});
                 set standard_conforming_strings = on;
                 insert into expected values ({literals}), ({})",
                columns.map(|_| "NULL").join(", ")
            ))
            .await
            .unwrap();
        let names = columns.map(|(name, ..)| name);
        let quoted = |value: &str| format!("\"{}\"", value.replace('"', "\"\""));
        let csv = format!(
            "{}\n{}\n{}\n",
            names.join(","),
            columns.map(|(.., value)| quoted(value)).join(","),
            ",".repeat(columns.len() - 1)
        );
        // Objects are written as such, and everything else as a text.
        let members = columns.map(|(name, kind, value)| match kind {
            "json" | "jsonb" => format!("\"{name}\": {value}"),
            _ => format!("\"{name}\": {}", json!(value)),
        });
        let jsonl = format!("{{{}}}\n{{}}\n", members.join(", "));
        let expected = texts(&client, "select * from expected").await;
        for (format, file) in [("csv", csv), ("jsonl", jsonl)] {
            let result = import(&db, same(format, "t", &names), &file).await.unwrap();
            assert_eq!(result, outcome(2), "{format}");
            assert_eq!(texts(&client, "select * from t").await, expected, "{format}");
            client.batch_execute("truncate t").await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn lists_become_arrays() {
    both(|db| async move {
        let client = db.client().await;
        let columns = [
            ("ints", "int[]", "[1,null]", "{1,NULL}"),
            (
                "words",
                "text[]",
                r#"["a\"b","c\\d","NULL",""," e,}"]"#,
                r#"{"a\"b","c\\d","NULL",""," e,}"}"#,
            ),
            ("grid", "int[]", "[[1,2],[3,4]]", "{{1,2},{3,4}}"),
            (
                "docs",
                "jsonb[]",
                r#"[{"a":1},[2],"3",4,null]"#,
                r#"{"{\"a\":1}","[2]","\"3\"","4",NULL}"#,
            ),
            ("raws", "json[]", r#"[[1, 2]]"#, r#"{"[1, 2]"}"#),
            ("flags", "bool[]", "[true,false]", "{t,f}"),
            ("none", "text[]", "[]", "{}"),
            ("mixed", "text[]", r#"[1,true,{"a":1}]"#, r#"{1,true,"{\"a\":1}"}"#),
            ("listed", "listed", "[1,2]", "{1,2}"),
            ("boxes", "box[]", r#"["(1,1),(0,0)","(3,3),(2,2)"]"#, "{(1,1),(0,0);(3,3),(2,2)}"),
            // Elsewhere a list keeps its text.
            ("doc", "jsonb", "[1,[2]]", "[1,[2]]"),
            ("plain", "text", "[1, 2]", "[1, 2]"),
        ];
        let definitions = columns.map(|(name, kind, ..)| format!("{name} {kind}")).join(", ");
        let literals = columns.map(|(.., value)| format!("'{value}'")).join(", ");
        client
            .batch_execute(&format!(
                "create domain listed as int[];
                 create table t({definitions}); create table expected({definitions});
                 insert into expected values ({literals})"
            ))
            .await
            .unwrap();
        let members = columns.map(|(name, _, list, _)| format!("\"{name}\": {list}")).join(", ");
        let names = columns.map(|(name, ..)| name);
        import(&db, same("json", "t", &names), &format!("[{{{members}}}]")).await.unwrap();
        let expected = texts(&client, "select * from expected").await;
        assert_eq!(texts(&client, "select * from t").await, expected);
    })
    .await;
}

/// `"1"` in a JSON file is a text, also for a column that could hold the number.
#[tokio::test]
async fn a_json_text_stays_a_text_in_a_json_column() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create domain document as jsonb; create table t(a jsonb, b json, c document)",
            )
            .await
            .unwrap();
        let file = r#"{"a": "1", "b": "say \"hi\"", "c": "x"}"#;
        import(&db, same("jsonl", "t", &["a", "b", "c"]), file).await.unwrap();
        let kinds =
            "select jsonb_typeof(a), a #>> '{}', json_typeof(b), b #>> '{}', c #>> '{}' from t";
        let expected = [r#"(string,1,string,"say ""hi""",x)"#];
        assert_eq!(texts(&client, kinds).await, expected);
        // In a CSV file the same text is the JSON itself.
        import(&db, same("csv", "t", &["a"]), "a\n1\n").await.unwrap();
        let kinds = "select jsonb_typeof(a) from t where b is null";
        assert_eq!(texts(&client, kinds).await, ["(number)"]);
    })
    .await;
}

#[tokio::test]
async fn columns_that_are_left_out_get_their_default() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table t(id serial primary key, n int, pad text, made date default '2026-01-01')",
            )
            .await
            .unwrap();
        // Rows of very different sizes, so that some leave gaps in the pages of a table.
        let line = |n: usize| format!("{n},{}\n", "x".repeat(n * 7919 % 3000));
        let lines: Vec<String> = (1..=2000).map(line).collect();
        let import = begin(&db, same("csv", "t", &["n", "pad"])).await.unwrap();
        import.part(0, b"n,pad\n").await.unwrap();
        for (number, part) in (1..).zip(lines.chunks(100)) {
            import.part(number, part.concat().as_bytes()).await.unwrap();
        }
        assert_eq!(import.finish(21).await.unwrap(), outcome(2000));
        let sql = "select count(*) from t where id = n and made = '2026-01-01' and length(pad) = n * 7919 % 3000";
        assert_eq!(texts(&client, sql).await, ["(2000)"]);
    })
    .await;
}

#[tokio::test]
async fn unexpected_names_are_reported() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int)").await.unwrap();
        let mut wanted = same("jsonl", "t", &["a"]);
        wanted["seen"] = json!(["a", "left out"]);
        let import = begin(&db, wanted).await.unwrap();
        import.part(0, b"{\"a\":1,\"left out\":1}\n{\"a\":2,\"new\":1}\n").await.unwrap();
        import.part(1, b"{\"new\":null,\"a\":3}\n{\"late\":[],\"new\":\"\"}\n").await.unwrap();
        let unexpected = |name: &str, rows| Unexpected { name: name.into(), rows };
        let outcome = import.finish(2).await.unwrap();
        assert_eq!(outcome.unexpected, [unexpected("new", 2), unexpected("late", 1)]);
        assert_eq!((outcome.read, outcome.inserted), (4, 4));
        assert_eq!(texts(&client, "select * from t").await, ["(1)", "(2)", "(3)", "()"]);
    })
    .await;
}

#[tokio::test]
async fn the_shown_sql_is_exact() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create schema \"My \"\"S\"; create type \"My \"\"S\".\"Kind\" as enum ('a');
                 create table \"My \"\"S\".\"Order's\"(\"select\" \"My \"\"S\".\"Kind\", \"A\"\"b\" varchar(9),
                                                        doc jsonb, day date)",
            )
            .await
            .unwrap();
        let mut wanted = request("csv", "Order's", &[("x", "A\"b"), ("y", "select"), ("z", "doc"), ("d", "day")]);
        wanted["schema"] = json!("My \"S");
        let import = begin(&db, wanted).await.unwrap();
        assert_eq!(
            import.sql(),
            "INSERT INTO \"My \"\"S\".\"Order's\" (\"A\"\"b\", \"select\", \"doc\", \"day\")\n\
             SELECT r.c1, r.c2, pg_catalog.jsonb_in(pg_catalog.textout(r.c3)), r.c4\n\
             FROM pg_temp.rustgres_import AS i\n\
             CROSS JOIN LATERAL pg_catalog.json_to_record(i.data) AS r(c1 character varying(9), \
             c2 \"My \"\"S\".\"Kind\", c3 pg_catalog.text, c4 pg_catalog.date)"
        );
        import.part(0, b"y,x,z,d\na,b,{},2026-01-02\n").await.unwrap();
        import.finish(1).await.unwrap();
        let rows = texts(&client, "select * from \"My \"\"S\".\"Order's\"").await;
        assert_eq!(rows, ["(a,b,{},2026-01-02)"]);
    })
    .await;
}

#[tokio::test]
async fn what_cannot_be_a_target_is_refused() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table t(a int, g int generated always as (a) stored,
                                i int generated always as identity);
                 create view v as select a from t;
                 create materialized view m as select a from t;
                 create foreign data wrapper w; create server s foreign data wrapper w;
                 create foreign table f(a int) server s",
            )
            .await
            .unwrap();
        let why = async |request: Value| refused(begin(&db, request).await);
        assert_eq!(why(same("csv", "v", &["a"])).await, "Rows cannot be imported into a view.");
        let message = "Rows cannot be imported into a materialized view.";
        assert_eq!(why(same("csv", "m", &["a"])).await, message);
        let message = "Rows cannot be imported into a foreign table.";
        assert_eq!(why(same("csv", "f", &["a"])).await, message);
        assert_eq!(why(same("csv", "t", &["g"])).await, "Postgres sets the column g itself.");
        assert_eq!(why(same("csv", "t", &["i"])).await, "Postgres sets the column i itself.");
        assert_eq!(why(same("csv", "t", &["x"])).await, "The table has no column x.");
        let twice = request("csv", "t", &[("a", "a"), ("b", "a")]);
        assert_eq!(why(twice).await, "The column a of the table was chosen twice.");
        let twice = request("csv", "t", &[("a", "a"), ("a", "g")]);
        assert_eq!(why(twice).await, "The column a of the file was chosen twice.");
        assert_eq!(why(same("csv", "t", &[])).await, "Choose at least one column.");
        let mut quotes = same("csv", "t", &["a"]);
        quotes["format"]["delimiter"] = json!("\"");
        assert_eq!(why(quotes).await, "The delimiter and the quote must differ.");
        assert_eq!(why(same("csv", "none", &["a"])).await, "The table public.none was not found.");

        let mut read_only = db.clone();
        read_only.config.read_only = true;
        let message = refused(begin(&read_only, same("csv", "t", &["a"])).await);
        assert_eq!(message, "This connection is read-only.");
        until(&client, NO_CONNECTION).await;
    })
    .await;
}

#[tokio::test]
async fn a_role_that_may_not_insert_is_told_at_once() {
    both(|db| async move {
        let client = db.client().await;
        let role = format!("r_{}", db.config.database);
        let setup = format!(
            "create table t(a int, b int); create role {role} login password 'test';
             grant select, insert (a) on t to {role}"
        );
        client.batch_execute(&setup).await.unwrap();
        let mut limited = db.clone();
        limited.config.user = role.clone();
        let message = refused(begin(&limited, same("csv", "t", &["a", "b"])).await);
        assert_eq!(message, "This role may not insert into the column b.");
        assert_eq!(import(&limited, same("csv", "t", &["a"]), "a\n1\n").await.unwrap(), outcome(1));
        client.batch_execute(&format!("drop owned by {role}; drop role {role}")).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn time_limits_of_the_server_do_not_end_an_import() {
    both(|db| async move {
        let client = db.client().await;
        let set =
            |name: &str| format!("alter database {} set {name} = '300ms';", db.config.database);
        let mut setup = "create table t(a int);
             create function slow() returns trigger language plpgsql
                 as $$ begin perform pg_sleep(0.5); return new; end $$;
             create trigger slow before insert on t for each row execute function slow();"
            .to_owned();
        setup += &set("statement_timeout");
        setup += &set("idle_in_transaction_session_timeout");
        if db.version > 16 {
            setup += &set("transaction_timeout");
        }
        client.batch_execute(&setup).await.unwrap();
        let import = begin(&db, same("csv", "t", &["a"])).await.unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        import.part(0, b"a\n1\n").await.unwrap();
        assert_eq!(import.finish(1).await.unwrap(), outcome(1));
    })
    .await;
}

#[tokio::test]
async fn a_file_with_nothing_but_names_adds_nothing() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int, b int)").await.unwrap();
        for file in ["a,b\n", "a,b"] {
            let result = import(&db, same("csv", "t", &["a", "b"]), file).await;
            assert_eq!(result.unwrap(), outcome(0));
        }
    })
    .await;
}

#[tokio::test]
async fn a_missing_file_column_is_an_error() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int, b int)").await.unwrap();
        let message = "The file has no column \"b\".";
        // The first line of a CSV file already tells.
        let csv = begin(&db, same("csv", "t", &["a", "b"])).await.unwrap();
        assert_eq!(refused(csv.part(0, b"a,c\n1,2\n").await), message);
        assert!(matches!(csv.finish(1).await, Err(ImportFail::Ended)));
        let json = begin(&db, same("json", "t", &["a", "b"])).await.unwrap();
        json.part(0, b"[{\"a\":1}]").await.unwrap();
        assert_eq!(refused(json.finish(1).await), message);
        assert_eq!(texts(&client, "select * from t").await, Vec::<String>::new());
    })
    .await;
}

/// What was wrong with the values of a file.
#[track_caller]
fn invalid(result: Result<Outcome, ImportFail>) -> Problems {
    match result {
        Err(ImportFail::Invalid(problems)) => problems,
        other => panic!("not a list of problems: {other:?}"),
    }
}

/// Each problem as row, line, column and message.
fn listed(problems: &Problems) -> Vec<(u64, u64, &str, &str)> {
    fn list(p: &Problem) -> (u64, u64, &str, &str) {
        (p.row, p.line, p.column.as_deref().unwrap_or("-"), p.message.as_str())
    }
    problems.first.iter().map(list).collect()
}

/// A domain that raises an error for the value 13, instead of only refusing it.
const RAISING: &str = "
    create function not_13(n int) returns bool language plpgsql
        as $$ begin if n = 13 then raise 'unlucky'; end if; return true; end $$;
    create domain lucky as int check (not_13(value));";

/// The type of a column `n`, and a last line that makes Postgres 19 give up the quick way.
const SLOW_WAY: [(&str, &str); 2] = [("int", ""), ("lucky", ",13\n")];

#[tokio::test]
async fn invalid_values_are_listed_and_nothing_is_written() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table t(\"N\" int, day date, grid int[], doc jsonb, note text);
                 insert into t values (1)",
            )
            .await
            .unwrap();
        let wanted = request(
            "csv",
            "t",
            &[("day", "day"), ("n", "N"), ("grid", "grid"), ("doc", "doc"), ("note", "note")],
        );
        let file = "n,day,grid,doc,note\n\
                    1,2026-01-01,{1},{},\"two\nlines\"\n\
                    x,2026-02-30,{1},{},\n\
                    ,,,,\n\
                    2,2026-01-01,{y},{a},\n\
                    99999999999,2026-01-01,,,z\n";
        let import = begin(&db, wanted).await.unwrap();
        let (start, end) = file.split_at(60);
        import.part(0, start.as_bytes()).await.unwrap();
        assert_eq!(import.part(1, end.as_bytes()).await.unwrap().rows, 5);
        let problems = invalid(import.finish(2).await);
        assert_eq!(problems.rows, 3);
        let expected = [
            (2, 4, "n", "invalid input syntax for type integer: \"x\""),
            (2, 4, "day", "date/time field value out of range: \"2026-02-30\""),
            (4, 6, "grid", "invalid input syntax for type integer: \"y\""),
            (4, 6, "doc", "invalid input syntax for type json"),
            (5, 7, "n", "value \"99999999999\" is out of range for type integer"),
        ];
        assert_eq!(listed(&problems), expected);
        assert!(matches!(import.finish(2).await, Err(ImportFail::Ended)));
        assert!(matches!(import.part(2, b"").await, Err(ImportFail::Ended)));
        assert_eq!(texts(&client, "select \"N\" from t").await, ["(1)"]);
    })
    .await;
}

#[tokio::test]
async fn long_texts_are_not_cut() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(RAISING).await.unwrap();
        let too_long = "value too long for type character varying(3)";
        let long_name = "n".repeat(64);
        let long_names = format!("{{a,{long_name}}}");
        let cases = [
            ("varchar(3)", "abc", "abcd", too_long),
            ("char(3)", "abc", "abcd", "value too long for type character(3)"),
            ("short", "abc", "abcd", too_long),
            ("bit(3)", "101", "1011", "bit string length 4 does not match type bit(3)"),
            ("varbit(3)", "101", "1011", "bit string too long for type bit varying(3)"),
            ("varchar(3)[]", "{abc}", "{abc,abcd}", too_long),
            // Postgres itself would shorten these without an error.
            ("varchar(3)", "ab ", "abc ", too_long),
            ("short", "ab ", "abc ", "value too long for type public.short"),
            ("name", &long_name[1..], &long_name, "value too long for type name"),
            ("\"char\"", "a", "ab", "value too long for type \"char\""),
            // Also inside arrays.
            (
                "varchar(3)[]",
                "{\"ab \",NULL}",
                "{abc,\"abc \"}",
                "value too long for type character varying(3)[]",
            ),
            ("short[]", "{\"ab \"}", "{\"abc \"}", "value too long for type public.short[]"),
            ("shorts", "{\"ab \"}", "{\"abc \"}", "value too long for type public.shorts"),
            ("name[]", "[0:0]={a}", &long_names, "value too long for type name[]"),
            ("\"char\"[]", "{a,\" \"}", "{a,ab}", "value too long for type \"char\"[]"),
        ];
        let domains = "create domain short as varchar(3); create domain shorts as varchar(3)[]";
        client.batch_execute(domains).await.unwrap();
        let quoted = |value: &str| value.replace('"', "\"\"");
        for (kind, fits, long, message) in cases {
            // The value 13 makes Postgres 19 check the slow way too.
            for (extra, last) in SLOW_WAY {
                let create = format!("drop table if exists t; create table t(v {kind}, n {extra})");
                client.batch_execute(&create).await.unwrap();
                let columns = ["v", "n"];
                let file = format!(
                    "v,n\n\"{}\",1\n\"{}\",2\n,3\n\"{}\",\n{last}",
                    quoted(fits),
                    quoted(long),
                    quoted(fits)
                );
                let problems = invalid(import(&db, same("csv", "t", &columns), &file).await);
                let mut expected = vec![(2, 3, "v", message)];
                expected.extend((!last.is_empty()).then_some((5, 6, "n", "unlucky")));
                assert_eq!(listed(&problems), expected, "{kind} {long}");
                let file = format!("v,n\n\"{}\",1\n", quoted(fits));
                import(&db, same("csv", "t", &columns), &file).await.unwrap();
                let found = client.query("select v::text from t", &[]).await.unwrap();
                assert_eq!(found[0].get::<_, &str>(0), fits, "{kind}");
            }
        }
    })
    .await;
}

#[tokio::test]
async fn rows_of_the_wrong_length_are_listed_too() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int, b int[])").await.unwrap();
        let wanted = same("csv", "t", &["a", "b"]);
        let file = "a,b\n1\nx,\n1,{}\n1,{},3\n2,y\n";
        let problems = invalid(import(&db, wanted, file).await);
        assert_eq!(problems.rows, 4);
        let expected = [
            (1, 2, "-", "The row has 1 value instead of 2."),
            (2, 3, "a", "invalid input syntax for type integer: \"x\""),
            (4, 5, "-", "The row has 3 values instead of 2."),
            (5, 6, "b", "malformed array literal: \"y\""),
        ];
        assert_eq!(listed(&problems), expected);

        // A mistake that is found before Postgres sees the value names its column.
        let file = "{\"a\":\"x\"}\n{\"b\":[\"\\u0000\"]}\n[]\n{\"b\":[[1],[2,3]]}\n";
        let problems = invalid(import(&db, same("jsonl", "t", &["a", "b"]), file).await);
        let columns: Vec<_> = problems.first.iter().map(|p| (p.row, p.column.as_deref())).collect();
        assert_eq!(columns, [(1, Some("a")), (2, Some("b")), (3, None), (4, Some("b"))]);
        let message = "The value of \"b\" holds a zero character, which Postgres cannot store.";
        assert_eq!(problems.first[1].message, message);

        // Not one line of this file has names.
        let problems = invalid(import(&db, same("jsonl", "t", &["a"]), "1\n").await);
        assert_eq!(problems.rows, 1);
        assert_eq!(texts(&client, "select * from t").await, Vec::<String>::new());
    })
    .await;
}

#[tokio::test]
async fn a_long_list_ends_after_a_thousand() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(RAISING).await.unwrap();
        client.batch_execute("create table t(a int, b int, c lucky)").await.unwrap();
        // Of each three rows, the first is too short and the second has two mistakes.
        let line = |n: usize| ["1\n", "x,y,1\n", "1,1,1\n"][n % 3];
        // The last one makes Postgres 19 check the slow way when `c` is chosen.
        let file = format!("a,b,c\n{}1,1,13\n", (0..2250).map(line).collect::<String>());
        for c in [None, Some("c")] {
            let columns: Vec<&str> = ["a", "b"].into_iter().chain(c).collect();
            let problems = invalid(import(&db, same("csv", "t", &columns), &file).await);
            let rows = 1500 + u64::from(c.is_some());
            assert_eq!((problems.rows, problems.first.len()), (rows, 1000));
            let expected = (0..2250).flat_map(|n| {
                let columns: &[&str] = [&["-"][..], &["a", "b"], &[]][n as usize % 3];
                columns.iter().map(move |column| (n + 1, n + 2, *column))
            });
            let found =
                listed(&problems).into_iter().map(|(row, line, column, _)| (row, line, column));
            assert!(found.eq(expected.take(1000)));
        }

        // Postgres repeats the whole value in this message.
        let long = "é".repeat(100_000);
        let problems =
            invalid(import(&db, same("csv", "t", &["a"]), &format!("a\n{long}\n")).await);
        let message = &problems.first[0].message;
        assert!(message.starts_with("invalid input syntax for type integer: \"éé"), "{message}");
        assert!(message.ends_with("é…") && message.len() < 510, "{}", message.len());
    })
    .await;
}

#[tokio::test]
async fn types_that_raise_errors_are_checked_the_slow_way() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(RAISING).await.unwrap();
        client
            .batch_execute(
                "create domain wanted as text not null check (value <> '');
                 create table t(n lucky, w wanted, at timestamptz(0), \"it's \"\"x\"\"\" int4range)",
            )
            .await
            .unwrap();
        if db.version >= 16 {
            let sql = "select pg_input_is_valid('13', 'lucky')";
            assert!(client.query(sql, &[]).await.is_err(), "the quick way works");
        }
        let names = ["n", "w", "at", "it's \"x\""];
        let file = |rows: &str| format!("n,w,at,\"it's \"\"x\"\"\"\n{rows}");
        let rows = "1,a,2026-01-01 00:00:00+00,\"[1,2)\"\n\
                    13,b,,\"[2,1)\"\n\
                    x,\"\",,\n";
        let problems = invalid(import(&db, same("csv", "t", &names), &file(rows)).await);
        let expected = [
            (2, 3, "n", "unlucky"),
            (
                2,
                3,
                names[3],
                "range lower bound must be less than or equal to range upper bound",
            ),
            (3, 4, "n", "invalid input syntax for type integer: \"x\""),
            (3, 4, "w", "value for domain wanted violates check constraint \"wanted_check\""),
        ];
        assert_eq!(listed(&problems), expected);
        let good = file("1,a,2026-01-01 00:00:00+00,\"[1,2)\"\n");
        assert_eq!(import(&db, same("csv", "t", &names), &good).await.unwrap(), outcome(1));
        assert_eq!(texts(&client, "select n, w from t").await, ["(1,a)"]);
    })
    .await;
}

#[tokio::test]
async fn composites_are_checked() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(RAISING).await.unwrap();
        client
            .batch_execute(
                "create type spot as (x int, label varchar(3));
                 create domain near as spot check ((value).x < 10);
                 create domain nearer as near check ((value).x < 5)",
            )
            .await
            .unwrap();
        let wrong = |domain: &str, check: &str| {
            format!("value for domain {domain} violates check constraint \"{check}\"")
        };
        let too_long = "value too long for type character varying(3)".to_owned();
        let integer = "invalid input syntax for type integer: \"x\"".to_owned();
        let malformed = "malformed record literal: \"1\"".to_owned();
        let common = [("(1,abcd)", too_long), ("(x,abc)", integer), ("1", malformed)];
        let cases = [
            ("spot", vec![]),
            ("near", vec![("(10,abc)", wrong("near", "near_check"))]),
            (
                "nearer",
                vec![
                    ("(10,abc)", wrong("nearer", "near_check")),
                    ("(5,abc)", wrong("nearer", "nearer_check")),
                ],
            ),
        ];
        for (kind, more) in cases {
            // The value 13 makes Postgres 19 check the slow way too.
            for (extra, last) in SLOW_WAY {
                let create = format!("drop table if exists t; create table t(v {kind}, n {extra})");
                client.batch_execute(&create).await.unwrap();
                let bad: Vec<_> = common.iter().chain(&more).collect();
                let lines = bad.iter().map(|(value, _)| format!("\"{value}\",1\n"));
                // The first row is valid.
                let file = format!("v,n\n\"(,)\",1\n{}{last}", lines.collect::<String>());
                let problems = invalid(import(&db, same("csv", "t", &["v", "n"]), &file).await);
                let mut expected: Vec<_> = (2..)
                    .zip(&bad)
                    .map(|(row, (_, message))| (row, row + 1, "v", message.as_str()))
                    .collect();
                let row = bad.len() as u64 + 2;
                expected.extend((!last.is_empty()).then_some((row, row + 1, "n", "unlucky")));
                assert_eq!(listed(&problems), expected, "{kind} {extra}");
                assert_eq!(problems.rows, expected.len() as u64);

                let file = "v,n\n\"(,)\",1\n\"(1,)\",1\n\"(,abc)\",1\n,1\n";
                let done = import(&db, same("csv", "t", &["v", "n"]), file).await.unwrap();
                assert_eq!(done, outcome(4), "{kind} {extra}");
                let found = texts(&client, "select v::text from t").await;
                assert_eq!(found, ["(\"(,)\")", "(\"(1,)\")", "(\"(,abc)\")", "()"]);
            }
        }
    })
    .await;
}

#[tokio::test]
async fn a_constraint_undoes_everything() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table parent(id int primary key); insert into parent values (1);
                 create table u(id int unique); insert into u values (3);
                 create table f(id int references parent);
                 create table n(id int not null);
                 create table d(id int references parent deferrable initially deferred)",
            )
            .await
            .unwrap();
        let fail = async |table: &str| -> PgFail {
            let file = "id\n1\n2\n3\n\n";
            match import(&db, same("csv", table, &["id"]), file).await {
                Err(ImportFail::Pg(fail)) => fail,
                other => panic!("no error of Postgres: {other:?}"),
            }
        };
        let expected = [
            (
                "u",
                "duplicate key value violates unique constraint \"u_id_key\"",
                "Key (id)=(3) already exists.",
                "(3)",
            ),
            (
                "f",
                "insert or update on table \"f\" violates foreign key constraint \"f_id_fkey\"",
                "Key (id)=(2) is not present in table \"parent\".",
                "",
            ),
            (
                "n",
                "null value in column \"id\" of relation \"n\" violates not-null constraint",
                "Failing row contains (null).",
                "",
            ),
            (
                "d",
                "insert or update on table \"d\" violates foreign key constraint \"d_id_fkey\"",
                "Key (id)=(2) is not present in table \"parent\".",
                "",
            ),
        ];
        for (table, message, detail, rows) in expected {
            let fail = fail(table).await;
            assert_eq!((fail.message.as_str(), fail.detail.as_deref()), (message, Some(detail)));
            assert_eq!(texts(&client, &format!("select * from {table}")).await.concat(), rows);
        }
    })
    .await;
}

/// A request can be dropped at any moment. Then the reader and the temporary table may not agree
/// any more, so nothing of it may ever be saved.
#[tokio::test]
async fn work_that_is_dropped_halfway_ends_the_import() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table t(a text);
                 create function slow() returns trigger language plpgsql
                     as $$ begin perform pg_sleep(1); return new; end $$;
                 create trigger slow before insert on t for each row execute function slow()",
            )
            .await
            .unwrap();
        let file = format!("a\n{}", format!("{}\n", "x".repeat(99)).repeat(80_000));
        let part = begin(&db, same("csv", "t", &["a"])).await.unwrap();
        let soon = Duration::from_millis(1);
        let dropped = tokio::time::timeout(soon, part.part(0, file.as_bytes())).await;
        assert!(dropped.is_err(), "the part was too quick");
        assert!(matches!(part.part(0, b"a\n").await, Err(ImportFail::Ended)));

        let finish = begin(&db, same("csv", "t", &["a"])).await.unwrap();
        finish.part(0, b"a\n1\n2\n").await.unwrap();
        let writing = running("INSERT INTO");
        tokio::select! {
            _ = finish.finish(1) => panic!("it was too quick"),
            () = until(&client, &writing) => {}
        }
        assert!(matches!(finish.finish(1).await, Err(ImportFail::Ended)));
        assert!(part.cancel().await && finish.cancel().await);
        until(&client, NO_CONNECTION).await;
        assert_eq!(texts(&client, "select count(*) from t").await, ["(0)"]);
    })
    .await;
}

#[tokio::test]
async fn cancel_says_what_happened_at_any_moment() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table parent(id int primary key); insert into parent values (1);
                 create table t(a int references parent deferrable initially deferred)",
            )
            .await
            .unwrap();
        let file = format!("a\n{}", "1\n".repeat(2000));
        let (mut undone, mut saved) = (0, 0);
        // The delays reach from the start of an undisturbed import to well after its end.
        let mut usual = Duration::ZERO;
        for round in 0..=30 {
            let import = begin(&db, same("csv", "t", &["a"])).await.unwrap();
            import.part(0, file.as_bytes()).await.unwrap();
            if round == 0 {
                let started = Instant::now();
                import.finish(1).await.unwrap();
                usual = started.elapsed();
                client.batch_execute("truncate t").await.unwrap();
                continue;
            }
            let (finished, cancelled) = tokio::join!(import.finish(1), async {
                tokio::time::sleep(usual * 3 * (round - 1) / 30).await;
                import.cancel().await
            });
            assert_eq!(finished.is_err(), cancelled, "round {round}: {finished:?}");
            let rows = client.query_one("select count(*) from t", &[]).await.unwrap();
            assert_eq!(rows.get::<_, i64>(0), if cancelled { 0 } else { 2000 }, "round {round}");
            client.batch_execute("truncate t").await.unwrap();
            *if cancelled { &mut undone } else { &mut saved } += 1;
        }
        assert!(undone > 0 && saved > 0, "{undone} undone, {saved} saved");
    })
    .await;
}

/// The answer to `COMMIT` can get lost, and then nobody may claim to know how it ended.
#[tokio::test]
async fn a_connection_lost_while_saving_is_not_called_undone() {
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
        let import = begin(&db, same("csv", "t", &["a"])).await.unwrap();
        import.part(0, b"a\n1\n").await.unwrap();
        let (finished, ()) = tokio::join!(import.finish(1), async {
            until(&client, &running("COMMIT")).await;
            let end = "select pg_terminate_backend(pid) from pg_stat_activity
                       where datname = current_database() and application_name = 'Rustgres'";
            client.batch_execute(end).await.unwrap();
        });
        let Err(ImportFail::Pg(fail)) = finished else { panic!("{finished:?}") };
        let start = "The connection was lost while Postgres was saving the rows, so they may be \
                     in the table or not.";
        assert!(fail.message.starts_with(start), "{}", fail.message);
        assert!(!import.cancel().await);
        // Asking again must not sound more certain.
        let Err(ImportFail::Pg(again)) = import.finish(1).await else { panic!("no answer") };
        assert_eq!((again.kind, &again.message), (fail.kind, &fail.message));
        assert!(!import.cancel().await);

        // Before that moment it is certain that nothing was written.
        let import = begin(&db, same("csv", "t", &["a"])).await.unwrap();
        client
            .batch_execute(
                "select pg_terminate_backend(pid) from pg_stat_activity
                 where datname = current_database() and application_name = 'Rustgres'",
            )
            .await
            .unwrap();
        assert!(matches!(import.part(0, b"a\n1\n").await, Err(ImportFail::Pg(_))));
        assert!(import.cancel().await);
    })
    .await;
}

/// An explicit cast to such a type takes the wrong part of the text, or nothing.
#[tokio::test]
async fn intervals_with_fields_are_read_as_postgres_reads_them() {
    both(|db| async move {
        let client = db.client().await;
        let columns = [
            ("years", "interval year", "5"),
            ("months", "interval month", "7"),
            ("days", "interval day", "3"),
            ("hours", "interval hour", "8"),
            ("ages", "age", "9"),
            ("minutes", "interval minute to second", "\"1:30\""),
            ("mixed", "interval day to hour", "\"2 5\""),
            ("exact", "interval second(1)", "\"1.25\""),
            ("ranges", "interval year[]", "\"{5,6}\""),
        ];
        let definitions = columns.map(|(name, kind, _)| format!("{name} {kind}")).join(", ");
        let literals = columns.map(|(.., v)| format!("'{}'", v.replace('"', ""))).join(", ");
        // A literal does not give the fields to the elements, though `COPY` does.
        let literals = literals.replace("{5,6}", "{5 years,6 years}");
        client
            .batch_execute(&format!(
                "{RAISING}; create domain age as interval year;
                 create table t({definitions}, n lucky); create table expected({definitions});
                 insert into expected values ({literals})"
            ))
            .await
            .unwrap();
        let names = columns.map(|(name, ..)| name);
        let csv = format!("{}\n{}\n", names.join(","), columns.map(|(.., v)| v).join(","));
        // Those without quotes are numbers here.
        let members = columns.map(|(name, _, value)| format!("\"{name}\":{value}")).join(",");
        let expected = texts(&client, "select * from expected").await;
        assert!(expected[0].starts_with("(\"5 years\",\"7 mons\",\"3 days\",08:00:00,"));
        for (format, file) in [("csv", csv), ("jsonl", format!("{{{members}}}"))] {
            import(&db, same(format, "t", &names), &file).await.unwrap();
            let sql = format!("select {} from t", names.join(", "));
            assert_eq!(texts(&client, &sql).await, expected, "{format}");
            client.batch_execute("truncate t").await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn casts_of_a_user_are_not_used() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(RAISING).await.unwrap();
        client
            .batch_execute(
                "create type mood as enum ('sad', 'happy');
                 create function always_sad(text) returns mood language sql
                     as $$ select 'sad'::mood $$;
                 create cast (text as mood) with function always_sad(text);
                 create domain short as varchar(3);
                 create function always_same(text) returns short[] language sql
                     as $$ select '{same}'::text[]::short[] $$;
                 create cast (text as short[]) with function always_same(text)",
            )
            .await
            .unwrap();
        for (extra, last) in SLOW_WAY {
            let create = "drop table if exists t; create table t(a mood, b mood[], c short[], n";
            client.batch_execute(&format!("{create} {extra})")).await.unwrap();
            let wanted = same("csv", "t", &["a", "b", "c", "n"]);
            let good = "a,b,c,n\nhappy,{happy},{abc},1\n";
            let file = format!("{good}angry,,,1\n,\"{{sad,angry}}\",,1\n,,{last}");
            let file = file.trim_end_matches(",");
            let problems = invalid(import(&db, wanted.clone(), file).await);
            let message = "invalid input value for enum mood: \"angry\"";
            let expected = [(2, 3, "a", message), (3, 4, "b", message)];
            assert_eq!(listed(&problems)[..2], expected);
            import(&db, wanted, good).await.unwrap();
            assert_eq!(texts(&client, "select * from t").await, ["(happy,{happy},{abc},1)"]);
        }
    })
    .await;
}

#[tokio::test]
async fn a_character_that_the_database_cannot_store_is_named() {
    both(|db| async move {
        let client = db.client().await;
        let mut latin = db.clone();
        latin.config.database += "_latin";
        let name = latin.config.database.clone();
        let create = format!(
            "create database {name} encoding 'LATIN1' lc_collate 'C' lc_ctype 'C' template template0"
        );
        client.batch_execute(&create).await.unwrap();
        let inside = latin.client().await;
        inside.batch_execute("create table t(a text, d jsonb)").await.unwrap();
        for (format, file, character) in [
            ("csv", "a,d\né,\n🦀 €,\n", "\"🦀\" (U+1F980)"),
            ("jsonl", "{\"a\":\"é\",\"d\":null}\n{\"a\":\"\\u20ac\"}\n", "\"€\" (U+20AC)"),
            ("csv", "a,d\n\u{200b},\n", "\"\\u{200b}\" (U+200B)"),
        ] {
            let result = import(&latin, same(format, "t", &["a", "d"]), file).await;
            let Err(ImportFail::Pg(fail)) = result else { panic!("{result:?}") };
            let start = format!("This database cannot store the character {character}, so");
            assert!(fail.message.starts_with(&start), "{}", fail.message);
            assert!(fail.message.contains("\"LATIN1\""), "{}", fail.message);
        }
        let file = "a,d\né,\"{\"\"ü\"\": 1}\"\n";
        import(&latin, same("csv", "t", &["a", "d"]), file).await.unwrap();
        let rows = inside.query("select a, d::text from t", &[]).await.unwrap();
        let rows: Vec<(&str, &str)> = rows.iter().map(|row| (row.get(0), row.get(1))).collect();
        assert_eq!(rows, [("é", "{\"ü\": 1}")]);
        client.batch_execute(&format!("drop database {name} with (force)")).await.unwrap();
    })
    .await;
}

/// Only a superuser can replace these casts, because nobody else owns one of the types.
#[tokio::test]
async fn casts_to_json_are_not_used_either() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(RAISING).await.unwrap();
        client
            .batch_execute(
                "create domain document as jsonb;
                 create table expected(a json, b jsonb, c document, d jsonb[]);
                 insert into expected values ('{\"x\":  1}', '{\"x\": 2}', '[3]', '{4}');
                 create function other_json(text) returns json language sql
                     as $$ select json_build_object('changed', true) $$;
                 create function other_jsonb(text) returns jsonb language sql
                     as $$ select jsonb_build_object('changed', true) $$;
                 create cast (text as json) with function other_json(text);
                 create cast (text as jsonb) with function other_jsonb(text)",
            )
            .await
            .unwrap();
        let expected = texts(&client, "select * from expected").await;
        for (extra, last) in SLOW_WAY {
            let create = "drop table if exists t; create table t(a json, b jsonb, c document,";
            client.batch_execute(&format!("{create} d jsonb[], n {extra})")).await.unwrap();
            let wanted = same("csv", "t", &["a", "b", "c", "d", "n"]);
            let good = "a,b,c,d,n\n\"{\"\"x\"\":  1}\",\"{\"\"x\"\": 2}\",[3],{4},1\n";
            let file = format!("{good}{{,,,,1\n,{{,,,1\n,,{{,,1\n,,,{{x}},1\n,,,{last}");
            let problems = invalid(import(&db, wanted.clone(), file.trim_end_matches(',')).await);
            let found: Vec<_> =
                problems.first.iter().map(|p| (p.row, p.column.as_deref().unwrap())).collect();
            assert_eq!(found[..4], [(2, "a"), (3, "b"), (4, "c"), (5, "d")], "{problems:?}");
            import(&db, wanted, good).await.unwrap();
            assert_eq!(texts(&client, "select a, b, c, d from t").await, expected);
        }
    })
    .await;
}

/// The table can hold these rows, so the way there must not have a lower limit.
#[tokio::test]
async fn rows_can_be_as_wide_as_a_table() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(RAISING).await.unwrap();
        // The type of the last column makes Postgres 19 check the slow way when 13 is in it.
        for (count, value) in [(1600, "1234567890"), (800, "1234567890")] {
            let names: Vec<String> = (1..=count).map(|n| format!("x{n}")).collect();
            let definitions = names.join(" int, ");
            let create = format!("drop table if exists t; create table t({definitions} lucky)");
            client.batch_execute(&create).await.unwrap();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            let row = |last: &str| {
                let values = vec![value; count - 1].join(",");
                format!("{values},{last}\n")
            };
            let head = format!("{}\n", names.join(","));
            let wanted = same("csv", "t", &names);
            for (last, message) in
                [("x", "invalid input syntax for type integer: \"x\""), ("13", "unlucky")]
            {
                let file = format!("{head}{}{}", row("1"), row(last));
                let problems = invalid(import(&db, wanted.clone(), &file).await);
                assert_eq!(listed(&problems), [(2, 3, names[count - 1], message)], "{count}");
            }
            let file = format!("{head}{}", row("1"));
            assert_eq!(import(&db, wanted, &file).await.unwrap(), outcome(1));
            let sql = format!("select x1, x{}, x{count} from t", count - 1);
            assert_eq!(texts(&client, &sql).await, [format!("({value},{value},1)")]);
        }
    })
    .await;
}

/// A database can put a schema before `pg_catalog`, with other things under the same names.
#[tokio::test]
async fn a_search_path_does_not_change_the_meaning() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(RAISING).await.unwrap();
        let columns = [
            ("bool", "t"),
            ("bytea", r"\x00ff"),
            ("\"char\"", "x"),
            ("name", "a name"),
            ("int8", "8"),
            ("int2", "2"),
            ("int4", "4"),
            ("text", "a text"),
            ("oid", "5"),
            ("json", r#"{"a": 1}"#),
            ("jsonb", r#"{"a": 1}"#),
            ("jsonpath", "$.\"a\""),
            ("xml", "<a/>"),
            ("point", "(1,2)"),
            ("box", "(3,3),(1,1)"),
            ("float4", "1.5"),
            ("float8", "2.5"),
            ("money", "$1.00"),
            ("macaddr", "08:00:2b:01:02:03"),
            ("inet", "10.0.0.1"),
            ("cidr", "10.0.0.0/8"),
            ("bpchar", "ab"),
            ("bpchar(3)", "ab "),
            ("varchar", "abcd"),
            ("varchar(3)", "abc"),
            ("date", "2026-01-02"),
            ("time", "01:02:03"),
            ("timestamp", "2026-01-02 03:04:05"),
            ("timestamptz", "2026-01-02 03:04:05+00"),
            ("interval", "1 day"),
            ("timetz(0)", "01:02:03+00"),
            ("bit(3)", "101"),
            ("\"bit\"", "10"),
            ("varbit", "1011"),
            ("numeric", "1.5"),
            ("numeric(4,1)", "1.5"),
            ("uuid", "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"),
            ("tsvector", "'a' 'b'"),
            ("tsquery", "'a' & 'b'"),
            ("int4range", "[1,5)"),
            ("datemultirange", "{[2026-01-01,2026-01-02)}"),
            ("regclass", "pg_type"),
            ("pg_lsn", "0/1"),
            ("int2vector", "1 2"),
            ("date[]", "{2026-01-02}"),
            ("name[]", "{a}"),
            ("text[]", "{a}"),
            ("json[]", "{1}"),
            ("varchar(3)[]", "{abc}"),
        ];
        let names: Vec<String> = (0..columns.len()).map(|n| format!("x{n}")).collect();
        let define = |(name, (kind, _)): (&String, &(&str, &str))| format!("{name} {kind}");
        let definitions = names.iter().zip(&columns).map(define).collect::<Vec<_>>().join(", ");
        let literals = columns.map(|(_, v)| format!("'{}'", v.replace('\'', "''"))).join(", ");
        client
            .batch_execute(&format!(
                "create table t({definitions}, n lucky); create table expected({definitions});
                 insert into expected values ({literals});
                 create schema app;
                 do $$ declare name text; begin
                     for name in select typname from pg_type
                         where typnamespace = 'pg_catalog'::regnamespace and typname !~ '^_'
                     loop
                         execute format('create domain app.%I as text check (false)', name);
                     end loop;
                 end $$;
                 create function app.no(text, text) returns bool language sql immutable
                     as 'select false';
                 create operator app.<> (leftarg = text, rightarg = text, function = app.no);
                 create operator app.= (leftarg = text, rightarg = text, function = app.no);
                 create function app.left(text, int) returns text language sql as 'select null';
                 create function app.json_to_record(json) returns record language sql
                     as 'select 1';
                 create collation app.\"C\" (provider = icu, deterministic = false,
                     locale = 'und-u-ka-shifted-ks-level1');
                 alter database {} set search_path = app, public, pg_catalog",
                db.config.database
            ))
            .await
            .unwrap();
        let mut names: Vec<&str> = names.iter().map(String::as_str).collect();
        let quoted = |value: &str| format!("\"{}\"", value.replace('"', "\"\""));
        let good = columns.map(|(_, value)| quoted(value)).join(",");
        let chosen = names.join(", ");
        names.push("n");
        let head = names.join(",");
        // Each value is wrong for its column, or would be cut.
        let bad = |kind: &str| match kind {
            "bytea" => "\\x0",
            "json" | "jsonb" | "jsonpath" => "{",
            "json[]" => "{\"{\"}",
            "xml" => "<a>",
            "name[]" | "\"char\"" | "varchar(3)[]" | "varchar(3)" | "name" => "",
            "bpchar" | "varchar" | "text" => "",
            "bpchar(3)" => "abcd",
            "regclass" => "no_table",
            "tsvector" | "tsquery" => "'",
            _ => "?",
        };
        let bad: Vec<&str> = columns.iter().map(|(kind, _)| bad(kind)).collect();
        let cut = format!("abc{}", " ".repeat(70));
        for (last, extra) in [("1", 0), ("13", 1)] {
            let long = columns.map(|(kind, _)| match kind {
                "varchar(3)" | "\"char\"" | "name" => cut.clone(),
                "name[]" | "varchar(3)[]" => format!("{{\"{cut}\"}}"),
                _ => String::new(),
            });
            let optional = |v: &str| if v.is_empty() { String::new() } else { quoted(v) };
            let wrong = bad.iter().map(|v| optional(v)).collect::<Vec<_>>().join(",");
            let long = long.map(|v| optional(&v)).join(",");
            let file = format!("{head}\n{good},1\n{wrong},1\n{long},{last}\n");
            let problems = invalid(import(&db, same("csv", "t", &names), &file).await);
            let found = |row| problems.first.iter().filter(move |p| p.row == row).count();
            let expected = bad.iter().filter(|value| !value.is_empty()).count();
            assert_eq!((found(1), found(2), found(3)), (0, expected, 5 + extra), "{problems:?}");
        }
        let file = format!("{head}\n{good},1\n");
        import(&db, same("csv", "t", &names), &file).await.unwrap();
        let expected = texts(&client, "select * from expected").await;
        assert_eq!(texts(&client, &format!("select {chosen} from t")).await, expected);
    })
    .await;
}

#[tokio::test]
async fn a_list_must_have_the_shape_of_an_array() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int[], b jsonb[])").await.unwrap();
        let deep = |depth: usize| format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
        let object = "A JSON object cannot become an array.";
        let empty = "A list that holds an empty list cannot become an array.";
        let dimensions = "An array of Postgres has at most 6 dimensions.";
        let (seven, thousands) = (deep(7), deep(100_000));
        let cases = [
            ("a", "{}", object),
            ("a", "{\"b\":1}", object),
            ("b", "{}", object),
            ("a", "[[],[]]", empty),
            ("a", "[[]]", empty),
            ("a", "[[[]]]", empty),
            ("a", &seven, dimensions),
            ("a", &thousands, dimensions),
        ];
        let rows = cases.iter().map(|(column, value, _)| format!("{{\"{column}\":{value}}}\n"));
        let file = format!("{{\"a\":null,\"b\":null}}\n{}", rows.collect::<String>());
        let problems = invalid(import(&db, same("jsonl", "t", &["a", "b"]), &file).await);
        let expected = (2..).zip(&cases).map(|(row, (column, _, why))| (row, row, *column, *why));
        assert_eq!(listed(&problems), expected.collect::<Vec<_>>());

        let file = format!("{{\"a\":{},\"b\":[[],{{}}]}}\n{{\"a\":[]}}", deep(6));
        import(&db, same("jsonl", "t", &["a", "b"]), &file).await.unwrap();
        let expected = ["({{{{{{1}}}}}},\"{[],\"\"{}\"\"}\")", "({},)"];
        assert_eq!(texts(&client, "select * from t").await, expected);
    })
    .await;
}

#[tokio::test]
async fn a_json_file_without_rows_adds_nothing() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int)").await.unwrap();
        for (format, file) in [("json", "[]"), ("json", " [ ]\n"), ("jsonl", ""), ("jsonl", "\n")] {
            let result = import(&db, same(format, "t", &["a"]), file).await;
            assert_eq!(result.unwrap(), outcome(0), "{format} {file:?}");
        }
        for (format, file) in [("json", "[{}]"), ("jsonl", "{}"), ("csv", "")] {
            let result = import(&db, same(format, "t", &["a"]), file).await;
            assert_eq!(refused(result), "The file has no column \"a\".", "{format} {file:?}");
        }
    })
    .await;
}

/// A name is repeated for each problem, and can be as long as a row.
#[tokio::test]
async fn long_names_are_shortened_in_problems() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int, b int)").await.unwrap();
        let name = "é".repeat(100_000);
        let wanted = request("csv", "t", &[(&name, "a"), ("b", "b")]);
        let file = format!("{name},b\nx,1\n\0,2\n");
        let problems = invalid(import(&db, wanted, &file).await);
        assert_eq!(problems.first.len(), 2);
        for problem in &problems.first {
            assert!(problem.message.len() < 600, "{}", problem.message.len());
        }
        let column = problems.first[0].column.as_ref().unwrap();
        assert!(column.ends_with("é…") && column.len() < 510, "{}", column.len());
    })
    .await;
}

#[tokio::test]
async fn finish_must_know_every_part() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int)").await.unwrap();
        let import = begin(&db, same("csv", "t", &["a"])).await.unwrap();
        import.part(0, b"a\n1\n").await.unwrap();
        for wrong in [0, 2] {
            let result = import.finish(wrong).await;
            assert!(matches!(result, Err(ImportFail::OutOfOrder { expected: 1 })), "{result:?}");
        }
        assert_eq!(texts(&client, "select * from t").await, Vec::<String>::new());
        import.part(1, b"2\n").await.unwrap();
        assert_eq!(import.finish(2).await.unwrap(), outcome(2));
    })
    .await;
}

#[tokio::test]
async fn a_role_without_plpgsql_is_told() {
    both(|db| async move {
        let client = db.client().await;
        let role = format!("r_{}", db.config.database);
        let setup = format!(
            "{RAISING}; create table t(a lucky); create role {role} login password 'test';
             grant insert on t to {role}; revoke usage on language plpgsql from public"
        );
        client.batch_execute(&setup).await.unwrap();
        let mut limited = db.clone();
        limited.config.user = role.clone();
        let result = import(&limited, same("csv", "t", &["a"]), "a\n13\n").await;
        let Err(ImportFail::Pg(fail)) = result else { panic!("{result:?}") };
        let message = "This role may not use PL/pgSQL, which checking these values needs. Ask for \
                       the USAGE privilege on the language plpgsql.";
        assert_eq!(fail.message, message);
        client.batch_execute(&format!("drop owned by {role}; drop role {role}")).await.unwrap();
    })
    .await;
}

/// An INSERT needs no right to use a type, so an import must not need it either.
#[tokio::test]
async fn a_type_that_the_role_may_not_use_works() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(RAISING).await.unwrap();
        let role = format!("r_{}", db.config.database);
        let setup = format!(
            "create type mood as enum ('sad'); create table t(m mood, d jsonb, n lucky);
             revoke usage on type mood from public;
             create role {role} login password 'test'; grant insert on t to {role}"
        );
        client.batch_execute(&setup).await.unwrap();
        let mut limited = db.clone();
        limited.config.user = role.clone();
        let wanted = same("csv", "t", &["m", "d", "n"]);
        let file = "m,d,n\nsad,{},1\nhappy,{},1\nsad,{,1\nsad,{},13\n";
        let problems = invalid(import(&limited, wanted.clone(), file).await);
        let rows: Vec<_> = problems.first.iter().map(|p| (p.row, p.column.as_deref())).collect();
        assert_eq!(rows, [(2, Some("m")), (3, Some("d")), (4, Some("n"))]);
        assert_eq!(import(&limited, wanted, "m,d,n\nsad,{},1\n").await.unwrap(), outcome(1));
        client.batch_execute(&format!("drop owned by {role}; drop role {role}")).await.unwrap();
    })
    .await;
}

/// An INSERT of a literal needs no right to use the schema of a type, but the name of a type does.
#[tokio::test]
async fn a_role_without_the_schema_of_a_type_is_told_at_once() {
    both(|db| async move {
        let client = db.client().await;
        let role = format!("r_{}", db.config.database);
        let setup = format!(
            "create schema other; create type other.mood as enum ('sad');
             create domain other.document as jsonb;
             create table t(a int, m other.mood, l other.mood[], d other.document);
             create role {role} login password 'test'; grant insert on t to {role}"
        );
        client.batch_execute(&setup).await.unwrap();
        let mut limited = db.clone();
        limited.config.user = role.clone();
        let plain = "insert into t(m, l, d) values ('sad', '{sad}', '{}')";
        limited.client().await.batch_execute(plain).await.unwrap();
        for column in ["m", "l", "d"] {
            let message = refused(begin(&limited, same("csv", "t", &["a", column])).await);
            let expected = format!(
                "This role may not use the schema of the type of the column {column}, which an \
                 import needs. Ask for the USAGE privilege on the schema other."
            );
            assert_eq!(message, expected);
        }
        // The other columns need nothing.
        assert_eq!(import(&limited, same("csv", "t", &["a"]), "a\n1\n").await.unwrap(), outcome(1));
        let usage = format!("grant usage on schema other to {role}");
        client.batch_execute(&usage).await.unwrap();
        let wanted = same("csv", "t", &["a", "m", "l", "d"]);
        let file = "a,m,l,d\n1,sad,{sad},{}\n";
        assert_eq!(import(&limited, wanted, file).await.unwrap(), outcome(1));
        client.batch_execute(&format!("drop owned by {role}; drop role {role}")).await.unwrap();
    })
    .await;
}

/// A request to stop can arrive when nothing runs yet, or be caught. Then it needs another one.
#[tokio::test]
async fn cancel_asks_until_it_is_heard() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table t(a int);
                 create function deaf() returns trigger language plpgsql as $$ begin
                     begin perform pg_sleep(60); exception when query_canceled then end;
                     perform pg_sleep(60);
                     return new;
                 end $$;
                 create trigger deaf before insert on t for each row execute function deaf()",
            )
            .await
            .unwrap();
        let import = begin(&db, same("csv", "t", &["a"])).await.unwrap();
        import.part(0, b"a\n1\n").await.unwrap();
        let (finished, cancelled) = tokio::join!(import.finish(1), async {
            until(&client, &running("INSERT INTO")).await;
            tokio::time::timeout(Duration::from_secs(20), import.cancel()).await
        });
        assert_eq!(cancelled, Ok(true));
        assert!(finished.is_err());
    })
    .await;
}

/// `Imports` must know about work that took long, and about requests that only look.
#[tokio::test]
async fn each_use_starts_the_idle_time_again() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int)").await.unwrap();
        let imports = Imports::new(Duration::from_millis(1500));
        let begin = async || begin(&db, same("csv", "t", &["a"])).await.unwrap();
        let (parts, looks) = (begin().await, begin().await);
        let add = |import| {
            imports
                .add(Entry { connection: "c".into(), config: db.config.clone(), import })
                .unwrap()
        };
        let (parts, looks) = (add(parts), add(looks));
        let part = imports.get(&parts).unwrap();
        for number in 0..5 {
            tokio::time::sleep(Duration::from_millis(700)).await;
            part.import.part(number, b"a\n").await.unwrap();
            assert!(imports.get(&looks).is_some(), "{number}");
        }
        assert!(imports.get(&parts).is_some());
    })
    .await;
}

/// Makes new connections to this database keep the view of the data that they began with, or not.
async fn set_isolation(db: &TestDb, client: &Client, level: &str) {
    let name = &db.config.database;
    let sql = format!("alter database {name} set default_transaction_isolation = '{level}'");
    client.batch_execute(&sql).await.unwrap();
}

const CHANGED: &str = "The table was changed after this import began, so nothing was written.";

/// The values are judged by what the table was when the import began.
#[tokio::test]
async fn a_table_that_changed_meanwhile_gets_nothing() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table other(a text)").await.unwrap();
        let long = "x".repeat(70);
        let retype = |to: &str| format!("alter table t alter a type {to} using null");
        let reuse = |name: &str, kind: &str| {
            format!("alter domain {name} rename to former; create domain {name} as {kind}")
        };
        let mut cases = vec![
            // Postgres would cut these without a word.
            ("text", long.as_str(), retype("name")),
            ("varchar(20)", "hello", retype("\"char\"")),
            ("timestamp", "2026-01-02 03:04:05", retype("date")),
            ("varchar(20)", "a   ", retype("varchar(3)")),
            ("numeric(9,3)", "1.234", retype("numeric(9,1)")),
            ("text", long.as_str(), retype("label")),
            ("words", "{hello}", retype("\"char\"[]")),
            // An import that sees only what was there at its start cannot look this type up.
            ("words", "{hello}", format!("create domain new as name; {}", retype("new[]"))),
            // The column keeps its type, but the name of that type means another one.
            ("amount", "1.55", reuse("amount", "numeric(5,0)")),
            ("amount[]", "{1.55}", reuse("amount", "numeric(5,0)")),
            ("stamp", "2026-01-02 03:04:05", reuse("stamp", "date")),
            ("label", "007", reuse("label", "int")),
            ("text", "x", "alter table t rename to old; create view t as table old".into()),
            ("text", "x", "alter table t rename to old; create view t as table other".into()),
            (
                "text",
                "x",
                "alter table t rename to old; create view t as select a from other group by a"
                    .into(),
            ),
            ("text", "x", "alter table t rename to old; create table t(a text)".into()),
            ("text", "x", "alter table t rename to old".into()),
            ("text", "x", "drop table t; create table t(a text)".into()),
            ("text", "x", "alter table t drop a, add a text".into()),
            ("text", "x", "alter table t rename a to b; alter table t rename n to a".into()),
            ("text", "x", "alter table t rename a to b".into()),
            (
                "text",
                "x",
                "alter table t drop a, add a text generated always as ('g') stored".into(),
            ),
            (
                "int",
                "1",
                "alter table t alter a set not null, alter a add generated always as identity"
                    .into(),
            ),
        ];
        if db.version < 16 {
            // The view keeps the number of the table.
            let rule = "create rule \"_RETURN\" as on select to t do instead \
                        select a, null::text as n from other";
            cases.push(("text", "x", rule.into()));
        }
        for level in ["read committed", "repeatable read", "serializable"] {
            set_isolation(&db, &client, level).await;
            for (kind, value, change) in &cases {
                let setup = format!(
                    "drop schema public cascade; create schema public;
                     create domain label as name; create domain words as text[];
                     create domain amount as numeric(20,5); create domain stamp as timestamp;
                     create table other(a text); create table t(a {kind}, n text)"
                );
                client.batch_execute(&setup).await.unwrap();
                let import = begin(&db, same("csv", "t", &["a"])).await.unwrap();
                import.part(0, format!("a\n{value}\n").as_bytes()).await.unwrap();
                client.batch_execute(change).await.unwrap();
                let message = refused(import.finish(1).await);
                assert!(message.starts_with(CHANGED), "{level}, {change}: {message}");
                until(&client, NO_CONNECTION).await;
                for table in ["t", "old", "other"] {
                    let found = texts(&client, &format!("select to_regclass('{table}')")).await;
                    if found != ["()"] {
                        let rows = texts(&client, &format!("select * from {table}")).await;
                        assert_eq!(rows, Vec::<String>::new(), "{level}, {change}: {table}");
                    }
                }
            }
        }
    })
    .await;
}

#[tokio::test]
async fn a_change_that_does_not_matter_stops_nothing() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create type mood as enum ('sad')").await.unwrap();
        for level in ["read committed", "repeatable read", "serializable"] {
            set_isolation(&db, &client, level).await;
            for change in [
                "alter table t add extra text",
                "alter table t add extra text not null default 'x'",
                "alter table t drop b",
                "alter table t alter b type bigint, alter a set default 5",
                "create index on t(a); create trigger z before update on t for each row
                     execute function suppress_redundant_updates_trigger()",
                "create table part partition of t for values in (2); truncate t",
                "alter type mood add value if not exists 'happy'",
            ] {
                let setup = "drop table if exists t;
                             create table t(b int, a int, v varchar(9), m mood) partition by list (a);
                             create table rest partition of t default";
                client.batch_execute(setup).await.unwrap();
                let import = begin(&db, same("csv", "t", &["a", "v", "m"])).await.unwrap();
                import.part(0, b"a,v,m\n1,x,sad\n2,y,sad\n").await.unwrap();
                client.batch_execute(change).await.unwrap();
                assert_eq!(import.finish(1).await.unwrap(), outcome(2), "{level}: {change}");
                let rows = texts(&client, "select a, v, m from t order by a").await;
                assert_eq!(rows, ["(1,x,sad)", "(2,y,sad)"], "{level}: {change}");
            }
        }
    })
    .await;
}

/// The table can be in use by a change that has not ended.
#[tokio::test]
async fn an_import_waits_for_a_change_of_the_table() {
    both(|db| async move {
        let client = db.client().await;
        let waiting = "EXISTS (SELECT FROM pg_stat_activity WHERE datname = current_database()
                                AND wait_event_type = 'Lock')";
        client.batch_execute("create table t(a text)").await.unwrap();
        for level in ["read committed", "repeatable read"] {
            set_isolation(&db, &client, level).await;
            for end in ["commit", "rollback", "cancel"] {
                let import = begin(&db, same("csv", "t", &["a"])).await.unwrap();
                import.part(0, format!("a\n{}\n", "x".repeat(70)).as_bytes()).await.unwrap();
                let changing = db.client().await;
                let change = "begin; alter table t alter a type name";
                changing.batch_execute(change).await.unwrap();
                let (finished, cancelled) = tokio::join!(import.finish(1), async {
                    until(&client, waiting).await;
                    if end == "cancel" {
                        let limit = Duration::from_secs(5);
                        let cancelled = tokio::time::timeout(limit, import.cancel()).await;
                        changing.batch_execute("rollback").await.unwrap();
                        return cancelled.unwrap();
                    }
                    changing.batch_execute(end).await.unwrap();
                    false
                });
                match end {
                    "commit" => assert!(refused(finished).starts_with(CHANGED)),
                    "rollback" => assert_eq!(finished.unwrap(), outcome(1)),
                    _ => {
                        let Err(ImportFail::Pg(fail)) = finished else { panic!("{finished:?}") };
                        assert!(cancelled && fail.kind == FailKind::Cancelled, "{fail:?}");
                    }
                }
                let rows = texts(&client, "select length(a::text) from t").await;
                let expected: &[&str] = if end == "rollback" { &["(70)"] } else { &[] };
                assert_eq!(rows, expected, "{level}: {end}");
                let again = "drop table t; create table t(a text)";
                client.batch_execute(again).await.unwrap();
            }
        }
    })
    .await;
}

/// A table can be changed while an import that is about to begin waits for it.
#[tokio::test]
async fn an_import_begins_with_the_table_as_it_is() {
    both(|db| async move {
        let client = db.client().await;
        let waiting = "EXISTS (SELECT FROM pg_stat_activity WHERE datname = current_database()
                                AND wait_event_type = 'Lock')";
        for level in ["read committed", "repeatable read", "serializable"] {
            set_isolation(&db, &client, level).await;
            let table = "drop table if exists t; create table t(a text)";
            client.batch_execute(table).await.unwrap();
            let changing = db.client().await;
            changing.batch_execute("begin; alter table t alter a type name").await.unwrap();
            let (import, ()) = tokio::join!(begin(&db, same("csv", "t", &["a"])), async {
                until(&client, waiting).await;
                changing.batch_execute("commit").await.unwrap();
            });
            let import = import.unwrap();
            import.part(0, format!("a\nx\n{}\n", "x".repeat(70)).as_bytes()).await.unwrap();
            assert_eq!(listed(&invalid(import.finish(1).await))[0].0, 2, "{level}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_locked_table_is_named() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a text)").await.unwrap();
        client.batch_execute("begin; lock table t").await.unwrap();
        let result = begin(&db, same("csv", "t", &["a"])).await;
        let Err(ImportFail::Pg(fail)) = result else { panic!("not refused") };
        let start = "Another session keeps the table t locked, so the import did not begin.";
        assert!(fail.message.starts_with(start), "{}", fail.message);
        client.batch_execute("rollback").await.unwrap();
        assert_eq!(import(&db, same("csv", "t", &["a"]), "a\n1\n").await.unwrap(), outcome(1));
    })
    .await;
}

/// Trying again would not help, so nobody should be told to.
#[tokio::test]
async fn a_table_that_takes_no_rows_is_not_called_changed() {
    both(|db| async move {
        let client = db.client().await;
        let setup = "create table t(a text); create table u(a text);
                     create rule one as on insert to t do instead insert into u values (new.a);
                     create rule two as on insert to u do instead insert into t values (new.a)";
        client.batch_execute(setup).await.unwrap();
        let result = import(&db, same("csv", "t", &["a"]), "a\n1\n").await;
        let Err(ImportFail::Pg(fail)) = result else { panic!("{result:?}") };
        assert_eq!(fail.sqlstate.as_deref(), Some("42P17"));
        assert!(fail.message.contains("infinite recursion"), "{}", fail.message);
    })
    .await;
}

/// A trigger of the database can refuse a temporary table too.
#[tokio::test]
async fn a_refused_temporary_table_is_explained_by_who_refused_it() {
    both(|db| async move {
        let client = db.client().await;
        let setup = "create table t(a text);
                     create function no() returns event_trigger language plpgsql as $$ begin
                         raise insufficient_privilege using message = 'No new tables today'; end $$;
                     create event trigger no on ddl_command_start execute function no()";
        client.batch_execute(setup).await.unwrap();
        let result = begin(&db, same("csv", "t", &["a"])).await;
        let Err(ImportFail::Pg(fail)) = result else { panic!("not refused") };
        assert_eq!(fail.message, "No new tables today");
    })
    .await;
}

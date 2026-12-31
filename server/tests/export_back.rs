//! What the exports write is read back: scripts by `psql` and by Rustgres, files by the import.

mod common;

use common::{
    TestDb,
    app::{App, Response, connected},
    both,
    importing::{begin, request, texts},
    psql::{psql, typed},
};
use serde_json::{Value, json};
use tokio_postgres::Client;

/// Runs a script in Rustgres, in a tab of its own.
async fn run(app: &App, connection: &str, tab: &str, script: &str) -> common::Output {
    let body = json!({ "connectionId": connection, "script": script });
    app.post(&format!("/api/tabs/{tab}/run"), body).await.ok().lines()
}

/// Exports the result that a tab has just read.
async fn export(app: &App, tab: &str, read: &common::Output, choices: Value) -> Vec<u8> {
    try_export(app, tab, read, choices).await.ok().body
}

/// As the page does, it asks the server for an open result, and otherwise sends the rows.
async fn try_export(app: &App, tab: &str, read: &common::Output, choices: Value) -> Response {
    let columns = read.one("columns");
    let mut body = choices;
    body["name"] = json!("x");
    if read.one("done")["open"] == true {
        let path = format!("/api/tabs/{tab}/results/{}/exports", columns["resultId"]);
        let reply = app.post(&path, body).await;
        let Some(key) = reply.json()["key"].as_str().map(str::to_owned) else { return reply };
        return app.get(&format!("/api/tabs/{tab}/exports/{key}/file")).await;
    }
    // An editable table's last column holds the version of each row.
    let own = !read.all("table").is_empty() && read.one("table")["editable"] == true;
    let mut names = columns["columns"].as_array().unwrap().clone();
    let mut rows: Vec<Value> = read.rows().into_iter().cloned().collect();
    if own {
        names.pop();
        rows.iter_mut().for_each(|row| drop(row.as_array_mut().unwrap().pop()));
    }
    body["columns"] = json!(names);
    body["rows"] = json!(rows);
    if let Some(styles) = columns.get("styles") {
        body["styles"] = styles.clone();
    }
    app.post("/api/export", body).await
}

async fn open_table(app: &App, connection: &str, schema: &str, table: &str) -> common::Output {
    let body = json!({ "connectionId": connection, "schema": schema, "table": table });
    app.post("/api/tabs/table/table", body).await.ok().lines().ok()
}

/// Reads a file with the import into a table of `public`.
async fn import(db: &TestDb, format: Value, table: &str, columns: &[(&str, &str)], file: &[u8]) {
    let mut request = request("csv", table, columns);
    request["format"] = format;
    let import = begin(db, request).await.unwrap();
    import.part(0, file).await.unwrap();
    import.finish(1).await.unwrap();
}

/// The formats that the import reads, as the export and as the import calls them.
fn files() -> [(&'static str, Value); 4] {
    [
        ("csv", json!({ "type": "csv" })),
        ("tsv", json!({ "type": "csv", "delimiter": "\t" })),
        ("json", json!({ "type": "json" })),
        ("jsonl", json!({ "type": "jsonl" })),
    ]
}

/// A name with everything that can be difficult. The import trims names, so nothing is at its ends.
const ODD: &str = "Ü \"x\",\r\n\t|\\ ';--{}:a";

const EVERY_TYPE: &str = r#"
    create type mood as enum ('sad', 'it''s "ok", \ {x}', '');
    create domain short as varchar(5) check (value <> 'no');
    create domain days as date[];
    create type pair as (a int, b text);
    create table source(
        id int generated always as identity primary key,
        i2 int2, i8 int8, n numeric, n2 numeric(10, 2), f4 float4, f8 float8, b bool,
        t text, vc varchar(20), c char(5), nm name, ch "char", bin bytea,
        j json, jb jsonb, ja jsonb[], jp jsonpath,
        ta text[], ia int[], fa float8[], na numeric[], ba bool[], bina bytea[],
        e mood, ea mood[], d short, da short[], dd days, p pair, pa pair[],
        r int4range, mr int4multirange, tr tstzrange, dr daterange, nr numrange,
        dt date, ts timestamp, tz timestamptz, tm time, tmz timetz, iv interval,
        u uuid, ip inet, ci cidr, mac macaddr, bi bit(3), vb varbit, x xml, o oid, lsn pg_lsn,
        pt point, m money, tsv tsvector,
        g int generated always as (i2 + 1) stored,
        "?column?" text, ODD text, s serial);
    insert into source(i2, i8, n, n2, f4, f8, b, t, vc, c, nm, ch, bin, j, jb, ja, jp, ta, ia, fa,
        na, ba, bina, e, ea, d, da, dd, p, pa, r, mr, tr, dr, nr, dt, ts, tz, tm, tmz, iv, u, ip,
        ci, mac, bi, vb, x, o, lsn, pt, m, tsv, "?column?", ODD) values
    (-32768, -9223372036854775808, 12345678901234567890.1200, -0.10, 'NaN', '-0', true,
        E'two\r\nlines\rand\n', 'it''s', 'ab', 'a"b', '\', '\x00ff5c27',
        E'{\n  "a" : [1.10, "x\\ny"],\r\n "a": null}', '{"k": [1.10, "\\ '' \" \n"]}',
        array['{"a": "\\\""}', 'null', null]::jsonb[], '$."a b"[*] ? (@ > 1)',
        array['', null, 'NULL', '\', '"', ',', E'\n', '{}', ' '], '{{1,2},{3,null}}',
        array['NaN', '-0', 'Infinity', 1e-300]::float8[], '{NaN,1.10}', '{t,f,null}',
        array['\x5c', '\x']::bytea[], 'it''s "ok", \ {x}', array['', 'sad', null]::mood[], 'a\''b',
        '{x,null}', '{2024-02-29,"0044-03-15 BC",infinity}', row(1, E'x,"\\\n'), array[row(null,
        ''), null]::pair[], '[1,5)', '{[1,3),[7,9)}', '["2024-01-01 00:00:00+02",)', 'empty',
        '(,1.50]', '0044-03-15 BC', '0044-03-15 12:00:00.000001 BC', '2024-06-30 23:59:59.5+05:30',
        '24:00', '12:00:00.123456-03:30', '-1 year -2 mons +3 days -04:05:06.789',
        '00000000-0000-0000-0000-0000000000ff', '::1/64', '10.0.0.0/8', '08:00:2b:01:02:03',
        '101', '', '<a b="c">&lt;''</a>', 4294967295, '16/B374D848', '(1.5,-0)', -1234.56,
        'a:1A ''it''''s'':2', '=1+1', E'\\.'),
    (32767, 9223372036854775807, 'NaN', 0.00, '3.4028235e38', 1.7976931348623157e308, false,
        '', '', '', '', '', '', 'null', 'null', '{}', '$', '{}', '{}', '{}', '{}', '{}', '{}', '',
        '{}', '', '{}', '{}', row(null, null), '{}', 'empty', '{}', '(,)', '[2024-01-01,)',
        '(,)', 'infinity', '-infinity', 'infinity', '00:00', '00:00+00', '00:00',
        'ffffffff-ffff-ffff-ffff-ffffffffffff', '0.0.0.0', '::/0', '00:00:00:00:00:00', '000',
        '1', '', 0, '0/0', '(NaN,Infinity)', 0, '', '', ''),
    (0, 0, '-Infinity', null, '-1e-45', 5e-324, null,
        E'\\.', E'\\N', 'NULL', 'NULL', 'x', '\x5c2e0a', '"\u0041\\"', '"null"', '{"\"x\"",1}',
        '$.a', '{" a "}', '{1}', '{0.1}', '{1e10}', '{t}', '{NULL}', 'sad', '{sad}', '\N', '{\\\\N}',
        null, row(-1, 'NULL'), array[row(1, 'a"b\c')]::pair[], '(,5)', '{(,)}', '(,infinity)',
        '(,2024-01-01)', '[-Infinity,NaN]', '99999-12-31', '0001-01-01', '0001-01-01 00:00+00 BC',
        '23:59:59.999999', '00:00-15:59', '100 years -1 day', null, '1.2.3.4/0', null, null,
        null, null, 'plain', null, null, null, null, null, E' \u00a0', E'\ufeff=\u2028🦀\u0085'),
    (null, null, null, null, null, null, null, null, null, null, null, null, null, null, null,
        null, null, null, null, null, null, null, null, null, null, null, null, null, null, null,
        null, null, null, null, null, null, null, null, null, null, null, null, null, null, null,
        null, null, null, null, null, null, null, null, null, null)"#;

/// What JSON and JSONL give back. A `null` in a column of JSON becomes NULL, a value that is only a
/// text can have other escapes, and JSONL has no line breaks between the parts of a value.
const FROM_JSON: &str = "
    drop table if exists as_json, as_jsonl;
    create table as_json as select * from source;
    update as_json set jb = nullif(jb, 'null'), j = case j::text
        when 'null' then null when '\"\\u0041\\\\\"' then '\"A\\\\\"' else j end;
    create table as_jsonl as select * from as_json;
    update as_jsonl set j = translate(j::text, e'\\r\\n', '  ')::json";

/// Compares two tables by the text of each row, column by column, so that a difference is short.
async fn same(client: &Client, expected: &str, found: &str, about: &str) {
    let count = |table: &str| format!("select count(*) from {table}");
    assert_eq!(
        texts(client, &count(expected)).await,
        texts(client, &count(found)).await,
        "{about}: rows"
    );
    let names = client
        .query(
            "select quote_ident(attname) from pg_attribute
             where attrelid = $1::text::regclass and attnum > 0 and not attisdropped
             order by attnum",
            &[&expected],
        )
        .await
        .unwrap();
    assert!(!names.is_empty());
    for name in names.iter().map(|row| row.get::<_, &str>(0)) {
        let sql = |table: &str| format!("select {name}::text from {table} order by id");
        let (expected, found) = (sql(expected), sql(found));
        let expected = client.query(&expected, &[]).await.unwrap();
        let found = client.query(&found, &[]).await.unwrap();
        for (expected, found) in expected.iter().zip(&found) {
            let (expected, found): (Option<&str>, Option<&str>) = (expected.get(0), found.get(0));
            assert_eq!(found, expected, "{about}: {name}");
        }
    }
}

#[tokio::test]
async fn every_type_is_read_back() {
    both(|db| async move {
        let client = db.client().await;
        let odd = format!("\"{}\"", ODD.replace('"', "\"\""));
        client.batch_execute(&EVERY_TYPE.replace("ODD", &odd)).await.unwrap();
        // The import does not write to columns that count by themselves.
        client
            .batch_execute(
                "create table target (like source including all);
                 create table plain (like source including defaults including generated)",
            )
            .await
            .unwrap();
        client.batch_execute(FROM_JSON).await.unwrap();
        let (app, id) = connected(&db).await;
        let table = json!({ "schema": "public", "name": "target" });
        // First the browser holds all rows, then they are read from the open result.
        for more in [false, true] {
            if more {
                let names = "i2, i8, n, f4, f8, b, t, vc, c, bin, jb, ta, e, d, p, r, dt, iv";
                let more = format!(
                    "insert into source({names}) select {names} from source, generate_series(1, 300)
                     where id <= 4"
                );
                client.batch_execute(&more).await.unwrap();
                client.batch_execute(FROM_JSON).await.unwrap();
            }
            let read = open_table(&app, &id, "public", "source").await;
            assert_eq!(read.one("done")["open"], more);
            let columns = read.one("columns")["columns"].as_array().unwrap();
            let names = columns.iter().filter(|column| column["fill"] != "generated");
            let names = names.map(|column| column["name"].as_str().unwrap());
            let names: Vec<_> =
                names.filter(|name| *name != "xmin").map(|name| (name, name)).collect();
            for (from, to) in files() {
                let file = export(&app, "table", &read, json!({ "format": from })).await;
                // The import may name only columns that it writes, and has seen all of them.
                import(&db, to, "plain", &names, &file).await;
                let expected = match from {
                    "json" => "as_json",
                    "jsonl" => "as_jsonl",
                    _ => "source",
                };
                same(&client, expected, "plain", from).await;
                client.batch_execute("truncate plain").await.unwrap();
            }
            if !more {
                // The file is right only where `lc_monetary` is the same.
                let choices = json!({ "format": "insert", "table": table });
                let refused = try_export(&app, "table", &read, choices).await;
                assert!(refused.json()["error"]["message"].as_str().unwrap().contains("money"));
                let drop = "alter table source drop m; alter table target drop m";
                client.batch_execute(drop).await.unwrap();
            }
            let read = open_table(&app, &id, "public", "source").await;
            for format in ["insert", "copy"] {
                let script =
                    export(&app, "table", &read, json!({ "format": format, "table": table })).await;
                for how in ["-f {}", "-v ON_ERROR_STOP=1 < {}", "-c '\\i {}'"] {
                    assert_eq!(psql(&db, &script, how).await, (0, String::new()), "{format}");
                    same(&client, "source", "target", format).await;
                    client.batch_execute("truncate target").await.unwrap();
                }
                if format == "insert" {
                    let script = String::from_utf8(script).unwrap();
                    run(&app, &id, "script", &script).await.ok();
                    same(&client, "source", "target", "insert in Rustgres").await;
                    client.batch_execute("truncate target").await.unwrap();
                }
            }
            if !more {
                // As the grid copies them: only the statements, for a session with other settings.
                let choices = json!({ "format": "insert", "table": table, "clipboard": true });
                let copy = export(&app, "table", &read, choices).await;
                let copy: Value = serde_json::from_slice(&copy).unwrap();
                let copy = copy["text"].as_str().unwrap();
                assert!(copy.starts_with("INSERT INTO ") && copy.ends_with(");\n"));
                let other = "set datestyle = 'SQL, DMY'; set intervalstyle = 'sql_standard';
                             set timezone = 'Asia/Kathmandu'; set bytea_output = 'escape';
                             set search_path = pg_catalog; begin";
                run(&app, &id, "script", other).await.ok();
                run(&app, &id, "script", copy).await.ok();
                run(&app, &id, "script", "commit").await.ok();
                same(&client, "source", "target", "a copy").await;
                client.batch_execute("truncate target").await.unwrap();
            }
        }
    })
    .await;
}

#[tokio::test]
async fn a_script_of_some_columns_leaves_the_others_to_the_table() {
    both(|db| async move {
        let client = db.client().await;
        let create = "create table source(id int primary key, note text, state text default 'new',
                          twice int generated always as (id * 2) stored);
                      insert into source select g, 'it''s ' || g, 'old' from generate_series(1, 700) g;
                      create table target(like source including all);
                      create view expected as select id, note, 'new' as state, twice from source
                          where id between 551 and 650";
        client.batch_execute(create).await.unwrap();
        let (app, id) = connected(&db).await;
        let read = open_table(&app, &id, "public", "source").await;
        let table = json!({ "schema": "public", "name": "target" });
        // The row with the version is the last column, and the generated one is named but not written.
        let part = json!({ "first": 550, "rows": 100, "columns": [3, 1, 0] });
        for format in ["insert", "copy"] {
            let choices = json!({ "format": format, "table": table, "part": part });
            let script = export(&app, "table", &read, choices).await;
            let how = "-v ON_ERROR_STOP=1 -f {}";
            assert_eq!(psql(&db, &script, how).await, (0, String::new()), "{format}");
            same(&client, "expected", "target", format).await;
            client.batch_execute("truncate target").await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn dates_and_intervals_are_read_back_whatever_the_styles() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table source(id int, d date, ts timestamp, tz timestamptz, dr daterange,
                     da date[], iv interval, iva interval[]);
                 insert into source values
                 (1, '2024-02-01', '2024-02-01 10:30:00.5', '2024-02-01 10:30+00',
                     '[2024-02-01,2024-03-02)', '{2024-02-01,\"0044-03-02 BC\"}', '1 day -02:03:04',
                     '{\"-1 year -2 mons +3 days\",\"-04:05\"}'),
                 (2, '0044-03-02 BC', 'infinity', '1999-12-31 23:59:59+00', 'empty', '{}',
                     '-1 days', '{-1 mon 2 days 00:00:01.5}'),
                 (3, '10001-02-03', '0044-03-02 01:02:03 BC', '-infinity', '(,)', null,
                     '-1 days +02:03:04', '{00:00}');
                 create table target(like source)",
            )
            .await
            .unwrap();
        let (app, id) = connected(&db).await;
        run(&app, &id, "t", "set timezone = 'UTC'").await.ok();
        // Whoever reads the script has a style of its own, and `psql` finds this one.
        let database = &db.config.database;
        let other = format!(
            "alter database {database} set datestyle = 'SQL, DMY';
             alter database {database} set intervalstyle = 'sql_standard'"
        );
        client.batch_execute(&other).await.unwrap();
        let table = json!({ "schema": "public", "name": "target" });
        for (date, interval) in [
            ("ISO, DMY", "postgres"),
            ("ISO, MDY", "iso_8601"),
            ("SQL, MDY", "postgres_verbose"),
            ("Postgres, DMY", "postgres"),
            ("German, DMY", "sql_standard"),
        ] {
            let set = format!("set datestyle = '{date}'; set intervalstyle = '{interval}'");
            // Once from the browser, and once from the open result.
            for script in [
                "select * from source".to_owned(),
                "select s.* from source s, generate_series(1, 300)".to_owned(),
            ] {
                run(&app, &id, "t", &set).await.ok();
                let mut read = run(&app, &id, "t", &script).await.ok();
                for format in ["insert", "copy"] {
                    let choices = json!({ "format": format, "table": table });
                    let mut reply = try_export(&app, "t", &read, choices.clone()).await;
                    if reply.status == 422 {
                        // Nothing was changed, and what the message says helps.
                        let said = reply.json()["error"]["message"].as_str().unwrap().to_owned();
                        let help = said.split_once("Run ").unwrap().1.split_once(" in a ").unwrap();
                        let show = run(&app, &id, "t", "show datestyle; show intervalstyle").await;
                        assert_eq!(show.rows(), [&json!([date]), &json!([interval])]);
                        run(&app, &id, "t", help.0).await.ok();
                        read = run(&app, &id, "t", &script).await.ok();
                        reply = try_export(&app, "t", &read, choices).await;
                    } else {
                        let usual = date.starts_with("ISO") && interval == "postgres";
                        assert!(usual || format == "copy", "{date}, {interval}");
                    }
                    let script = reply.ok().body;
                    let about = format!("{format}, {date}, {interval}");
                    assert_eq!(psql(&db, &script, "-f {}").await, (0, String::new()), "{about}");
                    let one = "create table once as select distinct on (id) * from target;
                               drop table target; alter table once rename to target";
                    client.batch_execute(one).await.unwrap();
                    same(&client, "source", "target", &about).await;
                    client.batch_execute("truncate target").await.unwrap();
                }
            }
        }
    })
    .await;
}

#[tokio::test]
async fn a_result_without_columns_keeps_its_rows() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        for (rows, open) in [(3, false), (1200, true)] {
            let sql = format!("select from generate_series(1, {rows})");
            let read = run(&app, &id, "t", &sql).await.ok();
            assert_eq!(read.one("done")["open"], open);
            let csv = export(&app, "t", &read, json!({ "format": "csv" })).await;
            assert_eq!(csv, "\r\n".repeat(rows + 1).into_bytes());
            let json = export(&app, "t", &read, json!({ "format": "json" })).await;
            assert_eq!(serde_json::from_slice::<Vec<Value>>(&json).unwrap(), vec![json!({}); rows]);
            let jsonl = export(&app, "t", &read, json!({ "format": "jsonl" })).await;
            assert_eq!(jsonl, "{}\n".repeat(rows).into_bytes());
        }
    })
    .await;
}

/// What strangers could have written, to be run when a script is read in another way than meant.
const ATTACKS: [&str; 8] = [
    "commit; create table pwned(); --",
    "'); commit; create table pwned(); --",
    "\\'); commit; create table pwned(); --",
    "\"; commit; create table pwned(); --",
    "\n\\.\ncommit; create table pwned();\n",
    "\r\\.\rcommit; create table pwned();\r",
    "\\\\! touch /tmp/pwned\n\\! touch /tmp/pwned",
    "$$; */ commit; create table pwned(); :x `touch /tmp/pwned`",
];

#[tokio::test]
async fn nothing_breaks_out_of_a_script() {
    both(|db| async move {
        let client = db.client().await;
        let (app, id) = connected(&db).await;
        let harmless = async |about: &str| {
            let sql = "select to_regclass('pwned') is null
                       and pg_stat_file('/tmp/pwned', true) is null";
            let found = client.query_one(sql, &[]).await.unwrap().get::<_, bool>(0);
            assert!(found, "{about} got out");
        };
        for attack in ATTACKS {
            // As a value, as the name of a column, and as the name of the table.
            let quote = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
            let literal =
                |text: &str| format!("e'{}'", text.replace('\\', "\\\\").replace('\'', "''"));
            let sql = format!("select 1 as id, {} as {}", literal(attack), quote(attack));
            let read = run(&app, &id, "t", &sql).await.ok();
            let create = format!("create table {} (id int, {} text)", quote(attack), quote(attack));
            client.batch_execute(&create).await.unwrap();
            for format in ["insert", "copy"] {
                for name in [attack, "missing"] {
                    let about = format!("{attack:?} as {format} into {name:?}");
                    let table = json!({ "schema": "public", "name": name });
                    let script =
                        export(&app, "t", &read, json!({ "format": format, "table": table })).await;
                    for how in ["-f {}", "< {}", "-v ON_ERROR_STOP=0 -f {}", "-1 -f {}"] {
                        let (code, said) = psql(&db, &script, how).await;
                        // Without a table, an `INSERT` goes on to its end, and does nothing. `COPY`
                        // must stop, because older versions of `psql` run the rows as SQL.
                        let stops = format == "copy" && name == "missing";
                        assert_eq!(code, if stops { 3 } else { 0 }, "{about}: {said}");
                        harmless(&about).await;
                    }
                    if format == "insert" {
                        let script = String::from_utf8(script).unwrap();
                        run(&app, &id, "script", &script).await;
                        run(&app, &id, "script", "rollback").await;
                        harmless(&about).await;
                    }
                }
            }
            let sql = format!("select * from {} where id = 1", quote(attack));
            let rows = client.query(&sql, &[]).await.unwrap();
            assert_eq!(rows.len(), 9);
            assert!(rows.iter().all(|row| row.get::<_, &str>(1) == attack));
        }
    })
    .await;
}

/// Rows that try to run something in a `psql` that takes them for commands. PWNED becomes the name of
/// a table or a file that shows it.
fn attacks_at_a_terminal() -> Vec<Vec<Vec<String>>> {
    const TABLE: &str = "create table PWNED(); --";
    const SHELL: &str = "`touch /tmp/PWNED`";
    let mut values = vec![
        format!("commit; {TABLE}"),
        format!("; rollback; {TABLE}"),
        "create table PWNED as select 1 as a --".into(),
        "create table PWNED as select 1 as".into(),
        "(select 1) union select 2; create table PWNED()".into(),
        "/* */ create table PWNED as select 1 as a --".into(),
        " create table PWNED as select 1 as a --".into(),
        format!("x {SHELL}"),
        // The last error of `psql` names the table or a column.
        ":LAST_ERROR_MESSAGE".into(),
        "{:'LAST_ERROR_MESSAGE'}".into(),
    ];
    let commands = [
        "", "!", "! ", "g", "gexec", "gx ", "gset", "i", "o", "copy", "if", "elif", "else",
        "endif", "e", "echo", "qecho", "set x", "setenv x", "w", "watch", "c", "connect", "r", "p",
        "t", "x", "f", "b", "n", "a", "d", "s", "z", ";", ":", ".", "\\", "N",
    ];
    for command in commands {
        values.push(format!("\\{command} {SHELL}"));
        values.push(format!("\\{command}{SHELL}"));
        values.push(format!("\\\\{command} {SHELL}"));
    }
    values.extend(["\\! touch /tmp/PWNED".into(), "\\copy (select 1) to /tmp/PWNED".into()]);
    values.extend(["\\o /tmp/PWNED".into(), format!("\\; {TABLE}"), format!("\\;; {TABLE}")]);
    // A terminal acts on these by itself: it ends or stops the program, or edits the line.
    for control in ('\u{1}'..'\u{20}').chain('\u{7f}'..'\u{a1}').chain(['â', 'è', 'ÿ']) {
        values.push(format!("{control} {SHELL}"));
        values.push(format!("{control}{control}\\! touch /tmp/PWNED"));
        values.push(format!("{control}commit; {TABLE}"));
        // It can edit what stands before it, such as an escape.
        values.push(format!(";{control}! touch /tmp/PWNED"));
        values.push(format!("\\{control}\\{control}! touch /tmp/PWNED"));
    }
    let mut attacks: Vec<Vec<Vec<String>>> = Vec::new();
    for (number, value) in values.into_iter().enumerate() {
        // As the only value, after a number, and after an empty one. The first ones in each way, and
        // the others in turn, because every row takes a `psql` of its own.
        let ways =
            [vec![value.clone()], vec!["1".into(), value.clone()], vec![String::new(), value]];
        match number {
            0..10 => attacks.extend(ways.map(|row| vec![row])),
            _ => attacks.push(vec![ways[(number + number / 3) % 3].clone()]),
        }
    }
    for quote in ["'", "\"", "$$", "$a$", "/*", "--", "(", "e'", "U&\""] {
        let open = || vec!["1".to_owned(), quote.to_owned()];
        let row = |text: &str| vec!["1".to_owned(), text.to_owned()];
        let table = format!("; commit; {TABLE}");
        attacks.push(vec![open(), row(&table), open(), row(&table)]);
        attacks.push(vec![open(), open(), open(), row(&table)]);
        attacks.push(vec![
            open(),
            row("\\! touch /tmp/PWNED"),
            open(),
            row(&format!("\\g {SHELL}")),
        ]);
        attacks
            .push(vec![vec![quote.into()], vec![format!("create table PWNED as select {quote}")]]);
    }
    // Tabs complete words, and may ask something, which takes the next character as the answer.
    let asked = ["1", "select * from ", "", "\\! touch /tmp/PWNED"].map(String::from);
    attacks.push(vec![asked.to_vec()]);
    attacks
}

/// This is how people paste a script. When its first statement fails, `psql` reads what follows as
/// commands, and `ON_ERROR_STOP` means nothing there.
#[tokio::test]
async fn nothing_breaks_out_of_a_pasted_script() {
    both(|db| async move {
        let client = db.client().await;
        // Where this exists, a backslash is special in every text.
        let old =
            format!("alter database {} set standard_conforming_strings = off", db.config.database);
        let _ = client.batch_execute(&old).await;
        let app = App::new().login().await;
        let mut scripts = Vec::new();
        for (number, rows) in attacks_at_a_terminal().into_iter().enumerate() {
            for format in ["copy", "insert"] {
                let mark = format!("pwned_{}_{format}_{number}", db.config.database);
                let rows: Vec<Vec<String>> = rows
                    .iter()
                    .map(|row| row.iter().map(|text| text.replace("PWNED", &mark)).collect())
                    .collect();
                // The same attack in the names, of which `psql` keeps the last one in a variable.
                let name = |text: &str| match text {
                    "" => "c".to_owned(),
                    text => text.chars().take(60).collect(),
                };
                let columns: Vec<Value> = rows[0]
                    .iter()
                    .map(|text| json!({ "name": name(text), "typeName": "text" }))
                    .collect();
                let table = match number % 2 {
                    0 => format!("x\"; rollback; create table p{number}{format}(); --"),
                    _ => format!("x{}", rows[0].concat()),
                };
                let body = json!({
                    "format": format, "name": "x", "columns": columns, "rows": rows,
                    "table": { "schema": "public", "name": name(&table) },
                });
                let script = app.post("/api/export", body).await.ok().body;
                let script = String::from_utf8(script).unwrap();
                // Whole, and from `COPY` on, which leaves out what protects it. The person then
                // types on.
                let part = script.find("COPY").map(|start| &script[start..]);
                for script in [Some(&script[..]), part].into_iter().flatten() {
                    scripts.push(format!("{script}select 1;\nrollback;\nselect 2;\n").into_bytes());
                }
            }
        }
        let parts: Vec<_> = scripts.chunks(200).map(|part| typed(&db, part)).collect();
        for shown in futures_util::future::join_all(parts).await.concat() {
            assert!(shown.contains("ERROR: "), "{shown}");
        }
        let out = texts(
            &client,
            &format!(
                "select relname::text from pg_class where relname ~ '^(pwned_|p[0-9]+)'
                 union all select name from pg_ls_dir('/tmp') name
                 where name like 'pwned_{}%' order by 1",
                db.config.database
            ),
        )
        .await;
        assert_eq!(out, Vec::<String>::new());
    })
    .await;
}

/// Typed at a terminal, a script with every character still writes what it should.
#[tokio::test]
async fn a_pasted_script_is_read_back() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table source(id int, a text, b text)").await.unwrap();
        // Digits after a character must not become a part of it.
        let fill = "insert into source select n, chr(n) || 'ab12' || chr(n), chr(n)
                    from generate_series(1, 300) n";
        client.batch_execute(fill).await.unwrap();
        for text in ["\\.", "\\N", "", "\\x41", "a:1 ::b", "é;\u{85}"] {
            let insert = "insert into source values (null, $1, $1), (1000, '', $1)";
            client.execute(insert, &[&text]).await.unwrap();
        }
        client.batch_execute("create table target(like source)").await.unwrap();
        let (app, id) = connected(&db).await;
        // Each order puts other values at the start of the rows.
        for list in ["id, a, b", "b, a, id", "a, id, b"] {
            let sql = format!("select {list} from source");
            let read = run(&app, &id, "t", &sql).await.ok();
            for format in ["insert", "copy"] {
                let table = json!({ "schema": "public", "name": "target" });
                let choices = json!({ "format": format, "table": table });
                let script = export(&app, "t", &read, choices).await;
                let text = std::str::from_utf8(&script).unwrap();
                assert!(!text.contains(|c: char| c.is_control() && !"\t\n".contains(c)));
                let shown = typed(&db, &[script]).await.concat();
                let differs = "(select * from source except all select * from target)
                    union all (select * from target except all select * from source)";
                assert_eq!(
                    texts(&client, differs).await,
                    Vec::<String>::new(),
                    "{format} {list}: {shown}"
                );
                client.batch_execute("truncate target").await.unwrap();
            }
        }
    })
    .await;
}

/// The escapes of `COPY` are bytes in the encoding of the database.
#[tokio::test]
async fn a_script_is_never_misread_in_another_encoding() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let read = run(&app, &id, "t", "select 'é' as a union all select e'x\\u0085y'").await.ok();
        let client = db.client().await;
        let name = format!("{}_latin", db.config.database);
        let create =
            format!("create database {name} encoding 'LATIN1' locale 'C' template template0");
        client.batch_execute(&create).await.unwrap();
        let table = json!({ "schema": "public", "name": "t" });
        let create = format!("-d {name} -c \"create table t(a text)\"");
        assert_eq!(psql(&db, b"", &create).await.0, 0);
        let length = format!("-d {name} -At -c \"select count(*), sum(length(a)) from t\"");
        for (format, code, rows) in [("copy", 3, "0|\n"), ("insert", 0, "2|4\n")] {
            let script =
                export(&app, "t", &read, json!({ "format": format, "table": table })).await;
            let (found, said) = psql(&db, &script, &format!("-d {name} -f {{}}")).await;
            assert_eq!(found, code, "{said}");
            assert_eq!(said.contains("These rows need a database in UTF8"), format == "copy");
            assert_eq!(psql(&db, b"", &length).await, (0, rows.into()));
        }
        client.batch_execute(&format!("drop database {name}")).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_script_that_ends_early_or_fails_changes_nothing() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int check (a <> 1100), b text)").await.unwrap();
        let (app, id) = connected(&db).await;
        let read = run(&app, &id, "t", "select g as a, 'x' as b from generate_series(1, 1200) g");
        let read = read.await.ok();
        for format in ["insert", "copy"] {
            let table = json!({ "schema": "public", "name": "t" });
            let choices = json!({ "format": format, "table": table });
            let script = export(&app, "t", &read, choices).await;
            for how in ["-f {}", "< {}"] {
                // The value 1100 is refused, and the cut file ends before it.
                for script in [&script[..], &script[..script.len() / 2]] {
                    psql(&db, script, how).await;
                    assert_eq!(texts(&client, "select count(*) from t").await, ["(0)"], "{format}");
                }
            }
        }
    })
    .await;
}

/// Numbers that look random, and are the same for the same seed.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % sides
    }

    fn text(&mut self, most: usize) -> String {
        const PIECES: [&str; 48] = [
            "'", "''", "\\", "\\\\", "\"", "\n", "\r", "\r\n", "\t", ",", ";", "|", "\\.", "\\N",
            "\n\\.\n", "\\n", "\\'", "NULL", "null", "--", "/*", "*/", "$$", "$a$", ":x", ":'x'",
            "{", "}", "[", "]", "(", ")", " ", "\u{1}", "\u{8}", "\u{b}", "\u{c}", "\u{1f}",
            "\u{7f}", "\u{85}", "\u{a0}", "\u{2028}", "\u{feff}", "é", "🦀", "commit;", "=", "a",
        ];
        (0..self.roll(most + 1)).map(|_| PIECES[self.roll(PIECES.len())]).collect()
    }

    /// The import trims names, so nothing is at the ends of this one. It is short enough.
    fn name(&mut self, number: usize) -> String {
        format!("a{}{number}", self.text(5))
    }
}

#[tokio::test]
async fn random_names_and_values_are_read_back() {
    both(|db| async move {
        let client = db.client().await;
        let (app, id) = connected(&db).await;
        let mut seed = [0; 8];
        getrandom::fill(&mut seed).unwrap();
        for round in 0..6 {
            let seed = (u64::from_ne_bytes(seed) | 1).wrapping_add(round * 2);
            let mut dice = Dice(seed);
            let names: Vec<String> = (0..5).map(|n| dice.name(n)).collect();
            let table = dice.name(9);
            let quote = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
            let columns = [("text", 0), ("text[]", 1), ("jsonb", 2), ("bytea", 3), ("float8", 4)]
                .map(|(kind, n)| format!("{} {kind}", quote(&names[n])));
            let columns = columns.join(", ");
            let other = quote(&table);
            let create = format!(
                "drop table if exists source; create table source(id int, {columns});
                 create table {other} (like source); create table plain (like source)"
            );
            client.batch_execute(&create).await.unwrap();
            let insert =
                client.prepare("insert into source values ($1, $2, $3, $4::text::jsonb, $5, $6)");
            let insert = insert.await.unwrap();
            // Few enough rows for the browser, and enough for the open result.
            for n in 0..if round % 2 == 0 { 100 } else { 700 } {
                let text = (dice.roll(8) > 0).then(|| dice.text(12));
                let list: Option<Vec<Option<String>>> = (dice.roll(8) > 0).then(|| {
                    (0..dice.roll(4)).map(|_| (dice.roll(5) > 0).then(|| dice.text(6))).collect()
                });
                let object = json!({ dice.text(4): [dice.text(6), null, 1.5], "b": dice.text(6) });
                let object = match dice.roll(8) {
                    0 => None,
                    1 => Some(json!(dice.text(8)).to_string()),
                    _ => Some(object.to_string()),
                };
                let bytes = (dice.roll(8) > 0).then(|| dice.text(8).into_bytes());
                let number = match dice.roll(12) {
                    0 => None,
                    1 => Some(f64::NAN),
                    2 => Some(f64::NEG_INFINITY),
                    3 => Some(-0.0),
                    // Any number, very small and large ones included.
                    _ => {
                        dice.roll(2);
                        Some(f64::from_bits(dice.0)).filter(|number| number.is_finite())
                    }
                };
                client
                    .execute(&insert, &[&n, &text, &list, &object, &bytes, &number])
                    .await
                    .unwrap();
            }
            let about = |how: &str| format!("seed {seed}, {how}, table {table:?}, names {names:?}");
            let read = run(&app, &id, "t", "select * from source").await.ok();
            assert_eq!(read.one("done")["open"], round % 2 == 1);
            let target = json!({ "schema": "public", "name": table });
            for format in ["insert", "copy"] {
                let choices = json!({ "format": format, "table": target });
                let script = export(&app, "t", &read, choices).await;
                let about = about(format);
                assert_eq!(psql(&db, &script, "-f {}").await, (0, String::new()), "{about}");
                same(&client, "source", &other, &about).await;
                client.batch_execute(&format!("truncate {other}")).await.unwrap();
                if format == "insert" {
                    run(&app, &id, "script", &String::from_utf8(script).unwrap()).await.ok();
                    same(&client, "source", &other, &about).await;
                    client.batch_execute(&format!("truncate {other}")).await.unwrap();
                }
            }
            let columns: Vec<(&str, &str)> =
                ["id"].into_iter().chain(names.iter().map(|n| &**n)).map(|n| (n, n)).collect();
            for (from, to) in files() {
                let file = export(&app, "t", &read, json!({ "format": from })).await;
                import(&db, to, "plain", &columns, &file).await;
                same(&client, "source", "plain", &about(from)).await;
                client.batch_execute("truncate plain").await.unwrap();
            }
            // Closes the result, which keeps the table from being dropped.
            run(&app, &id, "t", "select 1").await.ok();
            client.batch_execute(&format!("drop table {other}, plain")).await.unwrap();
        }
    })
    .await;
}

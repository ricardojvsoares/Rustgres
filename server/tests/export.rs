mod common;

use common::{TestDb, app::App, both};
use http_body_util::BodyExt;
use rustgres::pg::{
    event::{ColumnInfo, Fill, Styles},
    export::{Choices, Encoder, Format, Target},
};
use serde_json::{Value, json};

fn columns(list: &[(&str, &str)]) -> Vec<ColumnInfo> {
    let column = |(name, type_name): &(&str, &str)| ColumnInfo {
        name: (*name).into(),
        type_name: (*type_name).into(),
        fill: None,
    };
    list.iter().map(column).collect()
}

fn plainly(format: Format) -> Choices {
    Choices { format, table: None, harmless_formulas: false }
}

fn into(format: Format, schema: &str, name: &str) -> Choices {
    let table = Target { schema: schema.into(), name: name.into() };
    Choices { table: Some(table), ..plainly(format) }
}

fn write(
    choices: &Choices,
    columns: &[ColumnInfo],
    styles: &Styles,
    rows: &[&[Option<&str>]],
) -> String {
    let mut encoder = Encoder::new(choices, columns, styles).unwrap();
    let mut bytes = encoder.head();
    for row in rows {
        bytes.extend(encoder.row(row));
    }
    bytes.extend(encoder.tail());
    String::from_utf8(bytes).unwrap()
}

fn encode(format: Format, list: &[(&str, &str)], rows: &[&[Option<&str>]]) -> String {
    write(&plainly(format), &columns(list), &Styles::default(), rows)
}

/// Why the choices are refused for these columns.
fn refused(choices: &Choices, columns: &[ColumnInfo]) -> String {
    Encoder::new(choices, columns, &Styles::default()).err().unwrap()
}

#[test]
fn csv_tells_null_from_empty_and_quotes() {
    let text = encode(
        Format::Csv,
        &[("a", "text"), ("b,c", "text")],
        &[&[None, Some("")], &[Some("x\"y"), Some("1\r\n2")], &[Some("a,b"), Some("plain é")]],
    );
    assert_eq!(text, "a,\"b,c\"\r\n,\"\"\r\n\"x\"\"y\",\"1\r\n2\"\r\n\"a,b\",plain é\r\n");
}

#[test]
fn json_keeps_values_exact() {
    let list = [
        ("n", "numeric"),
        ("i", "int8"),
        ("f", "float8"),
        ("b", "bool"),
        ("j", "jsonb"),
        ("t", "text"),
        ("x", "text"),
    ];
    let row = [
        Some("12345678901234567890.10"),
        Some("-5"),
        Some("1e+300"),
        Some("t"),
        Some("{\"k\": [1]}"),
        Some("say \"hi\"\n"),
        None,
    ];
    let text = encode(Format::Json, &list, &[&row]);
    assert_eq!(
        text,
        "[\n{\"n\":12345678901234567890.10,\"i\":-5,\"f\":1e+300,\"b\":true,\"j\":{\"k\": [1]},\
         \"t\":\"say \\\"hi\\\"\\n\",\"x\":null}\n]\n"
    );
    let odd = encode(
        Format::Json,
        &[("a", "float8"), ("b", "numeric"), ("c", "float4")],
        &[&[Some("NaN"), Some("-Infinity"), Some("0.5")]],
    );
    assert_eq!(odd, "[\n{\"a\":\"NaN\",\"b\":\"-Infinity\",\"c\":0.5}\n]\n");
}

#[test]
fn json_names_are_unique() {
    let list = [("a", "int4"), ("a", "int4"), ("a_2", "int4")];
    let text = encode(Format::Json, &list, &[&[Some("1"), Some("2"), Some("3")]]);
    assert_eq!(text, "[\n{\"a\":1,\"a_3\":2,\"a_2\":3}\n]\n");
    assert_eq!(encode(Format::Json, &[], &[&[], &[]]), "[\n{},\n{}\n]\n");
    assert_eq!(encode(Format::Json, &[("a", "int4")], &[]), "[\n]\n");
}

#[test]
fn csv_without_columns_has_a_line_for_each_row() {
    assert_eq!(encode(Format::Csv, &[], &[&[], &[]]), "\r\n\r\n\r\n");
}

#[test]
fn tsv_quotes_as_csv_does() {
    let text = encode(
        Format::Tsv,
        &[("a", "text"), ("b\tc", "text"), ("a", "int4")],
        &[
            &[None, Some(""), Some("-1")],
            &[Some("x\"y"), Some("1\r\n2"), None],
            &[Some("a,b"), Some("a\tb"), Some("0")],
            &[Some(" a"), Some("a\t"), Some("0")],
        ],
    );
    let expected = "a\t\"b\tc\"\ta\r\n\t\"\"\t-1\r\n\"x\"\"y\"\t\"1\r\n2\"\t\r\n\
                    a,b\t\"a\tb\"\t0\r\n\" a\"\t\"a\t\"\t0\r\n";
    assert_eq!(text, expected);
}

#[test]
fn jsonl_has_one_object_on_each_line() {
    let list = [("a", "json"), ("a", "text"), ("n", "numeric"), ("a_2", "bool")];
    let rows: [&[Option<&str>]; 2] = [
        &[
            Some("{\n  \"k\":\r\n [\"\\n\"]}"),
            Some("x\r\ny"),
            Some("12345678901234567890.10"),
            Some("t"),
        ],
        &[Some("null"), None, Some("NaN"), Some("f")],
    ];
    assert_eq!(
        encode(Format::Jsonl, &list, &rows),
        "{\"a\":{   \"k\":   [\"\\n\"]},\"a_3\":\"x\\r\\ny\",\"n\":12345678901234567890.10,\"a_2\":true}\n\
         {\"a\":null,\"a_3\":null,\"n\":\"NaN\",\"a_2\":false}\n"
    );
    assert_eq!(encode(Format::Jsonl, &[], &[&[], &[]]), "{}\n{}\n");
    assert_eq!(encode(Format::Jsonl, &list, &[]), "");
}

#[test]
fn json_keeps_the_line_breaks_of_a_value() {
    let text = encode(Format::Json, &[("j", "json")], &[&[Some("{\n\"a\": 1}")]]);
    assert_eq!(text, "[\n{\"j\":{\n\"a\": 1}}\n]\n");
}

#[test]
fn markdown_is_a_table() {
    let text = encode(
        Format::Markdown,
        &[("id", "int4"), ("a|b", "text"), ("?column?", "text"), ("id", "text")],
        &[
            &[Some("-1.5"), Some("*x* _y_ `z` [l](u) <b> a|b \\| ~~s~~ &amp; $1$"), None, Some("")],
            &[None, Some("a\r\nb\nc\rd"), Some("#1. é"), Some("NULL")],
        ],
    );
    let expected = [
        "| id | a\\|b | ?column? | id |",
        "| --- | --- | --- | --- |",
        "| -1.5 | \\*x\\* \\_y\\_ \\`z\\` \\[l\\](u) \\<b\\> a\\|b \\\\\\| \\~\\~s\\~\\~ \\&amp; \\$1\\$ | *NULL* |  |",
        "| *NULL* | a<br>b<br>c<br>d | #1. é | NULL |",
        "",
    ];
    assert_eq!(text, expected.join("\n"));
}

#[test]
fn an_insert_is_one_transaction() {
    let list = [("id", "int8"), ("tags", "_text"), ("note", "text"), ("Ok \"x\"", "bool")];
    let text = write(
        &into(Format::Insert, "public", "or\"ders"),
        &columns(&list),
        &Styles::default(),
        &[
            &[Some("1"), Some("{a,b}"), Some("It's new"), Some("t")],
            &[Some("-9223372036854775808"), None, Some("C:\\temp"), Some("f")],
            &[None, Some(""), Some("a\r\nb' \\"), None],
        ],
    );
    let expected = [
        "BEGIN;",
        "SET LOCAL client_encoding = 'UTF8';",
        "INSERT INTO \"public\".\"or\"\"ders\" (\"id\", \"tags\", \"note\", \"Ok \"\"x\"\"\") VALUES",
        "(1, '{a,b}', 'It''s new', true),",
        "(-9223372036854775808, NULL, E'C:\\\\temp', false),",
        "(NULL, '', E'a\\r\\nb'' \\\\', NULL);",
        "COMMIT;",
        "",
    ];
    assert_eq!(text, expected.join("\n"));
    let empty = write(&into(Format::Insert, "s", "t"), &columns(&list), &Styles::default(), &[]);
    assert_eq!(empty, "BEGIN;\nSET LOCAL client_encoding = 'UTF8';\nCOMMIT;\n");
}

#[test]
fn only_numbers_stand_bare_in_an_insert() {
    let value = |type_name: &str, text: &str| {
        let rows: [&[Option<&str>]; 1] = [&[Some(text)]];
        let columns = columns(&[("a", type_name)]);
        let script = write(&into(Format::Insert, "s", "t"), &columns, &Styles::default(), &rows);
        script.lines().nth(3).unwrap().to_owned()
    };
    for number in ["0", "-1", "1.10", "1e+300", "-2.5e-07", "0.000", "4294967295"] {
        assert_eq!(value("numeric", number), format!("({number});"));
        assert_eq!(value("text", number), format!("('{number}');"));
    }
    // The last ones are not from Postgres.
    for text in ["NaN", "Infinity", "-Infinity", "-0", "", "1)", "1; --2", "1,2", "--1", "1e", ".5"]
    {
        assert_eq!(value("float8", text), format!("('{text}');"));
    }
    assert_eq!(value("bool", "true) --"), "('true) --');");
    assert_eq!(value("money", "-$1.00"), "('-$1.00');");
}

#[test]
fn an_insert_holds_500_rows_or_a_megabyte() {
    let columns = columns(&[("a", "text")]);
    let sizes = |lengths: &[usize]| {
        let texts: Vec<String> = lengths.iter().map(|length| "x".repeat(*length)).collect();
        let rows: Vec<Vec<Option<&str>>> = texts.iter().map(|text| vec![Some(&**text)]).collect();
        let rows: Vec<&[Option<&str>]> = rows.iter().map(|row| &row[..]).collect();
        let choices = into(Format::Insert, "s", "t");
        let script = write(&choices, &columns, &Styles::default(), &rows);
        assert_eq!(script.matches(";\n").count(), script.matches("INSERT").count() + 3);
        script.split("INSERT").skip(1).map(|part| part.matches("('").count()).collect::<Vec<_>>()
    };
    assert_eq!(sizes(&[1; 1001]), [500, 500, 1]);
    assert_eq!(sizes(&[1; 500]), [500]);
    let half = 500 * 1024;
    assert_eq!(sizes(&[half, half, half, 1]), [2, 2]);
    assert_eq!(sizes(&[1, 3 * half, 1]), [1, 1, 1]);
}

#[test]
fn a_copy_script_stops_when_copy_fails() {
    let text = write(
        &into(Format::Copy, "public", "t"),
        &columns(&[("id", "int8"), ("id", "text")]),
        &Styles::default(),
        &[&[Some("-0"), Some("a\tb\\c\r\nd")], &[None, Some("")], &[Some("NaN"), Some("\\.")]],
    );
    let expected = [
        "\\set ON_ERROR_STOP on",
        "BEGIN;",
        "SET LOCAL client_encoding = 'UTF8';",
        "COPY \"public\".\"t\" (\"id\", \"id_2\") FROM stdin;",
        "-0\ta\\tb\\\\c\\r\\nd",
        "\\N\t",
        "NaN\t\\\\.",
        "\\.",
        "COMMIT;",
        "",
    ];
    assert_eq!(text, expected.join("\n"));
}

#[test]
fn a_script_sets_the_styles_of_its_values() {
    let styles = Styles::new("German, DMY", "iso_8601");
    let set = "SET LOCAL DateStyle = 'German, DMY';\nSET LOCAL IntervalStyle = 'iso_8601';\n";
    for (format, next) in [(Format::Insert, "INSERT"), (Format::Copy, "COPY")] {
        let list = columns(&[("a", "date")]);
        let text = write(&into(format, "s", "t"), &list, &styles, &[&[Some("31.12.2024")]]);
        assert!(
            text.contains(&format!("BEGIN;\nSET LOCAL client_encoding = 'UTF8';\n{set}{next}"))
        );
        // It stays a text, whatever the browser sent back.
        let odd = Styles { date: Some("x'; drop table t; --".into()), interval: None };
        let text = write(&into(format, "s", "t"), &list, &odd, &[]);
        assert!(text.contains("DateStyle = 'x''; drop table t; --';\n"), "{text}");
    }
    assert_eq!(Styles::new("ISO, DMY", "postgres"), Styles::default());
}

#[test]
fn a_script_leaves_generated_columns_to_postgres() {
    let mut list = columns(&[("id", "int4"), ("g", "int4"), ("d", "int4"), ("t", "text")]);
    list[0].fill = Some(Fill::Identity);
    list[1].fill = Some(Fill::Generated);
    list[2].fill = Some(Fill::Sequence);
    let row: [&[Option<&str>]; 1] = [&[Some("1"), Some("2"), Some("3"), Some("x")]];
    let usual = Styles::default();
    let insert = write(&into(Format::Insert, "s", "t"), &list, &usual, &row);
    let start = "INSERT INTO \"s\".\"t\" (\"id\", \"d\", \"t\") OVERRIDING SYSTEM VALUE VALUES";
    assert!(insert.contains(&format!("{start}\n(1, 3, 'x');\n")), "{insert}");
    let copy = write(&into(Format::Copy, "s", "t"), &list, &usual, &row);
    assert!(copy.contains("(\"id\", \"d\", \"t\") FROM stdin;\n1\t3\tx\n"), "{copy}");
    // `COPY` insists without a word, and so does an `INSERT` when it need not.
    assert!(!copy.contains("OVERRIDING"));
    let some = write(&into(Format::Insert, "s", "t"), &list[2..], &usual, &[]);
    assert!(!some.contains("OVERRIDING"));
    // The other formats have every column.
    assert_eq!(write(&plainly(Format::Csv), &list, &usual, &row), "id,g,d,t\r\n1,2,3,x\r\n");
    let generated = refused(&into(Format::Copy, "s", "t"), &list[1..2]);
    assert!(generated.starts_with("Postgres generates all columns of this table"));
}

#[test]
fn formulas_become_harmless_when_asked() {
    let list = columns(&[("=a", "text"), ("n", "int4"), ("b", "bool"), ("m", "money")]);
    let choices = |format| Choices { harmless_formulas: true, ..plainly(format) };
    let rows: [&[Option<&str>]; 3] = [
        &[Some("=1+1"), Some("-5"), Some("t"), Some("-$1.00")],
        &[Some("a \"=b\""), None, None, None],
        &[Some(""), Some("NaN"), Some("f"), Some("$1.00")],
    ];
    let usual = Styles::default();
    assert_eq!(
        write(&choices(Format::Csv), &list, &usual, &rows),
        "\"'=a\",\"n\",\"b\",\"m\"\r\n\"'=1+1\",-5,\"t\",\"'-$1.00\"\r\n\
         \"a \"\"=b\"\"\",,,\r\n\"\",NaN,\"f\",\"$1.00\"\r\n"
    );
    let text = &columns(&[("a", "text")]);
    for start in ["=", "+", "-", "@", "＝", "＋", "－", "＠", "\t", "\r", "\n"] {
        let value = format!("{start}x");
        let file = write(&choices(Format::Tsv), text, &usual, &[&[Some(&value)]]);
        assert_eq!(file, format!("\"a\"\r\n\"'{value}\"\r\n"));
    }
    for format in [Format::Json, Format::Jsonl, Format::Markdown, Format::Insert] {
        assert_eq!(
            refused(&choices(format), text),
            "Formulas can be made harmless only in CSV and TSV."
        );
    }
}

#[test]
fn choices_that_do_not_fit_are_refused() {
    let list = columns(&[("a", "text")]);
    for format in [Format::Insert, Format::Copy] {
        let missing = "Give the schema and the name of the table that the script writes to.";
        assert_eq!(refused(&plainly(format), &list), missing);
        assert_eq!(refused(&into(format, "", "t"), &list), missing);
        assert_eq!(refused(&into(format, "s", ""), &list), missing);
        let long = "ü".repeat(32);
        let cut =
            format!("The name \"{long}\" is longer than 63 bytes, and Postgres would cut it.");
        assert_eq!(refused(&into(format, "s", &long), &list), cut);
        assert_eq!(refused(&into(format, &long, "t"), &list), cut);
        assert!(refused(&into(format, "s", "t\0"), &list).contains("zero character"));
        assert!(refused(&into(format, "s", "t"), &columns(&[("\0", "text")])).contains("zero"));
    }
    for format in [Format::Tsv, Format::Markdown] {
        let message = "A result without columns can be exported only as CSV, JSON or JSONL.";
        assert_eq!(refused(&plainly(format), &[]), message);
        assert_eq!(refused(&into(Format::Insert, "s", "t"), &[]), message);
        assert_eq!(refused(&into(Format::Copy, "s", "t"), &[]), message);
    }
}

async fn connected(db: &TestDb) -> (App, String) {
    let c = &db.config;
    let app = App::new().login().await;
    let form = json!({
        "name": "shop", "host": c.host, "port": c.port, "database": c.database, "user": c.user,
        "password": c.password, "sslMode": "disable", "caCert": null, "readOnly": false, "color": null,
    });
    let id = app.post("/api/connections", form).await.ok().json()["id"].as_str().unwrap().into();
    (app, id)
}

/// Runs a query and returns the id of its open result.
async fn open(app: &App, connection: &str, sql: &str) -> Value {
    let body = json!({ "connectionId": connection, "script": sql });
    let out = app.post("/api/tabs/t/run", body).await.ok().lines().ok();
    out.one("columns")["resultId"].clone()
}

#[tokio::test]
async fn exports_every_row_and_paging_goes_on() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let result =
            open(&app, &id, "select g as id, 'row ' || g as t from generate_series(1, 1000000) g")
                .await;
        app.get(&format!("/api/tabs/t/results/{result}/rows?offset=500000")).await.ok();
        let path =
            format!("/api/tabs/t/results/{result}/export?format=csv&key=k1&name=my%20rows%22");
        let (file, end) = tokio::join!(app.get(&path), app.get("/api/tabs/t/exports/k1"));
        let file = file.ok();
        let named = file.header("content-disposition").unwrap();
        assert_eq!(named, "attachment; filename=\"my rows_.csv\"; filename*=UTF-8''my%20rows_.csv");
        let text = String::from_utf8(file.body).unwrap();
        assert!(text.starts_with("id,t\r\n1,row 1\r\n2,row 2\r\n"));
        assert!(text.ends_with("1000000,row 1000000\r\n"));
        assert_eq!(text.lines().count(), 1_000_001);
        assert_eq!(end.ok().json(), json!({ "rows": 1_000_000, "error": null }));
        let page =
            app.get(&format!("/api/tabs/t/results/{result}/rows?offset=700")).await.ok().lines();
        assert_eq!(page.rows()[0][0], "701");
    })
    .await;
}

#[tokio::test]
async fn exporting_does_not_run_the_query_again() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        db.client().await.batch_execute("create sequence s").await.unwrap();
        let result =
            open(&app, &id, "select nextval('s') as n from generate_series(1, 1200)").await;
        let path = format!("/api/tabs/t/results/{result}/export?format=csv&key=k&name=x");
        let text = String::from_utf8(app.get(&path).await.ok().body).unwrap();
        assert_eq!(text.lines().nth(1), Some("1"));
        assert_eq!(text.lines().last(), Some("1200"));
        let last: i64 =
            db.client().await.query_one("select last_value from s", &[]).await.unwrap().get(0);
        assert_eq!(last, 1200);
    })
    .await;
}

#[tokio::test]
async fn a_failure_midway_breaks_the_download() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let result =
            open(&app, &id, "select 10 / (90000 - g) as n from generate_series(1, 100000) g").await;
        let path = format!("/api/tabs/t/results/{result}/export?format=json&key=k&name=x");
        let response = app.start("GET", &path, None, &[]).await;
        assert_eq!(response.status(), 200);
        assert!(response.into_body().collect().await.is_err());
        let end = app.get("/api/tabs/t/exports/k").await.ok().json();
        assert!(end["error"].as_str().unwrap().contains("division by zero"), "{end}");
        let expired = app.get(&path).await;
        assert_eq!(expired.status, 422);
    })
    .await;
}

#[tokio::test]
async fn table_exports_leave_out_the_row_version() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        db.client()
            .await
            .batch_execute("create table t(id int primary key); insert into t select generate_series(1, 600)")
            .await
            .unwrap();
        let body = json!({ "connectionId": id, "schema": "public", "table": "t", "filter": null, "sort": null });
        let out = app.post("/api/tabs/t/table", body).await.ok().lines().ok();
        let result = &out.one("columns")["resultId"];
        let path = format!("/api/tabs/t/results/{result}/export?format=json&key=k&name=t");
        let rows: Value = app.get(&path).await.ok().json();
        assert_eq!((rows.as_array().unwrap().len(), &rows[599]), (600, &json!({ "id": 600 })));
    })
    .await;
}

#[tokio::test]
async fn a_table_tab_tells_what_fills_its_columns() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let create = "create sequence own;
            create table f(id int generated always as identity primary key,
                d int generated by default as identity, s serial, u int default nextval('own'),
                g int generated always as (1) stored, plain text default 'x')";
        db.client().await.batch_execute(create).await.unwrap();
        let body = json!({ "connectionId": id, "schema": "public", "table": "f" });
        let out = app.post("/api/tabs/t/table", body).await.ok().lines().ok();
        let columns = out.one("columns")["columns"].as_array().unwrap();
        let fills: Vec<&Value> = columns.iter().map(|column| &column["fill"]).collect();
        // The last one is the version of the row.
        let expected = json!(["identity", "sequence", "sequence", null, "generated", null, null]);
        assert_eq!(json!(fills), expected);
        let body = json!({ "connectionId": id, "script": "select * from f" });
        let out = app.post("/api/tabs/t/run", body).await.ok().lines().ok();
        assert!(!out.one("columns").to_string().contains("fill"), "{out:?}");
    })
    .await;
}

#[tokio::test]
async fn changed_styles_are_told_with_the_columns() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let run = async |script: &str| {
            let body = json!({ "connectionId": id, "script": script });
            let out = app.post("/api/tabs/t/run", body).await.ok().lines().ok();
            let styles = |event: &&Value| event.get("styles").cloned().unwrap_or_default();
            out.all("columns").iter().map(styles).collect::<Vec<_>>()
        };
        assert_eq!(
            run("select 1; set datestyle = 'ISO, DMY'; select 2").await,
            [Value::Null, Value::Null]
        );
        // The last one runs without a cursor.
        let script = "set datestyle = german; select 1; set intervalstyle = iso_8601;
            create table t(a int); insert into t values (1) returning a";
        let expected = [
            json!({ "date": "German, DMY" }),
            json!({ "date": "German, DMY", "interval": "iso_8601" }),
        ];
        assert_eq!(run(script).await, expected);
        assert_eq!(run("reset datestyle; reset intervalstyle; select 1").await, [Value::Null]);
    })
    .await;
}

#[tokio::test]
async fn rows_held_by_the_browser_are_encoded() {
    let app = App::new().login().await;
    let body = json!({
        "format": "csv", "name": "x", "columns": [{ "name": "a", "typeName": "int4" }, { "name": "b", "typeName": "text" }],
        "rows": [["1", null], ["2", { "short": "abc", "bytes": 20000 }]],
    });
    let file = app.post("/api/export", body).await.ok();
    assert_eq!(String::from_utf8(file.body).unwrap(), "a,b\r\n1,\r\n2,abc\r\n");
}

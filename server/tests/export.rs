mod common;

use common::{
    TestDb,
    app::{App, connected, form, running, until},
    both,
};
use http_body_util::BodyExt;
use rustgres::pg::{
    event::{ColumnInfo, Depends, Fill, Styles},
    export::{Choices, Encoder, Format, Target},
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

fn columns(list: &[(&str, &str)]) -> Vec<ColumnInfo> {
    let column = |(name, type_name): &(&str, &str)| ColumnInfo {
        name: (*name).into(),
        type_name: (*type_name).into(),
        fill: None,
        depends: None,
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
fn repeated_names_of_a_script_fit_postgres() {
    let (long, wide) = ("x".repeat(63), "é".repeat(31));
    let twice = |name: &str| columns(&[(name, "int4"), (name, "int4"), (name, "int4")]);
    for (name, kept) in [(&long, "x".repeat(61)), (&wide, "é".repeat(30))] {
        for format in [Format::Insert, Format::Copy] {
            let row: &[Option<&str>] = &[Some("1"), Some("2"), Some("3")];
            let script = write(&into(format, "s", "t"), &twice(name), &Styles::default(), &[row]);
            let names = format!("(\"{name}\", \"{kept}_2\", \"{kept}_3\")").replace('"', "");
            assert!(script.replace('"', "").contains(&names), "{script}");
        }
    }
    // The cut name of one column can be the whole name of another.
    let taken = format!("{}_2", "x".repeat(61));
    let list = columns(&[(&long, "int4"), (&long, "int4"), (&taken, "int4")]);
    let row: &[Option<&str>] = &[Some("1"), Some("2"), Some("3")];
    let script = write(&into(Format::Insert, "s", "t"), &list, &Styles::default(), &[row]);
    let names = format!("({long}, {}_3, {taken})", "x".repeat(61));
    assert!(script.replace('"', "").contains(&names), "{script}");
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
        "\\x2d0\ta\\x09b\\x5cc\\x0d\\x0ad",
        "\\N\t",
        "\\x4eaN\t\\x5c.",
        "\\.",
        "COMMIT;",
        "",
    ];
    assert_eq!(text, expected.join("\n"));
}

/// `psql` reads the rows as commands when `COPY` fails in a terminal.
#[test]
fn no_row_of_a_copy_is_a_command() {
    let row = |values: &[Option<&str>]| {
        let list = columns(&vec![("a", "text"); values.len()]);
        let choices = into(Format::Copy, "s", "t");
        let script = write(&choices, &list, &Styles::default(), &[values]);
        script.lines().nth(4).unwrap().to_owned()
    };
    for (value, written) in [
        ("1;2`3`", r"1\x3b2\x603\x60"),
        ("1\u{1}2\u{8}\u{b}\u{c}\u{1b}\u{7f}3", r"1\x012\x08\x0b\x0c\x1b\x7f3"),
        // Times stay, and names of variables do not.
        ("10:30:00 :a :'b' ::", r"10:30:00 \x3aa \x3a'b' \x3a\x3a"),
        // Only a digit cannot begin a statement.
        ("drop table t", r"\x64rop table t"),
        ("(select 1)", r"\x28select 1)"),
        (" x", r"\x20x"),
        ("\\x", r"\x5cx"),
        ("é", "é"),
        ("\u{85}\u{a0}", "\\xc2\\x85\u{a0}"),
        ("", ""),
    ] {
        assert_eq!(row(&[Some(value)]), written);
    }
    assert_eq!(row(&[Some(""), Some(""), Some("a"), Some("b")]), "\t\t\\x61\tb");
    assert_eq!(row(&[None, Some("a")]), "\\N\ta");
}

#[test]
fn control_characters_are_escaped_in_an_insert_and_in_names() {
    let script = write(
        &into(Format::Insert, "a\u{1a}\"\\", "t\n\u{88}"),
        &columns(&[("\r", "text"), ("a\\", "text")]),
        &Styles::default(),
        &[&[Some("\t\u{1a}'\\\u{88}"), Some("é\u{a0}")]],
    );
    let expected = [
        r#"INSERT INTO U&"a\001a""\\".U&"t\000a\0088" (U&"\000d", "a\") VALUES"#,
        "(E'\\t\\u001a''\\\\\\u0088', 'é\u{a0}');",
    ];
    assert_eq!(script.lines().skip(2).take(2).collect::<Vec<_>>(), expected);
}

#[test]
fn a_script_has_only_dates_that_every_postgres_reads_the_same() {
    let list = columns(&[("a", "date")]);
    for (date, interval, change) in [
        ("German, DMY", "postgres", "Run SET DateStyle = 'ISO'; in"),
        ("ISO, MDY", "sql_standard", "Run SET IntervalStyle = 'postgres'; in"),
        ("SQL, MDY", "iso_8601", "Run SET DateStyle = 'ISO'; SET IntervalStyle = 'postgres'; in"),
    ] {
        let styles = Styles::new(date, interval);
        for format in [Format::Insert, Format::Copy] {
            let refused = Encoder::new(&into(format, "s", "t"), &list, &styles).err().unwrap();
            assert!(refused.contains(change), "{refused}");
        }
        // The other formats have the values as the user sees them.
        let row: [&[Option<&str>]; 1] = [&[Some("31.12.2024")]];
        assert_eq!(write(&plainly(Format::Csv), &list, &styles, &row), "a\r\n31.12.2024\r\n");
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
        let body = json!({ "format": "csv", "name": "my rows\"" });
        let (path, end) = prepared(&app, &result, body).await;
        let (file, end) = tokio::join!(app.get(&path), app.get(&end));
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
        let (path, _) = prepared(&app, &result, json!({ "format": "csv", "name": "x" })).await;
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
        let body = json!({ "format": "json", "name": "x" });
        let (path, end) = prepared(&app, &result, body.clone()).await;
        let response = app.start("GET", &path, None, &[]).await;
        assert_eq!(response.status(), 200);
        assert!(response.into_body().collect().await.is_err());
        let end = app.get(&end).await.ok().json();
        assert!(end["error"].as_str().unwrap().contains("division by zero"), "{end}");
        // A browser that tries again hears the reason.
        let again = app.get(&path).await;
        assert_eq!(
            (again.status.as_u16(), &again.json()["error"]["message"]),
            (422, &end["error"])
        );
        let closed = app.post(&format!("/api/tabs/t/results/{result}/exports"), body).await;
        assert_eq!(closed.json()["error"]["code"], "expired");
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
        let (path, _) = prepared(&app, result, json!({ "format": "json", "name": "t" })).await;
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

#[test]
fn bare_inserts_have_no_transaction_around_them() {
    let list = columns(&[("a", "int4")]);
    let write = |format: Format, rows: usize| {
        let encoder = Encoder::new(&into(format, "s", "t"), &list, &Styles::default());
        let mut encoder = encoder.unwrap().bare();
        let mut bytes = encoder.head();
        (0..rows).for_each(|_| bytes.extend(encoder.row(&[Some("1")])));
        bytes.extend(encoder.tail());
        String::from_utf8(bytes).unwrap()
    };
    let start = r#"INSERT INTO "s"."t" ("a") VALUES"#;
    assert_eq!(write(Format::Insert, 0), "");
    assert_eq!(write(Format::Insert, 2), format!("{start}\n(1),\n(1);\n"));
    let many = write(Format::Insert, 501);
    assert_eq!(many.matches(start).count(), 2);
    assert!(many.ends_with(&format!("(1);\n{start}\n(1);\n")));
    // A `COPY` cannot do without what is around it.
    let copy = write(Format::Copy, 1);
    assert!(copy.starts_with("\\set ON_ERROR_STOP on\nBEGIN;\n") && copy.ends_with("COMMIT;\n"));
}

/// What another session could misread, each with the word that its message has.
#[tokio::test]
async fn a_script_has_no_value_that_depends_on_the_session() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create type fr as range (subtype = float8, multirange_type_name = fmr);
                 create type mr as range (subtype = money, multirange_type_name = mmr);
                 create type deep as (a int, m mmr[]);
                 create type harmless as enum ('x');
                 create type hr as range (subtype = numeric, multirange_type_name = hmr);
                 create domain price as money;
                 create type part as (a int, f float4[]);
                 create type named as (a int, r regclass);
                 create type whole as (p part, m price)",
            )
            .await
            .unwrap();
        let (app, id) = connected(&db).await;
        let read = async |script: &str| {
            let body = json!({ "connectionId": id, "script": script });
            app.post("/api/tabs/t/run", body).await.ok().lines().ok()
        };
        // From the rows that the browser holds, and from an open result.
        let export = async |columns: &str, rows: u32, format: &str| {
            let out = read(&format!("select {columns} from generate_series(1, {rows})")).await;
            let table = json!({ "schema": "public", "name": "t" });
            let mut body = json!({ "format": format, "name": "x", "table": table });
            let told = out.all("columns").last().unwrap()["columns"].clone();
            let reply = if rows > 500 {
                let result = &out.all("columns").last().unwrap()["resultId"];
                app.post(&format!("/api/tabs/t/results/{result}/exports"), body).await
            } else {
                body["columns"] = told.clone();
                body["rows"] = json!(out.rows());
                app.post("/api/export", body).await
            };
            let message = match reply.status.is_success() {
                true => String::new(),
                false => reply.json()["error"]["message"].as_str().unwrap().to_owned(),
            };
            (message, told[0].get("depends").cloned())
        };
        let mut cases = vec![
            // Even a number is misread by `COPY` into a column of money.
            ("1::money", "money", "to ::numeric, and give the target column the type numeric too"),
            ("array[1::money]", "money", "to ::numeric[], and give the target"),
            // These cannot be cast.
            ("row(row(1, null)::part, 1::money)::whole", "money", "Select its parts one by one"),
            ("row(1, 'pg_class')::named", "names", "Select its parts one by one"),
            ("mr(1::money, 2::money)", "money", "Select its parts one by one"),
            // The client library knows nothing about multiranges of a user.
            ("mmr(mr(1::money, 2::money))", "money", "Select its parts one by one"),
            ("array[mmr(mr(1::money, 2::money))]", "money", "Select its parts one by one"),
            ("row(1, array[mmr(mr(1::money, 2::money))])::deep", "money", "Select its parts"),
        ];
        for name in [
            "'pg_class'::regclass",
            "'int4'::regtype",
            "'now'::regproc",
            "'now()'::regprocedure",
            "'|/'::regoper",
            "'+(int,int)'::regoperator",
            "'simple'::regconfig",
            "'simple'::regdictionary",
            "'\"C\"'::regcollation",
            "array['pg_class'::regclass]",
        ] {
            let way_out = if name.starts_with("array") { "to ::oid[] for" } else { "to ::oid for" };
            cases.push((name, "names", way_out));
        }
        for (value, depends, way_out) in cases {
            for rows in [1, 501] {
                for format in ["insert", "copy"] {
                    let (message, told) = export(&format!("{value} as c"), rows, format).await;
                    assert!(message.starts_with("The column \"c\" has "), "{value}: {message}");
                    assert!(message.contains(way_out), "{value}: {message}");
                    assert_eq!(told, Some(json!(depends)), "{value}");
                }
                // This shows what the user sees.
                assert_eq!(export(&format!("{value} as c"), rows, "csv").await.0, "", "{value}");
            }
        }

        let floats = [
            "1.5::float4",
            "1.5::float8",
            "array[1.5::float8]",
            "point(1, 2)",
            "box(point(1, 2), point(3, 4))",
            "fr(1, 2)",
            "fmr(fr(1, 2))",
            "array[fmr(fr(1, 2))]",
            "row(1, array[1.5])::part",
        ];
        let harmless =
            "1 as a, 1.5::numeric as b, 'postgres'::regrole as c, 'public'::regnamespace as d,
                        now() as e, int4range(1, 2) as f,
                        'x'::harmless as g, hmr(hr(1, 2)) as h, int4multirange(int4range(1, 2)) as i";
        for rows in [1, 501] {
            for digits in ["1", "0", "-3", "3"] {
                read(&format!("set extra_float_digits = {digits}")).await;
                for value in floats {
                    let (message, told) = export(&format!("{value} as c"), rows, "insert").await;
                    if digits == "0" || digits == "-3" {
                        assert!(message.contains("SET extra_float_digits = 1;"), "{message}");
                        assert_eq!(told, Some(json!("floats")));
                    } else {
                        assert_eq!((message.as_str(), told), ("", None), "{value}");
                    }
                }
                assert_eq!(export(harmless, rows, "copy").await, (String::new(), None));
            }
        }
        // In a transaction, and when the query changes it by itself.
        read("set extra_float_digits = 1; begin; set local extra_float_digits = 0").await;
        assert!(export("1.5::float8 as c", 1, "insert").await.0.contains("rounded"));
        read("rollback").await;
        let changed = "1.5::float8 as c, set_config('extra_float_digits', '0', false)";
        assert!(export(changed, 501, "insert").await.0.contains("rounded"));

        // A statement without a cursor, too. A column that is not written does not matter.
        let out = read(
            "set extra_float_digits = 0; create table f (a float8);
                        insert into f values (1) returning a",
        )
        .await;
        assert_eq!(out.all("columns").last().unwrap()["columns"][0]["depends"], "floats");
        let list = [
            ColumnInfo {
                fill: Some(Fill::Generated),
                depends: Some(Depends::Money),
                ..columns(&[("a", "money")])[0].clone()
            },
            columns(&[("b", "int4")])[0].clone(),
        ];
        assert!(Encoder::new(&into(Format::Insert, "s", "t"), &list, &Styles::default()).is_ok());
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

/// Prepares an export, and returns the path of its file and that of its end.
async fn prepared(app: &App, result: &Value, body: Value) -> (String, String) {
    let reply = app.post(&format!("/api/tabs/t/results/{result}/exports"), body).await.ok().json();
    let end = format!("/api/tabs/t/exports/{}", reply["key"].as_str().unwrap());
    (format!("{end}/file"), end)
}

const MANY: &str = "select g as id, 'row ' || g as t from generate_series(1, 1200) g";
/// More than fits between Postgres and a browser that takes nothing.
const LONG: &str = "select repeat('x', 1000) from generate_series(1, 100000)";

#[tokio::test]
async fn a_prepared_export_is_downloaded() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let result = open(&app, &id, MANY).await;
        let body = json!({
            "format": "insert", "name": "möwe", "table": { "schema": "public", "name": "a" },
        });
        let (path, end) = prepared(&app, &result, body).await;
        let (file, end) = tokio::join!(app.get(&path), app.get(&end));
        let file = file.ok();
        assert_eq!(file.header("content-type").unwrap(), "application/sql");
        let name = "attachment; filename=\"m_we.sql\"; filename*=UTF-8''m%C3%B6we.sql";
        assert_eq!(file.header("content-disposition").unwrap(), name);
        let text = String::from_utf8(file.body).unwrap();
        assert_eq!(
            text.matches("INSERT INTO \"public\".\"a\" (\"id\", \"t\") VALUES\n").count(),
            3
        );
        assert!(text.ends_with("(1200, 'row 1200');\nCOMMIT;\n"));
        assert_eq!(end.ok().json(), json!({ "rows": 1200, "error": null }));
        let body = json!({ "format": "tsv", "name": "x", "harmlessFormulas": true });
        let (path, _) = prepared(&app, &result, body).await;
        let text = String::from_utf8(app.get(&path).await.ok().body).unwrap();
        assert!(text.starts_with("\"id\"\t\"t\"\r\n1\t\"row 1\"\r\n"), "{text}");
    })
    .await;
}

/// Goes with the routes of that page.
#[tokio::test]
async fn the_page_of_0_2_goes_on() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let result = open(&app, &id, MANY).await;
        // It asks for the end first, now and then.
        for (key, first) in [("k1", Duration::ZERO), ("k2", Duration::from_millis(200))] {
            let path = format!("/api/tabs/t/results/{result}/export?format=csv&key={key}&name=x");
            let file = async {
                tokio::time::sleep(first).await;
                app.get(&path).await
            };
            let end = format!("/api/tabs/t/exports/{key}");
            let (file, end) = tokio::join!(file, app.get(&end));
            let file = file.ok();
            assert!(file.header("content-disposition").unwrap().contains("filename=\"x.csv\""));
            assert_eq!(file.body.split(|byte| *byte == b'\n').count(), 1202);
            assert_eq!(end.ok().json(), json!({ "rows": 1200, "error": null }));
        }
        open(&app, &id, MANY).await;
        let path = format!("/api/tabs/t/results/{result}/export?format=json&key=k3&name=x");
        let (file, end) = tokio::join!(app.get(&path), app.get("/api/tabs/t/exports/k3"));
        assert_eq!(file.status, 422);
        assert!(end.ok().json()["error"].as_str().unwrap().contains("closed"));
    })
    .await;
}

#[tokio::test]
async fn a_closed_result_is_told_before_the_download() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let csv = json!({ "format": "csv", "name": "x" });
        let refused = async |tab: &str, result: &Value, body: &Value| {
            let path = format!("/api/tabs/{tab}/results/{result}/exports");
            let reply = app.post(&path, body.clone()).await;
            assert_eq!(reply.status, 422);
            reply
        };
        let result = open(&app, &id, MANY).await;
        // A tab without a session, an unknown result, and one that another statement closed.
        let closed = [refused("other", &result, &csv).await, refused("t", &json!(0), &csv).await];
        open(&app, &id, MANY).await;
        for reply in closed.into_iter().chain([refused("t", &result, &csv).await]) {
            let error = &reply.json()["error"];
            assert_eq!(error["code"], "expired");
            let message = "This result is closed. Run the query again to load more rows.";
            assert_eq!(error["message"], message);
        }

        let result = open(&app, &id, MANY).await;
        let copy = json!({ "format": "copy", "name": "x" });
        let error = refused("t", &result, &copy).await.json()["error"].clone();
        let message = "Give the schema and the name of the table that the script writes to.";
        assert_eq!((&error["code"], &error["message"]), (&json!("rejected"), &json!(message)));
        // Ignoring what it does not know could export too much.
        refused("t", &result, &json!({ "format": "csv", "name": "x", "rows": [[0, 1]] })).await;

        // Nobody has told the session that its connection is gone.
        db.client()
            .await
            .batch_execute(
                "select pg_terminate_backend(pid) from pg_stat_activity
                 where datname = current_database() and application_name = 'Rustgres'",
            )
            .await
            .unwrap();
        let error = refused("t", &result, &csv).await.json()["error"].clone();
        assert_eq!(
            (&error["code"], &error["pg"]["kind"]),
            (&json!("postgres"), &json!("connection"))
        );
    })
    .await;
}

#[tokio::test]
async fn a_file_can_be_fetched_once() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let result = open(&app, &id, MANY).await;
        let (path, end) = prepared(&app, &result, json!({ "format": "csv", "name": "x" })).await;
        let replies = tokio::join!(app.get(&path), app.get(&path), app.get(&path));
        let mut replies = [replies.0, replies.1, replies.2];
        replies.sort_by_key(|reply| reply.status);
        let [whole, others @ ..] = replies;
        assert_eq!(whole.ok().body.split(|byte| *byte == b'\n').count(), 1202);
        for other in others.iter().chain([&app.get(&path).await]) {
            assert_eq!(
                (other.status.as_u16(), &other.json()["error"]["code"]),
                (409, &json!("export_taken"))
            );
        }
        // They did not disturb the first, and its end can be asked for again.
        for _ in 0..2 {
            assert_eq!(app.get(&end).await.ok().json(), json!({ "rows": 1200, "error": null }));
        }
        assert_eq!(app.get("/api/tabs/nobody/exports/e1").await.status, 404);
        assert_eq!(app.get("/api/tabs/nobody/exports/e1/file").await.status, 404);
    })
    .await;
}

#[tokio::test]
async fn a_download_that_never_begins_ends() {
    both(|db| async move {
        let app = App::with_export_limit(Duration::from_millis(1000)).login().await;
        let id = app.post("/api/connections", form(&db)).await.ok().json();
        let result = open(&app, id["id"].as_str().unwrap(), MANY).await;
        let csv = json!({ "format": "csv", "name": "x" });
        let late = "The download did not begin within 1 seconds. Export the result again, and \
                    allow the download if the browser asks.";
        let (path, end) = prepared(&app, &result, csv.clone()).await;
        let ended = app.get(&end).await.ok().json();
        assert_eq!(ended, json!({ "rows": 0, "error": late }));
        let refused = app.get(&path).await;
        assert_eq!(
            (refused.status.as_u16(), &refused.json()["error"]["message"]),
            (422, &json!(late))
        );

        // The same when nobody waits for its end.
        let (path, _) = prepared(&app, &result, csv.clone()).await;
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert_eq!(app.get(&path).await.json()["error"]["message"], late);
        // The page of 0.2 may ask for an export that never comes.
        assert_eq!(app.get("/api/tabs/t/exports/mine").await.ok().json()["error"], late);

        // One that has begun may take as long as it likes.
        let slow =
            "select g, case when g = 1001 then pg_sleep(2) end from generate_series(1, 1200) g";
        let result = open(&app, id["id"].as_str().unwrap(), slow).await;
        let (path, end) = prepared(&app, &result, csv).await;
        let (file, end) = tokio::join!(app.get(&path), app.get(&end));
        file.ok();
        assert_eq!(end.ok().json(), json!({ "rows": 1200, "error": null }));
    })
    .await;
}

#[tokio::test]
async fn what_closes_a_result_ends_its_prepared_export() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let client = db.client().await;
        client
            .batch_execute("create table n as select generate_series(1, 1200) as a")
            .await
            .unwrap();
        let csv = json!({ "format": "csv", "name": "x" });
        let closed = "This result is closed. Run the query again to load more rows.";
        let run = async |tab: &str, script: &str| {
            let body = json!({ "connectionId": id, "script": script });
            app.post(&format!("/api/tabs/{tab}/run"), body).await.ok().lines().ok();
        };
        // The second must not wait for the first tab.
        for (tab, script) in [("t", "select 1"), ("u", "alter table n add b int")] {
            let result = open(&app, &id, "select * from n").await;
            let (path, end) = prepared(&app, &result, csv.clone()).await;
            run(tab, script).await;
            let file = app.get(&path).await;
            assert_eq!(
                (file.status.as_u16(), &file.json()["error"]["message"]),
                (422, &json!(closed))
            );
            assert_eq!(app.get(&end).await.ok().json(), json!({ "rows": 0, "error": closed }));
        }

        // Closing the tab and a cancel do not leave anybody waiting.
        for (method, path) in [("POST", "/api/tabs/t/cancel"), ("DELETE", "/api/tabs/t")] {
            let result = open(&app, &id, "select * from n").await;
            let (file, end) = prepared(&app, &result, csv.clone()).await;
            let stop = async {
                tokio::time::sleep(Duration::from_millis(200)).await;
                app.send(method, path, None, &[]).await.ok();
            };
            let waited = async { tokio::join!(app.get(&end), stop).0 };
            let ended = tokio::time::timeout(Duration::from_secs(5), waited).await.unwrap();
            assert_eq!(ended.ok().json()["error"], "The export was cancelled.");
            assert!(!app.get(&file).await.status.is_success());
        }
    })
    .await;
}

/// The first `FETCH` of an export of this takes 15 s. Opening it is quick.
const SLOW: &str = "select g, pg_sleep(case when g > 600 then 0.01 end)
                    from generate_series(1, 2100) g";

#[tokio::test]
async fn hanging_up_stops_postgres() {
    both(|db| async move {
        let app = App::new().login().await;
        let mut far = form(&db);
        far["host"] = json!("127.0.0.1");
        far["port"] = json!(slow_to_connect(&db).await);
        let id = app.post("/api/connections", far).await.ok().json()["id"].clone();
        let id = id.as_str().unwrap();
        for old in [false, true] {
            let result = open(&app, id, SLOW).await;
            let (path, end) = match old {
                false => prepared(&app, &result, json!({ "format": "csv", "name": "x" })).await,
                true => (
                    format!("/api/tabs/t/results/{result}/export?format=csv&key=k&name=x"),
                    "/api/tabs/t/exports/k".into(),
                ),
            };
            let waiting = tokio::spawn({
                let app = app.clone();
                async move { app.get(&path).await.status }
            });
            until(&db.client().await, &running("FETCH 2000")).await;
            waiting.abort();
            let next = async {
                let end = app.get(&end).await.ok().json();
                assert_eq!(end["error"], "The download was stopped.");
                let body = json!({ "connectionId": id, "script": "select pg_sleep(0.6)" });
                app.post("/api/tabs/t/run", body).await.ok().lines().ok();
            };
            let limit = Duration::from_secs(6);
            tokio::time::timeout(limit, next).await.expect("Postgres works on for nobody");
        }

        // While the rows arrive there is nothing to stop, and the result stays open.
        let result = open(&app, id, LONG).await;
        for _ in 0..3 {
            let (path, end) =
                prepared(&app, &result, json!({ "format": "csv", "name": "x" })).await;
            let mut body = app.start("GET", &path, None, &[]).await.into_body();
            body.frame().await.unwrap().unwrap();
            drop(body);
            app.get(&end).await.ok();
            let page = app.get(&format!("/api/tabs/t/results/{result}/rows?offset=99999")).await;
            assert_eq!(page.ok().lines().ok().rows().len(), 1);
        }
    })
    .await;
}

/// Nobody listens any more when its turn comes, and it has not asked Postgres for anything.
#[tokio::test]
async fn a_download_given_up_while_it_waits_cancels_nothing() {
    both(|db| async move {
        let app = App::new().login().await;
        let mut far = form(&db);
        far["host"] = json!("127.0.0.1");
        far["port"] = json!(slow_to_connect(&db).await);
        let id = app.post("/api/connections", far).await.ok().json()["id"].clone();
        let id = id.as_str().unwrap();
        let result = open(&app, id, LONG).await;
        let csv = json!({ "format": "csv", "name": "x" });
        let (first, _) = prepared(&app, &result, csv.clone()).await;
        let (second, end) = prepared(&app, &result, csv).await;
        // Nobody reads the first, so that it holds the tab.
        let holding = app.start("GET", &first, None, &[]).await;
        let waiting = tokio::spawn({
            let app = app.clone();
            async move { app.get(&second).await.status }
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        waiting.abort();
        let next = async {
            let body = json!({ "connectionId": id, "script": "select pg_sleep(1)" });
            app.post("/api/tabs/t/run", body).await.ok().lines()
        };
        let go_on = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            drop(holding);
        };
        let (next, ()) = tokio::join!(next, go_on);
        next.ok();
        assert_eq!(app.get(&end).await.ok().json()["error"], "The download was stopped.");
    })
    .await;
}

/// A lost network must not cost the user what they have not committed yet.
#[tokio::test]
async fn hanging_up_leaves_the_transaction_of_the_user_alone() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let client = db.client().await;
        client.batch_execute("create table kept(a int)").await.unwrap();
        let run = async |script: &str| {
            let body = json!({ "connectionId": id, "script": script });
            app.post("/api/tabs/t/run", body).await.ok().lines().ok()
        };
        // Begins a transaction, writes a row, and hangs up while Postgres works on a `FETCH`.
        let hang_up = async |old: bool, sql: &str, row: u32| {
            run(&format!("begin; insert into kept values ({row})")).await;
            let result = open(&app, &id, sql).await;
            let (path, end) = match old {
                false => prepared(&app, &result, json!({ "format": "csv", "name": "x" })).await,
                true => (
                    format!("/api/tabs/t/results/{result}/export?format=csv&key=k{row}&name=x"),
                    format!("/api/tabs/t/exports/k{row}"),
                ),
            };
            let waiting = tokio::spawn({
                let app = app.clone();
                async move { app.get(&path).await.status }
            });
            until(&client, &running("FETCH 2000")).await;
            waiting.abort();
            // The tab is busy until Postgres has finished.
            let early = tokio::time::timeout(Duration::from_millis(300), app.get(&end)).await;
            assert!(early.is_err(), "Postgres was stopped");
            (result, end)
        };
        let short = SLOW.replace("0.01", "0.001");
        for (old, row) in [(false, 1), (true, 2)] {
            let (result, end) = hang_up(old, &short, row).await;
            assert_eq!(app.get(&end).await.ok().json()["error"], "The download was stopped.");
            let page = app.get(&format!("/api/tabs/t/results/{result}/rows?offset=500")).await;
            assert_eq!(page.ok().lines().ok().rows().len(), 500);
            run("commit").await;
            let count = client.query_one("select count(*) from kept", &[]).await.unwrap();
            assert_eq!(count.get::<_, i64>(0), i64::from(row));
        }
        // Stop is another matter: it works at once, and fails the transaction as always.
        for (old, row) in [(false, 3), (true, 4)] {
            let (_, end) = hang_up(old, SLOW, row).await;
            let stopped = async {
                app.post("/api/tabs/t/cancel", json!({})).await.ok();
                app.get(&end).await.ok().json()
            };
            let limit = Duration::from_secs(5);
            let end = tokio::time::timeout(limit, stopped).await.expect("Stop does nothing");
            assert_eq!(end["error"], "The statement was cancelled.");
            assert_eq!(run("rollback").await.one("tx")["state"], "auto");
        }
        let count = client.query_one("select count(*) from kept", &[]).await.unwrap();
        assert_eq!(count.get::<_, i64>(0), 2);
    })
    .await;
}

#[tokio::test]
async fn one_stop_ends_every_export_of_a_tab() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let result = open(&app, &id, LONG).await;
        let csv = json!({ "format": "csv", "name": "x" });
        let (running, end) = prepared(&app, &result, csv.clone()).await;
        let (waiting, end_of_waiting) = prepared(&app, &result, csv.clone()).await;
        let old = format!("/api/tabs/t/results/{result}/export?format=csv&key=k&name=x");
        // The browser takes little of the first, so that the others wait for it.
        let _running = app.start("GET", &running, None, &[]).await;
        let stop = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            app.post("/api/tabs/t/cancel", json!({})).await.ok();
        };
        let all = async { tokio::join!(app.get(&waiting), app.get(&old), stop) };
        let limit = Duration::from_secs(10);
        let (waiting, old, ()) = tokio::time::timeout(limit, all).await.expect("one runs on");
        for file in [waiting, old] {
            assert_eq!(file.status, 422);
            assert_eq!(file.json()["error"]["message"], "The export was cancelled.");
        }
        for end in [end.as_str(), &end_of_waiting, "/api/tabs/t/exports/k"] {
            assert_eq!(app.get(end).await.ok().json()["error"], "The export was cancelled.");
        }
        // One that is asked for later runs.
        let (path, _) = prepared(&app, &result, csv).await;
        let size = app.get(&path).await.ok().body.len();
        assert!(size > 100_000_000, "{size}");
    })
    .await;
}

#[tokio::test]
async fn the_ends_of_exports_are_kept_for_a_while() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let result = open(&app, &id, MANY).await;
        let csv = json!({ "format": "csv", "name": "x" });
        let mut ends = Vec::new();
        for _ in 0..18 {
            let (path, end) = prepared(&app, &result, csv.clone()).await;
            app.get(&path).await.ok();
            ends.push(end);
        }
        let _another = prepared(&app, &result, csv).await;
        let asked = async {
            // Each new one makes room by forgetting the oldest that has ended.
            for end in &ends[..2] {
                assert_eq!(app.get(end).await.status, 404);
            }
            for end in &ends[2..] {
                let whole = json!({ "rows": 1200, "error": null });
                assert_eq!(app.get(end).await.ok().json(), whole);
            }
            let never = format!("/api/tabs/t/exports/e{}", "0".repeat(32));
            assert_eq!(app.get(&never).await.status, 404);
        };
        let limit = Duration::from_secs(5);
        tokio::time::timeout(limit, asked).await.expect("an unknown key is waited for");
    })
    .await;
}

/// HTTP/1.0 has no sign for a file that breaks off, so the page must ask how the export ended.
#[tokio::test]
async fn a_failure_over_http_1_0_can_be_asked_for() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = app.router();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let sql = "select repeat('x', 100), 100 / (5000 - g) from generate_series(1, 9000) g";
        let result = open(&app, &id, sql).await;
        let (path, end) = prepared(&app, &result, json!({ "format": "csv", "name": "x" })).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        let cookie = app.cookie();
        let request = format!("GET {path} HTTP/1.0\r\nhost: localhost\r\ncookie: {cookie}\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply).await.unwrap();
        let reply = String::from_utf8(reply).unwrap();
        assert!(reply.starts_with("HTTP/1.0 200"), "{}", &reply[..100]);
        assert!(!reply.to_lowercase().contains("transfer-encoding"));
        let end = app.get(&end).await.ok().json();
        assert_eq!(end, json!({ "rows": 4000, "error": "division by zero" }));
    })
    .await;
}

#[tokio::test]
async fn a_stalled_download_can_be_cancelled() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        // Each `FETCH` is more than the sockets hold, so Postgres waits in the middle of one.
        let wide = "select repeat('x', case when g > 600 then 20000 end)
                    from generate_series(1, 5000) g";
        let stalled = "EXISTS (SELECT FROM pg_stat_activity WHERE datname = current_database()
            AND state = 'active' AND wait_event = 'ClientWrite' AND query LIKE 'FETCH 2000%')";
        let run = async |script: &str| {
            let body = json!({ "connectionId": id, "script": script });
            app.post("/api/tabs/t/run", body).await.ok().lines().ok()
        };
        // In a transaction of Rustgres and in one of the user, by the new route and the old one.
        for (own, old) in [(false, false), (true, false), (false, true), (true, true)] {
            let result = match own {
                false => open(&app, &id, wide).await,
                true => {
                    run("begin; create table kept(a int)").await;
                    open(&app, &id, wide).await
                }
            };
            let body = json!({ "format": "csv", "name": "x" });
            let (path, end) = match old {
                false => prepared(&app, &result, body).await,
                true => {
                    let key = format!("old{own}");
                    let path = format!("/api/tabs/t/results/{result}/export?format=csv");
                    (format!("{path}&key={key}&name=x"), format!("/api/tabs/t/exports/{key}"))
                }
            };
            // The browser takes the start of the file and then nothing more.
            let response = app.start("GET", &path, None, &[]).await;
            assert_eq!(response.status(), 200);
            until(&db.client().await, stalled).await;
            let stopped = async {
                app.post("/api/tabs/t/cancel", json!({})).await.ok();
                app.get(&end).await.ok().json()
            };
            let limit = Duration::from_secs(10);
            let end = tokio::time::timeout(limit, stopped).await.expect("the tab hangs");
            assert_eq!(end["error"], "The export was cancelled.");
            // The browser reads on now. It gets little, and an end that is none.
            let (mut body, mut size) = (response.into_body(), 0);
            let broken = loop {
                match body.frame().await {
                    Some(Ok(part)) => size += part.into_data().unwrap().len(),
                    Some(Err(_)) => break true,
                    None => break false,
                }
            };
            assert!(broken, "the file looks whole");
            assert!(size < 5_000_000, "{size} bytes of 88 million still came");
            // Postgres had finished the `FETCH` before it sent any of it, so this harmed nothing.
            let page = app.get(&format!("/api/tabs/t/results/{result}/rows?offset=0")).await;
            assert_eq!(page.ok().lines().ok().rows().len(), 500);
            if own {
                assert_eq!(run("rollback").await.one("tx")["state"], "auto");
                assert_eq!(run("select to_regclass('kept')").await.rows()[0], &json!([null]));
            } else {
                assert_eq!(run("select 1").await.rows()[0], &json!(["1"]));
            }
        }
    })
    .await;
}

/// Some programs ask for the headers of a file before they fetch it.
#[tokio::test]
async fn asking_for_headers_does_not_use_up_a_download() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let result = open(&app, &id, MANY).await;
        let body = json!({ "format": "csv", "name": "x" });
        let (path, end) = prepared(&app, &result, body).await;
        let old = format!("/api/tabs/t/results/{result}/export?format=csv&key=k&name=x");
        for path in [&path, &old] {
            let head = app.send("HEAD", path, None, &[]).await;
            assert_eq!((head.status.as_u16(), head.header("allow")), (405, Some("GET".into())));
        }
        for (path, end) in [(&path, end.as_str()), (&old, "/api/tabs/t/exports/k")] {
            assert_eq!(app.get(path).await.ok().body.split(|byte| *byte == b'\n').count(), 1202);
            let end = app.get(end).await.ok().json();
            assert_eq!(end, json!({ "rows": 1200, "error": null }));
        }
    })
    .await;
}

#[tokio::test]
async fn a_cancel_between_two_statements_harms_nothing() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let body = json!({ "connectionId": id, "script": "begin; create table kept(a int)" });
        app.post("/api/tabs/t/run", body).await.ok().lines().ok();
        // More than the browser takes, but little enough for Postgres to be done with it.
        let sql = "select repeat('x', 300) from generate_series(1, 5000)";
        let result = open(&app, &id, sql).await;
        let (path, end) = prepared(&app, &result, json!({ "format": "csv", "name": "x" })).await;
        let response = app.start("GET", &path, None, &[]).await;
        let idle = "EXISTS (SELECT FROM pg_stat_activity WHERE datname = current_database()
            AND state = 'idle in transaction' AND query LIKE 'FETCH 2000%')";
        until(&db.client().await, idle).await;
        app.post("/api/tabs/t/cancel", json!({})).await.ok();
        assert_eq!(app.get(&end).await.ok().json()["error"], "The export was cancelled.");
        assert!(response.into_body().collect().await.is_err(), "the file looks whole");
        let page = app.get(&format!("/api/tabs/t/results/{result}/rows?offset=4999")).await;
        let page = page.ok().lines().ok();
        assert_eq!((page.rows().len(), &page.one("tx")["state"]), (1, &json!("open")));
        let body = json!({ "connectionId": id, "script": "commit" });
        assert_eq!(app.post("/api/tabs/t/run", body).await.lines().ok().one("tx")["state"], "auto");
        db.client().await.batch_execute("table kept").await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_cancel_while_postgres_works_closes_the_result() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let slow = "select pg_sleep(case when g > 600 then 0.01 end)
                    from generate_series(1, 2600) g";
        let result = open(&app, &id, slow).await;
        let (path, end) = prepared(&app, &result, json!({ "format": "csv", "name": "x" })).await;
        let cancel = async {
            until(&db.client().await, &running("FETCH 2000")).await;
            app.post("/api/tabs/t/cancel", json!({})).await.ok()
        };
        let (file, _) = tokio::join!(app.get(&path), cancel);
        assert_eq!(
            (file.status.as_u16(), &file.json()["error"]["code"]),
            (422, &json!("export_failed"))
        );
        assert_eq!(app.get(&end).await.ok().json()["error"], "The statement was cancelled.");
        let body = json!({ "format": "csv", "name": "x" });
        let again = app.post(&format!("/api/tabs/t/results/{result}/exports"), body).await;
        assert_eq!(again.json()["error"]["code"], "expired");
    })
    .await;
}

/// Passes connections on to the database, each later than a tab waits for a cancel. Returns its port.
async fn slow_to_connect(db: &TestDb) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = (db.config.host.clone(), db.config.port);
    tokio::spawn(async move {
        while let Ok((mut near, _)) = listener.accept().await {
            let server = server.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                let mut far = TcpStream::connect(server).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut near, &mut far).await;
            });
        }
    });
    port
}

/// Postgres applies a cancel to whatever runs when it arrives.
#[tokio::test]
async fn a_cancelled_download_does_not_cancel_what_comes_next() {
    both(|db| async move {
        let app = App::new().login().await;
        let mut far = form(&db);
        far["host"] = json!("127.0.0.1");
        far["port"] = json!(slow_to_connect(&db).await);
        let id = app.post("/api/connections", far).await.ok().json()["id"].clone();
        let id = id.as_str().unwrap();
        let run = async |script: &str| {
            let body = json!({ "connectionId": id, "script": script });
            app.post("/api/tabs/t/run", body).await.ok().lines()
        };
        let idle = "EXISTS (SELECT FROM pg_stat_activity WHERE datname = current_database()
            AND state = 'idle in transaction' AND query LIKE 'FETCH 2000%')";
        for _ in 0..2 {
            run("begin").await.ok();
            let result =
                open(&app, id, "select repeat('x', 300) from generate_series(1, 5000)").await;
            let (path, _) = prepared(&app, &result, json!({ "format": "csv", "name": "x" })).await;
            let _response = app.start("GET", &path, None, &[]).await;
            until(&db.client().await, idle).await;
            // This waits for the export.
            let cancel = async {
                tokio::time::sleep(Duration::from_millis(100)).await;
                app.post("/api/tabs/t/cancel", json!({})).await.ok()
            };
            let (next, _) = tokio::join!(run("select pg_sleep(0.6)"), cancel);
            assert_eq!(next.ok().one("tx")["state"], "open");
            run("rollback").await.ok();
        }
    })
    .await;
}

#[tokio::test]
async fn a_browser_that_hangs_up_frees_the_tab() {
    both(|db| async move {
        let (app, id) = connected(&db).await;
        let result = open(&app, &id, LONG).await;
        let (path, end) = prepared(&app, &result, json!({ "format": "csv", "name": "x" })).await;
        let response = app.start("GET", &path, None, &[]).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(response);
        assert_eq!(app.get(&end).await.ok().json()["error"], "The download was stopped.");
        // The result is still open.
        let page = app.get(&format!("/api/tabs/t/results/{result}/rows?offset=99999")).await;
        assert_eq!(page.ok().lines().rows().len(), 1);

        // Before the first part, too.
        let slow = "select pg_sleep(case when g > 600 then 0.002 end)
                    from generate_series(1, 2600) g";
        let result = open(&app, &id, slow).await;
        let (path, end) = prepared(&app, &result, json!({ "format": "csv", "name": "x" })).await;
        let waiting = tokio::spawn({
            let app = app.clone();
            async move { app.get(&path).await.status }
        });
        until(&db.client().await, &running("FETCH 2000")).await;
        waiting.abort();
        assert_eq!(app.get(&end).await.ok().json()["error"], "The download was stopped.");
    })
    .await;
}

#[tokio::test]
async fn rows_held_by_the_browser_can_have_any_format() {
    let app = App::new().login().await;
    let export = async |more: Value| {
        let mut body = json!({
            "name": "x",
            "columns": [
                { "name": "id", "typeName": "int4", "fill": "identity" },
                { "name": "g", "typeName": "int4", "fill": "generated" },
                { "name": "d", "typeName": "date" },
            ],
            "rows": [["1", "2", "2024-12-31"], ["2", null, null]],
        });
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        app.post("/api/export", body).await
    };
    let file = export(json!({
        "format": "insert", "table": { "schema": "public", "name": "t" },
    }))
    .await
    .ok();
    assert!(file.header("content-disposition").unwrap().ends_with("UTF-8''x.sql"));
    let expected = [
        "BEGIN;",
        "SET LOCAL client_encoding = 'UTF8';",
        "INSERT INTO \"public\".\"t\" (\"id\", \"d\") OVERRIDING SYSTEM VALUE VALUES",
        "(1, '2024-12-31'),",
        "(2, NULL);",
        "COMMIT;",
        "",
    ];
    assert_eq!(String::from_utf8(file.body).unwrap(), expected.join("\n"));
    let file = export(json!({ "format": "csv", "harmlessFormulas": true })).await.ok();
    let text = String::from_utf8(file.body).unwrap();
    assert_eq!(text, "\"id\",\"g\",\"d\"\r\n1,2,\"2024-12-31\"\r\n2,,\r\n");
    let file = export(json!({ "format": "markdown" })).await.ok();
    assert!(file.header("content-disposition").unwrap().ends_with("UTF-8''x.md"));

    let refused = export(json!({ "format": "copy" })).await;
    assert_eq!(
        (refused.status.as_u16(), &refused.json()["error"]["code"]),
        (422, &json!("rejected"))
    );
    let table = json!({ "schema": "public", "name": "t" });
    let styled = json!({ "format": "copy", "table": table, "styles": { "date": "German, DMY" } });
    let refused = export(styled).await.json();
    assert_eq!(refused["error"]["code"], "rejected");
    assert!(refused["error"]["message"].as_str().unwrap().contains("SET DateStyle = 'ISO';"));
    for (format, rows) in [("csv", json!([["1"]])), ("json", json!([["1", "2", "3", "4"]]))] {
        let refused = export(json!({ "format": format, "rows": rows })).await;
        assert_eq!(
            refused.json()["error"]["message"],
            "A row does not have one value for each column."
        );
    }
    for format in ["insert", "copy"] {
        let zero = json!({ "format": format, "table": table, "rows": [["1", "2", "\0"]] });
        assert_eq!(
            export(zero).await.json()["error"]["message"],
            "A value holds a zero character."
        );
    }
}

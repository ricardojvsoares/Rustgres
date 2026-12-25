mod common;

use common::{TestDb, app::App, both};
use http_body_util::BodyExt;
use rustgres::pg::{
    event::ColumnInfo,
    export::{Encoder, Format},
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

fn encode(format: Format, list: &[(&str, &str)], rows: &[&[Option<&str>]]) -> String {
    let mut encoder = Encoder::new(format, &columns(list));
    let mut bytes = encoder.head();
    for row in rows {
        bytes.extend(encoder.row(row));
    }
    bytes.extend(encoder.tail());
    String::from_utf8(bytes).unwrap()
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

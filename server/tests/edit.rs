mod common;

use common::{
    TestDb,
    app::{App, connected, form},
    both, collect,
    ssh::way,
};
use rustgres::{
    pg::{
        catalog::{self, TableMeta},
        connect::ConnConfig,
        edit::{ApplyFail, Change, EditSql, Sort, digest, edit_sql, not_editable, select_sql},
        event::Tx,
        session::Session,
        tunnel::{Login, SharedTunnel, SshServer},
    },
    store::SslMode,
};
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc};

async fn meta(db: &TestDb, table: &str) -> TableMeta {
    let client = catalog::open(&db.config).await.unwrap();
    catalog::table_meta(&client, "public", table).await.unwrap()
}

fn changes(value: Value) -> Vec<Change> {
    serde_json::from_value(value).unwrap()
}

fn update(key: &str, version: &str, set: Value) -> Value {
    json!({ "type": "update", "key": [key], "xmin": version, "set": set })
}

/// The version of a row, as the page gets it.
async fn version(db: &TestDb, table: &str, id: i32) -> String {
    let sql = format!(
        "select xmin::text || ' ' || tableoid || ' ' || ctid || ' ' || pg_relation_filenode(tableoid) from {table} where id = {id}"
    );
    db.client().await.query_one(&sql, &[]).await.unwrap().get(0)
}

async fn values(db: &TestDb, sql: &str) -> Vec<String> {
    db.client().await.query(sql, &[]).await.unwrap().iter().map(|row| row.get(0)).collect()
}

#[test]
fn a_digest_stands_for_one_list_only() {
    let of = |list: &[&str]| digest(&list.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert_eq!(of(&["ab", "c"]), of(&["ab", "c"]));
    let lists: [&[&str]; 7] = [
        &["ab", "c"],
        &["a", "bc"],
        &["abc"],
        &["c", "ab"],
        &["ab", "c", ""],
        &["", "ab", "c"],
        &[],
    ];
    let digests: HashSet<_> = lists.map(of).into();
    assert_eq!(digests.len(), lists.len());
}

#[test]
fn a_target_is_one_database_and_holds_no_secret() {
    let base = ConnConfig {
        host: "db".into(),
        port: 5432,
        database: "shop".into(),
        user: "ana".into(),
        password: Some("hidden".into()),
        ssl_mode: SslMode::Disable,
        ca_cert: None,
        read_only: false,
        default_schema: None,
        ssh: None,
    };
    let server = |host: &str, port, user: &str, password: &str| {
        let login = Login::Password(password.into());
        let (host, user) = (host.into(), user.into());
        SshServer { host, port, user, login, approved: None, through: None }
    };
    let behind = |servers: Vec<SshServer>| {
        let ssh = Some(Arc::new(SharedTunnel::new(way(servers))));
        ConnConfig { ssh, ..base.clone() }
    };
    let through =
        |host: &str, port, user: &str, password| behind(vec![server(host, port, user, password)]);
    let gate = || server("gate", 22, "ana", "hidden");
    let jump = |host: &str, port, user: &str| server(host, port, user, "hidden");
    let targets = [
        base.clone(),
        ConnConfig { host: "db2".into(), ..base.clone() },
        ConnConfig { port: 5433, ..base.clone() },
        ConnConfig { database: "shop2".into(), ..base.clone() },
        ConnConfig { user: "ben".into(), ..base.clone() },
        through("gate", 22, "ana", "hidden"),
        through("gate2", 22, "ana", "hidden"),
        through("gate", 23, "ana", "hidden"),
        through("gate", 22, "ben", "hidden"),
        // The same address can be another server from there.
        behind(vec![jump("jump", 22, "ana"), gate()]),
        behind(vec![jump("jump2", 22, "ana"), gate()]),
        behind(vec![jump("jump", 23, "ana"), gate()]),
        behind(vec![jump("jump", 22, "ben"), gate()]),
        behind(vec![gate(), jump("jump", 22, "ana")]),
        behind(vec![jump("jump", 22, "ana"), jump("jump2", 23, "ben"), gate()]),
        behind(vec![jump("jump2", 23, "ben"), jump("jump", 22, "ana"), gate()]),
    ];
    let digests: HashSet<_> = targets.iter().map(|config| digest(&config.target())).collect();
    assert_eq!(digests.len(), targets.len());

    assert_eq!(base.place(), "the database shop on db:5432 as the user ana");
    assert_eq!(
        targets[5].place(),
        "the database shop on db:5432 as the user ana, through ana@gate"
    );
    assert_eq!(
        targets[7].place(),
        "the database shop on db:5432 as the user ana, through ana@gate:23"
    );
    assert_eq!(
        targets[14].place(),
        "the database shop on db:5432 as the user ana, through ana@jump, then ben@jump2:23, then \
         ana@gate"
    );
    // Whoever reads that it is another place also reads what is different.
    let places: HashSet<_> = targets.iter().map(ConnConfig::place).collect();
    assert_eq!(places.len(), targets.len());
    let colons = [through("::1", 23, "ana", "").place(), through("::1:23", 22, "ana", "").place()];
    assert_ne!(colons[0], colons[1]);

    // A new password, or another way to encrypt, leads to the same place.
    let same = ConnConfig { password: None, ssl_mode: SslMode::Prefer, ..base.clone() };
    assert_eq!(same.target(), base.target());
    assert_eq!(through("gate", 22, "ana", "other").target(), targets[5].target());
    assert!(!format!("{:?}", targets.map(|config| config.target())).contains("hidden"));
}

#[tokio::test]
async fn sql_is_exact() {
    both(|db| async move {
        db.client()
            .await
            .batch_execute(
                r#"create table t(id int primary key, "na""me" text, n int,
                     auto int generated always as identity, twice int generated always as (n * 2) stored)"#,
            )
            .await
            .unwrap();
        let meta = meta(&db, "t").await;
        let seen = format!("123 {} (0,5) 9", meta.oid);
        let sql = |change: Value| edit_sql(&meta, &changes(json!([change]))).map(|mut s| s.statements.remove(0));
        assert_eq!(
            sql(update("7", &seen, json!({ "na\"me": "O'Brien" }))).unwrap(),
            r#"UPDATE "public"."t" SET "na""me" = 'O''Brien' WHERE "id" = '7' AND ctid = '(0,5)' AND xmin = '123'"#
        );
        assert_eq!(
            sql(update("7", &seen, json!({ "na\"me": null, "n": "1" }))).unwrap(),
            r#"UPDATE "public"."t" SET "na""me" = NULL, "n" = '1' WHERE "id" = '7' AND ctid = '(0,5)' AND xmin = '123'"#
        );
        assert_eq!(
            sql(json!({ "type": "insert", "values": { "id": "1", "na\"me": "a\\b" } })).unwrap(),
            r#"INSERT INTO "public"."t" ("id", "na""me") VALUES ('1', E'a\\b')"#
        );
        assert_eq!(
            sql(json!({ "type": "insert", "values": {} })).unwrap(),
            r#"INSERT INTO "public"."t" DEFAULT VALUES"#
        );
        assert_eq!(
            sql(json!({ "type": "delete", "key": ["7"], "xmin": seen })).unwrap(),
            r#"DELETE FROM "public"."t" WHERE "id" = '7' AND ctid = '(0,5)' AND xmin = '123'"#
        );
        for (column, set) in [("gone", json!({ "gone": "1" })), ("auto", json!({ "auto": "1" })),
            ("twice", json!({ "twice": "1" }))]
        {
            let error = sql(update("7", &seen, set)).unwrap_err();
            assert!(error.contains(column), "{error}");
        }
        assert!(sql(json!({ "type": "delete", "key": [], "xmin": seen })).is_err());
        assert!(sql(update("7", &seen, json!({}))).is_err());
        assert!(edit_sql(&meta, &[]).is_err());
    })
    .await;
}

#[tokio::test]
async fn table_queries_filter_and_sort() {
    both(|db| async move {
        db.client()
            .await
            .batch_execute(
                "create table t(id int primary key, a int); insert into t values (1, 5), (2, 1), (3, 9), (4, 1);
                 create view v as select * from t",
            )
            .await
            .unwrap();
        let s = db.session().await;
        let table = meta(&db, "t").await;
        let sort = |column: &str, descending| Some(Sort { column: column.into(), descending });
        let ids = async |filter: Option<&str>, sort: Option<Sort>| -> Vec<String> {
            let sql = select_sql(&table, true, filter, sort.as_ref()).unwrap();
            let out = collect(|out| s.browse(sql, 0, vec![], out)).await.ok();
            out.rows().iter().map(|row| row[0].as_str().unwrap().to_owned()).collect()
        };
        assert_eq!(ids(None, None).await, ["1", "2", "3", "4"]);
        assert_eq!(ids(None, sort("a", true)).await, ["3", "1", "2", "4"]);
        assert_eq!(ids(Some("a > 1 -- note"), sort("a", false)).await, ["1", "3"]);
        assert_eq!(ids(Some("  "), sort("id", true)).await, ["4", "3", "2", "1"]);
        assert!(select_sql(&table, true, None, sort("nope", true).as_ref()).is_err());

        // Postgres gives this name to a column that has none.
        let unnamed = r#"create table u(id int primary key, "?column?" int); insert into u values (1, 2), (2, 1)"#;
        db.client().await.batch_execute(unnamed).await.unwrap();
        let sql = select_sql(&meta(&db, "u").await, true, None, sort("?column?", false).as_ref());
        let out = collect(|out| s.browse(sql.unwrap(), 1, vec![], out)).await.ok();
        assert_eq!(out.rows()[0][0], "2");

        let attack = select_sql(&table, true, Some("true); drop table t; --"), None).unwrap();
        let out = collect(|out| s.browse(attack, 0, vec![], out)).await;
        assert_eq!(out.all("failed").len(), 1);
        assert_eq!(s.tx(), Tx::Auto);
        assert_eq!(values(&db, "select count(*)::text from t").await, ["4"]);

        let view = meta(&db, "v").await;
        let sql = select_sql(&view, false, None, None).unwrap();
        let out = collect(|out| s.browse(sql, 0, vec![], out)).await.ok();
        assert_eq!(out.one("columns")["columns"].as_array().unwrap().len(), 2);
    })
    .await;
}

const PEOPLE: &str =
    "create table t(id int primary key, name varchar(5) unique, n int check (n > 0));
    insert into t values (1, 'a', 1), (2, 'b', 2), (3, 'c', 3)";

#[tokio::test]
async fn apply_is_atomic() {
    both(|db| async move {
        db.client().await.batch_execute(PEOPLE).await.unwrap();
        let (s, table) = (db.session().await, meta(&db, "t").await);
        let [x1, x2] = [version(&db, "t", 1).await, version(&db, "t", 2).await];
        let bad = json!([
            update("1", &x1, json!({ "name": "z" })),
            update("2", &x2, json!({ "n": "-1" }))
        ]);
        match s.apply(&edit_sql(&table, &changes(bad)).unwrap()).await {
            Err(ApplyFail::Error { index: Some(1), error }) => {
                assert_eq!(error.sqlstate.as_deref(), Some("23514"));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(values(&db, "select name from t order by id").await, ["a", "b", "c"]);
        assert_eq!(s.tx(), Tx::Auto);

        let good = json!([
            update("1", &x1, json!({ "name": "z", "n": null })),
            { "type": "delete", "key": ["2"], "xmin": x2 },
            { "type": "insert", "values": { "id": "9", "name": "new" } },
        ]);
        s.apply(&edit_sql(&table, &changes(good)).unwrap()).await.unwrap();
        assert_eq!(values(&db, "select name from t order by id").await, ["z", "c", "new"]);
    })
    .await;
}

#[tokio::test]
async fn too_long_values_are_errors() {
    both(|db| async move {
        db.client().await.batch_execute(PEOPLE).await.unwrap();
        let (s, table) = (db.session().await, meta(&db, "t").await);
        let long = json!([update("1", &version(&db, "t", 1).await, json!({ "name": "too long" }))]);
        match s.apply(&edit_sql(&table, &changes(long)).unwrap()).await {
            Err(ApplyFail::Error { index: Some(0), error }) => {
                assert_eq!(error.sqlstate.as_deref(), Some("22001"));
            }
            other => panic!("{other:?}"),
        }
    })
    .await;
}

#[tokio::test]
async fn changed_and_deleted_rows_conflict() {
    both(|db| async move {
        db.client().await.batch_execute(PEOPLE).await.unwrap();
        let (s, table) = (db.session().await, meta(&db, "t").await);
        let mut seen = Vec::new();
        for id in 1..=3 {
            seen.push(version(&db, "t", id).await);
        }
        db.client().await.batch_execute("update t set n = 7 where id = 2").await.unwrap();
        db.client().await.batch_execute("delete from t where id = 3").await.unwrap();
        for id in [2, 3] {
            let edits = json!([
                update("1", &seen[0], json!({ "n": "100" })),
                update(&id.to_string(), &seen[id - 1], json!({ "n": "100" })),
            ]);
            let result = s.apply(&edit_sql(&table, &changes(edits)).unwrap()).await;
            assert!(matches!(result, Err(ApplyFail::Conflict { index: 1 })), "{result:?}");
        }
        assert_eq!(values(&db, "select n::text from t order by id").await, ["1", "7"]);
    })
    .await;
}

#[tokio::test]
async fn values_of_every_type_survive() {
    both(|db| async move {
        db.client()
            .await
            .batch_execute(
                "create type mood as enum ('ok', 'sad');
                 create table t(id int primary key, j jsonb, b bytea, a text[], z timestamptz, m mood,
                     n numeric, d double precision, s text);
                 insert into t(id) values (1)",
            )
            .await
            .unwrap();
        let (s, table) = (db.session().await, meta(&db, "t").await);
        let set = json!({
            "j": r#"{"a": "it's \\ \"quoted\""}"#, "b": "\\xdeadbeef", "a": r#"{"a,b",NULL,"c\"d"}"#,
            "z": "2026-12-21 10:11:12.123456+00", "m": "sad", "n": "12345678901234567890.123456789",
            "d": "0.1", "s": "é\n😀 'x' \\n",
        });
        let edits = json!([update("1", &version(&db, "t", 1).await, set.clone())]);
        s.apply(&edit_sql(&table, &changes(edits)).unwrap()).await.unwrap();
        let sql = select_sql(&table, true, None, None).unwrap();
        let out = collect(|out| s.browse(sql, 0, vec![], out)).await.ok();
        for (i, column) in table.columns.iter().enumerate().skip(1) {
            assert_eq!(out.rows()[0][i], set[&column.name], "{}", column.name);
        }
    })
    .await;
}

/// A paste writes the texts that Postgres gave for the values of another table.
#[tokio::test]
async fn a_row_of_every_type_can_be_written_into_another_table() {
    const TYPES: [(&str, &str); 37] = [
        ("int2", "-32768"),
        ("int8", "9223372036854775807"),
        ("numeric(30, 9)", "12345678901234567890.123456789"),
        ("float4", "1.17549435e-38"),
        ("float8", "0.1"),
        ("float8", "-Infinity"),
        ("money", "-1234.56"),
        ("bool", "true"),
        ("char(4)", "a"),
        ("varchar", " a "),
        ("bytea", r"\xdeadbeef00"),
        ("date", "0044-03-15 BC"),
        ("time", "10:11:12.123456"),
        ("timetz", "10:11:12+02"),
        ("timestamp", "infinity"),
        ("timestamptz", "2026-12-21 10:11:12.123456+05:30"),
        ("interval", "-1 year 2 days 03:04:05.6"),
        ("uuid", "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"),
        ("json", r#"{"a":  "it's \\ \"quoted\""}"#),
        ("jsonb", r#"{"a": [1, null, "\t"]}"#),
        ("xml", r#"<a b="c">d</a>"#),
        ("inet", "192.168.1.5/24"),
        ("cidr", "::1/128"),
        ("macaddr", "08:00:2b:01:02:03"),
        ("bit(3)", "101"),
        ("varbit", "10101"),
        ("point", "(1.5,-2)"),
        ("polygon", "((0,0),(1,1),(1,0))"),
        ("int4range", "[1,5)"),
        ("tsvector", "'a':1 'b c':2"),
        ("tsquery", "'a' & !'b'"),
        ("int[]", "{{1,2},{3,NULL}}"),
        ("text[]", r#"{"a,b",NULL,"c\"d","NULL",""}"#),
        ("mood", r#"so "so""#),
        ("pair", r#"(1,"a, ""b""")"#),
        ("positive", "3"),
        ("text", "\r\n \t\n \r \"\\N 😀 "),
    ];
    both(|db| async move {
        let client = db.client().await;
        let columns: Vec<String> =
            TYPES.iter().enumerate().map(|(i, (name, _))| format!("c{i} {name}")).collect();
        let columns = columns.join(", ");
        let values: Vec<String> =
            TYPES.iter().map(|(_, value)| format!("'{}'", value.replace('\'', "''"))).collect();
        let values = values.join(", ");
        client
            .batch_execute(&format!(
                r#"create type mood as enum ('ok', 'so "so"');
                   create type pair as (a int, b text);
                   create domain positive as int check (value > 0);
                   create table source(id int primary key, {columns});
                   create table target(like source including all);
                   insert into source values (1, {values});
                   insert into source(id) values (2)"#
            ))
            .await
            .unwrap();
        let s = db.session().await;
        let sql = select_sql(&meta(&db, "source").await, true, None, None).unwrap();
        let out = collect(|out| s.browse(sql, 0, vec![], out)).await.ok();
        let table = meta(&db, "target").await;
        let edits: Vec<Value> = out
            .rows()
            .iter()
            .map(|row| {
                let named = table.columns.iter().enumerate();
                let values = named.map(|(i, column)| (column.name.clone(), row[i].clone()));
                json!({ "type": "insert", "values": values.collect::<serde_json::Map<_, _>>() })
            })
            .collect();
        s.apply(&edit_sql(&table, &changes(json!(edits))).unwrap()).await.unwrap();
        let other = "select coalesce(s::text, '') || ' ' || coalesce(t::text, '')
            from source s full join target t using (id) where s::text is distinct from t::text";
        assert_eq!(self::values(&db, other).await, [""; 0]);
        let count = "select count(*)::text from target where c0 is null or c36 like '%\\N%'";
        assert_eq!(self::values(&db, count).await, ["2"]);
    })
    .await;
}

#[tokio::test]
async fn partitioned_tables_can_be_edited() {
    both(|db| async move {
        db.client()
            .await
            .batch_execute(
                "create table t(id int primary key, n int) partition by range (id);
                 create table t1 partition of t for values from (0) to (10);
                 create table t2 partition of t for values from (10) to (20);
                 insert into t values (1, 1), (11, 11)",
            )
            .await
            .unwrap();
        let (s, table) = (db.session().await, meta(&db, "t").await);
        assert_eq!(not_editable(&table, false), None);
        let sql = select_sql(&table, true, None, None).unwrap();
        let out = collect(|out| s.browse(sql, 0, vec![], out)).await.ok();
        let seen = |row: usize| out.rows()[row][2].as_str().unwrap().to_owned();
        let edits = json!([
            // This moves the row to the other partition.
            update("1", &seen(0), json!({ "id": "12" })),
            update("11", &seen(1), json!({ "n": "5" })),
        ]);
        s.apply(&edit_sql(&table, &changes(edits)).unwrap()).await.unwrap();
        assert_eq!(values(&db, "select id || ':' || n from t order by id").await, ["11:5", "12:1"]);
    })
    .await;
}

/// A table with a key, one that inherits from it and has the key twice itself, and one below that.
const FAMILY: &str = r#"create table t(id int primary key, a text, b text);
    create table heir() inherits (t); create schema "o'dd"; create table "o'dd"."the ""last" () inherits (heir);"#;
/// Each row holds its own name in `a`.
const TWINS: [&str; 5] = [
    "insert into t values (1, 'top', '')",
    "insert into heir values (1, 'heir', '')",
    "insert into heir values (1, 'again', '')",
    r#"insert into "o'dd"."the ""last" values (1, 'last', '')"#,
    "insert into t values (2, 'other', '')",
];

/// Reads a table as its tab does. Returns the version of the row that has this name in `a`.
async fn versions(s: &Session, table: &TableMeta) -> impl Fn(&str) -> String + use<> {
    let sql = select_sql(table, true, None, None).unwrap();
    let rows = collect(|out| s.browse(sql, 1, vec![], out))
        .await
        .ok()
        .rows()
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
    move |name| {
        let row = rows.iter().find(|row| row[1] == name).unwrap();
        row.as_array().unwrap().last().unwrap().as_str().unwrap().to_owned()
    }
}

#[tokio::test]
async fn rows_with_the_same_key_are_told_apart() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(FAMILY).await.unwrap();
        let (s, table) = (db.session().await, meta(&db, "t").await);
        let update = |version: String, set: Value| update("1", &version, set);
        let delete = |version: String| json!({ "type": "delete", "key": ["1"], "xmin": version });
        // Rows written together share their `xmin`.
        for together in [true, false] {
            let mut left = Vec::new();
            for case in 0..5 {
                client.batch_execute("truncate t").await.unwrap();
                if together {
                    client.batch_execute(&TWINS.join(";")).await.unwrap();
                } else {
                    for sql in TWINS {
                        client.batch_execute(sql).await.unwrap();
                    }
                }
                let of = versions(&s, &table).await;
                let edits = match case {
                    0 => json!([
                        update(of("top"), json!({ "a": "TOP" })),
                        update(of("heir"), json!({ "b": "HEIR" })),
                    ]),
                    1 => json!([
                        update(of("again"), json!({ "b": "AGAIN" })),
                        update(of("last"), json!({ "b": "LAST" })),
                        update(of("top"), json!({ "b": "TOP" })),
                    ]),
                    2 => json!([delete(of("top")), delete(of("heir"))]),
                    3 => json!([delete(of("again")), update(of("heir"), json!({ "b": "HEIR" }))]),
                    _ => json!([delete(of("heir")), update(of("top"), json!({ "id": "3" }))]),
                };
                let result = s.apply(&edit_sql(&table, &changes(edits)).unwrap()).await;
                assert!(result.is_ok(), "{case}, {together}: {result:?}");
                let rows =
                    "select concat_ws(' ', id, a, nullif(b, '')) from t order by a collate \"C\"";
                left.push(values(&db, rows).await);
            }
            assert_eq!(left[0], ["1 TOP", "1 again", "1 heir HEIR", "1 last", "2 other"]);
            assert_eq!(left[1], ["1 again AGAIN", "1 heir", "1 last LAST", "2 other", "1 top TOP"]);
            assert_eq!(left[2], ["1 again", "1 last", "2 other"]);
            assert_eq!(left[3], ["1 heir HEIR", "1 last", "2 other", "1 top"]);
            assert_eq!(left[4], ["1 again", "1 last", "2 other", "3 top"]);
        }
    })
    .await;
}

#[tokio::test]
async fn a_row_with_a_twin_conflicts_once_it_was_changed() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(FAMILY).await.unwrap();
        client.batch_execute(&TWINS.join(";")).await.unwrap();
        let (s, table) = (db.session().await, meta(&db, "t").await);
        let of = versions(&s, &table).await;
        client.batch_execute("update only heir set b = 'theirs' where a = 'heir'").await.unwrap();
        let edits = json!([
            update("1", &of("top"), json!({ "b": "mine" })),
            update("1", &of("heir"), json!({ "b": "mine" })),
        ]);
        let result = s.apply(&edit_sql(&table, &changes(edits)).unwrap()).await;
        assert!(matches!(result, Err(ApplyFail::Conflict { index: 1 })), "{result:?}");
        assert_eq!(values(&db, "select a from t where b = 'mine'").await, [""; 0]);
    })
    .await;
}

#[tokio::test]
async fn a_statement_names_the_table_of_a_row_where_there_are_several() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(FAMILY).await.unwrap();
        client.batch_execute(&TWINS.join(";")).await.unwrap();
        let s = db.session().await;
        let mut table = meta(&db, "t").await;
        let of = versions(&s, &table).await;
        let sql = |table: &TableMeta, version: &str| {
            edit_sql(table, &changes(json!([update("1", version, json!({ "b": "x" }))])))
                .map(|mut script| script.statements.remove(0))
        };
        let xmin = values(&db, "select xmin::text from t where id = 2").await.remove(0);
        let row = |name: &str| format!("(select ctid::text from t where a = '{name}')");
        let [top, last] = [row("top"), row("last")];
        let places = values(&db, &format!("select unnest(array[{top}, {last}])")).await;
        assert_eq!(
            sql(&table, &of("top")).unwrap(),
            format!(
                r#"UPDATE "public"."t" SET "b" = 'x' WHERE "id" = '1' AND tableoid = '"public"."t"'::regclass AND ctid = '{}' AND xmin = '{xmin}'"#,
                places[0]
            )
        );
        assert_eq!(
            sql(&table, &of("last")).unwrap(),
            format!(
                r#"UPDATE "public"."t" SET "b" = 'x' WHERE "id" = '1' AND tableoid = '"o''dd"."the ""last"'::regclass AND ctid = '{}' AND xmin = '{xmin}'"#,
                places[1]
            )
        );
        let read = select_sql(&table, true, None, None).unwrap();
        assert!(read.ends_with(r#" ORDER BY "id", tableoid"#), "{read}");
        // A table that the user may not name is found by its number.
        let oid = values(&db, "select tableoid::text from t where a = 'last'").await.remove(0);
        table.holders.remove(&oid.parse().unwrap()).unwrap();
        let numbered = sql(&table, &of("last")).unwrap();
        assert!(numbered.contains(&format!("AND tableoid = '{oid}' AND")), "{numbered}");
        s.apply(&EditSql { statements: vec![numbered], rewritten: None }).await.unwrap();
        assert_eq!(values(&db, "select a from t where b = 'x'").await, ["last"]);

        // A table on its own has one place only, and so has a partition.
        client
            .batch_execute(
                "create table single(like t including all); create table parts(like t including all) partition by list (id);
                 create table part partition of parts default",
            )
            .await
            .unwrap();
        let read = |name: &str, order: &str| {
            format!(
                r#"SELECT "id", "a", "b", xmin::text || ' ' || tableoid || ' ' || ctid || ' ' || coalesce(pg_catalog.pg_relation_filenode(tableoid), 0) AS xmin FROM "public"."{name}" ORDER BY {order}"#
            )
        };
        let [single, parts, part] =
            [meta(&db, "single").await, meta(&db, "parts").await, meta(&db, "part").await];
        for table in [&single, &part] {
            assert_eq!(select_sql(table, true, None, None).unwrap(), read(&table.name, r#""id""#));
            let sql = sql(table, &format!("7 {} (0,1) 9", table.oid)).unwrap();
            assert!(sql.ends_with(r#"WHERE "id" = '1' AND ctid = '(0,1)' AND xmin = '7'"#), "{sql}");
        }
        assert_eq!(select_sql(&parts, true, None, None).unwrap(), read("parts", r#""id""#));
        let seen = format!("7 {} (0,1) 9", part.oid);
        let whole = r#"WHERE "id" = '1' AND tableoid = '"public"."part"'::regclass AND ctid = '(0,1)' AND xmin = '7'"#;
        assert!(sql(&parts, &seen).unwrap().ends_with(whole));

        // The rows were read before another table inherited from this one.
        let seen = format!("7 {} (0,1) 9", single.oid);
        client.batch_execute("create table later() inherits (single)").await.unwrap();
        let sql = sql(&meta(&db, "single").await, &seen).unwrap();
        assert!(sql.contains(r#"AND tableoid = '"public"."single"'::regclass AND"#), "{sql}");
        for old in ["7", "7 1", "", "7 1 (0,1)", "7 x (0,1) 9", "7 1 (0,1) x"] {
            let edits = changes(json!([update("1", old, json!({ "b": "x" }))]));
            assert!(edit_sql(&single, &edits).unwrap_err().contains("Reload the page"), "{old}");
        }
    })
    .await;
}

/// A change can move another row that was not written yet. Its version is then not the one that was read.
#[tokio::test]
async fn a_row_that_an_earlier_change_moved_is_not_written() {
    let function = "create or replace function move() returns trigger language plpgsql as
        $$ begin update t set b = 'moved' where id = 2; return null; end $$";
    let movers = [
        format!("{function}; create trigger m after update on t for each row when (new.id = 1) execute function move()"),
        format!("{function}; create table noted(id int); create trigger m after insert on noted for each row execute function move();
            create rule m as on update to t where old.id = 1 do also insert into noted values (old.id)"),
    ];
    both(move |db| async move {
        let client = db.client().await;
        for mover in movers {
            client
                .batch_execute(&format!(
                    "drop table if exists t; create table t(id int primary key, a text, b text);
                     insert into t select g, 'old', 'old' from generate_series(1, 3) g; {mover}"
                ))
                .await
                .unwrap();
            let (s, table) = (db.session().await, meta(&db, "t").await);
            let seen = [version(&db, "t", 1).await, version(&db, "t", 2).await];
            let edits = json!([
                update("1", &seen[0], json!({ "a": "new" })),
                update("2", &seen[1], json!({ "a": "new" })),
            ]);
            let result = s.apply(&edit_sql(&table, &changes(edits)).unwrap()).await;
            assert!(matches!(result, Err(ApplyFail::Conflict { index: 1 })), "{result:?}");
            let left = "select concat(id, a, b) from t order by id";
            assert_eq!(values(&db, left).await, ["1oldold", "2oldold", "3oldold"]);

            // In the other order nothing stands in the way.
            let edits = json!([
                update("2", &seen[1], json!({ "a": "new" })),
                update("1", &seen[0], json!({ "a": "new" })),
            ]);
            s.apply(&edit_sql(&table, &changes(edits)).unwrap()).await.unwrap();
            assert_eq!(values(&db, left).await, ["1newold", "2newmoved", "3oldold"]);
        }
    })
    .await;
}

/// The row is still there as it was read, and only the change to it did not happen.
#[tokio::test]
async fn a_row_that_a_trigger_skips_is_not_said_to_be_misread() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(PEOPLE).await.unwrap();
        client
            .batch_execute(
                "create function skip() returns trigger language plpgsql as $$ begin return null; end $$;
                 create trigger s before update on t for each row execute function skip()",
            )
            .await
            .unwrap();
        let (app, id) = connected(&db).await;
        let change = update("1", &version(&db, "t", 1).await, json!({ "name": "mine" }));
        let mut edits =
            json!({ "connectionId": id, "schema": "public", "table": "t", "changes": [change] });
        let review = app.post("/api/tabs/t/edits/preview", edits.clone()).await.ok().json();
        edits["digest"] = review["digest"].clone();
        let refused = app.post("/api/tabs/t/edits/apply", edits).await;
        assert_eq!(refused.json()["error"]["code"], "row_conflict");
    })
    .await;
}

/// Postgres uses a place again once nobody can see the row that was there.
#[tokio::test]
async fn a_changed_row_that_is_back_in_its_place_conflicts() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(id int primary key, name text unique)").await.unwrap();
        client.batch_execute("insert into t values (1, 'read')").await.unwrap();
        let (s, table) = (db.session().await, meta(&db, "t").await);
        let seen = version(&db, "t", 1).await;
        let place = "select ctid::text from t";
        let before = values(&db, place).await;
        for i in 0.. {
            client.batch_execute(&format!("update t set name = 'theirs {i}'")).await.unwrap();
            client.batch_execute("vacuum t").await.unwrap();
            if values(&db, place).await == before {
                break;
            }
            assert!(i < 50, "it did not come back");
        }
        let edits = json!([update("1", &seen, json!({ "name": "mine" }))]);
        let result = s.apply(&edit_sql(&table, &changes(edits)).unwrap()).await;
        assert!(matches!(result, Err(ApplyFail::Conflict { index: 0 })), "{result:?}");
        assert!(values(&db, "select name from t").await[0].starts_with("theirs"));
    })
    .await;
}

/// `CLUSTER` keeps `xmin`, as `VACUUM FULL` does, and here it puts another row into the place that was read.
#[tokio::test]
async fn a_row_that_was_moved_is_not_taken_for_the_one_in_its_place() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(PEOPLE).await.unwrap();
        let (app, id) = connected(&db).await;
        let table = json!({ "connectionId": id, "schema": "public", "table": "t" });
        let row = version(&db, "t", 1).await;
        client
            .batch_execute("create index back on t(id desc); cluster t using back")
            .await
            .unwrap();
        let [xmin, _, ctid, _] = row.split(' ').collect::<Vec<_>>()[..] else { panic!("{row}") };
        let there = format!("select id::text from t where xmin = '{xmin}' and ctid = '{ctid}'");
        assert_eq!(values(&db, &there).await, ["3"]);
        for change in [
            update("1", &row, json!({ "name": "mine" })),
            json!({ "type": "delete", "key": ["1"], "xmin": row }),
        ] {
            let mut edits = table.clone();
            edits["changes"] = json!([change]);
            let review = app.post("/api/tabs/t/edits/preview", edits.clone()).await.ok().json();
            edits["digest"] = review["digest"].clone();
            let refused = app.post("/api/tabs/t/edits/apply", edits).await;
            assert_eq!(refused.json()["error"]["code"], "row_conflict");
            assert!(refused.json()["error"]["message"].as_str().unwrap().contains("moved"));
        }
        assert_eq!(values(&db, "select name from t order by id").await, ["a", "b", "c"]);
    })
    .await;
}

#[tokio::test]
async fn rows_of_a_table_in_a_closed_schema_can_be_edited() {
    both(|db| async move {
        let client = db.client().await;
        let role = format!("r_{}", db.config.database);
        client.batch_execute(FAMILY).await.unwrap();
        client.batch_execute(&TWINS.join(";")).await.unwrap();
        client
            .batch_execute(&format!(
                "create role {role} login password 'test'; grant select, update on t to {role}"
            ))
            .await
            .unwrap();
        let config =
            ConnConfig { user: role.clone(), password: Some("test".into()), ..db.config.clone() };
        let catalog = catalog::open(&config).await.unwrap();
        let table = catalog::table_meta(&catalog, "public", "t").await.unwrap();
        let s = Session::open(&config).await.unwrap();
        let of = versions(&s, &table).await;
        let edits = json!([
            update("1", &of("last"), json!({ "b": "mine" })),
            update("1", &of("heir"), json!({ "b": "mine" })),
        ]);
        s.apply(&edit_sql(&table, &changes(edits)).unwrap()).await.unwrap();
        let mine = values(&db, "select a from t where b = 'mine' order by a").await;
        assert_eq!(mine, ["heir", "last"]);
        drop((s, catalog));
        client.batch_execute(&format!("drop owned by {role}; drop role {role}")).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn reasons_for_being_read_only() {
    both(|db| async move {
        db.client()
            .await
            .batch_execute(
                "create table keyed(id int primary key); create table bare(id int);
                 create view v as select 1 id; create extension file_fdw;
                 create server files foreign data wrapper file_fdw;
                 create foreign table f(id int) server files options (filename '/dev/null')",
            )
            .await
            .unwrap();
        let reason =
            async |table: &str, read_only| not_editable(&meta(&db, table).await, read_only);
        assert_eq!(reason("keyed", false).await, None);
        assert!(reason("keyed", true).await.unwrap().contains("read-only"));
        assert!(reason("bare", false).await.unwrap().contains("primary key"));
        assert!(reason("v", false).await.unwrap().contains("view"));
        assert!(reason("f", false).await.unwrap().contains("foreign table"));
    })
    .await;
}

#[tokio::test]
async fn an_open_transaction_refuses_edits() {
    both(|db| async move {
        db.client().await.batch_execute(PEOPLE).await.unwrap();
        let (s, table) = (db.session().await, meta(&db, "t").await);
        common::run(&s, "begin").await.ok();
        let edits = json!([update("1", &version(&db, "t", 1).await, json!({ "n": "5" }))]);
        let result = s.apply(&edit_sql(&table, &changes(edits)).unwrap()).await;
        assert!(matches!(result, Err(ApplyFail::Error { .. })));
        assert_eq!(s.tx(), Tx::Open);
    })
    .await;
}

#[tokio::test]
async fn a_table_is_read_without_a_sort_by_a_column_that_is_gone() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute("create table t(id int primary key, a int); insert into t values (1, 5), (2, 9)")
            .await
            .unwrap();
        let app = App::new().login().await;
        let c = &db.config;
        let form = json!({
            "name": "shop", "host": c.host, "port": c.port, "database": c.database, "user": c.user,
            "password": db.password(), "sslMode": "disable", "caCert": null, "readOnly": false, "color": null,
        });
        let id = app.post("/api/connections", form).await.ok().json()["id"].clone();
        let mut open = json!({ "connectionId": id, "schema": "public", "table": "t", "filter": null,
            "sort": { "column": "a", "descending": true } });
        let out = app.post("/api/tabs/t/table", open.clone()).await.ok().lines().ok();
        assert_eq!(out.rows()[0][0], "2");

        client.batch_execute("alter table t rename a to b").await.unwrap();
        let out = app.post("/api/tabs/t/table", open.clone()).await.ok().lines().ok();
        let columns = out.0[0]["meta"]["columns"].as_array().unwrap();
        assert_eq!(columns.iter().map(|c| &c["name"]).collect::<Vec<_>>(), ["id", "b"]);
        assert_eq!(out.rows().iter().map(|row| &row[0]).collect::<Vec<_>>(), ["1", "2"]);

        // A filter by it cannot be left out, because other rows would come.
        open["filter"] = json!("a > 5");
        let out = app.post("/api/tabs/t/table", open).await.ok().lines();
        assert_eq!(out.one("failed")["error"]["sqlstate"], "42703");
    })
    .await;
}

#[tokio::test]
async fn tables_are_edited_over_http() {
    both(|db| async move {
        db.client().await.batch_execute(PEOPLE).await.unwrap();
        let app = App::new().login().await;
        let c = &db.config;
        let mut form = json!({
            "name": "shop", "host": c.host, "port": c.port, "database": c.database, "user": c.user,
            "password": db.password(), "sslMode": "disable", "caCert": null, "readOnly": false, "color": null,
        });
        let id = app.post("/api/connections", form.clone()).await.ok().json()["id"].clone();
        let open = json!({ "connectionId": id, "schema": "public", "table": "t", "filter": null,
            "sort": { "column": "n", "descending": true } });
        let out = app.post("/api/tabs/t/table", open.clone()).await.ok().lines().ok();
        assert_eq!(out.0[0]["type"], "table");
        assert_eq!((&out.0[0]["editable"], &out.0[0]["reason"]), (&json!(true), &json!(null)));
        assert_eq!(out.0[0]["meta"]["primaryKey"], json!(["id"]));
        let row = out.rows()[0].clone();
        assert_eq!(row[0], "3");

        let edits = |n: &str| {
            let change = update("3", row[3].as_str().unwrap(), json!({ "n": n }));
            json!({ "connectionId": id, "schema": "public", "table": "t", "changes": [change] })
        };
        let reviewed = async |edits: Value| {
            let review = app.post("/api/tabs/t/edits/preview", edits).await.ok().json();
            review["digest"].clone()
        };
        let mut apply = edits("9");
        let refused = app.post("/api/tabs/t/edits/apply", apply.clone()).await;
        assert_eq!(refused.json()["error"]["code"], "sql_changed");
        apply["digest"] = reviewed(edits("8")).await;
        let refused = app.post("/api/tabs/t/edits/apply", apply.clone()).await;
        assert_eq!((refused.status.as_u16(), &refused.json()["error"]["code"]), (409, &json!("sql_changed")));
        apply["changes"] = edits("8")["changes"].clone();
        app.post("/api/tabs/t/edits/apply", apply.clone()).await.ok();
        assert_eq!(values(&db, "select n::text from t where id = 3").await, ["8"]);

        let again = app.post("/api/tabs/t/edits/apply", apply.clone()).await;
        assert_eq!(again.status, 409);
        assert_eq!(again.json()["error"]["code"], "row_conflict");
        assert_eq!(again.json()["index"], 0);

        let mut bad = edits("0");
        bad["changes"][0]["xmin"] = json!(version(&db, "t", 3).await);
        bad["digest"] = reviewed(bad.clone()).await;
        let failed = app.post("/api/tabs/t/edits/apply", bad).await;
        assert_eq!((failed.status.as_u16(), &failed.json()["index"]), (422, &json!(0)));
        assert_eq!(failed.json()["error"]["pg"]["sqlstate"], "23514");

        // Browsing is not something the user typed, so it stays out of the history.
        let history = app.get(&format!("/api/history?connectionId={}", id.as_str().unwrap())).await;
        assert_eq!(history.json(), json!([]));

        form["readOnly"] = json!(true);
        let id = app.post("/api/connections", form).await.ok().json()["id"].clone();
        let mut open = open;
        open["connectionId"] = id;
        let out = app.post("/api/tabs/u/table", open).await.ok().lines().ok();
        assert_eq!(out.0[0]["editable"], false);
        assert_eq!(out.rows()[0].as_array().unwrap().len(), 3);
    })
    .await;
}

/// How a session is set up, and what fills `t(k, a)`: a key, and the name of the row.
const SETTINGS: [(&str, &str, &str); 4] = [
    (
        "extra_float_digits = 0",
        "float8",
        "values (0.3::float8, 'first'), (0.30000000000000004, 'second')",
    ),
    ("timezone = 'Asia/Kolkata'", "timestamptz", HALF_HOURS),
    ("timezone = 'Asia/Shanghai'", "timestamptz", HALF_HOURS),
    ("timezone = 'America/New_York'", "timestamptz", HALF_HOURS),
];

/// In New York, the first hours have the hour that comes twice.
const HALF_HOURS: &str = "select '2026-11-01 04:00+00'::timestamptz + g * interval '30 minutes', g
    from generate_series(0, 40) g";

/// All rows were written together, so they share their `xmin`. The text of a key can stand for another
/// value than the one it was written from.
#[tokio::test]
async fn a_change_reaches_the_row_that_was_shown_or_none() {
    both(|db| async move {
        let client = db.client().await;
        let name = &db.config.database;
        client
            .batch_execute(&format!("alter database \"{name}\" set datestyle = 'SQL, DMY'"))
            .await
            .unwrap();
        let (mut wrong, mut misread) = (Vec::new(), Vec::new());
        for (setting, type_name, rows) in SETTINGS {
            let mut refused = 0;
            client
                .batch_execute(&format!(
                    "alter database \"{name}\" set {setting}; drop table if exists t;
                     create table t(k {type_name} primary key, a text, b text); insert into t {rows}"
                ))
                .await
                .unwrap();
            // The settings are read when a connection begins.
            let app = App::new().login().await;
            let id = app.post("/api/connections", form(&db)).await.ok().json()["id"].clone();
            let table = json!({ "connectionId": id, "schema": "public", "table": "t" });
            let count: usize = values(&db, "select count(*)::text from t").await[0].parse().unwrap();
            for place in 0..count {
                client.batch_execute(&format!("truncate t; insert into t {rows}")).await.unwrap();
                let out = app.post("/api/tabs/t/table", table.clone()).await.ok().lines().ok();
                let row = out.rows()[place];
                let mut edits = table.clone();
                edits["changes"] = json!([{ "type": "update", "key": [row[0]], "xmin": row[3],
                    "set": { "b": "mine" } }]);
                let review = app.post("/api/tabs/t/edits/preview", edits.clone()).await.ok().json();
                edits["digest"] = review["digest"].clone();
                let applied = app.post("/api/tabs/t/edits/apply", edits).await;
                let reached = values(&db, "select a from t where b = 'mine'").await;
                let expected: &[&str] =
                    if applied.status == 204 { &[row[1].as_str().unwrap()] } else { &[] };
                // Nobody else has changed anything here.
                if applied.status != 204 {
                    let answer = applied.json();
                    let told = (&answer["error"]["code"], &answer["index"]);
                    assert_eq!(told, (&json!("key_misread"), &json!(0)), "{setting}: {row}");
                    refused += 1;
                }
                if reached != expected {
                    wrong.push(format!("{setting}: {} {} reached {reached:?}", row[1], row[0]));
                }
            }
            misread.push(refused);
        }
        assert!(wrong.is_empty(), "{} rows: {:#?}", wrong.len(), wrong.iter().step_by(12).collect::<Vec<_>>());
        // Newer versions read an abbreviation in the time zone of the session first.
        assert_eq!(misread, if db.version == 15 { [1, 41, 41, 0] } else { [1, 0, 0, 0] });
    })
    .await;
}

/// Opens the table `t`, changes `b` of some rows after `meanwhile`, and tells how that ended: the code of
/// the error and which change is at fault. Deletes the rows that have a minus before their name.
async fn change_after(db: &TestDb, rows: &[&str], meanwhile: &str) -> Option<(String, Value)> {
    // The settings are read when a connection begins.
    let (app, id) = connected(db).await;
    let mut edits = json!({ "connectionId": id, "schema": "public", "table": "t" });
    let out = app.post("/api/tabs/t/table", edits.clone()).await.ok().lines().ok();
    let columns = out.0[0]["meta"]["columns"].as_array().unwrap();
    let place = |name: &str| columns.iter().position(|column| column["name"] == name).unwrap();
    let key: Vec<usize> = out.0[0]["meta"]["primaryKey"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| place(name.as_str().unwrap()))
        .collect();
    let change = |name: &&str| {
        let deleted = name.strip_prefix('-');
        let of = |row: &&&Value| row[place("a")] == *deleted.unwrap_or(name);
        let rows = out.rows();
        let row = rows.iter().find(of).unwrap();
        let key: Vec<_> = key.iter().map(|place| &row[*place]).collect();
        let kind = if deleted.is_some() { "delete" } else { "update" };
        json!({ "type": kind, "key": key, "xmin": row[columns.len()], "set": { "b": "mine" } })
    };
    edits["changes"] = rows.iter().map(change).collect();
    let review = app.post("/api/tabs/t/edits/preview", edits.clone()).await.ok().json();
    edits["digest"] = review["digest"].clone();
    for statement in meanwhile.split("; ").filter(|statement| !statement.is_empty()) {
        db.client().await.batch_execute(statement).await.unwrap();
    }
    let applied = app.post("/api/tabs/t/edits/apply", edits).await;
    if applied.status == 204 {
        return None;
    }
    let answer = applied.json();
    Some((answer["error"]["code"].as_str().unwrap().to_owned(), answer["index"].clone()))
}

/// Both keys look the same, and the rows were written together.
const LOOK_ALIKE: &str = "create table t(k float8 primary key, a text, b text);
    insert into t values (0.1, 'gone'), (0.30000000000000004, 'second'), (0.3, 'first')";

async fn round_floats(db: &TestDb) {
    let sql = format!("alter database \"{}\" set extra_float_digits = 0", db.config.database);
    db.client().await.batch_execute(&sql).await.unwrap();
}

/// A row that looks the same can get the place of the one that was read.
#[tokio::test]
async fn a_table_that_was_written_anew_refuses_changes() {
    both(|db| async move {
        round_floats(&db).await;
        let client = db.client().await;
        for meanwhile in [
            "delete from t where a = 'gone'; vacuum full t",
            "create index back on t(k desc); cluster t using back",
            "delete from t where a = 'gone'; alter table t alter b type varchar(9)",
            "delete from t where a = 'gone'; alter table t set unlogged",
            "truncate t; insert into t values (0.1, 'gone'), (0.3, 'first')",
            // The row was there, and is gone. Nothing may be said about another one in its place.
            "delete from t where a <> 'first'; vacuum full t",
            "delete from t where a <> 'second'; vacuum full t",
        ] {
            for row in ["first", "second"] {
                client.batch_execute("drop table if exists t").await.unwrap();
                client.batch_execute(LOOK_ALIKE).await.unwrap();
                let end = change_after(&db, &[row], meanwhile).await;
                assert_eq!(end, Some(("row_conflict".into(), json!(0))), "{row}: {meanwhile}");
                let reached = values(&db, "select a from t where b is not null").await;
                assert_eq!(reached, [""; 0], "{row}: {meanwhile}");
            }
        }
    })
    .await;
}

/// The row may be in another table, and only that one counts.
#[tokio::test]
async fn only_the_table_that_holds_the_row_must_not_be_written_anew() {
    both(|db| async move {
        let client = db.client().await;
        for (tables, other) in [
            (
                "create table t(id int primary key, a text, b text) partition by range (id);
                 create table low partition of t for values from (0) to (10);
                 create table high partition of t for values from (10) to (20)",
                "low",
            ),
            (
                "create table t(id int primary key, a text, b text); create table high() inherits (t);
                 create table low() inherits (t)",
                "low",
            ),
        ] {
            for (rewritten, expected) in
                [(other, None), ("high", Some(("row_conflict".to_owned(), json!(1))))]
            {
                client.batch_execute("drop table if exists t cascade").await.unwrap();
                client.batch_execute(tables).await.unwrap();
                let rows = "insert into high values (11, 'x'), (12, 'y'), (13, 'z')";
                client.batch_execute(rows).await.unwrap();
                client.batch_execute("insert into low values (1, 'low'), (2, 'low too')").await.unwrap();
                // The rows keep their places, so each statement finds its row.
                let changed: &[&str] =
                    if rewritten == "low" { &["y", "x"] } else { &["low", "y", "x"] };
                let end = change_after(&db, changed, &format!("vacuum full {rewritten}")).await;
                assert_eq!(end, expected, "{rewritten}: {tables}");
                let reached = values(&db, "select a from t where b = 'mine' order by id").await;
                let expected: &[&str] = if expected.is_none() { &["x", "y"] } else { &[] };
                assert_eq!(reached, expected, "{rewritten}: {tables}");
            }
        }

        // Of several, the first change is told.
        for changed in [["-low", "y"], ["-y", "low"]] {
            let end = change_after(&db, &changed, "vacuum full low; vacuum full high").await;
            assert_eq!(end, Some(("row_conflict".into(), json!(0))), "{changed:?}");
        }

        // Applying itself empties the table of an earlier change.
        client.batch_execute("drop table t cascade").await.unwrap();
        client
            .batch_execute(
                "create table t(id int primary key, a text, b text) partition by range (id);
                 create table low partition of t for values from (0) to (10);
                 create table high partition of t for values from (10) to (20);
                 insert into t values (1, 'x'), (11, 'y');
                 create function empty() returns trigger language plpgsql as
                 $$ begin truncate low; return new; end $$;
                 create trigger e before update on high for each row execute function empty()",
            )
            .await
            .unwrap();
        let end = change_after(&db, &["x", "y"], "").await;
        assert_eq!(end, Some(("row_conflict".into(), json!(0))));
        assert_eq!(values(&db, "select a from t where b is null order by id").await, ["x", "y"]);
    })
    .await;
}

#[tokio::test]
async fn a_role_that_may_change_one_column_can_apply() {
    both(|mut db| async move {
        let admin = db.clone();
        let role = format!("narrow_{}", common::word());
        let client = admin.client().await;
        client
            .batch_execute(&format!(
                "create role {role} login password 'test';
                 create table t(id int primary key, a text, b text); insert into t values (1, 'x');
                 grant select, update (b) on t to {role}"
            ))
            .await
            .unwrap();
        db.config.user = role.clone();
        db.config.password = Some("test".into());
        let (app, id) = connected(&db).await;
        let change = update("1", &version(&admin, "t", 1).await, json!({ "b": "mine" }));
        let mut edits =
            json!({ "connectionId": id, "schema": "public", "table": "t", "changes": [change] });
        let review = app.post("/api/tabs/t/edits/preview", edits.clone()).await.ok().json();
        edits["digest"] = review["digest"].clone();
        app.post("/api/tabs/t/edits/apply", edits).await.ok();
        assert_eq!(values(&admin, "select b from t").await, ["mine"]);
        client.batch_execute(&format!("drop owned by {role}; drop role {role}")).await.unwrap();
    })
    .await;
}

/// Nothing tells whether such a row is still the same: it has no `xmin`, and its table is elsewhere.
#[tokio::test]
async fn rows_in_a_foreign_table_are_not_changed() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(&format!(
                "create extension postgres_fdw;
                 create server far foreign data wrapper postgres_fdw
                     options (host '127.0.0.1', port '5432', dbname '{}');
                 create user mapping for current_user server far
                     options (user 'postgres', password '{}');
                 create table there(id int, a text); insert into there values (2, 'far');
                 create table t(id int primary key, a text); insert into t values (1, 'near');
                 create foreign table f() inherits (t) server far options (table_name 'there')",
                db.config.database,
                db.password()
            ))
            .await
            .unwrap();
        let (app, id) = connected(&db).await;
        let mut edits = json!({ "connectionId": id, "schema": "public", "table": "t" });
        let out = app.post("/api/tabs/t/table", edits.clone()).await.ok().lines().ok();
        for row in out.rows() {
            let change =
                update(row[0].as_str().unwrap(), row[2].as_str().unwrap(), json!({ "a": "mine" }));
            edits["changes"] = json!([change]);
            let review = app.post("/api/tabs/t/edits/preview", edits.clone()).await;
            if row[1] == "near" {
                review.ok();
                continue;
            }
            let error = review.json()["error"]["message"].clone();
            assert!(error.as_str().unwrap().contains("in a foreign table"), "{error}");
        }
    })
    .await;
}

/// What is shown is not always what a cast to text gives: `t` for a bool, and blanks after a `char(5)`.
const OTHER_KEYS: [(&str, &str); 18] = [
    ("int", "1"),
    ("text", "x  "),
    ("bool", "true"),
    ("char(5)", "ab"),
    ("inet", "1.2.3.4"),
    ("\"char\"", "c"),
    ("name", "n"),
    ("bytea", "\\x01"),
    ("money", "1.5"),
    ("varchar", "v"),
    ("uuid", "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"),
    ("bit(3)", "101"),
    ("interval", "1 day"),
    ("float8[]", "{0.30000000000000004}"),
    ("numrange", "[1,2)"),
    ("jsonb", "{\"a\": 1}"),
    ("oid", "7"),
    ("date", "2026-01-02"),
];

#[tokio::test]
async fn a_misread_key_is_told_from_a_change_by_others() {
    both(|db| async move {
        round_floats(&db).await;
        let client = db.client().await;
        for (kind, value) in OTHER_KEYS {
            client
                .batch_execute(&format!(
                    "drop table if exists t; create table t(o {kind}, k float8, a text, b text, primary key (o, k));
                     insert into t values ('{value}', 0.30000000000000004, 'second')"
                ))
                .await
                .unwrap();
            let end = change_after(&db, &["second"], "").await;
            assert_eq!(end, Some(("key_misread".into(), json!(0))), "{kind}");
        }

        // The first change is fine, and only the second one is refused.
        for (meanwhile, code) in [
            ("", "key_misread"),
            ("update t set b = 'theirs' where a = 'second'", "row_conflict"),
            ("delete from t where a = 'second'", "row_conflict"),
            (
                "delete from t where a = 'second'; insert into t values (0.30000000000000004, 'second')",
                "row_conflict",
            ),
        ] {
            client.batch_execute("drop table t").await.unwrap();
            client.batch_execute(LOOK_ALIKE).await.unwrap();
            let end = change_after(&db, &["first", "second"], meanwhile).await;
            assert_eq!(end, Some((code.into(), json!(1))), "{meanwhile}");
            assert_eq!(values(&db, "select a from t where b = 'mine'").await, [""; 0]);
        }

        // The misread row gets the place of the one that was read, and that one has been moved.
        client
            .batch_execute(
                "drop table t; create table t(k float8 primary key, a text, b text);
                 insert into t values (0.3, 'first'), (0.30000000000000004, 'second')",
            )
            .await
            .unwrap();
        let meanwhile = "create index back on t(k desc); cluster t using back";
        let end = change_after(&db, &["first"], meanwhile).await;
        assert_eq!(end, Some(("row_conflict".into(), json!(0))));

        let s = db.session().await;
        for (query, found) in [("select 1", true), ("select 1 where false", false), ("select 1 / 0", false)] {
            assert_eq!(s.finds(query).await, found, "{query}");
        }
    })
    .await;
}

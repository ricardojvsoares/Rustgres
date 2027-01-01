mod common;

use common::{TestDb, both};
use rustgres::pg::{
    catalog::{self, Class, Details, Object},
    connect::ConnConfig,
};
use serde_json::Value;
use tokio_postgres::Client;

async fn setup(db: &TestDb, script: &str) -> Client {
    let client = catalog::open(&db.config).await.unwrap();
    db.client().await.batch_execute(script).await.unwrap();
    client
}

fn names(objects: &[Object], kind: &str) -> Vec<String> {
    objects.iter().filter(|o| o.kind == kind).map(|o| o.name.clone()).collect()
}

fn find<'a>(objects: &'a [Object], name: &str) -> &'a Object {
    objects.iter().find(|o| o.name == name).unwrap_or_else(|| panic!("{name} in {objects:?}"))
}

async fn details_of(client: &Client, name: &str) -> Details {
    let objects = catalog::objects(client, "public").await.unwrap();
    let object = find(&objects, name);
    let class = Class::of(object.kind).unwrap();
    catalog::details(client, class, object.oid).await.unwrap().unwrap()
}

#[tokio::test]
async fn lists_every_kind_once() {
    both(|db| async move {
        let c = setup(
            &db,
            "create table t(id int generated always as identity primary key, x serial);
             create view v as select 1 a;
             create materialized view m as select 1 a;
             create sequence s;
             create function f(a int, b text) returns int language sql as 'select 1';
             create function f(a int) returns int language sql as 'select 1';
             create procedure p() language sql as 'select 1';
             create aggregate total(int) (sfunc = int4pl, stype = int);
             create type mood as enum ('ok', 'sad');
             create type pair as (a int, b int);
             create domain positive as int check (value > 0);
             create type span as range (subtype = int);",
        )
        .await;
        let objects = catalog::objects(&c, "public").await.unwrap();
        assert_eq!(names(&objects, "table"), ["t"]);
        assert_eq!(names(&objects, "view"), ["v"]);
        assert_eq!(names(&objects, "materialized view"), ["m"]);
        assert_eq!(names(&objects, "sequence"), ["s", "t_id_seq", "t_x_seq"]);
        assert_eq!(names(&objects, "function"), ["f", "f"]);
        let arguments: Vec<_> =
            objects.iter().filter(|o| o.kind == "function").map(|o| o.arguments.clone()).collect();
        assert_eq!(arguments, [Some("a integer".into()), Some("a integer, b text".into())]);
        assert_eq!(names(&objects, "procedure"), ["p"]);
        assert_eq!(names(&objects, "aggregate"), ["total"]);
        assert_eq!(names(&objects, "type"), ["mood", "pair", "positive", "span"]);
        // Each of them can be described.
        for object in &objects {
            let class = Class::of(object.kind).unwrap();
            let details = catalog::details(&c, class, object.oid).await.unwrap().unwrap();
            assert_eq!(details.name, object.name);
            assert_eq!(details.ddl.is_some(), object.kind != "aggregate", "{object:?}");
        }
    })
    .await;
}

#[tokio::test]
async fn schemas_mark_system_ones() {
    both(|db| async move {
        let c = setup(&db, r#"create schema "My ""own"" Schema""#).await;
        let shown = |schemas: Vec<catalog::Schema>| -> Vec<String> {
            schemas.into_iter().map(|s| s.name).collect()
        };
        let plain = shown(catalog::schemas(&c, false).await.unwrap());
        assert_eq!(plain, ["My \"own\" Schema", "public"]);
        let all = shown(catalog::schemas(&c, true).await.unwrap());
        assert!(all.contains(&"pg_catalog".into()) && all.contains(&"information_schema".into()));
        // Internal schemas hold nothing a person could use.
        assert!(!all.iter().any(|name| name.starts_with("pg_toast")));
    })
    .await;
}

#[tokio::test]
async fn unusual_names_survive() {
    both(|db| async move {
        let c = setup(
            &db,
            r#"create schema "S p""q"; create table "S p""q"."Ta ble""x"("Co l""y" int primary key)"#,
        )
        .await;
        let objects = catalog::objects(&c, "S p\"q").await.unwrap();
        let table = find(&objects, "Ta ble\"x");
        let details = catalog::details(&c, Class::Relation, table.oid).await.unwrap().unwrap();
        assert_eq!(details.columns[0].name, "Co l\"y");
        let ddl = details.ddl.unwrap();
        assert!(ddl.contains(r#"CREATE TABLE "S p""q"."Ta ble""x" ("#), "{ddl}");
        let meta = catalog::table_meta(&c, "S p\"q", "Ta ble\"x").await.unwrap();
        assert_eq!(meta.primary_key, ["Co l\"y"]);
    })
    .await;
}

#[tokio::test]
async fn partitions_name_their_parent() {
    both(|db| async move {
        let c = setup(
            &db,
            "create table p(a int) partition by range (a);
             create table p1 partition of p for values from (0) to (10) partition by list (a);
             create table p1a partition of p1 for values in (1);
             create table base(a int); create table child(b int) inherits (base);",
        )
        .await;
        let objects = catalog::objects(&c, "public").await.unwrap();
        assert_eq!(names(&objects, "table"), ["base", "child", "p", "p1", "p1a"]);
        assert_eq!(find(&objects, "p").parent, None);
        assert_eq!(find(&objects, "p1").parent, Some(find(&objects, "p").oid));
        assert_eq!(find(&objects, "p1a").parent, Some(find(&objects, "p1").oid));
        assert_eq!(find(&objects, "child").parent, None);
    })
    .await;
}

#[tokio::test]
async fn unreadable_objects_cause_no_failure() {
    both(|db| async move {
        let role = format!("r_{}", db.config.database);
        db.client()
            .await
            .batch_execute(&format!(
                "create role {role} login password 'test';
                 create schema hidden; create table hidden.t(a serial primary key);
                 create view hidden.v as select * from hidden.t;
                 create function hidden.f() returns int language sql as 'select 1';"
            ))
            .await
            .unwrap();
        let config =
            ConnConfig { user: role.clone(), password: Some("test".into()), ..db.config.clone() };
        let c = catalog::open(&config).await.unwrap();
        let objects = catalog::objects(&c, "hidden").await.unwrap();
        assert_eq!(objects.len(), 4);
        for object in &objects {
            let class = Class::of(object.kind).unwrap();
            assert!(catalog::details(&c, class, object.oid).await.unwrap().is_some());
        }
        catalog::completion(&c, "hidden").await.unwrap();
        drop(c);
        db.client().await.batch_execute(&format!("drop role {role}")).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn search_is_literal_and_ignores_case() {
    both(|db| async move {
        let c = setup(
            &db,
            r#"create table "100%"(a int); create table a_b(a int); create table axb(a int);
               create schema other; create table other."Orders"(a int); create table big_orders(a int);
               create function orders_total() returns int language sql as 'select 1'"#,
        )
        .await;
        let search = async |q: &str| -> Vec<String> {
            let found = catalog::search(&c, q, false, 50).await.unwrap();
            found.iter().map(|o| format!("{}.{}", o.schema, o.name)).collect()
        };
        assert_eq!(search("%").await, ["public.100%"]);
        assert_eq!(search("_b").await, ["public.a_b"]);
        // Exact names come first, then names that start with the text.
        let found = search("orders").await;
        assert_eq!(found, ["other.Orders", "public.orders_total", "public.big_orders"]);
        assert_eq!(catalog::search(&c, "orders", false, 1).await.unwrap().len(), 1);
        assert!(search("pg_class").await.is_empty());
        assert!(!catalog::search(&c, "pg_class", true, 50).await.unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn completion_lists_columns_in_order() {
    both(|db| async move {
        let c = setup(
            &db,
            "create table t(z int, a int, gone int); alter table t drop column gone;
             create view v as select 1 as one; create table empty();",
        )
        .await;
        let known = catalog::completion(&c, "public").await.unwrap();
        let columns = |t: &catalog::CompletionTable| -> Vec<String> {
            t.columns.iter().map(|column| column.name.clone()).collect()
        };
        let tables: Vec<_> =
            known.tables.iter().map(|t| (t.name.as_str(), t.kind, columns(t))).collect();
        let expected = [
            ("empty", "table", vec![]),
            ("t", "table", vec!["z".to_owned(), "a".to_owned()]),
            ("v", "view", vec!["one".to_owned()]),
        ];
        assert_eq!(tables, expected);
    })
    .await;
}

#[tokio::test]
async fn table_meta_knows_keys_and_writable_columns() {
    both(|db| async move {
        let c = setup(
            &db,
            "create table t(a int, always int generated always as identity,
                 by_default int generated by default as identity, b text not null default 'x',
                 twice int generated always as (a * 2) stored, primary key (b, a));
             create view v as select * from t",
        )
        .await;
        let meta = catalog::table_meta(&c, "public", "t").await.unwrap();
        assert_eq!((meta.schema.as_str(), meta.name.as_str(), meta.kind), ("public", "t", "table"));
        assert_eq!(meta.primary_key, ["b", "a"]);
        let writable: Vec<_> =
            meta.columns.iter().filter(|c| c.writable).map(|c| c.name.as_str()).collect();
        assert_eq!(writable, ["a", "by_default", "b"]);
        let b = &meta.columns[3];
        assert_eq!((b.type_name.as_str(), b.nullable), ("text", false));
        assert_eq!(b.default.as_deref(), Some("'x'::text"));
        let view = catalog::table_meta(&c, "public", "v").await.unwrap();
        assert_eq!((view.kind, view.primary_key.len()), ("view", 0));
        assert!(catalog::table_meta(&c, "public", "none").await.is_err());
    })
    .await;
}

#[tokio::test]
async fn a_default_makes_values_only_when_it_gives_another_one_each_time() {
    let made = [
        "int generated always as identity",
        "int generated by default as identity",
        "serial",
        "uuid default gen_random_uuid()",
        "text default gen_random_uuid()::text",
        "int default (nextval('counter') * 10 + 1)",
        "int default -nextval('counter')",
        "int default currval('counter') + nextval('counter')",
        "int default own.currval('counter')",
        "text default 'nr ' || nextval('counter')",
        "text default upper(left(gen_random_uuid()::text, 8))",
        "text default case when true then random()::text end",
        "text[] default array[random()::text]",
        "timestamptz default clock_timestamp()",
        "text default own_key()",
        "int default 1 <#> 2",
        "counted",
        "counted default nextval('counter')",
        "below_counted",
    ];
    let not_made = [
        "text",
        "text default 'eu'",
        "text default 'nextval(1) :funcid 1574'",
        "int default 1 + 1",
        "text default upper('eu')",
        "date default current_date",
        "date default 'today'",
        "timestamptz default now()",
        "timestamptz default current_timestamp + interval '1 day'",
        "text default current_user",
        // Volatile as well, but they repeat what `nextval` gave before.
        "int default currval('counter')",
        "bigint default lastval() + 1",
        "int generated always as (1) stored",
        // A default of the column counts more than that of its domain.
        "counted default 7",
        "constant",
    ];
    both(move |db| async move {
        let all = [&made[..], &not_made[..]].concat();
        let columns: Vec<_> = all.iter().enumerate().map(|(i, c)| format!("c{i} {c}")).collect();
        let script = format!(
            "create sequence counter;
             create function own_key() returns text language sql as 'select random()::text';
             create function apart(int, int) returns int language sql volatile as 'select $1';
             create operator <#> (leftarg = int, rightarg = int, function = apart);
             create schema own;
             create function own.currval(regclass) returns int language sql as 'select random()::int';
             create domain counted as int default nextval('counter');
             create domain below_counted as counted check (value > 0);
             create domain constant as text default 'eu';
             create table t({})",
            columns.join(", ")
        );
        let c = setup(&db, &script).await;
        let meta = catalog::table_meta(&c, "public", "t").await.unwrap();
        let found: Vec<_> =
            all.iter().zip(&meta.columns).filter(|(_, c)| c.made).map(|(text, _)| *text).collect();
        assert_eq!(found, made);
    })
    .await;
}

/// Everything about an object except what differs between databases.
fn comparable(details: &Details) -> Value {
    let mut value = serde_json::to_value(details).unwrap();
    value.as_object_mut().unwrap().remove("oid");
    value
}

#[tokio::test]
async fn table_ddl_recreates_the_table() {
    both(|db| async move {
        let needed = r#"create table customers(id int primary key);
            create type mood as enum ('ok');
            create function touch() returns trigger language plpgsql as 'begin return new; end';"#;
        let table = r#"create table "Orders"(
                id bigint generated always as identity (start with 10 increment by 5) primary key,
                n int generated by default as identity,
                old serial,
                customer int not null references customers(id) on delete cascade,
                code varchar(10) collate "C" default 'a''b' not null,
                price numeric(10,2) check (price > 0),
                double numeric generated always as (price * 2) stored,
                m mood default 'ok', tags text[],
                constraint "One code" unique (code, n),
                constraint no_overlap exclude using btree (n with =)
            ) with (fillfactor = 70);
            create index by_price on "Orders"(price desc) where price > 10;
            create unique index on "Orders"(lower(code));
            create trigger touched before update on "Orders" for each row execute function touch();
            comment on table "Orders" is 'All ''orders''';
            comment on column "Orders".code is 'The code';
            alter table "Orders" enable row level security;
            create policy mine on "Orders" for select using (id > 0);"#;
        let c = setup(&db, needed).await;
        db.client().await.batch_execute(table).await.unwrap();
        let original = details_of(&c, "Orders").await;
        assert_eq!(original.indexes.len(), 5);
        assert_eq!(original.triggers.len(), 1);
        assert_eq!(original.comment.as_deref(), Some("All 'orders'"));
        assert_eq!(original.columns[4].comment.as_deref(), Some("The code"));
        let kinds: Vec<_> = original.constraints.iter().map(|c| c.kind).collect();
        assert_eq!(kinds, ["primary key", "unique", "foreign key", "check", "exclusion"]);

        let copy = db.another().await;
        let c2 = setup(&copy, needed).await;
        let ddl = original.ddl.clone().unwrap();
        let made = copy.client().await.batch_execute(&ddl).await;
        made.unwrap_or_else(|e| panic!("{e:?}\n{ddl}"));
        assert_eq!(comparable(&details_of(&c2, "Orders").await), comparable(&original), "{ddl}");
        copy.drop().await;
    })
    .await;
}

#[tokio::test]
async fn other_ddl_recreates_its_object() {
    both(|db| async move {
        let script = r#"
            create table base(a int, note text);
            create table child(b int) inherits (base);
            create table parts(a int, primary key (a)) partition by range (a);
            create unlogged table quick(a int);
            create table part1 partition of parts for values from (0) to (10);
            create view v with (security_barrier = true) as select a from base;
            create materialized view m as select a from base;
            create index on m(a);
            create sequence s as smallint start 5 increment -1 minvalue -9 maxvalue 9 cycle;
            create type mood as enum ('it''s', 'ok');
            create type pair as (a int, "B" text);
            create domain positive as int default 1 not null constraint above check (value > 0);
            create type span as range (subtype = int);
            create function f(a int) returns int language sql as 'select a';
            create procedure p() language sql as 'select 1';"#;
        let c = setup(&db, script).await;
        let copy = db.another().await;
        let c2 = catalog::open(&copy.config).await.unwrap();
        let writer = copy.client().await;
        let names = [
            "base", "child", "parts", "part1", "quick", "v", "m", "s", "mood", "pair", "positive",
            "span", "f", "p",
        ];
        for name in names {
            let original = details_of(&c, name).await;
            let ddl = original.ddl.clone().unwrap();
            let made = writer.batch_execute(&ddl).await;
            made.unwrap_or_else(|e| panic!("{e:?}\n{ddl}"));
            assert_eq!(comparable(&details_of(&c2, name).await), comparable(&original), "{ddl}");
        }
        copy.drop().await;
    })
    .await;
}

#[tokio::test]
async fn a_locked_table_does_not_hang_the_tree() {
    both(|db| async move {
        let c = setup(&db, "create table t(a int primary key); create view v as table t").await;
        let holder = db.client().await;
        holder.batch_execute("begin; lock table t, v").await.unwrap();
        let started = std::time::Instant::now();
        let objects = catalog::objects(&c, "public").await.unwrap();
        for name in ["t", "v"] {
            let _ = catalog::details(&c, Class::Relation, find(&objects, name).oid).await;
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(8));
        holder.batch_execute("rollback").await.unwrap();
        details_of(&c, "v").await;
    })
    .await;
}

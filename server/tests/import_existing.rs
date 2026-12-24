//! What an import does with the rows that are in the table already.

mod common;

use common::{
    TestDb,
    app::{running, until},
    both,
    importing::*,
};
use rustgres::pg::{
    event::PgFail,
    import::{ImportFail, Outcome},
};
use serde_json::{Value, json};
use tokio_postgres::Client;

const LEVELS: [&str; 3] = ["read committed", "repeatable read", "serializable"];

/// A CSV file whose rows take the place of all others.
fn replace(table: &str, columns: &[&str]) -> Value {
    let mut request = same("csv", table, columns);
    request["existing"] = json!({ "rows": "replace" });
    request
}

fn replaced(rows: u64, deleted: u64) -> Outcome {
    Outcome { deleted, ..outcome(rows) }
}

/// The error of Postgres that ended an import.
#[track_caller]
fn postgres(result: Result<Outcome, ImportFail>) -> PgFail {
    match result {
        Err(ImportFail::Pg(fail)) => fail,
        other => panic!("no error of Postgres: {other:?}"),
    }
}

/// The imports that wait for a lock.
const WAITING: &str = "pg_stat_activity WHERE datname = current_database()
                       AND application_name = 'Rustgres' AND wait_event_type = 'Lock'";

/// A condition: this many imports wait for a lock.
fn waiting(imports: u32) -> String {
    format!("(SELECT count(*) = {imports} FROM {WAITING})")
}

/// The same database for a new role that may log in. End with [`drop_role`].
async fn role(db: &TestDb, client: &Client, grants: &str) -> TestDb {
    let mut limited = db.clone();
    limited.config.user = format!("r_{}", db.config.database);
    let role = &limited.config.user;
    let sql = format!("create role {role} login password 'test'; {}", grants.replace("ROLE", role));
    client.batch_execute(&sql).await.unwrap();
    limited
}

async fn drop_role(client: &Client, role: &TestDb) {
    let role = &role.config.user;
    client.batch_execute(&format!("drop owned by {role}; drop role {role}")).await.unwrap();
}

#[tokio::test]
async fn replacing_leaves_only_the_new_rows() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table t(id int primary key, v text);
                 insert into t values (1, 'old'), (2, 'old'), (3, 'old');
                 create table child(id int references t on delete cascade);
                 insert into child values (1), (1), (3);
                 create table seen(what text);
                 create function note() returns trigger language plpgsql
                     as $$ begin insert into seen values (tg_op); return new; end $$;
                 create trigger note after insert or delete on t
                     for each row execute function note()",
            )
            .await
            .unwrap();
        let done = import(&db, replace("t", &["id", "v"]), "id,v\n1,new\n9,new\n").await.unwrap();
        assert_eq!(done, replaced(2, 3));
        assert_eq!(texts(&client, "select * from t order by id").await, ["(1,new)", "(9,new)"]);
        assert_eq!(texts(&client, "select * from child").await, Vec::<String>::new());
        let seen = texts(&client, "select what, count(*) from seen group by 1 order by 1").await;
        assert_eq!(seen, ["(DELETE,3)", "(INSERT,2)"]);

        // An error at any moment leaves the old rows alone.
        let file = "id,v\n5,new\n5,new\n";
        let fail = postgres(import(&db, replace("t", &["id", "v"]), file).await);
        assert_eq!(fail.sqlstate.as_deref(), Some("23505"));
        let more = "create table strict(id int references t); insert into strict values (9);
                    create table late(id int references t deferrable initially deferred);";
        client.batch_execute(more).await.unwrap();
        let fail = postgres(import(&db, replace("t", &["id"]), "id\n1\n").await);
        assert_eq!(fail.sqlstate.as_deref(), Some("23503"));
        let late = "delete from strict; insert into late values (9)";
        client.batch_execute(late).await.unwrap();
        let fail = postgres(import(&db, replace("t", &["id"]), "id\n1\n").await);
        assert_eq!(fail.sqlstate.as_deref(), Some("23503"));
        let problems = invalid(import(&db, replace("t", &["id"]), "id\n9\nx\n").await);
        assert_eq!(problems.rows, 1);
        assert_eq!(texts(&client, "select * from t order by id").await, ["(1,new)", "(9,new)"]);
    })
    .await;
}

#[tokio::test]
async fn replacing_with_nothing_changes_nothing() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a text); insert into t values ('old')").await.unwrap();
        for (format, file) in [("csv", "a\n"), ("json", "[]"), ("jsonl", ""), ("jsonl", "\n\n")] {
            let mut request = replace("t", &["a"]);
            request["format"] = json!({ "type": format });
            let done = import(&db, request, file).await.unwrap();
            assert_eq!(done, Outcome::default(), "{format} {file:?}");
            assert_eq!(texts(&client, "select * from t").await, ["(old)"], "{format} {file:?}");
        }
    })
    .await;
}

/// Whatever a new transaction sees by default, no row may be left behind without a word.
#[tokio::test]
async fn rows_that_came_meanwhile_are_replaced_too() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a text)").await.unwrap();
        for level in LEVELS {
            set_isolation(&db, &client, level).await;
            client.batch_execute("truncate t; insert into t values ('old')").await.unwrap();
            let import = begin(&db, replace("t", &["a"])).await.unwrap();
            import.part(0, b"a\nnew\n").await.unwrap();
            client.batch_execute("insert into t values ('meanwhile')").await.unwrap();
            assert_eq!(import.finish(1).await.unwrap(), replaced(1, 2), "{level}");
            assert_eq!(texts(&client, "select * from t").await, ["(new)"], "{level}");
        }
    })
    .await;
}

#[tokio::test]
async fn replacing_waits_for_other_writers() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table t(a text); insert into t values ('old');
                 create function slow() returns trigger language plpgsql
                     as $$ begin if new.a = 'new' then perform pg_sleep(1); end if;
                           return new; end $$;
                 create trigger slow before insert on t for each row execute function slow()",
            )
            .await
            .unwrap();
        let writer = db.client().await;
        for level in LEVELS {
            set_isolation(&db, &client, level).await;
            client.batch_execute("truncate t; insert into t values ('old')").await.unwrap();
            let begun = "begin; insert into t values ('before')";
            writer.batch_execute(begun).await.unwrap();
            let ((), done) = tokio::join!(
                async {
                    until(&client, &waiting(1)).await;
                    // Whoever reads does not wait.
                    assert_eq!(texts(&client, "select * from t").await, ["(old)"]);
                    writer.batch_execute("commit").await.unwrap();
                    until(&client, &running("INSERT INTO")).await;
                    assert_eq!(texts(&client, "select count(*) from t").await, ["(2)"]);
                    // Whoever writes now comes after the import.
                    writer.batch_execute("insert into t values ('after')").await.unwrap();
                },
                import(&db, replace("t", &["a"]), "a\nnew\n")
            );
            assert_eq!(done.unwrap(), replaced(1, 2), "{level}");
            let rows = texts(&client, "select * from t order by a").await;
            assert_eq!(rows, ["(after)", "(new)"], "{level}");
        }
    })
    .await;
}

/// Taking a stronger lock later than another import would block both for good.
#[tokio::test]
async fn imports_into_one_table_do_not_block_each_other_for_good() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a text)").await.unwrap();
        let writer = db.client().await;
        for level in LEVELS {
            set_isolation(&db, &client, level).await;
            for existing in ["replace", "keep"] {
                let start = "truncate t; insert into t values ('old')";
                client.batch_execute(start).await.unwrap();
                // Both imports get as far as they can without the lock that they need to write.
                let lock = "begin; lock table t in share row exclusive mode";
                writer.batch_execute(lock).await.unwrap();
                let mut second = replace("t", &["a"]);
                second["existing"]["rows"] = json!(existing);
                let ((), first, second) = tokio::join!(
                    async {
                        until(&client, &waiting(2)).await;
                        writer.batch_execute("commit").await.unwrap();
                    },
                    import(&db, replace("t", &["a"]), "a\n1\n1\n"),
                    import(&db, second, "a\n2\n2\n2\n")
                );
                let (first, second) = (first.unwrap(), second.unwrap());
                let rows = texts(&client, "select * from t order by a").await.concat();
                let expected = match (existing, first.deleted) {
                    ("replace", 1) => (replaced(2, 1), replaced(3, 2), "(2)(2)(2)"),
                    ("replace", _) => (replaced(2, 3), replaced(3, 1), "(1)(1)"),
                    (_, 1) => (replaced(2, 1), outcome(3), "(1)(1)(2)(2)(2)"),
                    (_, _) => (replaced(2, 4), outcome(3), "(1)(1)"),
                };
                assert_eq!((first, second, rows.as_str()), expected, "{existing} {level}");
            }
        }
    })
    .await;
}

#[tokio::test]
async fn imports_that_block_each_other_end_with_a_reason() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table t(id int primary key); insert into t values (1);
                 create table child(id int references t on delete cascade);
                 insert into child values (1);
                 create function slow() returns trigger language plpgsql
                     as $$ begin perform pg_sleep(1); return null; end $$;
                 create trigger slow before delete on t execute function slow()",
            )
            .await
            .unwrap();
        // Only the import looks for this, so that it is the one that ends.
        let other = db.client().await;
        let lock = "set deadlock_timeout = '1min'; begin; lock table child";
        other.batch_execute(lock).await.unwrap();
        let (written, done) = tokio::join!(
            async {
                until(&client, &running("DELETE FROM")).await;
                other.batch_execute("insert into t values (2); commit").await
            },
            import(&db, replace("t", &["id"]), "id\n7\n")
        );
        written.unwrap();
        let fail = postgres(done);
        assert_eq!(fail.sqlstate.as_deref(), Some("40P01"));
        let message = "The import and another transaction waited for each other, so Postgres \
                       stopped the import. Nothing was written. Try again.";
        assert_eq!(fail.message, message);
        assert_eq!(texts(&client, "select * from t order by id").await, ["(1)", "(2)"]);
        assert_eq!(texts(&client, "select * from child").await, ["(1)"]);
        until(&client, NO_CONNECTION).await;
    })
    .await;
}

#[tokio::test]
async fn replacing_does_not_touch_child_tables() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table t(a text); insert into t values ('old');
                 create table heir() inherits (t); insert into heir values ('theirs')",
            )
            .await
            .unwrap();
        let import = begin(&db, replace("t", &["a"])).await.unwrap();
        assert!(import.sql().starts_with(
            "LOCK TABLE ONLY \"public\".\"t\" IN SHARE ROW EXCLUSIVE MODE;\n\
             DELETE FROM ONLY \"public\".\"t\";\nINSERT INTO \"public\".\"t\" (\"a\")\n"
        ));
        import.part(0, b"a\nnew\n").await.unwrap();
        assert_eq!(import.finish(1).await.unwrap(), replaced(1, 1));
        assert_eq!(texts(&client, "select * from only t").await, ["(new)"]);
        assert_eq!(texts(&client, "select * from heir").await, ["(theirs)"]);

        // The statement that was shown would delete the rows of an heir that came meanwhile.
        for level in LEVELS {
            set_isolation(&db, &client, level).await;
            client.batch_execute("drop table if exists heir").await.unwrap();
            let import = begin(&db, replace("t", &["a"])).await.unwrap();
            import.part(0, b"a\nnewer\n").await.unwrap();
            let change = "create table heir() inherits (t); insert into heir values ('theirs')";
            client.batch_execute(change).await.unwrap();
            let message = refused(import.finish(1).await);
            assert!(message.starts_with(CHANGED), "{level}: {message}");
            let rows = texts(&client, "select * from t order by a").await;
            assert_eq!(rows, ["(new)", "(theirs)"], "{level}");
        }
    })
    .await;
}

#[tokio::test]
async fn replacing_a_partitioned_table() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table t(id int, v text) partition by range (id);
                 create table low partition of t for values from (0) to (10);
                 create table high(v text, id int);
                 alter table t attach partition high for values from (10) to (20);
                 insert into t values (1, 'old'), (2, 'old'), (11, 'old')",
            )
            .await
            .unwrap();
        // The rights on the table itself are enough.
        let grants = "grant select, insert, delete on t to ROLE";
        let limited = role(&db, &client, grants).await;
        let import = begin(&limited, replace("t", &["id", "v"])).await.unwrap();
        assert!(import.sql().contains("DELETE FROM \"public\".\"t\";\n"));
        import.part(0, b"id,v\n3,new\n12,new\n").await.unwrap();
        assert_eq!(import.finish(1).await.unwrap(), replaced(2, 3));
        assert_eq!(texts(&client, "select * from t order by id").await, ["(3,new)", "(12,new)"]);
        drop_role(&client, &limited).await;
    })
    .await;
}

#[tokio::test]
async fn hidden_rows_are_not_left_behind() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table t(a text); insert into t values ('mine'), ('hidden');
                 create policy p on t using (a <> 'hidden')",
            )
            .await
            .unwrap();
        let grants = "grant select, insert, delete on t to ROLE";
        let limited = role(&db, &client, grants).await;
        let begun = begin(&limited, replace("t", &["a"])).await.unwrap();
        begun.part(0, b"a\nnew\n").await.unwrap();
        client.batch_execute("alter table t enable row level security").await.unwrap();
        let hidden = "Row security applies to this role in this table. The rows that it hides \
                      would stay, so the table cannot be replaced.";
        let message = refused(begin(&limited, replace("t", &["a"])).await);
        assert_eq!(message, hidden);
        let message = refused(begun.finish(1).await);
        assert!(message.starts_with(CHANGED) && message.contains(hidden), "{message}");
        assert_eq!(texts(&client, "select * from t").await, ["(mine)", "(hidden)"]);

        // It hides nothing from the owner.
        assert_eq!(import(&db, replace("t", &["a"]), "a\nnew\n").await.unwrap(), replaced(1, 2));
        drop_role(&client, &limited).await;
    })
    .await;
}

#[tokio::test]
async fn rows_that_a_trigger_keeps_stop_it() {
    both(|db| async move {
        let client = db.client().await;
        let kept = "A trigger or rule of the table kept rows from being deleted, so nothing was \
                    replaced.";
        let skipped = "A trigger or rule of the table skipped every row of the file, so nothing \
                       was replaced.";
        let function = |body: &str| {
            format!(
                "create or replace function f() returns trigger language plpgsql
                     as $$ begin {body} end $$;"
            )
        };
        let cases = [
            (
                function("if old.a = 'old' then return old; end if; return null;")
                    + "create trigger f before delete on t for each row execute function f()",
                kept,
            ),
            (
                function("insert into t values ('again'); return null;")
                    + "create trigger f after delete on t execute function f()",
                kept,
            ),
            ("create rule r as on delete to t do instead nothing".to_owned(), kept),
            (
                function("return null;")
                    + "create trigger f before insert on t for each row execute function f()",
                skipped,
            ),
            ("create rule r as on insert to t do instead nothing".to_owned(), skipped),
        ];
        for (setup, expected) in cases {
            let create = "drop table if exists t; create table t(a text);
                          insert into t values ('old'), ('other');";
            client.batch_execute(&format!("{create} {setup}")).await.unwrap();
            let message = refused(import(&db, replace("t", &["a"]), "a\nnew\n").await);
            assert_eq!(message, expected, "{setup}");
            let rows = texts(&client, "select * from t order by a desc").await;
            assert_eq!(rows, ["(other)", "(old)"], "{setup}");
        }

        // Rows that a trigger sends elsewhere are not in the table, even when it was empty.
        let route = function("insert into heir values (new.a); return null;");
        let setup = format!(
            "drop table t; create table t(a text); create table heir() inherits (t); {route}
             create trigger f before insert on t for each row execute function f()"
        );
        client.batch_execute(&setup).await.unwrap();
        let message = refused(import(&db, replace("t", &["a"]), "a\nnew\n").await);
        assert_eq!(message, skipped);
        assert_eq!(texts(&client, "select * from t").await, Vec::<String>::new());
    })
    .await;
}

#[tokio::test]
async fn a_role_without_delete_is_told() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a text); insert into t values ('old')").await.unwrap();
        let limited = role(&db, &client, "grant select, insert, update on t to ROLE").await;
        let why = async || refused(begin(&limited, replace("t", &["a"])).await);
        assert_eq!(why().await, "This role may not delete the rows of this table.");
        let grants = "grant delete on t to ROLE; revoke select on t from ROLE";
        client.batch_execute(&grants.replace("ROLE", &limited.config.user)).await.unwrap();
        let message = "This role may not read this table, which is needed to see that no old row \
                       is left.";
        assert_eq!(why().await, message);
        // Appending needs neither.
        assert_eq!(import(&limited, same("csv", "t", &["a"]), "a\n1\n").await.unwrap(), outcome(1));
        drop_role(&client, &limited).await;
    })
    .await;
}

/// The statements as Postgres got them.
#[tokio::test]
async fn the_shown_sql_is_what_runs() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table t(id int primary key, v text); create table ran(n serial, sql text);
                 create function note() returns trigger language plpgsql
                     as $$ begin insert into ran(sql) values (current_query()); return null; end $$;
                 create trigger note before insert or delete on t execute function note()",
            )
            .await
            .unwrap();
        let writer = db.client().await;
        let insert = "INSERT INTO \"public\".\"t\" (\"id\", \"v\")\nSELECT r.c1, r.c2\n\
                      FROM pg_temp.rustgres_import AS i\n\
                      CROSS JOIN LATERAL pg_catalog.json_to_record(i.data) \
                      AS r(c1 integer, c2 pg_catalog.text)";
        let cases = [
            (json!(null), insert.to_owned()),
            (json!({ "rows": "keep" }), insert.to_owned()),
            (
                json!({ "rows": "replace" }),
                format!(
                    "LOCK TABLE \"public\".\"t\" IN SHARE ROW EXCLUSIVE MODE;\n\
                     DELETE FROM \"public\".\"t\";\n{insert}"
                ),
            ),
        ];
        for (existing, sql) in cases {
            client.batch_execute("truncate t, ran").await.unwrap();
            let mut request = same("csv", "t", &["id", "v"]);
            if !existing.is_null() {
                request["existing"] = existing.clone();
            }
            let import = begin(&db, request).await.unwrap();
            assert_eq!(import.sql(), sql, "{existing}");
            import.part(0, b"id,v\n1,a\n").await.unwrap();
            // What the import is doing while it waits.
            let lock = "begin; lock table t in share row exclusive mode";
            writer.batch_execute(lock).await.unwrap();
            let first = sql.split(";\n").next().unwrap();
            let ((), done) = tokio::join!(
                async {
                    let waits = format!("EXISTS (SELECT FROM {WAITING} AND query = '{first}')");
                    until(&client, &waits).await;
                    writer.batch_execute("commit").await.unwrap();
                },
                import.finish(1)
            );
            done.unwrap();
            let rows = client.query("select sql from ran order by n", &[]).await.unwrap();
            let mut ran: Vec<String> = rows.iter().map(|row| row.get(0)).collect();
            if first != ran[0] {
                ran.insert(0, first.to_owned());
            }
            assert_eq!(ran.join(";\n"), sql, "{existing}");
        }
    })
    .await;
}

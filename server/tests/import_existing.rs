//! What an import does with the rows that are in the table already, and with invalid ones.

mod common;

use common::{
    TestDb,
    app::{connected, running, until},
    both,
    importing::*,
};
use rustgres::pg::{
    event::PgFail,
    import::{ImportFail, Outcome, Problems},
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio_postgres::Client;

const LEVELS: [&str; 3] = ["read committed", "repeatable read", "serializable"];

/// A CSV file whose rows take the place of all others.
fn replace(table: &str, columns: &[&str]) -> Value {
    let mut request = same("csv", table, columns);
    request["existing"] = json!({ "rows": "replace" });
    request
}

/// A CSV file whose rows meet those with the same key, which are changed or left.
fn matching(table: &str, columns: &[&str], key: &[&str], update: bool) -> Value {
    let mut request = same("csv", table, columns);
    request["existing"] = json!({ "rows": "match", "key": key, "update": update });
    request
}

/// Leaves invalid rows out.
fn skipping(mut request: Value) -> Value {
    request["skipInvalid"] = json!(true);
    request
}

/// Rows that repeat the key of another one in the same file.
#[track_caller]
fn repeated(result: Result<Outcome, ImportFail>) -> Problems {
    match result {
        Err(ImportFail::Repeated(problems)) => problems,
        other => panic!("no repeated keys: {other:?}"),
    }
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

/// The user agreed to what the foreign keys did when the import began, and to nothing else.
#[tokio::test]
async fn other_tables_change_only_as_agreed() {
    both(|db| async move {
        let client = db.client().await;
        let create = "drop table if exists t, child, grandchild, strict;
                      create table t(id int primary key); insert into t values (1);
                      create table child(id int primary key references t on delete cascade);
                      insert into child values (1);
                      create table grandchild(id int); insert into grandchild values (1);";
        let point = |table: &str, to: &str, action: &str| {
            format!("alter table {table} add foreign key (id) references {to} on delete {action};")
        };
        let known = point("grandchild", "t", "set null");
        // This is said before the DELETE, which here would fail with another message.
        let strict = "create table strict(id int references t); insert into strict values (1);";
        let changes = [
            ("", point("grandchild", "t", "cascade")),
            ("", point("grandchild", "t", "cascade") + strict),
            ("", point("grandchild", "t", "set null")),
            ("", point("grandchild", "child", "cascade")),
            // The table is known, but not that its rows will be gone.
            (known.as_str(), point("grandchild", "child", "cascade")),
        ];
        let begun = async |more: &str, request: Value| {
            client.batch_execute(&format!("{create}{more}")).await.unwrap();
            let import = begin(&db, request).await.unwrap();
            import.part(0, b"id\n7\n").await.unwrap();
            import
        };
        let all = "select id, 't' from t union all select id, 'child' from child
                   union all select id, 'grandchild' from grandchild";
        for level in LEVELS {
            set_isolation(&db, &client, level).await;
            for (before, change) in &changes {
                let import = begun(before, replace("t", &["id"])).await;
                client.batch_execute(change).await.unwrap();
                let message = refused(import.finish(1).await);
                assert_eq!(message, format!("{CHANGED} Import the file again."), "{change}");
                let rows = texts(&client, all).await;
                assert_eq!(rows, ["(1,t)", "(1,child)", "(1,grandchild)"], "{level}: {change}");
            }
            // Less than agreed is fine, and so is what does not matter.
            let import = begun(&known, replace("t", &["id"])).await;
            let less = "alter table grandchild drop constraint grandchild_id_fkey;
                        alter table grandchild add foreign key (id) references t
                            deferrable initially deferred;
                        delete from grandchild";
            client.batch_execute(less).await.unwrap();
            assert_eq!(import.finish(1).await.unwrap(), replaced(1, 1), "{level}");
            assert_eq!(texts(&client, all).await, ["(7,t)"], "{level}");
            for request in [same("csv", "t", &["id"]), matching("t", &["id"], &["id"], false)] {
                let import = begun("", request).await;
                client.batch_execute(&point("grandchild", "t", "cascade")).await.unwrap();
                assert_eq!(import.finish(1).await.unwrap(), outcome(1), "{level}");
            }
        }
    })
    .await;
}

/// The user reads this list before agreeing, so it has to be the one that is compared at the end.
#[tokio::test]
async fn begin_tells_what_happens_to_other_tables_now() {
    both(|db| async move {
        let client = db.client().await;
        let create = "create table t(id int primary key); insert into t values (1), (2);
                      create table child(id int primary key); insert into child values (1);
                      create table late(id int); insert into late values (2)";
        client.batch_execute(create).await.unwrap();
        let (app, id) = connected(&db).await;
        // As a browser does, long before the import begins.
        let target = format!("/api/connections/{id}/imports/target?schema=public&table=t");
        let target = app.get(&target).await.ok().json();
        assert_eq!(target.get("affects"), None, "only one answer may say this");

        let path = format!("/api/connections/{id}/imports");
        let begun = async |request: Value| app.post(&path, request).await.ok().json();
        let end = async |begun: &Value| {
            let import = format!("/api/imports/{}", begun["id"].as_str().unwrap());
            app.put_bytes(&format!("{import}/chunks/0"), "id\n7\n").await.ok();
            app.post(&format!("{import}/finish"), json!({ "parts": 1 })).await
        };
        let affected = |table: &str, action: &str| {
            json!({ "schema": "public", "table": table, "action": action })
        };
        let first = begun(replace("t", &["id"])).await;
        assert_eq!(first["affects"], json!([]));
        let point = "alter table child add foreign key (id) references t on delete cascade";
        client.batch_execute(point).await.unwrap();
        let second = begun(replace("t", &["id"])).await;
        assert_eq!(second["affects"], json!([affected("child", "delete")]));
        // Nothing is deleted for the others, so there is nothing to tell.
        for request in [same("csv", "t", &["id"]), matching("t", &["id"], &["id"], false)] {
            assert_eq!(begun(request).await["affects"], json!([]));
        }
        let point = "alter table late add foreign key (id) references t on delete set null";
        client.batch_execute(point).await.unwrap();

        for begun in [&first, &second] {
            let refused = end(begun).await;
            assert_eq!(refused.status, 400);
            let message = refused.json()["error"]["message"].as_str().unwrap().to_owned();
            assert!(message.starts_with(CHANGED), "{message}");
        }
        for (table, rows) in [("t", &["(1)", "(2)"][..]), ("child", &["(1)"]), ("late", &["(2)"])] {
            let sql = format!("select * from {table} order by id");
            assert_eq!(texts(&client, &sql).await, rows, "{table}");
        }

        let third = begun(replace("t", &["id"])).await;
        let all = json!([affected("child", "delete"), affected("late", "setNull")]);
        assert_eq!(third["affects"], all);
        assert_eq!(end(&third).await.ok().json()["deleted"], 2);
        assert_eq!(texts(&client, "select * from child").await, Vec::<String>::new());
        assert_eq!(texts(&client, "select * from late").await, ["()"]);
    })
    .await;
}

/// The lock is on the table alone, so the others can get new foreign keys until the DELETE comes
/// to them.
#[tokio::test]
async fn a_foreign_key_that_comes_during_the_delete_is_noticed() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table t(id int primary key); insert into t values (1);
                 create table child(id int primary key references t on delete cascade);
                 insert into child values (1);
                 create function wait() returns trigger language plpgsql
                     as $$ begin perform pg_advisory_xact_lock(1); return old; end $$;
                 create trigger wait before delete on t for each row execute function wait();
                 select pg_advisory_lock(1)",
            )
            .await
            .unwrap();
        let ((), done) = tokio::join!(
            async {
                until(&client, &waiting(1)).await;
                let change = "create table grandchild(id int references child on delete cascade);
                              insert into grandchild values (1); select pg_advisory_unlock(1)";
                client.batch_execute(change).await.unwrap();
            },
            import(&db, replace("t", &["id"]), "id\n7\n")
        );
        assert_eq!(refused(done), format!("{CHANGED} Import the file again."));
        assert_eq!(texts(&client, "select * from t").await, ["(1)"]);
        assert_eq!(texts(&client, "select * from grandchild").await, ["(1)"]);
    })
    .await;
}

/// Another session can work on a table for hours, and only what needs that table waits for it.
#[tokio::test]
async fn a_lock_on_another_table_is_in_nobodys_way() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table t(id int primary key, v text) partition by range (id);
                 create table low partition of t for values from (0) to (10);
                 create table high partition of t for values from (10) to (20);
                 insert into t values (1, 'old');
                 create table child(id int, r int references t on delete cascade)
                     partition by range (id);
                 create table child_low partition of child for values from (0) to (10);
                 insert into child values (1, 1)",
            )
            .await
            .unwrap();
        let (app, id) = connected(&db).await;
        let columns = ["id", "v"];
        let other = db.client().await;
        // Also a partition of the table itself, when no row goes there.
        let lock = "begin; lock table child_low, high in access exclusive mode";
        other.batch_execute(lock).await.unwrap();
        let at_once = async {
            let done = import(&db, same("csv", "t", &columns), "id,v\n2,new\n").await;
            assert_eq!(done.unwrap(), outcome(1));
            for update in [true, false] {
                let request = matching("t", &columns, &["id"], update);
                let done = import(&db, request, "id,v\n1,new\n").await.unwrap();
                assert_eq!(done.updated + done.kept, 1);
            }
            let path = format!("/api/connections/{id}/imports/target?schema=public&table=t");
            app.get(&path).await.ok();
            begin(&db, replace("t", &columns)).await.unwrap()
        };
        // Beginning gives up after 3 seconds and fails here by itself. Only `finish` waits for ever,
        // so this limit can leave a busy computer enough time.
        let at_once = tokio::time::timeout(Duration::from_secs(30), at_once).await;
        let begun = at_once.expect("something waits for the lock");
        begun.part(0, b"id,v\n3,new\n").await.unwrap();
        let ((), done) = tokio::join!(
            async {
                until(&client, &waiting(1)).await;
                other.batch_execute("rollback").await.unwrap();
            },
            begun.finish(1)
        );
        assert_eq!(done.unwrap(), replaced(1, 2));
        assert_eq!(texts(&client, "select * from child").await, Vec::<String>::new());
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
        let skipped = "A trigger of the table skipped every row of the file, so nothing was \
                       replaced.";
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

/// The old rows would be gone for new ones that are somewhere else, or stay beside them.
#[tokio::test]
async fn a_table_whose_rows_go_elsewhere_is_not_replaced() {
    both(|db| async move {
        let client = db.client().await;
        let name = &db.config.database;
        client
            .batch_execute(&format!(
                "create extension postgres_fdw;
                 create server far foreign data wrapper postgres_fdw
                     options (host '127.0.0.1', dbname '{name}');
                 create user mapping for postgres server far
                     options (user 'postgres', password 'test')"
            ))
            .await
            .unwrap();
        let create = "drop table if exists t cascade; drop table if exists far, log, spare;
                      create table log(a int); create table far(a int);
                      create table t(a int) partition by range (a);
                      create table t1 partition of t for values from (0) to (10);
                      create table t2 partition of t for values from (10) to (20)
                          partition by range (a);
                      insert into t values (1), (2);
                      create rule off as on insert to t do instead insert into log values (new.a);
                      alter table t disable rule off;";
        let rule = "This table has a rule for INSERT, which could send the new rows elsewhere, so \
                    the table cannot be replaced.";
        let foreign = "A partition of this table is a foreign table. Nobody can lock its rows from \
                       here, so the table cannot be replaced.";
        let changes = [
            ("create rule r as on insert to t do instead insert into log values (new.a)", rule),
            ("create rule r as on insert to t do also insert into log values (new.a)", rule),
            (
                "create foreign table t3 partition of t2 for values from (10) to (20)
                     server far options (table_name 'far')",
                foreign,
            ),
            ("alter table t enable rule off", rule),
            ("alter table t enable always rule off", rule),
        ];
        for level in LEVELS {
            set_isolation(&db, &client, level).await;
            for (change, reason) in changes {
                client.batch_execute(create).await.unwrap();
                let begun = begin(&db, replace("t", &["a"])).await.unwrap();
                begun.part(0, b"a\n3\n4\n").await.unwrap();
                client.batch_execute(change).await.unwrap();
                let message = refused(begun.finish(1).await);
                assert_eq!(message, format!("{CHANGED} Import the file again. ({reason})"));
                assert_eq!(refused(begin(&db, replace("t", &["a"])).await), reason);
                let rows = texts(&client, "select * from t order by a").await;
                assert_eq!(rows, ["(1)", "(2)"], "{level}: {change}");
                // Appending takes nothing away.
                let done = import(&db, same("csv", "t", &["a"]), "a\n5\n").await;
                assert_eq!(done.unwrap().inserted, 1, "{change}");
            }
        }

        // Which rules work depends on the session, and a rule that does not takes no row away.
        client.batch_execute(create).await.unwrap();
        let done = import(&db, replace("t", &["a"]), "a\n3\n").await;
        assert_eq!(done.unwrap(), replaced(1, 2));
        client.batch_execute("alter table t enable replica rule off").await.unwrap();
        let done = import(&db, replace("t", &["a"]), "a\n4\n").await;
        assert_eq!(done.unwrap(), replaced(1, 1));
        let replica = format!("alter database {name} set session_replication_role = 'replica'");
        client.batch_execute(&replica).await.unwrap();
        assert_eq!(refused(begin(&db, replace("t", &["a"])).await), rule);
        client.batch_execute("alter table t enable rule off").await.unwrap();
        let done = import(&db, replace("t", &["a"]), "a\n5\n").await;
        assert_eq!(done.unwrap(), replaced(1, 1));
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
                 create trigger note before insert or delete on t execute function note();
                 create trigger note_too before update on t execute function note()",
            )
            .await
            .unwrap();
        let writer = db.client().await;
        let insert = "INSERT INTO \"public\".\"t\" (\"id\", \"v\")\nSELECT r.c1, r.c2\n\
                      FROM pg_temp.rustgres_import AS i\n\
                      CROSS JOIN LATERAL pg_catalog.json_to_record(i.data) \
                      AS r(c1 integer, c2 pg_catalog.text)";
        let explain = "EXPLAIN (ANALYZE, TIMING OFF, FORMAT JSON) \
                       -- ANALYZE runs the INSERT, and tells what became of the rows.";
        let cases = [
            (json!(null), insert.to_owned()),
            (
                json!({ "rows": "match", "key": ["id"], "update": true }),
                format!(
                    "{explain}\n{insert}\nON CONFLICT (\"id\") DO UPDATE SET \"v\" = EXCLUDED.\"v\"\n\
                     RETURNING 1"
                ),
            ),
            (
                json!({ "rows": "match", "key": ["id"], "update": false }),
                format!("{explain}\n{insert}\nON CONFLICT (\"id\") DO NOTHING\nRETURNING 1"),
            ),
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
            // An INSERT that may update calls the triggers for both.
            ran.dedup();
            if first != ran[0] {
                ran.insert(0, first.to_owned());
            }
            assert_eq!(ran.join(";\n"), sql, "{existing}");
        }
    })
    .await;
}

#[tokio::test]
async fn rows_with_the_same_key_are_updated() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table t(id int primary key, a text, b text, c text default 'default');
                 create table child(id int references t on delete cascade)",
            )
            .await
            .unwrap();
        for level in LEVELS {
            set_isolation(&db, &client, level).await;
            let start = "truncate t cascade; insert into t values (1, 'old', 'old', 'old'),
                         (2, 'old', 'old', 'old'), (3, 'old', 'old', 'old');
                         insert into child values (1)";
            client.batch_execute(start).await.unwrap();
            let request = matching("t", &["b", "id", "a"], &["id"], true);
            let import = begin(&db, request).await.unwrap();
            import.part(0, b"b,id,a\nnew,01,\nnew,4,new\nnew,5,new\n").await.unwrap();
            let meanwhile = "insert into t values (5, 'meanwhile', 'meanwhile', 'meanwhile')";
            client.batch_execute(meanwhile).await.unwrap();
            let done = import.finish(1).await.unwrap();
            let expected = Outcome { read: 3, inserted: 1, updated: 2, ..Outcome::default() };
            assert_eq!(done, expected, "{level}");
            let rows = texts(&client, "select * from t order by id").await;
            let expected = [
                "(1,,new,old)",
                "(2,old,old,old)",
                "(3,old,old,old)",
                "(4,new,new,default)",
                "(5,new,new,meanwhile)",
            ];
            assert_eq!(rows, expected, "{level}");
            assert_eq!(texts(&client, "select * from child").await, ["(1)"]);
        }
        // A constraint undoes what was updated already.
        client.batch_execute("alter table t add check (a <> 'bad')").await.unwrap();
        let request = matching("t", &["id", "a"], &["id"], true);
        let fail = postgres(import(&db, request, "id,a\n2,x\n3,bad\n").await);
        assert_eq!(fail.sqlstate.as_deref(), Some("23514"));
        let rows = texts(&client, "select a from t where id in (2, 3)").await;
        assert_eq!(rows, ["(old)", "(old)"]);
    })
    .await;
}

/// A name that an object lacks is no wish to clear the value in the table.
#[tokio::test]
async fn an_update_does_not_clear_what_a_row_does_not_name() {
    both(|db| async move {
        let client = db.client().await;
        let create = "drop table if exists t; create table t(id int primary key, a text, b text);
                      insert into t values (1, 'a', 'b'), (2, 'a', 'b'), (3, 'a', 'b')";
        let rows = [
            "{\"id\":1,\"a\":\"new\"}",
            "{\"id\":2,\"b\":\"new\"}",
            "{\"id\":3,\"a\":null,\"b\":\"new\"}",
            "{\"a\":\"new\",\"b\":\"new\"}",
        ];
        let lacks = |name: &str| {
            format!(
                "The row has no \"{name}\", and updating would clear it. Write null to do that."
            )
        };
        let (a, b) = (lacks("a"), lacks("b"));
        let id = "The row has no \"id\", which is needed to find the row to update.";
        for (format, file) in
            [("jsonl", rows.join("\n")), ("json", format!("[{}]", rows.join(",\n")))]
        {
            let request = |update: bool| {
                let mut request = matching("t", &["id", "a", "b"], &["id"], update);
                request["format"] = json!({ "type": format });
                request
            };
            let expected = [(1, 1, "b", &*b), (2, 2, "a", &*a), (4, 4, "id", id)];
            client.batch_execute(create).await.unwrap();
            let problems = invalid(import(&db, request(true), &file).await);
            assert_eq!((problems.rows, listed(&problems)), (3, expected.to_vec()));
            let done = import(&db, skipping(request(true)), &file).await.unwrap();
            assert_eq!((done.read, done.updated, done.invalid), (4, 1, problems));
            let all = "select * from t order by id";
            assert_eq!(texts(&client, all).await, ["(1,a,b)", "(2,a,b)", "(3,,new)"]);

            // Without an update nothing is cleared, so a missing value is just NULL.
            let file = "{\"id\":1,\"a\":\"new\"}\n{\"id\":5,\"b\":\"new\"}";
            let mut leave = request(false);
            leave["format"] = json!({ "type": "jsonl" });
            let done = import(&db, leave, file).await.unwrap();
            assert_eq!((done.inserted, done.kept), (1, 1));
            assert_eq!(texts(&client, "select * from t where id = 5").await, ["(5,,new)"]);
        }
        // The key is known by the name of the column, and the message has the one in the file.
        let mut renamed = request("jsonl", "t", &[("nr", "id"), ("id", "a")]);
        renamed["existing"] = json!({ "rows": "match", "key": ["id"], "update": true });
        let problems = invalid(import(&db, renamed, "{\"id\":\"x\"}\n{\"nr\":1}").await);
        let nr = "The row has no \"nr\", which is needed to find the row to update.";
        assert_eq!(listed(&problems), [(1, 1, "nr", nr), (2, 2, "id", &*lacks("id"))]);

        let mut csv = request("csv", "t", &[("column_1", "id"), ("column_2", "a")]);
        csv["existing"] = json!({ "rows": "match", "key": ["id"], "update": true });
        csv["format"] = json!({ "type": "csv", "header": false });
        let done = import(&db, csv.clone(), "1,").await.unwrap();
        assert_eq!(done.updated, 1);
        assert_eq!(texts(&client, "select a from t where id = 1").await, ["()"]);
        csv["columns"][1]["from"] = json!("column_3");
        let message = refused(import(&db, csv, "1,new").await);
        assert_eq!(message, "The file has no column \"column_3\".");
    })
    .await;
}

#[tokio::test]
async fn rows_with_the_same_key_are_kept() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(id int primary key, a text)").await.unwrap();
        for level in LEVELS {
            set_isolation(&db, &client, level).await;
            let start = "truncate t; insert into t values (1, 'old'), (2, 'old')";
            client.batch_execute(start).await.unwrap();
            let import = begin(&db, matching("t", &["id", "a"], &["id"], false)).await.unwrap();
            import.part(0, b"id,a\n1,new\n4,new\n5,new\n").await.unwrap();
            let meanwhile = "insert into t values (5, 'meanwhile')";
            client.batch_execute(meanwhile).await.unwrap();
            let done = import.finish(1).await.unwrap();
            let expected = Outcome { read: 3, inserted: 1, kept: 2, ..Outcome::default() };
            assert_eq!(done, expected, "{level}");
            let rows = texts(&client, "select * from t order by id").await;
            assert_eq!(rows, ["(1,old)", "(2,old)", "(4,new)", "(5,meanwhile)"], "{level}");
        }
        // Nothing but the key is enough here.
        let request = matching("t", &["id"], &["id"], false);
        let done = import(&db, request, "id\n1\n6\n").await.unwrap();
        assert_eq!((done.inserted, done.kept), (1, 1));
    })
    .await;
}

#[tokio::test]
async fn keys_of_several_columns_in_any_order() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create table t(a int, \"b \"\"c\" text, v text, unique (a, \"b \"\"c\"));
                 insert into t values (1, 'x', 'old'), (1, 'y', 'old')",
            )
            .await
            .unwrap();
        for key in [["a", "b \"c"], ["b \"c", "a"]] {
            let mut request = matching("t", &[], &key, true);
            request["columns"] = json!([
                { "from": "v", "to": "v" }, { "from": "B", "to": "b \"c" }, { "from": "A", "to": "a" }
            ]);
            let done = import(&db, request.clone(), "A,B,v\n1,x,new\n2,x,new\n").await.unwrap();
            assert_eq!(done.read, done.inserted + done.updated);
            let problems = repeated(import(&db, request, "A,B,v\n1,x,\n2,x,\n1,y,\n1,x,\n").await);
            assert_eq!(listed(&problems), [(4, 5, "B, A", "The same key is in line 2.")]
                .map(|(row, line, _, message)| {
                    let names = if key[0] == "a" { "A, B" } else { "B, A" };
                    (row, line, names, message)
                }));
        }
        let rows = texts(&client, "select * from t order by a, 2").await;
        assert_eq!(rows, ["(1,x,new)", "(1,y,old)", "(2,x,new)"]);
        // Part of a key is no key.
        for key in [&["a"][..], &["a", "a"], &["a", "b \"c", "v"], &[]] {
            let message = refused(begin(&db, matching("t", &["a", "b \"c", "v"], key, true)).await);
            assert_eq!(message, format!("{NO_KEY} {}.", key.join(", ")));
        }
    })
    .await;
}

const NO_KEY: &str =
    "No primary key or unique constraint that can be used has exactly these columns:";

#[tokio::test]
async fn a_key_twice_in_the_file_is_an_error() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create collation ci (provider = icu, locale = 'und-u-ks-level2',
                                      deterministic = false);
                 create domain label as text collate ci;
                 create type pair as (a int, b int)",
            )
            .await
            .unwrap();
        // The definition of the key, a file, and the repeated rows with the first line of each.
        let cases = [
            ("k int primary key", "1\n01\n2\n+1\n", vec![(2, 2), (4, 2)]),
            ("k numeric(3,1) unique", "1.51\n1.5\n1.6\n", vec![(2, 2)]),
            ("k char(3) unique", "a\n\"a \"\nb\n", vec![(2, 2)]),
            ("k text unique", "a\nA\n\"a \"\n", vec![]),
            ("k text collate ci unique", "b\na\nA\nB\n", vec![(3, 3), (4, 2)]),
            ("k label unique", "a\nA\n", vec![(2, 2)]),
            // The index can have another collation than the column, and a column two indexes.
            ("k text); create unique index on t(k collate ci", "a\nA\n", vec![(2, 2)]),
            ("k text unique); create unique index on t(k collate ci", "a\nA\n", vec![(2, 2)]),
            (
                "k text collate ci unique); create unique index on t(k collate \"C\"",
                "a\nA\n",
                vec![(2, 2)],
            ),
            ("k text); create unique index on t(k text_pattern_ops", "a\na\n", vec![(2, 2)]),
            ("k jsonb unique", "\"{\"\"a\"\":1}\"\n\"{ \"\"a\"\": 1 }\"\n", vec![(2, 2)]),
            ("k int[] unique", "{1}\n[1:1]={1}\n[2:2]={1}\n{ 1 }\n", vec![(2, 2), (4, 2)]),
            ("k int unique", "1\n\n\n", vec![]),
            ("k int unique nulls not distinct", "1\n\n\n1\n", vec![(3, 3), (4, 2)]),
            // A pair of nothing is something.
            ("k pair unique", "\"(,)\"\n\"(,)\"\n\n\n", vec![(2, 2)]),
        ];
        for (key, lines, expected) in cases {
            for update in [true, false] {
                let setup = format!("drop table if exists t; create table t(v text, {key})");
                client.batch_execute(&setup).await.unwrap();
                let rows: String = lines.lines().map(|line| format!("x,{line}\n")).collect();
                let request = matching("t", &["v", "k"], &["k"], update);
                let done = import(&db, request, &format!("v,k\n{rows}")).await;
                let count = texts(&client, "select count(*) from t").await.concat();
                if expected.is_empty() {
                    assert_eq!(done.unwrap(), outcome(lines.lines().count() as u64), "{key}");
                    continue;
                }
                let problems = repeated(done);
                let messages: Vec<_> = expected
                    .iter()
                    .map(|(row, line)| (*row, row + 1, format!("The same key is in line {line}.")))
                    .collect();
                let messages: Vec<_> =
                    messages.iter().map(|(row, line, m)| (*row, *line, "k", m.as_str())).collect();
                assert_eq!(listed(&problems), messages, "{key}");
                assert_eq!(problems.rows, expected.len() as u64, "{key}");
                assert_eq!(count, "(0)", "{key}");
            }
        }

        let file: String = (0..3000).map(|n| format!("x,{}\n", n % 1500)).collect();
        client.batch_execute("drop table t; create table t(v text, k int unique)").await.unwrap();
        let request = matching("t", &["v", "k"], &["k"], true);
        let problems = repeated(import(&db, request, &format!("v,k\n{file}")).await);
        assert_eq!((problems.rows, problems.first.len()), (1500, 1000));
        assert_eq!(listed(&problems)[999], (2500, 2501, "k", "The same key is in line 1001."));
    })
    .await;
}

/// Only the INSERT knows the keys that a trigger makes.
#[tokio::test]
async fn keys_that_a_trigger_makes_equal() {
    both(|db| async move {
        let client = db.client().await;
        let create = "drop table if exists t;
                      create table t(mail text primary key, n int); insert into t values ('old', 0);
                      create or replace function f() returns trigger language plpgsql
                          as $$ begin new.mail = lower(new.mail); return new; end $$;
                      create trigger f before insert on t for each row execute function f()";
        let file = "mail,n\nNew,1\nnew,2\nOLD,3\n";
        let by_mail = |update| matching("t", &["mail", "n"], &["mail"], update);
        client.batch_execute(create).await.unwrap();
        let message = refused(import(&db, by_mail(true), file).await);
        let expected = "A trigger of the table gave several rows of the file the same key, so \
                        nothing was written. (ON CONFLICT DO UPDATE command cannot affect row a \
                        second time)";
        assert_eq!(message, expected);
        assert_eq!(texts(&client, "select * from t").await, ["(old,0)"]);
        // The table has the key of the second row once the first one is in it.
        let done = import(&db, by_mail(false), file).await.unwrap();
        assert_eq!(done, Outcome { read: 3, inserted: 1, kept: 2, ..Outcome::default() });
        assert_eq!(texts(&client, "select * from t order by n").await, ["(old,0)", "(new,1)"]);

        // Without such a trigger, only Postgres knows what was wrong.
        let policy =
            "drop table if exists two; create table two(n int); insert into two values (1), (2);
             alter table t disable trigger f; alter table t enable row level security;
             create policy p on t using (true) with check (n = (select n from two))";
        client.batch_execute(policy).await.unwrap();
        let limited = role(&db, &client, "grant select, insert, update on t, two to ROLE").await;
        let fail = postgres(import(&limited, by_mail(true), "mail,n\nx,1\n").await);
        assert_eq!(fail.sqlstate.as_deref(), Some("21000"));
        assert!(!fail.message.contains("trigger"), "{}", fail.message);
        drop_role(&client, &limited).await;
        client.batch_execute("alter table t enable trigger f").await.unwrap();

        // The code of this error has other reasons too.
        let other = "create or replace function f() returns trigger language plpgsql
                         as $$ begin new.n = (select generate_series(1, 2)); return new; end $$";
        client.batch_execute(other).await.unwrap();
        let fail = postgres(import(&db, by_mail(true), file).await);
        assert_eq!(fail.sqlstate.as_deref(), Some("21000"));
    })
    .await;
}

#[tokio::test]
async fn only_real_keys_are_offered() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                // An index that takes values for equal that are not equal for anybody else.
                "create function near(int, int) returns bool language sql immutable
                     as 'select $1 / 10 = $2 / 10';
                 create function compare(int, int) returns int language sql immutable
                     as 'select $1 / 10 - $2 / 10';
                 create operator ~= (leftarg = int, rightarg = int, function = near);
                 create operator class tens for type int using btree
                     as operator 3 ~=, function 1 compare(int, int)",
            )
            .await
            .unwrap();
        let good = [
            "alter table t add primary key (k)",
            "alter table t add unique (k)",
            "create unique index on t(k)",
            "create unique index on t(k desc) include (v)",
            "alter table t add unique (k); create unique index on t(k) where k > 1",
            // These rules do nothing here.
            "alter table t add primary key (k); create rule r as on insert to t do also select 1;
             alter table t disable rule r",
            "alter table t add primary key (k); create rule r as on insert to t do also select 1;
             alter table t enable replica rule r",
        ];
        let bad = [
            "create index on t(k)",
            "create unique index on t(k) where k > 1",
            "create unique index on t((k + 1))",
            "create unique index on t(k, (v || 'x'))",
            "alter table t add unique (k) deferrable",
            "alter table t add unique (k) deferrable initially deferred",
            // Postgres would use both, and fail.
            "alter table t add unique (k); alter table t add unique (k) deferrable",
            "create unique index on t(k, v)",
            "create unique index on t(k tens)",
            "alter table t add exclude using btree (k with =)",
            // Left behind by a CREATE INDEX that failed.
            "create unique index on t(k); update pg_index set indisvalid = false
             where indrelid = 't'::regclass",
            // Postgres refuses to match rows then, for UPDATE even when the rule is disabled.
            "alter table t add primary key (k); create rule r as on update to t do also select 1",
            "alter table t add primary key (k); create rule r as on update to t do also select 1;
             alter table t disable rule r",
            "alter table t add primary key (k); create rule r as on insert to t do also select 1",
            "alter table t add primary key (k); create rule r as on insert to t do also select 1;
             alter table t enable always rule r",
        ];
        for (index, expected) in good.map(|i| (i, true)).into_iter().chain(bad.map(|i| (i, false)))
        {
            let setup = format!("drop table if exists t; create table t(k int, v text); {index}");
            client.batch_execute(&setup).await.unwrap();
            for update in [true, false] {
                let begun = begin(&db, matching("t", &["k", "v"], &["k"], update)).await;
                if expected {
                    let begun = begun.unwrap();
                    begun.part(0, b"k,v\n1,a\n").await.unwrap();
                    begun.finish(1).await.unwrap();
                } else {
                    assert_eq!(refused(begun), format!("{NO_KEY} k."), "{index}");
                }
            }
        }
    })
    .await;
}

#[tokio::test]
async fn the_key_must_be_imported() {
    both(|db| async move {
        let client = db.client().await;
        let create = "create table t(a int, b int, v text, unique (a, b))";
        client.batch_execute(create).await.unwrap();
        let why = async |columns: &[&str], update| {
            refused(begin(&db, matching("t", columns, &["a", "b"], update)).await)
        };
        for update in [true, false] {
            let message = "Rows cannot be matched without a value for the column b.";
            assert_eq!(why(&["a", "v"], update).await, message);
        }
        let message = "There is no column to update besides the key.";
        assert_eq!(why(&["a", "b"], true).await, message);
    })
    .await;
}

/// The rows that a trigger skips are in none of the numbers.
#[tokio::test]
async fn counts_are_exact() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create function skip() returns trigger language plpgsql as
                     $$ begin if new.v = 'skip' then return null; end if; return new; end $$;
                 create function change() returns trigger language plpgsql as
                     $$ begin new.v = new.v || '!'; return new; end $$;
                 create function move() returns trigger language plpgsql as
                     $$ begin new.id = new.id + 5; return new; end $$",
            )
            .await
            .unwrap();
        let tables = [
            "create table t(id int primary key, v text);",
            "create table t(id int primary key, v text) partition by range (id);
             create table low partition of t for values from (0) to (3);
             create table high(v text, id int not null);
             alter table t attach partition high for values from (3) to (90);",
        ];
        // What happens, then the numbers of rows inserted and updated, or inserted and kept.
        let cases = [
            ("", (2, 3), (2, 3)),
            ("before insert or update on t for each row execute function change()", (2, 3), (2, 3)),
            ("after insert or update on t for each row execute function change()", (2, 3), (2, 3)),
            ("before insert on t for each row execute function move()", (5, 0), (5, 0)),
            ("before insert on t for each row execute function skip()", (1, 2), (1, 2)),
            ("before update on t for each row execute function skip()", (2, 2), (2, 3)),
            // Nobody can tell which of the two a skipped row would have been, so `updated` has
            // both.
            ("before insert or update on t for each row execute function skip()", (0, 3), (1, 2)),
        ];
        let file = "id,v\n1,new\n2,skip\n3,new\n4,new\n5,skip\n";
        for create in tables {
            for (trigger, updating, keeping) in cases {
                // Postgres does not let a trigger send a row to another partition.
                if create.contains("partition") && trigger.contains("move") {
                    continue;
                }
                for update in [true, false] {
                    let trigger = match trigger {
                        "" => String::new(),
                        _ => format!("create trigger a {trigger}"),
                    };
                    let setup = format!(
                        "drop table if exists t; {create} {trigger};
                         alter table t disable trigger all;
                         insert into t select n, 'old' from generate_series(1, 3) n;
                         alter table t enable trigger all"
                    );
                    client.batch_execute(&setup).await.unwrap();
                    let request = matching("t", &["id", "v"], &["id"], update);
                    let done = import(&db, request, file).await.unwrap();
                    let (inserted, updated, kept) = match update {
                        true => (updating.0, updating.1, 0),
                        false => (keeping.0, 0, keeping.1),
                    };
                    let expected =
                        Outcome { read: 5, inserted, updated, kept, ..Outcome::default() };
                    assert_eq!(done, expected, "{create} {trigger} {update}");
                }
            }
        }

        // A trigger of a partition alone counts too.
        let setup = format!(
            "drop table t; {} insert into t select n, 'old' from generate_series(1, 3) n;
             create trigger a before update on high for each row execute function skip()",
            tables[1]
        );
        client.batch_execute(&setup).await.unwrap();
        let request = matching("t", &["id", "v"], &["id"], true);
        let done = import(&db, request, "id,v\n1,new\n3,skip\n4,new\n").await.unwrap();
        let expected = Outcome { read: 3, inserted: 1, updated: 1, ..Outcome::default() };
        assert_eq!(done, expected);
    })
    .await;
}

#[tokio::test]
async fn a_role_without_update_is_told() {
    both(|db| async move {
        let client = db.client().await;
        let create = "create table t(id int primary key, a text, b text);
                      insert into t values (1, 'old', 'old')";
        client.batch_execute(create).await.unwrap();
        let limited = role(&db, &client, "grant insert on t to ROLE").await;
        let grant = async |what: &str| {
            let sql = format!("grant {what} on t to {}", limited.config.user);
            client.batch_execute(&sql).await.unwrap();
        };
        let request = |update| matching("t", &["id", "a", "b"], &["id"], update);
        let why = async |update| refused(begin(&limited, request(update)).await);
        let unreadable = "This role may not read the column id, which is needed to match rows.";
        assert_eq!(why(false).await, unreadable);
        assert_eq!(why(true).await, unreadable);
        grant("select (id)").await;
        let file = "id,a,b\n1,new,new\n2,new,new\n";
        let done = import(&limited, request(false), file).await.unwrap();
        assert_eq!((done.inserted, done.kept), (1, 1));
        assert_eq!(why(true).await, "This role may not update the column a.");
        grant("update (a)").await;
        assert_eq!(why(true).await, "This role may not update the column b.");
        grant("update (b)").await;
        // Postgres asks for this too, because the new values are read.
        let message = "This role may not read the column a, which is needed to update it.";
        assert_eq!(why(true).await, message);
        grant("select (a, b)").await;
        let done = import(&limited, request(true), file).await.unwrap();
        assert_eq!((done.inserted, done.updated), (0, 2));
        drop_role(&client, &limited).await;
    })
    .await;
}

/// Without its index, Postgres could not match the rows, or would match others.
#[tokio::test]
async fn a_key_that_changed_meanwhile_is_noticed() {
    both(|db| async move {
        let client = db.client().await;
        let collation = "create collation ci (provider = icu, locale = 'und-u-ks-level2',
                                              deterministic = false)";
        client.batch_execute(collation).await.unwrap();
        let changes = [
            "drop index k",
            "drop index k; create unique index k on t(k) where v is null",
            "drop index k; alter table t add constraint k unique (k) deferrable",
            "drop index k; create unique index k on t(k, v)",
            "drop index k; create index k on t(k)",
            "alter table t add constraint late unique (k) deferrable",
            "create rule r as on update to t do also select 1",
        ];
        for level in LEVELS {
            set_isolation(&db, &client, level).await;
            for update in [true, false] {
                let begun = async |file: &str| {
                    let create = "drop table if exists t; create table t(k text, v text);
                                  create unique index k on t(k); insert into t values ('a', 'old')";
                    client.batch_execute(create).await.unwrap();
                    let request = matching("t", &["k", "v"], &["k"], update);
                    let import = begin(&db, request).await.unwrap();
                    import.part(0, file.as_bytes()).await.unwrap();
                    import
                };
                for change in changes {
                    let import = begun("k,v\na,new\nb,new\n").await;
                    client.batch_execute(change).await.unwrap();
                    let message = refused(import.finish(1).await);
                    let expected = format!("{CHANGED} Import the file again. ({NO_KEY} k.)");
                    assert_eq!(message, expected, "{level}: {change}");
                    assert_eq!(texts(&client, "select * from t").await, ["(a,old)"]);
                }
                // The key means something else now, so other rows repeat it.
                let import = begun("k,v\nb,new\nB,new\n").await;
                let change = "drop index k; create unique index k on t(k collate ci)";
                client.batch_execute(change).await.unwrap();
                assert_eq!(repeated(import.finish(1).await).rows, 1, "{level}");
                // Another index on the same column works as well.
                let import = begun("k,v\nb,new\nB,new\n").await;
                let change = "drop index k; alter table t add constraint other primary key (k)";
                client.batch_execute(change).await.unwrap();
                assert_eq!(import.finish(1).await.unwrap(), outcome(2), "{level}");
            }
        }
    })
    .await;
}

#[tokio::test]
async fn invalid_rows_are_skipped_when_asked() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(RAISING).await.unwrap();
        for (kind, last) in SLOW_WAY {
            let create = format!(
                "drop table if exists t; create table t(v varchar(3), n {kind}, x \"char\");
                 insert into t values ('old')"
            );
            client.batch_execute(&create).await.unwrap();
            // Wrong lengths, wrong values, and texts that Postgres would cut.
            let file = "v,n,x\nabc,1,\nabcd,1,\nab,x,\n1\n,2,yy\nabcd,x,\n \n1,2,3,4\nd,,y\n"
                .to_owned()
                + &last.replace('\n', ",\n");
            let request = same("csv", "t", &["v", "n", "x"]);
            let problems = invalid(import(&db, request.clone(), &file).await);
            assert_eq!(problems.rows, 7 + u64::from(!last.is_empty()), "{kind}");
            for existing in ["keep", "replace"] {
                let mut request = skipping(request.clone());
                request["existing"] = json!({ "rows": existing });
                let done = import(&db, request, &file).await.unwrap();
                let deleted = if existing == "replace" { 3 } else { 0 };
                let read = 2 + problems.rows;
                let invalid = problems.clone();
                let expected =
                    Outcome { read, inserted: 2, deleted, invalid, ..Outcome::default() };
                assert_eq!(done, expected, "{kind}");
            }
            let rows = texts(&client, "select * from t").await;
            assert_eq!(rows, ["(abc,1,)", "(d,,y)"], "{kind}");
            // With nothing left, there is nothing to replace the rows with.
            let mut request = skipping(request);
            request["existing"] = json!({ "rows": "replace" });
            let done = import(&db, request, "v,n,x\nabcd,1,\n1\n").await.unwrap();
            assert_eq!((done.read, done.invalid.rows), (2, 2));
            assert_eq!((done.inserted, done.deleted), (0, 0));
            let rows = texts(&client, "select * from t").await;
            assert_eq!(rows, ["(abc,1,)", "(d,,y)"], "{kind}");
        }

        // A name that no valid row has is still a mistake.
        let request = skipping(same("jsonl", "t", &["v", "n"]));
        let file = "{\"v\":\"a\"}\n[]\n{\"v\":\"abcd\"}\n";
        let message = refused(import(&db, request.clone(), file).await);
        assert_eq!(message, "The file has no column \"n\".");
        let done = import(&db, request, "[]\n1\n").await.unwrap();
        assert_eq!((done.read, done.inserted, done.invalid.rows), (2, 0, 2));
    })
    .await;
}

#[tokio::test]
async fn skipped_rows_do_not_count_as_repeated() {
    both(|db| async move {
        let client = db.client().await;
        let create = "create table t(id int primary key, v varchar(3));
                      insert into t values (1, 'old'), (2, 'old')";
        client.batch_execute(create).await.unwrap();
        let request = skipping(matching("t", &["id", "v"], &["id"], true));
        let file = "id,v\n1,long\n1,new\n2,long\n3,new\n4\n4,new\n";
        let done = import(&db, request.clone(), file).await.unwrap();
        assert_eq!((done.read, done.inserted, done.updated, done.invalid.rows), (6, 2, 1, 3));
        let rows = texts(&client, "select * from t order by id").await;
        assert_eq!(rows, ["(1,new)", "(2,old)", "(3,new)", "(4,new)"]);
        // With triggers that could have skipped rows, only the number of valid ones tells that they
        // did not.
        let trigger = "create function same() returns trigger language plpgsql
                           as $$ begin return new; end $$;
                       create trigger same before insert or update on t
                           for each row execute function same()";
        client.batch_execute(trigger).await.unwrap();
        let file = "id,v\n1,long\n1,new\n9,new\n8,new\n";
        let done = import(&db, request.clone(), file).await.unwrap();
        assert_eq!((done.read, done.inserted, done.updated, done.invalid.rows), (4, 2, 1, 1));
        // Repeated rows are not invalid. Nobody can tell which one is meant.
        let problems = repeated(import(&db, request, "id,v\n5,long\n5,a\n5,b\n").await);
        assert_eq!(listed(&problems), [(3, 4, "id", "The same key is in line 3.")]);
        assert_eq!(texts(&client, "select count(*) from t").await, ["(6)"]);
    })
    .await;
}

#[tokio::test]
async fn a_constraint_stops_it_even_so() {
    both(|db| async move {
        let client = db.client().await;
        for (columns, value, state) in
            [("a int check (a < 10)", "10", "23514"), ("a int unique", "1", "23505")]
        {
            let create = format!("drop table if exists t; create table t(b int, {columns})");
            client.batch_execute(&create).await.unwrap();
            let file = format!("b,a\n1,1\nx,2\n1,{value}\n");
            let request = skipping(same("csv", "t", &["b", "a"]));
            let fail = postgres(import(&db, request, &file).await);
            assert_eq!(fail.sqlstate.as_deref(), Some(state), "{columns}");
            assert_eq!(texts(&client, "select * from t").await, Vec::<String>::new());
        }
    })
    .await;
}

#[tokio::test]
async fn a_null_that_a_column_refuses_is_an_invalid_value() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(RAISING).await.unwrap();
        client.batch_execute("create domain filled as int not null").await.unwrap();
        let (app, id) = connected(&db).await;
        let null = "This column does not allow NULL.";
        let number = "invalid input syntax for type integer: \"x\"";
        // The last value makes Postgres 19 give up the quick way.
        for (kind, more) in [("int", None), ("lucky", Some((5, 6, "x", "unlucky")))] {
            let create = format!(
                "drop table if exists t; create table t(id int, n text not null, d filled, x {kind})"
            );
            client.batch_execute(&create).await.unwrap();
            let file = "id,n,d,x\n1,a,1,1\n2,,1,1\n3,b,,x\nx,,,1\n5,c,1,13\n";
            let mut expected = vec![
                (2, 3, "n", null),
                (3, 4, "d", null),
                (3, 4, "x", number),
                (4, 5, "id", number),
                (4, 5, "n", null),
                (4, 5, "d", null),
            ];
            expected.extend(more);
            let request = same("csv", "t", &["id", "n", "d", "x"]);
            let problems = invalid(import(&db, request.clone(), file).await);
            assert_eq!(listed(&problems), expected, "{kind}");
            let bad = 3 + more.iter().len() as u64;
            assert_eq!(problems.rows, bad);
            let done = import(&db, skipping(request.clone()), file).await.unwrap();
            assert_eq!((done.inserted, done.invalid), (5 - bad, problems));

            // Also when nothing else is wrong.
            let alone = invalid(import(&db, request.clone(), "id,n,d,x\n2,,1,1\n").await);
            assert_eq!(listed(&alone), [(1, 2, "n", null)], "{kind}");

            // The preview says the same.
            let body = json!({
                "format": { "type": "csv" }, "text": file, "last": true,
                "into": { "schema": "public", "table": "t", "columns": request["columns"] },
            });
            let path = format!("/api/connections/{id}/imports/preview");
            let answer = app.post(&path, body).await.ok().json();
            let warnings = expected.iter().map(|(row, _, column, message)| {
                json!({ "row": row, "column": column, "kind": "invalid", "message": message })
            });
            assert_eq!(answer["warnings"], warnings.collect::<Value>(), "{kind}");
        }

        // Texts need no function, so a role without PL/pgSQL can import them.
        let texts_only = "create table s(a text not null, b varchar);
                          revoke usage on language plpgsql from public";
        client.batch_execute(texts_only).await.unwrap();
        let limited = role(&db, &client, "grant insert on s to ROLE").await;
        let request = same("csv", "s", &["a", "b"]);
        let problems = invalid(import(&limited, request, "a,b\nx,\n,x\n").await);
        assert_eq!(listed(&problems), [(2, 3, "a", null)]);
        drop_role(&client, &limited).await;
        client.batch_execute("grant usage on language plpgsql to public").await.unwrap();

        // A trigger can fill the column, and a rule can send the row elsewhere.
        for change in [
            "create function fill() returns trigger language plpgsql
                 as $$ begin new.a = 'filled'; return new; end $$;
             create trigger fill before insert on s for each row execute function fill()",
            "drop trigger fill on s; truncate s;
             create table log(a text);
             create rule r as on insert to s do instead insert into log values ('filled')",
        ] {
            client.batch_execute(change).await.unwrap();
            let done = import(&db, same("csv", "s", &["a", "b"]), "a,b\n,x\n").await;
            assert_eq!(done.unwrap(), outcome(1), "{change}");
        }
    })
    .await;
}

/// Every new row would fail, so nobody has to send the file first.
#[tokio::test]
async fn a_needed_column_that_is_not_chosen_is_named() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create domain filled as int not null; create domain nested as filled;
                 create domain counted as int not null default 5;
                 create table t(id int primary key, a int not null, b int not null default 1,
                                c int generated always as identity, d counted, e filled, f int,
                                g nested, h int generated by default as identity,
                                i int not null generated always as (1) stored, j counted not null);
                 create function fill() returns trigger language plpgsql
                     as $$ begin new.id = 7; new.a = 7; return new; end $$",
            )
            .await
            .unwrap();
        let (app, id) = connected(&db).await;
        let required = async || -> Vec<String> {
            let path = format!("/api/connections/{id}/imports/target?schema=public&table=t");
            let target = app.get(&path).await.ok().json();
            let columns = target["columns"].as_array().unwrap().iter();
            let required = columns.filter(|column| column["required"] == true);
            required.map(|column| column["name"].as_str().unwrap().to_owned()).collect()
        };
        let needs = |name: &str| {
            format!("Every new row needs a value for the column {name}, but none was chosen.")
        };
        let all = ["id", "a", "e", "g"];
        assert_eq!(required().await, all);
        for missing in all {
            let chosen: Vec<&str> = all.into_iter().filter(|name| *name != missing).collect();
            for request in [same("csv", "t", &chosen), replace("t", &chosen)] {
                assert_eq!(refused(begin(&db, request).await), needs(missing));
            }
        }
        for update in [true, false] {
            let request = matching("t", &["id", "a", "e"], &["id"], update);
            assert_eq!(refused(begin(&db, request).await), needs("g"));
        }
        let done = import(&db, same("csv", "t", &all), "id,a,e,g\n1,2,3,4\n").await;
        assert_eq!(done.unwrap(), outcome(1));

        // A trigger comes too late for a domain, because the row cannot even be made.
        let trigger = "create trigger fill before insert on t for each row execute function fill()";
        client.batch_execute(trigger).await.unwrap();
        assert_eq!(required().await, ["e", "g"]);
        assert_eq!(refused(begin(&db, same("csv", "t", &["e"])).await), needs("g"));
        let done = import(&db, same("csv", "t", &["e", "g"]), "e,g\n3,4\n").await;
        assert_eq!(done.unwrap(), outcome(1));
        client.batch_execute("alter table t disable trigger fill").await.unwrap();
        assert_eq!(required().await, all);

        // What a rule does with a row is its own matter.
        let rule = "create rule r as on insert to t do instead nothing";
        client.batch_execute(rule).await.unwrap();
        assert_eq!(required().await, Vec::<String>::new());
        begin(&db, same("csv", "t", &["f"])).await.unwrap();
        client.batch_execute("alter table t disable rule r").await.unwrap();
        assert_eq!(required().await, all);
        assert_eq!(refused(begin(&db, same("csv", "t", &["f"])).await), needs("id"));
        let null = import(&db, same("csv", "t", &all), "id,a,e,g\n2,,3,4\n").await;
        assert_eq!(listed(&invalid(null))[0].2, "a");
    })
    .await;
}

#[tokio::test]
async fn more_than_a_thousand_are_counted() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute("create table t(a int)").await.unwrap();
        let file: String =
            (0..4000).map(|n| if n % 2 == 0 { format!("{n}\n") } else { "x\n".into() }).collect();
        let request = skipping(same("csv", "t", &["a"]));
        let done = import(&db, request, &format!("a\n{file}")).await.unwrap();
        assert_eq!((done.read, done.inserted, done.invalid.rows), (4000, 2000, 2000));
        assert_eq!(done.invalid.first.len(), 1000);
        assert_eq!(done.invalid.first[999].row, 2000);
        assert_eq!(texts(&client, "select count(*) from t").await, ["(2000)"]);
    })
    .await;
}

/// A type can judge the same value differently each time. Then nobody knows what was skipped.
#[tokio::test]
async fn a_type_that_changes_its_mind_stops_it() {
    both(|db| async move {
        let client = db.client().await;
        client
            .batch_execute(
                "create domain moody as int check (current_query() like 'DELETE%');
                 create table t(a moody)",
            )
            .await
            .unwrap();
        let message = refused(import(&db, skipping(same("csv", "t", &["a"])), "a\n1\n").await);
        assert!(message.starts_with("The same values were valid at one time"), "{message}");
        assert_eq!(texts(&client, "select * from t").await, Vec::<String>::new());
    })
    .await;
}

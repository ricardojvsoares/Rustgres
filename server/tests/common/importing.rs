//! Helpers for the tests of `pg/import.rs`.

use super::TestDb;
use rustgres::pg::import::{Import, ImportFail, Outcome, Problem, Problems, Request};
use serde_json::{Value, json};
use tokio_postgres::Client;

/// A request for a table in `public`. Each pair names a column of the file and one of the table.
pub fn request(format: &str, table: &str, columns: &[(&str, &str)]) -> Value {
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
pub fn same(format: &str, table: &str, columns: &[&str]) -> Value {
    request(format, table, &columns.iter().map(|name| (*name, *name)).collect::<Vec<_>>())
}

pub async fn begin(db: &TestDb, request: Value) -> Result<Import, ImportFail> {
    Import::begin(&db.config, serde_json::from_value::<Request>(request).unwrap()).await
}

/// Imports a file that arrives in one part.
pub async fn import(db: &TestDb, request: Value, file: &str) -> Result<Outcome, ImportFail> {
    let import = begin(db, request).await?;
    import.part(0, file.as_bytes()).await?;
    import.finish(1).await
}

/// Why something was refused.
#[track_caller]
pub fn refused<T>(result: Result<T, ImportFail>) -> String {
    match result {
        Err(ImportFail::Refused(message)) => message,
        Err(other) => panic!("another failure: {other:?}"),
        Ok(_) => panic!("it was not refused"),
    }
}

/// A condition: Rustgres has no connection to this database.
pub const NO_CONNECTION: &str = "NOT EXISTS (SELECT FROM pg_stat_activity
    WHERE datname = current_database() AND application_name = 'Rustgres')";

/// Everything that a query returns, as Postgres writes it.
pub async fn texts(client: &Client, sql: &str) -> Vec<String> {
    let sql = format!("SELECT coalesce(q::text, 'NULL') FROM ({sql}) q");
    client.query(&sql, &[]).await.unwrap().iter().map(|row| row.get(0)).collect()
}

pub fn outcome(read: u64) -> Outcome {
    Outcome { read, inserted: read, ..Outcome::default() }
}

/// What was wrong with the values of a file.
#[track_caller]
pub fn invalid(result: Result<Outcome, ImportFail>) -> Problems {
    match result {
        Err(ImportFail::Invalid(problems)) => problems,
        other => panic!("not a list of problems: {other:?}"),
    }
}

/// Each problem as row, line, column and message.
pub fn listed(problems: &Problems) -> Vec<(u64, u64, &str, &str)> {
    fn list(p: &Problem) -> (u64, u64, &str, &str) {
        (p.row, p.line, p.column.as_deref().unwrap_or("-"), p.message.as_str())
    }
    problems.first.iter().map(list).collect()
}

/// A domain that raises an error for the value 13, instead of only refusing it.
pub const RAISING: &str = "
    create function not_13(n int) returns bool language plpgsql
        as $$ begin if n = 13 then raise 'unlucky'; end if; return true; end $$;
    create domain lucky as int check (not_13(value));";

/// The type of a column `n`, and a last line that makes Postgres 19 give up the quick way.
pub const SLOW_WAY: [(&str, &str); 2] = [("int", ""), ("lucky", ",13\n")];

/// Makes new connections to this database keep the view of the data that they began with, or not.
pub async fn set_isolation(db: &TestDb, client: &Client, level: &str) {
    let name = &db.config.database;
    let sql = format!("alter database {name} set default_transaction_isolation = '{level}'");
    client.batch_execute(&sql).await.unwrap();
}

pub const CHANGED: &str = "The table was changed after this import began, so nothing was written.";

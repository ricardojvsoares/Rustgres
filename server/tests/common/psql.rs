//! Runs scripts with the real `psql`, which the containers of the test databases have.

use super::TestDb;

/// Gives a script to the `psql` of the database server, and returns its exit code and what it
/// said. `how` is what `psql` gets besides the database, with `{}` for the file.
pub async fn psql(db: &TestDb, script: &[u8], how: &str) -> (i32, String) {
    let client = db.client().await;
    let mut id = [0; 8];
    getrandom::fill(&mut id).unwrap();
    let file = format!("/tmp/{:x}.sql", u64::from_ne_bytes(id));
    let made = client.query_one("select lo_from_bytea(0, $1)", &[&script]).await.unwrap();
    let object: u32 = made.get(0);
    client.query("select lo_export($1, $2)", &[&object, &file]).await.unwrap();
    client.query("select lo_unlink($1)", &[&object]).await.unwrap();
    let (how, database) = (how.replace("{}", &file), &db.config.database);
    let command = format!(
        "copy (select 1) to program 'cd /tmp; psql -X -q -U postgres -d {database} {how} \
         > {file}.out 2>&1; echo $? > {file}.code'"
    );
    client.batch_execute(&command).await.unwrap();
    let read = "select pg_read_file($1 || '.code'), pg_read_binary_file($1 || '.out')";
    let row = client.query_one(read, &[&file]).await.unwrap();
    client.batch_execute(&format!("copy (select 1) to program 'rm {file}*'")).await.unwrap();
    let said = String::from_utf8_lossy(row.get(1)).into_owned();
    (row.get::<_, String>(0).trim().parse().unwrap(), said)
}

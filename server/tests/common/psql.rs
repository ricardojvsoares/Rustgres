//! Runs scripts with the real `psql`, which the containers of the test databases have.

use super::TestDb;
use std::{path::Path, process::Command, sync::OnceLock};
use tokio_postgres::Client;

/// Gives a script to the `psql` of the database server, and returns its exit code and what it
/// said. `how` is what `psql` gets besides the database, with `{}` for the file.
pub async fn psql(db: &TestDb, script: &[u8], how: &str) -> (i32, String) {
    let client = db.client().await;
    let file = put(&client, script).await;
    let how = how.replace("{}", &file);
    let database = &db.config.database;
    run(&client, &file, &format!("psql -X -q -U postgres -d {database} {how}")).await
}

/// Types each script into an interactive `psql` of its own, line by line, and returns what the
/// terminal showed. Fails when a `psql` ended or no longer listened before the last line.
pub async fn typed(db: &TestDb, scripts: &[Vec<u8>]) -> Vec<String> {
    let client = db.client().await;
    let script = scripts.join(&0);
    let (file, terminal) = (put(&client, &script).await, put(&client, terminal()).await);
    let database = &db.config.database;
    let command = format!(
        "export LC_ALL=C.UTF-8; chmod +x {terminal}; {terminal} {file} -X -U postgres -d {database} \
         -v \"PROMPT1=<ready>\" -v \"PROMPT2=<ready>\" -v \"PROMPT3=<ready>\"; code=$?; rm {terminal}; (exit $code)"
    );
    let (code, shown) = run(&client, &file, &command).await;
    let shown: Vec<String> = shown.split_terminator('\0').map(str::to_owned).collect();
    let last = scripts.get(shown.len() - 1).map(|script| String::from_utf8_lossy(script));
    assert_eq!(code, 0, "psql no longer listens: {last:?} showed {:?}", shown.last());
    shown
}

/// The program for `typed`, which stands alone, because the server has other libraries.
fn terminal() -> &'static [u8] {
    static PROGRAM: OnceLock<Vec<u8>> = OnceLock::new();
    PROGRAM.get_or_init(|| {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/common/terminal.c");
        let id = std::process::id();
        let program = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("terminal-{id}"));
        // Rust needs a C compiler too, so there is one.
        let mut compile = Command::new("cc");
        compile.arg("-static").arg("-o").arg(&program).arg(source).arg("-lutil");
        assert!(compile.status().unwrap().success());
        let bytes = std::fs::read(&program).unwrap();
        std::fs::remove_file(program).unwrap();
        bytes
    })
}

/// Writes a file on the database server and returns its name.
async fn put(client: &Client, bytes: &[u8]) -> String {
    let mut id = [0; 8];
    getrandom::fill(&mut id).unwrap();
    let file = format!("/tmp/{:x}.sql", u64::from_ne_bytes(id));
    let made = client.query_one("select lo_from_bytea(0, $1)", &[&bytes]).await.unwrap();
    let object: u32 = made.get(0);
    client.query("select lo_export($1, $2)", &[&object, &file]).await.unwrap();
    client.query("select lo_unlink($1)", &[&object]).await.unwrap();
    file
}

/// Runs a command on the database server, and removes `file` and what goes with it.
async fn run(client: &Client, file: &str, command: &str) -> (i32, String) {
    let command = format!("cd /tmp; ({command}) > {file}.out 2>&1; echo $? > {file}.code");
    let command = command.replace('\'', "''");
    client.batch_execute(&format!("copy (select 1) to program '{command}'")).await.unwrap();
    let read = "select pg_read_file($1 || '.code'), pg_read_binary_file($1 || '.out')";
    let row = client.query_one(read, &[&file]).await.unwrap();
    client.batch_execute(&format!("copy (select 1) to program 'rm {file}*'")).await.unwrap();
    let said = String::from_utf8_lossy(row.get(1)).into_owned();
    (row.get::<_, String>(0).trim().parse().unwrap(), said)
}

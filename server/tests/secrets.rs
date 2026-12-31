//! What the program prints, and what its types print, must not contain a secret.

mod common;

use common::{
    both,
    old::{VERSION_1, VERSION_2, contains},
};
use rustgres::{
    pg::connect::ConnConfig,
    store::{
        EditorTab, HistoryStatus, NewHistory, NewSavedQuery, SavedConnection, Secrets, SslMode,
        Store,
    },
};
use serde_json::{Value, json};
use std::{
    path::Path,
    process::{Child, Command, Output, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

const LOGIN: &str = "login-secret";
const KEY: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0";

fn program(data: &Path, port: u16, url: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rustgres"));
    command
        .env("RUSTGRES_PASSWORD", LOGIN)
        .env("RUSTGRES_KEY", KEY)
        .env("RUSTGRES_DATA_DIR", data)
        .env("RUSTGRES_PORT", port.to_string())
        .env("DATABASE_URL", url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

async fn free_port() -> u16 {
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
    free.local_addr().unwrap().port()
}

fn text(output: &Output) -> String {
    [&output.stdout, &output.stderr].map(|bytes| String::from_utf8_lossy(bytes)).concat()
}

#[track_caller]
fn assert_absent(text: &str, secrets: &[&str]) {
    for secret in secrets {
        assert!(!text.contains(secret), "a secret is in: {text}");
    }
}

/// The running program, which must not outlive a test that fails.
struct Running {
    child: Option<Child>,
    port: u16,
    cookie: String,
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Running {
    async fn start(data: &Path, url: &str) -> Running {
        let port = free_port().await;
        Running::started(&mut program(data, port, url), port).await
    }

    async fn started(command: &mut Command, port: u16) -> Running {
        let child = Some(command.spawn().unwrap());
        let running = Running { child, port, cookie: String::new() };
        for _ in 0..200 {
            if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
                return running;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the program did not start");
    }

    /// Sends a request, and returns the whole answer as it arrives.
    async fn send(&self, method: &str, path: &str, body: &Value) -> String {
        let (port, cookie, body) = (self.port, &self.cookie, body.to_string());
        let request = format!(
            "{method} {path} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\ncookie: {cookie}\
             \r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        );
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer
    }

    /// Ends the program, and returns everything it printed.
    fn end(mut self) -> String {
        let mut child = self.child.take().unwrap();
        child.kill().unwrap();
        text(&child.wait_with_output().unwrap())
    }
}

/// A file of an earlier release, too large for SQLite to write anew in memory.
fn old_data(release: &str, secret: &str) -> tempfile::TempDir {
    let data = tempfile::tempdir().unwrap();
    let mut db = rusqlite::Connection::open(data.path().join("rustgres.db")).unwrap();
    db.execute_batch("PRAGMA journal_mode = WAL").unwrap();
    db.execute_batch(VERSION_1).unwrap();
    let tx = db.transaction().unwrap();
    let insert = "INSERT INTO history (connection_id, sql) VALUES (?1, ?2)";
    for n in 0..20_000 {
        let role = format!("create role r{n} password '{secret}'");
        tx.execute(insert, ["gone", &role]).unwrap();
        match release {
            "0.1" => tx.execute(insert, ["a", &role]).unwrap(),
            _ => tx.execute(insert, ["a", &format!("select {n}, '{}'", "x".repeat(200))]).unwrap(),
        };
    }
    // The secrets of deleted statements stay in the file.
    tx.execute("DELETE FROM history WHERE connection_id = 'gone'", []).unwrap();
    tx.commit().unwrap();
    if release == "0.2" {
        db.execute_batch(VERSION_2).unwrap();
    }
    drop(db);
    assert!(contains(data.path(), secret), "the test must leave something behind");
    data
}

#[tokio::test]
async fn passwords_from_the_history_of_old_releases_leave_the_file() {
    let secret = common::word();
    for release in ["0.1", "0.2"] {
        let data = old_data(release, &secret);
        let printed = Running::start(data.path(), "").await.end();
        assert!(!contains(data.path(), &secret), "{release}");
        assert!(!printed.contains("Cannot clean"), "{printed}");
    }
}

#[tokio::test]
async fn a_start_that_is_killed_leaves_no_passwords_behind() {
    let secret = common::word();
    for release in ["0.1", "0.2"] {
        for ms in [0, 10, 30, 60, 100, 200, 400] {
            let data = old_data(release, &secret);
            let mut child = program(data.path(), 1, "").spawn().unwrap();
            tokio::time::sleep(Duration::from_millis(ms)).await;
            child.kill().unwrap();
            child.wait().unwrap();
            let names = std::fs::read_dir(data.path()).unwrap().map(|f| f.unwrap().file_name());
            let names: Vec<_> = names.map(|name| name.into_string().unwrap()).collect();
            let known = |name: &String| name.contains("rustgres.db") || name == "key";
            let left: Vec<_> = names.iter().filter(|name| !known(name)).collect();
            // A probe without anything in it, whether the folder can be written to.
            assert!(left.iter().all(|name| *name == ".write-test"), "{left:?}");
            Running::start(data.path(), "").await.end();
            assert!(!contains(data.path(), &secret), "{release}, killed after {ms} ms");
        }
    }
}

/// Like a full disk: no file can grow beyond a limit.
#[cfg(unix)]
#[tokio::test]
async fn a_file_that_cannot_be_cleaned_is_cleaned_at_a_later_start() {
    let secret = common::word();
    let data = old_data("0.2", &secret);
    let port = free_port().await;
    let plain = program(data.path(), port, "");
    let mut limited = Command::new("sh");
    limited.args(["-c", "trap '' XFSZ; ulimit -f 2048; exec \"$0\""]).arg(plain.get_program());
    for (name, value) in plain.get_envs() {
        limited.env(name, value.unwrap());
    }
    limited.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for _ in 0..2 {
        let printed = Running::started(&mut limited, port).await.end();
        assert!(printed.contains("Rustgres is ready on port"), "{printed}");
        assert!(printed.contains("Cannot clean the saved data"), "{printed}");
        assert!(!printed.contains(&secret), "a secret was printed");
        assert!(contains(data.path(), &secret), "the limit must have an effect");
    }
    let printed = Running::start(data.path(), "").await.end();
    assert!(!printed.contains("Cannot clean"), "{printed}");
    assert!(!contains(data.path(), &secret));
}

/// It starts all the same, because everything else can still be used.
#[tokio::test]
async fn a_lost_key_is_told_at_every_start_until_nothing_needs_it() {
    let data = tempfile::tempdir().unwrap();
    let (key, kept) = (data.path().join("key"), data.path().join("kept"));
    let start = async |own_key: bool| {
        let port = free_port().await;
        let mut command = program(data.path(), port, "");
        if !own_key {
            command.env_remove("RUSTGRES_KEY");
        }
        Running::started(&mut command, port).await.end()
    };
    let save = |password: &str| {
        let secrets = Secrets { password: Some(password.into()), ..Secrets::default() };
        Store::open(data.path(), None).unwrap().save_connection(&shop(), &secrets).unwrap();
    };
    let read = || {
        let stored = Store::open(data.path(), None).unwrap().connection("a").unwrap().unwrap();
        stored.password().ok().flatten().map(|password| password.expose().clone())
    };
    let missing = format!("because the key file {} is missing.", key.display());
    let other = format!("because {} is not the key they were saved with.", key.display());
    let given = "because RUSTGRES_KEY is not the key they were saved with.";

    // Without anything to read, a new key is nothing to talk about.
    assert!(!start(false).await.contains("cannot be read"));
    let password = common::word();
    save(&password);
    assert!(!start(false).await.contains("cannot be read"));

    std::fs::rename(&key, &kept).unwrap();
    let printed = start(false).await;
    assert!(printed.contains(&missing) && printed.contains("put the old key file back"));
    assert!(printed.contains("Rustgres is ready on port"));
    assert_absent(&printed, &[&password]);
    assert!(start(false).await.contains(&other));
    assert!(start(true).await.contains(given));

    // The way back.
    std::fs::rename(&kept, &key).unwrap();
    assert!(!start(false).await.contains("cannot be read"));
    assert!(read() == Some(password));

    // The other way.
    std::fs::remove_file(&key).unwrap();
    assert!(start(false).await.contains(&missing));
    let password = common::word();
    save(&password);
    assert!(!start(false).await.contains("cannot be read"));
    assert!(read() == Some(password));
}

fn shop() -> SavedConnection {
    SavedConnection {
        id: "a".into(),
        name: "shop".into(),
        host: "db".into(),
        port: 5432,
        database: "shop".into(),
        user: "ana".into(),
        ssl_mode: SslMode::Disable,
        ca_cert: None,
        read_only: false,
        color: None,
        default_schema: None,
        has_password: false,
        ssh: None,
    }
}

#[test]
fn a_connection_does_not_print_its_password() {
    let config = ConnConfig::from_url("postgres://ana:hidden@db/shop").unwrap();
    let printed = format!("{config:?} {config:#?}");
    assert_absent(&printed, &["hidden"]);
    assert!(printed.contains("shop"), "{printed}");
}

#[tokio::test]
async fn failures_do_not_print_secrets() {
    both(|db| async move {
        let (host, port) = (&db.config.host, db.config.port);
        let data = tempfile::tempdir().unwrap();
        let url = format!("postgres://postgres:url-secret@{host}:{port}/postgres?sslmode=disable");
        let mut running = Running::start(data.path(), &url).await;
        let secrets = [
            LOGIN,
            KEY,
            "guess-secret",
            "url-secret",
            "form-secret",
            "ssh-secret",
            "key-secret",
            "pass-secret",
            "47114711",
        ];

        // Each of these must fail, and its answer must not repeat the secret.
        let refused = async |running: &Running, status: &str, method, path: &str, body| {
            let answer = running.send(method, path, &body).await;
            assert!(answer.starts_with(&format!("HTTP/1.1 {status}")), "{path}: {answer}");
            assert_absent(&answer, &secrets);
            answer
        };
        let login = "/api/login";
        refused(&running, "401", "POST", login, json!({ "password": "guess-secret" })).await;
        refused(&running, "422", "POST", login, json!({ "password": 47114711 })).await;
        refused(&running, "422", "POST", login, json!({ "password": ["guess-secret"] })).await;

        let answer = running.send("POST", login, &json!({ "password": LOGIN })).await;
        let cookies = answer.lines().filter_map(|line| line.strip_prefix("set-cookie: "));
        let cookies: Vec<&str> = cookies.map(|line| line.split(';').next().unwrap()).collect();
        assert_eq!(cookies.len(), 2, "{answer}");
        running.cookie = cookies.join("; ");
        let tokens: Vec<&str> = cookies.iter().map(|c| c.split_once('=').unwrap().1).collect();

        let form = |port: u16, password: Value| {
            json!({ "name": "", "host": host, "port": port, "database": "postgres",
                "user": "postgres", "password": password, "sslMode": "disable", "caCert": null,
                "readOnly": false, "color": null })
        };
        let test = "/api/connections/test";
        let wrong = refused(&running, "422", "POST", test, form(port, "form-secret".into())).await;
        assert!(wrong.contains("28P01"), "{wrong}");
        refused(&running, "422", "POST", test, form(1, "form-secret".into())).await;
        refused(&running, "422", "POST", test, form(port, 47114711.into())).await;
        let behind = |login: &str, private_key: Value| {
            let mut form = form(port, "form-secret".into());
            // Nobody answers at this SSH server.
            form["ssh"] = json!({ "host": "127.0.0.1", "port": 1, "user": "ana", "login": login,
                "password": "ssh-secret", "privateKey": private_key, "passphrase": "pass-secret",
                "approvedKey": "ssh-ed25519 key-secret" });
            form
        };
        let key = "-----BEGIN OPENSSH PRIVATE KEY-----\nkey-secret";
        for path in [test, "/api/connections"] {
            refused(&running, "400", "POST", path, behind("key", key.into())).await;
            refused(&running, "422", "POST", path, behind("key", 47114711.into())).await;
        }
        let mut unapproved = behind("password", Value::Null);
        unapproved["ssh"]["approvedKey"] = Value::Null;
        refused(&running, "422", "POST", test, unapproved.clone()).await;
        (unapproved["ssh"]["login"], unapproved["ssh"]["privateKey"]) = ("key".into(), key.into());
        refused(&running, "422", "POST", test, unapproved).await;
        for url in WRONG_URLS {
            let url = json!({ "url": url.replace("SECRET", "form-secret") });
            refused(&running, "400", "POST", "/api/connections/parse-url", url).await;
        }
        let script = json!({ "connectionId": "env", "script": "select 1" });
        refused(&running, "422", "POST", "/api/tabs/t/run", script).await;
        let tree = "/api/connections/env/catalog/schemas";
        refused(&running, "422", "GET", tree, Value::Null).await;

        // The key was used as given, so none was made.
        assert!(!data.path().join("key").exists());
        let printed = running.end();
        assert!(printed.contains("Rustgres is ready on port"), "{printed}");
        assert_absent(&printed, &secrets);
        assert_absent(&printed, &tokens);
    })
    .await;
}

/// Addresses that are refused, each for another reason.
const WRONG_URLS: [&str; 11] = [
    "mysql://ana:SECRET@db/shop",
    "postgres://ana:SECRET@db:port/shop",
    "postgres://ana:SECRET@one,two/shop",
    "postgres://ana:SECRET%ff@db/shop",
    "postgres://ana@db/shop?sslmode=require;password=SECRET",
    "ana:SECRET@db/shop",
    // The secret is only the second half of the password.
    "postgres://ana:pa@SECRET@db/shop",
    "postgres://ana:pa@x/SECRET@db/shop",
    "postgres://ana:pa@SECRET/x@db/shop",
    "postgres://ana:pa@SECRET?x@db/shop",
    "postgres://ana:4711?SECRET@db/shop",
];

/// A statement can hold a password. It is hidden only when it is stored, and its error too.
#[test]
fn what_was_run_or_saved_is_not_printed() {
    let run = NewHistory {
        connection_id: "a".into(),
        sql: "alter role me password 'sql-secret'".into(),
        ms: None,
        rows: None,
        rows_partial: false,
        status: HistoryStatus::Failed,
        error: Some("syntax error at or near \"sql-secret\"".into()),
    };
    let query = json!({ "name": "a", "sql": "alter role me password 'sql-secret'" });
    let query: NewSavedQuery = serde_json::from_value(query).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path(), None).unwrap();
    let saved = store.create_saved_query(&query).unwrap();
    let tab = EditorTab {
        id: "t".into(),
        connection_id: "a".into(),
        title: "query1".into(),
        sql: "alter role me password 'sql-secret'".into(),
        position: 0,
        revision: 0,
    };
    assert_absent(&format!("{run:?} {query:?} {saved:?} {tab:?}"), &["sql-secret"]);
}

/// Whoever starts the program with an address meant `DATABASE_URL`.
#[cfg(unix)]
#[test]
fn an_unknown_argument_is_not_printed() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let data = tempfile::tempdir().unwrap();
    let not_text = OsStr::from_bytes(b"postgres://ana:argument-secret\xff@db/shop");
    for argument in [OsStr::new("postgres://ana:argument-secret@db/shop"), not_text] {
        let output = program(data.path(), 1, "").arg(argument).output().unwrap();
        assert_eq!(text(&output), "Unknown command. Use serve or healthcheck.\n");
        assert_eq!(output.status.code(), Some(2));
    }
}

#[test]
fn a_wrong_database_url_is_not_printed() {
    let data = tempfile::tempdir().unwrap();
    // A folder that cannot be made ends the program when it takes the address for a right one.
    let no_folder = data.path().join("file");
    std::fs::write(&no_folder, "").unwrap();
    for url in WRONG_URLS {
        let url = url.replace("SECRET", "url-secret");
        let output = program(&no_folder, 1, &url).output().unwrap();
        let printed = text(&output);
        assert_eq!(output.status.code(), Some(2), "{printed}");
        assert!(printed.starts_with("DATABASE_URL: "), "{url}: {printed}");
        assert_absent(&printed, &["url-secret", LOGIN, KEY]);
    }
}

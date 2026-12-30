//! What the program prints, and what its types print, must not contain a secret.

mod common;

use common::both;
use rustgres::{
    pg::connect::ConnConfig,
    store::{EditorTab, HistoryStatus, NewHistory, NewSavedQuery, Store},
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
        let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let child = Some(program(data, port, url).spawn().unwrap());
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

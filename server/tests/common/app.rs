//! The whole HTTP application, called in-process.

use super::TestDb;
use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use rustgres::{
    AppState,
    config::Config,
    http::router,
    pg::{
        imports::Imports,
        registry::{Limits, Registry},
    },
    store::Store,
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
};
use tokio_postgres::Client;
use tower::ServiceExt;

pub const PASSWORD: &str = "open sesame";

#[derive(Clone)]
pub struct App {
    router: Router,
    cookie: Option<String>,
    _dir: Arc<tempfile::TempDir>,
}

pub struct Response {
    pub status: StatusCode,
    pub headers: axum::http::HeaderMap,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<String> {
        self.headers.get(name).map(|value| value.to_str().unwrap().to_owned())
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&self.body)))
    }

    #[track_caller]
    pub fn lines(&self) -> super::Output {
        let lines = self.body.split(|b| *b == b'\n').filter(|line| !line.is_empty());
        super::Output::new(lines.map(|line| serde_json::from_slice(line).unwrap()).collect())
    }

    #[track_caller]
    pub fn ok(self) -> Self {
        assert!(
            self.status.is_success(),
            "{} {}",
            self.status,
            String::from_utf8_lossy(&self.body)
        );
        self
    }
}

async fn read(response: axum::response::Response) -> Response {
    let (parts, body) = response.into_parts();
    let body = body.collect().await.unwrap().to_bytes().to_vec();
    Response { status: parts.status, headers: parts.headers, body }
}

impl App {
    pub fn new() -> App {
        App::with(|_| {})
    }

    pub fn with(change: impl FnOnce(&mut Config)) -> App {
        App::build(change, |_| {})
    }

    /// An app that undoes idle imports sooner than usual.
    pub fn with_import_limit(idle: Duration) -> App {
        App::build(|_| {}, |state| state.imports = Arc::new(Imports::new(idle)))
    }

    /// An app that waits only so long for the download of an export.
    pub fn with_export_limit(begin: Duration) -> App {
        let limits = Limits { export_begin: begin, ..Limits::default() };
        App::build(|_| {}, |state| state.sessions = Arc::new(Registry::new(limits)))
    }

    fn build(change: impl FnOnce(&mut Config), adjust: impl FnOnce(&mut AppState)) -> App {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config {
            password: PASSWORD.into(),
            key: None,
            data_dir: dir.path().into(),
            port: 8432,
            secure_cookie: false,
            database_url: None,
        };
        change(&mut config);
        let key = config.key.as_ref().map(|key| *key.expose());
        let store = Store::open(&config.data_dir, key).unwrap();
        let mut state = AppState::new(config, store);
        adjust(&mut state);
        App { router: router(state), cookie: None, _dir: Arc::new(dir) }
    }

    pub fn with_cookie(mut self, set_cookie: &str) -> App {
        self.cookie = Some(set_cookie.split(';').next().unwrap().to_owned());
        self
    }

    pub fn router(&self) -> Router {
        self.router.clone()
    }

    /// The cookie header of a logged-in app.
    pub fn cookie(&self) -> &str {
        self.cookie.as_deref().unwrap()
    }

    pub async fn login(self) -> App {
        let r = self.post("/api/login", json!({ "password": PASSWORD })).await.ok();
        self.with_cookie(&r.header("set-cookie").unwrap())
    }

    pub async fn start(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        headers: &[(&str, &str)],
    ) -> axum::response::Response {
        let mut request =
            Request::builder().method(method).uri(path).header("host", "localhost:8432");
        if let Some(cookie) = &self.cookie {
            request = request.header("cookie", format!("other=1; {cookie}"));
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let body = match body {
            Some(json) => {
                request = request.header("content-type", "application/json");
                Body::from(json.to_string())
            }
            None => Body::empty(),
        };
        self.router.clone().oneshot(request.body(body).unwrap()).await.unwrap()
    }

    /// Sends a part of a file.
    pub async fn put_bytes(&self, path: &str, part: impl Into<Body>) -> Response {
        let request = Request::builder().method("PUT").uri(path).header("host", "localhost:8432");
        let request = request.header("cookie", self.cookie.as_deref().unwrap_or_default());
        let request = request.body(part.into()).unwrap();
        read(self.router.clone().oneshot(request).await.unwrap()).await
    }

    pub async fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        headers: &[(&str, &str)],
    ) -> Response {
        read(self.start(method, path, body, headers).await).await
    }

    pub async fn get(&self, path: &str) -> Response {
        self.send("GET", path, None, &[]).await
    }

    pub async fn post(&self, path: &str, body: Value) -> Response {
        self.send("POST", path, Some(body), &[]).await
    }

    pub async fn put(&self, path: &str, body: Value) -> Response {
        self.send("PUT", path, Some(body), &[]).await
    }

    pub async fn delete(&self, path: &str) -> Response {
        self.send("DELETE", path, None, &[]).await
    }
}

pub fn form(db: &TestDb) -> Value {
    let c = &db.config;
    json!({
        "name": "shop", "host": c.host, "port": c.port, "database": c.database, "user": c.user,
        "password": db.password(), "sslMode": "disable", "caCert": null, "readOnly": false,
        "color": "green",
    })
}

/// A logged-in app with one saved connection, and its id.
pub async fn connected(db: &TestDb) -> (App, String) {
    let app = App::new().login().await;
    let id =
        app.post("/api/connections", form(db)).await.ok().json()["id"].as_str().unwrap().into();
    (app, id)
}

/// Sends a request over a real connection, waits until `started` is true in the database, and
/// hangs up without reading the reply.
pub async fn hang_up(app: &App, request: (&str, Value), client: &Client, started: &str) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = app.router();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let (request, body) = (request.0, request.1.to_string());
    let request = format!(
        "{request} HTTP/1.1\r\nhost: localhost\r\ncookie: {}\r\n\
         content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        app.cookie(),
        body.len()
    );
    let mut browser = TcpStream::connect(address).await.unwrap();
    browser.write_all(request.as_bytes()).await.unwrap();
    until(client, started).await;
}

/// Waits until a condition is true in the database.
pub async fn until(client: &Client, condition: &str) {
    let sql = format!("SELECT {condition}");
    for _ in 0..200 {
        if client.query_one(&sql, &[]).await.unwrap().get(0) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("this did not become true within 10 seconds: {condition}");
}

/// A condition: a statement that contains `text` sleeps or waits for a lock in another session.
/// Without such a wait it could still be read or prepared, or be over before the test goes on.
pub fn running(text: &str) -> String {
    format!(
        "EXISTS (SELECT FROM pg_stat_activity WHERE datname = current_database()
         AND state = 'active' AND (wait_event = 'PgSleep' OR wait_event_type = 'Lock')
         AND pid <> pg_backend_pid() AND strpos(query, '{text}') > 0)"
    )
}

/// A condition: this many tabs run one of the sleeping statements.
pub fn sleeping(tabs: usize) -> String {
    format!(
        "(SELECT count(*) FROM pg_stat_activity WHERE datname = current_database()
          AND state = 'active' AND wait_event = 'PgSleep') = {tabs}"
    )
}

/// Statements that call `held()` wait until the test lets them go on, however slow the computer is.
pub struct Hold(Client);

impl Hold {
    pub async fn new(db: &TestDb) -> Hold {
        let client = db.client().await;
        client.batch_execute(HELD).await.unwrap();
        client.batch_execute("select pg_advisory_lock(1)").await.unwrap();
        Hold(client)
    }

    /// Waits until a statement waits.
    pub async fn until_reached(&self) {
        let waits = "EXISTS (SELECT FROM pg_stat_activity WHERE datname = current_database()
            AND state = 'active' AND wait_event = 'advisory')";
        until(&self.0, waits).await;
    }

    pub async fn release(self) {
        self.0.batch_execute("select pg_advisory_unlock(1)").await.unwrap();
    }
}

/// Without a [`Hold`] it returns at once. It is `stable`, because Rustgres treats a query with side
/// effects in another way, and taking a lock is one.
pub const HELD: &str = "create or replace function held() returns void stable language plpgsql
    as $$ begin
        perform pg_advisory_lock_shared(1);
        perform pg_advisory_unlock_shared(1);
    end $$";

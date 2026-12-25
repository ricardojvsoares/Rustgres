#![allow(dead_code)]

pub mod app;
pub mod importing;
pub mod psql;

use rustgres::{
    pg::{
        connect::ConnConfig,
        session::{Options, Session},
    },
    store::SslMode,
};
use serde_json::Value;
use std::{future::Future, sync::Arc};
use tokio::sync::mpsc;

/// A database that exists for one test.
#[derive(Clone)]
pub struct TestDb {
    pub config: ConnConfig,
    pub version: u32,
}

impl TestDb {
    pub async fn session(&self) -> Arc<Session> {
        Arc::new(Session::open(&self.config).await.unwrap())
    }

    pub fn password(&self) -> &str {
        self.config.password.as_ref().unwrap().expose()
    }

    /// A direct connection, for checking what Rustgres did.
    pub async fn client(&self) -> tokio_postgres::Client {
        client(&self.config).await
    }

    /// A second, empty database on the same server. End with [`TestDb::drop`].
    pub async fn another(&self) -> TestDb {
        let mut copy = self.clone();
        copy.config.database += "_copy";
        let create = format!("CREATE DATABASE {}", copy.config.database);
        client(&server(self.version)).await.batch_execute(&create).await.unwrap();
        copy
    }

    pub async fn drop(self) {
        let drop = format!("DROP DATABASE {} WITH (FORCE)", self.config.database);
        client(&server(self.version)).await.batch_execute(&drop).await.unwrap();
    }
}

async fn client(c: &ConnConfig) -> tokio_postgres::Client {
    let (client, connection) = tokio_postgres::Config::new()
        .host(&c.host)
        .port(c.port)
        .user(&c.user)
        .password(c.password.as_ref().unwrap().expose())
        .dbname(&c.database)
        .connect(tokio_postgres::NoTls)
        .await
        .unwrap();
    tokio::spawn(connection);
    client
}

fn server(version: u32) -> ConnConfig {
    let (variable, default) = match version {
        15 => ("TEST_PG15", "127.0.0.1:55415"),
        _ => ("TEST_PG19", "127.0.0.1:55419"),
    };
    let address = std::env::var(variable).unwrap_or(default.into());
    let (host, port) = address.split_once(':').unwrap();
    ConnConfig {
        host: host.into(),
        port: port.parse().unwrap(),
        database: "postgres".into(),
        user: "postgres".into(),
        password: Some("test".into()),
        ssl_mode: SslMode::Disable,
        ca_cert: None,
        read_only: false,
        default_schema: None,
    }
}

async fn on<F: Future<Output = ()> + Send + 'static>(
    version: u32,
    test: impl FnOnce(TestDb) -> F + Send + 'static,
) {
    let mut config = server(version);
    let admin = client(&config).await;
    let mut id = [0; 8];
    getrandom::fill(&mut id).unwrap();
    config.database = format!("t{:x}", u64::from_ne_bytes(id));
    admin.batch_execute(&format!("CREATE DATABASE {}", config.database)).await.unwrap();
    let name = config.database.clone();
    let result = tokio::spawn(test(TestDb { config, version })).await;
    admin.batch_execute(&format!("DROP DATABASE {name} WITH (FORCE)")).await.unwrap();
    if let Err(e) = result {
        eprintln!("failed on Postgres {version}");
        std::panic::resume_unwind(e.into_panic());
    }
}

/// Runs a test on the oldest and newest supported Postgres.
pub async fn both<F: Future<Output = ()> + Send + 'static>(
    test: impl FnOnce(TestDb) -> F + Clone + Send + 'static,
) {
    tokio::join!(on(15, test.clone()), on(19, test));
}

/// Everything one run sent, in the JSON form the browser receives.
#[derive(Debug)]
pub struct Output(pub Vec<Value>);

impl Output {
    pub fn all(&self, kind: &str) -> Vec<&Value> {
        self.0.iter().filter(|v| v["type"] == kind).collect()
    }

    pub fn one(&self, kind: &str) -> &Value {
        let found = self.all(kind);
        assert_eq!(found.len(), 1, "{kind} in {self:?}");
        found[0]
    }

    pub fn rows(&self) -> Vec<&Value> {
        self.0.iter().filter(|v| v.is_array()).collect()
    }

    #[track_caller]
    pub fn ok(self) -> Self {
        assert!(self.all("failed").is_empty(), "{:?}", self.one("failed"));
        self
    }
}

pub async fn collect<F: Future<Output = ()>>(
    start: impl FnOnce(mpsc::Sender<rustgres::pg::event::Event>) -> F,
) -> Output {
    let (sender, mut receiver) = mpsc::channel::<rustgres::pg::event::Event>(64);
    let mut values: Vec<Value> = Vec::new();
    let read = async {
        while let Some(event) = receiver.recv().await {
            let line = event.to_line();
            assert_eq!(line.last(), Some(&b'\n'));
            values.push(serde_json::from_slice::<Value>(&line).unwrap());
        }
    };
    tokio::join!(start(sender), read);
    Output(values)
}

pub async fn run(session: &Session, script: &str) -> Output {
    collect(|out| session.run(script, Options::default(), out)).await
}

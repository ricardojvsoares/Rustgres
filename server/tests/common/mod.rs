#![allow(dead_code)]

pub mod app;
pub mod importing;
pub mod old;
pub mod psql;
pub mod ssh;
pub mod way;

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

pub fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).unwrap();
    bytes
}

/// For a password whose value does not matter.
pub fn word() -> String {
    format!("{:032x}", u128::from_be_bytes(random()))
}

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

    /// A second database that is an exact copy. Ends all connections to this one. End with [`TestDb::drop`].
    pub async fn duplicate(&self) -> TestDb {
        let mut copy = self.clone();
        copy.config.database += "_copy";
        let (from, to) = (&self.config.database, &copy.config.database);
        let client = client(&server(self.version)).await;
        let end =
            "SELECT pg_terminate_backend(pid, 10000) FROM pg_stat_activity WHERE datname = $1";
        client.query(end, &[from]).await.unwrap();
        client.batch_execute(&format!("CREATE DATABASE {to} TEMPLATE {from}")).await.unwrap();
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
        ssh: None,
    }
}

async fn on<F: Future<Output = ()> + Send + 'static>(
    version: u32,
    mut config: ConnConfig,
    test: impl FnOnce(TestDb) -> F + Send + 'static,
) {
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
    tokio::join!(on(15, server(15), test.clone()), on(19, server(19), test));
}

/// Like [`both`], on servers that offer TLS. Their certificate names `pg15tls` and `pg19tls`, and
/// `/keys/pg/ca.crt` can check it.
pub async fn both_with_tls<F: Future<Output = ()> + Send + 'static>(
    test: impl FnOnce(TestDb) -> F + Clone + Send + 'static,
) {
    let server =
        |version| ConnConfig { host: format!("pg{version}tls"), port: 5432, ..server(version) };
    tokio::join!(on(15, server(15), test.clone()), on(19, server(19), test));
}

/// Everything one run sent, in the JSON form the browser receives.
#[derive(Debug)]
pub struct Output(pub Vec<Value>);

impl Output {
    /// The page takes an answer without the state of the transaction at its end for a broken one.
    #[track_caller]
    pub fn new(values: Vec<Value>) -> Self {
        assert_eq!(values.last().map(|last| &last["type"]), Some(&"tx".into()), "{values:?}");
        Output(values)
    }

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
    Output::new(values)
}

pub async fn run(session: &Session, script: &str) -> Output {
    collect(|out| session.run(script, Options::default(), out)).await
}

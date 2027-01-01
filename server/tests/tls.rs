//! The four TLS modes, against servers that have a certificate and servers without TLS.

mod common;

use common::{
    TestDb,
    app::{running, until},
    both, both_with_tls, run,
};
use rustgres::{
    pg::{connect::ConnConfig, event::PgFail, session::Session},
    store::SslMode::{self, *},
};
use std::{sync::Arc, time::Duration};
use tokio::{net::lookup_host, time::timeout};

/// The certificate that signed the one of the servers.
fn ca() -> Option<String> {
    Some(std::fs::read_to_string("/keys/pg/ca.crt").unwrap())
}

fn with(db: &TestDb, ssl_mode: SslMode) -> ConnConfig {
    ConnConfig { ssl_mode, ca_cert: ca(), ..db.config.clone() }
}

async fn refused(config: ConnConfig) -> PgFail {
    let connected = config.connect().await;
    connected.err().unwrap_or_else(|| panic!("{:?} was accepted", config.ssl_mode))
}

async fn is_encrypted(session: &Arc<Session>) -> bool {
    let query = "select ssl from pg_stat_ssl where pid = pg_backend_pid()";
    run(session, query).await.ok().rows()[0][0] == "t"
}

#[tokio::test]
async fn each_mode_connects_and_stops_a_statement() {
    both_with_tls(|db| async move {
        for (mode, encrypted) in
            [(Disable, false), (Prefer, true), (Require, true), (VerifyFull, true)]
        {
            let config = with(&db, mode);
            let session = Arc::new(Session::open(&config).await.unwrap());
            assert_eq!(is_encrypted(&session).await, encrypted, "{mode:?}");

            let connected = config.connect().await.unwrap();
            let sleeping = connected.client.simple_query("select pg_sleep(60)");
            let stop = async {
                until(&db.client().await, &running("pg_sleep(60)")).await;
                connected.canceller.cancel().await.unwrap();
            };
            let stopped = async { tokio::join!(sleeping, stop).0 };
            let result = timeout(Duration::from_secs(10), stopped).await.expect("it goes on");
            let code = result.unwrap_err().code().unwrap().code().to_owned();
            assert_eq!(code, "57014", "{mode:?}");

            // In a tab, the same connection goes on with the next statement.
            let stop = async {
                until(&db.client().await, &running("FETCH 10 ")).await;
                session.cancel().await.unwrap();
            };
            let (stopped, ()) = tokio::join!(run(&session, "select pg_sleep(60)"), stop);
            assert_eq!(stopped.one("failed")["error"]["kind"], "cancelled", "{mode:?}");
            run(&session, "select 1").await.ok();
        }
    })
    .await;
}

#[tokio::test]
async fn only_verify_full_checks_the_name_and_the_signer() {
    both_with_tls(|db| async move {
        // Leads to the same server, but its certificate does not name it.
        let address = lookup_host((db.config.host.as_str(), 5432)).await.unwrap().next().unwrap();
        for mode in [Prefer, Require] {
            let config = ConnConfig { host: address.ip().to_string(), ..with(&db, mode) };
            config.connect().await.unwrap();
            ConnConfig { ca_cert: None, ..config }.connect().await.unwrap();
        }
        let checked = with(&db, VerifyFull);
        let fail = refused(ConnConfig { host: address.ip().to_string(), ..checked.clone() }).await;
        assert!(fail.message.contains("not valid for name"), "{}", fail.message);
        let fail = refused(ConnConfig { ca_cert: None, ..checked }).await;
        assert!(fail.message.contains("UnknownIssuer"), "{}", fail.message);
    })
    .await;
}

#[tokio::test]
async fn only_disable_and_prefer_do_without_tls() {
    both(|db| async move {
        for mode in [Disable, Prefer] {
            let session = Arc::new(Session::open(&with(&db, mode)).await.unwrap());
            assert!(!is_encrypted(&session).await);
        }
        for mode in [Require, VerifyFull] {
            let fail = refused(with(&db, mode)).await;
            assert!(fail.message.contains("server does not support TLS"), "{}", fail.message);
        }
    })
    .await;
}

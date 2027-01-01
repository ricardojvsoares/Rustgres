//! Postgres behind an SSH server: channels, sharing, TLS, stopping, and what is said when the way
//! is lost.

mod common;

use common::{
    TestDb,
    app::{App, Hold, form, running, until},
    both, both_with_tls, collect,
    importing::{NO_CONNECTION, begin, outcome, same},
    run,
    ssh::{
        Line, Network, Odd, Reaction, Running, file, key, password, public_key, right_password,
        ssh, through, way,
    },
    word,
};
use http_body_util::BodyExt;
use russh::MethodKind;
use rustgres::{
    pg::{
        catalog,
        connect::ConnConfig,
        event::{FailKind, PgFail, Tx},
        export::{Choices, Format},
        exports::{Exported, Order},
        import::ImportFail,
        registry::{Limits, Registry},
        session::{Options, Parts, Session},
        tunnel::{SharedTunnel, SshServer, Tunnel, host_key},
    },
    store::SslMode::*,
};
use serde_json::json;
use std::{
    iter,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    net::lookup_host,
    sync::mpsc,
    task::JoinSet,
    time::{sleep, timeout},
};

const SOON: Duration = Duration::from_secs(10);

/// Why it could not connect.
async fn refused(db: &TestDb) -> PgFail {
    let Err(fail) = db.config.connect().await else { panic!("it connected") };
    fail
}

fn reason(output: &common::Output) -> &str {
    output.one("failed")["error"]["message"].as_str().unwrap()
}

#[tokio::test]
async fn a_statement_runs_behind_the_ssh_server() {
    both(|db| async move {
        let mut hosts = Vec::new();
        for port in [22, 23, 24] {
            hosts.extend(lookup_host(("ssh", port)).await.unwrap().map(|to| to.ip().to_string()));
        }
        for (port, login) in [(22, key()), (23, right_password()), (24, right_password())] {
            let session = through(&db, ssh(port, login)).session().await;
            let output = run(&session, "select host(inet_client_addr())").await.ok();
            let from = output.rows()[0][0].as_str().unwrap().to_owned();
            assert!(hosts.contains(&from), "Postgres was called by {from}, not by {hosts:?}");
        }
    })
    .await;
}

/// The usual server, then the one that only takes passwords, then the one with other keys. The last
/// two are called from the server before them.
fn far(first: SshServer) -> SshServer {
    let near = |port, login| SshServer { host: "localhost".into(), ..ssh(port, login) };
    let approved = Some(public_key("host-b-ed25519.pub"));
    way([first, near(23, right_password()), SshServer { approved, ..near(26, key()) }])
}

#[tokio::test]
async fn all_works_behind_two_jump_hosts() {
    both_with_tls(|db| async move {
        let mut db = through(&db, far(ssh(22, key())));
        db.config.ca_cert = Some(file("pg/ca.crt"));
        for mode in [Disable, VerifyFull] {
            db.config.ssl_mode = mode;
            let session = db.session().await;
            // Far more than fits into a channel at once.
            let text = "select n, repeat('x', 200) from generate_series(1, 100000) n";
            let count = format!("select count(*), sum(length(repeat)) from ({text}) t(n, repeat)");
            assert_eq!(*run(&session, &count).await.ok().rows()[0], json!(["100000", "20000000"]));
            let connected = db.config.connect().await.unwrap();
            assert_eq!(connected.client.query(text, &[]).await.unwrap().len(), 100_000);
            assert_eq!(stop(&db, &session).await, "The statement was cancelled.", "{mode:?}");
            assert_eq!(run(&session, "select 1").await.ok().rows()[0][0], "1");
        }
    })
    .await;
}

#[tokio::test]
async fn a_jump_host_that_leads_nowhere_is_named() {
    both(|db| async move {
        // It takes the login, but no connections to others.
        let behind = SshServer { host: "localhost".into(), ..ssh(22, key()) };
        let fail = refused(&through(&db, way([ssh(25, key()), behind]))).await;
        assert_eq!(
            fail.message,
            "Jump host 1: The SSH server does not allow connections to localhost:22."
        );
        // Nothing listens there.
        let behind = SshServer { host: "localhost".into(), ..ssh(1, key()) };
        let fail = refused(&through(&db, way([ssh(22, key()), behind]))).await;
        assert!(
            fail.message.starts_with("Jump host 1: The SSH server could not reach localhost:1:")
        );
        // Only the second one does not know this login.
        let behind = SshServer { host: "localhost".into(), ..ssh(23, password(&word())) };
        let last = SshServer { host: "localhost".into(), ..ssh(22, key()) };
        let fail = refused(&through(&db, way([ssh(22, key()), behind, last]))).await;
        assert!(fail.message.starts_with("Jump host 2: "), "{}", fail.message);
    })
    .await;
}

#[tokio::test]
async fn a_lost_jump_host_is_named_and_dialled_again() {
    both(|db| async move {
        let line = Line::new().await;
        let far = through(&db, far(line.server()));
        let tabs = Registry::new(Limits::default());
        let session = tabs.get_or_open("one", "shop", &far.config).await.unwrap();
        let (output, ()) = tokio::join!(run(&session, "select pg_sleep(60)"), async {
            until(&db.client().await, &running("FETCH 10 ")).await;
            line.set(Network::Cut);
        });
        assert_eq!(output.one("failed")["error"]["kind"], "connection");
        assert_eq!(reason(&output), format!("Jump host 1: {}", line.lost()));
        line.until_closed().await;
        line.set(Network::Works);
        let session = tabs.get_or_open("one", "shop", &far.config).await.unwrap();
        assert_eq!(run(&session, "select 1").await.ok().rows()[0][0], "1");
        assert_eq!(line.made(), 2);
    })
    .await;
}

#[tokio::test]
async fn files_come_and_go_whole_behind_two_jump_hosts() {
    both(|db| async move {
        let far = through(&db, far(ssh(22, key())));
        let session = far.session().await;
        run(&session, "create table t(a int primary key, b text)").await.ok();
        let row = |n: u32| format!("{n},{}\r\n", "é".repeat(n as usize % 100 + 1));
        let sent: String = iter::once("a,b\r\n".into()).chain((0..200_000).map(row)).collect();
        let import = begin(&far, same("csv", "t", &["a", "b"])).await.unwrap();
        // Of several parts, which may end within a letter.
        let parts = sent.as_bytes().chunks(5_000_001);
        let count = parts.len() as u64;
        assert!(count > 3);
        for (number, part) in (0..).zip(parts) {
            import.part(number, part).await.unwrap();
        }
        assert_eq!(import.finish(count).await.unwrap(), outcome(200_000));

        let (file, end) = export(&session, "select a, b from t order by a").await;
        assert_eq!(end, Exported { rows: 200_000, error: None });
        assert!(file == sent, "another file came back");
    })
    .await;
}

/// Before the end nothing was written. While Postgres saves the rows, nobody can know.
#[tokio::test]
async fn an_import_behind_a_lost_jump_host_is_undone_or_unknown() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(SLOW).await.unwrap();
        client.batch_execute("create table many(a text)").await.unwrap();
        let line = Line::new().await;
        let far = through(&db, far(line.server()));
        let lost = format!("Jump host 1: {}", line.lost());

        let import = begin(&far, same("csv", "many", &["a"])).await.unwrap();
        let (message, ()) = tokio::join!(send_until_it_fails(&import), async {
            sleep(Duration::from_millis(500)).await;
            line.set(Network::Cut);
        });
        assert_eq!(message, lost);
        assert!(import.cancel().await, "nothing was written");
        until(&client, NO_CONNECTION).await;
        let count = client.query_one("select count(*) from many", &[]).await.unwrap();
        assert_eq!(count.get::<_, i64>(0), 0);
        line.until_closed().await;
        line.set(Network::Works);

        let import = begin(&far, same("csv", "t", &["a"])).await.unwrap();
        import.part(0, b"a\n1\n").await.unwrap();
        let (finished, ()) = tokio::join!(import.finish(1), async {
            until(&client, &running("COMMIT")).await;
            line.set(Network::Cut);
        });
        let Err(ImportFail::Pg(fail)) = finished else { panic!("{finished:?}") };
        assert!(fail.message.contains("they may be in the table or not"), "{}", fail.message);
        assert!(fail.message.ends_with(&format!("({lost})")), "{}", fail.message);
        assert!(!import.cancel().await, "it may not be called undone");
    })
    .await;
}

/// The browser has a part of the file by then, and must not take it for whole.
#[tokio::test]
async fn an_export_behind_a_lost_jump_host_breaks_off() {
    both(|db| async move {
        let line = Line::new().await;
        let app = App::new().login().await;
        let server = |host: &str, port: u16, public: &str, through| {
            let by_password = port == 23;
            json!({
                "host": host, "port": port, "user": "ana",
                "login": if by_password { "password" } else { "key" },
                "password": by_password.then(|| file("password")),
                "privateKey": (!by_password).then(|| file("ed25519-openssh.plain")),
                "approvedKey": host_key::write(&public_key(public)), "through": through,
            })
        };
        let first = server("127.0.0.1", line.port, "host-a-ed25519.pub", json!(null));
        let second = server("localhost", 23, "host-a-ed25519.pub", first);
        let mut form = form(&db);
        form["ssh"] = server("localhost", 26, "host-b-ed25519.pub", second);
        let id = app.post("/api/connections", form).await.ok().json()["id"].clone();
        let sql = "select repeat('x', 1000) from generate_series(1, 200000)";
        let body = json!({ "connectionId": id, "script": sql });
        let output = app.post("/api/tabs/t/run", body).await.ok().lines().ok();
        let result = output.one("columns")["resultId"].clone();
        let exports = format!("/api/tabs/t/results/{result}/exports");
        let key = app.post(&exports, json!({ "format": "csv", "name": "x" })).await.ok().json();
        let export = format!("/api/tabs/t/exports/{}", key["key"].as_str().unwrap());

        let response = app.start("GET", &format!("{export}/file"), None, &[]).await;
        assert_eq!(response.status(), 200);
        let mut file = response.into_body();
        assert!(file.frame().await.unwrap().is_ok());
        line.set(Network::Cut);
        assert!(file.collect().await.is_err(), "the file looks whole");
        let end = app.get(&export).await.ok().json();
        assert_eq!(end["error"], format!("Jump host 1: {}", line.lost()));
        assert!(end["rows"].as_u64().unwrap() < 200_000);
    })
    .await;
}

/// Runs a query and writes all of its rows to a file.
async fn export(session: &Arc<Session>, sql: &str) -> (String, Exported) {
    let result = run(session, sql).await.ok().one("columns")["resultId"].as_u64().unwrap();
    let (out, mut parts): (Parts, _) = mpsc::channel(4);
    let read = async {
        let mut file = Vec::new();
        while let Some(part) = parts.recv().await {
            file.extend(part);
        }
        String::from_utf8(file).unwrap()
    };
    let choices = Choices { format: Format::Csv, table: None, harmless_formulas: false };
    let order = Order { result_id: result, name: "t".into(), choices, part: None };
    let key = session.prepare_export(order).await.unwrap();
    let download = session.begin_export(&key).unwrap();
    let (file, ()) = tokio::join!(read, session.export(download, out));
    (file, session.export_end(&key).unwrap().unwrap())
}

/// They come from what Postgres reports by itself, and every export goes by them.
#[tokio::test]
async fn changed_styles_are_told_through_a_tunnel() {
    both(|db| async move {
        let session = through(&db, ssh(22, key())).session().await;
        let script = "select 1; set datestyle = german; set intervalstyle = iso_8601; select 2;
            reset datestyle; reset intervalstyle; select 3";
        let output = run(&session, script).await.ok();
        let styles = output.all("columns").into_iter().map(|event| event.get("styles").cloned());
        let changed = json!({ "date": "German, DMY", "interval": "iso_8601" });
        assert_eq!(styles.collect::<Vec<_>>(), [None, Some(changed), None]);
    })
    .await;
}

#[tokio::test]
async fn tls_works_as_without_a_tunnel() {
    both_with_tls(|db| async move {
        let mut db = through(&db, ssh(22, key()));
        db.config.ca_cert = Some(file("pg/ca.crt"));
        for (mode, encrypted) in [(Disable, "f"), (Prefer, "t"), (Require, "t"), (VerifyFull, "t")]
        {
            db.config.ssl_mode = mode;
            let query = "select ssl from pg_stat_ssl where pid = pg_backend_pid()";
            let session = db.session().await;
            assert_eq!(run(&session, query).await.ok().rows()[0][0], encrypted, "{mode:?}");
            assert_eq!(stop(&db, &session).await, "The statement was cancelled.", "{mode:?}");
        }
        // The certificate has to name the database's host, not the SSH server or the way there.
        let address = lookup_host((db.config.host.as_str(), 5432)).await.unwrap().next().unwrap();
        let other = ConnConfig { host: address.ip().to_string(), ..db.config.clone() };
        let fail = refused(&TestDb { config: other, ..db.clone() }).await;
        assert!(fail.message.contains("not valid for name"), "{}", fail.message);
        db.config.ca_cert = None;
        let fail = refused(&db).await;
        assert!(fail.message.contains("UnknownIssuer"), "{}", fail.message);
    })
    .await;
}

/// Stops a statement of this session, and returns what the user reads.
async fn stop(db: &TestDb, session: &Arc<Session>) -> String {
    let started = Instant::now();
    let (output, ()) = tokio::join!(run(session, "select pg_sleep(60)"), async {
        until(&db.client().await, &running("FETCH 10 ")).await;
        session.cancel().await.unwrap();
    });
    assert!(started.elapsed() < SOON, "{:?}", started.elapsed());
    reason(&output).to_owned()
}

/// Postgres stops whatever runs when it gets the request. So `cancel` may not return before that,
/// or it stops what the tab runs next.
#[tokio::test]
async fn a_late_request_does_not_stop_the_next_statement() {
    both_with_tls(|db| async move {
        // The request reaches Postgres long after it was sent.
        let odd = Odd { later: Duration::from_millis(500), ..Odd::default() }.start().await;
        let mut db = through(&db, odd.server(key()));
        for mode in [Disable, Require] {
            db.config.ssl_mode = mode;
            let connected = db.config.connect().await.unwrap();
            let started = Instant::now();
            timeout(SOON, connected.canceller.cancel()).await.expect("it hangs").unwrap();
            let waited = started.elapsed();
            connected.client.simple_query("select pg_sleep(1)").await.unwrap();
            assert!(waited > Duration::from_millis(400), "{waited:?}");

            // A tab has nobody who waits for that, because the statement ends by itself.
            let session = db.session().await;
            let hold = Hold::new(&db).await;
            let ends = async {
                run(&session, "select held(), g from generate_series(1, 1) g").await;
                run(&session, "select pg_sleep(1)").await.ok();
            };
            let stop = async {
                hold.until_reached().await;
                let _ = timeout(Duration::from_millis(10), session.cancel()).await;
                hold.release().await;
            };
            tokio::join!(ends, stop);
        }
    })
    .await;
}

#[tokio::test]
async fn what_the_database_or_the_way_to_it_refuses() {
    both(|db| async move {
        let fail = refused(&through(&db, ssh(25, key()))).await;
        let to = format!("{}:5432", db.config.host);
        let expected = format!("The SSH server does not allow connections to {to}.");
        assert_eq!((fail.kind, fail.message), (FailKind::Connection, expected));

        let tunnelled = through(&db, ssh(22, key())).config;
        for (host, port) in [("nowhere.invalid", 5432), (db.config.host.as_str(), 99)] {
            let config = ConnConfig { host: host.into(), port, ..tunnelled.clone() };
            let fail = refused(&TestDb { config, ..db.clone() }).await;
            let expected = format!(
                "The SSH server could not reach {host}:{port}: the name is wrong, or nothing \
                 answers there."
            );
            assert_eq!((fail.kind, fail.message), (FailKind::Connection, expected));
        }

        let config = ConnConfig { password: Some(word().into()), ..tunnelled.clone() };
        let fail = refused(&TestDb { config, ..db.clone() }).await;
        assert_eq!(fail.sqlstate.as_deref(), Some("28P01"), "{}", fail.message);

        // Nobody could ask the user about a key here.
        let changed = Some(public_key("host-b-ed25519.pub"));
        for (approved, how) in [(None, "is not approved"), (changed, "has changed")] {
            let unknown = through(&db, SshServer { approved, ..ssh(22, key()) });
            let expected = format!("The key of ssh:22 {how}. No login was sent.");
            assert_eq!(refused(&unknown).await.message, expected);
        }
    })
    .await;
}

#[tokio::test]
async fn a_time_limit_an_export_an_import_and_the_catalog() {
    both(|db| async move {
        let line = Line::new().await;
        let db = through(&db, line.server());
        let session = db.session().await;
        let options = Options { timeout_ms: Some(300), ..Options::default() };
        let output = collect(|out| session.run("select pg_sleep(60)", options, out)).await;
        assert_eq!(reason(&output), "Stopped after 0.3 s, the time limit in Settings.");

        run(&session, "create table t(a int primary key)").await.ok();
        let import = begin(&db, same("csv", "t", &["a"])).await.unwrap();
        let rows: String = (0..200_000).map(|n| format!("{n}\n")).collect();
        import.part(0, format!("a\n{rows}").as_bytes()).await.unwrap();
        assert_eq!(import.finish(1).await.unwrap(), outcome(200_000));

        let (file, end) = export(&session, "select a from t order by a").await;
        assert_eq!(file.lines().count(), 200_001);
        assert_eq!(end, Exported { rows: 200_000, error: None });

        let client = catalog::open(&db.config).await.unwrap();
        let objects = catalog::objects(&client, "public").await.unwrap();
        assert_eq!(objects.len(), 1);

        // An import that is stopped while Postgres works.
        let again = begin(&db, same("csv", "t", &["a"])).await.unwrap();
        again.part(0, b"a\n-1\n").await.unwrap();
        run(&session, "begin; lock table t").await.ok();
        let (finished, undone) = tokio::join!(again.finish(1), async {
            sleep(Duration::from_millis(300)).await;
            timeout(SOON, again.cancel()).await.expect("it goes on")
        });
        assert!(finished.is_err() && undone);
        assert_eq!(line.made(), 1, "all of them share one tunnel");
    })
    .await;
}

#[tokio::test]
async fn the_tunnel_ends_with_its_last_user() {
    both(|db| async move {
        let line = Line::new().await;
        let far = through(&db, line.server());
        let session = far.session().await;
        let client = catalog::open(&far.config).await.unwrap();
        run(&session, "create table t(a int)").await.ok();
        let import = begin(&far, same("csv", "t", &["a"])).await.unwrap();
        drop(session);
        drop(import);
        sleep(Duration::from_millis(500)).await;
        assert_eq!(line.open(), 1, "the catalog still needs it");
        client.simple_query("select 1").await.unwrap();
        drop(client);
        line.until_closed().await;
        until(&db.client().await, NO_CONNECTION).await;

        // Whoever comes next opens a new one. It also ends when nobody got to use it.
        far.session().await;
        assert_eq!(line.made(), 2);
        line.until_closed().await;
        drop(Tunnel::open(&line.server()).await.unwrap());
        line.until_closed().await;
    })
    .await;
}

/// As when the program ends.
#[test]
fn all_tunnels_end_with_the_program() {
    let runtime = || tokio::runtime::Runtime::new().unwrap();
    let (outside, program) = (runtime(), runtime());
    let line = outside.block_on(Line::new());
    let sessions = ["pg15", "pg19"].map(|host| {
        let ssh = Some(Arc::new(SharedTunnel::new(line.server())));
        let url = format!("postgres://postgres:test@{host}/postgres?sslmode=disable");
        let config = ConnConfig { ssh, ..ConnConfig::from_url(&url).unwrap() };
        program.block_on(Session::open(&config)).unwrap()
    });
    assert_eq!(line.open(), 2);
    drop(program);
    outside.block_on(line.until_closed());
    assert!(sessions.iter().all(Session::is_lost));
}

#[tokio::test]
async fn many_tabs_make_one_login() {
    both(|db| async move {
        let line = Line::new().await;
        let far = through(&db, line.server());
        for logins in 1..=2 {
            let mut opening = JoinSet::new();
            for _ in 0..10 {
                let config = far.config.clone();
                opening.spawn(async move { Session::open(&config).await.unwrap() });
            }
            let sessions = opening.join_all().await;
            assert_eq!(line.made(), logins);
            // All of them come back at once after the line was cut.
            line.set(Network::Cut);
            line.until_closed().await;
            line.set(Network::Works);
            drop(sessions);
        }
    })
    .await;
}

async fn refusing() -> Running {
    // The library's server takes back a way that failed, and hangs up when none is left.
    let methods = vec![MethodKind::Password, MethodKind::PublicKey];
    Odd { methods, login: Reaction::Refuse, ..Odd::default() }.start().await
}

fn logins(odd: &Running) -> usize {
    odd.heard().iter().filter(|heard| heard.starts_with("password")).count()
}

#[tokio::test]
async fn a_failed_login_is_shared_and_the_next_one_tries_again() {
    let odd = refusing().await;
    let shared = Arc::new(SharedTunnel::new(odd.server(password(&word()))));
    for tries in 1..=2 {
        let mut waiting = JoinSet::new();
        for _ in 0..10 {
            let shared = shared.clone();
            waiting.spawn(async move { PgFail::from(shared.get().await.err().unwrap()).message });
        }
        for message in waiting.join_all().await {
            let expected = "The SSH server refused the login of ana. It accepts: key.";
            assert_eq!(message, expected);
        }
        assert_eq!(logins(&odd), tries);
    }
}

#[tokio::test]
async fn whoever_gives_up_does_not_stop_the_others() {
    let line = Line::new().await;
    line.set(Network::Silent);
    let shared = Arc::new(SharedTunnel::new(line.server()));
    let first = tokio::spawn({
        let shared = shared.clone();
        async move { shared.get().await.map(drop) }
    });
    sleep(Duration::from_millis(100)).await;
    let second = tokio::spawn(async move { shared.get().await.map(drop) });
    sleep(Duration::from_millis(100)).await;
    first.abort();
    line.set(Network::Works);
    timeout(SOON, second).await.expect("it hangs").unwrap().unwrap();
    assert_eq!(line.made(), 1);
}

/// The channel opens when nobody wants it any more. Without the task that waits for it, it would
/// stay open as long as the tunnel.
#[tokio::test]
async fn a_channel_that_comes_too_late_is_closed() {
    let answers_after = Some(Duration::from_millis(500));
    let odd = Odd { answers_after, ..Odd::default() }.start().await;
    let tunnel = Tunnel::open(&odd.server(key())).await.unwrap();
    let opening = tunnel.stream("pg19", 5432);
    assert!(timeout(Duration::from_millis(100), opening).await.is_err());
    // How many channels and connections have ended.
    let ended = async |channels, connections| {
        for _ in 0..100 {
            let closed = odd.heard().iter().filter(|heard| *heard == "a channel closed").count();
            if (closed, odd.ended()) == (channels, connections) {
                return;
            }
            sleep(Duration::from_millis(50)).await;
        }
        panic!("{:?}, and {} connections ended", odd.heard(), odd.ended());
    };
    ended(1, 0).await;
    // The tunnel still works, and it ends although somebody gave up.
    drop(tunnel.stream("pg19", 5432).await.unwrap());
    ended(2, 0).await;
    let opening = tunnel.stream("pg19", 5432);
    assert!(timeout(Duration::from_millis(100), opening).await.is_err());
    drop(tunnel);
    ended(3, 1).await;
}

/// The way to the database is dead, but the SSH server does not say so. Each new try is given up.
#[tokio::test]
async fn openings_without_an_answer_do_not_pile_up() {
    let odd = Odd { answers_after: None, ..Odd::default() }.start().await;
    let shared = SharedTunnel::new(odd.server(key()));
    for _ in 0..100 {
        let tunnel = shared.get().await.unwrap();
        let opening = tunnel.stream("pg19", 5432);
        assert!(timeout(Duration::from_millis(20), opening).await.is_err());
    }
    let heard = odd.heard();
    let count = |what: &str| heard.iter().filter(|heard| *heard == what).count();
    assert_eq!(count("connected"), 1);
    assert_eq!(count("open pg19:5432"), 16);
}

#[tokio::test]
async fn a_lost_tunnel_is_named_in_every_tab() {
    both(|db| async move {
        let line = Line::new().await;
        let far = through(&db, line.server());
        let tabs = Registry::new(Limits::default());
        let tab = async |id| tabs.get_or_open(id, "shop", &far.config).await;
        let (one, two) = (tab("one").await.unwrap(), tab("two").await.unwrap());
        run(&tab("three").await.unwrap(), "select 1").await.ok();
        run(&two, "create table t(a int)").await.ok();
        run(&two, "begin; insert into t values (1)").await.ok();

        // The first runs a statement, the second is in a transaction, and the third does nothing.
        let (output, ()) = tokio::join!(run(&one, "select pg_sleep(60)"), async {
            until(&db.client().await, &running("FETCH 10 ")).await;
            line.set(Network::Cut);
        });
        assert_eq!(output.one("failed")["error"]["kind"], "connection");
        assert_eq!(reason(&output), line.lost());
        line.until_closed().await;
        line.set(Network::Works);

        let Err(fail) = tab("two").await else { panic!("the loss was not reported") };
        assert_eq!((fail.kind, fail.message), (FailKind::Connection, line.lost()));
        for id in ["one", "two", "three"] {
            let session = tab(id).await.unwrap();
            assert_eq!(session.tx(), Tx::Auto);
            let output = run(&session, "select count(*) from t").await.ok();
            assert_eq!(output.rows()[0][0], "0", "nothing may be repeated");
        }
        assert_eq!(line.made(), 2);
    })
    .await;
}

const SLOW: &str = "create table t(a int);
    create function slow() returns trigger language plpgsql
        as $$ begin perform pg_sleep(60); return new; end $$;
    create constraint trigger slow after insert on t deferrable initially deferred
        for each row execute function slow()";

/// Nobody can know how it ended, so nobody may claim to.
#[tokio::test]
async fn a_tunnel_lost_during_commit() {
    both(|db| async move {
        let client = db.client().await;
        client.batch_execute(SLOW).await.unwrap();
        let line = Line::new().await;
        let far = through(&db, line.server());

        let session = far.session().await;
        run(&session, "begin; insert into t values (1)").await.ok();
        let (output, ()) = tokio::join!(run(&session, "commit"), async {
            until(&client, &running("commit")).await;
            line.set(Network::Cut);
        });
        assert_eq!(reason(&output), line.lost());
        line.until_closed().await;
        line.set(Network::Works);

        let import = begin(&far, same("csv", "t", &["a"])).await.unwrap();
        import.part(0, b"a\n1\n").await.unwrap();
        let (finished, ()) = tokio::join!(import.finish(1), async {
            until(&client, &running("COMMIT")).await;
            line.set(Network::Cut);
        });
        let Err(ImportFail::Pg(fail)) = finished else { panic!("{finished:?}") };
        let expected = format!(
            "The connection was lost while Postgres was saving the rows, so they may be in the \
             table or not. Look before you import them again. ({})",
            line.lost()
        );
        assert_eq!(fail.message, expected);
        assert!(!import.cancel().await, "it may not be called undone");
    })
    .await;
}

/// Sends rows until something goes wrong, and returns what the user reads.
async fn send_until_it_fails(import: &rustgres::pg::import::Import) -> String {
    let part = format!("{}\n", "x".repeat(1000)).repeat(1000);
    for number in 0.. {
        // On a busy computer the line can be lost before the first part is through.
        let header = if number == 0 { "a\n" } else { "" };
        match import.part(number, format!("{header}{part}").as_bytes()).await {
            Ok(_) => {}
            Err(ImportFail::Pg(fail)) => return fail.message,
            Err(other) => panic!("{other:?}"),
        }
    }
    unreachable!()
}

/// Cut, it ends at once. A line that is only silent counts as lost after a minute.
#[tokio::test]
async fn a_tunnel_lost_during_an_import() {
    both(|db| async move {
        db.client().await.batch_execute("create table t(a text)").await.unwrap();
        for (how, least, most) in [(Network::Cut, 0, 10), (Network::Silent, 40, 80)] {
            let line = Line::new().await;
            let far = through(&db, line.server());
            let idle = far.session().await;
            let import = begin(&far, same("csv", "t", &["a"])).await.unwrap();
            let lose = async {
                sleep(Duration::from_millis(500)).await;
                line.set(how);
                Instant::now()
            };
            let ended = async { (send_until_it_fails(&import).await, Instant::now()) };
            let both = async { tokio::join!(ended, lose) };
            let result = timeout(Duration::from_secs(100), both).await;
            let ((message, end), start) = result.expect("the import hangs");
            assert_eq!(message, line.lost());
            let seconds = (end - start).as_secs();
            assert!((least..most).contains(&seconds), "it took {seconds} seconds");
            assert!(import.cancel().await, "nothing was written");
            assert!(idle.is_lost());
        }
    })
    .await;
}

#[test]
fn a_connection_does_not_print_the_secrets_of_its_tunnel() {
    let (passphrase, password_there) = (word(), word());
    let login = rustgres::pg::tunnel::Login::Key {
        key: file("ed25519-openssh.locked").into(),
        passphrase: Some(passphrase.as_str().into()),
    };
    let make = |login| Some(Arc::new(SharedTunnel::new(ssh(22, login))));
    let mut config = ConnConfig::from_url("postgres://ana:pg-secret@db/shop").unwrap();
    config.ssh = make(login.clone());
    let printed = format!("{config:?} {config:#?}");
    assert!(printed.contains("host-a") || printed.contains("ssh"), "{printed}");
    let body = file("ed25519-openssh.locked");
    let line = body.lines().nth(1).unwrap();
    for secret in ["pg-secret", &passphrase, line] {
        assert!(!printed.contains(secret), "{printed}");
    }
    // Other tabs may go on only when all of it is the same.
    let mut same = config.clone();
    same.ssh = make(login);
    assert_eq!(same, config);
    same.ssh = make(password(&password_there));
    assert_ne!(same, config);
    assert!(!format!("{same:?}").contains(&password_there));
}

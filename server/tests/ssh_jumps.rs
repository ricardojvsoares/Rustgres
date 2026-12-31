//! An SSH server behind one or two jump hosts. Who gets which login, what is said when one of them
//! fails, and that nothing stays open.

mod common;

use common::{
    ssh::{HostKey, Line, Network, Odd, Reaction, Running, made_file, made_key, password, way},
    word,
};
use russh::MethodKind;
use rustgres::pg::{
    event::{FailKind, PgFail},
    tunnel::{Login, SharedTunnel, SshServer, Tunnel, TunnelFail, Tunnels},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinSet,
    time::{sleep, timeout},
};

const SOON: Duration = Duration::from_secs(5);

/// Two jump hosts and the SSH server, in this order. Each has its own key, user and password.
struct Servers {
    running: [Running; 3],
    passwords: [String; 3],
}

const USERS: [&str; 3] = ["one", "two", "three"];

fn usual(number: usize) -> Odd {
    let methods = vec![MethodKind::Password];
    Odd { key: HostKey::Made(number as u8 + 1), methods, ..Odd::default() }
}

impl Servers {
    async fn new() -> Servers {
        Servers::with(usual).await
    }

    async fn with(odd: impl Fn(usize) -> Odd) -> Servers {
        let running = [odd(0).start().await, odd(1).start().await, odd(2).start().await];
        Servers { running, passwords: [word(), word(), word()] }
    }

    /// The servers without the ways to them.
    fn each(&self) -> [SshServer; 3] {
        [0, 1, 2].map(|n| {
            let login = password(&self.passwords[n]);
            SshServer { user: USERS[n].into(), ..self.running[n].server(login) }
        })
    }

    fn way(&self) -> SshServer {
        way(self.each())
    }

    fn port(&self, number: usize) -> u16 {
        self.running[number].port
    }

    /// What a server hears that lets us in.
    fn login(&self, number: usize) -> Vec<String> {
        let user = format!("user {}", USERS[number]);
        vec!["connected".into(), user, format!("password {}", self.passwords[number])]
    }

    /// Whether every connection to every server has ended.
    fn is_over(&self) -> bool {
        self.running.iter().all(|server| {
            let made = server.heard().iter().filter(|heard| *heard == "connected").count();
            made == server.ended()
        })
    }

    async fn until_over(&self) {
        let over = async {
            while !self.is_over() {
                sleep(Duration::from_millis(20)).await;
            }
        };
        let heard = || self.running.each_ref().map(|server| (server.heard().len(), server.ended()));
        assert!(timeout(SOON, over).await.is_ok(), "something is still open: {:?}", heard());
    }
}

/// Sends back what it gets, like a database behind the servers.
async fn echo() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let (mut from, mut to) = stream.split();
                let _ = tokio::io::copy(&mut from, &mut to).await;
            });
        }
    });
    port
}

/// Takes calls and says nothing.
async fn silent() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

fn at(port: u16, server: &SshServer) -> SshServer {
    SshServer { host: "127.0.0.1".into(), port, ..server.clone() }
}

async fn fail(server: &SshServer) -> TunnelFail {
    let Err(fail) = Tunnel::open(server).await else { panic!("{} let us in", server.port) };
    fail
}

async fn message(server: &SshServer) -> String {
    match fail(server).await {
        TunnelFail::Failed(fail) => {
            assert!(matches!(fail.kind, FailKind::Connection | FailKind::Refused));
            fail.message
        }
        TunnelFail::UnknownKey { key, .. } => panic!("unknown key {key:?}"),
    }
}

/// What a user reads whose connection ended for no known reason.
fn reason(tunnel: &Tunnel) -> String {
    tunnel.explain(PgFail::new(FailKind::Connection, "It ended.")).message
}

#[tokio::test]
async fn each_server_gets_its_own_login_and_hears_only_where_to_go_next() {
    let servers = Servers::new().await;
    let database = echo().await;
    let tunnel = Tunnel::open(&servers.way()).await.unwrap();
    let mut stream = tunnel.stream("127.0.0.1", database).await.unwrap();
    // More than any of the servers or channels holds back.
    let sent: Vec<u8> = (0..4_000_000_u32).map(|n| (n % 251) as u8).collect();
    let mut back = vec![0; sent.len()];
    let (mut from, mut to) = tokio::io::split(&mut stream);
    let (read, written) = tokio::join!(from.read_exact(&mut back), to.write_all(&sent));
    read.unwrap();
    written.unwrap();
    assert!(back == sent);

    for (n, next) in [servers.port(1), servers.port(2), database].into_iter().enumerate() {
        let mut expected = servers.login(n);
        expected.push(format!("open 127.0.0.1:{next}"));
        assert!(servers.running[n].heard() == expected, "server {n} heard something else");
    }

    // They end with the last one who uses them.
    drop(tunnel);
    sleep(Duration::from_millis(300)).await;
    assert!(!servers.is_over());
    stream.write_all(b"still there").await.unwrap();
    stream.read_exact(&mut back[..11]).await.unwrap();
    assert_eq!(&back[..11], b"still there");
    drop(stream);
    servers.until_over().await;
}

#[tokio::test]
async fn one_jump_host_is_enough() {
    let servers = Servers::new().await;
    let [_, jump, server] = servers.each();
    let tunnel = Tunnel::open(&way([jump, server])).await.unwrap();
    tunnel.stream("127.0.0.1", echo().await).await.unwrap();
    assert!(servers.running[0].heard().is_empty());
    assert!(servers.running[1].heard()[..3] == servers.login(1));
    assert!(servers.running[2].heard()[..3] == servers.login(2));
}

#[tokio::test]
async fn nobody_logs_in_to_a_server_whose_key_is_not_confirmed() {
    for unknown in 0..3 {
        for previous in [None, Some(made_key(7).public_key().clone())] {
            let servers = Servers::new().await;
            let mut each = servers.each();
            each[unknown].approved = previous.clone();
            let port = each[unknown].port;
            let TunnelFail::UnknownKey { key, message, jump } = fail(&way(each)).await else {
                panic!("not about the key")
            };
            assert_eq!(*key, *made_key(unknown as u8 + 1).public_key());
            assert_eq!(jump, [Some(1), Some(2), None][unknown]);
            let (before, end) =
                [("Jump host 1: ", ""), ("Jump host 2: ", " to it"), ("", " to it")][unknown];
            let how = if previous.is_some() { "has changed" } else { "is not approved" };
            let expected =
                format!("{before}The key of 127.0.0.1:{port} {how}. No login was sent{end}.");
            assert_eq!(message, expected);

            servers.until_over().await;
            for n in 0..3 {
                let heard = servers.running[n].heard();
                match n {
                    n if n < unknown => assert!(heard[..3] == servers.login(n)),
                    n if n == unknown => assert_eq!(heard, ["connected"]),
                    _ => assert!(heard.is_empty()),
                }
            }
        }
    }
}

#[tokio::test]
async fn a_refused_login_names_the_server_and_ends_the_way_to_it() {
    for refusing in 0..3 {
        let servers = Servers::with(|n| {
            let login = if n == refusing { Reaction::RefuseAll } else { Reaction::Accept };
            Odd { login, ..usual(n) }
        })
        .await;
        let before = ["Jump host 1: ", "Jump host 2: ", ""][refusing];
        let user = USERS[refusing];
        let expected = format!("{before}The SSH server refused the login of {user}.");
        assert_eq!(message(&servers.way()).await, expected);
        servers.until_over().await;
        for server in &servers.running[refusing + 1..] {
            assert!(server.heard().is_empty());
        }
    }
}

/// All keys are opened first, so that a wrong passphrase is not found out after the first login.
#[tokio::test]
async fn a_private_key_that_does_not_open_is_named_before_anybody_is_called() {
    for wrong in 0..3 {
        let servers = Servers::new().await;
        let mut each = servers.each();
        let (key, passphrase) = (made_file(1, Some("open-it")).into(), Some(word().into()));
        each[wrong].login = Login::Key { key, passphrase };
        let before = ["Jump host 1: ", "Jump host 2: ", ""][wrong];
        let expected = format!("{before}The passphrase does not open the private key.");
        assert_eq!(message(&way(each)).await, expected);
        assert!(servers.running.iter().all(|server| server.heard().is_empty()));
    }
}

#[tokio::test]
async fn a_server_that_cannot_be_reached_is_named_by_the_one_before_it() {
    let servers = Servers::new().await;
    let [one, two, three] = servers.each();
    // Nobody listens there any more.
    let (listener, free) = silent().await;
    drop(listener);
    let nobody = |server| at(free, server);
    let unreachable =
        format!("could not reach 127.0.0.1:{free}: the name is wrong, or nothing answers there.");
    for (server, expected) in [
        (
            way([nobody(&one), two.clone(), three.clone()]),
            format!("Jump host 1: Nothing answers at 127.0.0.1:{free}."),
        ),
        (
            way([one.clone(), nobody(&two), three.clone()]),
            format!("Jump host 1: The SSH server {unreachable}"),
        ),
        (
            way([one.clone(), two.clone(), nobody(&three)]),
            format!("Jump host 2: The SSH server {unreachable}"),
        ),
    ] {
        assert_eq!(message(&server).await, expected);
        servers.until_over().await;
    }
    assert!(servers.running[2].heard().is_empty());

    let tunnel = Tunnel::open(&servers.way()).await.unwrap();
    let Err(fail) = tunnel.stream("127.0.0.1", free).await else { panic!("somebody answers") };
    assert_eq!(fail.message, format!("The SSH server {unreachable}"));
}

/// It hangs up at once.
async fn no_ssh_server() -> u16 {
    let (listener, port) = silent().await;
    tokio::spawn(async move {
        loop {
            drop(listener.accept().await.unwrap());
        }
    });
    port
}

#[tokio::test]
async fn what_is_no_ssh_server_is_named() {
    let servers = Servers::new().await;
    let port = no_ssh_server().await;
    for (n, before) in ["Jump host 1: ", "Jump host 2: ", ""].into_iter().enumerate() {
        let mut each = servers.each();
        each[n] = at(port, &each[n]);
        let expected =
            format!("{before}127.0.0.1:{port} closed the connection. Is it an SSH server?");
        assert_eq!(message(&way(each)).await, expected);
        servers.until_over().await;
    }
}

/// Each server has 10 seconds of its own.
#[tokio::test]
async fn a_server_without_an_answer_is_named_and_the_way_to_it_ends() {
    let mut tries = JoinSet::new();
    for (n, before) in ["Jump host 1: ", "Jump host 2: ", ""].into_iter().enumerate() {
        tries.spawn(async move {
            let servers = Servers::new().await;
            let (_listener, port) = silent().await;
            let mut each = servers.each();
            each[n] = at(port, &each[n]);
            let started = Instant::now();
            let expected = format!("{before}127.0.0.1:{port} did not answer in 10 seconds.");
            assert_eq!(message(&way(each)).await, expected);
            assert!((10..13).contains(&started.elapsed().as_secs()));
            servers.until_over().await;
        });
    }
    // Here it is the server before it that never says whether it got through.
    for (n, before) in ["Jump host 1", "Jump host 2"].into_iter().enumerate() {
        tries.spawn(async move {
            let mute = |m| match m == n {
                true => Odd { answers_after: None, ..usual(m) },
                false => usual(m),
            };
            let servers = Servers::with(mute).await;
            let next = servers.port(n + 1);
            let expected =
                format!("{before}: The SSH server did not reach 127.0.0.1:{next} in 10 seconds.");
            assert_eq!(message(&servers.way()).await, expected);
            servers.until_over().await;
        });
    }
    tries.join_all().await;
}

/// The limit is for each server, not for all of them.
#[tokio::test]
async fn slow_servers_are_waited_for_one_by_one() {
    let slow = Some(Duration::from_secs(6));
    let servers = Servers::with(|n| Odd { answers_after: slow, ..usual(n) }).await;
    let started = Instant::now();
    if let Err(fail) = Tunnel::open(&servers.way()).await {
        panic!("{}", PgFail::from(fail).message);
    }
    assert!(started.elapsed() > Duration::from_secs(12));
}

#[tokio::test]
async fn nothing_stays_open_when_nobody_waits_any_more() {
    for mute in 0..2 {
        let servers = Servers::with(|n| match n == mute {
            true => Odd { answers_after: None, ..usual(n) },
            false => usual(n),
        })
        .await;
        let shared = SharedTunnel::new(servers.way());
        let given_up = timeout(Duration::from_secs(1), shared.get()).await;
        assert!(given_up.is_err());
        assert_eq!(servers.running[mute].heard().len(), 4, "it was not asked for a channel yet");
        servers.until_over().await;
    }
}

#[tokio::test]
async fn a_deleted_connection_ends_the_whole_way() {
    let servers = Servers::new().await;
    let tunnels = Tunnels::default();
    let shared = tunnels.of("a", servers.way());
    let tunnel = shared.get().await.unwrap();
    let mut stream = tunnel.stream("127.0.0.1", echo().await).await.unwrap();
    assert!(servers.running.iter().all(|server| server.heard().len() == 4 && server.ended() == 0));
    // Its users still exist.
    tunnels.retire("a").end();
    servers.until_over().await;
    assert!(stream.read_u8().await.is_err());
    assert!(tunnel.is_closed());
    let fail = PgFail::from(shared.get().await.err().unwrap());
    assert_eq!(fail.message, "The connection was deleted.");
}

#[tokio::test]
async fn all_who_need_the_way_at_once_share_one_login_at_each_server() {
    let servers = Servers::new().await;
    let shared = Arc::new(SharedTunnel::new(servers.way()));
    let mut users = JoinSet::new();
    for _ in 0..10 {
        let shared = shared.clone();
        users.spawn(async move { shared.get().await.map_err(PgFail::from).unwrap() });
    }
    let tunnels = users.join_all().await;
    assert!(tunnels.iter().all(|tunnel| Arc::ptr_eq(tunnel, &tunnels[0])));
    for (n, server) in servers.running.iter().enumerate() {
        assert!(server.heard()[..3] == servers.login(n));
        assert!(server.heard().len() <= 4, "it was asked twice");
    }
}

/// Servers with a line before each of them, and the way along these lines.
async fn lines() -> (Servers, [Line; 3], SshServer) {
    let servers = Servers::new().await;
    let line = async |n| Line::to("127.0.0.1", servers.port(n)).await;
    let lines = [line(0).await, line(1).await, line(2).await];
    let mut each = servers.each();
    for (server, line) in each.iter_mut().zip(&lines) {
        server.port = line.port;
    }
    (servers, lines, way(each))
}

/// Waits until the reader learns that it is over.
async fn end_of(mut stream: impl AsyncReadExt + Unpin) {
    let mut rest = Vec::new();
    let _ = stream.read_to_end(&mut rest).await;
}

#[tokio::test]
async fn a_lost_server_is_named_and_takes_the_way_behind_it_along() {
    let database = echo().await;
    for lost in 0..3 {
        let (servers, lines, server) = lines().await;
        let shared = SharedTunnel::new(server);
        let tunnel = shared.get().await.unwrap();
        let stream = tunnel.stream("127.0.0.1", database).await.unwrap();
        assert_eq!(reason(&tunnel), "It ended.");

        lines[lost].set(Network::Cut);
        assert!(timeout(SOON, end_of(stream)).await.is_ok(), "its users were not told");
        let before = ["Jump host 1: ", "Jump host 2: ", ""][lost];
        let expected = format!("{before}{}", lines[lost].lost());
        assert_eq!(reason(&tunnel), expected);
        assert!(tunnel.is_closed() && !tunnel.is_usable());
        drop(tunnel);
        servers.until_over().await;
        assert!(lines.iter().all(|line| line.open() == 0));

        // Whoever comes next gets a new way.
        lines[lost].set(Network::Works);
        let tunnel = shared.get().await.unwrap();
        assert!(tunnel.stream("127.0.0.1", database).await.is_ok());
        assert_eq!(lines.each_ref().map(|line| line.made()), [2; 3]);
    }
}

/// Nothing says that the line is dead. The first server notices it before those behind it do, which
/// hear nothing any more either.
#[tokio::test]
async fn a_silent_line_is_noticed_where_it_is() {
    let database = echo().await;
    let mut tries = JoinSet::new();
    for silent in 0..3 {
        tries.spawn(async move {
            let (servers, lines, server) = lines().await;
            let tunnel = Tunnel::open(&server).await.unwrap();
            let stream = tunnel.stream("127.0.0.1", database).await.unwrap();
            lines[silent].set(Network::Silent);
            let started = Instant::now();
            let told = timeout(Duration::from_secs(100), end_of(stream)).await;
            assert!(told.is_ok(), "nobody noticed");
            // Four times 15 seconds, and two more each time for every jump host before it.
            let usual = 60 + 8 * silent as u64;
            let seconds = started.elapsed().as_secs();
            assert!((usual - 5..usual + 20).contains(&seconds), "it took {seconds} seconds");
            let before = ["Jump host 1: ", "Jump host 2: ", ""][silent];
            assert_eq!(reason(&tunnel), format!("{before}{}", lines[silent].lost()));
            drop(tunnel);
            // A server behind a silent line cannot learn of it.
            let near = servers.running.iter().take(silent);
            for server in near {
                let over = async {
                    while server.ended() == 0 {
                        sleep(Duration::from_millis(20)).await;
                    }
                };
                assert!(timeout(SOON, over).await.is_ok(), "the way there is still open");
            }
        });
    }
    tries.join_all().await;
}

/// The way ends while the next server is called.
#[tokio::test]
async fn a_jump_host_lost_during_a_login_is_named() {
    let (servers, lines, _) = lines().await;
    let (_listener, port) = silent().await;
    let mut each = servers.each();
    each[0].port = lines[0].port;
    each[1] = at(port, &each[1]);
    let server = way(each);
    let (message, ()) = tokio::join!(message(&server), async {
        sleep(Duration::from_secs(1)).await;
        lines[0].set(Network::Cut);
    });
    assert_eq!(message, format!("Jump host 1: {}", lines[0].lost()));
    servers.until_over().await;
}

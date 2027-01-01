//! From the first contact with an SSH server to the login.

mod common;

use common::{
    ssh::{HostKey, Odd, Reaction, file, key, made_key, password, public_key, right_password, ssh},
    word,
};
use russh::{
    MethodKind::{KeyboardInteractive, Password, PublicKey},
    Preferred, kex,
    keys::Algorithm,
};
use rustgres::pg::{
    event::PgFail,
    tunnel::{Login, SshServer, Tunnel, TunnelFail},
};
use std::{
    borrow::Cow,
    fs,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{io::AsyncWriteExt, net::TcpListener, sync::Semaphore, task::JoinSet, time::timeout};

/// Why nobody could log in. What the user reads never has a secret in it.
async fn fail(server: &SshServer) -> TunnelFail {
    let Err(fail) = Tunnel::open(server).await else { panic!("{} let us in", server.port) };
    let secrets: Vec<&str> = match &server.login {
        Login::Password(password) => vec![password.expose()],
        Login::Key { key, passphrase } => {
            let lines = key.expose().lines().filter(|line| line.len() > 40);
            lines.chain(passphrase.iter().map(|passphrase| passphrase.expose().as_str())).collect()
        }
    };
    for text in [format!("{fail:?}"), PgFail::from(fail.clone()).message, format!("{server:?}")] {
        for secret in &secrets {
            assert!(!text.contains(secret), "a secret is in: {text}");
        }
    }
    fail
}

async fn message(server: &SshServer) -> String {
    match fail(server).await {
        TunnelFail::Failed(fail) => fail.message,
        TunnelFail::UnknownKey { key, .. } => panic!("unknown key {key:?}"),
    }
}

#[tokio::test]
async fn every_kind_of_key_logs_in() {
    // Only a few keys are opened at once, and those that wait for it have 10 seconds.
    let places = Arc::new(Semaphore::new(4));
    let mut logins = JoinSet::new();
    for entry in fs::read_dir("/keys").unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        let old = name.ends_with("-sec1.locked") || name == "rsa-aes256.locked";
        let is_key = name.ends_with(".plain") || name.ends_with(".locked");
        if !is_key || old || name == "dsa.plain" {
            continue;
        }
        let login =
            Login::Key { key: file(&name).into(), passphrase: Some(file("passphrase").into()) };
        let places = places.clone();
        logins.spawn(async move {
            let _place = places.acquire().await;
            if let Err(fail) = Tunnel::open(&ssh(22, login)).await {
                panic!("{name}: {}", PgFail::from(fail).message);
            }
        });
    }
    assert_eq!(logins.len(), 51);
    logins.join_all().await;
}

/// As a password, or as the answer to a question.
#[tokio::test]
async fn a_password_logs_in() {
    for port in [22, 23, 24] {
        Tunnel::open(&ssh(port, right_password())).await.unwrap();
    }
}

#[tokio::test]
async fn a_refused_login_names_what_is_accepted() {
    let nobody = |port, login| SshServer { user: "bob".into(), ..ssh(port, login) };
    for (server, user, accepted) in [
        (ssh(22, password(&word())), "ana", "key, password"),
        (ssh(23, password(&word())), "ana", "password"),
        (ssh(24, password(&word())), "ana", "password"),
        (ssh(25, right_password()), "ana", "key"),
        (ssh(23, key()), "ana", "password"),
        (nobody(22, key()), "bob", "key, password"),
    ] {
        let expected =
            format!("The SSH server refused the login of {user}. It accepts: {accepted}.");
        assert_eq!(message(&server).await, expected, "port {}", server.port);
    }
}

/// Servers that count failed logins would count each of them.
#[tokio::test]
async fn a_password_is_sent_once() {
    let word = word();
    for (methods, sent) in [
        (vec![Password, KeyboardInteractive], format!("password {word}")),
        (vec![KeyboardInteractive], format!("answers [\"{word}\"]")),
    ] {
        let questions = &[("Password: ", false)];
        let odd = Odd { methods, questions, login: Reaction::Refuse, ..Odd::default() };
        let odd = odd.start().await;
        let text = message(&odd.server(password(&word))).await;
        assert!(text.starts_with("The SSH server refused the login of ana."), "{text}");
        assert_eq!(odd.heard(), ["connected", "user ana", &sent]);
    }
}

/// A password that the server does not want is not sent.
#[tokio::test]
async fn a_password_stays_here_when_only_keys_are_accepted() {
    let odd = Odd { methods: vec![PublicKey], ..Odd::default() }.start().await;
    message(&odd.server(right_password())).await;
    assert_eq!(odd.heard(), ["connected", "user ana"]);
}

#[tokio::test]
async fn more_than_a_password_is_not_supported() {
    const MORE: &str = "The SSH server asks for more than a key or a password. Rustgres does not \
                        support that.";
    let ask = |questions, login| Odd {
        methods: vec![KeyboardInteractive],
        questions,
        login,
        ..Odd::default()
    };
    for questions in [&[("Password: ", false), ("Code: ", false)][..], &[("Name: ", true)]] {
        let odd = ask(questions, Reaction::Accept).start().await;
        assert_eq!(message(&odd.server(right_password())).await, MORE);
        assert_eq!(odd.heard(), ["connected", "user ana"], "nothing may be answered");
    }
    let odd = ask(&[("Password: ", false)], Reaction::WantMore).start().await;
    assert_eq!(message(&odd.server(right_password())).await, MORE);
    let odd = Odd { methods: vec![PublicKey], login: Reaction::WantMore, ..Odd::default() };
    let odd = odd.start().await;
    assert_eq!(message(&odd.server(key())).await, MORE);
}

/// Some servers only want to say something.
#[tokio::test]
async fn a_message_without_a_question_is_answered() {
    let odd = Odd { methods: vec![KeyboardInteractive], ..Odd::default() }.start().await;
    Tunnel::open(&odd.server(right_password())).await.unwrap();
    assert_eq!(odd.heard(), ["connected", "user ana", "answers []"]);
}

#[tokio::test]
async fn an_unknown_key_ends_the_login_before_it_begins() {
    for (approved, how) in
        [(None, "is not approved"), (Some(public_key("host-b-ed25519.pub")), "has changed")]
    {
        for login in [right_password(), key()] {
            let odd = Odd { methods: vec![Password, PublicKey], ..Odd::default() }.start().await;
            let server = SshServer { approved: approved.clone(), ..odd.server(login) };
            let TunnelFail::UnknownKey { key, message, .. } = fail(&server).await else {
                panic!("not an unknown key");
            };
            assert_eq!(key.key_data(), made_key(9).public_key().key_data());
            let address = format!("127.0.0.1:{}", odd.port);
            assert_eq!(message, format!("The key of {address} {how}. No login was sent."));
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(odd.heard(), ["connected"], "it may not even learn the user name");
        }
    }
}

/// The user sees the new key, though it is of another kind.
#[tokio::test]
async fn a_key_of_another_kind_is_a_changed_key() {
    let odd = Odd {
        key: HostKey::File("ecdsa256-openssh.plain"),
        methods: vec![Password],
        ..Odd::default()
    };
    let odd = odd.start().await;
    let approved = Some(public_key("host-a-ed25519.pub"));
    let server = SshServer { approved, ..odd.server(right_password()) };
    let TunnelFail::UnknownKey { key, message, .. } = fail(&server).await else {
        panic!("not an unknown key");
    };
    assert_eq!(key.key_data(), public_key("ecdsa256-openssh.plain.pub").key_data());
    assert!(message.contains("has changed"), "{message}");
    assert_eq!(odd.heard(), ["connected", "connected"]);
}

/// A server has several keys, and only the approved one is asked for.
#[tokio::test]
async fn the_approved_kind_is_asked_for() {
    for kind in ["ed25519", "ecdsa", "rsa"] {
        let approved = Some(public_key(&format!("host-a-{kind}.pub")));
        Tunnel::open(&SshServer { approved, ..ssh(22, key()) }).await.unwrap();
        let approved = Some(public_key(&format!("host-b-{kind}.pub")));
        let TunnelFail::UnknownKey { key, .. } =
            fail(&SshServer { approved, ..ssh(22, key()) }).await
        else {
            panic!("not an unknown key");
        };
        let shown = public_key(&format!("host-a-{kind}.pub"));
        assert_eq!(key.key_data(), shown.key_data());
    }
}

#[tokio::test]
async fn old_methods_are_refused() {
    const OLD: &str = "The SSH server only offers methods that are no longer safe.";
    let exchange = Preferred { kex: Cow::Borrowed(&[kex::NONE]), ..Preferred::default() };
    let own_key =
        Preferred { key: Cow::Borrowed(&[Algorithm::Rsa { hash: None }]), ..Preferred::default() };
    let login = Preferred {
        key: Cow::Borrowed(&[Algorithm::Ed25519, Algorithm::Rsa { hash: None }]),
        ..Preferred::default()
    };
    let rsa = Login::Key { key: file("rsa-openssh.plain").into(), passphrase: None };
    // With a password, only the server's own signature can be the reason.
    for (preferred, own, method, with) in [
        (exchange, "ed25519-openssh.plain", Password, right_password()),
        (own_key, "rsa-openssh.plain", Password, right_password()),
        (login, "ed25519-openssh.plain", PublicKey, rsa),
    ] {
        let odd =
            Odd { key: HostKey::File(own), preferred, methods: vec![method], ..Odd::default() };
        let odd = odd.start().await;
        assert_eq!(message(&odd.server(with)).await, OLD);
        assert!(odd.heard().iter().all(|heard| heard == "connected"), "{:?}", odd.heard());
    }
}

#[tokio::test]
async fn an_rsa_key_does_not_sign_with_sha1() {
    let odd = Odd { methods: vec![PublicKey], ..Odd::default() }.start().await;
    let rsa = Login::Key { key: file("rsa-openssh.plain").into(), passphrase: None };
    Tunnel::open(&odd.server(rsa)).await.unwrap();
    assert_eq!(odd.heard(), ["connected", "key of ana: rsa-sha2-512"]);
}

#[tokio::test]
async fn a_key_is_read_before_anything_is_sent() {
    let odd = Odd::default().start().await;
    let login = |name, passphrase: Option<&str>| Login::Key {
        key: file(name).into(),
        passphrase: passphrase.map(Into::into),
    };
    for (login, expected) in [
        (login("ed25519-openssh.locked", None), "The private key needs its passphrase."),
        (
            login("ed25519-openssh.locked", Some(&word())),
            "The passphrase does not open the private key.",
        ),
        (login("dsa.plain", None), "This is not a private key that Rustgres can read."),
    ] {
        assert_eq!(message(&odd.server(login)).await, expected);
    }
    assert!(odd.heard().is_empty());
}

#[tokio::test]
async fn whoever_is_not_an_ssh_server() {
    let at = |host: &str, port| SshServer { host: host.into(), ..ssh(port, key()) };
    let nowhere = at("nowhere.invalid", 22);
    assert_eq!(message(&nowhere).await, "The SSH server nowhere.invalid was not found.");
    assert_eq!(message(&at("ssh", 99)).await, "Nothing answers at ssh:99.");
    let closed = "pg19:5432 closed the connection. Is it an SSH server?";
    assert_eq!(message(&at("pg19", 5432)).await, closed);

    let web = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = web.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut stream, _) = web.accept().await.unwrap();
        stream.write_all(b"HTTP/1.1 400 Bad Request\r\nServer: secret\r\n\r\n").await.unwrap();
    });
    let closed = format!("127.0.0.1:{port} closed the connection. Is it an SSH server?");
    assert_eq!(message(&at("127.0.0.1", port)).await, closed);
}

#[tokio::test]
async fn silence_ends_after_ten_seconds() {
    let mut tests = JoinSet::new();
    for greeting in ["", "SSH-2.0-odd\r\n"] {
        tests.spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = SshServer { host: "127.0.0.1".into(), ..ssh(port, key()) };
            let started = Instant::now();
            let accept = async {
                let (mut stream, _) = listener.accept().await.unwrap();
                stream.write_all(greeting.as_bytes()).await.unwrap();
                stream
            };
            let (message, _stream) = tokio::join!(message(&server), accept);
            assert_eq!(message, format!("127.0.0.1:{port} did not answer in 10 seconds."));
            assert!(started.elapsed() > Duration::from_secs(9), "{:?}", started.elapsed());
        });
    }
    timeout(Duration::from_secs(20), tests.join_all()).await.expect("it still waits");
}

/// The library takes everything that a server says for a sign of life.
#[tokio::test]
async fn a_server_that_only_talks_is_left() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = ssh(listener.local_addr().unwrap().port(), key());
    let server = SshServer { host: "127.0.0.1".into(), ..server };
    let talk = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        stream.write_all(b"SSH-2.0-odd\r\n").await.unwrap();
        // A message that is to be ignored, with an empty text and 6 bytes to fill it up.
        let nothing = [0, 0, 0, 12, 6, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        while stream.write_all(&nothing).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let both = async { tokio::join!(message(&server), talk).0 };
    let message = timeout(Duration::from_secs(15), both).await.expect("it still listens");
    assert_eq!(message, format!("127.0.0.1:{} did not answer in 10 seconds.", server.port));
}

/// Without a way to log in that is left, the connection ends at once.
#[tokio::test]
async fn a_refusal_that_names_nothing_is_a_refusal() {
    let odd = Odd { methods: vec![Password], login: Reaction::RefuseAll, ..Odd::default() };
    let odd = odd.start().await;
    let refused = "The SSH server refused the login of ana.";
    assert_eq!(message(&odd.server(password(&word()))).await, refused);
    assert_eq!(message(&odd.server(key())).await, refused);
}

#[tokio::test]
async fn a_connection_that_ends_during_the_login() {
    let odd = Odd { methods: vec![Password], login: Reaction::HangUp, ..Odd::default() };
    let odd = odd.start().await;
    let lost = format!("The SSH connection to 127.0.0.1:{} was lost.", odd.port);
    assert_eq!(message(&odd.server(right_password())).await, lost);
}

#[tokio::test]
async fn the_server_cannot_open_a_channel() {
    let odd = Odd { opens_channel: true, ..Odd::default() }.start().await;
    let _tunnel = Tunnel::open(&odd.server(right_password())).await.unwrap();
    for _ in 0..100 {
        if odd.heard().len() == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(odd.heard(), ["connected", "user ana", "the client refused a channel"]);
}

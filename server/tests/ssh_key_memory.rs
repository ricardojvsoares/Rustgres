//! How much memory the opening of private keys takes. Alone in its file, because it measures the
//! whole process.

mod common;

use common::word;
use rustgres::pg::{
    event::PgFail,
    tunnel::{Login, SshServer, Tunnel},
};
use std::{collections::BTreeSet, fs};
use tokio::task::JoinSet;

/// The most memory that this process has had, in MB.
fn peak() -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|line| line.strip_prefix("VmHWM:")).unwrap();
    line.trim().strip_suffix(" kB").unwrap().parse::<u64>().unwrap() / 1024
}

#[tokio::test]
async fn only_two_keys_take_memory_at_once() {
    let key = fs::read_to_string("/keys/ed25519-ppk3.locked").unwrap();
    // The most memory that a key may take, gone through once.
    let lines = key.lines().map(|line| match line.split_once(": ") {
        Some(("Argon2-Memory", _)) => "Argon2-Memory: 65536\n".to_owned(),
        Some(("Argon2-Passes", _)) => "Argon2-Passes: 1\n".to_owned(),
        _ => format!("{line}\n"),
    });
    let login =
        Login::Key { key: lines.collect::<String>().into(), passphrase: Some(word().into()) };
    let server = SshServer {
        host: "127.0.0.1".into(),
        port: 1,
        user: "ana".into(),
        login,
        approved: None,
        through: None,
    };
    let before = peak();
    let mut attempts = JoinSet::new();
    for _ in 0..12 {
        let server = server.clone();
        attempts
            .spawn(async move { PgFail::from(Tunnel::open(&server).await.err().unwrap()).message });
    }
    let said: BTreeSet<String> = attempts.join_all().await.into_iter().collect();
    let wrong = "The passphrase does not open the private key.";
    assert!(said.contains(wrong), "{said:?}");
    let taken = peak() - before;
    assert!((128..160).contains(&taken), "the keys took {taken} MB");
}

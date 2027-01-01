//! Reading private keys, as `ssh-keygen`, `openssl` and `puttygen` write them.

mod common;

use common::{random, ssh::file, word};
use data_encoding::{BASE64, HEXUPPER};
use russh::keys::{decode_secret_key, ssh_key::LineEnding};
use rustgres::{
    pg::{
        event::PgFail,
        tunnel::{Login, SshServer, Tunnel, key::read},
    },
    secret::Secret,
};
use std::{
    fs,
    time::{Duration, Instant},
};
use tokio::{runtime::Runtime, task::JoinSet, time::timeout};

const UNREADABLE: &str = "This is not a private key that Rustgres can read.";
const NEEDS_PASSPHRASE: &str = "The private key needs its passphrase.";
const WRONG_PASSPHRASE: &str = "The passphrase does not open the private key.";
const OLD_ENCRYPTION: &str =
    "The private key is encrypted in an old way. Convert it with: ssh-keygen -p -f <file>";
const TOO_COSTLY: &str = "Opening this private key would take too much time or memory. Encrypt it \
                          again with the usual settings.";

/// The names of all files with this ending that can be read.
fn files(ending: &str) -> Vec<String> {
    let names =
        fs::read_dir("/keys").unwrap().map(|e| e.unwrap().file_name().into_string().unwrap());
    let names = names.filter(|name| name.ends_with(ending) && name != "dsa.plain" && !is_old(name));
    names.collect()
}

/// Whether the encryption is one that cannot be read.
fn is_old(name: &str) -> bool {
    name.ends_with("-sec1.locked") || name == "rsa-aes256.locked"
}

/// Reads a key, and says what went wrong.
fn try_read(text: &str, passphrase: Option<&str>) -> Result<(), &'static str> {
    read(&Secret::from(text), passphrase.map(Secret::from).as_ref()).map(drop)
}

#[test]
fn a_key_without_a_passphrase() {
    let names = files(".plain");
    // Five kinds in OpenSSH's format and two of PuTTY, and ten PEM files.
    assert_eq!(names.len(), 5 * 3 + 10, "{names:?}");
    for name in names {
        let text = file(&name);
        assert_eq!(try_read(&text, None), Ok(()), "{name}");
        assert_eq!(try_read(&text, Some("needless")), Ok(()), "{name}");
        let pasted = format!("\r\n  {}\r\n\r\n", text.replace('\n', "\r\n"));
        assert_eq!(try_read(&pasted, None), Ok(()), "{name} with other line ends");
    }
}

#[test]
fn a_key_with_a_passphrase() {
    let names = files(".locked");
    assert_eq!(names.len(), 5 * 3 + 11, "{names:?}");
    let (right, wrong) = (&file("passphrase"), &word());
    std::thread::scope(|scope| {
        for name in &names {
            scope.spawn(move || {
                let text = file(name);
                assert_eq!(try_read(&text, Some(right)), Ok(()), "{name}");
                assert_eq!(try_read(&text, None), Err(NEEDS_PASSPHRASE), "{name}");
                assert_eq!(try_read(&text, Some(wrong)), Err(WRONG_PASSPHRASE), "{name}");
                assert_eq!(try_read(&text, Some("")), Err(WRONG_PASSPHRASE), "{name}");
                let pasted = text.replace('\n', "\r\n");
                assert_eq!(try_read(&pasted, Some(right)), Ok(()), "{name}");
            });
        }
    });
}

/// One element of a PEM file, of less than 256 bytes.
fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let body = parts.concat();
    let size = body.len() as u8;
    let size = if size < 128 { vec![size] } else { vec![0x81, size] };
    [&[tag], &size[..], &body].concat()
}

fn number(number: u64) -> Vec<u8> {
    // The zero keeps it from being negative.
    let bytes = [&[0], &number.to_be_bytes()[..]].concat();
    let start = (0..8).find(|&i| bytes[i] != 0 || bytes[i + 1] > 127).unwrap_or(8);
    der(2, &[&bytes[start..]])
}

fn pem(kind: &str, bytes: &[u8]) -> String {
    format!("-----BEGIN {kind}-----\n{}\n-----END {kind}-----\n", BASE64.encode(bytes))
}

/// A key in PKCS#8 whose encryption takes this way from the passphrase.
fn pkcs8(way: &[u8], settings: &[Vec<u8>]) -> String {
    let settings: Vec<&[u8]> = settings.iter().map(Vec::as_slice).collect();
    let way = der(0x30, &[&der(6, &[way]), &der(0x30, &settings)]);
    let aes = der(6, &[&[0x60, 0x86, 0x48, 1, 0x65, 3, 4, 1, 0x2a]]);
    let aes = der(0x30, &[&aes, &der(4, &[&random::<16>()])]);
    let both = der(6, &[&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 5, 0x0d]]);
    let both = der(0x30, &[&both, &der(0x30, &[&way, &aes])]);
    pem("ENCRYPTED PRIVATE KEY", &der(0x30, &[&both, &der(4, &[&random::<64>()])]))
}

fn scrypt(n: u64, r: u64, p: u64) -> String {
    let settings = [der(4, &[&random::<16>()]), number(n), number(r), number(p)];
    pkcs8(&[0x2b, 6, 1, 4, 1, 0xda, 0x47, 4, 0x0b], &settings)
}

fn pbkdf2(rounds: u64) -> String {
    let sha256 = der(6, &[&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 2, 9]]);
    let settings = [der(4, &[&random::<16>()]), number(rounds), der(0x30, &[&sha256, &[5, 0]])];
    pkcs8(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 5, 0x0c], &settings)
}

/// A key of `ssh-keygen` that says another number of rounds.
fn bcrypt(rounds: u32) -> String {
    let text = file("ed25519-openssh.locked");
    let body: String = text.lines().filter(|line| !line.starts_with("--")).collect();
    let mut bytes = BASE64.decode(body.as_bytes()).unwrap();
    // The length of the salt, 16, comes before the salt and the rounds.
    let salt = b"bcrypt\0\0\0\x18\0\0\0\x10";
    let start = bytes.windows(salt.len()).position(|part| part == salt).unwrap() + salt.len() + 16;
    bytes[start..start + 4].copy_from_slice(&rounds.to_be_bytes());
    pem("OPENSSH PRIVATE KEY", &bytes)
}

/// A key of `puttygen` with other settings, the memory in KB.
fn argon2(memory: u64, passes: u64) -> String {
    let text = file("ed25519-ppk3.locked");
    let lines = text.lines().map(|line| match line.split_once(": ") {
        Some(("Argon2-Memory", _)) => format!("Argon2-Memory: {memory}\n"),
        Some(("Argon2-Passes", _)) => format!("Argon2-Passes: {passes}\n"),
        _ => format!("{line}\n"),
    });
    lines.collect()
}

/// A file says itself how much work its passphrase takes. Without a passphrase nothing is computed,
/// so this never does the work, whatever the reader makes of the file.
#[test]
fn a_key_that_takes_too_much_is_refused() {
    let twice = argon2(8192, 13).replace("Argon2-Passes", "Argon2-Memory: 65537\nArgon2-Passes");
    for (name, usual, too_much) in [
        ("rounds", bcrypt(500), bcrypt(501)),
        ("most rounds", bcrypt(1), bcrypt(1 << 20)),
        ("iterations", pbkdf2(5_000_000), pbkdf2(5_000_001)),
        ("most iterations", pbkdf2(1), pbkdf2(u32::MAX.into())),
        ("scrypt memory", scrypt(1 << 16, 8, 1), scrypt(1 << 17, 8, 1)),
        ("a terabyte", scrypt(1 << 14, 8, 1), scrypt(1 << 30, 8, 1)),
        ("most of scrypt", scrypt(2, 1, 1), scrypt(1 << 63, 65535, 65535)),
        ("scrypt lanes", scrypt(2, 8, 1023), scrypt(2, 8, 1024)),
        ("large scrypt lanes", scrypt(16, 1024, 7), scrypt(16, 1024, 8)),
        ("scrypt memory twice", scrypt(1 << 16, 8, 16), scrypt(16, 32768, 16)),
        ("scrypt time", scrypt(1 << 16, 8, 16), scrypt(1 << 16, 8, 17)),
        ("Argon2 memory", argon2(65536, 1), argon2(65537, 1)),
        ("Argon2 time", argon2(65536, 32), argon2(65536, 33)),
        ("most of Argon2", argon2(8192, 256), argon2(1 << 20, 1 << 10)),
        ("two answers", argon2(8192, 13), twice),
    ] {
        assert_eq!(try_read(&usual, None), Err(NEEDS_PASSPHRASE), "{name}");
        assert_eq!(try_read(&too_much, None), Err(TOO_COSTLY), "{name}");
        // Only what was refused, so that a mistake in the reader costs nothing.
        assert_eq!(try_read(&too_much, Some(&word())), Err(TOO_COSTLY), "{name}");
    }
}

/// The library goes by the last beginning that it sees, and by what is in the file.
#[test]
fn a_file_with_two_beginnings_is_not_a_key() {
    let costly = scrypt(1 << 30, 8, 1);
    let (begin, rest) = costly.split_once('\n').unwrap();
    for first in ["OPENSSH PRIVATE KEY", "RSA PRIVATE KEY", "PRIVATE KEY", "EC PRIVATE KEY"] {
        let both = format!("-----BEGIN {first}-----\n{begin}\n{rest}");
        assert_eq!(try_read(&both, None), Err(UNREADABLE), "{first}");
        let other = costly.replace("ENCRYPTED PRIVATE KEY", first);
        assert_eq!(try_read(&other, None), Err(UNREADABLE), "{first}");
    }
    // The library takes the passphrase of the first for the second.
    let iv = HEXUPPER.encode(&random::<16>());
    let both = format!("-----BEGIN RSA PRIVATE KEY-----\nDEK-Info: AES-128-CBC,{iv}\n{costly}");
    assert_eq!(try_read(&both, None), Err(UNREADABLE));
}

#[test]
fn a_file_that_is_too_large_is_not_a_key() {
    let plain = file("ed25519-openssh.plain");
    let text = |lines: usize| format!("{}{plain}", "a line before the key\n".repeat(lines));
    assert_eq!(try_read(&text(2000), None), Ok(()));
    assert_eq!(try_read(&text(3000), None), Err(UNREADABLE));
    let mut key = decode_secret_key(&plain, None).unwrap();
    for (comment, expected) in [(11 * 1024, Ok(())), (13 * 1024, Err(UNREADABLE))] {
        key.set_comment("a".repeat(comment));
        let text = key.to_openssh(LineEnding::LF).unwrap();
        assert_eq!(try_read(&text, None), expected, "a comment of {comment} bytes");
    }
}

/// These files have no real check of the passphrase. What a wrong one makes of them must not be
/// taken for a key.
#[test]
fn many_wrong_passphrases() {
    for name in ["rsa-pkcs1.locked", "ecdsa256-pkcs8.locked"] {
        let text = file(name);
        for i in 0..300 {
            assert_eq!(try_read(&text, Some(&i.to_string())), Err(WRONG_PASSPHRASE), "{name}");
        }
    }
}

#[test]
fn an_old_encryption_names_the_way_out() {
    let names = ["ecdsa256-sec1.locked", "ecdsa384-sec1.locked", "ecdsa521-sec1.locked"];
    for name in names.into_iter().chain(["rsa-aes256.locked"]) {
        for passphrase in [None, Some(&*file("passphrase")), Some(&*word())] {
            assert_eq!(try_read(&file(name), passphrase), Err(OLD_ENCRYPTION), "{name}");
        }
    }
}

#[test]
fn what_is_not_a_key_that_can_be_used() {
    let plain = file("ed25519-openssh.plain");
    let half = &plain[..plain.len() / 2];
    let public = file("ed25519-openssh.plain.pub");
    let certificate = file("pg/ca.crt");
    let texts = ["", "hello", half, &public, &certificate, &file("dsa.plain")];
    for (number, text) in texts.into_iter().enumerate() {
        for passphrase in [None, Some(&*word())] {
            assert_eq!(try_read(text, passphrase), Err(UNREADABLE), "text {number}");
        }
    }
}

/// Whether a thread of this program is opening a private key now.
fn is_opening() -> bool {
    let is_named = |name: String| name.trim_end() == "private key";
    let threads = fs::read_dir("/proc/self/task").unwrap();
    threads
        .flatten()
        .any(|thread| fs::read_to_string(thread.path().join("comm")).is_ok_and(is_named))
}

/// One test for both, because the keys of one would keep those of the other waiting.
#[test]
fn a_slow_key_keeps_nobody_waiting() {
    let server = SshServer {
        host: "127.0.0.1".into(),
        port: 1,
        user: "ana".into(),
        login: Login::Key {
            key: file("ed25519-rounds.locked").into(),
            passphrase: Some(file("passphrase").into()),
        },
        approved: None,
        through: None,
    };
    // The program ends like this.
    let runtime = Runtime::new().unwrap();
    let given_up = runtime
        .block_on(async { timeout(Duration::from_millis(100), Tunnel::open(&server)).await });
    assert!(given_up.is_err(), "the key is not slow enough for this test");
    assert!(is_opening(), "the key has no thread of its own");
    drop(runtime);
    // How long the end took would say little on a busy computer.
    assert!(is_opening(), "the end waited for the key");

    // More keys than can be opened within the limit.
    let started = Instant::now();
    Runtime::new().unwrap().block_on(async {
        let mut attempts = JoinSet::new();
        for _ in 0..60 {
            let server = server.clone();
            attempts.spawn(async move {
                PgFail::from(Tunnel::open(&server).await.err().unwrap()).message
            });
        }
        let mut messages = attempts.join_all().await;
        // Its key was opened in time, which a slow computer may not manage for any of them.
        messages.retain(|message| message != "Nothing answers at 127.0.0.1:1.");
        messages.dedup();
        assert_eq!(messages, ["Opening the private key took more than 10 seconds."]);
    });
    assert!(started.elapsed() < Duration::from_secs(13), "{:?}", started.elapsed());
}

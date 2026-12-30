# SSH tunnels, step 2: the tunnel

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `server/src/pg/tunnel.rs` opens an SSH connection and gives each Postgres connection a channel in it. Only tests use it in this step.

**Architecture:** One `Tunnel` is one SSH connection. Every stream that it hands out keeps it open, so it closes with the last one. `ConnConfig` gives a stream to `connect_raw` instead of calling `connect`, and the `Canceller` opens its own.

**Tech stack:** `russh` 0.67.1 with `aws-lc-rs`. In the tests an OpenSSH server, and Postgres 15 and 19 with TLS.

**Spec:** [2026-12-24-ssh-tunnels-design.md](../specs/2026-12-24-ssh-tunnels-design.md)

**The trial comes first.** Task 1 ends with a report, and nothing after it starts before the answer. What it found is in the costs of the design, and changed the text below.

## Global constraints

- Without a tunnel nothing changes: `Config::connect` stays, and so does the library's own way to cancel.
- Neither the user name nor a secret is sent before the server's key is approved.
- No message holds a secret, or text that the SSH server sent. That includes the reason of a refused channel, a banner and the title of a question.
- Keys and certificates for the tests are made while testing. None is committed.
- No route, no stored field and no form. Those are steps 3 and 4.

## Review focus

- The key check, and what was sent before it (3).
- A connection that dies while much is being written, as in an import (1, 4).
- What stays open after a limit has passed, or after a tab was closed at a bad moment (4).
- A failed login is tried once, not once for each waiting tab or each method (3, 4).

## What `russh` 0.67.1 does

Read in its source. Whatever the tunnel depends on is tried in task 1.

**Good as it is.** The window of a channel grows only when its data is read, so a tab that nobody reads does not hold up the others. Channels that the server opens are refused. A new key in the middle of a connection ends it. The connection ends by itself when its `Handle` and all channels are gone.

**Must be set or added:**

| What it does | What the tunnel does |
|---|---|
| Accepts `ssh-rsa` with SHA-1 as the server's signature by default | Lists the kinds of keys itself |
| Leaves out the NIST curves for the key exchange, even when they are built in | Lists the key exchanges itself |
| Lets a channel receive 2 MB in advance | Allows 512 KB. A tab that nobody reads costs less, and the others are faster |
| Uses SHA-1 to sign with an RSA key unless told otherwise | Asks what the server accepts, uses SHA-256 if it does not say, and refuses if only SHA-1 is left |
| Sends no sign of life while a write to the network is stuck. An import on a dead line would wait for ever | Sets `inactivity_timeout` too, which also ends a stuck write |
| Goes on in the background when an attempt to connect is given up during the key exchange, and when a tunnel is dropped during a later one, for as long as the server says anything | Keeps hold of the TCP connection and closes it. A tunnel that nobody uses has 5 seconds to end by itself |
| Takes a server for alive as long as anything arrives, even when an exchange of keys never ends and nothing is sent any more | Asks for an answer once a minute, and closes the connection if none comes within three |
| Loses track of a channel when its opening is given up. If the server agrees later, it stays open | Opens in a task of its own that closes a late channel. At most 16 of them wait, for three minutes at most |
| Reports a login as refused, with an empty list of methods, when the connection was lost | Asks why the connection ended before it blames the login. A server that refuses and names no other way ends it too, and that is a refusal |
| Leaves a write waiting when a channel without room closes ([#867](https://github.com/Eugeny/russh/issues/867)) | Nothing. `tokio-postgres` reads in the same task and notices, as the trial showed |
| Keeps a small entry for each channel that we closed first ([#865](https://github.com/Eugeny/russh/issues/865)) | Nothing. Measured in task 1 |

**Key files.** A wrong passphrase has a different error for each format, and in PEM files it can look like a damaged file. A passphrase for a key that has none is an error. So Rustgres finds the beginning of the key itself, also after other text, and uses the passphrase only where one is needed. Two old kinds of encrypted PEM file cannot be read: ECDSA keys, and keys encrypted with anything but AES-128. The message names the command that converts them, `ssh-keygen -p -f <file>`.

**Costly keys.** A file says itself how much time and memory its passphrase takes, and the library does what it says. A small file could ask for a terabyte. So Rustgres reads these settings first and refuses what is beyond a limit. Measured several times in a release build on the computer of the trial, while other programs used it too:

| Way from the passphrase to the key | Limit | At the limit | Usual |
|---|---|---|---|
| bcrypt (OpenSSH) | 500 rounds | 3.1 to 4.9 s | 24 rounds, 0.15 s. `ssh-keygen -a 200`: 1.1 to 2.5 s |
| PBKDF2 (PEM) | 5 million rounds | 0.9 to 1.5 s with SHA-256, 2.3 to 5.4 s with SHA-512 | 2,048 rounds, 0.6 ms |
| scrypt (PEM) | 64 MB, gone through 16 times | 2.8 to 5.0 s | 16 MB once, 0.04 s |
| Argon2 (PuTTY) | 64 MB, gone through 32 times | 3.4 to 6.8 s | 8 MB 13 times, 0.2 s |

A process with one key at these limits took 72 MB at most, and with two at once 140 MB. scrypt also takes memory for its lanes, which could be as much again. So that part may have 1 MB.

A file may have 64 KB, and the key in it 16 KB. Two keys are opened at once, and whoever waits for that gives up after 10 seconds. A key that nobody waits for any more is still opened to the end, in a thread of its own, because it cannot be stopped. The program does not wait for it when it ends.

**Advisories and licences.** On 2026-12-25 none of the packages in the new `Cargo.lock` had a known advisory. All licences are permissive. It grows from 184 packages to 279, some of them only for Windows.

## Decisions

- **The stream keeps the tunnel open, not the tab.** `tokio-postgres` works in a task of its own that ends after the tab. If the tab kept the tunnel, closing it could cut off a last message. Whoever shares the tunnel only holds a weak reference.
- **One attempt for all who wait.** The attempt is a shared future with a result that can be copied. A failure goes to everybody who was waiting, and the next request starts a new one. If one of them gives up, the others go on.
- **One try with the password.** The server is first asked for its methods, as `ssh` does. Then the password is sent as `password` if that is offered, else as the answer to one hidden question. Trying both would count as two failed logins.
- **A server without the approved kind of key is asked once more,** for any kind. Its key is then a changed one, and the user can be shown the new one.
- **Stopping waits for Postgres.** A request that arrives late stops the next statement of the tab. Postgres closes that connection after it has acted, so through a tunnel the `Canceller` waits for this. Without one the library opens the connection itself, drops it as soon as it has written, and does not tell the address. This is not enough yet: a statement that ends by itself does not wait for the request, and neither does the next one. That gets a change of its own, for both ways.
- **The key exchange offers** ML-KEM with X25519, X25519, the three NIST curves, and Diffie-Hellman with SHA-2. Some servers with strict rules offer only the last two kinds.
- **The program calls itself `SSH-2.0-Rustgres`,** not by the name and version of the library.
- **An OpenSSH server for the usual cases, a small one inside the tests for odd ones.** OpenSSH cannot be told to ask two questions, stay silent, or open a channel to us. `russh` contains a server that can, and needs no further package.
- **One service makes all test keys.** It runs `ssh-keygen`, `openssl` and `puttygen` when it starts, and shares them through a volume. The keys come from the programs that people use, and the Postgres servers with TLS find their certificates there too.

## Messages that the design does not list

| Stage | Proposed text |
|---|---|
| Something else answers, or it is closed before the key is shown | `bastion:22` closed the connection. Is it an SSH server? |
| A code or a second method is wanted | The SSH server asks for more than a key or a password. Rustgres does not support that. |
| Passphrase missing | The private key needs its passphrase. |
| Passphrase wrong | The passphrase does not open the private key. |
| Key file not readable | This is not a private key that Rustgres can read. |
| Key too costly | Opening this private key would take too much time or memory. Encrypt it again with the usual settings. |
| Key takes too long | Opening the private key took more than 10 seconds. |
| Old encrypted PEM file | The private key is encrypted in an old way. Convert it with: `ssh-keygen -p -f <file>` |
| Lost during the login or while in use | The SSH connection to `bastion:22` was lost. |

## Interfaces

```rust
// pg/tunnel.rs
pub struct SshServer { pub host: String, pub port: u16, pub user: String, pub login: Login, pub approved: Option<PublicKey> }
pub enum Login { Password(Secret), Key { key: Secret, passphrase: Option<Secret> } }

/// The form of step 4 shows the key.
pub enum TunnelFail { UnknownKey { key: Box<PublicKey>, message: String }, Failed(PgFail) }

/// One SSH connection. It closes when the last of its streams is gone.
pub struct Tunnel { /* private */ }
impl Tunnel {
    pub async fn open(server: &SshServer) -> Result<Arc<Tunnel>, TunnelFail>;
    pub async fn stream(self: &Arc<Self>, host: &str, port: u16) -> Result<TunnelStream, PgFail>;
}

/// The tunnel of a saved connection, opened when somebody needs it.
pub struct SharedTunnel { /* private */ }
impl SharedTunnel {
    pub fn new(server: SshServer) -> SharedTunnel;
    pub async fn get(&self) -> Result<Arc<Tunnel>, TunnelFail>;
}

// pg/connect.rs
pub struct ConnConfig { /* as before */ pub ssh: Option<Arc<SharedTunnel>> }
```

`ConnConfig::connect` uses the tunnel if there is one, so sessions, imports and the catalog do not change. Two configurations are equal when their SSH servers are, so a tab notices a change as before. Step 3 has to hand out the same `SharedTunnel` for the same saved connection.

## Task 1: the trial

Written to be thrown away, and not committed. Tests that prove useful come back in later tasks.

- [ ] The two services in `compose.test.yaml`: the SSH server with its keys, and Postgres 15 and 19 with TLS.
- [ ] **Build.** The release image for amd64: size, and time of a clean build, each with and without `russh`. For arm64 the binary is cross-compiled and started in emulation. Its build time can only be measured by CI, after a push.
- [ ] **Key files.** Ed25519, ECDSA with three curves and RSA, in OpenSSH, PEM (PKCS#1, SEC1, PKCS#8) and PuTTY (versions 2 and 3), each without a passphrase, with the right, a wrong and none. Each that is read also logs in.
- [ ] **Sharing.** One tab stops reading a large export. Another tab then runs a statement, and the first is stopped. Both times are compared with those before the export. The memory is measured with one and with ten such tabs.
- [ ] **TLS.** `disable`, `prefer`, `require` and `verify-full`, with a server that has TLS and one that does not. `verify-full` with the wrong name is refused. A running statement is cancelled in each mode, with and without a tunnel.
- [ ] **Closing.** After the last tab, the SSH server has no process left for us. After 1,000 cancels in one tunnel, new channels still open, and the memory is compared.
- [ ] **Loss.** The line is cut, and separately goes silent, while an import writes with no room left in the window. The import must end: at once when cut, within about a minute when silent.
- [ ] Report the numbers and every surprise. **Stop.**

## Task 2: test servers

- [ ] The services in their final form, and their names in `.github/workflows/ci.yml`. The SSH server listens on several ports: usual, password only, questions only, no forwarding, and another host key. Commit.
- [ ] Tests for `ConnConfig` without a tunnel against Postgres with TLS: the four modes, and cancelling. This is not covered today. Commit.

## Task 3: login

- [ ] Tests first for reading keys, then the reader. It runs in a thread of its own, because opening an encrypted key is slow on purpose. Commit.
- [ ] Tests first for the key check, with the server inside the tests noting what it received: an unknown key and a changed key end before the user name, and an approved one is the only kind that is asked for. Then `Tunnel::open`, the methods to log in, and each message of the design's table and the one above. Commit.

## Task 4: streams and sharing

- [ ] Tests first: a refused and an unreachable database, a late channel is closed, ten tabs at once make one login, they share one failure, the next request tries again. Then `stream` and `SharedTunnel`. Commit.
- [ ] Tests first: connect, run, cancel and import through a tunnel, in all TLS modes, on Postgres 15 and 19. Then `ConnConfig` and `Canceller`. Commit.
- [ ] The line is cut during a transaction, an import and a `COMMIT`. A silent line is noticed. Commit.

## Task 5: advisories and documents

- [ ] A job in CI that fails on a known advisory, as the owner decided. Commit.
- [ ] `docs/ARCHITECTURE.md`. The real costs replace the guesses in the design. Commit.

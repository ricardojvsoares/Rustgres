# SSH tunnels, step 1: one cancel path, and secrets that do not print

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every request to stop a statement goes through one type, and no type that holds a secret can print it. Both are needed before the first line of SSH.

**Architecture:** `ConnConfig::connect` hands out a `Canceller` instead of the TLS settings. It alone knows how the server is reached. A small type `Secret` holds passwords, keys and addresses with a password in them.

**Tech stack:** as before. No new dependency, no `russh` yet.

**Spec:** [2026-12-24-ssh-tunnels-design.md](../specs/2026-12-24-ssh-tunnels-design.md)

## Global constraints

- Without a tunnel, a statement is stopped as before: same address, TLS mode, connect timeout and keepalive.
- One visible change is allowed: a Stop that would hang now ends. See below.
- Nothing is built that only a tunnel would use.

## Review focus

- A server that accepts a connection and then says nothing must not hold a tab, a request or an import (1).
- A request without an answer is repeated while the statement runs (1).
- A field for a secret that somebody adds later is hidden without doing anything for it (2).
- Changes to a password are still noticed, so that open tabs are closed (2).

## What `tokio-postgres` 0.7.19 does

`CancelToken::cancel_query` connects to the IP address that the connection uses, without asking for the name again, with the connection's port, TLS mode, connect timeout and keepalive. The name of the host is kept for the certificate. It then sends 16 bytes, and closes without waiting for an answer.

The connect timeout covers the TCP connection only. With any TLS mode except `disable`, the library first asks whether the server speaks TLS, and waits for one byte **without a limit**. A listener that accepts and stays silent, such as a frozen server or a proxy without a backend, holds that request for ever. Keepalive does not help, because the other computer is alive. Who waits:

| Caller | What hangs |
|---|---|
| `Session::cancel` | The request of the Stop button, and the ones that close a tab or delete a connection |
| `Session::abandon` | The tab itself: it keeps the lock that the next statement needs |
| `Session::stop_when` | The next attempt. The time limit of a statement then does nothing |
| `Import::cancel` | The next attempt |

## Decisions

- **The limit is `CONNECT_TIMEOUT`, 10 seconds for everything.** That is what `connect` allows for the same steps, and the message is the same. A second number would need a reason.
- **`connect` is not prepared any further.** Without a tunnel, `Config::connect` must stay, because it looks up the name, tries each address and tells the cancel token which one worked. With a tunnel it is `connect_raw`, whose connection has another type. So step 2 adds a `match` with two arms, and makes the task that reads notices generic. A function that opens "the stream" today would have one implementation, and the library would not use it. Only the time limit is shared now, because it has two users.
- **`Secret`, not a hand-written `Debug` for each type.** Three types would each need one, with every field named, and a new field would be printed unless somebody thinks of it. With `Secret` the `derive` stays, and the type of the field says what it is. It has no `Display`, and no `Serialize`: an answer that shall contain a secret has to say so. `expose` is the only way in, so every use can be found.
- **SQL is not a `Secret`.** Tabs, history and errors of Postgres can contain anything the user types. `SECURITY.md` says what is done about that.

## Interfaces

```rust
// pg/connect.rs
pub struct Connected { pub client: Client, pub canceller: Canceller, pub notices: …, pub lost: … }

/// The only way to stop what a connection is running.
pub struct Canceller { /* private */ }
impl Canceller { pub async fn cancel(&self) -> Result<(), PgFail>; }

// secret.rs
pub struct Secret<T = String>(T);
impl<T> Secret<T> { pub fn new(value: T) -> Self; pub fn expose(&self) -> &T; }
```

In step 2 the `Canceller` gets a second case, which opens a channel and gives it to `cancel_query_raw`. `Session` and `Import` do not change.

## Task 1: the Canceller

- [ ] Replace the token and the TLS settings in `Session` and `Import`. Nothing changes, and all tests pass. Commit.
- [ ] Tests first, in `server/tests/cancel.rs`, with a listener between Rustgres and Postgres that swallows connections on request: `a_stop_without_an_answer_ends`, `a_stop_without_an_answer_is_asked_again`, `a_tab_can_be_used_after_a_stop_without_an_answer`, `an_import_is_stopped_by_a_later_request`, `the_request_keeps_the_tls_mode`. See them hang. Then the limit. Commit.

## Task 2: secrets

- [ ] Tests first: each of `Config`, `ConnConfig` and the connection form is formatted, and searched for what it holds. Then `Secret` in those types, in the body of a login and in the address that is taken apart. A value of the wrong type is not repeated in the answer. Commit.
- [ ] `server/tests/secrets.rs` runs the real program and searches what it prints: after a wrong login, a right one, connections that fail, and with a `DATABASE_URL` that is wrong in several ways. An unknown `sslmode` is not repeated any more, because `?sslmode=require;password=…` would print the password. Commit.

## Task 3: documents

- [ ] `docs/ARCHITECTURE.md` and row 1.3 of the roadmap. Commit.

## Task 4: what the review found

- [x] An address is refused when it is not clear what an `@` in it belongs to, for `DATABASE_URL` and for an address that is pasted. `postgres://ana:pa@SECRET@db/shop` gave the host `SECRET@db`, which was shown, stored as plain text and looked up. The message says which characters to write as codes. An `@` in the value of a known option is fine.
- [x] An unknown argument of the program is not repeated, because it can be an address.
- [x] A statement whose reader has gone is asked to stop again until it ends, as for every other stop. One lost request left the tab blocked.
- [x] Deleting a connection stops its tabs together and not one after another, 10 seconds each. It goes on when the browser has left.

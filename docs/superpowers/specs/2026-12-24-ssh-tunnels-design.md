# SSH tunnels

Date: 2026-12-24
Status: approved 2026-12-24

## Intent

Many databases can only be reached through an SSH server. Today that takes a
second program that keeps a port open. Rustgres should connect through the SSH
server itself, and be as careful with a private key as with a password.

**Goals.** A saved connection can go through an SSH server. Nobody is connected
to a server whose key they have not approved. Every failure names the stage that
failed. Without a tunnel, nothing changes except one stricter rule about TLS.

**Non-goals.** SSH agents, keys on a hardware token, SSH certificates, one-time
codes, reading `~/.ssh/config`, a shell, file transfer, and opening a port for
other programs. An agent runs on the user's computer, and a container cannot see
it. That also rules out hardware tokens, which need one.

## Connection form

"Connect through SSH" is a switch in the connection form. Its fields are loaded
when it is first turned on, because the form is part of the first page load,
which has 22 KB left.

| Field | Default | Meaning |
|---|---|---|
| SSH host, port, user | port 22 | As seen from the Rustgres container |
| Log in with | key | A key or a password |
| Private key | | Pasted, or read from a file that the user picks |
| Passphrase | none | Only for a key that is encrypted |
| Password | | Instead of a key |

With a tunnel, the database's host and port are **as seen from the SSH server**.
`localhost` then means the SSH server, and the form says so. Its advice about
`host.docker.internal` moves to the SSH host.

- Keys: Ed25519, ECDSA and RSA, in the formats of OpenSSH, PEM and PuTTY. RSA
  signs with SHA-2 only. DSA keys, and servers that know nothing newer than
  SHA-1, are refused.
- Two old kinds of encrypted PEM file cannot be read: ECDSA keys that begin with
  `BEGIN EC PRIVATE KEY`, and RSA keys encrypted with anything but AES-128.
- A key is read before anything is sent. A missing or wrong passphrase is
  therefore reported at once, and does not count as a failed login.
- Many servers ask for the password as a question. Rustgres answers one hidden
  question with the password. If the server asks for more, such as a code, the
  message says that this is not supported.

## The server's key

The key is checked before Rustgres sends the user name or any secret.

1. **First time.** Test, or Save, stops after the key exchange. The form shows
   the server, the kind of key and its SHA-256 fingerprint, with the command that
   prints it on the server. "Trust this key" repeats the test with that key.
2. **Later.** The key must be the approved one. Rustgres asks the server for that
   kind of key only, so that an update of either side does not look like a change.
3. **Changed.** Every connection is refused, and nothing is sent. The message in
   the tab leads to the connection form and offers no way around it. There, Test
   shows the old and the new fingerprint, and "Use the new key" replaces it.

- A tunnel cannot be saved without an approved key. So the question only ever
  appears in the form, never in the middle of work.
- The approved key belongs to one saved connection, so two connections through
  the same server ask twice. A new SSH host or port needs a new approval.
- Replacing a key closes the connection's tabs, as other changes to it do.

## Connecting

One SSH connection is shared by the tabs, the schema tree and the imports of a
saved connection. Each has its own channel in it, and its own Postgres
connection. The SSH connection opens with the first of them and closes after the
last. Test always opens its own. One for each tab would survive the loss of
another, but every new tab would cost a login, and servers limit those.

A channel receives at most 512 KB before its tab reads any of it. So a tab that
nobody reads holds up neither the others nor the memory.

A channel that is given up while the SSH server still tries to reach the database
keeps the connection open until the server answers. The library cannot take the
request back. At most 16 such requests wait at once. After three minutes without
an answer the connection gets no new channels, and whoever needs one gets a new
connection.

**When it drops,** each tab behaves as it does today when the network fails:

- An open transaction is rolled back, and the tab says so once before it runs
  anything else. No statement is repeated.
- A tab without a transaction connects again with its next statement. Tabs that
  do so together wait for one new login, and share its failure.
- An import is undone. If Postgres was saving at that moment, the answer says
  that nobody can know how it ended.

**Time limits.** 10 seconds to open a private key, 10 seconds for each SSH
server, and 10 seconds for Postgres behind it. After 15 seconds of silence
Rustgres asks for a sign of life. After three without an answer the connection
counts as lost, about a minute in all, and eight seconds more for each jump host
before it. A server can also go on talking and answer nothing any more. So it is
asked once a minute in any case, and has three minutes to answer.

**Stopping a statement** needs a second connection to Postgres. The `Canceller`
in `pg/connect.rs` opens it as a second channel, or directly without a tunnel.
Through a tunnel it also waits until Postgres has the request. A late request can
still stop the next statement of the tab: a statement that ends by itself does
not wait for it, and neither does the next one. That is so without a tunnel too,
and a change of its own will end it for both.

**TLS to Postgres** works as before, inside the tunnel. `verify-full` compares
the certificate with the database's host, never with the SSH host. If the
certificate names `db.example.com`, that must be the database's host, and the SSH
server must be able to find it. SSH protects the way to the SSH server only: with
`disable`, the rest of the way is unencrypted.

**`DATABASE_URL`** stays a direct connection. A tunnel would need several more
variables, the approved key among them. A saved connection does the same.

## Errors

| Stage | What the user reads |
|---|---|
| Name not found | The SSH server `bastion` was not found. |
| Refused | Nothing answers at `bastion:22`. |
| Silence | `bastion:22` did not answer in 10 seconds. |
| Something else answers | `bastion:22` closed the connection. Is it an SSH server? |
| No common method | The SSH server only offers methods that are no longer safe. |
| Key changed | The key of `bastion:22` has changed. No login was sent. |
| Passphrase missing | The private key needs its passphrase. |
| Passphrase wrong | The passphrase does not open the private key. |
| Key file not readable | This is not a private key that Rustgres can read. |
| Key too costly | Opening this private key would take too much time or memory. Encrypt it again with the usual settings. |
| Key takes too long | Opening the private key took more than 10 seconds. |
| Old encrypted PEM file | The private key is encrypted in an old way. Convert it with: `ssh-keygen -p -f <file>` |
| Login refused | The SSH server refused the login of `ana`. It accepts: key. |
| A code or a second login wanted | The SSH server asks for more than a key or a password. Rustgres does not support that. |
| Forwarding forbidden | The SSH server does not allow connections to `db:5432`. |
| Database not reached | The SSH server could not reach `db:5432`: the name is wrong, or nothing answers there. |
| Database refused | The message of Postgres, as today |
| Lost | The SSH connection to `bastion:22` was lost. |

Messages never hold a key, passphrase or password, nor free text that the SSH
server sent. With jump hosts, they name the server that failed.

## Secrets

Keys, passphrases and SSH passwords are encrypted like database passwords. Each
is bound to its connection, SSH server and purpose, so that one cannot be put in
place of another. Stored database passwords stay as they are.

The browser learns only that a secret is stored. Leaving a field empty keeps it.
The types that carry secrets print stars in its place, so that a log or a crash
message cannot contain them.

| Change | To enter again |
|---|---|
| SSH host, port or user | The secrets of that server, and the database password |
| Tunnel added or removed | The database password |
| Database host or port | The database password, as today |
| Weaker TLS mode, or another CA certificate | The database password |
| Approved server key replaced | Nothing: the user has just confirmed it |

The rule about TLS will hold for connections without a tunnel too.

The passphrase is stored beside its key, so whoever has the data and the
encryption key can use both. The README will recommend a key made only for
Rustgres, and show how to let it reach one database and nothing else.

## What a logged-in person can reach

- **Unchanged:** they can already make Rustgres connect to any address that the
  container can reach. There is no list of forbidden hosts, and this adds none.
- **New:** a stored SSH login can be used to try any host and port behind that SSH
  server, without knowing the key. The database password does not go along. Only
  the SSH server can limit this, with `permitopen`. `SECURITY.md` will say so.
- **Not possible:** Rustgres opens no port, runs no command on the SSH server,
  and refuses every channel that the server tries to open.

## Stored data

Version 3 adds one table, `ssh_servers`: connection, position, host, port, user,
way to log in, encrypted secrets, approved key. The position leaves room for jump
hosts, so they need no further version. Deleting a connection deletes its rows.

An older Rustgres refuses to open the file, as it does today. Going back needs a
backup from before the upgrade, which the README will say. From step 3 until the
merge, no other open stack may change the version.

## Jump hosts

At most two, before the SSH server itself. Each is a full SSH connection through
the one before it, with its own user, login and approved key. No server sees the
secrets of another.

## Costs

Measured on 2026-12-25 at the beginning of step 2, on an amd64 PC with Docker
Desktop that was busy with other work.

| | Before | With `russh` | Limit |
|---|---|---|---|
| Image for amd64, compressed | 4.45 MB | 5.20 MB | 20 MB |
| Program for arm64, compressed | 4.13 MB | 4.79 MB | |
| Memory when idle, without a tunnel | 1.43 MB | 1.51 MB | 30 MB |
| First page load, measured on 2026-12-27 after step 4 | 278 KB | 280 KB | 300 KB |
| Clean build for amd64 | 143 and 174 s | 249 and 178 s | |
| Program for arm64, cross-compiled | 228 s | 310 s | |
| Packages in `Cargo.lock` | 184 | 279 | |

What a build on an arm64 computer takes is only known after the first run of CI.

**What a channel may receive in advance.** One tab does not read a large export.
Another exports 200 MB, on a fast line:

| At most | Memory of the tab that does not read | Export of 200 MB |
|---|---|---|
| 2 MB, as in `russh` | 2.6 MB | 3.1 to 4.2 s |
| 1 MB | 1.6 MB | 2.4 to 2.8 s |
| **512 KB, chosen** | 1 MB, and ten such tabs 9.5 to 11.2 MB | 1.9 to 2.3 s |
| 256 KB | 0.7 MB | 2.4 to 2.5 s |
| Without a tunnel | | 1.4 to 1.8 s |

- Measured: a statement in another tab took 2 to 3 ms, and 1 ms without a tunnel.
  Stopping it took 2 to 4 ms. Ten exports that nobody read changed neither.
- Calculated, not measured: on a slow line a tab waits for the answer to every
  512 KB. With 50 ms for the way there and back, that allows about 10 MB/s.
- Measured: each closed channel leaves 0.8 KB in the library until the tunnel
  ends ([#865](https://github.com/Eugeny/russh/issues/865)). That is 0.8 MB after
  1,000 stopped statements.
- Measured: a connection without any traffic was alive after 75 minutes. A line
  that was only silent counted as lost after 60 seconds, also while an import
  could write nothing more.

- `russh` brings several dozen more packages. It can use `aws-lc-rs`, which
  Rustgres already builds for both processors, so no new C compiler or library is
  needed. Compression, SHA-1 key exchange and old ciphers are left out.
- `russh` changes quickly. It has published security advisories in every month
  since July, and new versions often break older code. Expect an update every few
  weeks. This is the largest lasting cost of the feature. CI fails on a known
  advisory.
- Version 0.67.1, of 2026-12-22, is the least that will do. Before it, one tab
  that nobody reads could hold up all others in the same SSH connection.

## Approaches considered

- **The `ssh` program** is not there: the image holds nothing but the binary.
- **A local port** is simple, but other programs could use it too.
- **Leaving it to the user** works today with `ssh -L`, and stays possible.
- **`russh` with its streams given to `tokio-postgres`** was chosen. The cost is
  that the library's own cancel no longer works, hence the `Canceller`.

## Steps

1. **One cancel path.** The `Canceller` replaces the direct calls. Types with
   secrets stop printing them. Nothing changes for the user.
2. **Tunnel.** `server/src/pg/tunnel.rs`: login, key check, sharing, sign of life,
   errors. Only tests use it. It begins with a trial that must settle:
   - a static build for amd64 and arm64, with its size and time;
   - which key files are read, and whether a wrong passphrase can be told apart;
   - a slow export in one tab does not delay another tab, or its own Stop;
   - all four TLS modes, and that closing the last tab closes the tunnel.
3. **Stored secrets.** Version 3 of the data, the routes, the rules for entering
   secrets again, approving a key.
4. **Form.** The fields, both key dialogs, `README.md` and `SECURITY.md`.
5. **Jump hosts.** The loop on the server, and their part of the form.

## Done when

Each rule above has a test against a disposable OpenSSH container, with Postgres
15 and 19 behind it. The connection is cut during a transaction, an import and a
`COMMIT`. A test searches responses, logs and the data file for the secrets
it entered, and finds none. All limits hold on both processors.

## Decisions of the owner

Each was approved as recommended.

1. **One SSH connection for all tabs of a saved connection.** Recommended: faster,
   and kinder to servers that limit logins. If it drops, all its tabs lose their
   open transactions together.
2. **No one-time codes.** Recommended for now: a code would be asked again at each
   reconnect. People whose SSH server demands one cannot use the feature.
3. **No tunnel for `DATABASE_URL`.** Recommended: it can be added later without
   changing anything else.
4. **Two jump hosts at most, each with its own login.** Recommended: more are
   rare, and make failures slow to find.
5. **Keeping `russh` up to date.** Recommended: turn on GitHub's security updates,
   and let CI fail on a known advisory. The alternative is a release that lags
   behind fixes in code that faces the network.

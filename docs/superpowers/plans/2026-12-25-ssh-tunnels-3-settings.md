# SSH tunnels, step 3: stored settings

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A saved connection can hold an SSH server with its secrets and its approved key, and everything that uses the connection goes through it. The form follows in step 4.

**Architecture:** One new table, read and written together with its connection. One rule decides which stored secrets may stay when a connection changes, and it runs in the same transaction as the change. `resolve` hands out one `SharedTunnel` for each saved connection.

**Spec:** [2026-12-24-ssh-tunnels-design.md](../specs/2026-12-24-ssh-tunnels-design.md)

## Global constraints

- A stored secret never goes to a place that the user did not enter it for.
- Secrets go in and never come out: not in an answer, a message, a log or `Debug`.
- Until this is merged, no other branch changes the version of the stored data.
- Every rule that needs a database is tested on Postgres 15 and 19.

## Review focus

- The rule for secrets, and what can happen between its check and the write (2, 3).
- What an answer and an error contain (3, 4).
- What still runs, or can open again, after a connection was edited or deleted (5).

## What the code does today

- `resolve` reads the settings and the password in two calls. If the connection is changed in between, the new password can go to the old host.
- `update` checks the host and writes in separate calls. Two changes at once can keep a password for a host that it was not entered for.
- `delete` closes the schema tree's connection before it deletes, so a request in between can open it again.
- A less strict SSL mode keeps the saved password.
- **No "duplicate connection" exists.** If it comes, it must not copy secrets silently: the browser does not have them, and the encryption binds them to the id.

**Everything that reads or writes connections:**

| Where | What | Change |
|---|---|---|
| `store/mod.rs` | list, save, delete, password | One read and one write for the whole connection |
| `http/connections.rs` | `list`, `create`, `update`, `delete`, `test`, `resolve` | Know the SSH server |
| `http/connections.rs` | `parse_url`, `DATABASE_URL` | Always without a tunnel |
| `http/tabs.rs`, `catalog.rs`, `imports.rs` | Call `resolve` | None |
| `registry.rs`, `catalog.rs`, `imports.rs` in `pg/` | Compare settings to notice a change | None: `ConnConfig` compares the SSH server too |
| `ConnectionForm.svelte` | Sends back all that it was given | None until step 4, see below |
| `import/state.svelte.ts` | Compares connections as JSON | None: a change of `ssh` ends the review, as it should |
| `scripts/*.mjs`, `web/e2e` | Create connections without `ssh` | None |

## Stored data

Version 3 is one more step at the end of `STEPS`. It only adds a table:

```sql
CREATE TABLE ssh_servers (
    connection_id TEXT NOT NULL,
    -- 0 reaches the database. Jump hosts come before it, with 1 and 2.
    position INTEGER NOT NULL,
    host TEXT NOT NULL, port INTEGER NOT NULL, user TEXT NOT NULL,
    login TEXT NOT NULL, password BLOB, private_key BLOB, passphrase BLOB,
    approved_key TEXT NOT NULL,
    PRIMARY KEY (connection_id, position)
) STRICT;
```

- Existing rows are not touched. Data of versions 0, 1 and 2 is upgraded in tests, with a connection whose password can still be read afterwards. The data for version 2 is written down in the test, as it is for version 1.
- **An older Rustgres refuses the file.** 0.1.0 and 0.2.0 both compare the version when they start, and end with "The saved data was written by a newer version of Rustgres." Nothing is changed. Going back needs a backup, so the README's advice to make one now names 0.2 as well.
- Only the secrets of the chosen way to log in are kept. Changing from a key to a password deletes the key.
- Deleting a connection deletes its rows in the same transaction.

## Encryption

The existing `Cipher`, with one ciphertext for each secret. The purpose of an SSH secret is a JSON list, so that no two can read the same:

```
["ssh", "<connection id>", "password" | "private_key" | "passphrase", "<host>", <port>, "<user>"]
```

- A ciphertext cannot be used for another connection, kind of secret or SSH server. Even if a check were missing, a key stored for `bastion` could not be opened for `other`.
- The position is not part of it, so step 5 can move a server.
- Database passwords keep the id as their purpose, and old rows stay readable. A list never equals an id or the purpose of the device cookie.
- With the wrong key, the message now says "The saved secrets cannot be decrypted, because the encryption key has changed. Restore the original key, or enter them again." It named only the password.

## Which secrets have to be entered again

| Change | Database password | SSH secrets |
|---|---|---|
| Database host or port | Yes | |
| SSH host, port or user | Yes | Yes |
| Tunnel added or removed | Yes | |
| Less strict SSL mode, or another CA certificate while `verify-full` stays | Yes | |
| Other way to log in | | Those of the new way |
| New private key | | Its passphrase, if it has one |
| Approved key replaced | No | No |
| Name, colour, database, user, schema, read-only | No | No |

- One function compares the saved connection with the form and returns what is missing. `update` calls it inside the transaction that writes, and `test` calls it for the settings that it read together with the secrets.
- It needs only the settings, not the secrets. So a connection can be repaired after its encryption key was lost, as today.
- The order of SSL modes is `disable`, `prefer`, `require`, `verify-full`. **This also holds without a tunnel, and is the only change that users notice in this step.**
- **Replacing the approved key asks for nothing,** as the design says. The address is the same, and the user has just confirmed who answers there. With a private key, the secret does not leave Rustgres in any case.

## Approving a key

1. The browser sends Test with `approvedKey: null`. The server stops after the key exchange, sends no user name, and answers with the key and its fingerprint.
2. The user compares the fingerprint. "Trust this key" sends the same request with `approvedKey` set to **the whole key**, not the fingerprint.
3. The server connects only if exactly this key answers at the host and port of the same request. **If the key changed in the meantime,** the answer is the question again, now with the newer key and the one just confirmed.
4. Saving stores the key with the host and port. Saving opens no connection. Without an approved key it is refused.

- `approvedKey: null` keeps the stored one, but only while host and port are the same. Otherwise nothing is approved.
- **Replacing on purpose** is the same way: Test of a saved connection answers with the new key and the stored one, and the browser sends the new one. Nothing else offers it.
- A key is stored as `ssh-ed25519 AAAA…`, without its comment. Kinds that the tunnel does not accept are refused.
- A logged-in person can approve any key through the API. That is no new power, because they can also change the host.

## Routes

No new route. `POST /connections`, `PUT /connections/{id}` and `POST /connections/test` take one more field, and `GET /connections` returns one:

```jsonc
// Sent. In a secret, null keeps the stored one and "" removes it.
"ssh": { "host": "bastion", "port": 22, "user": "ana", "login": "key",
         "privateKey": "…", "passphrase": null, "password": null, "approvedKey": "ssh-ed25519 AAAA…" }
// Returned
"ssh": { "host": "bastion", "port": 22, "user": "ana", "login": "key",
         "hasPrivateKey": true, "hasPassphrase": false, "hasPassword": false,
         "approved": { "kind": "ED25519", "fingerprint": "SHA256:…" } }
```

- `"ssh": null` means no tunnel. If the field is missing, a saved connection keeps its tunnel. So a page that was loaded before the upgrade cannot remove one unnoticed.
- A new private key replaces the stored key and passphrase together. A passphrase alone replaces only the passphrase.
- Saving reads the key with its passphrase, so that a wrong one is reported at once. It is read within the limits of `tunnel/key.rs`.
- **Test saves nothing,** neither the settings nor the approved key. It opens a tunnel of its own and closes it. It uses stored secrets only as the table above allows, and asks for missing fields before it contacts anybody.

**Errors.** All keep the form `{"error": {code, message, pg}}`. Two have one more field beside it:

| Status, code | More | When |
|---|---|---|
| 400 `invalid` | `enterAgain: ["password", "ssh"]` | A stored secret may not be used for this change |
| 400 `invalid` | | A field is missing or wrong, or no key is approved when saving |
| 409 `ssh_key_unknown` | `sshKey: {host, port, kind, fingerprint, key, previous: null}` | Test: no key is approved yet |
| 409 `ssh_key_changed` | the same, with `previous: {kind, fingerprint}` | Test: another key than the approved one |
| 422 `postgres` | `pg.kind: "sshKey"` | A tab, the tree or an import: the key has changed |
| 422 `postgres` | `pg` | Every other failure of the tunnel, as in the design |

The new `kind` lets step 4 lead from a tab to the form without reading the message. The two places in `web/` that ask for `connection` treat it the same.

| Situation | Text |
|---|---|
| Moved host or port | Enter the password again. The saved one is only for the previous host and port. (as today) |
| SSH server changed | Enter the secrets of the SSH server and the password again. The saved ones are only for the previous SSH server. |
| Tunnel added or removed | Enter the password again. The saved one is only for the previous way to the database. |
| SSL mode or CA certificate | Enter the password again. The saved one was entered for a stricter SSL mode. / … for another CA certificate. |
| Not approved when saving | Test the connection first, and confirm the key of the SSH server. |

## One tunnel for each saved connection

`AppState` gets `Tunnels`: a map from the connection's id to a weak reference to its `SharedTunnel`. `resolve` returns the existing one if its server is equal, and otherwise puts a new one in its place. The settings of open tabs, imports and the tree keep it alive. When the last one has gone, the secrets leave memory too.

| | Connection edited | Connection deleted |
|---|---|---|
| Idle tab | Closed at once. Its next statement opens a new session through the new tunnel | Closed |
| Open transaction | Closed at once, so it is rolled back. The next statement fails once: "The connection's settings were changed, so this tab's connection was closed." | Rolled back |
| Running statement or export | Goes on to its end over the old tunnel. Then its tab closes | Stopped |
| Import | Undone. A part that is being read ends first, and the next one says why. If the settings are the same again by then, it goes on. If it was undone before that, the next request still learns why | Undone |
| Request that still connects | Runs with the earlier settings. Then its tab closes | Fails with 404, and nothing is run. An import that begins fails with 410 |
| Schema tree | Closed after its last request. The next one connects anew | Closed |
| Old tunnel | Closes with its last user, so soon after the change | Closed at once |

- This holds for every change to how Rustgres connects, with or without a tunnel: the default schema and the read-only switch too. A new name or colour closes nothing.
- A page that stays open does not keep a session with earlier settings. What an old result still had to load is gone, and the page says that the result is closed.
- An export that was ordered counts as running until its download has begun or is 30 seconds late. One that has ended counts until the page was told how, for 5 seconds at most.
- What was still being opened during the change is not seen by it. So everybody who opens something looks at the settings once more afterwards.
- The form says under its fields what a change does to open tabs.
- If the connection to Postgres was already lost in a transaction, the tab says so once, as without a change. A tab that moves to another connection does not mention what was lost on the earlier one.
- A request that connects so slowly that a later one has given the tab another session fails, and nothing is run.
- Every request for a tab's session takes a number before it reads the settings, so the order is that in which they came. An earlier one never replaces the session that a later one got or used, also when it first reads a table's description for seconds. Closing a tab takes a number too, so a request from before does not open it again.
- A session that was ended because its tab was closed or its connection deleted refuses everything that has not begun, such as a statement that waits for the results of other tabs. It looks for that under the lock with which work begins. The answer says which of the two it was, "so nothing was run". This also holds for sessions that a tab has left behind while something still ran.
- Deleting removes the stored connection first, then closes. At the end it ends the tunnel itself, so that a request that was already on its way can neither keep it nor open it again.

## Before step 4

- Nothing in the page mentions SSH, and the server sends `ssh: null` for every connection made with it. Images are only published for a version tag, and 0.3.0 comes after step 4.
- Whoever calls the API can already use a tunnel. It works fully and follows all rules, so no switch hides it.
- If somebody opens such a connection in today's form, it sends back `ssh` as it received it, which keeps everything. If they change the host, the form shows the message from above.

## Task 1: stored data

- [ ] Tests first: upgrade from 0, 1 and 2, a failed step, secrets in the file, a ciphertext moved between connections, servers and kinds. Then version 3 and the encryption. Commit.
- [ ] Once, by hand: start the released image 0.2.0 on a file of version 3 in a volume that is thrown away. It ends with the message quoted above, and the file is unchanged.
- [ ] Tests first: a change between reading settings and secrets, and two changes at once. Then one read and one write for the whole connection. Commit.

## Task 2: the rule for secrets

- [ ] Tests first: each row of the table, alone and in pairs, for `update` and `test`, and for `DATABASE_URL` with `test`. Then the function, first without a tunnel. Commit.

## Task 3: routes

- [ ] Tests first: create, list, update and delete with a tunnel, a missing `ssh`, a key and passphrase in every combination, no secret in any answer. A page from before the upgrade saves a connection that has a tunnel, without the field, and the tunnel stays. A connection that is sent back exactly as `GET` returned it, with the `has…` fields, is accepted and changes nothing. Then the field. Commit.
- [ ] Tests first: first approval, a key that changes between showing and approving, a changed key, replacing it, a new host with the old approval, and what the SSH server heard each time. Then the answers. Commit.

## Task 4: one tunnel

- [ ] Tests first: ten requests at once from tabs, tree and import make one login. Each row of the table above, for editing and deleting, with the SSH server's connections counted. Then `Tunnels`. Commit.

## Task 5: documents

- [ ] `docs/ARCHITECTURE.md`, the README's advice about backups, the roadmap. The form's documents belong to step 4. Commit.
- [ ] Break each rule on purpose, and see a test fail. Full checks.

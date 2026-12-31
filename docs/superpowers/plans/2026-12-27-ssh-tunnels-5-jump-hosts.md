# SSH tunnels, step 5: jump hosts

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The SSH server may be behind one or two jump hosts, each with its own login and its own confirmed key.

**Architecture:** An SSH server knows the one before it (`through`), in the tunnel, in the store and in the request. So a server always comes with the whole way to it, and two are the same only when their ways are. `Tunnel::open` goes along the way in a loop: each SSH connection runs in a channel of the one before. Everybody else still sees one tunnel. In the page, the fields of a server are used once for each.

**Spec:** [2026-12-24-ssh-tunnels-design.md](../specs/2026-12-24-ssh-tunnels-design.md)

## Global constraints

- No login goes to a server whose key was not confirmed for this way to it.
- A secret goes only to the server that it was entered for, over the same way, and to no other place in the way.
- Without jump hosts nothing changes: messages, requests, and how secrets are encrypted.
- The SQLite schema stays. The table has room for the jump hosts since step 3.
- The first page load does not grow. The form's new part is downloaded with the fields of the SSH server.

## Review focus

- What makes two servers the same: `is_same_login` and `is_same_place` (2, 3).
- What each secret is encrypted for (2).
- What stays open after a failure, a timeout, or when nobody waits any more (1).

## The way

| | Table `ssh_servers` | Request | Messages |
|---|---|---|---|
| The SSH server, which reaches the database | `position` 0 | `ssh` | As without jump hosts |
| The one that it is reached through | 1 | `ssh.through` | "Jump host 1: …", or 2 if there is another before it |
| The one before that | 2 | `ssh.through.through` | "Jump host 1: …" |

People count from their own computer, so the first server that Rustgres calls is jump host 1.

## Why the whole way counts

The same address can be another machine when it is reached through another server: `10.0.0.5`, `localhost`, or a name that only one network knows. So a changed host, port, user or order affects every server from there on:

| Changed | Its own secrets | Those of the servers behind it | The database's password | Confirmed keys |
|---|---|---|---|---|
| Host or port of a server | Enter again | Enter again | Enter again | Confirm again, from there on |
| User of a server | Enter again | Enter again | Enter again | Stay |
| Way to log in, key or password | Enter the new one | Stay | Stays | Stay |
| A jump host is added, removed or moved | Enter again, unless all before it is the same | Enter again | Enter again | Confirm again, from there on |

A secret is encrypted for the connection, its kind, and the host, port and user of its server and of every server before it. Without a jump host that is what step 3 encrypts for, so what was saved stays readable.

## Limits and failures

- All private keys are opened before anybody is called. Then each server has 10 seconds.
- The question about a key says which server it is about (`jump` in `sshKey`), and `enterAgain` names `ssh`, `jump1` and `jump2`.
- If a jump host refuses the channel to the next server, the message is about the jump host. If the next server answers wrongly or not at all, it is about that one.
- A lost jump host takes everything behind it along, and is named as the reason in every tab. A dead line counts as lost after about 60 seconds at the first server, and eight seconds later at each one behind it.
- Whatever was opened for a way that failed, or that nobody waits for any more, closes at once.

## Tasks

Tests come first in each, and each is seen to fail.

- [x] **1. The loop.** `server/tests/ssh_jumps.rs` with servers in the same program: order, keys, refusals, timeouts, giving up, closing, loss. Then `pg/tunnel.rs`.
- [x] **2. The store.** Round trip, moves and swaps, data of step 3. Then `store/connections.rs`.
- [x] **3. The routes.** The rule for saved secrets, the approved keys, and the question that names the server. Then `http/connections`.
- [x] **4. The real server.** OpenSSH behind OpenSSH, with Postgres 15 and 19 behind it: a statement, stopping it, a loss.
- [x] **5. The form.** `lib/ssh.ts`, then the fields: adding, removing, the question, marking, keyboard, both themes, a small window, axe.
- [x] **6. Documents.** `README.md`, `SECURITY.md`, `ARCHITECTURE.md`, `ROADMAP.md`.
- [x] **7. Check.** Break each rule on purpose, full run, budgets.

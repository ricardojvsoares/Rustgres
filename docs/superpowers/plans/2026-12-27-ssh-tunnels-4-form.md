# SSH tunnels, step 4: the form

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A connection through an SSH server can be made, tested and changed in the form, and nobody can use a server's key without having seen it there.

**Architecture:** The form keeps what belongs to every connection. `SshFields.svelte` holds the fields and the question about the key, and is downloaded when a tunnel is first wanted. `lib/ssh.ts` holds the rules without a page, so that they have unit tests. The server is not changed: it already decides everything that matters for safety.

**Spec:** [2026-12-24-ssh-tunnels-design.md](../specs/2026-12-24-ssh-tunnels-design.md)

## Global constraints

- A confirmed key belongs to the host and port that showed it, also when the fields change while the answer is on its way.
- A key can be confirmed or replaced only in the form, after its fingerprint was shown.
- Secrets are never put into the page again after saving, not kept in the browser's storage, and not part of a message.
- The first page load stays under 300 KB. It is 278 KB now.

## Review focus

- What is sent as `approvedKey`, and when (1, 3).
- What the question says, and which answer has the focus (3).
- Where a failure of the kind `sshKey` appears, and that nothing there goes around it (4).

## Fields

| Field | Sent | Checked in the page |
|---|---|---|
| Connect through SSH | Off sends `ssh: null` | |
| SSH host, port, user | As written, without spaces around them | Not empty, port from 1 to 65535 |
| Log in with | `key` or `password` | |
| Private key, passphrase, or password | Only those of the chosen way. Empty is sent as `null` | Needed, unless one is saved for the same host, port, user and way |
| The confirmed key | `approvedKey`, only while host and port are those that showed it. Otherwise `null` | |

- The private key is covered on the screen. That helps against somebody who looks at the screen, and no further: a screen reader gets it as text, because a field of several lines cannot be a password field. It is pasted, or read from a file in the browser. A file over 64 KB is refused there.
- The database's host says "As seen from the SSH server" while a tunnel is on. The advice about `host.docker.internal` is then about the SSH host.
- The server decides which secrets have to be entered again. Its `enterAgain` marks the fields and moves the focus to the first of them.
- Turning the switch off and on again keeps what was written.
- While a test or a save runs, nothing in the form can be changed, and the focus stays where it is. What is saved is what was tested.
- Cancel ends what is running. An answer that comes later saves nothing, and closes no other form.

## The key

| The user chooses | What happens |
|---|---|
| Test | As today. An unknown or changed key brings the question |
| Save, for a new connection | Test, then save, as today |
| Save, for a saved one | Saves at once, as today. If the SSH address is new, it is tested first, because only a test can ask about the key |
| "Trust this key" or "Use the new key" | Repeats what was interrupted, with that key |
| Cancel | Nothing is confirmed, and the form says that no login was sent |

- The question shows the server, the kind of key, its fingerprint and the command that prints it there. A changed key is shown beside the one confirmed before.
- Cancel has the focus, as in other questions. The question begins at its top, also where it does not fit into the window.
- The question can come while somebody is typing or clicking in the form. So the key can be accepted only after a box was ticked, which stands before Cancel, while Tab leads from Cancel to the button. A delay would not do: somebody who looks away can pause for longer. The fingerprints must have been on the screen, too.
- The question is not part of the form on the page. There, Enter would save the connection.
- After "Use the new key", the test says that the connection still has to be saved.

## Elsewhere

- A tab, the schema tree and an import that fail with `sshKey` offer "Edit connection" and nothing else.
- An import hides the kind of every other failure, so that no "Reconnect" appears there. That stays.

## Tasks

- [x] **1. Rules.** `lib/ssh.test.ts`, then `lib/ssh.ts` and the types in `lib/api.ts`.
- [x] **2. Fields.** Browser tests against the SSH server of `compose.test.yaml`, then `SshFields.svelte` and its place in `ConnectionForm.svelte`. The tests read the keys through `pg19tls`, which can see them.
- [x] **3. The question.** Unknown, changed, cancelled, and a key confirmed for another address.
- [x] **4. The way to the form** from tabs, the tree and imports.
- [x] **5. Access.** Keyboard alone, both themes, a small window, a failed download, axe.
- [x] **6. Documents.** `README.md`: how to connect, a key of its own that reaches one database only, no tunnel for `DATABASE_URL`. `SECURITY.md`, `ARCHITECTURE.md`, `ROADMAP.md`. CI starts `ssh` and `pg19tls` for the browser tests.
- [x] **7. Check.** Break each rule on purpose, full run, budgets.

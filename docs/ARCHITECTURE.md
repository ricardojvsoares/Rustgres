# Architecture

How the parts of Rustgres fit together today. The reasons behind them are in
[superpowers/specs](superpowers/specs), and what comes next is in the
[roadmap](ROADMAP.md).

```text
Browser: Svelte + CodeMirror            web/src
   │ HTTP: JSON, and rows as NDJSON
Rust binary: Axum                       server/src
   ├─ http/      routes, login, headers, the embedded interface
   ├─ import/    reads rows from CSV and JSON files
   ├─ sql/       splits, classifies and masks SQL
   ├─ pg/        everything that talks to Postgres
   └─ store/     SQLite in the data folder
   │ tokio-postgres, rustls
Postgres servers
```

## Server

Handlers in `http/` check the request and pass it on. They hold no SQL.

**Connections to Postgres.** `ConnConfig::connect` in `pg/connect.rs` is the only
place that opens one. With it comes a `Canceller`, the only way to stop what the
connection is running. Both give up after 10 seconds without an answer.

- Each tab has its own, a `Session` in `pg/session.rs`. `pg/registry.rs` finds it
  by tab, and closes it 10 minutes after the browser's last sign of life, unless
  a statement is still running. When its saved connection is changed, it closes as
  soon as nothing uses it.
- Each saved connection has one more for the schema tree, completion and
  details, in `pg/catalog.rs`. It has short timeouts and an empty `search_path`,
  and does not see a tab's uncommitted changes.
- Each import has its own, an `Import` in `pg/import.rs`. `pg/imports.rs` finds it
  by its id, and undoes it when nothing has used it for 10 minutes, or when its
  saved connection is changed or deleted. When Postgres does not stop within 10
  seconds, the import ends without its answer.

Whoever changes a saved connection calls `follow` in `http/connections.rs`, which
closes what has other settings. So does whoever has just opened something, because
the connection may have been changed since its settings were read. If it was
deleted, everything of it closes and the request fails. Results are closed each by
itself, because a server that does not answer must not hold up the others.

A request takes its turn from the registry before it reads the settings, so that
an earlier one cannot end the session of a later one. A session that has ended
knows why, and refuses whatever has not begun on it.

**Stopping.** Postgres stops whatever runs when it gets a request to stop. It
closes the connection of the request when it has passed it on, and until then
nothing else of that tab goes to Postgres: `Requests` in `pg/requests.rs` counts
the requests, and `Session::client` waits for them. If Postgres does not close it
within 10 seconds, the session is in doubt, and `Session::ready` decides about
the next statement. With an open transaction it is refused until Postgres has
answered or the user rolls back, but after two minutes nobody waits for that
answer any more. Without a transaction the tab gets a new connection. In the
page, a stop is only for what goes on when the user asks for it: `Tab.settled`
holds back what begins later until the server has answered. What is stopped while
it waits there ends at once and is never sent. When a stop comes after a commit,
the message says that the changes were saved.

**SSH tunnels.** When `ConnConfig` has a `SharedTunnel`, `connect` opens a channel
through that SSH server and gives it to the library as its connection. The
sessions, imports and catalog of a saved connection share one SSH connection.
`pg/tunnel.rs` checks the server's key before it sends anything about the user,
and logs in. `pg/tunnel/shared.rs` gives everybody who waits the result of one
login. The channels keep the SSH connection open, so it closes with the last one.

- `Tunnels` finds the tunnel of a saved connection by its id. `resolve` in
  `http/connections.rs` asks it while the stored connection is locked. So when a
  connection is deleted, no request can open a tunnel for it that nobody ends.
- A deleted connection gives its tunnels to nobody new. They end when everything
  that ran through them has been stopped, or after 10 seconds, because the requests
  to stop go through them too. The answer to the user does not wait for that.
- Testing a connection uses a tunnel of its own and saves nothing. Only a test can
  ask the user about the server's key, with a 409. Everybody else gets a failure
  of the kind `sshKey`.
- A jump host is the `through` of the server behind it, in the tunnel, in the store
  and in the request. So a server always comes with the whole way to it.
  `Tunnel::open` goes along the way, and each SSH connection runs in a channel of the
  one before. Everybody else still sees one tunnel. A failure names its server.
- The same address can be another machine behind another server. So secrets and
  confirmed keys count only while the whole way to their server is the same:
  `is_same_login` and `is_same_place` in `store/connections.rs`.
  For the same reason, `ConnConfig::target` holds the whole way. Changes that were
  reviewed are not applied when another jump host leads elsewhere.
- The fields for the SSH servers are downloaded when they are wanted. The rules
  behind them are in `lib/ssh.ts`. A key that was confirmed in the form is kept
  with the way to the server that showed it, and sent only for that.
- `KeyDialog.svelte` asks about a key. It stands outside of the form on the page, where
  Enter would save the connection. A key can be accepted only by a box and a button,
  because the question can come while somebody types.

**Running a query.** `Session::run` splits the script and runs one statement at
a time. A plain query becomes a scrollable server cursor inside a transaction,
so only the rows on screen are worked out. Going back works them out again,
unless the plan shows a volatile function, whose rows are kept. Everything else
runs directly. A query that may change data runs in full. Rows travel as NDJSON,
defined in `pg/event.rs`, and long values are shortened until someone opens or
copies them.

**Transactions.** `Session` tracks whether one is open, failed or absent. Work
that starts a transaction of its own must always end it, also when the browser
is gone.

**Editing.** The browser sends changes, `pg/edit.rs` writes the SQL, and the user
reviews it. To apply it, the browser sends the changes again with a digest of
that SQL and of where it goes. If the server now writes other statements, or the
connection leads to another database, nothing runs. All of it is one transaction,
and each statement must affect exactly one row. It can be stopped until Postgres
has saved. When the connection is lost during `COMMIT`, nobody knows the end. The
page says so until the rows are read again.

A row is identified by the table that holds it, its place there (`ctid`), the
transaction that wrote it (`xmin`) and the file that the table is in, all as they
were read. The key is not enough, also with `xmin`: its text can stand for another
value than the one it was written from, because of `extra_float_digits`, `DateStyle`
or `TimeZone`, and rows that were written together share `xmin`. The key is in the
statement as well, because people read it.

`CLUSTER`, `VACUUM FULL` and everything else that writes a table anew can put another
row into the same place, and give the table another file. The file is not in the
statements. It is compared after them and before `COMMIT`, when they have locked the
tables that they have written, so nobody can write those anew in between. Two tables
can also exchange their names while a statement waits for one of them. So the names in
the statements must still lead to the tables that were read, which is looked up in the
same query. Rows in a foreign table have no file and no `xmin`, so they cannot be
changed.

**Refining and exporting.** `pg/refine.rs` wraps a query to sort and filter it.
`pg/export.rs` writes rows one at a time, straight from the open cursor, and
`pg/export/script.rs` writes those formats that are SQL.

An export takes two requests. The first checks the choices and the result, and
returns a key. The second is the download, which `pg/exports.rs` gives out once for
each key and only for 30 seconds. The reply breaks off unless the export says that
it ended well, so that the browser never takes a part of a file for the whole. A
third request asks how the export ended. It is answered at once, also while the
export goes on: a browser opens only six connections to a server that speaks
HTTP/1.1, and each download has one already. Rows that only the browser holds are
sent to the server and come back as a file.

An export of the selection is the same with a `Part`: the first row, how many rows,
and the columns in the order of the file. The server moves the cursor there, so the
browser needs none of the rows. When Postgres has fewer of them, the export fails.

**Importing.** A file arrives in numbered parts. `import/` turns each into rows,
which go through `COPY` into a temporary table as JSON objects of texts, a small
piece at a time. At the end the table is compared with what the import began with,
and from then on nobody can change its columns. `pg/import/check.rs` checks every
value against its column's type. Only then `pg/import/existing.rs` takes the lock
of a writer, or a stronger one to replace all rows, looks at the table once more,
and moves the rows with one `INSERT … SELECT` and `json_to_record`. A new table is
created by `pg/import/create.rs` between the check and the `INSERT`, and not
earlier, because others who want its name then have to wait. An import that
fails, is cancelled or is dropped halfway loses its connection, so Postgres undoes
all of it. A preview goes the same way and always ends like that.

**Stored data.** One SQLite connection behind a lock. Handlers reach it through
`AppState::with_store`, which moves the work to a thread that may block.
`store/upgrade.rs` brings older files up to date in one transaction.
`store/crypto.rs` encrypts saved passwords, private keys and the device cookie.
Each text can only be decrypted for the purpose it was encrypted for: the secrets
of an SSH server for its connection, kind, host, port and user, and for those of
every jump host before it.
A connection is read and changed as a whole, with its SSH server and its secrets.
What a change depends on is checked within the transaction that writes it.

**Logging in.** `http/auth.rs` slows down wrong passwords. A login also sets a
long-lived cookie, `rustgres_device`, that shows the browser has logged in
before and gives no access. Failures with it are counted per device, and all
others together, so a stranger cannot lock out a known browser.

**Errors.** Every failure is `{"error": {"code", "message", "pg"}}`. `pg` holds
what Postgres said, as received.

## Browser

- `lib/*.svelte.ts` hold the state: `tabs` (the list), `tab` (text and runs),
  `result` (rows and their pages), `table` (staged edits), `catalog`, `history`,
  `saved`, `layout`, `preferences` and `app`.
- `lib/api.ts` is the only place that calls the server.
- `lib/commands.ts` lists every command once. The palette, shortcuts and buttons
  use that list. The commands in `WORKSPACE` are off while a connection screen
  covers the workspace.
- `lib/grid/` holds what the grid knows and does, without any markup.
  `Grid.svelte` draws only the visible cells.
- `lib/focus.svelte.ts` keeps the keyboard where the user was: when rows are read
  again, when a tab goes away, and when a button disables itself (`resting`).
- `lib/export.ts` saves a result as a file. `prepare` has the server check an
  export and returns what starts the download, so that whoever stops or closes the
  panel meanwhile gets no file. The page then asks again and again how the export
  ended, because the browser cannot tell a part of a file from the whole.
  `incomplete` says what a result lacks. A result has all of its rows only when that
  is known; any other state is told to the user, also one that is new.
- `Selection.selected` counts the selected rows as the result does, without the new
  rows above them. These numbers mean nothing for rows that were read again, so a
  selection is never used for others than those on the screen.
- `openExportPanel` downloads `ExportPanel.svelte` and then opens it, unless the user
  has pressed a key or clicked meanwhile. Nothing else may open it.
  `lib/export-notes.ts` says beforehand what the server would refuse, but only the
  server decides.

**The grid.** `GridState` puts its parts together: `Cells` reads values, stored or
staged, `Columns` knows where each column stands, `Viewport` what is in view,
`Selection` the cursor, and `Editing` makes every change. Keys, the menu, sorting,
copying, pasting and filling are functions beside it. Buttons and commands outside the grid reach
it through `GridTools`, which the result holds while its grid is on screen.
`LazyGrid.svelte` draws it once it was downloaded, which happens two seconds after
the workspace is open, or with the first result when that comes earlier. Until
then, buttons that need the grid are disabled (`gridIsHere`). The file is fetched
before it is imported, because some browsers do not try a failed import again.

**Copying.** `grid/copy.ts` takes the selected cells as they are at that moment, has
the server read long values in full (`Session::cells`), and writes tab-separated
text itself. CSV, JSON and `INSERT` come from the code that writes files. For an
`INSERT` the server gets the columns as they came with the rows, because they tell
what another session could misread. It has not seen staged values, so
`grid/dates.ts` checks the dates among them. A copy has everything or fails. So the
server sends its text as JSON: behind some proxies, an answer that breaks off looks
like a whole one, but a part of JSON is no JSON.
`grid/clipboard.ts` asks for the clipboard at once, before the text is there,
because browsers forget a key press after a few seconds. The newest copy wins,
even when an older one ends later. A copy that waits is soon shown as loading. Stop
ends it in the browser, so that the result stays open, and `Esc` does so even
before it is shown. Rows on their way are different: stopping them closes their
result, so nothing does that before the page shows that it loads.
`app.remark` holds what is worth knowing about a copy that went well.

**Changing many cells.** Pasting, filling, "Set NULL", "Set all" and duplicating go
through `act` in `grid/action.ts`. Each says which lines go where, once the rows it
needs are loaded and every limit is checked. `act` stages all of it with one
`Table.write`, or nothing. One action follows the other, so the later one wins.
`grid/fill.ts` has all of them but pasting. What is staged lives in `lib/staging.ts` and is never
changed in place. Every action goes through `Table.stage`, which copies it once,
however many cells change.

**While an action waits,** the user goes on. Everything that waits for rows or a
value ends with its grid, which `Cells.stay()` tells, also when the user came back.
`Cells.watch()` tells whether the rows are still in their places, and has to be asked
right before the act, with no wait in between. `Table.noteLater()` collects the cells
that are written from then on: an action changes nothing when one of its own is among
them. `grid/waiting.test.ts` has every action against everything that can happen.

**Pasting.** `grid/paste.ts` finds out where the cells of a text go. `fromTsv` in
`grid/text.ts` reads the text. `grid/clipboard.ts` keeps the cells of our own last
copy, because a text does not say everything about them. They count while the pasted
text is the same one and nothing else was copied in this page. The key makes an event
of the browser, which needs neither HTTPS nor a permission. The menu needs both, and
says which keys to press where it cannot work.

**Importing a file.** `lib/import/` reads the file piece by piece, matches its
columns with those of the table or drafts a new one, and sends the parts one after
the other.
`transfer.ts` repeats only what the server recognises as repeated, and when nobody
can know whether the rows were saved, it says so. `ImportState` belongs to the tab,
so an import goes on while another tab is shown. The rest of the page knows only
the interface `Importing`, and downloads the screen when it is opened.
`lib/files.ts` decides what happens to a file that is dropped on the page.

**Leaving.** Logging out, deleting a connection and closing a tab first stop what is
being applied or imported, and wait up to five seconds for it. `lib/farewell.ts` then
says how the changes ended, because no review is left that could. While a logout or a
deletion goes on, `lib/leaving.svelte.ts` lets nothing new begin on those connections.
Anything else that writes and can outlast its tab has to ask it too.

**A new kind of tab** needs an entry in the `View` type in `lib/tab.svelte.ts` and
in `openView` in `lib/tabs.svelte.ts`, a lazy import in `VIEWS` in
`Workspace.svelte`, an icon in `TabBar.svelte`, and a command. It is then
downloaded only when it is opened.

**A new setting** has to be added to the list of names in `http/tabs.rs`.

## Rules that are easy to break

- Quote names with `edit::quote` and values with `ddl::literal`, or send values
  as parameters. Never build SQL from raw input.
- Never cast an imported value to its column's type. A cast cuts a long text
  short, reads some intervals wrongly, and can be replaced by a user.
  `json_to_record` uses the input function of the type, as the check does. For
  `json` and `jsonb` that function is called by its name. Only the search for cut
  texts needs a cast.
- In the statements of an import, give every function, type and operator its
  schema. The role's search path stays in force and may put others first.
- A saved secret goes only where it was entered for, and never in a less safe way.
  `http/connections/secrets.rs` decides that, for changing and for testing a
  connection. A new setting that says who receives a secret, or how, belongs there.
- What an export writes must be read back as it was, whatever the names and values
  are. In a script, a number stands without quotes only when `is_number` says so.
  `tests/export_back.rs` runs the scripts with the real `psql`.
- Every field that holds a password, a key, or a text with one in it, is a
  `Secret` from `secret.rs`. It prints as stars, so keep `derive(Debug)` on the
  type around it. Never put what `expose` returns, or a part of an address that
  could not be read, into a message.
- Stop a statement with the `Canceller`, never with the cancel token of the
  library. That one can only connect directly, and does not tell when Postgres
  has got the request.
- In a `Session`, send everything through `client()`, and wait for `ready()`
  before work that the user asks for. What must not be stopped goes through
  `clean_up`.
- Never put what an SSH server says into a message: a banner, the title of a
  question, or the reason why it closed a connection or refused a channel. And
  do not give up a request for a channel without somebody who closes it when it
  opens later, as `Tunnel::stream` does.
- State that outlives a component must not be created in its scope, because every
  `$derived` in it stops with the component and keeps its last value. Give it a
  scope with `$effect.root`, as `ImportState.open` does.
- In the grid, read the tab and the result again after every wait. When another one
  is shown meanwhile, that is how an action notices.
- Work that must finish cannot live only in a request handler, because the
  handler is dropped when the browser disconnects.
- Screens that most people do not open every day are loaded on demand, through
  `load` in `lib/load.ts`, so that a failed download is explained.
  `scripts/budgets.mjs` fails when the first load, image or memory grows past
  its limit.
- The image serves the licences of all libraries in it as `/licenses.txt`:
  `server/tests/licenses.rs` collects those of the crates in a file, and
  `web/licenses.ts` adds those of the packages and fonts when the interface is built.

## Tests

| Where | What | Needs |
|---|---|---|
| `server/src`, unit tests | SQL scanning, encoding | Nothing |
| `server/tests` | The server against real databases, on Postgres 15 and 19 | `pg15`, `pg19`, and a built `web/dist`. The tests of TLS and SSH also need `ssh`, `pg15tls` and `pg19tls` |
| `web/**/*.test.ts` | Arithmetic and parsing | Nothing |
| `web/e2e` | The interface in Chromium, with accessibility checks | `pg19`, `pg19tls`, `ssh`, `app` |
| `scripts/budgets.mjs` | Size, startup and memory of the image | Docker |

How to run them is in the [README](../README.md#development).

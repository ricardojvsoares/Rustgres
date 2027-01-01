# Rustgres v1 design

Date: 2026-12-21
Status: approved 2026-12-21

Items marked **(call)** are proposals made while writing this document, not
decisions the owner stated.

## Intent

Rustgres is a Postgres IDE shipped as a Docker image. You start the container,
open a browser, and work on your databases.

It exists because DBeaver and pgAdmin are heavy and slow. Rustgres must be
clean, easy to use, fast and light. When a feature conflicts with those four
words, the feature loses.

## Decided by the owner

- A Docker image, with the server written in Rust.
- A Svelte user interface.
- Clean, easy to use, fast, light.

## Goals

One developer **(call: single user)** can connect to existing Postgres servers,
browse schemas, write and run SQL, read large results, and edit rows.

### Budgets

CI fails when a budget is exceeded. These are targets; nothing is measured yet.

| Budget | Limit | How it is measured |
|---|---|---|
| Image size | 20 MB compressed, per architecture | Sum of compressed layer sizes |
| Idle memory | 30 MB | Container memory 30 s after login with one connection open |
| Startup | 1 s | Container start to first successful health check |
| First page load | 250 KB compressed | All files loaded before the editor is usable |
| Large results | 1,000,000 rows | Server memory stays under 60 MB while scrolling from top to end |

For comparison, compressed amd64 `latest` images on Docker Hub on 2026-12-21:
CloudBeaver 393 MB, pgAdmin 4 166 MB, pgweb 69 MB, Adminer 52 MB.

## Non-goals for v1

Team accounts and roles, AI features, backup and restore, ER diagrams, visual
query plans, server administration, SSH tunnels, query parameters, databases
other than Postgres, phone layouts, and bundling Postgres in the image.

## Anti-goals

- Toolbar rows, wizards, or dialogs that open other dialogs.
- A feature that slows startup or first load for people who do not use it.
- Hiding what SQL will run.
- Losing the user's SQL text or committing a change they did not confirm.

## Approaches considered

1. **Rust server and Svelte UI in one binary. Chosen by the owner.** Small
   browser code and a mature editor (CodeMirror). Costs two languages, and Node
   at build time only.
2. **Rust server with server-rendered HTML (htmx).** Smallest page. Tabs, grid
   editing and large-result scrolling would need custom JavaScript anyway.
3. **All Rust with Leptos and WebAssembly.** One language. Larger first
   download, and the editor and grid would need JavaScript bridges.

## The screen

```text
┌ Rustgres ── local / shop_dev ────── Ctrl+K ┐
│ Filter...  │ query1.sql │ orders │ +       │
│ ▾ public   │ SELECT * FROM orders          │
│   orders   │ WHERE total > 100;            │
│   users    ├───────────────────────────────┤
│ ▸ audit    │ Results │ Plan │ Messages     │
│            │ id │ total │ created_at       │
└────────────┴ 500+ rows · 12 ms · autocommit ┘
```

One screen, three areas: schema tree, editor, results. Dividers can be dragged
and the tree can be hidden. All other actions are in the `Ctrl+K` command
palette, which shows each action's shortcut.

### First run

1. The user opens the page and enters the password.
2. With no saved connections, the main area is one connection form. Pasting a
   `postgres://` URL fills it in. "Test" and "Save and connect" are the only
   buttons.
3. If the host is `localhost` or `127.0.0.1` and the connection is refused, the
   error explains that this means the container itself, and offers
   `host.docker.internal`. On Linux, that name also needs the `extra_hosts`
   line shown in the sample Compose file.

If `DATABASE_URL` is set, that connection appears automatically and step 2 is
skipped.

### Look

- Dark and light themes, following the operating system, with a manual switch.
- Dense spacing, 1 px borders, no gradients or shadows beyond menus.
- System interface and monospace fonts **(call)**. Web fonts would use the
  page-load budget.
- Dark palette: background `#0F172A`, surface `#1B2336`, border `#475569`, text
  `#F8FAFC`, muted text `#94A3B8`, run accent `#22C55E`, destructive `#EF4444`.
  The light theme uses the same roles.
- All colours are named tokens. Text contrast is at least 4.5:1 in both themes.
- Every action works from the keyboard, focus is always visible, icon buttons
  have labels, and `prefers-reduced-motion` is respected.
- NULL is visibly different from an empty string.
- Below 1024 px wide the schema tree collapses.

## Behaviour

### Connections

- Fields: name, host, port, database, user, password, SSL mode (`disable`,
  `prefer`, `require`, `verify-full`), optional CA certificate, read-only
  switch, and a colour label.
- Read-only sets `default_transaction_read_only=on` and disables grid editing.
  It prevents accidents and is not a security boundary, because SQL can turn it
  off. The form says so and recommends a read-only database role.
- Supported servers: every major version the PostgreSQL project supports at
  release time. CI tests the oldest and newest.

### Schema tree

- Shows schemas, then tables, views, materialized views, functions, sequences
  and types. Each schema loads when expanded. System schemas are hidden behind
  a switch.
- The filter searches names across the database.
- Opening a table shows its data. A details view shows columns, indexes, keys,
  constraints, triggers and DDL.
- The tree refreshes after DDL run in Rustgres, or on request.

### Editor

- Schema-aware completion for schemas, tables, columns and keywords.
- `Ctrl+Enter` runs the selection, or the statement at the cursor.
  `Ctrl+Shift+Enter` runs everything. `Esc` cancels a running query.
- Scripts run one statement at a time and stop at the first error. The error is
  marked at its position in the editor.
- Tab text is saved automatically and survives a restart.
- The last 1,000 statements per connection are kept in searchable history,
  unencrypted, with a "Clear history" command.

### Sessions and transactions

- Each tab has its own Postgres connection, so temporary tables, `SET` and
  transactions behave as they do in `psql`.
- Autocommit is the default. After the user runs `BEGIN`, the status bar shows
  the open transaction with Commit and Rollback buttons.
- The server tracks transaction state from the statements it runs and their
  errors.
- Closing a tab with an open transaction asks first. A session ends, and any
  open transaction rolls back, when its tab closes or when the server hears
  nothing from the browser for 10 minutes. The browser pings every minute.
- Transaction-mode connection poolers are not supported.

### Results

This is the core of "fast" and must be built and measured first.

1. The server prepares the statement. This supplies column types and gives
   syntax errors their correct positions. Statements that need parameters are
   rejected with a clear message.
2. `SELECT`, `VALUES`, `TABLE` and `WITH` statements open a `SCROLL` cursor in a
   transaction. The grid fetches 500 rows at a time as the user scrolls. Values
   travel as Postgres text output, so every type displays exactly.
3. Other statements run directly, without an added transaction. So do `SELECT`
   statements with a top-level `INTO`, and any for which declaring the cursor
   returns SQLSTATE `0A000`. Declaring does not execute the query, so running
   it afterwards is safe. Inside a user transaction the attempt uses a
   savepoint. If a direct statement returns rows, the first 10,000 are shown
   and the grid says when more were discarded.
4. If the first fetch reaches the end and no cell was shortened, the cursor
   closes and commits at once.
   Otherwise it closes when the tab runs something else, or after 5 idle
   minutes, and the grid offers to run the query again. Inside a user
   transaction, only the cursor closes.
5. Rows stream from Postgres to the browser one at a time. The server never
   holds a full page. The browser keeps at most 40 pages.
6. The row count reads "500+" until the end is known. "Go to end" finds it,
   which makes Postgres run the whole query.
7. In a multi-statement script, earlier results keep only their first page and
   say so.
8. Each result or page sends its first 1 MB of long values in full. After that,
   cells over 10 KB are shortened. For cursor results, opening the cell fetches
   the full value.

Known costs, documented for users:

- An open cursor holds a snapshot on the Postgres server for up to 5 idle
  minutes, and may use its temporary disk space.
- A `SELECT` that calls functions with side effects runs them only for the rows
  fetched so far.

The grid must map scroll position to row number itself, because browsers limit
element height below what a million rows need.

### Export

CSV and JSON. For cursor results, export reads the same cursor from the start,
so the query is not run twice, and streams to a download. For direct results,
it exports the rows shown.

### Editing rows

- Available in table tabs, for ordinary and partitioned tables with a primary
  key. Everything else is read-only and says why.
- Table tabs support sorting by column and a filter box that accepts a SQL
  `WHERE` expression.
- Changes, inserts and deletes are staged and highlighted. Nothing is written
  until the user opens "Review", sees the SQL, and selects "Apply".
- The SQL shown is exactly the SQL executed, with safely escaped literals.
- All changes apply in one transaction. Updates and deletes match the primary
  key, the row's place (`ctid`) and its original `xmin`. If any statement does not
  affect exactly one row, everything rolls back and the conflicting row is
  identified.
- The rows of a table can be in others, which are its partitions or inherit from
  it. Then updates and deletes also match the table that the row is in
  (`tableoid`). A row that is in a foreign table cannot be changed.
- If a table with a changed row was written anew since the row was read, for
  example by `VACUUM FULL`, everything rolls back as well.
- Generated and always-identity columns are read-only. Untouched columns in a
  new row use their defaults.
- Editing is disabled while the tab has a user-opened transaction.

### Query plans

"Explain" and "Explain analyze" show Postgres's text plan. Explain analyze
executes the statement, so Rustgres runs it in a transaction, or a savepoint,
and rolls it back. The Plan tab says that effects such as sequence increments
are not undone.

### Errors

Show the Postgres message, detail, hint and SQLSTATE as received. A lost
connection keeps the tab's SQL, reports that any open transaction was lost, and
offers to reconnect. Statements are never retried automatically.

## Security

- `RUSTGRES_PASSWORD` or `RUSTGRES_PASSWORD_FILE` is required. Without it the
  container exits and prints the exact command to use.
- Login uses a constant-time comparison and slows after repeated failures.
- The session cookie is `HttpOnly` and `SameSite=Strict`. It is `Secure` when
  `RUSTGRES_SECURE_COOKIE=true`, for use behind HTTPS. Requests that change
  state must come from the same origin.
- A strict Content Security Policy is set. The page loads nothing from other
  sites, and there is no telemetry.
- Saved database passwords are encrypted. The key comes from `RUSTGRES_KEY`, or
  is generated in the data volume. With a generated key, anyone who copies the
  whole volume can decrypt the passwords; the README says so.
- Passwords are never returned to the browser or written to logs. SQL text is
  not logged.
- Sample commands publish the port on `127.0.0.1` only. The README warns that
  wider exposure needs an HTTPS proxy.

## Construction

```text
Browser: Svelte + CodeMirror
   │ HTTP: JSON, streamed rows
Rust binary: Axum
   ├─ embedded UI files
   ├─ auth
   ├─ sessions: one Postgres connection per tab
   ├─ catalog: schema tree, completion, DDL
   ├─ edits: SQL generation and apply
   └─ store: SQLite in /data
   │ tokio-postgres, rustls
Postgres servers
```

- `server/` holds the Rust crate and `web/` the Svelte app. The root holds
  `Dockerfile`, `compose.yaml` and `README.md`.
- Svelte is built as static files, without a Node server.
- A small Rust tokenizer splits scripts and classifies statements. It handles
  quotes, dollar quoting, nested comments and `BEGIN ATOMIC` bodies.
- The image is a static binary on an empty base, runs as a non-root user, and
  supports amd64 and arm64. Its health check is a subcommand of the binary.
- Port 8432 **(call)**. Data lives in the `/data` volume.
- `compose.yaml` starts Rustgres with a sample Postgres.

## Testing

- Unit tests: tokenizer, SQL generation, escaping, encryption.
- Integration tests against real Postgres: cursors and fallback, cancellation,
  transactions, edit conflicts, unusual types, NULLs, large values.
- Browser tests of the main path: log in, connect, run, scroll, edit, export.
- Budget checks from the table above, on every change.

## Build order

1. Server skeleton, login, one connection, and the results engine with its
   memory test.
2. The screen: tree, editor, tabs and grid.
3. Editing, export, plans and history.
4. Image, Compose file, CI budgets and README.

## Left to the builder

Library versions, API shapes, database table layout, exact light-theme colours,
and icon choice, within the budgets above.

## Still open, not blocking

The licence, and which registry the image is published to. Nothing is published
until the owner decides.

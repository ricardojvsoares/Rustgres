<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/brand/rustgres-logo-dark.svg">
  <img alt="Rustgres" src="docs/brand/rustgres-logo.svg" width="260">
</picture>

# A calmer place for PostgreSQL

Rustgres is a small PostgreSQL workspace that runs in one Docker image. Start
the container, open a browser, and work on your databases.

[![CI](https://github.com/ricardojvsoares/Rustgres/actions/workflows/ci.yml/badge.svg)](https://github.com/ricardojvsoares/Rustgres/actions/workflows/ci.yml)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/query-dark.png">
  <img alt="Rustgres: the schema tree on the left, a query with its result on the right" src="docs/images/query-light.png">
</picture>

| 4.3 MB | 0.17 s | 277 KB | 7 MB |
|:---:|:---:|:---:|:---:|
| compressed image | from start to ready | first page load, with fonts | memory while reading 1,000,000 rows |

[How these are measured](#size-and-speed). CI fails if they grow past their limits.

[Quick start](#quick-start) · [Connecting](#connecting-to-your-databases) ·
[Using it](#using-rustgres) · [Shortcuts](#keyboard-shortcuts) ·
[Settings](#server-settings) · [Your data](#your-data) ·
[Security](#security-please-read) · [Development](#development)

## Why

I wanted a Postgres tool that opens at once and stays out of the way. DBeaver
and pgAdmin felt heavy and slow to me. Rustgres does less, and does it quickly.

- **Large results stay in Postgres until you look at them.** Scroll through a
  million rows, or jump to the last one.
- **You see the SQL before it runs.** Edit rows in the grid, review the exact
  statements, then apply them in one transaction.
- **An editor that knows your database.** It suggests your tables, columns and
  functions, formats SQL, and stops a running statement in Postgres itself.
- **A history you can use.** Search, filter, pin and rerun what you ran, and see
  which queries are slow.
- **Everything works from the keyboard.** `Ctrl+K` lists every command.
- **Private.** No telemetry, and nothing is loaded from other sites.

![A query over a million rows, a jump to the last one, then a price edited from the keyboard and reviewed as SQL](docs/images/demo.gif)

## Quick start

```sh
docker run -d --name rustgres \
  -p 127.0.0.1:8432:8432 \
  -v rustgres:/data \
  --add-host host.docker.internal:host-gateway \
  -e RUSTGRES_PASSWORD=choose-one \
  ghcr.io/ricardojvsoares/rustgres
```

Open <http://localhost:8432> and enter the password you chose. The image runs on
amd64 and arm64.

## With a sample database

To try it without a database of your own:

```sh
git clone https://github.com/ricardojvsoares/Rustgres.git rustgres && cd rustgres
echo "RUSTGRES_PASSWORD=choose-one" > .env
docker compose up -d --wait
```

The first start builds the image, which takes a few minutes. `docker compose
down` stops it and keeps your data. Adding `-v` also deletes the data, including
the sample database.

## Connecting to your databases

Paste a `postgres://` address into the connection form, or fill in the fields.

**A database on the same computer:** use the host `host.docker.internal`. Inside
a container, `localhost` means the container itself. On Linux that name needs
the `--add-host` line above (`extra_hosts` in Compose), and Postgres must accept
connections from Docker's network: check `listen_addresses` and `pg_hba.conf`.

**A database in another container:** put both containers on one Docker network
and use the other container's name as the host.

**A database behind an SSH server:** turn on **Connect through SSH** and enter the
SSH server. The host and port of the database are then as seen from that server,
so `localhost` means the SSH server itself. For an SSH server on your own computer
use `host.docker.internal`, as above. Log in with a private key, pasted or read
from a file, or with a password. Agents, hardware tokens, certificates and
one-time codes are not supported.

The first time, Rustgres shows the fingerprint of the server's key and a command
that prints it on the server. Trust the key only if both are the same. If the key
changes later, every connection is refused until you have compared the new one
under **Edit connection**, **Test**.

Make a key that only Rustgres uses, and let it open connections to one database only:

```sh
ssh-keygen -t ed25519 -f rustgres_key -C rustgres
```

Paste `rustgres_key` into the form. On the SSH server, add the text of
`rustgres_key.pub` to `~/.ssh/authorized_keys`, with this in front of it on the
same line. The first address is the one that you enter as the host and port of the
database:

```
restrict,port-forwarding,permitopen="db.internal:5432",permitlisten="localhost:1",command="/bin/false" ssh-ed25519 AAAA… rustgres
```

Without `permitlisten`, whoever has the key could also listen on ports of the SSH
server. It cannot be turned off, but on Linux only root may listen on port 1. So
use a login that is not root. The line needs OpenSSH 7.8 or later.

**An SSH server that only another one can reach:** press **Add a jump host** and
enter the server that Rustgres calls first. There can be two. Each has its own login,
and Rustgres asks about the key of each. The host and port of a server are always as
seen from the one before it. A jump host needs the same line in `authorized_keys`,
with the next SSH server in `permitopen` instead of the database.

Rustgres supports Postgres 15 to 19. Each tab keeps its own connection, so
poolers in transaction mode, such as PgBouncer with `pool_mode = transaction`,
do not work.

## Using Rustgres

### Write and run

`Ctrl+Enter` runs the statement at the cursor, or the selection.
`Ctrl+Shift+Enter` runs everything. **Stop** cancels the statement in Postgres.
**Format** tidies the selection or the statement at the cursor, and leaves your
text alone if it cannot read it. **Explain** shows the plan. Before a `DROP`, a
`TRUNCATE`, or an `UPDATE` or `DELETE` without `WHERE`, Rustgres asks first.

### Results

Click a heading to sort, or use **Filter**. Both run the query again in
Postgres, so they cover all rows and not only the ones you see. They work for a
single plain query, and Rustgres says why when it cannot do it. Copy cells or
rows for a spreadsheet, as CSV or as JSON, always with their whole values. Those of
a table can also be copied as `INSERT` statements. Move by page or scroll.

**Export…** saves the whole result as CSV, TSV, JSON, JSONL, Markdown, or a script
with `INSERT` or `COPY`, and says beforehand what the file will not have. In the
palette, "Export CSV" and "Export JSON" do it at once. **Export selection…** in the
menu of the cells saves only what is selected, also rows that you have not scrolled
to. A file has what is in the database: changes that you have not applied are not
in it, and Rustgres counts them before. When Postgres has closed the
result, it can read the rows again. A script is refused when another Postgres could
misread its values, and the message says how to change the query. When a download
breaks off, Rustgres says so, also if your browser kept a part of the file.

### Edit rows

Open a table, change cells, add or delete rows, then review the SQL and apply
it. Nothing changes before you choose **Apply**.

Paste cells from a spreadsheet, or from another table, with `Ctrl+V`. One value
fills what is selected. Several go down from the first selected cell, and into new
rows after **Add row** or in an empty table. If they do not all fit, nothing is
pasted, and Rustgres says how much is left.

`Ctrl+D` copies the first selected row to those below it. `Ctrl+Enter` writes what
you typed to all selected cells. **Duplicate rows** in the menu of a cell adds new
rows with the same values. Only a key that Postgres makes anew each time, such as a
number that counts up, is left to it. Rustgres says when you have to change the key.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/edit-dark.png">
  <img alt="A table with an edited cell and a deleted row, and a button to review 2 changes" src="docs/images/edit-light.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/review-dark.png">
  <img alt="The DELETE and UPDATE statements for these changes, with an Apply button" src="docs/images/review-light.png">
</picture>

### Import a file

**Import a file** in the menu of a table or schema adds the rows of a CSV, JSON
or JSONL file to a table. You can also drop a file on an open table. Match the
columns, and choose what happens to rows that are there already: keep them,
update or keep those with the same key, or delete them all first. Choose **New
table…** to create the table from the file, with names and types that you can
change. Values that do not fit are marked before you import. You see the SQL
first, and if anything fails, nothing changes.

A `json` column keeps lists and objects as the file has them. A single text
keeps its value, but not its escapes: `"\u00e9"` becomes `"é"`.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/import-dark.png">
  <img alt="A CSV file matched with the columns of a table, and a note that one value would be changed" src="docs/images/import-light.png">
</picture>

### Explorer and menus

Right-click a table, view, function, sequence, type or schema, or press
`Shift+F10`. You can view data, generate `SELECT`, `INSERT` and `UPDATE`, copy
names, refresh only that object, and drop it after seeing the exact statement.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/menu-dark.png">
  <img alt="The menu of a table in the explorer" src="docs/images/menu-light.png">
</picture>

In Settings → General, turn on **Group tables by prefix** to put tables sharing a prefix before the first underscore into folders within their schema. Single tables stay in the list. All table names stay intact.

### Diagrams

**Open diagram** in a schema's menu draws its tables and foreign keys. Drag
tables, scroll to move, and hold `Ctrl` while scrolling to zoom. Your layout is
remembered. A diagram shows up to 60 tables, and asks you to choose when a
schema has more.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/diagram-dark.png">
  <img alt="Seven tables joined by lines that show their foreign keys" src="docs/images/diagram-light.png">
</picture>

### History, statistics and saved queries

The history keeps each statement with its result, duration and row count.
Statistics are made from that history, so they cover only what you ran in
Rustgres, and clearing the history clears them. Queries worth keeping can be
saved with `Ctrl+S`, in folders and as favourites.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/history-dark.png">
  <img alt="The history, with filters for succeeded, failed, cancelled and pinned statements" src="docs/images/history-light.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/statistics-dark.png">
  <img alt="Queries with their fastest, average and slowest run, and the recent runs of one of them" src="docs/images/statistics-light.png">
</picture>

### Preferences

`Ctrl+,` opens the settings: theme, start screen, editor font, row limit,
timeout, auto-commit, warnings, and how values and `NULL` look. They are stored
on the server, so every browser that logs in shares them.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/settings-dark.png">
  <img alt="The editor settings" src="docs/images/settings-light.png">
</picture>

## Keyboard shortcuts

On a Mac, use `Cmd` instead of `Ctrl`. The full list is under **Settings**,
**Shortcuts**.

| Shortcut | What it does |
|---|---|
| `Ctrl+K` | Find any command |
| `Ctrl+P` | Open a table by name |
| `Ctrl+Enter` | Run the selection, or the statement at the cursor |
| `Ctrl+Shift+Enter` | Run everything |
| `Esc` | Stop the running statement |
| `Ctrl+Shift+F` | Format |
| `Ctrl+S` | Save the query |
| `Ctrl+Space` | Ask for suggestions |
| `Alt+E` | Explain |
| `Alt+H` | Search the history |
| `Alt+N`, `Alt+W` | New tab, close tab |
| `Alt+B`, `Alt+J` | Show or hide the sidebar, the results |
| `Alt+Up`, `Alt+Down` | Sort by the selected column |
| `Ctrl+End` | Go to the last row |
| `Shift+F10` | Open the menu of the selected object |
| `Ctrl+,` | Settings |

## Server settings

| Variable | Default | Meaning |
|---|---|---|
| `RUSTGRES_PASSWORD` | none, required | The password to log in with |
| `RUSTGRES_PASSWORD_FILE` | | A file that holds the password, instead of the variable above |
| `DATABASE_URL` | | A connection that is always in the list. It cannot go through SSH. In a password, write `@` as `%40`, `/` as `%2F` and `?` as `%3F` |
| `RUSTGRES_KEY` | generated in `/data` | 64 hexadecimal characters that encrypt saved passwords and keys. Create one with `openssl rand -hex 32` |
| `RUSTGRES_SECURE_COOKIE` | `false` | Set to `true` behind HTTPS |
| `RUSTGRES_PORT` | `8432` | The port inside the container |
| `RUSTGRES_DATA_DIR` | `/data` | Where data is stored |

## Your data

Connections, open tabs, history, saved queries and settings are in the `/data` volume. To back
it up, stop Rustgres first so that the copy is complete:

```sh
docker stop rustgres
docker run --rm -v rustgres:/data -v "$PWD":/backup alpine tar czf /backup/rustgres.tar.gz -C /data .
docker start rustgres
```

To restore it, unpack the file into an empty volume before starting Rustgres:

```sh
docker run --rm -v rustgres:/data -v "$PWD":/backup alpine tar xzf /backup/rustgres.tar.gz -C /data
```

With Compose, the volume is named `rustgres_rustgres`, and the commands to stop
and start are `docker compose stop` and `docker compose start`.

**Before you upgrade from 0.1 or 0.2, make a backup.** The new version changes the
stored data when it first starts, and the old version refuses to open it
afterwards. Your connections, tabs, history and settings are kept.

The history of 0.1 stored passwords in statements such as `ALTER ROLE … PASSWORD
'…'` as they were. 0.2 took them out, but in larger files some of the old text
stayed where it is no longer shown. The first start therefore writes the whole
file anew, once. It needs free space for two more copies of the file, and takes a
few seconds when that has hundreds of megabytes. If it fails, the log says so,
and the next start tries again. Backups from before still hold those passwords.

If you mount a folder instead of a volume, user 10001 must be able to write to
it: `sudo chown 10001:10001 <folder>`.

## Security: please read

- **Keep it on your own computer, or behind HTTPS.** The commands above accept
  connections from this computer only. Rustgres itself does not speak HTTPS. To
  reach it from elsewhere, put an HTTPS proxy in front of it and set
  `RUSTGRES_SECURE_COOKIE=true`. If logging in then fails with "Requests from
  other sites are not allowed", make the proxy pass on the `Host` header.
  With nginx, also set `proxy_http_version 1.1`. Most versions use HTTP/1.0
  otherwise, where an export that fails midway looks like a whole file.
- **The generated key is stored beside what it protects.** Saved passwords,
  private keys and passphrases are encrypted, but anyone who copies the whole
  volume can decrypt them, unless you supply `RUSTGRES_KEY` from somewhere else.
  If the key is missing, Rustgres starts with a new one and says so in its log.
  Put the old one back before you save anything secret, or enter all of it again
  if the key is lost.
- **The passphrase of a private key is stored beside it.** It does not protect the
  key inside Rustgres. A key that can only
  [reach one database](#connecting-to-your-databases) does less harm when it is
  lost. Without that limit, whoever is logged in to Rustgres can try to reach
  everything behind the SSH server.
- **History is not encrypted.** The last 1,000 statements of each connection are
  stored, and pinned ones are kept for longer. Rustgres replaces the password in
  `PASSWORD '…'` and in connection strings with stars first, and does not run
  such a statement again until you put the password back. It cannot recognise
  other secrets, such as a key that you insert into a table. Open tabs and saved
  queries are stored exactly as you wrote them. "Clear history" in `Ctrl+K`
  deletes a connection's history.
- **The read-only switch prevents accidents, not attacks.** SQL can turn it off.
  Connect as a database role that may only read if it matters.

Rustgres has one user. It sends no telemetry, and its page loads nothing from
other sites.

## Good to know

- **An open result keeps a transaction open** on the Postgres server, so that
  you can scroll it. This delays vacuum, may use temporary disk space, and makes
  `ALTER TABLE` and similar statements on that table wait. It ends when you run
  something else in that tab, close the tab, or after 5 minutes without
  scrolling. Schema changes that you run in Rustgres close such results
  themselves. Other programs, such as a migration tool, have to wait.
- **"Go to end" and exports run the whole query.** Until then, Postgres does
  only the work for the rows you have seen.
- **A query that calls a function which may change data runs in full** and is
  committed at once, as in `psql`. Rustgres goes by the function's volatility.
  Postgres treats functions as `VOLATILE` unless they are declared otherwise, so
  declare read-only ones `STABLE` to see the first rows of a large result
  sooner. Functions called only through operators or casts are not noticed here.
- **Going back in a result works out its rows again**, and so does an export.
  The rows are kept instead when the query calls a `VOLATILE` function, also
  through an operator or a cast that you wrote. A function that is declared
  `STABLE` or `IMMUTABLE` by mistake, although it calls `random()` for example,
  shows other values then. So does a `VOLATILE` cast that Postgres adds by
  itself in a few places, such as a `UNION`.
- **Closing the browser ends its sessions** after 10 minutes, and rolls back
  open transactions. The text of your tabs is kept.
- **Editing needs a primary key**, and is off while a tab has a transaction that
  you opened.
- **A change reaches only the row that you saw.** Rustgres finds it by its key, its
  place in the table and the transaction that wrote it. So a change is refused when
  somebody else changed the row, or when `CLUSTER` or `VACUUM FULL` has moved it. It
  is also refused when Postgres reads the key as another value than the one it was
  written from. That can happen when `extra_float_digits` is below 1, or
  `DateStyle` is not `ISO`.
- **Duplicated rows have the values that you see.** When `extra_float_digits` is below
  1, Postgres shows floats rounded, and the new rows get the rounded ones.
- **Replacing the rows of a table can change other tables**, when their foreign
  keys delete or clear the rows that refer to it. Rustgres names those tables
  before you confirm.
- **"Explain analyze" runs the statement** and rolls it back. Some effects, such
  as used sequence numbers, are not undone.
- Statements that return rows but are not queries, such as `INSERT … RETURNING`,
  show their first 10,000 rows.

## Size and speed

Measured with `node scripts/budgets.mjs` on 2026-12-24, on an amd64 PC with
Docker Desktop. CI fails when a limit is exceeded.

| | Measured | Limit |
|---|---|---|
| Image, compressed | 4.3 MB | 20 MB |
| Start until ready | 0.16 s | 1 s |
| First page load, compressed | 278 KB | 300 KB |
| Memory when idle | 3 MB | 30 MB |
| Memory while reading 1,000,000 rows | 7 MB | 60 MB |
| Memory while importing 1,000,000 rows | 16 MB | 60 MB |

## Development

You need Docker and Node 26. Cargo runs in a container.

```sh
docker compose -f compose.test.yaml up -d --wait pg15 pg19 ssh pg15tls pg19tls

cd web
npm ci
npm run check && npm test
npm run build && npx playwright install chromium
cd ..

docker compose -f compose.test.yaml run --rm cargo test
docker compose -f compose.test.yaml run --rm cargo build
docker compose -f compose.test.yaml up -d --force-recreate app
cd web && npm run e2e && cd ..

node scripts/budgets.mjs
```

Build the interface before the server tests, because one of them checks how the
server delivers it.

`node scripts/screenshots.mjs` draws the pictures on this page again from the
made-up shop in `scripts/sample.sql`. `node scripts/icons.mjs` draws the icons
from the logo. The colours, type and spacing are described in
[docs/brand/DESIGN.md](docs/brand/DESIGN.md).

`server/` is the Rust server, `web/` is the Svelte interface that it embeds, and
`site/` is the website. [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) explains how
they work, and [docs/ROADMAP.md](docs/ROADMAP.md) lists what is planned.

To release a version, set it in `server/Cargo.toml`, run `cargo check` so that
`Cargo.lock` follows, commit, and push a tag such as `v0.1.0`. If all checks
pass, the image is published to `ghcr.io/ricardojvsoares/rustgres`.

## Contributing

Bug reports, ideas and pull requests are welcome. Read
[how to contribute](CONTRIBUTING.md) first. Report security problems
[privately](SECURITY.md).

## Licence

[MIT](LICENSE)

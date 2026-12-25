# Export formats, step 1: text formats

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Export a result as CSV, TSV, JSON, JSONL, Markdown, `INSERT` or `COPY`, find out before the download that a result is closed, and never wait for ever.

**Architecture:** The browser first sends its choices. `Session` checks them against the open result, keeps the result open and gives the export a key. The download takes the export by that key, once. The `Encoder` writes each format one row at a time, straight from the cursor.

**Tech stack:** as before. No new dependency.

**Spec:** [2026-12-24-export-formats-design.md](../specs/2026-12-24-export-formats-design.md)

## Global constraints

- CSV and JSON stay byte for byte, except for the formula option.
- A file that ends early must never look whole to the browser, whatever the reason: Postgres, a cancel, or a mistake of ours.
- No name and no value can end the text it stands in. Numbers stand bare in a script only when they are written like one.
- What nobody fetches, reads or asks about must end by itself, and must not keep the tab busy.
- Postgres 15 and 19.

## Review focus

- `COPY` in `psql`: when the statement itself fails, `psql` reads the rows that follow as SQL (2).
- `INSERT` through Rustgres: its editor turns every line break into LF, so a CR in a value must be written as `\r` (2).
- A cancel that arrives while the browser takes nothing more (4).
- A result that is closed between the two requests, by the same tab or by a schema change in another (4).

## Interfaces

```rust
// pg/export.rs
pub enum Format { Csv, Tsv, Json, Jsonl, Markdown, Insert, Copy }

/// What the user chose.
pub struct Choices { pub format: Format, pub table: Option<Target>, pub harmless_formulas: bool }
pub struct Target { pub schema: String, pub name: String }

impl Encoder {
    /// Fails when the choices do not fit the columns.
    pub fn new(choices: &Choices, columns: &[ColumnInfo], styles: &Styles) -> Result<Encoder, String>;
    pub fn head(&self) -> Vec<u8>;
    pub fn row(&mut self, values: &[Option<&str>]) -> Vec<u8>;
    pub fn tail(&self) -> Vec<u8>;
}

// pg/event.rs
pub struct ColumnInfo { pub name: String, pub type_name: String, pub fill: Option<Fill> }
/// What gives a column of a table its value when a new row has none.
pub enum Fill { Generated, Identity, Sequence }
/// How the session writes dates and intervals, where that is not how every Postgres reads them.
pub struct Styles { pub date: Option<String>, pub interval: Option<String> }

// pg/exports.rs
/// What a download needs. Its key is given out once, for `BEGIN_WITHIN` (30 seconds).
pub struct Order { pub result_id: u64, pub name: String, pub choices: Choices }

// pg/session.rs
pub async fn prepare_export(&self, order: Order) -> Result<String, PgFail>;
pub fn begin_export(&self, key: &str) -> Result<Download, NotBegun>;
pub async fn export(&self, download: Download, out: Parts);
pub async fn export_end(&self, key: &str) -> Exported;
```

A row cannot fail yet, so `row` returns no error. XLSX, in step 3, is the first format that needs one.

| Route | Body | Answer |
|---|---|---|
| `POST /tabs/{id}/results/{result}/exports` | `{ format, name, table?, harmlessFormulas? }` | `{ key }` |
| `GET /tabs/{id}/exports/{key}/file` | none | the file |
| `GET /tabs/{id}/exports/{key}` | none | `{ rows, error }`, when the export has ended |
| `POST /export` | the same as the first, and `{ columns, rows, styles? }` | the file |

The first route refuses fields that it does not know. Step 2 adds `rows` and `columns` to it, and a server that ignored them would export everything.

## The change-over

The page of today goes on working with every commit:

- `GET /tabs/{id}/results/{result}/export` stays. It uses the same code as the new download, under the key that the page chose.
- `GET /tabs/{id}/exports/{key}` answers both. The page of today may ask before its download has begun, so a key that nobody knows is waited for, but only 30 seconds.
- `POST /export` takes the body of today, because all new fields are optional.

When the page uses the new routes, its author removes what is marked with "The page of 0.2": the route, `tabs::export` with its `Export`, `begin_unprepared` in `Session` and `Exports`, the branch for unknown keys in `Exports::end`, the `Option` around `Order`, and the test `the_page_of_0_2_goes_on`. A key that nobody knows is then "not found".

## Task 1: what the panel must know

- `fill` on the columns of a table tab: `generated`, `identity` (`GENERATED ALWAYS`) or `sequence` (`BY DEFAULT`, or a sequence that belongs to the column, as for `serial`).
- `styles` in the `columns` event, only when it is needed. Postgres reports both settings by itself, so no query is added. ISO dates are read the same everywhere, and so are intervals in the style `postgres`. With any other style a script is refused, and the message says which setting to change.
- The page sends both back when only it holds the rows. The rest it knows: `json` and `jsonb` from `typeName`.

- [x] Tests: `a_table_tab_tells_what_fills_its_columns`, `changed_styles_are_told_with_the_columns`.

## Task 2: the formats

- `pg/export.rs` holds the choices, CSV, TSV, JSON, JSONL and Markdown, `pg/export/script.rs` the scripts.
- A number stands bare in a script when it is written like a JSON number and is not `-0`.
- Texts with a backslash, CR or LF are written as `E'…'`, so each row is one line.
- An `INSERT` ends after 500 rows, or before the row that would take it over 1 MB.
- `COPY` scripts begin with `\set ON_ERROR_STOP on`. Without it, a `COPY` that fails at once makes `psql` run the rows as SQL. The newest releases skip them, but not when a script is pasted into an interactive `psql`, where the setting has no effect either.
- In that last case nothing in a row may be a command. So `\xNN` stands for control characters, backslash, `;`, backticks, and `:` before anything but a digit, and for the first character of a row unless it is a digit. `\t` would be a command of `psql` that runs backticks. U+0080 to U+009F count as control characters, because `libedit` edits the line with them.
- Refused, with the reason: a script without a schema or table, a name that Postgres would cut, a result without columns in TSV, Markdown or a script, only generated columns in a script, harmless formulas in another format than CSV or TSV.

- [x] Tests without a database for each rule, then `export_back.rs`: a table with every type through `psql` and the import, the attempts to break out, and random names and values. `nothing_breaks_out_of_a_pasted_script` types hostile scripts into an interactive `psql`.

## Task 3: rows that only the browser holds

- The new formats, `styles` and `fill`. A row with another number of values than there are columns is refused, and in a script also a zero character, which Postgres never sends.

- [x] Tests: `rows_held_by_the_browser_can_have_any_format`, which also sends odd rows.

## Task 4: exports that end

- `prepare_export` waits for the tab, checks the result with Postgres too, and starts its idle time again, which is longer than the 30 seconds. Another statement in the tab still closes it, and so does a schema change in another tab, which would have to wait otherwise. Then the download says so.
- The download takes the export. A second one is refused and leaves the first alone.
- The body of the download looks at how the export ended before it ends itself. So a file is whole only when the export says so, also after a panic.
- A cancel ends all exports of the tab: the one that is written, also while it waits for the browser, those that wait for their turn, and those that have not begun.
- When the browser hangs up while Postgres works, Postgres is asked to stop, as for a statement whose reader has gone. That closes the result. In a transaction of the user it sends no cancel, which would fail the transaction: the rows under way are worked out to the end, and the tab is busy meanwhile. Only Stop cancels there.
- The tab remembers how its last 16 ended exports ended. A key that it does not know is answered at once.
- Once the first row of a `FETCH` has arrived, a cancel sends nothing to Postgres, which has finished it. So nothing can arrive late.
- Otherwise the tab stays taken until the cancel has reached Postgres, or it would stop the next statement. Postgres does not say when it has acted on one, so the tab waits another 100 ms (`CANCEL_ARRIVES`). `Session::abandon` does not help here: it shows that the work has ended, and this work has ended already. With `sslmode=disable` and a proxy that delays by 400 ms, 100 ms are not enough, and the next statement can be cancelled. When `Canceller` can wait until Postgres closes the connection of the request, that replaces the 100 ms.
- Closing the tab ends all of them.

- [x] Tests: `a_closed_result_is_told_before_the_download`, `a_file_can_be_fetched_once`, `a_download_that_never_begins_ends`, `what_closes_a_result_ends_its_prepared_export`, `a_stalled_download_can_be_cancelled`, `a_cancelled_download_does_not_cancel_what_comes_next`, `a_browser_that_hangs_up_frees_the_tab`, `hanging_up_stops_postgres`, `hanging_up_leaves_the_transaction_of_the_user_alone`, `one_stop_ends_every_export_of_a_tab`, `the_ends_of_exports_are_kept_for_a_while`, `a_failure_over_http_1_0_can_be_asked_for`.

## Task 5: memory and documents

- [x] `export_memory.rs`: 100,000 rows in each format. By hand once: 1,000,000 rows in each format from the program itself, under 60 MB.
- [x] `docs/ARCHITECTURE.md`.

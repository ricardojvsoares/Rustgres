# Import, step 2: writing to a table

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Append a CSV, JSON or JSONL file to an existing table over HTTP, completely or not at all.

**Architecture:** An `Import` owns one connection and one open transaction. Each part of the file is read by the `Reader` of step 1 and goes through `COPY` into a temporary table, one JSON object of texts for each row. `finish` checks every value against its column's type, runs the one `INSERT … SELECT` that was shown, and commits. `Imports` keeps them by id and undoes idle ones.

**Tech stack:** axum 0.8, tokio-postgres 0.7 (`copy_in`), the `import` module.

**Spec:** [2026-12-23-import-design.md](../specs/2026-12-23-import-design.md)

## Global constraints

- No new dependency. The `sink` feature of `futures-util` may be turned on. `std::io::Cursor<Vec<u8>>` implements `Buf`, so `bytes` is not needed.
- `ConnConfig::connect` is the only way to open a connection. Names go through `edit::quote`, texts through `ddl::literal`. No value of the file ever becomes part of a statement.
- Memory: one part of the file, one unfinished row with copies of its values, and at most 1,000 listed problems for each import. A long text is escaped only while it is sent.
- Work that began must end when the browser leaves (`to_the_end` in `http/tabs.rs`).
- Every test that reaches a database runs on Postgres 15 and 19 with `both`.
- Replace, upsert, skipping rows and checking the preview against the table are step 3. The screen is step 4.

## Review focus

- A text longer than `varchar(n)` is reported and never cut short, also inside an array (2).
- A cancel during a long `INSERT` undoes everything, and the answer says so only when it is true (3).
- A part that is sent twice, or out of order, never adds rows twice (3).
- A tab, line break, backslash or the text `\N` in a value arrives unchanged (1).
- The value that was checked is the value that is written, whatever casts, types and operators the database defines (1, 2).
- A part that got lost is noticed at the end (3).
- An open connection is not left behind by a failed import, a closed browser or a forgotten one (3).

## Interfaces

```rust
// pg/import.rs
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub schema: String,
    pub table: String,
    pub format: Format,
    pub columns: Vec<Mapped>,
    /// All names that the preview showed. Others are reported, because nobody chose to leave them out.
    pub seen: Vec<String>,
}
/// Which column of the file goes to which column of the table.
#[derive(Debug, Clone, Deserialize)]
pub struct Mapped { pub from: String, pub to: String }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Progress { pub rows: u64 }

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub row: u64,
    pub line: u64,
    /// Shortened when it is long. Absent when the row as a whole is wrong.
    pub column: Option<String>,
    pub message: String,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Problems {
    /// How many rows are invalid.
    pub rows: u64,
    /// The first 1,000 mistakes, in the order of the file.
    pub first: Vec<Problem>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unexpected { pub name: String, pub rows: u64 }
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Outcome { pub read: u64, pub inserted: u64, pub unexpected: Vec<Unexpected> }

pub enum ImportFail { Pg(PgFail), Broken(Broken), Invalid(Problems), Refused(String), OutOfOrder { expected: u64 }, Ended }

impl Import {
    pub async fn begin(config: &ConnConfig, request: Request) -> Result<Import, ImportFail>;
    /// What `finish` will run.
    pub fn sql(&self) -> &str;
    pub async fn part(&self, number: u64, part: &[u8]) -> Result<Progress, ImportFail>;
    /// `parts` is how many parts the file has. Another number than arrived is `OutOfOrder`, and the import stays open.
    pub async fn finish(&self, parts: u64) -> Result<Outcome, ImportFail>;
    /// Undoes everything. False when the import was already committed.
    pub async fn cancel(&self) -> bool;
}

// pg/imports.rs, beside registry.rs, with the same `Weak` clean-up task
/// The saved connection, and its settings when the import began.
pub struct Entry { pub connection: String, pub config: ConnConfig, pub import: Import }
impl Imports {
    pub fn new(idle: Duration) -> Imports;
    pub fn add(&self, entry: Entry) -> Result<String, getrandom::Error>;
    pub fn get(&self, id: &str) -> Option<Arc<Entry>>;
    /// Undoes the import and forgets it. False when that is no longer possible.
    pub async fn cancel(&self, id: &str, entry: &Entry) -> bool;
    /// Undoes what is open on a connection that was deleted.
    pub async fn close(&self, connection: &str);
}
```

`AppState` gets `imports: Arc<Imports>`, with 10 minutes.

## How it works

- **Types.** `format_type(atttypid, atttypmod)`, read in a transaction of its own with an empty `search_path`, so that names are complete. The import itself keeps the search path of the connection, because triggers may need it.
- **Names.** The search path of a role can put anything before `pg_catalog`. So every function, type, operator and collation in these statements names its schema. `format_type` leaves built-in types without one: those that are plain names, such as `date`, get `pg_catalog.` in front, and those in words, such as `interval year`, always mean the built-in type.
- **Temporary table.** `rustgres_import (row bigint, line bigint, data json) ON COMMIT DROP`. `data` is an object with the names `c1` to `cn`. Its values are JSON strings, and a NULL is left out. A table of text columns would refuse 1,599 columns and wide rows that the target accepts. SQLSTATE 42501 becomes: "This role may not create temporary tables, which an import needs. Ask for the TEMPORARY privilege on the database."
- **Timeouts.** `SET LOCAL statement_timeout = 0` and `idle_in_transaction_session_timeout = 0`. Rustgres has its own limit.
- **A part** is one `COPY … FROM STDIN` in text format, read and sent in pieces of about 64 KB. Rows that the reader calls invalid are counted and listed, not sent.
- **Lists.** A JSON list for a column of category `A` becomes an array literal with nested lists as nested braces and every other element, except numbers, in quotes. An object, an empty list inside a list, and more than 6 dimensions are invalid values. For `json[]` and `jsonb[]` only the outermost list is taken apart.
- **A changed table.** `finish` first prepares `SELECT tableoid, <the chosen columns>`, which takes the lock of a reader, and compares what Postgres says about the result, namely the table, the place, type and length or precision of each column, with the same from the beginning. `SELECT NULL::type, …` tells in the same way what the names of the types mean now, because the name of a domain can be given to another one. The policies of a table for reading apply to the first `SELECT`, so a table where these refer to each other in a circle is refused, although an `INSERT` works. After the check it prepares the `INSERT`, which takes the lock of a writer, and compares once more, because a lock of the table does not cover the names of types. Until [step 3](2026-12-24-import-3-strategies.md) the `INSERT` came first, so writers of the whole table waited for the check. A query of the catalogs would show an old state when `default_transaction_isolation` is `repeatable read` or `serializable`. `LOCK TABLE` needs a right on the whole table, and some roles may insert into some columns only.
- **Checking** on Postgres 16 and later: `pg_input_is_valid(c, type)` and `pg_input_error_info`. When this query itself fails, because a type does not support it, and always on Postgres 15: temporary functions that read values as the `INSERT` does, and return the error. One takes a whole row, with `json_populate_record` and a temporary type, which converts exactly like `json_to_record` but is no query. A query inside a function has to be started for each row, which took 2 to 10 times longer, most of all on Alpine images. Without USAGE on one of the types that type cannot be created, and the function uses `json_to_record`. When every row can be read, one more query looks for cut texts, and that is all. Only when something is wrong, one function for each column finds out which values it is. A savepoint guards the first way. Both name the row, the line and the column. Without USAGE on `plpgsql` the message says that it is missing.
- **Cut texts.** `varchar(n)`, `name` and `"char"` lose characters without an error, also in arrays. For these the value is compared, as Postgres writes it, with the same text read as `text` or `text[]`. For fields of a composite type, for arrays of a domain over an array, and for ranges over `name`, this is not detected: any `INSERT` does the same.
- **Inserting:** `INSERT INTO "s"."t" ("a", …) SELECT r.c1, … FROM pg_temp.rustgres_import AS i CROSS JOIN LATERAL pg_catalog.json_to_record(i.data) AS r(c1 type, …)`. This gives each text to the input function of the type, with its length or precision. A cast is not the same: `'5'::text::interval year` is 0, and a user can define a cast from `text` to an enum. `json` and `jsonb` are the exception: they are read as `text` and then given to `json_in` or `jsonb_in`, because `json_to_record` would make a JSON string of them. A cast would do the same, but a superuser can replace it. A temporary table is read in the order in which it was written, so generated keys follow the file.
- **State.** A `tokio::sync::Mutex` holds the client, the reader and the next part number. `cancel` sets a flag, then asks Postgres to stop every second until it gets the lock, and closes the connection. Work looks at the flag before each statement, and last before `COMMIT`. Any failure closes the connection too; later calls get `Ended`. When the connection was lost during `COMMIT`, later calls to `finish` repeat that nobody knows how it ended.
- **The saved connection.** Each part and `finish` compare its settings with those from the beginning, as tabs do, and undo the import when they differ, for example because it is read-only now. So a change takes effect at the next request and not at once. `begin` compares them again when the import can be found. Deleting the connection undoes its imports at once. What was saved stays saved.

## Task 1: staging and appending

Test file: `server/tests/import_table.rs`.

- [ ] Write the tests, see them fail, implement `begin`, `part`, `finish` without checking, commit.

| Test | What it proves |
|---|---|
| `a_csv_file_is_appended` | three parts split inside a value; rows present, `Outcome` exact, old rows kept, nothing visible to another connection before `finish` |
| `texts_arrive_unchanged` | tab, LF, CR, backslash, `\N`, `\.` alone on a line, quotes, emoji; NULL and empty text differ |
| `intervals_with_fields_are_read_as_postgres_reads_them` | `interval year` to `interval second(1)`, a domain, an array; from CSV and as JSON numbers |
| `casts_to_json_are_not_used_either` | casts of a superuser from `text` to `json` and `jsonb` |
| `a_table_that_changed_meanwhile_gets_nothing` | another type, length, table or view, at each isolation level |
| `a_change_that_does_not_matter_stops_nothing` | other columns, a new partition, an index |
| `an_import_waits_for_a_change_of_the_table` | an open `ALTER TABLE` that ends either way, and a cancel while waiting |
| `an_import_begins_with_the_table_as_it_is` | an open `ALTER TABLE` while the import begins, at each isolation level |
| `a_locked_table_is_named` | the message after 3 seconds |
| `a_table_that_takes_no_rows_is_not_called_changed` | rules that go round in a circle |
| `a_refused_temporary_table_is_explained_by_who_refused_it` | an event trigger |
| `a_role_without_the_schema_of_a_type_is_told_at_once` | an enum, an array and a domain in such a schema |
| `casts_of_a_user_are_not_used` | a cast from `text` to an enum that changes the value |
| `rows_can_be_as_wide_as_a_table` | 1,600 and 800 columns of ten digits, with a mistake in the last |
| `a_search_path_does_not_change_the_meaning` | 49 built-in types behind a schema with the same names, and other operators |
| `a_list_must_have_the_shape_of_an_array` | objects, empty lists in lists, 7 and 100,000 dimensions |
| `a_json_file_without_rows_adds_nothing` | `[]` and an empty JSONL file; with rows, a missing column is still an error |
| `long_texts_and_control_characters_arrive_unchanged` | lengths around 1,024, 65,536 and 131,072 bytes, with characters across those limits; U+0001 to U+001F |
| `a_character_that_the_database_cannot_store_is_named` | a LATIN1 database |
| `every_kind_of_type` | `int4[]`, `text[][]`, `jsonb`, `json`, enum, domain, `bytea`, `int4range`, `numeric(20,5)`, `timestamptz(3)`, `uuid`, `inet`, `bit(3)`, `interval`, composite, a type in another schema; from CSV and from JSON, compared with a plain `INSERT` of the same texts |
| `lists_become_arrays` | `[1,null]`, `["a\"b","c\\d","NULL",""]`, `[[1,2],[3,4]]`, `[{"a":1},[2]]` for `jsonb[]` |
| `columns_that_are_left_out_get_their_default` | a serial key follows the order of the file |
| `unexpected_names_are_reported` | a later JSON row with a new name; its count; a name in `seen` is not reported |
| `the_shown_sql_is_exact` | `sql()` for a table with quotes and capitals in its names |
| `what_cannot_be_a_target_is_refused` | view, foreign table (skip when no wrapper), generated column, `GENERATED ALWAYS`, unknown column, one target twice, no columns, unknown table, read-only connection |
| `a_missing_file_column_is_an_error` | the file no longer has a mapped name |

## Task 2: checking values

- [ ] Write the tests, see them fail, implement, commit.

| Test | What it proves |
|---|---|
| `invalid_values_are_listed_and_nothing_is_written` | several rows and columns; exact rows, lines, column names; messages of Postgres; the table unchanged |
| `long_texts_are_not_cut` | `varchar(3)`, `char(3)`, a domain over `varchar(3)`, `bit(3)`, `name`, `"char"` and arrays of these, with a value that is too long |
| `composites_are_checked` | fields that are too long or not a number, domains over the type |
| `long_names_are_shortened_in_problems` | a name of 200 KB |
| `a_role_without_plpgsql_is_told` | the message |
| `a_type_that_the_role_may_not_use_works` | an enum without USAGE, valid and invalid values |
| `rows_of_the_wrong_length_are_listed_too` | mixed with invalid values, in the order of the file |
| `a_long_list_ends_after_a_thousand` | 1,500 invalid rows: `rows` 1,500, `first` 1,000 |
| `types_that_raise_errors_are_checked_the_slow_way` | a domain whose check calls a function that raises, on Postgres 19 |
| `a_constraint_undoes_everything` | unique, foreign key, NOT NULL, deferred; the message and detail of Postgres |

## Task 3: over HTTP

- [ ] Write the tests in `server/tests/import_api.rs`, see them fail, implement `http/imports.rs` and `pg/imports.rs`, commit.

| Route | Body | Answer |
|---|---|---|
| `POST /connections/{id}/imports/preview` | `{ format, text, last }` | `{ columns: [{ name, kind }], rows: [{ row, line, values, error }], broken, delimiter }`, at most 100 rows. `values` holds texts, null, and `{ short, bytes }` for long texts, as in a result. `delimiter` is the guess for CSV |
| `POST /connections/{id}/imports` | `Request` | `{ id, sql }` |
| `PUT /imports/{import}/chunks/{n}` | bytes | `Progress` |
| `POST /imports/{import}/finish` | `{ parts }`, how many parts the file has | `Outcome`; 409 `out_of_order` with `expected` when another number arrived; for invalid rows 422 `invalid_rows` with `problems` |
| `DELETE /imports/{import}` | none | 204; 409 `already_imported` when it was committed |

| Test | What it proves |
|---|---|
| `a_file_is_imported_over_http` | preview, begin, parts, finish |
| `parts_must_come_in_order` | the same number again, and a gap: 409, nothing twice |
| `finish_must_know_every_part` | too few and too many: nothing written, the import stays open |
| `a_preview_shortens_long_values` | a value of 8 MB |
| `an_import_does_not_begin_on_a_connection_that_is_gone` | deleted or changed while the import begins |
| `an_import_ends_with_its_connection` | read-only, another schema, deleted while one waits and one is written |
| `an_uncertain_end_stays_uncertain` | asking again after the connection was lost during `COMMIT` |
| `cancel_asks_until_it_is_heard` | a trigger that catches the first request |
| `each_use_starts_the_idle_time_again` | parts, and requests that only look |
| `an_import_takes_little_memory` | short rows, a row of 15 MB, a list of 15 MB (`tests/import_memory.rs`) |
| `cancelling_undoes_everything` | during `finish` with a slow trigger; the connection is gone from `pg_stat_activity` |
| `an_idle_import_is_undone` | a short limit; the connection is gone; the next call says that it ended |
| `an_import_finishes_when_the_browser_leaves` | with `hang_up` of `tests/api.rs`, during `finish` |
| `a_failed_import_leaves_no_connection` | after `broken` and after invalid rows |
| `a_role_without_temporary_tables_is_told` | the message |
| `imports_need_a_login` | 401 on all five |

- [ ] Add "Memory while importing 1,000,000 rows", at most 60 MB, to `scripts/budgets.mjs`, and to the table in the README.
- [ ] Measure 1 GB once by hand, and write time and memory into the pull request.
- [ ] Update `docs/ARCHITECTURE.md` (imports have their own connection) and row 1.1 of the roadmap.

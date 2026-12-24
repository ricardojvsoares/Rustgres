# Import, step 5: a new table, on the server

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Create the table of an import from the names and suggested types of the file, completely or not at all.

**Architecture:** `Request` can say that its table is to be created, with one of the nine suggested types for each column. The rows go through the staging and the check of the steps before. The `CREATE TABLE` runs in `finish`, after the check and before the `INSERT`, in the same transaction. Everything about it is in `pg/import/create.rs`.

**Tech stack:** as in step 2. No new dependency.

**Spec:** [2026-12-23-import-design.md](../specs/2026-12-23-import-design.md)

## Global constraints

- Those of [step 2](2026-12-23-import-2-server.md) and [step 3](2026-12-24-import-3-strategies.md) stay in force.
- A type is one of nine words and never a text of the user. Only quoted names of the user get into the statement.
- All columns allow NULL. No key, no default, never `IF NOT EXISTS`.
- `web/` is not changed. The screen comes after.

## When the table is created

In `finish`, after all values were checked. From the `CREATE TABLE` to the end, whoever creates something with the same name has to wait, and nobody can drop the schema. If `begin` created the table, that could last as long as an upload does, or 10 minutes when nobody goes on. The check needs only the types, and those are built in, so it does not miss the table. The price is that a name can be taken while the file is sent. Then the `CREATE TABLE` fails, and nothing is written.

`begin` looks in the catalogs for everything that can be known before, and locks nothing. What only the attempt can tell comes from Postgres in `finish`: an event trigger that forbids it, or a tablespace that the role may not use.

## Review focus

- A failure or a cancel at any moment leaves no table (1).
- A name is never cut, and never means another object than the one that was shown (1).
- What `begin` calls free or taken is what Postgres calls so (1).
- A type that was guessed from 100 rows never drops a part of a later value without a word (2).
- A preview never creates the table and never makes anybody wait (3).

## Interfaces

```rust
// pg/import.rs
pub struct Request { /* as before, and */ #[serde(default)] pub create: bool }
pub struct Mapped { pub from: String, pub to: String, /** The type of a new column. */ pub kind: Option<Kind> }
pub struct Outcome { /* as before, and */ pub created: Option<catalog::Object> }

// pg/import/preview.rs
pub struct Into { /* as before, and */ #[serde(default)] create: bool }
```

| Route | Body | Answer |
|---|---|---|
| `POST /connections/{id}/imports` | `{ schema, table, create: true, format, columns: [{ from, to, kind }], seen, skipInvalid? }` | `{ id, sql }`, with the `CREATE TABLE` and the `INSERT` |
| `POST /connections/{id}/imports/preview` | as before, with `into: { schema, table, create: true, columns: [{ from, to, kind }] }` | as before |
| `POST /imports/{import}/finish` | as before | as before, and `created: { oid, schema, name, kind: "table" }`. Absent when the table was there already |

`kind` is one of the words that a preview suggests: `boolean`, `bigint`, `numeric`, `date`, `timestamp`, `timestamptz`, `uuid`, `jsonb`, `text`.

## Task 1: creating it

- Refused at `begin`: `existing` other than `keep`; a column without a type; no column, or more than 1,600; a read-only connection; a schema that does not exist, that begins with `pg_`, or in which the role may not create or use anything; an empty name, one longer than 63 bytes or with a zero character; the same name twice; a name that every table has, such as `ctid`; a name that a table, view, sequence, index or type of the schema has. The type of an array does not count, because Postgres gives it another name.
- After the `CREATE TABLE`, the columns are compared with what was chosen, because an event trigger can change them.
- A name that was taken meanwhile gets a message of ours. It can come as `duplicate_table`, as `duplicate_object`, or as a violation of the indexes of the catalogs when both create it at once.
- A file without rows creates an empty table, as the SQL says that was shown.

- [ ] Tests first, then the code, then commit: `a_new_table_gets_every_type`, `the_shown_sql_creates_the_table`, `awkward_names_are_kept`, `names_that_cannot_be_are_refused`, `begin_and_postgres_agree_about_names`, `a_name_that_is_taken_meanwhile`, `a_failure_leaves_no_table`, `an_upload_makes_nobody_wait`, `a_role_that_may_not_create_is_told`, `a_new_table_is_made_as_postgres_does` (event triggers, default privileges, tablespace), `a_new_table_can_be_opened` (over HTTP), and the memory test with a new table.

## Task 2: later values

- A value that does not fit its type is an invalid row, as in an append.
- Postgres reads some values and drops a part of them: the time of day for `date`, the offset for `timestamp`, zeros at the start and a plus sign for `bigint` and `numeric`. In a table that exists somebody chose that type. Here it was guessed from the first rows, so such a value is an invalid row too.
- There is no list of such losses, because it would never be complete. A number, date or time must be written in a way that the detector accepts for the type or for one that fits into it. The detector and the check are the same code. The message says how to write the value, or which type keeps it.

- [ ] Tests first, then the code, then commit: `later_values_that_do_not_fit_are_listed`, `a_new_table_takes_only_clear_values`, `a_suggested_type_takes_its_own_rows`, `every_mistake_of_a_row_is_listed`.

## Task 3: the preview

- The same rows, the same check, and a transaction that is undone. The table is not created for it.
- When the name is taken or the role may not create it, `reason` says so, and the warnings are still there.

- [ ] Tests first, then the code, then commit: `a_preview_of_a_new_table`.

## Task 4: documents

- [ ] Correct the spec where this plan says more, `docs/ARCHITECTURE.md` and row 1.1 of the roadmap. Run the budgets.

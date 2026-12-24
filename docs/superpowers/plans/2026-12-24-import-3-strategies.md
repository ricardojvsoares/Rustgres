# Import, step 3: rows that are there already, and invalid rows

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace the rows of a table, update or keep rows with the same key, skip invalid rows on request, and warn in the preview about each value that does not fit.

**Architecture:** `Request` says what happens to existing and to invalid rows. Both stay inside the one transaction of step 2. Invalid rows are deleted from the temporary table, so that the statement that was shown still is the statement that runs. The preview sends its rows through the same staging and the same check, and undoes them.

**Tech stack:** as in step 2. No new dependency.

**Spec:** [2026-12-23-import-design.md](../specs/2026-12-23-import-design.md)

## Global constraints

- Those of [step 2](2026-12-23-import-2-server.md) stay in force: schemas on every name, no value of the file in a statement, no cast of an unchecked value, work that ends when the browser leaves, Postgres 15 and 19.
- What `sql()` returns is what runs, for every strategy.
- A choice that can lose rows never has a default. Leaving out the new fields means: append, and stop at invalid rows.
- Constraints that fail always stop the import.

## Review focus

- "Replace" with an empty file, or with invalid rows only, must not empty the table (1).
- "Replace" must not leave rows behind that the role cannot see, or that somebody adds meanwhile (1).
- The same key twice in the file is found after conversion: `1` and `01` in an `integer`, or `a` and `A` under a collation that ignores case (2).
- A row that is skipped is always listed or counted, and never half written (3).
- A warning in the preview and an error in the import always agree (4).

## Interfaces

```rust
// pg/import.rs
pub struct Request { /* as before, and */ #[serde(default)] pub existing: Existing, #[serde(default)] pub skip_invalid: bool }

/// What happens to the rows that are in the table already.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(tag = "rows", rename_all = "camelCase")]
pub enum Existing {
    #[default]
    Keep,
    Replace,
    /// `key` holds the columns of a primary key or unique constraint. `update` says whether a row with the same key is changed or left.
    Match { key: Vec<String>, update: bool },
}

pub struct Outcome { pub read: u64, pub inserted: u64, pub updated: u64, pub kept: u64, pub deleted: u64, pub invalid: Problems, pub unexpected: Vec<Unexpected> }
```

While building this, three things turned out otherwise:

- `RETURNING (xmax = 0)` cannot be used in a partitioned table on Postgres 15 or 19, needs the right to read the whole table, and tells nothing about rows that are left. `EXPLAIN (ANALYZE, TIMING OFF, FORMAT JSON) INSERT … RETURNING 1` gives the number of written rows and of rows that met another one. It is part of the SQL that is shown.
- Row security is not found by `row_security = off`, which would have to be put back, but by `row_security_active`, at the beginning and again under the lock.
- Every strategy but "keep" runs as `READ COMMITTED`. Otherwise "replace" could not see rows that were saved after the import began.

| Route | Body | Answer |
|---|---|---|
| `GET /connections/{id}/imports/target?schema=…&table=…` | none | `{ columns: [{ name, typeName, writable, required }], keys: [{ name, primary, columns }], reason }`. `required`: every new row needs a value for it, because nothing else can fill it. `reason`: why nothing can be imported here, or null |
| `POST /connections/{id}/imports/preview` | as before, and optionally `into: { schema, table, columns: [{ from, to }], existing? }` | as before, and `warnings: [{ row, column, kind, message }]`. `column` is the name in the file. `kind` is `invalid` or `changed` |
| `POST /connections/{id}/imports` | `Request` | `{ id, sql, affects: [{ schema, table, action }] }`. `sql` holds all statements. `affects`: the other tables whose rows change through foreign keys when this one is replaced, by `delete`, `setNull` or `setDefault`. Empty for the other strategies. It is the list that `finish` compares with, and no other answer has it, so that the user agrees to what is compared |
| `POST /imports/{import}/finish` | `{ parts }` | `Outcome`; 422 `invalid_rows` with `problems`; 422 `repeated_keys` with `problems` |

In JSON, `existing` is `{ "rows": "keep" }`, `{ "rows": "replace" }` or `{ "rows": "match", "key": ["id"], "update": true }`.

## Task 1: replace

- The statements: `LOCK TABLE … IN SHARE ROW EXCLUSIVE MODE; DELETE FROM …; INSERT …`. The lock lets others read, and keeps two writers from mixing their rows. It is taken only after the check, because it lasts until the end.
- `DELETE FROM ONLY` for a table that others inherit from, because the import writes only to that table. Without `ONLY` for a partitioned table.
- When row security would hide rows from the role, the import is refused with a clear message. `row_security = off` makes Postgres raise that error; it must be put back before the `INSERT`.
- When a trigger or rule kept rows from being deleted, the import is refused.
- When there is no row to write, nothing is deleted, and the answer says so.
- A missing right to delete is said at `begin`.

- [ ] Tests first, then the code, then commit: `replacing_leaves_only_the_new_rows` (`deleted` exact, triggers and foreign keys apply, a failure keeps the old rows), `replacing_with_nothing_changes_nothing` (`[]`, a header alone, invalid rows only with `skip_invalid`), `replacing_waits_for_other_writers`, `replacing_does_not_touch_child_tables`, `replacing_a_partitioned_table`, `hidden_rows_are_not_left_behind`, `rows_that_a_trigger_keeps_stop_it`, `a_role_without_delete_is_told`, `the_shown_sql_is_exact`.

## Task 2: rows with the same key

- `key` must be the columns, in any order, of a unique index that is valid, not partial, not on an expression and not deferrable. All of them must be chosen columns. `target` lists exactly these.
- `ON CONFLICT ("key") DO UPDATE SET "b" = EXCLUDED."b", …` for every chosen column outside the key, or `DO NOTHING`. With nothing outside the key, `update` is refused.
- Before the `INSERT`, one query looks for keys that appear twice in the file, after conversion and with the collation of the column. A key that holds a NULL never matches, unless the index says `NULLS NOT DISTINCT`. The answer names each line and the line of the first one.
- `inserted`, `updated` and `kept` must be exact. Find out on both versions, also for partitioned tables and tables with triggers, whether `RETURNING (xmax = 0)` can tell them apart. Where it cannot, say what can. A number that may be wrong is worse than none: then `updated` includes both, and the documentation of the field says so.
- Missing rights to update a column, or to read the key, are said at `begin`.

- [ ] Tests first, then the code, then commit: `rows_with_the_same_key_are_updated`, `rows_with_the_same_key_are_kept`, `keys_of_several_columns_in_any_order`, `a_key_twice_in_the_file_is_an_error` (`1` and `01`; a collation that ignores case; NULL with and without `NULLS NOT DISTINCT`), `only_real_keys_are_offered` (partial, expression, deferrable, invalid, `INCLUDE` columns), `the_key_must_be_imported`, `counts_are_exact` (partitioned, triggers that change or skip rows), `a_role_without_update_is_told`.

## Task 3: skipping invalid rows

- After the check, invalid rows are deleted from the temporary table with the same condition that found them. Everything after that sees only valid rows.
- `Outcome.invalid` holds the total and the first 1,000, as in the error.
- Keys that appear twice are not invalid rows. They stop the import also with `skip_invalid`.

- [ ] Tests first, then the code, then commit: `invalid_rows_are_skipped_when_asked` (wrong lengths, wrong values and cut texts in one file; both ways of checking), `skipped_rows_do_not_count_as_repeated`, `a_constraint_stops_it_even_so`, `more_than_a_thousand_are_counted`.

## Task 4: warnings in the preview

- With `into`, the rows of the preview go through the staging and the check of the import, in a transaction that is undone. Problems become warnings of the kind `invalid`.
- A NULL for a column that does not allow it is `invalid` too: "This column does not allow NULL."
- A number with more decimals than its column keeps is `changed`: "Will be rounded to 12.35." This also holds inside arrays and for domains.
- A preview never writes, takes no lock that a writer has to wait for, and gives up after 10 seconds with the preview but without warnings, and says so in `reason`.
- The preview needs the right to create temporary tables, as the import does. Without it, the preview still shows the rows, and `reason` says why there are no warnings.

- [ ] Tests first, then the code, then commit: `a_preview_warns_as_the_import_would` (the same file through both, compared, for the types of step 2), `a_preview_warns_about_null_and_decimals`, `a_preview_without_rights_still_shows_rows`, `a_preview_writes_nothing`, `target_describes_a_table` (identity, generated, default, required, view with a reason).

## Task 5: documents

- [ ] Correct the spec where this plan says more, `docs/ARCHITECTURE.md`, and row 1.1 of the roadmap. Run the budgets, and measure 1,000,000 rows with each strategy once.

# Data grid, step 2: copying

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** What is copied is complete and exact, or nothing is copied. Selected cells can also be copied as CSV, JSON and, in a table tab, as `INSERT`.

**Architecture:** The browser collects the cells of the selection, staged values included. The server reads long values in full, several in one request, and writes CSV, JSON and `INSERT` with the `Encoder` that writes files. Tab-separated text stays in the browser.

**Tech stack:** as before. No new dependency.

**Spec:** [2026-12-24-data-grid-design.md](../specs/2026-12-24-data-grid-design.md), "Copying" and "Limits". `INSERT` is written by the code of `feature/export-formats-1-text`, which is merged into this branch before task 6.

## Global constraints

- Nothing of pasting is built. The page remembering its last copy comes with step 3, which is the first to read it.
- A copy that fails leaves the clipboard as it was, and says why.
- The toolbar gets no new button. "Copy cell" and "Copy row" stay tab-separated.
- The first page load does not grow: all of this is in the part with the grid, except for the clipboard itself, which other parts use too.

## Review focus

- Waiting for values while something else happens: another tab, a new result, a new row above, an edit of a selected cell (2, 3).
- The clipboard. Safari and Firefox give it only shortly after a key or a click, and without HTTPS there is only `execCommand`, whose failure was ignored (1).
- A value that Postgres would read differently from an `INSERT` (6).
- A new row whose cell has no value yet. It is not NULL (6).

## Decisions

- **A copy is what was on screen when its key was pressed.** Staged values are those of that moment, also when rows and long values still have to come. A new row that moves the others while rows are loading ends the copy with a message; later it changes nothing. A new result closes the old one, and then nothing is copied.
- **A copy that waits can be stopped.** It is shown as loading. Stop and `Esc` end it in the browser and leave the server alone, because stopping the server would close the result.
- **A result without rows is copied as its file would be:** the names in CSV, an empty list in JSON. Tab-separated text has nothing to give and says so.
- **Of several copies, the newest counts.** One that still waits gives up without a word when another puts something on the clipboard, also when the browser copies text by itself, from the editor for example. A key that copies nothing, or a copy that fails, does not count. When the user leaves the window meanwhile, it gives up and says so, because another program may have copied something by then.
- **Long values come in one request.** One request for each of up to 500 values would take 10 seconds at 20 ms each. `POST …/cells` takes rows with their columns and reads each row once.
- **Limits are checked before anything is read.** A shortened value carries its size, so the 10 MB are known in advance, as are the rows and the 500 long values. The server stops at 10 MB as well, to bound its memory. What separates the cells counts too, and in JSON the names and the word `null`, or millions of empty cells would count as nothing. Quotes and escapes inside a value come on top.
- **A copy of a column that ends with NULL has one more line break.** A last line that is empty looks like the end of the line before it, and pasting ignores one line break at the end.
- **CSV starts with the names, and JSON has them as keys,** as in a file. "Copy row with headers" stays the way to get names in tab-separated text.
- **A long value that cannot be read any more is not copied at all,** also when it is the only cell. Before, its start was copied with a message.

- **A value that starts with `=` is copied as it is.** Making such values harmless for spreadsheets is an option of exported files only. Tab-separated text has always gone to spreadsheets this way, and a changed value would be wrong when it is pasted back.
- **Rows that are marked as deleted are copied too,** with the values that they still have. They are on screen until the deletion is applied.
- **A staged value is copied as it was typed.** In JSON it stands without quotes only when it is a number, a boolean or JSON there; anything else is a text.

For `INSERT`:

- **Only the statements.** `BEGIN`, `SET LOCAL` and `COMMIT` belong to a file: in a tab with an open transaction, a pasted `COMMIT` would end it. `SET LOCAL client_encoding` is not missed, because the clipboard holds characters and not bytes.
- **The browser leaves out the columns that Postgres always fills in.** The columns say so (`fill`), so identity columns that are always generated need no `OVERRIDING SYSTEM VALUE`. When no column is left, nothing is copied and the message says so.
- **A cell without a value in a new row is `DEFAULT`.** `NULL` would say something else. In the other formats it is empty or `null`, because they have no word for it.
- **It is offered for tables and foreign tables,** as "Generate INSERT" is in the explorer, also when their rows cannot be edited.
- **A number that is typed into a column of whole numbers must be one.** Postgres rounds `1.7` there, but refuses `'1.7'`, as it does when the change is applied. So only whole numbers stand without quotes.
- **What is pasted means the same in another session, or it is not copied.** The next table says how. The refusals that also matter for files are in `Styles` and `Encoder::new` of the export branch, and are only tested here.

| Setting of the session that read the rows | In the `INSERT` |
|---|---|
| `DateStyle` for output, `IntervalStyle` | Refused by `Styles::fit_a_script`, with the setting to change |
| `DateStyle` for input, `TimeZone` | Values from Postgres are ISO and carry their offset. A staged value was typed by the user: in a column of dates or times it must be written in the same way, or the copy is refused with the name of the column, and asks to apply the change first. The columns of a table tab say whether they hold dates (`dates`), also inside types that the user has made; there every staged value is refused. `01/02/2026`, `now` and a `timestamptz` without an offset would mean something else. `infinity`, `-infinity`, dates BC and years after 9999 are written by Postgres too, and are fine |
| `extra_float_digits` below 1 | Postgres then rounds what it sends, and nobody can tell from the text. Refused, with the setting to change. Postgres does not report this setting, so it is read together with the rows |
| `bytea_output` | Nothing to do. Postgres reads both forms whatever the setting, and `E''` keeps the backslashes |
| `standard_conforming_strings` off where it is pasted | Nothing to do. Every constant with a backslash is an `E''` |
| `search_path` | `regclass`, `regtype` and the like are written without the schema when it is on the path. Refused for these types |
| `lc_monetary` | A `money` value is written with the signs of its session. Refused for this type, which can be copied as CSV |

## Interfaces

```rust
// POST /api/tabs/{id}/results/{result}/cells
pub struct RowCells { pub row: u64, pub columns: Vec<usize> }
// { "cells": [{ "row": 0, "columns": [1, 4] }, …] } → { "values": [["…", null], …] }, in the order asked

// pg/session.rs
pub async fn cells(&self, result_id: u64, wanted: &[RowCells]) -> Result<Vec<Vec<Option<String>>>, PgFail>;
```

CSV, JSON and `INSERT` use `POST /api/export` with `clipboard`. The text then comes inside of JSON, so that the browser notices when it breaks off, and an `INSERT` has no transaction around it. For `INSERT`, the body also has `table`. A cell `{ "default": true }` becomes `DEFAULT`. `Encoder::row` keeps its signature for the rows of a cursor, which have no such cells.

```ts
// lib/clipboard.ts, in the first page load
copyText(text: string): Promise<void>
// lib/grid/clipboard.ts: the clipboard is asked at once, and gets the text when it is there.
copyLater(text: Promise<string>): Promise<void>
// lib/grid/text.ts
toTsv(rows: (string | null)[][]): string
// lib/grid/copy.ts
type As = "tsv" | "csv" | "json" | "insert";
copy(grid, { as, rows, headers })
// GridTools: copyAs(as: "csv" | "json" | "insert")
```

## Task 1: tab-separated text and the clipboard

- [x] Tests first in `text.test.ts`: empty text is `""`, NULL is empty, the word `NULL` stays, tab, line break and quote are quoted, a name too, and a last line that is empty. Then `toTsv`. A single cell stays without quotes. Commit.
- [x] `clipboard.test.ts`, then `lib/clipboard.ts`: a promise is handed to `ClipboardItem` at once, and where there is none it is waited for. A copy that waits when another begins does not replace it, whichever ends first. A failure reaches the user, also when `execCommand` says no, and leaves the clipboard alone. The old way keeps CR and works in a dialog. Commit.
- [x] End-to-end: the same with the clipboard of a browser, with and without HTTPS.

## Task 2: long values on the server

- [x] `server/tests/paging.rs`, on 15 and 19: several values of several rows, in the order asked, NULL, a row or column that does not exist, a closed result, more than 500, more than 10 MB, and the result can still be paged afterwards. Then `Session::cells`. Commit.

## Task 3: long values in the grid

- [x] End-to-end tests first: a copy of cells with long values is complete, also for whole rows and across pages, and with staged values and new rows. An edit or a new row meanwhile does not change it, a new result ends it. A closed result, 10,001 rows, 501 long values and 11 MB copy nothing and suggest an export. Then `copy.ts`. Commit.

## Task 4: CSV and JSON

- [x] End-to-end: the text is that of the exported file for the same rows, with repeated names, long values and staged values. Then `copy.ts`. Commit.

## Task 5: menu and palette

- [x] "Copy as CSV" and "Copy as JSON" after "Copy row with headers" in the menu of a cell, and in the palette. Look at the menu in both themes. End-to-end with the keyboard only. Commit.

## Task 6: INSERT, when the export branch is merged

- [x] `server/tests/export.rs`: only the statements, `DEFAULT`, a new statement after 500 rows and after 1 MB, no table given.
- [x] Values that Postgres has not read, in a column of each kind (number, boolean, `jsonb`, text, date): a quote, a backslash, a quote after a backslash, CR, LF, CRLF, `\.` and `\!` at the start of a line, `:name`, `;`, `--`, `/*`, `$$`, `1); DROP TABLE t; --`, `1e5`, `0x1F`, an empty text, a zero character. Each stands in one constant on one line: the statement is split by `sql::split` into one, and run on 15 and 19 with `standard_conforming_strings` on and off it writes exactly that text or fails with an error about its type.
- [x] `server/tests/export_back.rs`: every type is copied, run in a session with default settings and gives the same row. The source has each setting of the table above changed by `ALTER ROLE … SET`. What cannot be the same is refused.
- [x] Unit tests for the staged values of date and time columns, ranges and arrays of them included.
- [x] End-to-end: "Copy as INSERT" in a table tab and not for a query, staged values, a new row, a generated column, only generated columns, a read-only table.

## Task 7: finish

- [x] `ARCHITECTURE.md`, `README.md` where it lists what copying does, row 1.2 of the roadmap. All checks, new tests ten times, breakages, the first page load, 10,000 rows copied in a measured time. On this computer, 10,000 rows of 10 columns take about half a second in each format.
- [ ] By hand, because the automatic tests run only in Chromium: copying with and without long values in Firefox and Safari, and pasting into Excel, LibreOffice and Google Sheets.

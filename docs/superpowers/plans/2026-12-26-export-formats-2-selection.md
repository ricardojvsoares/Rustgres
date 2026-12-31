# Export formats, step 2: the selection

**Goal:** Export only the selected cells, in every format, and always know which rows and columns the file has.

**Architecture:** The grid says which stored rows and which columns are selected. The page sends these numbers with the choices, and the server reads the rows from the open result, so none has to be loaded. The panel gets a second choice, "Selection". Only when the result is closed are the cells sent from the browser, as today.

**Tech stack:** as before. No new dependency.

**Spec:** [2026-12-24-export-formats-design.md](../specs/2026-12-24-export-formats-design.md), "Screen", "Which rows and columns" and "Expired and broken exports".

**Starts from:** the page of step 1 and copying (data grid, step 2), merged into this branch. They are not in `main` yet, and go there first.

## What is there already

| Part | Where | In this step |
|---|---|---|
| The selected rectangle | `lib/grid/selection.svelte.ts` | Used as it is |
| Which cells are copied (`selected`), and how new rows shift the others (`cells.lead`) | `lib/grid/copy.ts` | Moves into `Selection`, and both use it |
| Collecting cells in the browser, with staged values, up to 10,000 rows | `lib/grid/copy.ts` | Not used. A copy is what one sees, and a file is what the database has |
| Several long values in one request, `POST …/cells` | `inFull` in `lib/grid/copy.ts` | Not used, and no second way is added. While the result is open, the export that exists reads the rows from the cursor, which gives whole values. Once it is closed, this request cannot read them either |
| Whether Postgres still has the rows | `Result.onServer` | Decides, as in step 1, who has the rows. A selection asks nothing else |
| Opening the panel, and messages about files | `openExportPanel`, `app.fileNotice` | Used as they are |
| Key, download and end of an export | `pg/exports.rs`, `lib/export.ts` | Get the selection, and nothing else changes |
| Rows that only the browser holds, `POST /api/export` | `http/tabs.rs` | Used as it is, with fewer rows and columns |

## Cases that would hurt a user

| Case | What happens |
|---|---|
| The selection reaches over rows that are not loaded. The browser keeps 20,000 rows at most, and a jump with the scroll bar skips others | The server reads them. Nothing is loaded into the browser, and there is no limit of 10,000 rows |
| New rows are in the selection. They stand above the others and shift their numbers | They are left out, and the panel says how many. The numbers that are sent count from the first stored row |
| Only new rows are selected, as right after "Add row" | Refused in the panel: "The selected rows are not in the database yet. Apply them first." |
| Staged values and deletions in the selection | The file has what the database has, so a row marked as deleted is in it. The panel counts the changed rows of the selection, not those of the whole table, and only when a selected column has changed or the row is marked as deleted |
| Staged changes of rows that have left the browser's memory | Nobody can tell whether they are in the selection. The panel then says it without a number |
| The result is closed, and every selected cell is here in full | The cells are sent from the browser. The file is the same, so the panel does not ask |
| The result is closed, and a selected row is missing | Refused, with "All rows" as the way on. The selection is never applied to rows that were read again: the tenth row can be another one by then |
| The result is closed, and only the start of a selected long value is here | A warning says how many values would be cut off, and the button says "Export anyway". Values outside the selection do not count |
| Columns stand in another order than in the table, or are hidden (data grid, step 6) | The order on the screen counts, and hidden columns are not in the file. The server takes any order, so step 6 changes only `Selection` |
| A script of some columns | It names just these. The panel says that the other columns get their defaults, and that the script fails where one needs a value |
| Only columns that Postgres generates, as a script | Refused. The message speaks of the chosen columns, not of the table |
| A column that a script may not have, such as `money`, is outside of the selection | The script is allowed. The checks look only at the selected columns |
| Postgres gives fewer rows than were selected | The export fails and says so. A shorter file would look whole |
| Stop while Postgres goes to a row far down | It stops. That way can take as long as reading all rows before |

## Decisions

- **"Export…" starts with "All rows",** also when several cells are selected, because the grid always has a selection, and a file that lacks rows does not show it. "Export selection…" in the menu of a cell and in the palette opens the same panel with "Selection" chosen. The choice is not remembered.
- **Two choices, not three.** A click on a row number selects whole rows, and `Home`, then `Shift+End`, does it with the keyboard. The panel shows the size, such as "Selection: 30 rows, 3 of 8 columns", so that one sees when columns are missing. Copying has a third entry, "Copy row", because it has no panel that could show this.
- **The file is called `orders-selection.csv`.** With the name of the whole table, a part could be taken for all of it later. Numbers of rows would mean nothing after the next change. The table in a script stays `orders`.
- **Repeated names are numbered within the selection,** as in a copy. The second `id` of a result is `id` when it is selected alone.
- **The note about the row limit is left out** for a selection, which never reaches past it.
- **"Export CSV" and "Export JSON"** in the palette go on exporting all rows, without the panel.
- **The messages of a copy that is too large** say "or export the selection", because now that is possible. The server says it too, where it refuses more than 10 MB of long values. "Copy rows" copies whole rows, but a file has only the selected columns, so its messages say to select all columns first.
- **Nothing that decides about the file can be changed while the panel works.** Otherwise a choice made while the rows are read again would be dropped without a word, or the file would not be what the panel shows. The fields keep the focus, and "Cancel" works.

## Interfaces

```rust
// pg/exports.rs
/// Some rows and columns of a result, counted from 0. The columns are in the order of the file.
pub struct Part { pub first: u64, pub rows: u64, pub columns: Vec<usize> }
pub struct Order { pub result_id: u64, pub name: String, pub choices: Choices, pub part: Option<Part> }
```

`POST …/exports` takes `"part": { "first": 120, "rows": 30, "columns": [2, 0] }`. Without it, the file has everything. A server of step 1 refuses the unknown field, so it never sends more than was asked for. Refused as well: no rows or columns, a column twice or one that the result does not have (such as the hidden `xmin` of a table), and rows past 2,147,483,647, the highest that a cursor can go to.

```ts
// lib/grid/selection.svelte.ts
/** The columns of the selection as they stand on the screen, or all of them. */
places(whole?: boolean): number[];
// The same in GridTools: what is selected now, or nothing in an empty grid
selected(): Selected | undefined;
interface Selected { first: number; rows: number; added: number; columns: number[] }

// lib/table.svelte.ts. `sure` is false when a change could not be found.
changesIn(result: Result, part: Selected): { rows: number; sure: boolean };

// lib/export.ts
prepare(tab, result, choice, { part, signal }): Promise<() => Promise<void>>;
incomplete(result, part?): { text: string; rows: number; again: boolean } | null;
// lib/app.svelte.ts
exportPanel: null | { tab: Tab; result: Result; format?: Format; selection?: boolean; part?: Selected };
```

`openExportPanel` takes the selection once, at the press, and `selection` says that the panel starts with it. After "Read again and export" there is none, but only "All rows" leads there.

## Review focus

- One row too many or too few: the first and the last selected row, with and without new rows above (1, 2).
- Only the selected columns count in the notes, the refusals and the script (3, 4).
- A query whose values change each time they are read, such as `random()` (1). The server is guarded already: `Session::declare` looks for volatile functions, operators and casts in the plan of each query, and has Postgres keep the rows when it finds one. So a part is what the page showed, and a test holds that.

## A limit that stays

A function that is declared stable but calls a volatile one looks stable, and a plan does not show every cast that Postgres adds by itself. The rows of such a query are not kept. When the cursor goes back, Postgres works them out again, and a file can then differ from the screen without a word. This is so for pages and whole exports too, the README says it under "Good to know", and this step does not change it.

A plan that cannot be read does not lead there. When `EXPLAIN` fails, no cursor is opened: the query fails with that error, or, when Postgres says that it does not support this, runs without a cursor. Then the browser holds the rows, and an export writes those.

## Tasks

Tests come first in each task, and each ends with a commit.

- [x] **1. The server** (`pg/exports.rs`, `pg/session.rs`, `http/tabs.rs`; `tests/export.rs`, `tests/export_back.rs`). On 15 and 19: the first, the last and middle rows; more rows than one `FETCH` takes; a part that begins before the place where the cursor stands; columns in another order; repeated names; each refusal above; fewer rows than asked for; Stop during the way to a row far down; inside a transaction of the user; the open result can still be paged afterwards. A part of each format is the same as those rows and columns of the whole file. An exported part of `select random()` with rows far apart equals what the page showed.
- [x] **2. What is selected** (`selection.svelte.ts`, `copy.ts`, `state.svelte.ts`, `table.svelte.ts`). First move the code out of `copy.ts`, with the tests of copying unchanged. Then `changesIn`: changes inside and outside the selection, in a column that is not selected, a deletion, and a row that is not here any more.
- [x] **3. The request** (`lib/export.ts`, `export-notes.ts` and their tests). The part, the name of the file, and a closed result: everything here, a row missing in the middle, a long value inside and outside the selection. When the server says only then that the result is closed, the same rules hold.
- [x] **4. The panel** (`ExportPanel.svelte`, `menu.ts`, `commands.ts`; `e2e/export.spec.ts`). Radio buttons "All rows" and "Selection". With the keyboard only: select, open the menu, export, and the focus is in the grid again. A selection over 20,000 rows of which the middle is not loaded; new and changed rows; only a new row; a result that has expired; a script of two columns that is run again.
- [x] **5. Accessibility** (`e2e/a11y.spec.ts`): the panel with a selection, and with one that is refused, in both themes.
- [x] **6. Documents:** `README.md`, `docs/ARCHITECTURE.md`, and the design where a decision above adds to it.
- [x] **7. Checks:** all of them, new tests ten times, the first load, and an export of the last 1,000 of 1,000,000 rows in a measured time and memory (0.12 s, and 22 MB at most, with an unoptimized build). Break each rule above on purpose, and see a test notice it.

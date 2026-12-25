# Data grid, step 1: modules

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make room for the seven steps that follow, and take the grid out of the first page load. Nobody notices a change, apart from one more file two seconds after the workspace is open.

**Architecture:** What a grid knows and does moves from `Grid.svelte` into small modules in `lib/grid/`, put together by one `GridState`. The component only draws and passes events on. `tabs.svelte.ts` is split into the list of tabs, one tab, one result, and exporting. `LazyGrid.svelte` downloads the grid on its own.

**Tech stack:** Svelte 5.

**Spec:** [2026-12-24-data-grid-design.md](../specs/2026-12-24-data-grid-design.md)

## Global constraints

- No change in behaviour, and no new dependency. The known defects of undo, widths and the active cell stay until their own steps.
- Nothing of the later steps is built, not even an empty place for it.
- Each commit builds and passes the checks by itself. Comments move with their code.
- Scrolling, holding a key and wide results are measured before and after.

## Review focus

- An action that waits for rows while its tab is left or its result replaced. The grid reads `tab` and `result` each time it needs them, as the component did, and never keeps a copy (2).
- A button that needs the grid is disabled until it was downloaded. Keeping what is pressed and doing it later was tried, and acted on rows the user no longer looked at (3).
- The grid is downloaded two seconds after the workspace is open, so that this is hardly ever seen, but not on the login and connection screens (3).
- A grid that arrives late leaves the focus where the user put it (3).
- One root element in every state of `LazyGrid`, or the bar with the pages jumps (3).
- A grid that is already downloaded has to be drawn at once, not a moment later, or the focus and the buttons miss it (3).

## Modules

| File | Responsibility | What plugs in later |
|---|---|---|
| `lib/result.svelte.ts` | One statement's rows, their pages, and what a tab remembers about its grid | Order, hidden and pinned columns beside `widths` (6) |
| `lib/tab.svelte.ts` | One tab: its text, running, sorting, cancelling | "Stop" while changes are applied (3) |
| `lib/tabs.svelte.ts` | The list of tabs, and saving them when the page closes | |
| `lib/export.ts` | Saving a result as a file | More export formats, without touching the grid |
| `lib/grid/state.svelte.ts` | `GridState`: puts the parts together, goes to rows, gives buttons and commands their `GridTools` | A tool for each new command |
| `lib/grid/cells.svelte.ts` | What a cell holds: stored, staged, in full. Loads rows for an action | Pasting and copying long values (2, 3), the key of a row (8) |
| `lib/grid/columns.svelte.ts` | How wide columns are and where they stand | The display layer: it turns a place on screen into a position in the data (6) |
| `lib/grid/viewport.svelte.ts` | Which rows and columns are in view, and scrolling | Pinned columns (6) |
| `lib/grid/selection.svelte.ts` | The cursor and the selected cells | The cursor after an undo or an apply (5, 6) |
| `lib/grid/editing.svelte.ts` | Every change to cells and rows, and the open editor | Paste, fill, duplicate, set all (3, 4), undo and redo (5) |
| `lib/grid/copy.ts` | The selection as text on the clipboard | CSV, JSON and `INSERT` (2) |
| `lib/grid/sort.ts` | Sorting by a column, of a query and of a table | The menu of a heading (6) |
| `lib/grid/keys.ts`, `lib/grid/menu.ts` | Which key and which entry does what | New keys and entries |
| `components/Grid.svelte` | Draws the visible rows | |
| `components/GridHead.svelte` | Draws the headings, and resizes | Menu, dragging and fitting (6) |
| `components/CellEditor.svelte` | Unchanged | An editor for each type (7) |
| `components/LazyGrid.svelte` | Downloads the grid, says so when that fails, and tells the buttons whether it is there | |

`lib/table.svelte.ts` keeps the staged changes and is not changed. `Editing` is the only one that calls it to change them, so step 3 can stage an action as one operation, and step 5 can record it, without looking anywhere else.

Until step 6, the number of a column on screen is its position in the data. Everything that reads or writes a value goes through `Cells`, `Editing` or `copy.ts`, and everything that draws or moves goes through `Columns`, `Viewport` or `Selection`. The translation belongs between the two.

## Task 1: tests of what the grid does

- [x] `grid-behaviour.spec.ts`: whatever moves and had no test. It passes on the old code, and is committed first.

## Task 2: the modules

- [x] `export.ts`, `result.svelte.ts` and `tab.svelte.ts`. `split` and `statementAt` go to `run.svelte.ts`, which alone uses them.
- [x] `cells`, `columns` and `viewport`, then `selection`, `editing`, `copy`, `sort`, `keys` and `menu`, then `GridHead.svelte`.

## Task 3: loading on demand

- [x] `LazyGrid.svelte` in `Results.svelte` and `TableView.svelte`.
- [x] Tests in `loading.spec.ts`: a failed download says so and can be tried again; the pages stay in place; "Edit data" gets the focus once the grid is there; the next result needs no download.

## Task 4: proof

- [x] All checks, the new tests ten times, breakages in moved code, the first page load and the speed before and after.
- [x] `ARCHITECTURE.md` and `ROADMAP.md`.

| Measured on 2026-12-24 | Before | After |
|---|---|---|
| First page load: page, script, styles, two fonts | 273.3 KB | 267.9 KB |
| The grid, two seconds after the workspace is open | | 8.7 KB |
| 300 times `ArrowDown`, work of the page | 1.53 s | 1.50 s |
| 300 frames through 100,000 rows | 2.77 s | 2.75 s |
| 1,600 columns: 200 times `ArrowRight` | 1.38 s | 1.37 s |

The saving is small, because the grid is small. Later steps add to the part that is loaded later.

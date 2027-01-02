# Data grid, step 3: pasting

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Cells copied here, in a spreadsheet or in an editor can be pasted into a table. Either all of a paste is staged, or nothing, and whatever is left out is named. Applying many changes can be stopped, and never claims to know an end that it does not know.

**Architecture:** The browser turns the text into cells, checks every limit, and stages the paste as one operation on immutable data. The server still writes one statement for each row. `apply` learns to stop and to tell "failed" from "nobody knows".

**Tech stack:** as before. No new dependency.

**Spec:** [2026-12-24-data-grid-design.md](../specs/2026-12-24-data-grid-design.md), "Pasting", "Limits" and step 3.

## The cut

One pull request would mix the server, the review, staging and the clipboard. Three can each be read alone, in this order:

| Branch | What | Why there |
|---|---|---|
| `fix/grid-focus`, from `main` | The old faults with the focus, and Ctrl+End after leaving | Not part of pasting, but `Ctrl+V` goes to where the focus is. Task 1 |
| `feature/data-grid-3a-apply` | "Stop", the unknown end, the size of a request, the review in parts, the buttons that do nothing | Useful without pasting, and pasting makes large reviews. Tasks 2 to 5 |
| `feature/data-grid-3b-paste` | Staging as one operation, reading the text, pasting | Tasks 6 to 9 |

## Global constraints

- Nothing of fill, duplicate, "set all", undo as steps, or hidden columns is built. "Set NULL" keeps refusing read-only columns until step 4.
- A check that fails leaves the staged changes, the selection and the review as they were.
- The toolbar gets no new button. The first page load does not grow, except for the few lines in `Table` and `Tab`.
- In the grid, read the tab and the result again after every wait.

## Review focus

- Waiting for rows while the table is read again, a new row is added, the tab is left or a second paste comes (8).
- `Stop` in the moment between two statements, and during `COMMIT` (2).
- Everything that can drop staged changes without asking (3).
- Text that only looks quoted, and the time it takes to read it (7).

## Measured

On this computer, in Node 26 with the same data structures and no page around them, best of five:

| | Time |
|---|---|
| Today, each cell copies the map: 1,000, 5,000 and 20,000 cells | 4, 153 and 1,526 ms, so it grows with the square |
| One operation: 10,000 × 10, 1,000 × 100 and 63 × 1,599 cells | 18, 17 and 23 ms |
| The same again over cells that are staged already | 21, 34 and 57 ms |
| One more cell when 100,000 rows are staged | 16 ms |
| What 100 steps of undo for 10,000 rows each would hold | 38 MB |

In Chromium 161 on Windows, on an empty page: 10,000 statements take 314 ms to draw, 200 take 17 ms, and one of 4 MB takes 351 ms. A paste goes to the grid when it has the focus, although its text cannot be selected. The clipboard turned LF and a lone CR into CRLF.

Not known until tried by hand: where Firefox and Safari send the event, and whether Excel puts quotes around a cell that contains only a quote.

## Decisions: reading the text

- **Line breaks first.** CRLF and CR become LF everywhere, because the clipboard of Windows does not keep them apart. Then one LF at the end is dropped. Excel and our own copies of columns that end with NULL have one, Google Sheets has none.
- **What then has no tab and no LF is one value, taken literally,** quotes included. This also covers a single cell of Excel, which ends with CRLF.
- **A field is quoted only if all of it is:** it starts with a quote, inner quotes are doubled, and after the closing quote comes a tab, an LF or the end. Everything else is literal up to the next tab or LF: `5"`, `"a" b`, `"never closed`.
- **The reading takes one pass.** A quote that is never closed is looked for only once, or many of them would take quadratic time.
- **An empty field is NULL, and `""` is an empty text.** An empty line between others is one empty field, as the design says, so it stages NULL in the first column. A text that is only a line break is one empty field too: a spreadsheet gives that for one empty cell.
- **An empty clipboard, or one with only a picture, changes nothing** and says so. So a copied lone NULL cannot be pasted, and the message names "Set NULL".
- **The event is heard on the document,** and counts only while the grid itself has the focus. The text field of an open cell, the filter and dialogs keep the paste of the browser.
- **Whoever goes on while a paste waits stays there.** The pasted cells are selected only if nothing else was selected since the paste was asked for, even when that was the same cell again. Otherwise the next key would change what was pasted. When new rows are added above, the selection moves with its rows. "Delete row" does the same.
- **The new rows must be the same ones,** not only as many. Their ids are compared, so a paste never goes into another new row than the one that was selected.
- **A text of more than 100,000 rows** is refused without being read to its end, because reading 4 million line breaks takes 800 MB for a moment.
- **The menu entry "Paste"** reads the clipboard at once, because browsers allow it only right after a click. Without HTTPS, without permission or in a browser that cannot do it, the message says to press `Ctrl+V`. In an empty table there is no cell menu, so `Ctrl+K` has the entry too.

### Our own copy

`copy.ts` keeps the cells and the text of the last tab-separated copy, once the clipboard has taken it. When the pasted text is the same, with line breaks made equal on both sides, the cells are pasted. This matters for CR inside values, and for a lone value with a tab or a line break, which would otherwise become several cells.

| What happened since the copy | Then |
|---|---|
| Another tab of Rustgres in this page, another table or connection | The cells are used |
| Anything else was copied or cut in this page | Forgotten: `copyText` and the browser's `copy` and `cut` events say so |
| Another copy failed, or gave way to a newer one | It is not remembered. The clipboard and the memory stay as they were |
| Copied in another program or browser tab, another text | The texts differ, so the text counts |
| Copied there, the same text | The cells are used. This can only be noticed by the text. For several cells it makes no difference beyond CR and LF |
| The page was loaded again, or the copy was larger than one paste | There is no memory, so the text counts |

## Decisions: where it goes

The target is the selection when the event comes. The rows are loaded, then everything is checked, then all is staged at once.

| Case | What happens |
|---|---|
| Not editable | The reason is shown, as for "Edit data" |
| One value | It fills the selection, over new and stored rows |
| Several values, from a stored row | They go down over stored rows, once, however large the selection is. The width is that of the longest line |
| From a new row | They go down over the new rows. Lines that are left become new rows below them, above the stored ones |
| No rows, also because of the filter | Each line is a new row, from the first column. One value is one new row |
| Rows that are not loaded, the end not known | The run is waited for, then the pages that are needed are loaded. If the end comes too early, nothing is pasted. "Stop" ends the loading, and nothing is pasted |
| It does not fit | "12 rows and 3 columns do not fit here: 5 rows and 3 columns are left. Nothing was pasted. For new rows, choose Add row and paste there." |
| A column that Postgres fills in | Left out, and named. If no other is left, nothing is pasted |
| A row marked as deleted | Left out, and counted |
| NULL into a NOT NULL column | New row: the cell is "default" again, also when it had a value. Stored row: NULL is staged, and Postgres refuses it, as with "Set NULL" |
| The value that the database has | No change is staged, and one that was there goes away |
| The rows are read again meanwhile, a new row was added, the tab was left | "Nothing was pasted, because the rows changed meanwhile." |
| One of the cells was changed meanwhile | "Nothing was pasted, because you changed one of these cells meanwhile." |
| A second paste while one waits | It waits for the first, so the later one wins |
| A filter or sort that does not fit the new values | Staged rows stay where they are until they are applied. After that the filter counts. If rows were added or changed while a filter is on, a message says that it may hide some of them |

Afterwards the pasted cells are selected and the grid has the focus. The number of cells is announced for screen readers. A visible message comes only when something was left out, one for all reasons.

## Decisions: limits

All are checked before anything is staged, in this order, and each message gives the size, the limit and the way out.

1. The text has at most 4 million characters. This comes before reading it. Characters are counted and not bytes, as for a copy.
2. At most 10,000 rows and 100,000 cells are written. For one value, that is the selection.
3. At most 4 million characters are written. One value of 1,000 characters in 100,000 cells would otherwise make a request of 100 MB.
4. The rows are loaded and it fits.

The request for a review is measured in bytes before it is sent, because a server that refuses a body that is too large often breaks the connection, and the browser then cannot say why. Beyond 16 MB the changes stay and the message gives both sizes.

**`apply` no longer sends the statements back.** Today its request holds the changes and all of their SQL, so changes that could be reviewed can be too large to apply. The preview returns a SHA-256 of the statements with them, and `apply` sends that. Its request is larger by the digest, so the server lets it have a little more than the preview. Each statement goes in with its length, so that two different lists never give the same input. The server writes the statements again and compares, as today. `sha2` is there already. A second digest stands for the server, port, database and user, and for the SSH server on the way: the connection may have been changed since the review, and new rows would be written in the other place. After another review, changes to rows would be written there too if it is a copy of the database, because a copy has the same `xmin`. So the review names the database, the server, the user and the connection.

## Decisions: staging

`lib/staging.ts` has no runes and imports nothing of the page, so unit tests can load it.

```ts
export interface Staged {
  readonly inserts: readonly Insert[];                 // in the order shown
  readonly rows: ReadonlyMap<string, RowChange>;       // by primary key
}
/** What an action makes of the rows it touches. `undefined`: the row has no change any more. */
export interface Patch {
  rows: ReadonlyMap<string, RowChange | undefined>;
  inserts?: readonly Insert[];
}
export function replace(staged: Staged, patch: Patch): Staged;   // the only place that copies the map
export function written(before: RowChange | undefined, row: StoredRow, values: Values): RowChange | undefined;
```

- Every change goes through `Table.stage(patch)`: a typed value, "Set NULL", a new row, a deletion, undo and a paste. It copies once and draws once.
- `Staged` and what it holds are never changed in place.
- **A cell that is edited stays the same cell.** Rows are counted from the top, new rows first. "Delete row" and "Set NULL" can wait for rows, and the user can begin to edit a cell meanwhile. When new rows above it then go away, the open field belongs to another row, and what is typed is staged there. This was found by reading the code and is not seen yet, so the test comes first. An action that waited changes nothing while a cell is edited, and says so. It does nothing under an open review either, since step 3a. A paste follows the same rules. A long value that is read to be edited does not open its cell once the rows have moved.
- **Undo can build on it.** The patch that takes an action back is what `staged` holds for the same keys before `replace`, and the old `inserts`. Applying that gives the patch for redo in the same way. It holds references, not copies. Step 3 does not build it, because nothing would use it yet.

## Decisions: what happens while an action waits

Rows or a value can take a while, and the user goes on meanwhile. Four rules hold for every action:

1. **It acts where it was asked for,** on the rows and columns that were selected then.
2. **It ends with its grid.** Another grid shows the rows after a review, after another tab and after reading again, also when it is the same result. Its cursor and its editor are its own.
3. **It never overwrites what the user did later.** What was written since counts, also when the value was the same before. All or nothing stays: one such cell among those it would write, and it changes nothing. The same holds between two actions that wait: the later one wins.
4. **It leaves the selection to who went on.** When rows above go away or are added, the selection stays on its rows.

"Rows" stands for "…, because the rows changed meanwhile.", "left" for "…, because you left these rows meanwhile.", "review" for "…, because the review was opened meanwhile.", "cells" for "…, because you changed one of these cells meanwhile.", "edited" for "…, because a cell is being edited." After each of these nothing was done. "Quiet" means that nothing is done and nothing is said. The columns "Write", "Duplicate" and "Jump" are complete with step 4: "Write" is a paste, "Set NULL", "Set all" and "Fill down", "Jump" is "Go to row" and "Go to end".

| Meanwhile | Copy | Write | Duplicate | Delete row | Opening a cell | View value | Jump |
|---|---|---|---|---|---|---|---|
| Something else is selected | done | done | done | done | quiet | done | quiet |
| A cell is being typed in | done, without it | edited | edited | edited | quiet | done | quiet |
| One of its cells was typed in, set to NULL or taken back | done, without it | cells | cells | cells | quiet | done | done |
| Another cell of these rows was changed | done | done | cells, as it copies whole rows | cells | done | done | done |
| A cell of another row was changed | done | done | done | done | done | done | done |
| One of its rows was deleted, also after typing in it | done, with it | done, left out and counted. As the row that is filled down: cells | cells | done | quiet | done | done |
| A new row was added or taken away, or one took the place of another | rows | rows | rows | rows | quiet | done | done |
| Read again, sorted, filtered, run again | rows | rows | rows | rows | quiet | quiet | quiet |
| Another tab, another result of the query or "Details", whether the user came back or not | left | left | left | left | quiet | quiet | quiet |
| The review was opened | review | review | review | review | quiet | quiet | quiet |
| The review was opened and left again | left | left | left | left | quiet | quiet | quiet |
| The tab was closed, or the user logged out | "…, because the tab was closed." | the same | the same | quiet | quiet | quiet | quiet |
| A change that was asked for before it comes first | done, without it | done, and wins | done, with it | done | quiet | done | done |
| The same is asked for once more | the newer one | both, one after the other | both | both | the first to come | the newer one | the newer one |

- `lib/grid/waiting.test.ts` has a test for each of these cells, the last two rows by examples. Whoever adds an action adds a column there and here.
- "Delete row" takes away everything that is staged in its rows, so each column of them counts. Typed values in new rows would be gone without a trace.
- A copy takes the staged values of the moment of the press. So changes do not stop it, and rows that move do.
- A paste whose clipboard is read only after its tab was closed is quiet as well: there is nothing to tell any more.
- **The export of a selection** does not wait for rows. The panel gets the numbers of the rows and columns at the press, and the server reads them. New rows are not among them. If the user went on while the panel was loaded, it does not open and a message says so (`export.test.ts`).

**The check comes right before the act.** Rows can arrive for two actions at once. Each looks whether its rows are still in their places once it has them, and then the first one takes new rows away. So the second one has to look again, with no wait in between. A random mix of actions, typing and undo found this. It is the last test of the file: whatever order the answers come in, the result must be as if each action had been done at once, or not at all.

How it is done: `Cells.stay()` tells whether the grid is still there, `Cells.watch()` whether its rows are still in their places as well. `Table.noteLater()` gives an action a list of the cells that are written from then on. Every change goes through `Table.stage`, which adds to the lists of all actions that wait, except those that were asked for after the one that writes and write themselves. An action that only reads, such as opening a cell, is told of every change.

## Decisions: applying

```rust
pub enum ApplyFail {
    Conflict { index: usize },
    /// Nothing was applied. `index` only when Postgres refused that statement: not for `BEGIN`,
    /// `COMMIT`, a stop or a lost connection, which are nobody's fault.
    Error { index: Option<usize>, error: Box<PgFail> },
    /// The connection was lost during `COMMIT`.
    Unknown { error: Box<PgFail> },
}
```

- **`fix/late-stop` changes how a session sends statements,** so that a late request to stop cannot reach the next one. It is written at the same time. `apply` uses `stop_when` and `roll_back` as they are, and nothing else in `session.rs` is touched. After that branch, `apply` has to send through `client()` and wait for `ready()` first. The compiler asks for the former, and the branch does the latter already.
- **"Stop" uses the route that stops queries.** `apply` runs inside `stop_when`, and looks for the stop before each statement and before `COMMIT`. Today a stop that comes between two statements is lost, also when the tab is closed: the rest is then applied. After a stop everything is rolled back, the review stays, and it says "Stopped. Nothing was applied."
- **A stop during `COMMIT`** ends it only while Postgres still checks deferred constraints. If Postgres has saved, the changes are applied and the page says so. The answer to `COMMIT` counts, never the wish to stop.
- **The connection is lost before `COMMIT`:** Postgres rolls back, so this stays an ordinary failure.
- **Lost during `COMMIT`:** `Unknown`. "The connection was lost while Postgres was saving, so the changes may be in the table or not." The changes stay staged. "Reload rows" is then the main button and has the focus, so that `Enter` does not apply twice, and it asks before it drops them. "Back to rows" and another review must not hide this, so the bar that an import uses says it above the rows too, until they are read again. When only new rows are staged, it adds: "Look into the table before you apply again. Otherwise the new rows could be there twice." With any changed or deleted row of that attempt, applying again is safe: the version of that row differs, and nothing is applied. When the user has taken those back meanwhile, it is not, so the message looks at what is staged now. Every attempt with an unknown end counts until the rows are read again, because any of them may be the one that was saved. A later refusal is shown beside this, not instead of it.
- **Rustgres itself does not answer,** or a proxy gives up after a minute while the server goes on: this is unknown as well. The rule of imports for this, `isOpen`, moves to `api.ts`: only a refusal in the words of Rustgres is certain, and not when it speaks of a mistake of its own. So is 413, because such a request has not arrived. Only 204 counts as success.
- **A refused `COMMIT` marks no statement.** Today the last one is marked, although a deferred constraint may concern any of them.
- **While applying,** the status bar says "Applying…" with "Stop", and `Esc` stops. "Back to rows" is disabled, because what is changed there meanwhile would be dropped without a word when the rows are read again. Closing the tab, reading again and logging out ask first, and say that applying is stopped. So does deleting the connection. The page then waits for the end before it goes on: a session that is closed before `apply` has reached it would be opened anew, and everything applied. If the changes were saved in spite of that, or nobody knows, a message says so, because the review is gone. When no answer comes for 5 seconds, the user goes on, and the end counts as unknown for now. The page asks to stop for as long as the request is open: changes can still be on their way, and would be applied once they arrive. Only then the server forgets the tab, and a late end corrects the message. Logging out first saves the texts, then stops applying, gives up requests that are still open, and drops the tabs only once it has worked. All ends share one message, `Farewell` in `lib/farewell.ts`.
- **A stop that comes too late** is said as well: "The changes were applied before they could be stopped."
- **"Reconnect" in a review** today reads the rows again and drops every change without asking. It is not offered there: "Apply" connects again by itself.

- **The focus after a failure.** Today "Apply" is disabled while it waits and loses the focus, and after a failure nothing has it. It goes back to "Apply", unless the user went on elsewhere. A key that is still held does not press it again. It must not press "Apply" either when it was "Review" that it opened: holding `Enter` there applied what nobody had read, as a test showed.

- **A review that arrives late** does not open when the changes are not the same any more, when another one was asked for, when the tab is closed, while a cell is edited, or while the user types in a field beside the grid. If changes are left, a message says why nothing opened. When the user has clicked or pressed a key since, it opens, but "Apply" does not get the focus. The other way round, "Delete row" and "Set NULL" that waited for rows change nothing once the review is open, because they would not be in it.

**The review in parts.** 200 statements at a time, with "Previous" and "Next", and "201 to 400 of 10,000". The heading counts deleted, changed and new rows. The part with the failed statement opens by itself. A statement of more than 20,000 characters shows its start and a button for the rest. Everything can still be read before it is applied.

## Decisions: buttons that do nothing

- "Add row", "Delete row" and "Set NULL" are disabled while the page has no grid for them: while a table is read again and after a filter that failed. The palette does this already.
- "Delete row" and "Set NULL" also do nothing in a table without rows. They are disabled there, in the palette too.
- Reading again is mostly over at once. The buttons do nothing from the start, but turn grey only after 0.3 s, so they do not flicker with each sort. They keep the focus, which a button that is really disabled would lose.

## Decisions: old faults

These go into `fix/grid-focus`. `fix/focus-more` has the buttons for pages and switching tabs, and tasks 3 and 6 have the last two. None is left for v0.3.0:

| Fault | Reason and fix |
|---|---|
| `Esc` in the text field of a cell loses the focus | The field still has the focus when this is decided. `Esc` gives it to the grid |
| Clicking "Filter rows" while editing puts the focus into the grid | While a field loses the focus, the page has none. The event says where it goes (`relatedTarget`), and that counts |
| "Cannot read properties of null (reading 'scrollLeft')" when the tab is left while Ctrl+End counts | `goTo` and `goToEnd` go on in a grid that is gone. They end there, and so does everything else that waits and then moves |
| Reading again and sorting with the keyboard lose the focus | The grid is replaced by "Loading…". If it had the focus, the new one gets it, unless the user went on elsewhere. "Edit data" does this already |

## Task 1: `fix/grid-focus`

- [x] End-to-end for each of the four, first seen failing, then the fix. `Ctrl+C` works at once afterwards. A click into the filter keeps what was typed in the cell. One commit for each.

## Task 2: apply can be stopped

- [x] `server/tests/edit.rs`, on 15 and 19: a stop while a statement waits for a lock, between two statements, during a deferred constraint, and after `COMMIT`. A tab that is closed while applying. Nothing is written, no transaction is left open, and the session can be used.
- [x] A connection that ends before `COMMIT` is an ordinary failure. One that ends during `COMMIT` is unknown, once with the rows saved and once without. For this `tests/apply.rs` has a stand-in server of its own, which can lose a request to stop and cut the connection at `COMMIT`. That of `cancel.rs` belongs to `fix/late-stop` for now. Then `Session::apply`, and the route. Commit.

## Task 3: applying in the page

- [x] End-to-end: "Stop" by button and `Esc`, "Back to rows", closing the tab, reading again, a lost `COMMIT`, a proxy that answers 504, "Reconnect". The changes are still there each time. After a refused statement, a conflict and a lost connection, "Apply" has the focus again, and `Enter` applies once. Only new rows, and new rows with a changed one. Commit.

## Task 4: size of the request, review in parts

- [x] Server: the digest, a changed digest is refused, and changes just below 16 MB can be reviewed and applied.
- [x] End-to-end: 10,000 changes, the failed statement in the 40th part, a statement of 1 MB, changes beyond 16 MB, by keyboard only, and the accessibility checks. Look at it in both themes. Commit.

## Task 5: buttons

- [x] End-to-end: while a table is read again, after a filter that failed, in an empty table, in the toolbar and the palette. Commit.

## Task 6: staging as one operation

- [x] `staging.test.ts` first: a value equal to the stored one, over a deletion, new rows, a patch with nothing in it, the old `Staged` stays as it was, and a patch made from the state before brings that state back.
- [x] 100,000 cells take less than two seconds in the test, also on a slow computer, as 10,000 × 10 and as 63 × 1,599. Then `Table` goes through it, with the present end-to-end tests unchanged. Commit.

- [x] `editing.test.ts`: "Delete row" and "Set NULL" while a cell is opened, and a long value that arrives after the rows have moved. This needs no browser, because `GridState` and `Table` work in Node.
- [x] End-to-end: "Delete row" for new rows and rows that are still loading, while a cell below them is opened and typed into. What is typed is staged in that cell or nowhere. Commit.

## Task 7: reading the text

- [x] `tsv.test.ts`: the rules above, the texts that Excel, LibreOffice and Google Sheets give, `fromTsv(toTsv(cells))` for many odd cells, and 4 MB of quotes that are never closed in less than a second. Commit.
- [x] `copy.ts` remembers the cells once the clipboard has taken the text. A test for each line of the table of our own copy. Commit.

## Task 8: pasting

- [x] End-to-end for each line of the table "where it goes", each limit at its last allowed value and one beyond, a paste into the text field of a cell, into the filter and into a query's result. After each refusal, the staged changes are as before.
- [x] On 15 and 19: every type is copied and pasted into another table, applied, and the rows are equal, with NULL, empty text, long values, CR and CRLF. Commit.
- [x] Menu and palette, with and without HTTPS and permission. Commit.

## Task 9: finish

- [x] Break each check on purpose and see a test fail.
- [ ] The list for trying by hand: Excel, LibreOffice and Google Sheets in both directions, with a cell that has a quote, a line break or nothing. `Ctrl+V` and "Paste" in Firefox and Safari. 10,000 rows over a slow connection, with "Stop".
- [x] Settings lists `Ctrl+V`. `ARCHITECTURE.md`, `README.md` where it lists what the grid can do, row 1.2 of the roadmap. All checks, new tests ten times, the first page load.

## Later

- A progress such as "1,200 of 10,000" while applying. It would also keep proxies from giving up, but `apply` would have to answer in a stream.
- Step 5 needs "undo" for a whole paste before anything of this is released. Until then a paste can only be taken back cell by cell, or by reading the rows again.

# Data grid, step 4: fill, duplicate and set all

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Step 4 of the [data grid design](../specs/2026-12-24-data-grid-design.md): copy the top row of a selection down, write one value to all selected cells, and add rows with the values of others.

**Architecture:** Almost only the page changes. Step 3 brought everything these actions need: limits, loading what is missing, "Stop", the checks after a wait, and `Table.write`, which stages any number of cells as one operation. That part of `grid/paste.ts` moves to `grid/action.ts`, and pasting becomes one of its users. "Set NULL" becomes another, because the design wants the same rules for it.

**Branch:** `feature/data-grid-4-fill`, from `feature/data-grid-3b-paste`. Released only together with step 5, because undo still knows single cells and rows.

## Global constraints

- Everything is staged with one `Table.write`, or nothing is. Then step 5 can take it back as one step.
- Nothing is guessed. What is left out is said, once for all reasons.
- No new dependency, no new button in the toolbar. The server only tells which columns Postgres makes anew.
- The first page load stays under 300 KB. The grid is not in it.

## Decisions: what each action does

| Action | How | Then |
|---|---|---|
| Fill down | `Ctrl+D`, the menu of a cell, the palette | The selection stays |
| Set all selected cells | `Ctrl+Enter` in the editor of a cell. Or the menu or the palette, which open that editor so that `Enter` writes to all | The selection stays, and the grid has the focus |
| Set NULL | As before | The selection stays |
| Duplicate rows | The menu, the palette | The new rows are selected. They are below other new rows and above the stored ones |

- `Enter` in an editor that was opened as usual still writes one cell.
- `Ctrl+D` is taken only while the grid has the focus and its rows can be edited. Otherwise it stays the bookmark of the browser. With Shift it always does.
- One value can also be written that nobody has touched: `F2` and then `Ctrl+Enter` sets all cells to the value of this one, exactly as Postgres has it, NULL included. An editor that merely loses the focus writes nothing that was not touched.
- Actions wait for each other, as pastes do. A fill that comes after a paste copies what was pasted.

## Decisions: cases

| Case | Fill down | Set all, Set NULL | Duplicate rows |
|---|---|---|---|
| A column that Postgres always fills in | Left out, and named. If no other is left, nothing happens and the message says why | As before it | Left out, and named |
| A row marked as deleted | Stays so, and is counted. As the top row it is still copied from, because its values are on screen | Stays so, and is counted | Not duplicated, and counted. If no other is left, nothing happens |
| NULL into a NOT NULL column | New row: "default". Stored row: NULL is staged, and Postgres refuses it | As before it | Cannot be in a stored row |
| A cell of a new row that has no value yet | New rows below get none either. Stored rows cannot: they keep theirs, and a message names the column | | The new row has none either |
| NULL in a column with a default | NULL | NULL | NULL, and not the default |
| A primary key | Copied like any value. Postgres refuses it if it is there twice | As before it | Left to Postgres when it makes another value each time. Else copied. A message says which must be changed, or, when Postgres makes only a part of the key, which were copied |
| Values that are here only in part | Read in full, up to 500 | None | Read in full, up to 500 |
| The result is closed, and such a value is among them | Nothing happens | | Nothing happens |
| Only one row is selected | The message says what to select. The menu entry is disabled | One cell or more | |
| The value that the database has | No change is staged. A long value cannot be compared, so it is one | As before it | |
| The user goes on while it waits | See the table in the plan of step 3, under "What happens while an action waits" | The same | The same |

**Which key columns Postgres makes.** An identity, and a column whose default calls a volatile function, such as `nextval`, `gen_random_uuid` or `random`. So says the catalog of Postgres, and the server asks for it together with the columns. The functions can be anywhere in the default, also in a cast or behind an operator, and the default can be that of a domain. A key with any other default is copied, or the new row would silently get another one: with `primary key (region text default 'eu', nr int)`, the copy of `('us', 5)` was saved as `('eu', 5)`. `now()` and `CURRENT_DATE` do not count, because they give the same value to all rows of a transaction. Nor do `currval` and `lastval`, which are volatile too but repeat what `nextval` gave. When a key has more than one column, a message always names those that Postgres makes, also when it makes all of them.

The question costs little: for a table with 1,600 columns that all have a default, 50 ms on Postgres 15 and 27 ms on 19. Reading the texts of the defaults, which was there before, takes 8 s and 0.3 s.

Not seen are:

- A function that somebody wrote is volatile unless it says otherwise. If it gives the same value each time, the key is left to it all the same. The message about a key with several columns names it. If the function is the whole key, Postgres refuses the second row.
- A function that calls itself stable or immutable although it makes new values. Its key is copied, and the message says that it must be changed.
- A trigger that sets the key. The same message appears, and the trigger still has the last word.
- A key column that is computed from others has no message of its own. Postgres refuses the row when nothing else makes the key another one.

**A value that was typed is not lost.** If "Set all" fails, because of a limit, "Stop" or a lost connection, the message says so and the editor opens again with the text. It is still for all selected cells, and the line endings are those of the value that it began with. It does not open when the user went on elsewhere, or when the rows moved: then it would stand in another cell. Nor when the user has written to that cell since, because `Enter` would undo that.

What is too much for all cells is known at once, so then the editor does not close at all. Who presses another cell stays in it, and nothing that is selected moves, or the text would be sent once more with each click and then be gone. `Esc` drops it. Who goes somewhere outside the grid is not held, and the text is lost there, as with "Esc".

**The editor for all cells says how many they are,** at its right edge. Otherwise it would look like the one for a single cell, where `Enter` does something else.

**An old error goes** when the next action in the same tab goes well, or it would look as if it were about that. Only errors from before that action was asked for go, because nobody may have seen a later one. Messages from elsewhere stay, also when they have the same words, such as "Rustgres is not answering."

**One after the other.** Pasting, filling, setting, duplicating and deleting wait for the action before them. So each finds what the one before it left, and the last one wins. When its turn comes while the rows are moved, for example because a new row was added and not taken back yet, it reads nothing and says so.

"Set NULL" used to do nothing at all when one of the columns was filled by Postgres. Now it leaves that column out, as the design says.

## Decisions: limits

As for a paste: 10,000 rows, 100,000 cells and 4 million characters are written at most. Filling 10,001 selected rows writes 10,000. Rows and cells are checked before anything is loaded. Long values are read only if they can still fit: a character has at most three bytes for each unit that the page counts, so a third of the bytes is the least they can have.

The design suggests an import beyond the limits. Nobody can import a fill, so these messages suggest SQL, as "Set NULL" has done so far.

**What is duplicated is what is shown.** When `extra_float_digits` is below 1, Postgres gives rounded floats, and the new rows get those. A second "Duplicate" that was asked for before the first one had its rows is refused, because the first one moves them.

## Decisions: words

The status that a screen reader hears belongs to all actions now. It says "6 cells filled.", "6 cells changed." or "3 rows duplicated.". Settings lists `Ctrl+D` and `Ctrl+Enter`.

## Task 1: one place for actions

- [x] `grid/action.ts` with what pasting and the others share. No test of pasting changes, except for the name of the status. Commit.

## Task 2: Set NULL and fill down

- [x] Unit tests for each row of the table, then the code. Commit.

## Task 3: set all

- [x] Unit tests, then the code. The editor in the browser: `Ctrl+Enter`, `Enter`, Tab, Esc, losing the focus, untouched and NULL. Commit.

## Task 4: duplicate rows

- [x] Unit tests, then the code. Commit.

## Task 5: finish

- [x] End-to-end on 15 and 19: each action is applied, with long values, all line breaks, NULL beside a default, keys that are typed, counted, identities and made of two columns. `Ctrl+D` in and outside of the grid.
- [x] Break each check on purpose and see a test fail. New tests ten times.
- [x] `README.md`, `ARCHITECTURE.md`, row 1.2 of the roadmap, Settings. All checks, the first page load.
- [ ] By hand: `Ctrl+D` in Firefox and Safari.

## Later

- Undo for a whole action is step 5, columns that are hidden are step 6.
- Long values that are equal could be told from others by a digest. Nobody has asked for it.

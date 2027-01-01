# Data grid: paste, fill, undo, columns and value editors

Date: 2026-12-24
Status: approved 2026-12-24

## Intent

The grid can change little more than one cell at a time, and forgets how it was
arranged. People should be able to work in it as in a spreadsheet, and trust
that nothing reaches the database before they have seen the SQL.

**Goals.** Paste, fill and duplicate many cells in one action. Take back any
action. Arrange a table's columns once. An editor that suits the type. No silent
loss: nothing is cut short, guessed or left out without being said.

**Non-goals.** Formulas, series, a fill handle for the mouse, find and replace,
reading CSV from the clipboard, keeping staged changes through a sort or filter,
and undoing what was already applied.

**What stays.** The server writes the SQL, the user reviews it, and each statement
affects exactly one row, in one transaction. The toolbar gets no new button.

## Copying

`Ctrl+C` copies tab-separated text. The cell menu and `Ctrl+K` also offer CSV and
JSON, written by the code that writes exported files. A table tab also offers
`INSERT` statements, without the columns that Postgres always fills in. When one of
them numbers the rows, a message says after the copy that they get new numbers.

- A copy takes what is on screen: staged values, and visible columns in the order
  shown. Exporting a file still writes every column in the table's order.
- Long values are read in full first. If they cannot be read any more, nothing is
  copied. What the user changes meanwhile does not get into the copy.
- A copy that still waits gives way to a newer one. It ends with a message when the
  user leaves the window, because another program may have copied something, and
  when the tab is closed. `Esc` ends it at any time.
- In an `INSERT`, a cell of a new row that is still open is `DEFAULT`. When another
  session could read a value as something else, nothing is copied and the message
  says why. That includes a date that the user has typed in any other way than
  Postgres writes it, such as `01/02/2026` or `now`.

| In the grid | In copied text, and what pasting it means |
|---|---|
| NULL | An empty field |
| Empty text | `""` |
| The word `NULL` | `NULL`, which stays a word |
| A tab, line break or quote in the text | The field is in quotes, with inner quotes doubled |

These are the rules of export and import. A single cell is copied without quotes,
because it mostly goes to other programs. A last line that is empty gets one more
line break, or pasting would take it for the end of the line before.

Rows marked as deleted are copied like the others, because they are on screen. A
leading `=` is copied as it is: only exported files offer to make it harmless.

The page remembers the cells of its last copy. When the pasted text is that copy,
it takes the cells and not the text, so a round trip in one window is exact.
From elsewhere, line breaks inside a value arrive as LF, because Windows changes
them. An empty clipboard changes nothing: for a lone NULL there is "Set NULL".

## Pasting

`Ctrl+V` uses the browser's paste event, which needs no permission or HTTPS. The
menu entry "Paste" needs both, and says to press `Ctrl+V` when it cannot work.

Tabs separate columns, line breaks separate rows, and one line break at the end
is ignored. A text that is only a line break is one empty field, which is what a
spreadsheet gives for an empty cell. A field with unbalanced quotes is taken
literally. So is a text without any tab or line break, which is one value.

Rows may have to be loaded first. Whoever selects something else meanwhile stays
there, and the pasted cells are not selected. If one of its cells was changed
meanwhile, nothing is pasted. The same goes for "Set NULL" and "Delete row".

| Case | What happens |
|---|---|
| One value, several cells selected | It fills the selection |
| Several values | They go once, from the top left selected cell, over the visible columns in the order shown |
| A line with fewer values than others | The cells it does not reach stay as they are |
| Past the last column or row | Nothing is pasted. The message gives both sizes, and says how to add rows |
| Starting in a new row, or in an empty table | Each line is a new row, and missing rows are added. It never runs on into stored rows |
| A column that Postgres always fills in | Its values are left out, and a message names the column |
| A row marked as deleted | Its values are left out, and a message says how many rows |
| An empty field in a new row, column is NOT NULL | It stays "default", because NULL could not be saved |

Values are not translated. Postgres reads them as if they were typed: it refuses
`1,234` as an integer, reads `01/02/2026` as its `DateStyle` says, and rounds a
number with too many decimals.

## Fill, duplicate and set all

| Action | Where | What it does |
|---|---|---|
| Fill down | `Ctrl+D`, menu | Copies the top row of the selection to the rows below it |
| Set all selected cells | `Ctrl+Enter` in the editor, menu | Writes one value to all of them. `Enter` still writes one cell |
| Duplicate rows | Menu, `Ctrl+K` | Adds new rows with the same values, hidden columns included |

These, and "Set NULL", treat read-only columns and deleted rows as pasting does.
A duplicate leaves those key columns to Postgres for which it makes another value
each time: an identity, or a default that calls a function such as `nextval`. Other
key columns are copied. A message names them, and says when they must be changed
before applying.

## Limits

| What | Limit | Beyond it |
|---|---|---|
| Copy | 10,000 rows, 10 MB, 500 long values | Nothing is copied. Export is suggested |
| One action | 10,000 rows, 100,000 cells, 4 MB | Nothing is changed. Import is suggested |
| One review | 16 MB for the request, as today | A message says so, and the changes stay |

- An action is staged as one operation. Today each cell copies all changes made
  so far, which would make a paste quadratic.
- Applying waits for each statement. 10,000 rows with a delay of 20 ms take over
  three minutes and hold their locks. So it gets a "Stop", which undoes it all.
- If the connection is lost while Postgres saves, nobody can know how it ended.
  The message says so, because applying again could add new rows twice.

## Undo and redo

One step is one action, such as a value kept, a paste, a new row or a deletion. It
remembers only the staged values that it replaced.

- `Ctrl+Z` takes back the last step, wherever the cursor is, and moves there.
  Today it acts on the cell at the cursor.
- `Ctrl+Shift+Z` does it again, and so does `Ctrl+Y` except on a Mac.
- "Revert rows" in the menu drops all changes to the selected rows, for example
  after a conflict. It is a step too.
- Undo in a new row takes back its last value, not the row. A deleted row keeps
  its edits, and undoing the deletion brings them back.
- An apply, or reading the rows again, ends all steps. Reading again asks first
  if changes would be lost, as today. A failed apply keeps changes and steps.
- 100 steps are kept. Changes from older ones stay staged.

## Columns

The menu of a heading sorts, hides, pins and fits its column. Dragging a heading
moves it, and a double-click on its edge fits it. "Columns…" is a dialog with a
search, a checkbox for each column, and buttons to pin and move it. The cell menu
and `Ctrl+K` open it too, so the keyboard can do all of this. While columns are
hidden, the bar with the pages says how many, and opens the dialog.

- This changes only the display. Data, row keys and SQL keep the table's order.
- A hidden column with a staged change is still applied, and is in the review.
- Pinned columns that would cover more than half of the grid scroll with it.
- Widths, order, hiding and pinning are saved by connection, schema and table
  name, and deleted with the connection. Only what the user changed is saved.

| Afterwards | Result |
|---|---|
| A column is added or renamed | It is visible, not pinned, beside its neighbour in the table |
| A column is dropped | Its settings are ignored, and gone after the next change |
| No visible column is left | All are shown |
| The table is renamed, or created again | It starts afresh, or keeps its settings |

A query's result can be arranged too, also through a sort or filter, but nothing
is saved. After an apply, the cursor returns to its row number and column. After
a sort or filter of a table, it goes to the first row of the same column.

## Value editors

The text of Postgres stays the value. An editor helps to write it, and never
converts a value that the user did not touch.

| Type, or a domain over it | Editor |
|---|---|
| `boolean`, enums | A list, with NULL if the column allows it |
| `date`, `timestamp`, `timestamptz` | The text, and a button for the browser's calendar |
| `json`, `jsonb` | A large text field that says when it is not valid. "Format" changes white space only |
| Everything else, numbers included | The text, as today |

- The calendar replaces only the day, and the time keeps its microseconds. A
  `timestamptz` then loses its offset, because another day may have another one.
  Postgres reads it in the time zone in which it was shown.
- `infinity`, dates BC, years after 9999 and dates not written as `2026-12-24`
  have no calendar button.
- Numbers stay text in the browser, also inside JSON, so every digit stays.

## Rows without a primary key

A unique index can take its place if it is valid, not partial, not on an
expression, not deferrable, compares as its columns do, and all its columns are
NOT NULL. A NOT NULL that is still `NOT VALID` does not count. Of several indexes,
the one with the fewest columns is used, then the first by name. The review names
it.

- Rows are sorted by this key, and found by it, their place and `xmin`, as with a
  primary key.
- The browser sends the names of the key columns with their values. If the table
  has another key by then, the server refuses. Today it compares only how many
  columns there are, so a value could be matched to the wrong one.
- A row whose key is too long to be loaded in full cannot be changed.

## Keyboard and screen readers

`Ctrl+D` is also the browser's bookmark. Pages may take it, spreadsheets do, and
the grid takes it only while it has the focus. Settings lists all keys. The number
of cells that an action changed is announced, and read-only cells say so. The grid
no longer names an active cell that is not on the page.

## Approaches considered

- **Trying changes in an open transaction** would check values at once, but holds
  locks while someone thinks.
- **Adding rows when a paste passes the last row** is what spreadsheets do. Here
  the last row may not be loaded yet, and new rows are shown at the top.
- **One `UPDATE` for many rows** is faster, but cannot say which row someone else
  changed. Sending statements without waiting would keep the rule, and can follow.
- **Saving columns by the table's internal number** survives a rename, but not a
  table that is created again, which is more common while developing.

## Steps

1. **`refactor/grid-modules`.** Split `Grid.svelte` and `tabs.svelte.ts`, and load
   the grid on demand. No change in behaviour. The first page load is 277 of 300
   KB, and the saving is measured here. The grid is
   then one more file, downloaded two seconds after the workspace is open.
2. **Copy** as CSV, JSON and `INSERT`, long values in full, `""` for empty text.
3. **Paste,** staging as one operation, the limits, "Stop", the review in parts.
   Also: "Add row", "Delete row" and "Set NULL" look usable but do nothing while
   a table is read again and after a filter that failed. They are then disabled.
4. **Fill, duplicate, set all.**
5. **Undo and redo,** "Revert rows", and the three defects of undo.
6. **Columns,** the place in the table, and the active cell.
7. **Value editors.** The server adds the kind of each column and enum values.
8. **Unique keys.**

Until step 5, undo knows only single cells and rows. So steps 3 to 5 are merged
one by one, but released together.

## Done when

Each rule above has a test, on Postgres 15 and 19 where it reaches a database.
Copying every type and pasting it back leaves the data as it was. Staging 100,000
loaded cells takes less than a second. The keyboard alone can do everything, and
the accessibility checks pass. Excel, LibreOffice, Google Sheets, Firefox and
Safari are tried by hand. The first page load is smaller than today.

## Decisions of the owner

Each was approved as recommended.

1. **Empty text is copied as `""`.** Recommended: otherwise a paste cannot tell it
   from NULL. The cost is that a text editor shows the two quotes.
2. **A paste that does not fit changes nothing,** and rows are added only from a
   new row. Recommended: safer than spreadsheets, but one step more.
3. **Undo goes back in time,** not to the cell at the cursor. Recommended: it is
   what people expect. "Revert rows" replaces the old way.
4. **Up to 10,000 rows in one action,** although applying them over a slow
   connection takes minutes. Recommended, with "Stop". The alternative is 1,000.
5. **Copies leave out hidden columns,** and exported files do not. Recommended: a
   copy is what one sees, a file is the whole table.

# More export formats

Date: 2026-12-24
Status: approved 2026-12-24

## Intent

Rustgres exports a whole result as CSV or JSON. People also need rows in a
spreadsheet, a chat, a script or another database, and often only some of them.

**Goals.** TSV, JSONL, Markdown, `INSERT`, `COPY` and XLSX. Export of the
selection. Bounded memory. A file is complete and exact, or we say that it is not.

**Non-goals.** Compressed files, several results in one file, `CREATE TABLE`,
importing Markdown or XLSX, charts and formatting in XLSX.

## Screen

One button, "Export…", replaces "CSV" and "JSON" above the grid. It opens a small
panel, loaded when first used, that starts with the last format. It shows the
format, the rows (all, or the selection with its size), the table to write to for
`INSERT` and `COPY`, the formula option for CSV and TSV, and what the file will
lack. Enter exports. The palette gets "Export…" and keeps "Export CSV" and
"Export JSON", which need no panel.

## Formats

| Format | File | NULL | Empty text | Reading it back |
|---|---|---|---|---|
| CSV | `.csv` | empty | `""` | import |
| TSV | `.tsv` | empty | `""` | import, with tab as the delimiter |
| JSON, JSONL | `.json`, `.jsonl` | `null` | `""` | import |
| Markdown | `.md` | `*NULL*` | empty | no |
| `INSERT` | `.sql` | `NULL` | `''` | Rustgres (up to 16 MB) or `psql` |
| `COPY` | `.sql` | `\N` | empty | `psql` only |
| XLSX | `.xlsx` | no cell | cell with an empty text | no |

- Files are UTF-8 without a byte order mark. CSV and JSON stay as they are, byte
  for byte, except for the formula option.
- Repeated names get a number in JSONL, `INSERT` and `COPY`, as in JSON today.
  In a script the name is cut so that it fits the 63 bytes of Postgres with it.
  The others keep them. A column without a name is `?column?`, as in Postgres.
- A result without columns can be exported only as CSV, JSON or JSONL.
- Values are the texts that Postgres gives the tab, so its settings count, such
  as `DateStyle` and `extra_float_digits`.
- **TSV** has the quoting rules of CSV. Some programs do not know quotes in TSV.
- **JSONL** has one object on each line. Line breaks between the parts of a
  `json` value become spaces. Numbers keep every digit, although some programs,
  such as those in JavaScript, round long ones when they read them.
- A JSON `null` in a `json` or `jsonb` column is imported from JSON and JSONL as
  NULL. This is so today. The other formats that can be read back keep the
  difference, and the panel says so when there is such a column.
- **Markdown** is a table as GitHub reads it. Characters with a meaning, such as
  `|` and `*`, get a backslash. A line break becomes `<br>`.

### INSERT and COPY

```sql
BEGIN;
SET LOCAL client_encoding = 'UTF8';
INSERT INTO "public"."orders" ("id", "tags", "note") VALUES
(1, '{a,b}', 'It''s new'),
(2, NULL, E'C:\\temp');
COMMIT;
```

- The transaction makes a file that ends early, or a row that fails, change
  nothing. Inside a transaction of your own, its `COMMIT` would end yours.
- A table tab fills in the schema and table. For a query they start empty,
  because a guess could write to the wrong table. The table must be given. Names
  are always quoted, so `Users` is not `users`.
- Numbers and booleans stand as they are. Everything else is a quoted text, also
  arrays, `jsonb`, `bytea`, `NaN`, the infinities and `-0`. In an `INSERT`,
  Postgres reads it as the type of the column, so no type names are needed.
- So a column of type `text` in the target gets the text that Postgres makes of
  the number: `1e+25` becomes `10000000000000000000000000`. `COPY` keeps the text.
- One `INSERT` holds up to 500 rows or about 1 MB, whichever comes first. That
  is few statements, and an error still points near its row.
- In a table tab, generated columns are left out. Identity columns keep their
  values, with `OVERRIDING SYSTEM VALUE` where `INSERT` needs it. Sequences are
  not moved, and the panel says so. For a query, Rustgres cannot know which
  columns are generated.
- A script is refused when the `DateStyle` of the tab is not ISO or its
  `IntervalStyle` is not `postgres`, because another Postgres could read
  `01/02/2026` as another day. The message says what to run. Rustgres does not
  switch the setting itself: the browser often holds the rows already, and the
  session belongs to the user.
- A script is also refused when a column that it writes has values that another
  session could misread: `money`, whose text depends on `lc_monetary`, so that
  another Postgres can read an amount a hundred times too large; names of
  objects such as `regclass`, which lack their schema when `search_path` has it
  (`regrole` and `regnamespace` have none); and floats while
  `extra_float_digits` is below 1, which rounds them. The message names the
  column and a way out. Rustgres looks into arrays, ranges, multiranges, domains
  and composite types, but not into a `record` or a type of an extension, such as
  `cube`.
- `extra_float_digits` is read before the rows, and once more when an open result
  is exported. A query that changes it later is not noticed.
- What a type consists of is remembered for each connection, so a composite type
  that was changed is noticed only after connecting again.
- The columns decide, so a result without rows is refused too.
- `COPY … FROM stdin;` is followed by the rows and `\.`. Control characters,
  backslash, `;`, a backtick, and `:` before anything but a digit become `\xNN`.
  So does the first character of a row, unless it is a digit. When a script is
  pasted into an interactive `psql` and `COPY` fails, `psql` reads the rows as
  commands, and `\t` is one that can run a program. After `\x09`, which it does
  not know, it skips the rest of the line.
- Control characters above ASCII, such as U+0085, are written as their bytes in
  UTF-8. A script that has one fails in a database in another encoding.
- `INSERT` and names have control characters as escapes too, because terminals
  act on them.
- The panel recommends `psql -f`: a terminal can cut a long pasted line.
- No names stand in comments, because a line break in a name could end one.

### XLSX

**Postponed by the owner on 2026-12-27.** Nothing of this is built, and the panel
does not offer it. What follows is kept for later.

One sheet, with the names in a first row that stays in view.

| Value | Cell |
|---|---|
| Numbers with up to 15 digits | number. `1.10` is shown as `1.1` |
| `real`, `double precision` | number. Excel stores the same kind, but shows 15 digits |
| Other numbers with more digits | text, because Excel would round them |
| `NaN`, infinities, `-0`, and what is out of Excel's range | text |
| `boolean` | TRUE or FALSE |
| `date` from 1900-03-01 to 9999-12-31 | date. Excel gets earlier ones wrong, so they are text |
| `timestamp`, `timestamptz`, `time`, `interval` | text, because Excel keeps neither microseconds nor offsets |
| Everything else | text, never a formula. Characters that XML forbids are written as Excel does: `_x0001_` |

| Limit | What happens |
|---|---|
| 1,048,576 rows in a sheet, or 4 GB before compression | The next sheet goes on, with the names again. A message gives the number of sheets |
| 32,767 characters in a cell | The export stops, and names the row and column |
| 4 GB in the file | The export stops with a message |
| 16,384 columns | Cannot happen: a Postgres result has at most 1,664 |

## Formulas in CSV and TSV

A spreadsheet runs a text such as `=HYPERLINK(…)`, whoever wrote it into the
database. The panel offers, off by default and not remembered:

> **Make formulas harmless.** Puts `'` before texts that a spreadsheet could run.
> This changes the data, so do not import the file again. XLSX needs no change.

It applies to names and to all columns but numbers, when a text starts with `=`,
`+`, `-`, `@`, their full-width forms, a tab, CR or LF. All texts are then quoted.
No such change is safe in every program, so the panel recommends XLSX.

## Which rows and columns

- **All rows** means every row and column of the result, in its order. The panel
  says so when columns are hidden or moved.
- **The selection** has the selected columns as they stand on the screen, without
  hidden ones. The server reads its rows from the open result, so rows that were
  never loaded are included, and long values are whole.
- "Export…" starts with all rows, because the grid always has a selection.
  "Export selection…" in the menu of the cells and in the palette starts with the
  selection. The file is called `orders-selection.csv`, so that nobody takes a part
  for the whole.
- Staged changes are not in the file, and the panel says how many there are. For
  the selection it counts the selected rows that have some, or says that there can
  be some when the page no longer has all rows. New rows are left out, and a
  selection of only new rows is refused.
- A script of some columns names only these. The panel says that the others get
  their defaults. Only the selected columns can make it refuse a script.
- When fewer rows come than were selected, the export fails.
- Rows that only the browser holds are sent to the server, as today. The panel
  says beforehand when they are not the whole result.

## Expired and broken exports

Postgres closes a result after 5 minutes without use, or when the tab runs
something else. If its first rows have left the browser's memory by then, today's
export offers a file with 0 rows.

- An export first asks the server, which checks the result and keeps it open.
  Only then does the download start.
- When the result is closed, the panel offers to read the rows again and export
  them all, which is refused for a query that may change data. It also offers the
  loaded rows, with their number, if they start at the first row without a gap.
- The selection of a closed result is exported when the page has all of its cells.
  Otherwise it is refused, and never applied to rows that were read again.
- A failure halfway breaks the connection, as today, so that the browser reports
  a failed download. The message gives the reason, and asks to delete the file if
  the browser kept it. A cut JSON or XLSX file is not valid, and a cut script
  changes nothing. The other formats look whole, so there the message is all.
- A download that does not begin within 30 seconds ends with a message. Today
  the tab would wait for it without end.

## Server

`POST /api/tabs/{id}/results/{result}/exports` checks the choices and the result,
and returns a key. `GET /api/tabs/{id}/exports/{key}/file` is the download, and
replaces today's export route. Every format is a `Format` that the `Encoder`
writes one row at a time. A row can now fail.

## Approaches considered

- **A button for each format** would crowd the toolbar. Neither that nor a menu
  has a place for the table name and the option.
- **`rust_xlsxwriter`** can stream, but brings about 50,000 lines and a zip
  library for one plain table. The rules above would still be ours to write.
- **No dependency** means much larger files, or a compressor of our own.
- **Our own writer with `miniz_oxide`** was chosen. That crate compresses in a
  stream, without unsafe code, and brings one small crate along. The rest is
  about 300 lines of ours. The cost: Excel must be tried by hand, because the
  automatic tests cannot run it.

## Steps

1. **Text formats,** with the panel, the formula option and the expired result.
2. **Selection.** Also in the menu of the grid.
3. **XLSX, postponed.** Image size and memory are measured before review.

## Done when

Each rule above has a test, on Postgres 15 and 19 where it reaches a database.
What CSV, TSV, JSON, JSONL, `INSERT` and `COPY` write is read back with arrays,
`jsonb`, `bytea`, enums, domains, ranges, `NaN` and NULL, and differs only as
said above. An XLSX file opens in Excel and LibreOffice without a repair message.
Exporting 1,000,000 rows as XLSX stays under 60 MB of memory.

## Decisions of the owner

Each was approved as recommended.

1. **One button instead of two.** CSV then takes a second step, or one command in
   the palette. Recommended: yes, because eight formats need one place.
2. **`miniz_oxide` and our own XLSX writer.** `rust_xlsxwriter` is the choice if
   you prefer a proven library to less code. Recommended: our own.
3. **A text too long for an Excel cell stops the export.** The alternative is to
   cut it, mark the cell and say so. Recommended: stop. CSV has no such limit.
4. **Times as text in XLSX.** Excel cannot group them by month, but real dates
   would lose microseconds and offsets. Recommended: text.
5. **The formula option is off by default.** On would be safer when strangers can
   write to the database, but the file would differ from it. Recommended: off.

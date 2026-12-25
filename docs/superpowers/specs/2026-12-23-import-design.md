# Importing CSV, JSON and JSONL

Date: 2026-12-23
Status: approved 2026-12-23

## Intent

Rustgres can export rows but not take them in. People should be able to bring a
file into a table, see beforehand what will happen, and trust that a failed
import changes nothing.

**Goals.** Files of any size with bounded memory. Every type that Postgres has.
Errors that name the line. No silent loss: nothing is cut short, guessed or
skipped without being said.

**Non-goals.** Excel files, compressed files, files on the server or at a web
address, transforming values, and scheduled imports.

## Screen

An import is a tab of its own, loaded when it is first opened. It opens from the
menu of a table or schema, from the command palette, or when a file is dropped
on a table tab. Everything is visible at once:

- the file, its format, encoding and options;
- the target, which can be a new table, and what happens to rows that are there
  already;
- which column of the file goes to which column of the table, or nowhere. For a
  new table, the name and type of each column;
- the first 100 rows, with a warning on each cell that does not fit.

A new table is called like the file until the user types a name. Names and types
that the user chose stay when the file is read again, and for another file whose
columns have the same names. Without a row of names in the file they belong to
that file only, because its columns get numbers instead. After an import that
failed they stay too, and the screen leads to the columns whose values did not fit.
After an end that nobody knows, it can look for the table by its name, but never
in another database.

"Import" first shows the SQL. Replacing the contents of a table also asks for a
confirmation that names the table.

## Reading a file

The browser reads the file in parts, decodes them to UTF-8 and sends them in
order, at most 8 MB at a time. Decoding is strict: bytes that do not fit the
chosen encoding stop the import, because replacement characters would be a
silent loss. The server holds one part, and the row that has not ended yet, but
never the file. While it takes a row apart it holds the row twice, and a list
three times while it becomes an array. Measured in all: 16 MB for a file of
short rows, 44 MB for a row of 15 MB, and 70 MB for a list of 15 MB.

### CSV

| Option | Default | Meaning |
|---|---|---|
| Delimiter | `,` | One ASCII character. The preview suggests one from the first line |
| Quote | `"` | One ASCII character, or none |
| Escape | the quote | Inside quotes, makes the next quote or escape ordinary |
| Header | yes | The first row holds names |
| NULL text | empty | A field that equals it and has no quotes is NULL |

- Lines end with LF, CRLF or CR. A byte order mark is ignored.
- A quote opens a quoted field only at the start of the field. Elsewhere in an
  unquoted field it is ordinary.
- Text between a closing quote and the next delimiter stops the import.
- An empty line is a row when the file has one column, because that is how a
  NULL is exported. Otherwise it is skipped, as are empty lines before the names.
- A row with more or fewer values than the first one is an invalid row.
- Names are trimmed. A missing name becomes `column_3`, and a repeated name gets
  a number, so that each name is unique.

### JSON and JSONL

- A JSON file holds a list of objects. A JSONL file holds one object per line,
  and empty lines are skipped.
- The columns are the names in the order in which they first appear.
- A name that an object lacks is NULL. A name that appears twice in one object
  makes the row invalid.
- Numbers keep every digit. Objects and lists keep their text.
- A list becomes an array when the target column is one. An object, or an empty
  list inside a list, is then an invalid value.
- A file without any object imports no rows.
- A line of JSONL that is not an object is an invalid row. A mistake in a JSON
  file stops the import, because the end of the row is unknown.

### Limits

A row may have 1,600 columns, as in Postgres, and 16 MB. A forgotten quote
therefore ends with a message and not with a full memory. The names in a JSON
file may take 1 MB together, because they are remembered.

### Suggested types

From the rows of the preview: `boolean`, `bigint`, `numeric`, `date`,
`timestamp`, `timestamptz`, `uuid`, `jsonb`, or else `text`. A type is suggested
only when every value fits and keeps its meaning. A number with leading zeros is
therefore text. A JSON string is never taken for a number or a boolean.

## Writing to the table

| Route | Purpose |
|---|---|
| `GET /api/connections/{id}/imports/target` | Describes a table: its columns, the keys that rows can be matched by, and why nothing can be imported |
| `POST /api/connections/{id}/imports/preview` | Reads the first part of a file. Returns names, suggested types, rows, and warnings when the target is chosen |
| `POST /api/connections/{id}/imports` | Checks the target, which can be a new table, the columns and the strategy. Returns an id, the SQL, and which other tables change when all rows are replaced |
| `PUT /api/imports/{import}/chunks/{n}` | Takes the next part. Returns how many rows were read |
| `POST /api/imports/{import}/finish` | Takes the number of parts, so that a lost one is noticed. Writes to the table. Returns the counts, the invalid rows and the table that it created |
| `DELETE /api/imports/{import}` | Cancels, and undoes everything |

An import has its own connection, so tabs stay usable, and one transaction:

1. The rows go through `COPY` into a temporary table with a line number and one
   JSON object, which holds a text for each chosen column. So a row can be as
   wide as a table allows.
2. Every value is checked against the full type of its column, including its
   length and precision, by the function that will read it for the table. A cast
   would cut a long text short without a word, and users can define their own.
   Postgres 16 and later check with `pg_input_is_valid`. Postgres 15, and types
   that do not support it, use temporary functions that catch the error.
3. One `INSERT … SELECT` moves the rows. It is the SQL that was shown.

**Append** inserts. **Replace** first runs `DELETE` in the same transaction, so
that foreign keys and triggers apply. **Upsert** uses `ON CONFLICT` on a chosen
primary key or unique constraint, and either updates the row or leaves it. A
request that names none of them appends.

**Replace** never leaves an old row behind, and never empties a table for nothing:

- It locks the table against other writers before the `DELETE`, and until the end.
  Others can still read. The lock is taken only after the check.
- It sees what others saved while the file was sent, also when the role usually
  works with `repeatable read` or `serializable`.
- It is refused when row security applies to the role, because hidden rows would
  stay, and when the role may not read the table.
- It is refused when the table has a rule for `INSERT` that works, which could send
  the new rows elsewhere, and when a partition is a foreign table. No lock reaches
  the other server, and that server commits before this one.
- It stops when a trigger or rule keeps an old row, or a trigger skips every new
  one.
- A file without valid rows deletes nothing.
- Tables that inherit from the target keep their rows.
- Foreign keys can delete rows of other tables, or set their columns to NULL or
  to a default. Those rows are not counted, but the tables are named before, with
  what happens to them, also when `CASCADE` leads from one to the next. Partitions
  go by the name of their table. What `ON UPDATE` does after a column was set to
  NULL or to a default is not followed, and neither are triggers of the user.
- It is refused when a foreign key does more than it did when the import began.
  The list is compared before the `DELETE`, and again after it, because only then
  nobody can add foreign keys to the tables that it changed. The answer that begins
  the import has this very list, and nothing else does. The user would otherwise
  agree to one list while another is compared.

**Upsert** matches by the index and not by the text of a value:

- Only a unique index that is valid, complete, on plain columns and checked at
  once is offered, and only when it compares values as their type does. Postgres
  matches no rows of a table with a rule for `INSERT` that works, or with one for
  `UPDATE` even when it is disabled.
- All columns of the key must get values from the file. Every other chosen column
  is updated.
- An object of a JSON file that lacks the name of a chosen column is an invalid
  row when rows are updated, because the update would clear that column. An
  explicit `null` clears it. An object without a column of the key is invalid too,
  because it is most likely a mistake.
- Repeated keys are found after the conversion, with the collation of the index:
  `1` and `01` are the same integer. NULL is never the same, unless the index
  says so. The message names the line of the first one.
- A trigger can change keys after that, for example to small letters. When two rows
  become the same, updating stops with a message that says so, and nothing is
  written. Leaving rows keeps the first one, and counts the second as one that
  was in the table already.
- The `INSERT` runs inside `EXPLAIN ANALYZE`, because only that tells how many
  rows met another one, also in partitioned tables. `RETURNING xmax = 0` fails
  there on Postgres 15 and 19. When one trigger can skip new rows, another one
  changed rows, and some were skipped, nobody can tell how many of the others are
  new. The number of updated rows then includes them.

**A new table** gets the chosen columns with the types that were suggested, or with
other ones of the nine. All allow NULL, and there is no key and no default:

- It is created after the check, right before the `INSERT`, in the same
  transaction. From then on whoever wants the same name waits. An upload can take
  long, so the name is not taken before. The SQL that is shown has both statements.
- Refused at the beginning: a name that a table, view, sequence, index or type of
  the schema has; a schema that belongs to Postgres or in which the role may not
  create tables; a name that is empty or longer than 63 bytes, which Postgres would
  cut, or that the encoding of the database cannot store; and one that every table
  has already, such as `ctid`.
- When somebody else takes the name while the file is sent, nothing is written. It
  is never `CREATE TABLE IF NOT EXISTS`, which would add to the table of somebody
  else.
- The types come from the first 100 rows. For numbers, dates and times a later value
  must be written in a way that would have led to the same type, or to one that fits
  into it, such as a whole number in a `numeric` or a date in a `timestamp`. The same
  code decides both, so a suggestion never refuses the rows that it comes from.
  Anything else is an invalid row, also when Postgres could read it. What it makes of
  `1/2/2024` depends on `DateStyle`, of `0x1F` on the version, and of `today` on the
  day. Of others it drops a part: zeros at the start or a plus sign, the time of day
  for `date`, the zone for `timestamp`, and more than six decimals of a second. These
  are fine, because they always mean the same: spaces around the value, `infinity`,
  `NaN` for `numeric`, `BC` after a date or time, and more decimals that are zeros.
- `boolean`, `uuid`, `jsonb` and `text` take what Postgres takes. A name that appears
  twice inside a JSON value is therefore lost in `jsonb`.
- In a table that exists somebody chose the type, so there the import does what an
  `INSERT` does.
- A file without valid rows leaves an empty table.
- Default privileges, a default tablespace and event triggers work as for any
  `CREATE TABLE`. What they forbid is known only at the end. When an event trigger
  changes one of the chosen columns, nothing is written. The same when the role may not
  insert into its own new table. On the temporary table of an import it gives itself
  the rights back.
- The preview gives its warnings without creating the table. When the name cannot be
  used, the reason comes with them.

The preview sends its rows the same way and undoes that. It marks the values that
the import would refuse, and the numbers that would be rounded in the other rows.
It marks at most 10,000 values, and says so when there are more. It locks the
table only for a moment, as a reader does, and gives up after 10 seconds. The
rows are shown even then.

- Postgres rounds a number with more decimals than its column keeps, and does not
  call that an error. The preview warns about it in the first 100 rows. As with any `INSERT`, it also
  drops the time of day for `date`, the offset for `timestamp` and the smaller
  units for `interval year` and the like, and rounds what a `real` cannot hold.
- A text that is too long for `varchar(n)`, `name` or `"char"` is an invalid
  value, also in an array, even where Postgres would cut it without an error.
  Postgres also cuts such texts deeper inside a value, and there it is not
  detected: in the fields of a composite type, in an array whose elements are a
  domain over an array, and in a range over `name`.
- NULL in a column that does not allow it is an invalid value. When a trigger or a
  rule can still change the row, only Postgres knows, and its error stops the
  import. A domain that refuses NULL always counts.
- A column that every new row needs must be chosen, whatever happens to existing
  rows. It is one that does not allow NULL and that no default, trigger or rule
  can fill. The import says so before the file is sent. The preview says it too,
  and still checks the chosen columns.
- An invalid row stops the import, unless the user chose to skip such rows. The
  result then lists the first 1,000, with their total.
- A constraint that fails always stops the import.
- A database that is not in UTF-8 may have no place for a character. That stops
  the import while the file is being sent. The message names the character, but
  not the line, because Postgres only counts the lines of what it was sent.
- The same key twice in one file is an error, because the result would depend on
  the order.
- Names in later rows that the preview did not show are not imported. The result
  lists them.
- Columns that Postgres always fills in are not offered. Views, foreign tables
  and read-only connections are refused.
- The values are judged by the columns as they were when the import began. From
  the check to the end nobody can change them, but others can write until the
  check is done. The import is refused
  when the name means another table or a view by then, when a chosen column is
  gone, was replaced, or has another type, length or precision, or when the name
  of its type means another type. The same goes for a key that is no longer there,
  and for a table to replace that got rows that the role cannot see, or a table
  that inherits from it. A change that does not touch the chosen columns, such as
  a new one that may be NULL, is no reason to stop.
- Appending to a table with a partition on another server commits there before it
  commits here, as any `INSERT` does. When the commit here fails, those rows stay.
- Somebody who works on another table does not keep an import from beginning. The
  import waits for other tables only when it writes, as any `INSERT`, `UPDATE` or
  `DELETE` does that needs them for a foreign key.
- When the import and another transaction wait for each other, Postgres stops one
  of them. If that is the import, nothing is written, and the message says so.
- An import that is idle for 10 minutes is undone. One that is being written
  finishes when the browser leaves, because the user has confirmed it.
- An import is undone at once when its saved connection is deleted. When the
  connection is changed in anything but its name and colour, the next request of
  the import undoes it, and nothing is written.
- When the connection is lost while Postgres saves the rows, nobody can know how
  it ended. The answer says so, however often one asks.
- A role without the right to create temporary tables, to use the schema of a
  column's type, or to use PL/pgSQL where the check needs it, gets a message that
  says so. An `INSERT` of a literal does not need the right to that schema, but an
  import has to name the type.

## Approaches considered

- **`COPY` straight into the table** is the fastest, but stops at the first bad
  value, cannot upsert, and cannot say which rows were wrong. It stays an option
  if measurements show that writing twice is too slow.
- **One `INSERT` for each row** can report each error, but is many times slower.
- **A temporary table** was chosen: one path for every strategy, and all errors
  at once. The cost is writing the data twice.

## Steps

1. **Parsers.** `server/src/import/`: reading rows from parts, and suggesting
   types. Nothing uses them yet.
2. **Server.** The routes, the temporary table, append, cancel, idle clean-up.
3. **Strategies.** Replace, upsert, skipping and listing invalid rows.
4. **Screen.** Importing into an existing table.
5. **New table.** Creating the table from the suggested types.

## Done when

Each rule above has a test, on Postgres 15 and 19 where it reaches a database,
with arrays, `jsonb`, enums, domains, `bytea`, ranges and NULL among the types.
Importing 1 GB keeps the server under its 60 MB limit. Exporting is unchanged,
and what it writes can be imported again without a difference.

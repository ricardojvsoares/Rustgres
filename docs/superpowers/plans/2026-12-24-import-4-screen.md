# Import, step 4: the screen

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Import a CSV, JSON or JSONL file into an existing table from one screen, and always know what will happen, what is happening and how it ended.

**Architecture:** An import is a kind of `View`, downloaded when the first one is opened. Its state is an `ImportState` that belongs to the tab, not to the component, so it goes on while another tab is shown. Reading, matching and sending are plain modules without a page, each with unit tests. The rest of the page knows only the small interface `Importing`.

**Tech stack:** Svelte 5, `Blob.slice`, `TextDecoder`, `fetch`.

**Spec:** [2026-12-23-import-design.md](../specs/2026-12-23-import-design.md)

## Global constraints

- No new dependency. Only the entry points are in the first page load, which stays below 300 KB.
- The server is not changed. What it does with existing and invalid rows is described in the plan of [step 3](2026-12-24-import-3-strategies.md).
- `lib/api.ts` stays the only place that calls the server.
- Memory: one part of the file, as bytes, as text and as UTF-8. Never the file.
- Nothing that could write twice is ever repeated. Beginning an import is not repeated; a part and `finish` can be, because the server knows their numbers and its own answer.
- A choice of the user is never replaced by a guess.
- Creating a table is step 5.

## Review focus

- A part that ends inside a character, in every encoding (1).
- The place of a wrong byte: line and byte, also when it is far into the file or at the start of a part (1).
- A part whose answer was lost is neither lost nor sent twice (2).
- Cancelling when it is too late says that the rows were saved (2, 4).
- An uncertain end is never called a failure or a success (2, 4).
- An answer that arrives late never replaces a newer one, and never leaves an import open on the server (3).
- What was reviewed is what runs: every change of a choice drops the review (3).
- A dropped file never makes the browser leave the page (5).

## Files

| File | What it does |
|---|---|
| `web/src/lib/import/decode.ts` | Encodings, guessing one, reading a file as UTF-8 parts |
| `web/src/lib/import/match.ts` | Which column goes where, and what is left over |
| `web/src/lib/import/transfer.ts` | Sending the parts, finishing, cancelling, lost answers |
| `web/src/lib/import/state.svelte.ts` | `ImportState`: the choices, the preview, the review and the run |
| `web/src/components/Import.svelte` | The screen, and the review, progress and result in its place |
| `web/src/components/ImportPreview.svelte` | The rows, with a target for each column and warnings |
| `web/src/components/ImportProblems.svelte` | A list of rows, lines, columns and messages |
| `web/src/lib/files.ts` | Files dragged over the page |

Changed: `api.ts` (bytes as a body), `tabs.svelte.ts` (`View`, closing, leaving), `table.svelte.ts` and `TableView.svelte` (rows that are out of date), `menus.ts`, `commands.ts`, `TabBar.svelte`, `Workspace.svelte`, `App.svelte`, `icons.ts`.

## Interfaces

```ts
// lib/tabs.svelte.ts
export type View = … | { kind: "import"; schema: string; object?: CatalogObject; file?: File };

/** What the rest of the page needs to know about an import tab. */
export interface Importing {
  /** Whether rows are on their way. */
  readonly busy: boolean;
  /** Takes a file that was dropped. False when it is in the middle of something. */
  take(file: File): boolean;
  cancel(): Promise<void>;
  /** Asks before something is lost. */
  mayLeave(action: string): Promise<boolean>;
  /** Undoes what is open on the server. `closing` when the page itself goes away. */
  leave(closing?: boolean): Promise<void>;
}

// lib/import/decode.ts
export class Unreadable extends Error { suggestion?: Encoding }
export function guessEncoding(start: Uint8Array): { encoding: Encoding; sure: boolean };
export function parts(file: Blob, encoding: Encoding, size?: number): AsyncGenerator<{ bytes: Uint8Array; read: number }>;

// lib/import/match.ts
export function match(names: string[], targets: TargetColumn[], chosen: Chosen): Map<string, string>;

// lib/import/transfer.ts
export type End =
  | { kind: "saved"; outcome: Outcome; late: boolean }
  | { kind: "cancelled" }
  | { kind: "failed"; error: unknown }
  | { kind: "unknown"; error: unknown };
export class Transfer {
  constructor(calls: Calls, source: AsyncIterable<Part>, tell: (now: Now) => void, wait?: Wait);
  run(): Promise<End>;
  cancel(): Promise<void>;
  /** Tries again at once, after the automatic attempts were used up. */
  retry(): void;
}
```

## How it works

- **Reading.** One slice of the file becomes one part. Slices are small enough that a part has at most 4 MB in UTF-8, whatever the encoding: a third of that for encodings in which one byte can become three. The decoder is strict and keeps an unfinished character for the next slice. When it fails, the longest beginning without an error is found by halving, from a place where a character is sure to start. Lines are counted as the server counts them.
- **Encodings.** A byte order mark decides, also against an encoding that was chosen for an earlier file. Without one, zero bytes in every second place mean UTF-16, and everything else is UTF-8. When UTF-8 does not fit, the message offers Windows-1252, but does not choose it: every file fits that, right or wrong.
- **Preview.** The first 256 KB, and up to 8 MB when these hold fewer than 100 rows. The first answer gives the names and the delimiter, and the next one, with `into`, the warnings. `into` has the choice for existing rows as well, because an import that updates needs every column in each JSON object, and because a table that cannot be replaced is then named before the review. So another choice asks again. While the choice cannot work with the chosen columns, the page says so itself and leaves it out. The server stops at 10,000 warnings and gives a `reason` together with them. Then the counts say "At least". The `reason` also names a column that needs a value and was not chosen, and the warnings for the others are there all the same. The page names such a column itself, so it leaves the `reason` out then, and also when the review was refused with the same words. Each refresh has a number, and only the newest answer counts. As JSON, a character can take six bytes, and the server may hang up on more than 16 MB without a word. So the page measures the request itself, and reads less when it is too long.
- **Matching.** Exact names, then names that differ only in case, if there is exactly one of each. A target that the user gives to another column is taken from the first. Without names in the file, a button matches the columns in order.
- **Review.** `POST …/imports` returns the SQL and an id. Going back undoes that import, so each change needs a new review. When rows are replaced, the confirmation names the table, the database, its host and the connection. The review and the confirmation also say which other tables change through foreign keys. The same answer lists them in `affects: [{ schema, table, action }]`, with `delete`, `setNull` or `setDefault`. The review and the question say only what this import was given or has answered, and never what was read when the table was chosen. So the connections are read again after the import has begun, because another window may have pointed this one to another database, and the review does not repeat which columns are left to their defaults. Up to five are named for each action. When rows are updated or left, the statement begins with `EXPLAIN (ANALYZE …)`. Many know that as something that runs nothing, so a sentence above it says that the `INSERT` does run. "Delete them all first" is chosen for one import: afterwards, and in another database, the choice is back at the one that deletes nothing. The second half of a double click and a key that is still held do not press "Import", and no key that was held before a dialog opened or closed acts on what then has the focus.
- **While Postgres writes.** The end of an import can wait for other sessions without a limit, and replacing also waits for tables that refer to this one. The page cannot see whether that happens, so it says that it can. Cancelling works there as well.
- **Lost answers.** A request that got no answer is repeated after 0.5, 1, 2, 4 and 8 seconds, then only when the user asks. `out_of_order` with the number after a repeated part means that it had arrived. `finish` can be asked again: the server gives the same answer. When it then says that the import has ended, nobody knows how. Only an error in the JSON shape of Rustgres can say that nothing was saved, and not one with a status of 500 or more. The page of a proxy, an answer of another shape and one that breaks off count as no answer, whatever their status.
- **A connection that is lost during `finish`.** `finish` is asked once more. The same error means that it is uncertain, and `import_ended` that nothing was written.
- **Cancel.** The upload stops and `DELETE` is sent. On 409 the answer of `finish` tells what was saved. After five attempts without an answer the end is unknown.
- **Leaving.** Closing the tab, logging out and closing the page ask while rows are on their way. Then the import is undone, with `keepalive` when the page closes. Only when Postgres is already writing and the page closes, it finishes, as the spec says. When the tab is gone, a message says that the rows were saved or that nobody knows, also when that was decided while the question was open.
- **A narrow window.** The workspace is one `Split` with and without the sidebar, so what is open is not built again at 1,024 pixels. Before, a file chosen in the dialog of the system at that moment was lost, for people as well as in tests.

## Task 1: reading and matching

**State on 2026-12-24:** done.

- [x] Write `decode.test.ts` and `match.test.ts`, see them fail, implement, commit.

| Test | What it proves |
|---|---|
| `a part never cuts a character` | UTF-8, UTF-16 in both orders and Windows-1252 with characters of 1 to 4 bytes, slices of every size from 1: each part is valid by itself, together they are the text |
| `parts are never larger than asked` | the characters that grow most |
| `a wrong byte is named with its place` | first and last byte, start of a part, after LF, CRLF and CR, a lone surrogate, a character cut by the end of the file; the suggestion |
| `a byte order mark decides, and is not text` | all three marks, also when the slices are smaller than the mark |
| `UTF-16 without a mark is recognised` | both orders; not for a file with a few zero bytes |
| `an empty file has no parts` | also with nothing but a mark |
| `the format follows the name, or else the content` | `.csv`, `.tsv`, `.json`, `.jsonl`, `.ndjson`, upper case, none |
| `names match exactly, then without case` | `ID` with `id` and `Id`; two that differ only in case; columns that Postgres fills in |
| `a choice stays` | a chosen target is not matched to another; left out stays left out; a target taken from another column |
| `what is left over is known` | left out, required, filled by default, incomplete keys |

## Task 2: sending

**State on 2026-12-24:** done.

- [x] Write `transfer.test.ts` with a pretend server, see it fail, implement, commit.

| Test | What it proves |
|---|---|
| `parts go one after the other` | never two at once; numbers; the count given to `finish` |
| `an answer that is lost does not lose or repeat rows` | the part arrived, and it did not; twice in a row |
| `it waits for the user after a while` | nothing is sent until `retry`; cancel works there too |
| `a lost answer to finish is asked for again` | the same outcome; `import_ended` is uncertain |
| `a connection lost while writing` | uncertain, or surely nothing |
| `cancel at every moment` | while reading, sending, waiting, writing; 204; 409 with the outcome; 409 when uncertain; 410 |
| `a file that cannot be read ends it` | wrong byte, changed file: `DELETE` is sent, nothing is written |

## Task 3: the state and the screen

**State on 2026-12-24:** done. The browser tests answer `target` themselves while the server does not know it.

- [x] Write `import.spec.ts` (server as it is, with the columns of the table answered by the test), see it fail, implement, commit.

| Test | What it proves |
|---|---|
| `a file is imported from the menu of a table` | choices, preview, review with the SQL, counts, rows in the database, opening the table |
| `from a schema, and from the palette` | the target is open |
| `every option refreshes the preview` | delimiter, quote, escape, header, NULL text, encoding, format; a guess never replaces a choice |
| `an old answer does not replace a newer one` | the first answer arrives last |
| `columns can be changed and left out` | also with the keyboard; what is left out and required is said |
| `a change after the review needs a new one` | the first import is undone on the server |
| `what cannot be a target says why` | read-only, view |
| `an empty file, a wrong byte and another encoding` | the words, the place, the suggestion |

## Task 4: during and after

**State on 2026-12-24:** done, in `import-run.spec.ts`, against the server as it is. The code was there first, so it was broken on purpose afterwards to see that the tests notice.

- [x] Write the tests, implement, break the code, commit.

| Test | What it proves |
|---|---|
| `a file of 50 MB arrives completely` | count and sum in the database; memory of the page stays bounded |
| `a lost part and a lost answer` | count in the database; how often each part was sent |
| `without any answer` | it waits and goes on when the user wants; nothing is claimed while the end is not known |
| `an end that nobody knows` | neither a success nor a failure |
| `many invalid rows` | 1,501 of them, the first 1,000 listed, reached with the keyboard |
| `cancel while reading and while Postgres writes` | nothing written; no connection left; too late: the rows are there and it says so |
| `closing the tab, logging out and closing the page` | asks; undone on the server |
| `a constraint and a lost connection` | the message of Postgres; "may be in the table or not" |
| `table tabs offer to reload` | staged changes stay until the user decides |
| `it goes on in another tab` | the result is there on return |

## Task 5: dropping files

**State on 2026-12-24:** done, in `import-drop.spec.ts`, with drags that the browser itself handles. Only the moment in which a drag leaves the window is a made-up event, because the test protocol cannot do that.

- [x] Write the tests, implement, break the code, commit.

| Test | What it proves |
|---|---|
| `a file dropped on a table opens the import` | with a real drag of the browser |
| `a file dropped elsewhere is refused` | sidebar, connection screen, dialog: the page stays |
| `the editor still takes a dropped file` | as before |
| `only one file is taken` | several files and a folder are refused in words; a dragged text does nothing |
| `a file dropped while an import runs` | the running one is not disturbed |

## Task 6: existing and invalid rows

**State on 2026-12-24:** done, in `import-rows.spec.ts`, against the server with step 3. The tests were written with pretended answers first. With the real ones, nearly everything held. What differed:

- A column that needs a value stops the review now, because the server refuses such an import in any case.
- With `update`, a JSON object that lacks a chosen column is invalid, which the preview says only when it knows the choice.
- When a trigger skips every row of a replacement, the server refuses it.
- When triggers skipped some rows, the server cannot always tell added rows from updated ones. The result then says "added or updated".

- [x] Write the tests with pretended answers, commit.
- [x] Run them against the server, compare the summary with the table, and take the pretended answers out.

| Test | What it proves |
|---|---|
| `replacing the rows…`, `a table that cannot be replaced…`, `a rule that is disabled…`, `a replacement that waits for another table…`, `a trigger that skips every row…`, `a replacement by invalid rows only…`, `a file without rows…` | what is deleted, also in other tables, and when nothing is |
| `rows with the same key…`, `a key can have two columns`, `a key that is twice…`, `numbers that the server cannot tell apart…` | the rows of the table and the numbers of the summary agree |
| `a JSON object has to name every column…`, `the preview marks each value…`, `the words of the preview…`, `a column that needs a value is said once…`, `what the preview says…` | warnings for wrong, NULL, rounded and missing values, and for more than the server lists |
| `invalid rows are skipped when asked, and listed` | the list and the rows that are left |

Only what no server says on request is still made up in the browser tests: the answers of a proxy (a page, other JSON, status 413, 500 and 524, one that breaks off), requests and answers that get lost, a login that runs out while an import is cancelled, and `import_ended` after a lost answer.

## Task 7: after the review

**State on 2026-12-24:** done. A reviewer tried the screen in Chromium. Each finding got a test that failed first.

| Test | What it proves |
|---|---|
| `… in place of the end is not a failure`, `an answer that breaks off is asked for again` | the page of a proxy with status 200, other JSON, 500, 524, and a real proxy that hangs up in the middle |
| `a page in place of the answer to a cancel…`, `cancelling without an answer…` | nothing is called cancelled that may be saved |
| `an import that ends behind the question…`, `a tab closed without an answer…` | a message after the tab is gone |
| `a page closed while Postgres writes lets it finish` | the rows are there |
| `a table of the old schema…`, `a late answer about the old connection…` | late lists and late columns change nothing |
| `another database behind the connection…` | no table is chosen, and nothing is deleted |
| `warnings about one table…`, `a refusal is gone…` | neither belongs to another table |
| `other tables are named as they are at the review…`, `a column that came after…`, `a connection that was changed elsewhere…`, `a new name of the connection…` | what is confirmed is what the import does, also when something changed since the table was chosen |
| `the question gives the focus back…`, `a key that is held…` | the same for every dialog |
| `replacing the rows says what happens to other tables` | the sentences in the review and in the question, and that they come true |
| `a double click or a key that is held…`, `what is confirmed behind a question…` | only what was reviewed runs |
| `another file is asked for…`, `a window that becomes narrow…` | the dialog opens, the old file is not ready again, and no file is lost |
| `a first row that is too long…`, `a preview that is too long…`, `a byte order mark counts…` | words and fallbacks of the preview |
| `the focus stays…` | after "Read it as…", "Try again" and scrolling many columns |

## Task 8: finish

**State on 2026-12-24:** done. `scripts/budgets.mjs` stays within every limit. The first page load is 280.8 KB with the fonts, and the limit is 300 KB.

- [x] Extend `a11y.spec.ts`: choices with warnings, review, progress, result, invalid rows.
- [x] Look at the screen in both themes, wide and narrow, and correct it.
- [x] Measure the first page load before and after.
- [x] Run `scripts/budgets.mjs`.
- [x] Update `docs/ARCHITECTURE.md` and the roadmap.

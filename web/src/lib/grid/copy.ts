import { app } from "../app.svelte";
import { api, wordless, type Cell, type Column } from "../api";
import type { Shown } from "./cells.svelte";
import { copyLater, remember } from "./clipboard";
import { isPlainDate } from "./dates";
import { noted, settle, soFar } from "./notice";
import { range } from "./scroll";
import type { GridState } from "./state.svelte";
import { sizeInCopy, toTsv } from "./text";

const MOST_ROWS = 10_000;
/** What the server reads in full at a time. */
const MOST_LONG = 500;
const MOST_BYTES = 10 * 1024 * 1024;

export type CopyFormat = "csv" | "json" | "insert";

interface How {
  /** Tab-separated when it is not given. */
  as?: CopyFormat;
  /** Whether the whole rows are copied, and not only the selected cells. */
  rows?: boolean;
  headers?: boolean;
}

/** Copies the selected cells as they are on screen, staged values included. Copies all of them or nothing. */
export const copy = (grid: GridState, how: How = {}) => noted(grid.of.tab, copyCells(grid, how));

async function copyCells(grid: GridState, how: How) {
  const stop = new AbortController();
  const { tab, result } = grid.of;
  const asked = soFar();
  const chosen = grid.selection.places(how.rows).map((column) => result.columns[column]);
  // Postgres computes the values of generated columns again, but not these.
  const without = how.as === "insert" ? chosen.find((column) => column?.fill === "identity") : undefined;
  const made = collect(grid, how, stop.signal).catch((e) => {
    throw stop.signal.aborted ? new Error(`Nothing was copied, because ${stop.signal.reason}.`) : e;
  });
  const isNewest = await copyLater(tab.waitFor(() => made, (why) => stop.abort(why)).then(({ text }) => text));
  if (!isNewest) return;
  const { text, cells } = await made;
  if (cells) remember(isNewest, text, cells);
  app.remark = without ? `Copied without "${without.name}". Postgres gives the new rows numbers of its own.` : null;
  settle(tab, asked);
}

async function collect(grid: GridState, how: How, signal: AbortSignal): Promise<{ text: string; cells?: (string | null)[][] }> {
  const { of, cells, selection } = grid;
  const { as, headers } = how;
  const { result, table } = of;
  if (!cells.total) {
    if (result.broken) throw new Error(`Nothing was copied. ${result.broken}`);
    if (result.end === undefined) throw new Error("Nothing was copied, because no rows are here yet.");
  }
  // A file can still tell how many rows there are. On the clipboard, that is of no use.
  if (!result.columns.length) throw new Error("There are no columns to copy.");
  if (!cells.total) {
    if (!as || as === "insert") throw new Error("There are no rows to copy.");
    return { text: await encode(as, result.columns, [], signal) };
  }
  const { top, bottom } = selection.range;
  const chosen = selection.places(how.rows);
  // A file has only the selected columns.
  const instead = chosen.length > selection.places().length ? "select all columns of these rows and export the selection" : "export the selection";
  const tooMuch = (most: string) => new Error(`Copy up to ${most} at a time, or ${instead}.`);
  if (bottom - top >= MOST_ROWS) throw tooMuch("10,000 rows");
  // These changes are in the copy, whatever is staged or shown while it waits.
  const changes = table?.changes;
  const moved = cells.watch();
  await cells.load(top, bottom, "Nothing was copied", signal);
  // Another action whose rows came with these may have gone first, and have taken new rows away.
  let why = moved();
  if (why) throw new Error(`Nothing was copied, because ${why}.`);
  // More rows can be added while long values are read.
  const { lead } = cells;
  const left = cells.stay();
  // Postgres takes no value for these from an `INSERT`, or only when it insists.
  const filled = (column: number) => /generated|identity/.test(result.columns[column]!.fill ?? "");
  const places = chosen.filter((column) => as !== "insert" || !filled(column));
  if (!places.length) throw new Error("Nothing was copied, because Postgres itself fills all of the selected columns.");
  const columns = places.map((column) => result.columns[column]!);
  const names = columns.map(({ name }) => (as === "json" ? name : as && as !== "csv" ? "" : undefined));
  /** Of the copied cells, counted from 0. */
  const staged = (row: number, column: number) => table?.value(result, top + row, places[column]!, changes);
  let size = 0;
  const shown = range(top, bottom + 1).map((row) => {
    const values = places.map((column) => cells.current(row, column, changes));
    values.forEach((cell, i) => (size += sizeInCopy(cell, names[i])));
    if (size > MOST_BYTES) throw tooMuch("10 MB");
    return values;
  });
  if (as === "insert") checkDates(columns, shown, staged);
  const rows = await inFull(of, shown, range(top - lead, bottom + 1 - lead), places, tooMuch, signal, "Nothing was copied");
  why = left();
  if (why) throw new Error(`Nothing was copied, because ${why}.`);
  if (as === "insert") {
    // A cell of a new row that has no value yet is not NULL.
    const open = (row: number, column: number) => top + row < lead && staged(row, column) === undefined;
    const given = rows.map((row, i) => row.map((value, j) => (open(i, j) ? { default: true } : value)));
    const { schema, name } = table!.object;
    return { text: await encode(as, columns, given, signal, { table: { schema, name }, styles: result.styles }) };
  }
  if (as) return { text: await encode(as, columns, rows, signal) };
  // A single value mostly goes to other programs, which want it without quotes.
  if (rows.length === 1 && columns.length === 1 && !headers) return { text: rows[0]![0] ?? "", cells: rows };
  const all = headers ? [columns.map(({ name }) => name), ...rows] : rows;
  return { text: toTsv(all), cells: all };
}

/** Asks for something that is all here or nothing. Behind some proxies, an answer can end early without an error. */
async function whole<T extends object>(path: string, body: unknown, signal: AbortSignal): Promise<T> {
  const answer = await api<T | undefined>("POST", path, body, { signal });
  if (!answer) throw wordless(200);
  return answer;
}

/** The text of a file with these rows. */
async function encode(format: CopyFormat, columns: Column[], rows: unknown[][], signal: AbortSignal, more = {}) {
  const body = { format, name: "copy", clipboard: true, columns, rows, ...more };
  return (await whole<{ text: string }>("/export", body, signal)).text;
}

/** Refuses dates that a user has typed in a way that could mean another day where they are pasted. */
function checkDates(columns: Column[], rows: Cell[][], staged: (row: number, column: number) => string | null | undefined) {
  columns.forEach(({ name, typeName, dates }, column) => {
    if (!dates) return;
    for (const row of rows.keys()) {
      const text = staged(row, column);
      if (text == null || isPlainDate(text, typeName)) continue;
      const short = text.length > 40 ? `${text.slice(0, 40)}…` : text;
      throw new Error(`Nothing was copied, because "${short}" in the column "${name}" could mean something else in another session. Apply the change first.`);
    }
  });
}

/** Reads the values that are here only in part. `numbers` are those of the rows in the result, and `places` the columns there. */
export async function inFull(
  { tab, result }: Shown, rows: Cell[][], numbers: number[], places: number[], tooMuch: (most: string) => Error, signal: AbortSignal,
  nothing: string,
): Promise<(string | null)[][]> {
  const isLong = (cell: Cell) => cell !== null && typeof cell === "object";
  const wanted = rows
    .map((row, i) => ({ row, number: numbers[i]!, columns: row.flatMap((cell, column) => (isLong(cell) ? [column] : [])) }))
    .filter(({ columns }) => columns.length);
  if (wanted.length) {
    const count = wanted.reduce((sum, { columns }) => sum + columns.length, 0);
    if (count > MOST_LONG) throw tooMuch(`${MOST_LONG} long values`);
    await tab.settled();
    if (!result.canOpenCells) {
      throw new Error(`${nothing}, because the result is closed and only the start of its long values is here.`);
    }
    const path = `/tabs/${tab.id}/results/${result.resultId}/cells`;
    const wish = wanted.map(({ number, columns }) => ({ row: number, columns: columns.map((column) => places[column]!) }));
    const { values } = await whole<{ values: (string | null)[][] }>(path, { cells: wish }, signal);
    wanted.forEach(({ row, columns }, i) => columns.forEach((column, j) => (row[column] = values[i]![j]!)));
  }
  return rows as (string | null)[][];
}

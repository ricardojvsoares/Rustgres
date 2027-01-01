import type { Cell } from "../api";
import { act, aim, changed, checkCount, number, type Aim, type Words } from "./action";
import { MOST_PASTED } from "./clipboard";
import { inFull } from "./copy";
import { range } from "./scroll";
import type { GridState } from "./state.svelte";

const more = "For more, use SQL.";
const FILL: Words = { verb: "Fill", done: "filled", more };
const CHANGE: Words = { verb: "Change", done: "changed", more };
const DUPLICATE: Words = { verb: "Duplicate", done: "duplicated", more };

/** Copies the top row of the selection to the rows below it. */
export async function fillDown(grid: GridState, before: Promise<void>) {
  const at = aim(grid);
  const { top, bottom, left, right } = at.chosen;
  const height = bottom - top;
  const width = right - left + 1;
  await act(grid, FILL, before, at, async (signal) => {
    if (!height) throw new Error("Nothing was filled. Select the row to copy and the rows below it.");
    checkCount(FILL, height, width);
    await grid.cells.load(top, bottom, "Nothing was filled", signal);
    const { table } = grid.of;
    const places = range(left, right + 1).filter((column) => table!.column(column)!.writable);
    const [values] = await valuesOf(grid, FILL, [top], places, height, signal);
    checkSource(grid, FILL, at, [top], places);
    const line = Array<string | null | undefined>(width).fill(undefined);
    places.forEach((column, i) => (line[column - left] = values![i]));
    return { top: top + 1, left, height, width, added: 0, lines: [line] };
  });
}

/** Fails when these are too many cells, or the value is too much for all of them. */
export function checkAll({ top, bottom, left, right }: GridState["selection"]["range"], value: string | null) {
  const height = bottom - top + 1;
  const width = right - left + 1;
  checkCount(CHANGE, height, width);
  checkSize(CHANGE, (value?.length ?? 0) * height * width);
}

/** Writes one value to all selected cells. */
async function change(grid: GridState, value: string | null, before: Promise<void>, at: Aim) {
  const { top, bottom, left, right } = at.chosen;
  const height = bottom - top + 1;
  const width = right - left + 1;
  await act(grid, CHANGE, before, at, async (signal) => {
    checkAll(at.chosen, value);
    await grid.cells.load(top, bottom, "Nothing was changed", signal);
    return { top, left, height, width, added: 0, lines: [Array(width).fill(value)] };
  });
}

export async function setNull(grid: GridState, before: Promise<void>) {
  if (grid.cells.total) await change(grid, null, before, aim(grid));
}

/** Opens the editor for a value that goes into all selected cells. */
export async function editAll({ of: { result, table }, selection, editing }: GridState) {
  // Nobody should type first and then be told.
  checkAll(selection.range, null);
  if (table!.state(result, selection.cursor.row) === "removed") {
    throw new Error("Nothing was changed, because the row with the cursor is marked as deleted.");
  }
  await editing.edit(undefined, true);
}

/**
 * Writes what the editor held to all selected cells. If that fails, the editor opens again with the text, and is still
 * for all of them. The `old` value, which it began with, says which line endings the text gets.
 */
export async function setAll(grid: GridState, value: string | null, old: string | null, stays: boolean, before: Promise<void>) {
  const { of, selection, editing, view } = grid;
  const { row, column } = selection.cursor;
  // Who went on elsewhere keeps the focus there.
  const at = aim(grid, stays ? undefined : () => {});
  try {
    await change(grid, value, before, at);
  } catch (e) {
    // What is in the editor would be written there, over what the user did later. A deletion counts as well.
    const isSame = !at.moved() && selection.moves === at.moves
      && !of.table!.wasChanged(at.later!, at.result, row, [of.table!.column(column)!.name]);
    const isFree = stays && !editing.open && document.activeElement === view.box;
    if (value !== null && isSame && isFree) editing.open = { value: old, typed: value, all: true };
    throw e;
  }
}

/** Adds new rows with the values of the selected ones. */
export async function duplicate(grid: GridState, before: Promise<void>) {
  const { of, cells } = grid;
  const at = aim(grid);
  const { top, bottom } = at.chosen;
  await act(grid, DUPLICATE, before, at, async (signal) => {
    const { columns, primaryKey } = of.table!.meta!;
    const width = columns.length;
    checkCount(DUPLICATE, bottom - top + 1, width);
    await cells.load(top, bottom, "Nothing was duplicated", signal);

    const rows = range(top, bottom + 1).filter((row) => of.table!.state(at.result, row) !== "removed");
    const removed = bottom + 1 - top - rows.length;
    if (!rows.length) {
      throw new Error(`Nothing was duplicated, because ${removed === 1 ? "this row is" : "all of these rows are"} marked as deleted.`);
    }
    const keys = primaryKey.map((name) => columns.find((column) => column.name === name)!);
    // Any other default would silently give another key than the one that was copied.
    const [made, copied] = [keys.filter((key) => key.made), keys.filter((key) => !key.made && key.writable)];
    const places = range(0, width).filter((i) => columns[i]!.writable && !made.includes(columns[i]!));
    const values = await valuesOf(grid, DUPLICATE, rows, places, 1, signal);
    checkSource(grid, DUPLICATE, at, range(top, bottom + 1), places);
    const lines = values.map((row) => {
      const line = Array<string | null | undefined>(width).fill(undefined);
      places.forEach((column, i) => (line[column] = row[i]));
      return line;
    });

    const height = rows.length;
    const remarks: string[] = [];
    if (removed) remarks.push(`${number(removed)} ${removed === 1 ? "row is marked as deleted and was" : "rows are marked as deleted and were"} not duplicated.`);
    const names = (of: typeof keys, word: string) => of.map(({ name }) => name).join(` ${word} `);
    if (made.length && keys.length > 1) {
      // Also when Postgres makes all of them: a function of the user's own can give the same value each time.
      const others = copied.length ? `${names(copied, "and")} ${copied.length === 1 ? "is" : "are"} copied, and ` : "";
      remarks.push(`Of the key, ${others}Postgres makes ${names(made, "and")}.`);
    } else if (copied.length) {
      remarks.push(`Change ${names(copied, "or")} in the new ${height === 1 ? "row" : "rows"} before you apply, because two rows cannot have the same key.`);
    }
    const said = `${number(height)} ${height === 1 ? "row" : "rows"} duplicated.`;
    return { top: cells.lead, left: 0, height, width, added: height, lines, remarks, said, select: true };
  });
}

/**
 * The values of some rows as they are on screen, long ones in full. `undefined` stands for a cell of a new row
 * that has none yet. They are to be written so many `times`.
 */
async function valuesOf(grid: GridState, words: Words, rows: number[], places: number[], times: number, signal: AbortSignal) {
  const { of, cells } = grid;
  const shown = rows.map((row) => places.map((column) => cells.current(row, column)));
  checkSize(words, sizeOf(shown) * times, shown.flat().some((cell) => cell !== null && typeof cell === "object"));
  const tooMuch = (most: string) => new Error(`${words.verb} up to ${most} at a time. ${words.more}`);
  const full = await inFull(of, shown, rows.map((row) => row - cells.lead), places, tooMuch, signal, `Nothing was ${words.done}`);
  checkSize(words, sizeOf(full) * times);
  return full.map((values, i) => values.map((value, j) => (cells.isOpen(rows[i]!, places[j]!) ? undefined : value)));
}

/**
 * Fails when the user has changed one of the cells to copy since that was asked for, or deleted its row. The copies
 * would differ from what is on screen.
 */
function checkSource({ of }: GridState, words: Words, { result, later }: Aim, rows: number[], places: number[]) {
  const names = places.map((column) => of.table!.column(column)!.name);
  if (rows.some((row) => of.table!.wasChanged(later!, result, row, names))) throw changed(words.done);
}

/** How many characters these are, or at least are: what is a character here has at most three bytes. */
const sizeOf = (rows: Cell[][]) =>
  rows.flat().reduce<number>((sum, cell) => sum + (cell === null ? 0 : typeof cell === "string" ? cell.length : Math.ceil(cell.bytes / 3)), 0);

function checkSize({ verb, more }: Words, size: number, isLeast = false) {
  if (size > MOST_PASTED) throw new Error(`${verb} up to 4 million characters at a time. These are ${isLeast ? "at least " : ""}${number(size)}. ${more}`);
}

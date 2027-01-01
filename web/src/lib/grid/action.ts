import { tick } from "svelte";
import { app } from "../app.svelte";
import type { Later, Line } from "../staging";
import type { Table } from "../table.svelte";
import type { Shown } from "./cells.svelte";
import { range } from "./scroll";
import { settle, soFar, warn } from "./notice";
import type { GridState } from "./state.svelte";

// What pasting, filling and the other actions on many cells share: all of one is staged, or nothing is.

const MOST_ROWS = 10_000;
const MOST_CELLS = 100_000;

/** What an action is called in messages, such as "Fill" and "filled", and what to do beyond its limits. */
export interface Words {
  verb: string;
  done: string;
  more: string;
}

/** What an action writes: cells from `top` and `left` on. New rows are counted first, then those of the result. */
export interface Write {
  top: number;
  left: number;
  /** The rows that are added are part of it, and the last ones. */
  height: number;
  width: number;
  added: number;
  /**
   * One for each row, or a single one for all. A shorter line leaves the other cells as they are. `undefined`
   * stands for a cell of a new row that has no value yet.
   */
  lines: readonly (readonly (string | null | undefined)[])[];
  /** What else the user should know. */
  remarks?: string[];
  /** What a screen reader says, when that is not how many cells there were. */
  said?: string;
  /** Whether the cells are selected afterwards, unless the user went on. */
  select?: boolean;
}

export const number = (value: number) => value.toLocaleString("en");
export const some = (count: number, what: string) => `${number(count)} ${what}${count === 1 ? "" : "s"}`;

/** Where an action was asked for. Later the cursor can be elsewhere. */
export type Aim = ReturnType<typeof aim>;
export function aim({ of, cells, selection, view }: GridState, focus = view.focusLater()) {
  return {
    tab: of.tab, table: of.table, result: of.result, lead: cells.lead, moved: cells.watch(), later: of.table?.noteLater(),
    chosen: { ...selection.range }, moves: selection.moves, focus, asked: soFar(),
  };
}

/** Whether these rows can be edited. Says why when they cannot. */
export function canEdit({ of: { tab, table } }: GridState): boolean {
  if (!table?.editable) warn(tab, table?.reason ?? "These rows cannot be edited.");
  return !!table?.editable;
}

export function checkCount({ verb, more }: Words, height: number, width: number) {
  const count = height * width;
  if (height <= MOST_ROWS && count <= MOST_CELLS) return;
  throw new Error(`${verb} up to 10,000 rows and 100,000 cells at a time. These are ${some(height, "row")} with ${some(count, "cell")}. ${more}`);
}

/**
 * Stages what `find` says once it is known. It is asked when `before` has ended, which never fails, and has
 * the rows here that are written. The rows must be editable. All of it is staged as one operation, or nothing is,
 * also when the user changed one of the cells since.
 */
export async function act(
  grid: GridState, words: Words, before: Promise<void>, at: Aim, find: (signal: AbortSignal) => Promise<Write>,
) {
  const { of, cells, selection, editing } = grid;
  const { tab, lead, moves } = at;
  const table = at.table!;
  const later = at.later!;
  const nothing = `Nothing was ${words.done}, because`;
  const checkRows = () => {
    const why = at.moved();
    if (why) throw new Error(`${nothing} ${why}.`);
  };
  const check = () => {
    checkRows();
    // The text that is typed there is staged by its place, which must not move.
    if (editing.open) throw new Error(`${nothing} a cell is being edited.`);
  };
  const stop = new AbortController();
  const ready = before
    .then(() => {
      stop.signal.throwIfAborted();
      // Somebody can have moved them. If they are back later, others were read.
      checkRows();
      return find(stop.signal);
    })
    .catch((e) => {
      throw stop.signal.aborted ? new Error(`${nothing} ${stop.signal.reason}.`) : e;
    });
  const wasEmpty = !cells.total;
  let write: Write;
  let staged: ReturnType<typeof stage>;
  try {
    write = await tab.waitFor(() => ready, (why) => stop.abort(why));
    check();
    staged = stage(of, table, write, words, lead, later);
  } finally {
    later.end();
  }
  // Who selected something else meanwhile goes on there. What they type next must not land in what was written.
  if (selection.moves !== moves && !wasEmpty) selection.follow(lead, write.added);
  else if (write.select) selection.select(write);
  at.focus();
  app.remark = staged.remark || null;
  settle(tab, at.asked);
  // The same words are said again only when they were gone in between.
  grid.said = "";
  await tick();
  grid.said = write.said ?? `${some(staged.written, "cell")} ${words.done}.`;
}

export const changed = (done: string) => new Error(`Nothing was ${done}, because you changed one of these cells meanwhile.`);

/** Writes the lines there, all at once. Returns how many cells that were, and what the user should know. */
function stage({ result }: Shown, table: Table, { top, left, height, width, added, lines, remarks = [] }: Write, { done }: Words, lead: number, later: Later) {
  const columns = range(left, left + width).map((column) => table.column(column)!);
  const kept = columns.map((_, i) => i).filter((i) => columns[i]!.writable);
  const filled = columns.filter(({ writable }) => !writable).map(({ name }) => name);
  if (!kept.length) throw new Error(`Nothing was ${done}, because Postgres itself sets ${filled.length === 1 ? `the column ${filled[0]}` : "all of these columns"}.`);

  let written = 0;
  let removed = 0;
  /** The columns without a value for the rows that are stored. They cannot go back to a default. */
  const open = new Set<string>();
  const values = range(0, height).map((i): Line => {
    const line = lines.length === 1 ? lines[0]! : lines[i]!;
    const isNew = i >= height - added || top + i < lead;
    const isRemoved = !isNew && table.state(result, top + i) === "removed";
    if (isRemoved) removed++;
    const given: [string, string | null | undefined][] = [];
    for (const column of kept) {
      if (column >= line.length || isRemoved) continue;
      const { name, nullable } = columns[column]!;
      const value = line[column];
      if (value === undefined && !isNew) {
        open.add(name);
        continue;
      }
      // What cannot be NULL gets the default, as in a new row that nobody has typed in.
      given.push([name, value === null && isNew && !nullable ? undefined : value]);
      written++;
    }
    const isThere = !isRemoved && i < height - added;
    if (isThere && table.wasChanged(later, result, top + i, given.map(([name]) => name))) throw changed(done);
    return Object.fromEntries(given);
  });
  if (open.size && !written) throw new Error(`Nothing was ${done}, because the first selected row has no value here yet.`);
  table.write(result, top, values.slice(0, height - added), values.slice(height - added), later);

  const remark = [
    filled.length && `${done[0]!.toUpperCase()}${done.slice(1)} without ${filled.join(", ")}, because Postgres sets ${filled.length === 1 ? "this column" : "these columns"} itself.`,
    removed && `${some(removed, "row")} ${removed === 1 ? "is" : "are"} marked as deleted and stayed so.`,
    open.size && `The first selected row has no value for ${[...open].join(", ")} yet, so stored rows keep theirs.`,
    ...remarks,
    written && table.filter && "Once this is applied, the filter may hide some of these rows.",
  ].filter(Boolean).join(" ");
  return { written, remark };
}

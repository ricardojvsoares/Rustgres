import { tick } from "svelte";
import { app } from "../app.svelte";
import { shortcutText } from "../shortcut";
import type { Later, Line } from "../staging";
import type { Table } from "../table.svelte";
import { moved, type Shown } from "./cells.svelte";
import { cellsOf, MOST_PASTED, type Copied } from "./clipboard";
import { range } from "./scroll";
import type { GridState } from "./state.svelte";

const MOST_ROWS = 10_000;
const MOST_CELLS = 100_000;

/** Where a paste was asked for. Later the cursor can be elsewhere. */
type Aim = ReturnType<typeof aim>;

const number = (value: number) => value.toLocaleString("en");
const some = (count: number, what: string) => `${number(count)} ${what}${count === 1 ? "" : "s"}`;

/** Where a paste goes. New rows are written first, then those of the result, and the `added` lines become new rows. */
interface Place {
  top: number;
  left: number;
  /** Of what is written, the lines that are added included. */
  height: number;
  width: number;
  added: number;
  /** Whether one value fills all of it. */
  single: boolean;
}

function aim({ of, cells, selection, view }: GridState) {
  return {
    tab: of.tab, table: of.table, lead: cells.lead, isSame: cells.watch(), later: of.table?.noteLater(),
    chosen: { ...selection.range }, moves: selection.moves, focus: view.focusLater(),
  };
}

/** Pastes what the clipboard holds. Browsers allow it only right after a click or a key, and not everywhere. */
export async function pasteClipboard(grid: GridState) {
  const at = aim(grid);
  let text: string;
  try {
    text = await navigator.clipboard.readText();
  } catch {
    at.later?.end();
    // Without HTTPS there is nothing to ask. Elsewhere the user can refuse it.
    throw new Error(`Nothing was pasted, because the browser does not let Rustgres read the clipboard. Select the cell and press ${shortcutText("Ctrl+V")}.`);
  }
  await grid.paste(text, at);
}

/**
 * Stages the cells of a text where it was asked for. All of them or nothing. It begins once `before` has ended,
 * which never fails.
 */
export async function paste(grid: GridState, text: string, before: Promise<void>, at: Aim = aim(grid)) {
  try {
    await pasteAt(grid, text, before, at);
  } finally {
    at.later?.end();
  }
}

async function pasteAt(grid: GridState, text: string, before: Promise<void>, { tab, table, lead, isSame, later, chosen, moves, focus }: Aim) {
  const { of, cells, selection, editing } = grid;
  // With the tab, everything that could be changed is gone.
  if (tab.closed) return;
  if (!table?.editable) {
    app.notice = table?.reason ?? "These rows cannot be edited.";
    return;
  }
  const lines = read(text);
  const check = () => {
    if (!isSame()) throw moved("Nothing was pasted", table);
    // The text that is typed there is staged by its place, which must not move.
    if (editing.open) throw new Error("Nothing was pasted, because a cell is being edited.");
    // It would not show what is pasted, which would be lost when the others are applied.
    if (table.review) throw new Error("Nothing was pasted, because the review was opened meanwhile.");
  };
  const stop = new AbortController();
  const find = async () => {
    await before;
    stop.signal.throwIfAborted();
    return place(grid, chosen, lines, stop.signal);
  };
  const ready = find().catch((e) => {
    throw stop.signal.aborted ? new Error(`Nothing was pasted, because ${stop.signal.reason}.`) : e;
  });
  const at = await tab.waitFor(() => ready, (why) => stop.abort(why));
  check();
  const wasEmpty = !cells.total;
  const { written, remark } = stage(of, table, at, lines, lead, later!);
  // Who selected something else meanwhile goes on there. What they type next must not land in what was pasted.
  if (wasEmpty || selection.moves === moves) selection.select(at);
  else selection.follow(lead, at.added);
  focus();
  app.remark = remark || null;
  // The same words are said again only when they were gone in between.
  grid.said = "";
  await tick();
  grid.said = `${some(written, "cell")} pasted.`;
}

function read(text: string): Copied {
  if (!text) throw new Error("Nothing was pasted, because the clipboard holds no text. To empty cells, choose Set NULL.");
  if (text.length > MOST_PASTED) {
    throw new Error(`Paste up to 4 million characters at a time. These are ${number(text.length)}. For more, import a file.`);
  }
  return cellsOf(text);
}

/** Finds out where the lines go, and has those rows here. Fails when they do not fit, or are too many. */
async function place({ of, cells }: GridState, chosen: Aim["chosen"], lines: Copied, signal: AbortSignal): Promise<Place> {
  const { result } = of;
  if (!cells.total && result.end === undefined) throw new Error("Nothing was pasted, because no rows are here yet.");
  const lead = cells.lead;
  const columns = result.columns.length;
  const width = lines.reduce((most, line) => Math.max(most, line.length), 0);
  const single = lines.length === 1 && width === 1;
  const at: Place = { top: chosen.top, left: chosen.left, height: lines.length, width, added: 0, single };
  // Without a row, there is no selection either.
  if (!cells.total) Object.assign(at, { top: 0, left: 0, added: at.height });
  // One value fills what is selected.
  else if (single) Object.assign(at, { height: chosen.bottom - chosen.top + 1, width: chosen.right - chosen.left + 1 });
  else if (at.top < lead) at.added = Math.max(0, at.top + at.height - lead);

  const count = at.height * at.width;
  if (at.height > MOST_ROWS || count > MOST_CELLS) {
    throw new Error(`Paste up to 10,000 rows and 100,000 cells at a time. These are ${some(at.height, "row")} with ${some(count, "cell")}. For more, import a file.`);
  }
  const size = single ? (lines[0]![0]?.length ?? 0) * count : 0;
  if (size > MOST_PASTED) {
    throw new Error(`Paste up to 4 million characters at a time. In ${some(count, "cell")}, this value has ${number(size)}.`);
  }
  const fits = () => {
    const wide = columns - at.left;
    // New rows are added for what is too long, and the end of the others may not be known yet.
    const high = at.added || result.total === undefined ? Infinity : cells.total - at.top;
    if (at.width <= wide && at.height <= high) return;
    const [these, left] = high === Infinity
      ? [some(at.width, "column"), `${some(wide, "column")} ${wide === 1 ? "is" : "are"}`]
      : [`${some(at.height, "row")} and ${some(at.width, "column")}`, `${some(high, "row")} and ${some(wide, "column")} are`];
    const way = at.height > high ? " For new rows, choose Add row and paste there." : "";
    throw new Error(`${these} do not fit here: ${left} left. Nothing was pasted.${way}`);
  };
  fits();
  const bottom = at.top + at.height - 1;
  if (!at.added && bottom >= lead) {
    const isSame = cells.watch();
    await cells.load(at.top, bottom, "Nothing was pasted", signal).catch((e) => {
      // Only now the end is known. Other rows that are shown meanwhile say nothing about it.
      if (isSame()) fits();
      throw e;
    });
  }
  return at;
}

/** Writes the lines there, all at once. Returns how many cells that were, and what the user should know. */
function stage({ result }: Shown, table: Table, { top, left, height, width, added, single }: Place, lines: Copied, lead: number, later: Later) {
  const columns = range(left, left + width).map((column) => table.column(column)!);
  const kept = columns.map((_, i) => i).filter((i) => columns[i]!.writable);
  const filled = columns.filter(({ writable }) => !writable).map(({ name }) => name);
  if (!kept.length) throw new Error(`Nothing was pasted, because Postgres itself sets ${filled.length === 1 ? `the column ${filled[0]}` : "all of these columns"}.`);

  let written = 0;
  let removed = 0;
  const values = range(0, height).map((i): Line => {
    const line = single ? undefined : lines[i]!;
    const isNew = i >= height - added || top + i < lead;
    // A shorter line leaves the other cells as they are.
    const given = line ? kept.filter((column) => column < line.length) : kept;
    const isThere = i < height - added;
    if (isThere && table.wasChanged(later, result, top + i, given.map((column) => columns[column]!.name))) {
      throw new Error("Nothing was pasted, because you changed one of these cells meanwhile.");
    }
    if (!isNew && table.state(result, top + i) === "removed") removed++;
    else written += given.length;
    return Object.fromEntries(given.map((column) => {
      const { name, nullable } = columns[column]!;
      const value = line ? line[column]! : lines[0]![0]!;
      // What cannot be NULL gets the default, as in a new row that nobody has typed in.
      return [name, value === null && isNew && !nullable ? undefined : value];
    }));
  });
  table.write(result, top, values.slice(0, height - added), values.slice(height - added), later);

  const remark = [
    filled.length && `Pasted without ${filled.join(", ")}, because Postgres sets ${filled.length === 1 ? "this column" : "these columns"} itself.`,
    removed && `${some(removed, "row")} ${removed === 1 ? "is" : "are"} marked as deleted and stayed so.`,
    written && table.filter && "Once this is applied, the filter may hide some of these rows.",
  ].filter(Boolean).join(" ");
  return { written, remark };
}

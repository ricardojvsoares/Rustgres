import { shortcutText } from "../shortcut";
import { act, aim, canEdit, checkCount, number, some, type Aim, type Words, type Write } from "./action";
import { cellsOf, MOST_PASTED, type Copied } from "./clipboard";
import { noted } from "./notice";
import type { GridState } from "./state.svelte";

const PASTE: Words = { verb: "Paste", done: "pasted", more: "For more, import a file." };

/** Where a paste goes. New rows are written first, then those of the result, and the `added` lines become new rows. */
type Place = Omit<Write, "lines">;

/** Pastes what the clipboard holds. Browsers allow it only right after a click or a key, and not everywhere. */
export const pasteClipboard = (grid: GridState) => noted(grid.of.tab, pasteHeld(grid));

async function pasteHeld(grid: GridState) {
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
    // With the tab, everything that could be changed is gone.
    if (at.tab.closed || !canEdit(grid)) return;
    const lines = read(text);
    await act(grid, PASTE, before, at, async (signal) => {
      // One value fills all of its place.
      const isSingle = lines.length === 1 && lines[0]!.length === 1;
      const place = await find(grid, at.chosen, lines, isSingle, signal);
      return { ...place, lines: isSingle ? [Array(place.width).fill(lines[0]![0])] : lines };
    });
  } finally {
    at.later?.end();
  }
}

function read(text: string): Copied {
  if (!text) throw new Error("Nothing was pasted, because the clipboard holds no text. To empty cells, choose Set NULL.");
  if (text.length > MOST_PASTED) {
    throw new Error(`Paste up to 4 million characters at a time. These are ${number(text.length)}. For more, import a file.`);
  }
  return cellsOf(text);
}

/** Finds out where the lines go, and has those rows here. Fails when they do not fit, or are too many. */
async function find({ of, cells }: GridState, chosen: Aim["chosen"], lines: Copied, single: boolean, signal: AbortSignal): Promise<Place> {
  const { result } = of;
  if (!cells.total && result.end === undefined) throw new Error("Nothing was pasted, because no rows are here yet.");
  const lead = cells.lead;
  const columns = result.columns.length;
  const width = lines.reduce((most, line) => Math.max(most, line.length), 0);
  const at: Place = { top: chosen.top, left: chosen.left, height: lines.length, width, added: 0, select: true };
  // Without a row, there is no selection either.
  if (!cells.total) Object.assign(at, { top: 0, left: 0, added: at.height });
  // One value fills what is selected.
  else if (single) Object.assign(at, { height: chosen.bottom - chosen.top + 1, width: chosen.right - chosen.left + 1 });
  else if (at.top < lead) at.added = Math.max(0, at.top + at.height - lead);

  checkCount(PASTE, at.height, at.width);
  const count = at.height * at.width;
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
    const moved = cells.watch();
    await cells.load(at.top, bottom, "Nothing was pasted", signal).catch((e) => {
      // Only now the end is known. Other rows that are shown meanwhile say nothing about it.
      if (!moved()) fits();
      throw e;
    });
  }
  return at;
}

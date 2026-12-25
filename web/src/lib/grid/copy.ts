import type { Cell } from "../api";
import { app } from "../app.svelte";
import { range } from "./scroll";
import type { GridState } from "./state.svelte";
import { copyText, toTsv } from "./text";

/** Copies the selected cells, or their whole rows. */
export async function copy({ of, cells, selection }: GridState, { rows: whole = false, headers = false } = {}) {
  if (!cells.total) return;
  const { top, bottom } = selection.range;
  const [left, right] = whole ? [0, of.result.columns.length - 1] : [selection.range.left, selection.range.right];
  if (bottom - top >= 10_000) {
    app.notice = "Copy up to 10,000 rows at a time, or export the result.";
    return;
  }
  if (!(await cells.load(top, bottom, "Nothing was copied"))) return;
  if (top === bottom && left === right && !headers) {
    const { value, incomplete } = await cells.full(top, left);
    if (incomplete) app.notice = "Only the start of this value was available to copy.";
    return copyText(value ?? "");
  }
  const rows: Cell[][] = [];
  for (let row = top; row <= bottom; row++) {
    rows.push(range(left, right + 1).map((column) => cells.current(row, column)));
  }
  if (rows.flat().some((cell) => cell !== null && typeof cell === "object")) {
    app.notice = "Long values were copied only in part. Copy them one at a time, or export the result.";
  }
  if (headers) rows.unshift(range(left, right + 1).map((column) => of.result.columns[column]!.name));
  await copyText(toTsv(rows));
}

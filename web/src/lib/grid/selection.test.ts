import { expect, test } from "vitest";
import type { Cells, Shown } from "./cells.svelte";
import { Selection } from "./selection.svelte";
import type { Viewport } from "./viewport.svelte";

/** A grid with `lead` new rows above, `total` rows with them, and so many columns. */
function select(from: [number, number], to: [number, number], { lead = 0, total = 100, columns = 5 } = {}) {
  const of = { result: { columns: Array(columns).fill({}) } } as unknown as Shown;
  const cells = { lead, total };
  const selection = new Selection(of, cells as Cells, { reveal() {} } as unknown as Viewport);
  selection.move(...from, false);
  selection.move(...to, true);
  return { selection, cells };
}

test("a selection names its first row, its rows and its columns, however it was made", () => {
  const expected = { first: 3, rows: 5, added: 0, columns: [1, 2] };
  expect(select([3, 1], [7, 2]).selection.selected()).toEqual(expected);
  expect(select([7, 2], [3, 1]).selection.selected()).toEqual(expected);
  expect(select([0, 0], [0, 0]).selection.selected()).toEqual({ first: 0, rows: 1, added: 0, columns: [0] });
  const { selection } = select([0, 0], [0, 0]);
  selection.selectRow(99, false);
  expect(selection.selected()).toEqual({ first: 99, rows: 1, added: 0, columns: [0, 1, 2, 3, 4] });
});

test("new rows are only counted, and do not shift the others", () => {
  const at = (top: number, bottom: number) => select([top, 0], [bottom, 0], { lead: 3 }).selection.selected();
  expect(at(0, 2)).toEqual({ first: 0, rows: 0, added: 3, columns: [0] });
  expect(at(2, 3)).toEqual({ first: 0, rows: 1, added: 1, columns: [0] });
  expect(at(3, 3)).toEqual({ first: 0, rows: 1, added: 0, columns: [0] });
  expect(at(1, 9)).toEqual({ first: 0, rows: 7, added: 2, columns: [0] });
  expect(at(5, 9)).toEqual({ first: 2, rows: 5, added: 0, columns: [0] });
});

test("nothing is selected where nothing is", () => {
  expect(select([0, 0], [0, 0], { total: 0 }).selection.selected()).toBeUndefined();
  expect(select([0, 0], [2, 0], { columns: 0 }).selection.selected()).toBeUndefined();
  // New rows were taken away again, and the cursor still stands where the last ones were.
  const { selection, cells } = select([8, 0], [9, 0], { lead: 2, total: 10 });
  Object.assign(cells, { lead: 0, total: 8 });
  expect(selection.selected()).toBeUndefined();
  Object.assign(cells, { lead: 1, total: 9 });
  expect(selection.selected()).toEqual({ first: 7, rows: 1, added: 0, columns: [0] });
});

test("a selection follows its rows when others above are added or taken away", () => {
  const after = (from: number, by: number, total = 100) => {
    const { selection, cells } = select([8, 1], [6, 2]);
    cells.total = total;
    selection.follow(from, by);
    const { top, bottom, left, right } = selection.range;
    expect([selection.cursor, left, right]).toEqual([{ row: top, column: 2 }, 1, 2]);
    return [top, bottom];
  };
  expect(after(2, 3)).toEqual([9, 11]);
  expect(after(6, 3)).toEqual([9, 11]);
  expect(after(7, 3)).toEqual([6, 11]);
  expect(after(9, 3)).toEqual([6, 8]);
  expect(after(2, -3)).toEqual([3, 5]);
  // Rows of its own are gone as well.
  expect(after(5, -3)).toEqual([5, 5]);
  expect(after(0, -3, 4)).toEqual([3, 3]);
  expect(after(0, -8, 0)).toEqual([0, 0]);
});

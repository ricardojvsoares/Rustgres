import { beforeEach, expect, test, vi } from "vitest";
import type { Column } from "../api";
import { Result } from "../result.svelte";
import type { Tab } from "../tab.svelte";
import { Table } from "../table.svelte";
import { Cells, type Shown } from "./cells.svelte";
import { Editing } from "./editing.svelte";
import { Selection } from "./selection.svelte";
import { GridState } from "./state.svelte";
import type { Viewport } from "./viewport.svelte";

vi.mock("../app.svelte", () => ({ app: { notice: null }, ask: vi.fn(), report: vi.fn() }));
vi.mock("../preferences.svelte", () => ({ preferences: {} }));

const COLUMNS = [{ name: "id", typeName: "int4", writable: true }, { name: "a", typeName: "text", writable: true }] as unknown as Column[];

let of: Shown;
let table: Table;
let editing: Editing;
/** Lets the rows arrive that an action waits for. */
let arrive: () => void;

/** A grid of an editable table with two rows, both selected. Actions wait until the rows `arrive`. */
beforeEach(() => {
  const tab = { id: "t" } as Tab;
  const result = new Result("", tab);
  result.columns = COLUMNS;
  result.finish([["1", "x", "7"], ["2", "y", "8"]], "all", 2, 1, true);
  tab.shown = result;
  table = new Table(() => tab, { oid: 1, kind: "table", schema: "public", name: "t" } as Table["object"]);
  Object.assign(table, { editable: true, meta: { columns: COLUMNS, primaryKey: ["id"] } });
  of = { tab, result, table };
  const view = { reveal() {}, focus() {}, focusLater: () => () => {} } as unknown as Viewport;
  const cells = new Cells(of);
  const { load } = cells;
  cells.load = async (...rows) => {
    await new Promise<void>((resolve) => (arrive = resolve));
    return load.apply(cells, rows);
  };
  const selection = new Selection(of, cells, view);
  selection.move(0, 0, false);
  selection.move(1, 1, true);
  editing = new Editing(of, cells, selection, view);
});

for (const [name, act, kinds] of [
  ["Delete row", () => editing.deleteRows(), { deleted: 2, changed: 0, new: 0 }],
  ["Set NULL", () => editing.setNull(), { deleted: 0, changed: 2, new: 0 }],
] as const) {
  test(`"${name}" that waited for rows changes nothing under a review`, async () => {
    const done = act();
    arrive();
    await done;
    expect(table.kinds).toEqual(kinds);

    const { changes } = table;
    const late = act();
    table.review = ["statement"];
    arrive();
    await expect(late).rejects.toThrow("Nothing was changed, because the review was opened meanwhile.");
    expect(table.changes).toEqual(changes);
  });
}

test("a grid says whether a cell is being edited", () => {
  const { editing: cell, tools } = new GridState(of, "grid");
  expect(tools.isEditing()).toBe(false);
  cell.open = { value: "x" };
  expect(tools.isEditing()).toBe(true);
  cell.done(undefined, "elsewhere");
  expect(tools.isEditing()).toBe(false);
});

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
let cells: Cells;
let selection: Selection;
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
  cells = new Cells(of);
  const { load } = cells;
  cells.load = async (...rows) => {
    await new Promise<void>((resolve) => (arrive = resolve));
    return load.apply(cells, rows);
  };
  selection = new Selection(of, cells, view);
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

for (const [name, act] of [["Delete row", () => editing.deleteRows()], ["Set NULL", () => editing.setNull()]] as const) {
  test(`"${name}" that waited for rows changes nothing while a cell is edited`, async () => {
    const late = act();
    editing.open = { value: "x" };
    arrive();
    await expect(late).rejects.toThrow("Nothing was changed, because a cell is being edited.");
    expect(table.count).toBe(0);
  });
}

test("a cell is not opened when its value arrives after the rows have moved", async () => {
  const { result, tab } = of;
  let answer = (_: Response) => {};
  vi.stubGlobal("fetch", () => new Promise<Response>((resolve) => (answer = resolve)));
  const opening = async (meanwhile: () => void) => {
    result.finish([["1", "x", "7"], ["2", { short: "y", bytes: 5000 }, "8"]], "all", 2, 1, true);
    result.resultId = 1;
    selection.move(cells.lead + 1, 1, false);
    const done = editing.edit();
    await new Promise((resolve) => setTimeout(resolve));
    meanwhile();
    answer(Response.json({ value: "long" }));
    await done;
    const { open } = editing;
    editing.open = null;
    return open;
  };
  expect(await opening(() => {})).toEqual({ value: "long" });
  // Another row is then where the cursor is.
  expect(await opening(() => table.add())).toBeNull();
  expect(await opening(() => table.remove(result, cells.lead + 1, cells.lead + 1))).toBeNull();
  table.undo(result, cells.lead + 1, 1);
  expect(await opening(() => {})).toEqual({ value: "long" });
  expect(await opening(() => (tab.shown = undefined))).toBeNull();
  vi.unstubAllGlobals();
});

test.each([[10_000, 10], [63, 1_599]])("%i rows with %i columns are written at once", (rows, columns) => {
  const { result } = of;
  const names = Array.from({ length: columns }, (_, i) => `c${i}`);
  table.meta = { ...table.meta!, primaryKey: ["c0"], columns: names.map((name) => ({ name, writable: true })) as never };
  result.finish(Array.from({ length: rows }, (_, i) => [String(i), ...names.slice(1).map(() => "x"), "7"]), "all", rows, 1, true);
  const line = Object.fromEntries(names.slice(1).map((name) => [name, "y"]));
  const began = performance.now();
  table.write(result, 0, Array.from({ length: rows }, () => line));
  expect(performance.now() - began).toBeLessThan(2000);
  expect(table.count).toBe(rows);
});

test("a column can have the name of what every object has", () => {
  const { result } = of;
  table.meta = { ...table.meta!, columns: table.meta!.columns.map((c) => (c.name === "a" ? { ...c, name: "constructor" } : c)) };
  table.add();
  table.set(result, 1, 0, "9");
  expect([table.value(result, 0, 1), table.value(result, 1, 1)]).toEqual([undefined, undefined]);
  // Undoing a cell without a change undoes its row, also when others there are changed.
  table.meta = { ...table.meta!, columns: [...table.meta!.columns, { name: "b" } as never] };
  table.set(result, 1, 2, "9");
  table.undo(result, 1, 1);
  expect(table.kinds).toEqual({ deleted: 0, changed: 0, new: 1 });
});

test("a grid says whether a cell is being edited", () => {
  const { editing: cell, tools } = new GridState(of, "grid");
  expect(tools.isEditing()).toBe(false);
  cell.open = { value: "x" };
  expect(tools.isEditing()).toBe(true);
  cell.done(undefined, "elsewhere");
  expect(tools.isEditing()).toBe(false);
});

test("a row keeps its failure until it is changed itself", () => {
  const { result } = of;
  table.add();
  table.add();
  const added = { id: table.inserts[0]!.id, touch: () => table.set(result, 0, 1, "y"), other: () => table.set(result, 1, 1, "y") };
  const stored = { id: '["1"]', touch: () => table.setNull(result, 2, 2, [1]), other: () => table.remove(result, 3, 3) };
  for (const { id, touch, other } of [added, stored]) {
    table.failed = { id, index: 0, message: "refused" };
    other();
    expect(table.failed?.id).toBe(id);
    touch();
    expect(table.failed).toBeNull();
  }
});

import { beforeEach, expect, test, vi } from "vitest";
import type { Column } from "../api";
import { Result } from "../result.svelte";
import type { Tab } from "../tab.svelte";
import { Table } from "../table.svelte";
import { Cells, type Shown } from "./cells.svelte";
import { Editing } from "./editing.svelte";
import { Selection } from "./selection.svelte";
import { PAGE } from "./pages";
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
  const tab = { id: "t", results: [], settled: async () => {} } as unknown as Tab;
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

test("\"Delete row\" that waited for rows changes nothing under a review", async () => {
  const done = editing.deleteRows(Promise.resolve());
  await soon();
  arrive();
  await done;
  expect(table.kinds).toEqual({ deleted: 2, changed: 0, new: 0 });

  const { changes } = table;
  const late = editing.deleteRows(Promise.resolve());
  await soon();
  table.review = ["statement"];
  arrive();
  await expect(late).rejects.toThrow("Nothing was changed, because the review was opened meanwhile.");
  expect(table.changes).toEqual(changes);
});

test("\"Delete row\" that waited for rows changes nothing while a cell is edited", async () => {
  const late = editing.deleteRows(Promise.resolve());
  await soon();
  editing.open = { value: "x" };
  arrive();
  await expect(late).rejects.toThrow("Nothing was changed, because a cell is being edited.");
  expect(table.count).toBe(0);
});

/** The grid of a table with two new rows and more stored ones than are here. The others come when the test says so. */
function paged() {
  const { result } = of;
  const row = (i: number) => [String(i), "x", "7"];
  result.finish(Array.from({ length: PAGE }, (_, i) => row(i)), "more", PAGE, 1, true);
  Object.assign(result, { resultId: 1, total: 2 * PAGE });
  vi.stubGlobal("document", { activeElement: null, body: {} });
  Object.assign(of.tab, { waitFor: (work: () => Promise<unknown>) => work() });
  let come!: () => void;
  const held = new Promise<void>((done) => (come = done));
  vi.stubGlobal("fetch", async (url: string) => {
    await held;
    const offset = Number(new URL(url, "http://x").searchParams.get("offset"));
    const lines = [...Array.from({ length: PAGE }, (_, i) => row(offset + i)), { type: "tx", state: "auto" }];
    return new Response(lines.map((line) => `${JSON.stringify(line)}\n`).join(""));
  });
  table.add();
  table.add();
  return { grid: new GridState(of, "grid"), come };
}
const soon = () => new Promise((resolve) => setTimeout(resolve));

const ACTIONS = [["Delete row", (grid: GridState) => grid.deleteRows()], ["Set NULL", (grid: GridState) => grid.setNull()]] as const;
test.each(ACTIONS.flatMap(([name, act]) => [
  // As many new rows as before, but not the same ones.
  [name, "another new row took the place", act, () => (table.undo(of.result, 0, 0), table.add())],
  [name, "the last new row is gone", act, () => table.undo(of.result, 1, 0)],
  // A grid that is gone sees the new tab, but still its own result, which the old tab goes on showing.
  [name, "the tab was left", act, () => Object.assign(of, { tab: { id: "u" } })],
  [name, "the grid shows another tab", act, () => {
    const tab = { id: "u" } as Tab;
    Object.assign(of, { tab, result: (tab.shown = new Result("", tab)) });
  }],
] as const))('"%s" that waited for rows changes nothing once %s', async (_, _why, act, meanwhile) => {
  const { grid, come } = paged();
  grid.selection.move(1, 1, false);
  grid.selection.move(PAGE + 5, 1, true);
  const late = act(grid);
  await soon();
  meanwhile();
  const { changes } = table;
  come();
  await expect(late).rejects.toThrow(/^Nothing was changed, because (the rows changed|you left these rows) meanwhile\.$/);
  expect(table.changes).toBe(changes);
  vi.unstubAllGlobals();
});

test("who selects something else while rows are to be deleted stays on it", async () => {
  const { grid, come } = paged();
  const { selection } = grid;
  const focus = vi.spyOn(grid.view, "focus");
  selection.move(1, 1, false);
  selection.move(PAGE + 5, 1, true);
  const late = grid.deleteRows();
  await soon();
  selection.move(PAGE + 9, 0, false);
  selection.move(PAGE + 8, 1, true);
  come();
  await late;
  await soon();
  // One new row above is gone.
  expect(table.kinds).toEqual({ deleted: PAGE + 4, changed: 0, new: 1 });
  expect(selection.range).toEqual({ top: PAGE + 7, bottom: PAGE + 8, left: 0, right: 1 });
  expect(selection.cursor).toEqual({ row: PAGE + 7, column: 1 });
  // The button that was pressed may have the focus still.
  expect(focus).toHaveBeenCalledOnce();
  vi.unstubAllGlobals();
});

test("a jump that waits leaves the cursor to who went on", async () => {
  const jump = async (go: (grid: GridState) => Promise<void>, meanwhile: (grid: GridState) => void) => {
    table.inserts.forEach(() => table.undo(of.result, 0, 0));
    const { grid, come } = paged();
    Object.assign(of.result, { total: undefined });
    vi.spyOn(grid.view, "scrollTo").mockResolvedValue();
    vi.stubGlobal("fetch", async () => (await held, Response.json({ count: 900 })));
    let count = () => {};
    const held = new Promise<void>((done) => (count = done));
    of.result.settle();
    grid.selection.move(5, 0, false);
    const done = go(grid);
    await soon();
    meanwhile(grid);
    count();
    come();
    await done;
    await soon();
    const { cursor, range } = grid.selection;
    return [cursor.row, cursor.column, range.bottom - range.top, vi.mocked(grid.view.scrollTo).mock.calls.length];
  };
  const toEnd = (grid: GridState) => grid.goToEnd(1);
  const toRow = (grid: GridState) => {
    // The rows are there, but not how many there are.
    vi.spyOn(of.result.pages, "fetch").mockImplementation(async () => soon() as Promise<void>);
    return grid.goTo(800);
  };
  expect(await jump(toEnd, () => {})).toEqual([901, 1, 0, 0]);
  expect(await jump(toRow, () => {})).toEqual([800, 0, 0, 1]);
  const away = (grid: GridState) => (grid.selection.move(7, 1, false), grid.selection.move(8, 1, true));
  expect(await jump(toEnd, away)).toEqual([8, 1, 1, 0]);
  expect(await jump(toRow, away)).toEqual([8, 1, 1, 0]);
  // The same cell was chosen again.
  expect(await jump(toEnd, (grid) => grid.selection.move(5, 0, false))).toEqual([5, 0, 0, 0]);
  // Of two jumps, the later one counts.
  expect(await jump(toEnd, (grid) => void grid.goToEnd(0))).toEqual([901, 0, 0, 0]);
  vi.unstubAllGlobals();
});

test("a paste is not selected once the user has jumped elsewhere", async () => {
  const { grid, come } = paged();
  of.result.grid = grid.tools;
  grid.selection.move(PAGE, 1, false);
  const done = grid.paste("x\ny\nz\nw");
  await soon();
  of.result.settle();
  void grid.goToEnd(1);
  come();
  await done;
  await soon();
  expect(grid.selection.range).toEqual({ top: 2 * PAGE + 1, bottom: 2 * PAGE + 1, left: 1, right: 1 });
  vi.unstubAllGlobals();
});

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
  expect(await opening(() => {})).toEqual({ value: "long", all: false });
  // Another row is then where the cursor is.
  expect(await opening(() => table.add())).toBeNull();
  expect(await opening(() => table.remove(result, cells.lead + 1, cells.lead + 1))).toBeNull();
  table.undo(result, cells.lead + 1, 1);
  expect(await opening(() => {})).toEqual({ value: "long", all: false });
  expect(await opening(() => (tab.shown = undefined))).toBeNull();
  vi.unstubAllGlobals();
});

test.each([[10_000, 10], [63, 1_599]])("%i rows with %i columns are written at once", (rows, columns) => {
  const { result } = of;
  const names = Array.from({ length: columns }, (_, i) => `c${i}`);
  table.meta = { ...table.meta!, primaryKey: ["c0"], columns: names.map((name) => ({ name, writable: true })) as never };
  result.finish(Array.from({ length: rows }, (_, i) => [String(i), ...names.slice(1).map(() => "x"), "7"]), "all", rows, 1, true);
  // Seconds would say more about the computer. Once each cell was an operation of its own, which copied all others.
  let reads = 0;
  const line = new Proxy(Object.fromEntries(names.slice(1).map((name) => [name, "y"])), {
    get: (of, name) => (reads++, Reflect.get(of, name) as unknown),
  });
  const { set } = Map.prototype;
  let puts = 0;
  Map.prototype.set = function (key, value) {
    puts++;
    return set.call(this, key, value) as typeof this;
  };
  table.write(result, 0, Array.from({ length: rows }, () => line));
  Map.prototype.set = set;
  expect(table.count).toBe(rows);
  expect(reads).toBe(rows * (columns - 1));
  // A few for each row and column, and not all rows for each of them.
  expect(puts).toBeLessThan(10 * (rows + columns));
});

test("a column can have the name of what every object has", () => {
  const { result } = of;
  const columns = table.meta!.columns.map((c) => (c.name === "a" ? { ...c, name: "constructor" } : c));
  table.meta = { ...table.meta!, columns: [...columns, { name: "b" } as never] };
  table.add();
  table.set(result, 1, 0, "9");
  expect([table.value(result, 0, 1), table.value(result, 1, 1)]).toEqual([undefined, undefined]);
  // Undoing a cell without a change undoes its row, also when others there are changed.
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
  const stored = { id: '["1","7"]', touch: () => table.set(result, 2, 1, null), other: () => table.remove(result, 3, 3) };
  for (const { id, touch, other } of [added, stored]) {
    table.failed = { id, index: 0, message: "refused" };
    other();
    expect(table.failed?.id).toBe(id);
    touch();
    expect(table.failed).toBeNull();
  }
});

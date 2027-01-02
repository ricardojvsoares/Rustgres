import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { Cell } from "../api";
import { app } from "../app.svelte";
import { Result } from "../result.svelte";
import type { Tab } from "../tab.svelte";
import { Table } from "../table.svelte";
import { PAGE } from "./pages";
import { pasteClipboard } from "./paste";
import { GridState } from "./state.svelte";

vi.mock("../app.svelte", async () => {
  const { Attention } = await import("../attention.svelte");
  return { app: Object.assign(new Attention(), { remark: null }), ask: vi.fn(), report: vi.fn() };
});
vi.mock("../preferences.svelte", () => ({ preferences: {} }));

const column = (name: string, more = {}) => ({ name, typeName: "text", nullable: true, default: null, writable: true, ...more });
/** `id` cannot be NULL, and Postgres computes `g`. */
const COLUMNS = [column("id", { nullable: false }), column("a"), column("b"), column("g", { writable: false })];

let tab: Tab;
let result: Result;
let table: Table;
let grid: GridState;
/** Ends the waiting for rows, with a reason. */
let stop: (why: string) => void;

beforeEach(() => {
  vi.stubGlobal("document", { activeElement: null, body: {} });
  Object.assign(app, { notice: null, remark: null });
  show([1, 2, 3, 4].map((id) => [String(id), `a${id}`, `b${id}`, "g"]));
});
afterEach(() => vi.unstubAllGlobals());

function show(rows: Cell[][], { more = false } = {}) {
  tab = {
    id: "t", closed: false, results: [],
    // Pages wait here as well, and cannot be stopped alone.
    waitFor: (work: () => Promise<unknown>, how = stop) => ((stop = how), work()),
  } as unknown as Tab;
  result = new Result("", tab);
  result.columns = COLUMNS as never;
  result.finish(rows.map((row) => [...row, "7"]), more ? "more" : "all", rows.length, 1, true);
  if (more) result.resultId = 1;
  tab.shown = result;
  table = new Table(() => tab, { oid: 1, kind: "table", schema: "public", name: "t" } as Table["object"]);
  Object.assign(table, { editable: true, meta: { columns: COLUMNS, primaryKey: ["id"] } });
  grid = new GridState({ tab, result, table }, "grid");
  result.grid = grid.tools;
}

/** Selects from one cell to another, by row and column. */
function select(top: number, left: number, bottom = top, right = left) {
  grid.selection.move(top, left, false);
  grid.selection.move(bottom, right, true);
}
/** What the cells show: `undefined` where a new row has no value yet. */
const shown = (rows = grid.cells.total) =>
  Array.from({ length: rows }, (_, row) => [0, 1, 2].map((i) => {
    const staged = table.value(result, row, i);
    return staged === undefined && row >= grid.cells.lead ? grid.cells.stored(row, i) : staged;
  }));
const staged = () => [table.inserts.map(({ values }) => values), [...table.changes.rows].map(([id, change]) => [JSON.parse(id)[0], change.type === "update" ? change.set : change.type])];
/** A paste that must fail, and leave everything as it was. */
async function refused(text: string) {
  const { changes } = table;
  const before = { ...grid.selection.range };
  const why = await grid.paste(text).then(() => "pasted", (e: Error) => e.message);
  expect(table.changes).toBe(changes);
  expect(grid.selection.range).toEqual(before);
  return why;
}

test("one value fills the selection, over new and stored rows", async () => {
  table.add();
  app.remark = "of a copy";
  select(0, 1, 2, 2);
  await grid.paste("x");
  expect(staged()).toEqual([[{ a: "x", b: "x" }], [["1", { a: "x", b: "x" }], ["2", { a: "x", b: "x" }]]]);
  expect([grid.said, app.remark]).toEqual(["6 cells pasted.", null]);
  expect(grid.selection.range).toEqual({ top: 0, bottom: 2, left: 1, right: 2 });
});

test("several values go down over stored rows once, however much is selected", async () => {
  select(1, 0, 3, 2);
  await grid.paste("8\tx\n9\ty\n");
  expect(shown()).toEqual([["1", "a1", "b1"], ["8", "x", "b2"], ["9", "y", "b3"], ["4", "a4", "b4"]]);
  expect(grid.selection.range).toEqual({ top: 1, bottom: 2, left: 0, right: 1 });
  expect(grid.selection.cursor).toEqual({ row: 1, column: 0 });
});

test("lines that are left after the new rows become new rows below them", async () => {
  table.add();
  table.add();
  select(1, 1);
  await grid.paste("x\ty\nz\t\nu\tv");
  expect(shown(5)).toEqual([[undefined, undefined, undefined], [undefined, "x", "y"], [undefined, "z", null], [undefined, "u", "v"], ["1", "a1", "b1"]]);
  expect(table.changes.rows.size).toBe(0);
  expect(grid.selection.range).toEqual({ top: 1, bottom: 3, left: 1, right: 2 });
});

test("without rows, each line is a new row", async () => {
  show([]);
  await grid.paste("1\tx\n2\ty");
  expect(staged()[0]).toEqual([{ id: "1", a: "x" }, { id: "2", a: "y" }]);
  show([]);
  await grid.paste("1");
  expect(staged()[0]).toEqual([{ id: "1" }]);
});

test("a shorter line leaves the other cells alone", async () => {
  select(0, 0);
  await grid.paste("8\tx\ty\n9");
  expect(shown(2)).toEqual([["8", "x", "y"], ["9", "a2", "b2"]]);
  expect(grid.said).toBe("4 cells pasted.");
});

test("NULL gives a new row the default where it cannot be NULL", async () => {
  table.add();
  table.set(result, 0, 0, "5");
  select(0, 0);
  await grid.paste("\t\n6\tx");
  expect(staged()).toEqual([[{ a: null }, { id: "6", a: "x" }], []]);
  // In a row that is there, Postgres refuses it, as after "Set NULL".
  select(2, 0);
  await grid.paste("\tx");
  expect(staged()[1]).toEqual([["1", { id: null, a: "x" }]]);
});

test("an empty cell of a spreadsheet is NULL, also when it is alone", async () => {
  select(0, 1, 1, 1);
  await grid.paste("\r\n");
  expect(staged()[1]).toEqual([["1", { a: null }], ["2", { a: null }]]);
  table.add();
  select(0, 0, 0, 1);
  await grid.paste("\n");
  expect(staged()[0]).toEqual([{ a: null }]);
});

test("the value that is there already is no change", async () => {
  table.set(result, 0, 1, "x");
  select(0, 1);
  await grid.paste("a1\tb1");
  expect(table.count).toBe(0);
});

test("what cannot be written is left out and named", async () => {
  table.remove(result, 1, 1);
  table.filter = "a > ''";
  select(0, 2);
  await grid.paste("x\ty\nx\ty\nx\ty");
  expect(staged()[1]).toEqual([["2", "delete"], ["1", { b: "x" }], ["3", { b: "x" }]]);
  expect(app.remark).toBe(
    "Pasted without g, because Postgres sets this column itself. 1 row is marked as deleted and stayed so. Once this is applied, the filter may hide some of these rows.",
  );
  expect(grid.said).toBe("2 cells pasted.");
  select(0, 3);
  expect(await refused("x")).toBe("Nothing was pasted, because Postgres itself sets the column g.");
});

test("what does not fit is refused", async () => {
  select(2, 1);
  expect(await refused("1\n2\n3")).toBe("3 rows and 1 column do not fit here: 2 rows and 3 columns are left. Nothing was pasted. For new rows, choose Add row and paste there.");
  expect(await refused("1\t2\t3\t4")).toBe("1 row and 4 columns do not fit here: 2 rows and 3 columns are left. Nothing was pasted.");
  table.add();
  select(0, 3);
  expect(await refused("1\t2\n3\t4")).toBe("2 columns do not fit here: 1 column is left. Nothing was pasted.");
});

test("rows that cannot be edited say why", async () => {
  Object.assign(table, { editable: false, reason: "The table has no primary key." });
  expect(await refused("x")).toBe("pasted");
  expect(app.notice).toBe("The table has no primary key.");
  grid = new GridState({ tab, result }, "grid");
  expect(await refused("x")).toBe("pasted");
  expect(app.notice).toBe("These rows cannot be edited.");
});

test("an empty clipboard changes nothing", async () => {
  expect(await refused("")).toBe("Nothing was pasted, because the clipboard holds no text. To empty cells, choose Set NULL.");
});

/** Many stored rows. */
const many = (count: number) => show(Array.from({ length: count }, (_, i) => [String(i), "a", "b", "g"]));

test("each limit is told, and what is just allowed goes in", async () => {
  many(10_001);
  select(0, 0);
  expect(await refused("x\n".repeat(10_001))).toBe("Paste up to 10,000 rows and 100,000 cells at a time. These are 10,001 rows with 10,001 cells. For more, import a file.");
  await grid.paste("x\n".repeat(10_000));
  expect(table.count).toBe(10_000);
  select(0, 0, 10_000, 0);
  expect(await refused("x")).toContain("These are 10,001 rows");

  show([]);
  const wide = Array.from({ length: 20 }, (_, i) => column(`c${i}`));
  result.columns = wide as never;
  table.meta = { ...table.meta!, columns: wide as never };
  const line = `${"x\t".repeat(19)}x\n`;
  expect(await refused(`${line.repeat(5_000)}x`)).toContain("These are 5,001 rows with 100,020 cells.");
  await grid.paste(line.repeat(5_000));
  expect(table.inserts).toHaveLength(5_000);
});

test("the size is limited before a text is read, and by how often a value is written", async () => {
  expect(await refused("\t".repeat(4_000_001))).toBe("Paste up to 4 million characters at a time. These are 4,000,001. For more, import a file.");
  select(0, 1, 3, 1);
  expect(await refused("x".repeat(1_000_001))).toBe("Paste up to 4 million characters at a time. In 4 cells, this value has 4,000,004.");
  await grid.paste("x".repeat(1_000_000));
  expect(table.count).toBe(4);
  select(0, 1);
  await grid.paste("y".repeat(4_000_000));
  expect(table.value(result, 0, 1)).toHaveLength(4_000_000);
});

/** Rows of which only the first page is here. The others come when the test says so. */
function paged(total: number) {
  const row = (i: number) => [String(i), "a", "b", "g"];
  show(Array.from({ length: PAGE }, (_, i) => row(i)), { more: true });
  let arrive!: () => void;
  const held = new Promise<void>((done) => (arrive = done));
  vi.stubGlobal("fetch", async (url: string) => {
    await held;
    const offset = Number(new URL(url, "http://x").searchParams.get("offset"));
    const rows = Array.from({ length: Math.max(0, Math.min(PAGE, total - offset)) }, (_, i) => [...row(offset + i), "7"]);
    return new Response([...rows, { type: "tx", state: "auto" }].map((line) => `${JSON.stringify(line)}\n`).join(""));
  });
  return arrive;
}

test("rows that are not here are loaded first", async () => {
  const arrive = paged(PAGE + 5);
  select(PAGE - 1, 1);
  const done = grid.paste("x\ny\nz");
  expect(table.count).toBe(0);
  arrive();
  await done;
  expect(staged()[1]).toEqual([[String(PAGE - 1), { a: "x" }], [String(PAGE), { a: "y" }], [String(PAGE + 1), { a: "z" }]]);
});

test("nothing is pasted when the rows end too early", async () => {
  const arrive = paged(PAGE + 1);
  select(PAGE - 1, 1);
  const done = refused("x\ny\nz");
  arrive();
  expect(await done).toBe("3 rows and 1 column do not fit here: 2 rows and 3 columns are left. Nothing was pasted. For new rows, choose Add row and paste there.");
});

test("a paste that waits can be stopped", async () => {
  const arrive = paged(PAGE + 5);
  select(PAGE - 1, 1);
  const done = refused("x\ny");
  await new Promise((next) => setTimeout(next));
  stop("it was stopped");
  arrive();
  expect(await done).toBe("Nothing was pasted, because it was stopped.");
});

test.each<[string, () => void, string]>([
  ["a new row was added", () => table.add(), "the rows changed meanwhile"],
  ["the rows were read again", () => (tab.shown = new Result("", tab)), "the rows changed meanwhile"],
  ["the tab was left", () => (result.grid = undefined), "you left these rows meanwhile"],
  ["a cell is edited", () => (grid.editing.open = { value: "x" }), "a cell is being edited"],
  ["the review was opened", () => (table.review = ["x"]), "the review was opened meanwhile"],
])("nothing is pasted once %s", async (_, meanwhile, why) => {
  const arrive = paged(PAGE + 5);
  select(PAGE - 1, 1);
  const done = grid.paste("x\ny").then(() => "pasted", (e: Error) => e.message);
  await new Promise((next) => setTimeout(next));
  meanwhile();
  const { changes } = table;
  arrive();
  expect(await done).toBe(`Nothing was pasted, because ${why}.`);
  expect(table.changes).toBe(changes);
});

const soon = () => new Promise((next) => setTimeout(next));
const range = (top: number, left: number, bottom = top, right = left) => ({ top, bottom, left, right });

test("who selects something else while a paste waits stays there", async () => {
  for (const [meanwhile, chosen] of [
    [() => select(3, 2), range(3, 2)],
    [() => select(5, 2, 3, 0), range(3, 0, 5, 2)],
    [() => grid.selection.selectRow(2, false), range(2, 0, 2, 3)],
    // They came back, and mean this cell alone.
    [() => [select(3, 2), select(PAGE - 1, 1)], range(PAGE - 1, 1)],
    [() => {}, range(PAGE - 1, 1, PAGE + 1, 1)],
  ] as const) {
    const arrive = paged(PAGE + 5);
    select(PAGE - 1, 1);
    const done = grid.paste("x\ny\nz");
    await soon();
    meanwhile();
    const cursor = { ...grid.selection.cursor };
    arrive();
    await done;
    expect(grid.selection.range).toEqual(chosen);
    expect(grid.selection.cursor).toEqual(cursor);
    expect(grid.said).toBe("3 cells pasted.");
    expect(table.count).toBe(3);
  }
});

test("the later of two pastes is selected when nobody moved", async () => {
  const arrive = paged(PAGE + 5);
  select(PAGE - 1, 1);
  const both = [grid.paste("x\ny"), grid.paste("a\tb")];
  arrive();
  await Promise.all(both);
  expect(grid.selection.range).toEqual(range(PAGE - 1, 1, PAGE - 1, 2));
});

test("a paste goes into the new row that was selected, or nowhere", async () => {
  const arrive = paged(2 * PAGE);
  result.total = 2 * PAGE;
  table.add();
  table.add();
  select(1, 2, PAGE + 10, 2);
  const done = grid.paste("x").then(() => "pasted", (e: Error) => e.message);
  await soon();
  // As many new rows as before, but not the same ones.
  table.undo(result, 0, 0);
  table.add();
  const { changes } = table;
  arrive();
  expect(await done).toBe("Nothing was pasted, because the rows changed meanwhile.");
  expect(table.changes).toBe(changes);
});

test("the later paste wins, also when the first one waits for rows", async () => {
  const arrive = paged(PAGE + 5);
  select(PAGE - 1, 1);
  const first = grid.paste("x\ny");
  select(PAGE - 1, 1);
  const second = grid.paste("z");
  arrive();
  await Promise.all([first, second]);
  expect(staged()[1]).toEqual([[String(PAGE - 1), { a: "z" }], [String(PAGE), { a: "y" }]]);
});

test("a paste that is refused at once does not let the next one pass", async () => {
  const arrive = paged(PAGE + 5);
  select(PAGE - 1, 1);
  const first = grid.paste("x\ny");
  await expect(grid.paste("")).rejects.toThrow("the clipboard holds no text");
  select(PAGE - 1, 1);
  const last = grid.paste("z");
  await new Promise((next) => setTimeout(next));
  arrive();
  await Promise.all([first, last]);
  expect(staged()[1]).toEqual([[String(PAGE - 1), { a: "z" }], [String(PAGE), { a: "y" }]]);
});

test("a new row takes nothing once another result is shown", async () => {
  table.add();
  select(0, 1);
  const { give } = clipboard();
  const done = pasteClipboard(grid).then(() => "pasted", (e: Error) => e.message);
  tab.shown = new Result("", tab);
  const { changes } = table;
  give("x");
  expect(await done).toBe("Nothing was pasted, because the rows changed meanwhile.");
  expect(table.changes).toBe(changes);
});

test("a paste that waits for another one is stopped with it", async () => {
  const arrive = paged(PAGE + 5);
  select(PAGE - 1, 1);
  const first = grid.paste("x\ny");
  await new Promise((next) => setTimeout(next));
  const second = grid.paste("z").then(() => "pasted", (e: Error) => e.message);
  stop("it was stopped");
  arrive();
  await first;
  expect(await second).toBe("Nothing was pasted, because it was stopped.");
  expect(table.value(result, PAGE - 1, 1)).toBe("x");
});

test("the grid gets the focus, unless the user went on elsewhere", async () => {
  const focus = vi.spyOn(grid.view, "focus");
  vi.stubGlobal("document", { activeElement: "the filter", body: "the page" });
  await grid.paste("x");
  expect(focus).toHaveBeenCalledOnce();
  const done = grid.paste("y");
  vi.stubGlobal("document", { activeElement: "the editor", body: "the page" });
  await done;
  expect(focus).toHaveBeenCalledOnce();
});

/** The browser may ask the user first, so the text of the clipboard can take a while. */
function clipboard() {
  let give!: (text: string) => void;
  let refuse!: () => void;
  const text = new Promise<string>((done, fail) => ([give, refuse] = [done, () => fail(new Error("No."))]));
  vi.stubGlobal("navigator", { clipboard: { readText: () => text }, platform: "Win32" });
  return { give, refuse };
}

test("the menu pastes where it was opened, wherever the cursor is by then", async () => {
  const { give } = clipboard();
  select(1, 1);
  const done = pasteClipboard(grid);
  select(3, 2);
  give("x");
  await done;
  expect(staged()[1]).toEqual([["2", { a: "x" }]]);
});

test("the cursor stays on its row when a paste adds new ones above", async () => {
  table.add();
  select(0, 1);
  const { give } = clipboard();
  const done = pasteClipboard(grid);
  select(4, 2, 3, 1);
  give("x\ny\nz");
  await done;
  expect(table.inserts).toHaveLength(3);
  expect(grid.selection.range).toEqual(range(5, 1, 6, 2));
  expect(grid.selection.cursor).toEqual({ row: 5, column: 1 });
  expect(grid.cells.current(5, 0)).toBe("3");
});

test("the first rows of a table are selected, whatever was pressed before", async () => {
  show([]);
  const { give } = clipboard();
  const done = pasteClipboard(grid);
  grid.selection.move(1, 0, false);
  give("1\ta\n2\tb");
  await done;
  expect(grid.selection.range).toEqual(range(0, 0, 1, 1));
});

test.each<[string, () => void]>([
  ["a new row was added", () => table.add()],
  ["the rows were read again", () => (tab.shown = new Result("", tab))],
  ["another new row took the place", () => [table.undo(result, 0, 0), table.add()]],
])("the menu pastes nothing once %s", async (_, meanwhile) => {
  const { give } = clipboard();
  table.add();
  select(0, 1);
  const done = pasteClipboard(grid).then(() => "pasted", (e: Error) => e.message);
  meanwhile();
  const { changes } = table;
  give("x");
  expect(await done).toBe("Nothing was pasted, because the rows changed meanwhile.");
  expect(table.changes).toBe(changes);
});

test("where the clipboard cannot be read, the menu names the keys", async () => {
  const why = "Nothing was pasted, because the browser does not let Rustgres read the clipboard. Select the cell and press Ctrl+V.";
  const { refuse } = clipboard();
  const done = pasteClipboard(grid);
  refuse();
  await expect(done).rejects.toThrow(why);
  vi.stubGlobal("navigator", { platform: "Win32" });
  await expect(pasteClipboard(grid)).rejects.toThrow(why);
  expect(table.count).toBe(0);
  expect((table as unknown as { waiting: Set<unknown> }).waiting.size).toBe(0);
});

test("a paste is refused while no rows are here yet", async () => {
  result = new Result("", tab);
  result.columns = COLUMNS as never;
  tab.shown = result;
  grid = new GridState({ tab, result, table }, "grid");
  result.grid = grid.tools;
  expect(await refused("x")).toBe("Nothing was pasted, because no rows are here yet.");
});

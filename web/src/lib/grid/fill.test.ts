import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { Cell } from "../api";
import { app, report } from "../app.svelte";
import { Result } from "../result.svelte";
import type { Tab } from "../tab.svelte";
import { Table } from "../table.svelte";
import { copy } from "./copy";
import { PAGE } from "./pages";
import { GridState } from "./state.svelte";

vi.mock("../app.svelte", async () => {
  const { Attention } = await import("../attention.svelte");
  const app = Object.assign(new Attention(), { remark: null });
  return { app, ask: vi.fn(), report: (work: Promise<unknown>) => void work.catch((e: Error) => app.say(e.message, e)) };
});
vi.mock("../preferences.svelte", () => ({ preferences: { nullText: "NULL" } }));

const column = (name: string, more = {}) => ({ name, typeName: "text", nullable: true, default: null, writable: true, made: false, ...more });
/** `id` cannot be NULL, and Postgres computes `g`. */
const COLUMNS = [column("id", { nullable: false }), column("a"), column("b"), column("g", { writable: false })];
/** Twenty columns, so that 5,000 rows have as many cells as are allowed. */
const WIDE = [column("id"), ...Array.from({ length: 19 }, (_, i) => column(`c${i}`))];
const row = (id: number | string) => [String(id), `a${id}`, `b${id}`, "g"];
/** A value of so many bytes, of which only the start is here. */
const long = (bytes: number) => ({ short: "y", bytes });
const box = { focus: vi.fn() };

let tab: Tab;
let result: Result;
let table: Table;
let grid: GridState;
/** Ends the waiting for rows, with a reason. */
let stop: (why: string) => void;

beforeEach(() => {
  vi.stubGlobal("document", { activeElement: box, body: {} });
  Object.assign(app, { notice: null, remark: null });
  show([1, 2, 3, 4].map(row));
});
afterEach(() => vi.unstubAllGlobals());

function show(rows: Cell[][], { more = false, columns = COLUMNS, primaryKey = ["id"] } = {}) {
  tab = {
    id: "t", closed: false, results: [],
    // Pages wait here as well, and cannot be stopped alone.
    waitFor: (work: () => Promise<unknown>, how = stop) => ((stop = how), work()),
    settled: async () => {},
  } as unknown as Tab;
  result = new Result("", tab);
  result.columns = columns as never;
  result.finish(rows.map((row) => [...row, "7"]), more ? "more" : "all", rows.length, 1, true);
  result.resultId = 1;
  tab.shown = result;
  table = new Table(() => tab, { oid: 1, kind: "table", schema: "public", name: "t" } as Table["object"]);
  Object.assign(table, { editable: true, meta: { columns, primaryKey } });
  grid = new GridState({ tab, result, table }, "grid");
  grid.view.box = box as never;
  result.grid = grid.tools;
}

/** Selects from one cell to another, by row and column. */
function select(top: number, left: number, bottom = top, right = left) {
  grid.selection.move(top, left, false);
  grid.selection.move(bottom, right, true);
}
/** The new rows, and by key what is staged for the others. */
const staged = () => [table.inserts.map(({ values }) => values), [...table.changes.rows].map(([id, change]) => [JSON.parse(id)[0], change.type === "update" ? change.set : change.type])];
const many = (count: number, columns = COLUMNS) => show(Array.from({ length: count }, (_, i) => [String(i), ...Array(columns.length - 1).fill("a")]), { columns });
const soon = () => new Promise((next) => setTimeout(next));

/** An action that must fail, and leave everything as it was. */
async function refused(action: Promise<void>) {
  const { changes } = table;
  const before = { ...grid.selection.range };
  const why = await action.then(() => "done", (e: Error) => e.message);
  expect(table.changes).toBe(changes);
  expect(grid.selection.range).toEqual(before);
  return why;
}

/** What a page has that can copy. */
function letCopy() {
  vi.stubGlobal("addEventListener", () => {});
  vi.stubGlobal("removeEventListener", () => {});
  vi.stubGlobal("navigator", { clipboard: { writeText: async () => {} }, platform: "Win32" });
}

/** Answers for long values, once the test says so. Remembers which were asked for. */
function longValues(value: (row: number, column: number) => string) {
  const asked: { row: number; columns: number[] }[][] = [];
  let arrive!: () => void;
  const held = new Promise<void>((done) => (arrive = done));
  vi.stubGlobal("fetch", async (_: string, { body }: { body: string }) => {
    const { cells } = JSON.parse(body) as { cells: { row: number; columns: number[] }[] };
    asked.push(cells);
    await held;
    return Response.json({ values: cells.map(({ row, columns }) => columns.map((column) => value(row, column))) });
  });
  return { asked, arrive };
}

/** Rows of which only the first page is here. The others come when the test says so. */
function paged(total: number) {
  show(Array.from({ length: PAGE }, (_, i) => row(i)), { more: true });
  result.total = total;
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

// Fill down

test("the top row is copied to those below, and the selection stays", async () => {
  app.remark = "of a copy";
  select(3, 2, 1, 1);
  await grid.fillDown();
  expect(staged()[1]).toEqual([["3", { a: "a2", b: "b2" }], ["4", { a: "a2", b: "b2" }]]);
  expect([grid.said, app.remark]).toEqual(["4 cells filled.", null]);
  expect(grid.selection.range).toEqual({ top: 1, bottom: 3, left: 1, right: 2 });
  expect(grid.selection.cursor).toEqual({ row: 1, column: 1 });
});

test("what is copied down is what is on screen", async () => {
  table.set(result, 0, 1, "new");
  table.set(result, 0, 2, null);
  select(0, 1, 1, 2);
  await grid.fillDown();
  expect(staged()[1]).toEqual([["1", { a: "new", b: null }], ["2", { a: "new", b: null }]]);
});

test("a value that is there already is no change when it is copied down", async () => {
  show([["1", "same", null, "g"], ["2", "same", null, "g"], ["3", "other", "b", "g"]]);
  table.set(result, 1, 1, "changed");
  select(0, 1, 2, 2);
  await grid.fillDown();
  expect(staged()[1]).toEqual([["3", { a: "same", b: null }]]);
});

test("nothing is copied down from a single row", async () => {
  select(1, 0, 1, 2);
  expect(await refused(grid.fillDown())).toBe("Nothing was filled. Select the row to copy and the rows below it.");
});

test("a copy leaves out what Postgres fills in and rows that are to be deleted", async () => {
  table.remove(result, 0, 0);
  table.remove(result, 2, 2);
  table.filter = "a > ''";
  select(0, 2, 3, 3);
  await grid.fillDown();
  // The values of the top row are on screen, although it is to be deleted.
  expect(staged()[1]).toEqual([["1", "delete"], ["3", "delete"], ["2", { b: "b1" }], ["4", { b: "b1" }]]);
  expect(app.remark).toBe(
    "Filled without g, because Postgres sets this column itself. 1 row is marked as deleted and stayed so. Once this is applied, the filter may hide some of these rows.",
  );
  expect(grid.said).toBe("2 cells filled.");
  select(0, 3, 2, 3);
  expect(await refused(grid.fillDown())).toBe("Nothing was filled, because Postgres itself sets the column g.");
});

test("a cell without a value gives none to new rows, and leaves stored ones alone", async () => {
  table.add();
  table.add();
  table.set(result, 0, 1, "x");
  table.set(result, 1, 2, "y");
  select(0, 1, 2, 2);
  await grid.fillDown();
  expect(staged()).toEqual([[{ a: "x" }, { a: "x" }], [["1", { a: "x" }]]]);
  expect(app.remark).toBe("The first selected row has no value for b yet, so stored rows keep theirs.");
  expect(grid.said).toBe("3 cells filled.");
  table.undo(result, 1, 0);
  select(0, 2, 1, 2);
  expect(await refused(grid.fillDown())).toBe("Nothing was filled, because the first selected row has no value here yet.");
});

test("NULL gives a new row below the default where it cannot be NULL", async () => {
  table.add();
  table.add();
  table.set(result, 0, 0, null);
  table.set(result, 1, 0, "5");
  select(0, 0, 2, 0);
  await grid.fillDown();
  expect(staged()).toEqual([[{ id: null }, {}], [["1", { id: null }]]]);
});

test("long values are read in full, and only those that are needed", async () => {
  show([["1", long(9000), "b", long(9000)], ["2", long(9000), long(9000), "g"], ["3", "a", "b", "g"]]);
  table.add();
  const { asked, arrive } = longValues((row, column) => `full ${row} ${column}\r`);
  select(1, 0, 3, 3);
  const done = grid.fillDown();
  arrive();
  await done;
  expect(asked).toEqual([[{ row: 0, columns: [1] }]]);
  expect(staged()[1]).toEqual([["2", { id: "1", a: "full 0 1\r", b: "b" }], ["3", { id: "1", a: "full 0 1\r" }]]);
});

test("nothing is copied when what is copied changes while long values are read", async () => {
  show([["1", long(9000), "b", "g"], ["2", "a", "b", "g"]]);
  for (const action of [() => grid.fillDown(), () => grid.duplicate()]) {
    const { arrive } = longValues(() => "full");
    select(0, 1, 1, 1);
    const done = action().then(() => "done", (e: Error) => e.message);
    await soon();
    table.set(result, 0, 1, `mine ${action}`);
    const { changes } = table;
    arrive();
    expect(await done).toMatch(/^Nothing was (filled|duplicated), because you changed one of these cells meanwhile\.$/);
    expect(table.changes).toBe(changes);
    table.undo(result, 0, 1);
  }
});

test("a long value of a closed result is not copied in part", async () => {
  show([["1", long(9000), "b", "g"], ["2", "a", "b", "g"]]);
  result.expired = true;
  select(0, 1, 1, 1);
  expect(await refused(grid.fillDown())).toBe("Nothing was filled, because the result is closed and only the start of its long values is here.");
  expect(await refused(grid.duplicate())).toBe("Nothing was duplicated, because the result is closed and only the start of its long values is here.");
});

test("each limit of filling is told, and what is just allowed goes in", async () => {
  many(10_002);
  select(0, 1, 10_001, 1);
  expect(await refused(grid.fillDown())).toBe("Fill up to 10,000 rows and 100,000 cells at a time. These are 10,001 rows with 10,001 cells. For more, use SQL.");
  table.set(result, 0, 1, "x".repeat(400));
  select(0, 1, 10_000, 1);
  await grid.fillDown();
  expect(table.count).toBe(10_001);
  table.set(result, 0, 1, "x".repeat(401));
  expect(await refused(grid.fillDown())).toBe("Fill up to 4 million characters at a time. These are 4,010,000. For more, use SQL.");

  many(5_002, WIDE);
  select(0, 0, 5_001, 19);
  expect(await refused(grid.fillDown())).toContain("These are 5,001 rows with 100,020 cells.");
  select(0, 0, 5_000, 19);
  await grid.fillDown();
  expect(grid.said).toBe("100,000 cells filled.");
});

test("a long value is not even read when it cannot fit", async () => {
  show([["1", long(6_000_003), "b", "g"], row(2), row(3)]);
  const { asked, arrive } = longValues(() => "é".repeat(2_000_000));
  arrive();
  select(0, 1, 2, 1);
  expect(await refused(grid.fillDown())).toBe("Fill up to 4 million characters at a time. These are at least 4,000,002. For more, use SQL.");
  expect(asked).toEqual([]);
  show([["1", long(6_000_000), "b", "g"], row(2), row(3)]);
  select(0, 1, 2, 1);
  await grid.fillDown();
  expect(table.count).toBe(2);
  longValues(() => "x".repeat(2_000_001)).arrive();
  expect(await refused(grid.fillDown())).toBe("Fill up to 4 million characters at a time. These are 4,000,002. For more, use SQL.");
});

test("a copy waits for the paste before it, and takes what that brought", async () => {
  const arrive = paged(PAGE + 5);
  select(PAGE - 1, 1);
  const first = grid.paste("x\ny");
  select(PAGE - 1, 1, PAGE + 1, 1);
  const second = grid.fillDown();
  arrive();
  await Promise.all([first, second]);
  expect(staged()[1]).toEqual([[String(PAGE - 1), { a: "x" }], [String(PAGE), { a: "x" }], [String(PAGE + 1), { a: "x" }]]);
});

test.each<[string, () => Promise<void>, string]>([
  ["filling", () => grid.fillDown(), "filled"],
  ["setting NULL", () => grid.setNull(), "changed"],
  ["setting all", () => grid.setAll("x", "stay"), "changed"],
  ["duplicating", () => grid.duplicate(), "duplicated"],
])("%s waits for rows, can be stopped, and changes nothing once the rows moved", async (_, action, done) => {
  let arrive = paged(PAGE + 5);
  const range = [PAGE - 1, 1, PAGE + 1, 1] as const;
  select(...range);
  let work = action();
  expect(table.count).toBe(0);
  arrive();
  await work;
  expect(table.count).toBe(done === "filled" ? 2 : 3);

  arrive = paged(PAGE + 5);
  select(...range);
  let why = refused(action());
  await soon();
  stop("it was stopped");
  arrive();
  expect(await why).toBe(`Nothing was ${done}, because it was stopped.`);

  for (const [meanwhile, reason] of [
    [() => table.add(), "the rows changed meanwhile"],
    [() => (table.review = ["statement"]), "the review was opened meanwhile"],
    [() => (grid.editing.open = { value: "x" }), "a cell is being edited"],
  ] as const) {
    arrive = paged(PAGE + 5);
    select(...range);
    work = action();
    await soon();
    meanwhile();
    const { changes } = table;
    arrive();
    await expect(work).rejects.toThrow(`Nothing was ${done}, because ${reason}.`);
    expect(table.changes).toBe(changes);
  }
});

// Set NULL and set all

test("NULL goes into every selected cell that can have it", async () => {
  table.add();
  table.set(result, 0, 0, "5");
  table.remove(result, 2, 2);
  select(0, 0, 3, 3);
  await grid.setNull();
  // A new row gets the default where NULL is not allowed. In a stored one, Postgres refuses it.
  const nulls = { id: null, a: null, b: null };
  expect(staged()).toEqual([[{ a: null, b: null }], [["2", "delete"], ["1", nulls], ["3", nulls]]]);
  expect(app.remark).toBe("Changed without g, because Postgres sets this column itself. 1 row is marked as deleted and stayed so.");
  expect(grid.said).toBe("9 cells changed.");
  select(0, 3);
  expect(await refused(grid.setNull())).toBe("Nothing was changed, because Postgres itself sets the column g.");
});

test("an old error of these rows goes with the next action that goes well, and others stay", async () => {
  letCopy();
  const fails = async (work: Promise<void>) => (report(work), await work.catch(() => {}), app.notice);
  const actions = [() => grid.setNull(), () => grid.paste("x"), () => grid.duplicate(), () => grid.deleteRows(), () => copy(grid)];
  for (const action of actions) {
    select(1, 1);
    expect(await fails(grid.fillDown())).toBe("Nothing was filled. Select the row to copy and the rows below it.");
    await action();
    expect(app.notice).toBeNull();
    app.notice = "Something else.";
    await action();
    expect(app.notice).toBe("Something else.");
  }
  select(0, 0);
  result.columns = [];
  expect(await fails(copy(grid))).toBe("There are no columns to copy.");
  result.columns = COLUMNS as never;
  await grid.setNull();
  expect(app.notice).toBeNull();
  // What is said instead of doing something is such an error too.
  select(2, 3);
  await grid.editing.edit();
  expect(app.notice).toBe("Postgres sets the column g itself.");
  select(2, 1);
  await grid.setNull();
  expect(app.notice).toBeNull();
  table.editable = false;
  await grid.paste("x");
  expect(app.notice).toBe("These rows cannot be edited.");
});

test.each([
  ["Set NULL", () => grid.setNull()],
  ["Delete row", () => grid.deleteRows()],
])("an error that came after %s was asked for stays when that goes well", async (_, action) => {
  const arrive = paged(PAGE + 5);
  select(PAGE - 1, 1, PAGE + 1);
  const first = grid.fillDown();
  report(first);
  select(0, 1);
  const second = action();
  // The row to copy.
  table.set(result, PAGE - 1, 1, "typed");
  arrive();
  await Promise.allSettled([first, second]);
  expect([table.count, app.notice]).toEqual([2, "Nothing was filled, because you changed one of these cells meanwhile."]);
  // Now it has been seen.
  select(1, 1);
  await grid.setNull();
  expect(app.notice).toBeNull();
});

test("a copy that began before an error does not take it away", async () => {
  letCopy();
  const arrive = paged(PAGE + 5);
  select(0, 1, PAGE + 2);
  const copied = copy(grid);
  await soon();
  select(1, 1);
  report(grid.fillDown());
  await soon();
  arrive();
  await copied;
  expect(app.notice).toBe("Nothing was filled. Select the row to copy and the rows below it.");
});

test("a message from elsewhere stays, also when it has the words of an error of these rows", async () => {
  const words = "Rustgres is not answering. Check that its container is running.";
  const other = new Error(words);
  const fails = async () => {
    vi.stubGlobal("fetch", () => Promise.reject(new Error(words)));
    show([["1", long(9000), "b", "g"]]);
    select(0, 1);
    report(grid.viewValue());
    await soon();
    expect(app.notice).toBe(words);
  };
  const succeeds = () => grid.setNull();
  for (const elsewhere of [() => (app.notice = words), () => app.say(words, other)]) {
    app.notice = null;
    await fails();
    elsewhere();
    await succeeds();
    expect(app.notice).toBe(words);
    app.notice = null;
    elsewhere();
    await fails();
    await succeeds();
    expect(app.notice).toBe(words);
  }
  // Only its own, and it goes. That of another tab stays.
  app.notice = null;
  await fails();
  await succeeds();
  expect(app.notice).toBeNull();
  await fails();
  show([1, 2].map(row));
  await grid.setNull();
  expect(app.notice).toBe(words);
});

test("without rows there is nothing to set to NULL", async () => {
  show([]);
  expect(await refused(grid.setNull())).toBe("done");
  expect([app.notice, grid.said]).toEqual([null, ""]);
});

test("one value goes into every selected cell", async () => {
  table.add();
  select(2, 2, 0, 1);
  await grid.setAll("x", "stay");
  expect(staged()).toEqual([[{ a: "x", b: "x" }], [["1", { a: "x", b: "x" }], ["2", { a: "x", b: "x" }]]]);
  expect(grid.said).toBe("6 cells changed.");
  expect(grid.selection.range).toEqual({ top: 0, bottom: 2, left: 1, right: 2 });
  await grid.setAll(null, "stay");
  expect(staged()[1]).toEqual([["1", { a: null, b: null }], ["2", { a: null, b: null }]]);
});

test("each limit of setting all is told, and what is just allowed goes in", async () => {
  many(10_001);
  select(0, 1, 10_000, 1);
  const why = "Change up to 10,000 rows and 100,000 cells at a time. These are 10,001 rows with 10,001 cells. For more, use SQL.";
  expect(await refused(grid.setNull())).toBe(why);
  expect(await refused(grid.setAll("x", "elsewhere"))).toBe(why);
  // Nobody has to type a value first to be told.
  expect(await refused(grid.editAll())).toBe(why);
  expect(grid.editing.open).toBeNull();
  select(0, 1, 3, 1);
  expect(await refused(grid.setAll("x".repeat(1_000_001), "elsewhere"))).toBe("Change up to 4 million characters at a time. These are 4,000,004. For more, use SQL.");
  await grid.setAll("x".repeat(1_000_000), "stay");
  expect(table.count).toBe(4);

  many(5_001, WIDE);
  select(0, 0, 5_000, 19);
  for (const action of [grid.setNull, grid.editAll, () => grid.setAll("x", "elsewhere")]) {
    expect(await refused(action())).toContain("These are 5,001 rows with 100,020 cells.");
  }
  select(0, 0, 4_999, 19);
  for (const action of [grid.setNull, () => grid.setAll("x", "stay")]) {
    await action();
    expect(grid.said).toBe("100,000 cells changed.");
  }
  await grid.editAll();
  expect(grid.editing.open).not.toBeNull();
});

test("the editor for all cells starts with the value at the cursor", async () => {
  select(2, 2, 1, 1);
  await grid.editAll();
  expect(grid.editing.open).toEqual({ value: "a2", all: true });
  grid.editing.done(undefined, "stay");
  await grid.editing.edit();
  expect(grid.editing.open).toEqual({ value: "a2", all: false });
  grid.editing.done(undefined, "stay");
  table.remove(result, 1, 1);
  expect(await refused(grid.editAll())).toBe("Nothing was changed, because the row with the cursor is marked as deleted.");
});

test.each<[string | null, object | null]>([
  ["x\r\ny", { value: "a\r\nb", typed: "x\r\ny", all: true }],
  // For NULL there is a command, and nothing was typed.
  [null, null],
])("%s that could not be set is in the editor again when it was typed", async (value, open) => {
  const arrive = paged(PAGE + 5);
  select(PAGE + 1, 1, PAGE - 1, 1);
  grid.editing.open = { value: "a\r\nb" };
  const work = grid.setAll(value, "stay");
  expect(grid.editing.open).toBeNull();
  await soon();
  stop("it was stopped");
  arrive();
  await expect(work).rejects.toThrow("Nothing was changed, because it was stopped.");
  expect(grid.editing.open).toEqual(open);
});

test.each(["stay", "cell"] as const)("a text that is too much for all cells stays in the editor: %s", async (to) => {
  const text = "x".repeat(2_000_001);
  select(0, 1, 1);
  grid.editing.open = { value: "a\r\nb" };
  const { moves } = grid.selection;
  expect(await refused(grid.setAll(text, to))).toContain("Change up to 4 million characters at a time.");
  expect(grid.editing.open).toEqual({ value: "a\r\nb", typed: text, all: true });
  expect(grid.selection.moves).toBe(moves);
  // The editor does not hold anybody who leaves the grid, and what they do there must not go into it.
  expect(await refused(grid.setAll(text, "elsewhere"))).toContain("Change up to 4 million characters at a time.");
  expect(grid.editing.open).toBeNull();
});

test.each<[string, () => void]>([
  ["the user went on elsewhere", () => vi.stubGlobal("document", { activeElement: {}, body: {} })],
  ["the cursor moved to another row", () => grid.selection.move(0, 1, false)],
  ["the cursor moved to another column", () => grid.selection.move(PAGE - 1, 2, false)],
  ["the rows moved", () => table.add()],
  ["another result is shown", () => (tab.shown = new Result("", tab))],
  ["another cell is edited", () => (grid.editing.open = { value: "other", all: false })],
  ["the review was opened", () => (table.review = ["statement"])],
  ["the row is to be deleted", () => table.remove(result, PAGE - 1, PAGE - 1)],
  // As in a new row, where Enter leaves the cursor.
  ["the user wrote to this cell", () => table.set(result, PAGE - 1, 1, "mine")],
])("a value that could not be set stays out of the editor when %s", async (_, meanwhile) => {
  const arrive = paged(PAGE + 5);
  select(PAGE + 1, 1, PAGE - 1, 1);
  const work = grid.setAll("x", "stay");
  await soon();
  meanwhile();
  const { open } = grid.editing;
  stop("it was stopped");
  arrive();
  await expect(work).rejects.toThrow("Nothing was changed, because it was stopped.");
  expect(grid.editing.open).toBe(open);
});

test("setting all leaves the focus where the user went", async () => {
  const focus = vi.spyOn(grid.view, "focus");
  await grid.setAll("x", "elsewhere");
  expect(focus).not.toHaveBeenCalled();
  await grid.setAll("y", "stay");
  expect(focus).toHaveBeenCalled();
});

// Duplicate rows

test("duplicated rows are new ones with the same values, below other new rows", async () => {
  table.add();
  table.set(result, 0, 1, "first");
  table.set(result, 2, 1, "changed");
  table.set(result, 3, 2, null);
  select(3, 2, 2, 1);
  await grid.duplicate();
  expect(staged()[0]).toEqual([{ a: "first" }, { id: "2", a: "changed", b: "b2" }, { id: "3", a: "a3", b: null }]);
  expect(grid.selection.range).toEqual({ top: 1, bottom: 2, left: 0, right: 3 });
  expect(grid.said).toBe("2 rows duplicated.");
  expect(app.remark).toBe(
    "Duplicated without g, because Postgres sets this column itself. Change id in the new rows before you apply, because two rows cannot have the same key.",
  );
});

test("new rows are duplicated too, and what has no value yet has none again", async () => {
  table.add();
  table.set(result, 0, 1, "x");
  select(0, 0);
  await grid.duplicate();
  expect(staged()[0]).toEqual([{ a: "x" }, { a: "x" }]);
  expect(new Set(table.inserts.map(({ id }) => id)).size).toBe(2);
  expect(grid.said).toBe("1 row duplicated.");
  expect(app.remark).toContain("Change id in the new row before you apply");
});

test("a key that Postgres can count or make is left to it", async () => {
  const key = (more: object) => [column("id", { nullable: false, ...more }), column("a", { default: "'x'" })];
  for (const [more, values, remark] of [
    [{ default: "gen_random_uuid()", made: true }, { a: null }, null],
    // An identity has no default.
    [{ made: true }, { a: null }, null],
    // It would be another key, and nobody would know.
    [{ default: "'eu'" }, { id: "1", a: null }, "Change id in the new row before you apply, because two rows cannot have the same key."],
    [{ writable: false }, { a: null }, "Duplicated without id, because Postgres sets this column itself."],
  ] as const) {
    show([["1", null]], { columns: key(more) });
    await grid.duplicate();
    // NULL stays NULL, and does not become the default.
    expect(staged()[0]).toEqual([values]);
    expect(app.remark).toBe(remark);
  }
});

test("only a key that nothing makes unique has to be changed", async () => {
  const columns = [column("shop"), column("nr"), column("a")];
  show([["s", "1", "x"]], { columns, primaryKey: ["shop", "nr"] });
  await grid.duplicate();
  expect(staged()[0]).toEqual([{ shop: "s", nr: "1", a: "x" }]);
  expect(app.remark).toBe("Change shop or nr in the new row before you apply, because two rows cannot have the same key.");
  show([["s", "1", "x"]], { columns: [columns[0]!, column("nr", { made: true }), columns[2]!], primaryKey: ["shop", "nr"] });
  await grid.duplicate();
  expect(staged()[0]).toEqual([{ shop: "s", a: "x" }]);
  expect(app.remark).toBe("Of the key, shop is copied, and Postgres makes nr.");
  // A function that somebody wrote can give the same each time, and nobody sees that before the key is another one.
  show([["s", "1", "x"]], { columns: [column("shop", { made: true }), column("nr", { made: true }), columns[2]!], primaryKey: ["shop", "nr"] });
  await grid.duplicate();
  expect(staged()[0]).toEqual([{ a: "x" }]);
  expect(app.remark).toBe("Of the key, Postgres makes shop and nr.");
  show([["s", "1", "x"]], { columns: [column("shop", { default: "'eu'" }), column("nr", { writable: false, made: true }), column("a")], primaryKey: ["shop", "nr", "a"] });
  await grid.duplicate();
  expect(staged()[0]).toEqual([{ shop: "s", a: "x" }]);
  expect(app.remark).toBe("Duplicated without nr, because Postgres sets this column itself. Of the key, shop and a are copied, and Postgres makes nr.");
});

test("rows that are to be deleted are not duplicated", async () => {
  table.remove(result, 1, 1);
  select(0, 0, 2, 0);
  await grid.duplicate();
  expect(staged()[0]).toMatchObject([{ id: "1" }, { id: "3" }]);
  expect(app.remark).toContain("1 row is marked as deleted and was not duplicated.");
  expect(grid.selection.range).toMatchObject({ top: 0, bottom: 1 });
  select(3, 0);
  expect(await refused(grid.duplicate())).toBe("Nothing was duplicated, because this row is marked as deleted.");
});

test("only the long values that a new row needs are read", async () => {
  const columns = [column("id", { default: "x()", made: true }), column("a"), column("b"), column("g", { writable: false })];
  show([["1", "a", "b", "g"], [long(9000), long(9000), "b", long(9000)], ["3", long(9000), "b", "g"], ["4", "a", long(9000), "g"]], { columns });
  // It was the second row's id that is long, so it has no key to be told by. Deleting the third one is enough here.
  table.remove(result, 2, 2);
  const { asked, arrive } = longValues((row, column) => `full ${row} ${column}`);
  arrive();
  select(0, 0, 3, 0);
  await grid.duplicate();
  expect(asked).toEqual([[{ row: 1, columns: [1] }, { row: 3, columns: [2] }]]);
  expect(staged()[0]).toEqual([{ a: "a", b: "b" }, { a: "full 1 1", b: "b" }, { a: "a", b: "full 3 2" }]);
});

test("each limit of duplicating is told, and what is just allowed goes in", async () => {
  many(10_001);
  select(0, 1, 10_000, 1);
  expect(await refused(grid.duplicate())).toBe("Duplicate up to 10,000 rows and 100,000 cells at a time. These are 10,001 rows with 40,004 cells. For more, use SQL.");
  select(0, 1, 9_999, 1);
  await grid.duplicate();
  expect(table.inserts).toHaveLength(10_000);
  many(5_001, WIDE);
  select(0, 1, 5_000, 1);
  expect(await refused(grid.duplicate())).toContain("These are 5,001 rows with 100,020 cells.");
  select(0, 1, 4_999, 1);
  await grid.duplicate();
  expect(table.inserts).toHaveLength(5_000);
  show([["1", "x".repeat(2_000_000), null, "g"], ["2", "x".repeat(1_999_998), null, "g"], ["3", "", null, "g"]]);
  select(0, 0, 2, 0);
  expect(await refused(grid.duplicate())).toBe("Duplicate up to 4 million characters at a time. These are 4,000,001. For more, use SQL.");
  select(0, 0, 1, 0);
  await grid.duplicate();
  expect(table.inserts).toHaveLength(2);

  show(Array.from({ length: 501 }, (_, i) => [String(i), long(9000), "b", "g"]));
  longValues(() => "full").arrive();
  select(0, 0, 500, 0);
  expect(await refused(grid.duplicate())).toBe("Duplicate up to 500 long values at a time. For more, use SQL.");
  select(0, 0, 499, 0);
  await grid.duplicate();
  expect(table.inserts).toHaveLength(500);
});

// Who goes on while an action waits

test.each<[string, () => Promise<void>, number]>([
  ["filled", () => grid.fillDown(), 0],
  ["set to NULL", () => grid.setNull(), 0],
  ["set", () => grid.setAll("new", "stay"), 0],
  // The new rows push the others down.
  ["duplicated", () => grid.duplicate(), PAGE + 2],
])("who selects something else while cells are %s stays there", async (_, action, added) => {
  const arrive = paged(PAGE + 5);
  select(0, 1, PAGE + 1, 1);
  const done = action();
  await soon();
  select(5, 2, 4, 1);
  arrive();
  await done;
  expect(grid.said).not.toBe("");
  expect(table.inserts).toHaveLength(added);
  expect(grid.selection.range).toEqual({ top: 4 + added, bottom: 5 + added, left: 1, right: 2 });
  expect(grid.selection.cursor).toEqual({ row: 4 + added, column: 1 });
});

test("a value that could not be set stays out of the editor of who went on and came back", async () => {
  const arrive = paged(PAGE + 5);
  select(PAGE + 1, 1, 0, 1);
  const done = grid.setAll("new", "stay").then(() => "done", (e: Error) => e.message);
  await soon();
  select(3, 1);
  select(0, 1);
  stop("it was stopped");
  arrive();
  expect(await done).toBe("Nothing was changed, because it was stopped.");
  expect(grid.editing.open).toBeNull();
});

// Many cells

test.each([
  ["filled", 10_001, () => grid.fillDown(), 10_000],
  ["set to NULL", 10_000, () => grid.setNull(), 10_000],
  ["set", 10_000, () => grid.setAll("new", "stay"), 10_000],
  ["duplicated", 9_000, () => grid.duplicate(), 9_000],
])("as many cells as are allowed are %s without a long wait", async (_, rows, action, changed) => {
  const columns = [column("id", { nullable: false }), ...Array.from({ length: 10 }, (_, i) => column(`c${i}`))];
  many(rows, columns);
  for (let i = 1; i <= 10; i++) table.set(result, 0, i, "top");
  const before = table.count;
  select(0, 1, rows - 1, 10);
  const began = performance.now();
  await action();
  const took = performance.now() - began;
  expect(table.count).toBeGreaterThanOrEqual(before + changed - 1);
  expect(took).toBeLessThan(2_000);
});

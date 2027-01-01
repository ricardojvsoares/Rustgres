import { beforeEach, expect, test, vi } from "vitest";
import type { TableMeta } from "./api";
import type { CatalogObject } from "./catalog.svelte";
import { Result } from "./result.svelte";
import type { Tab } from "./tab.svelte";
import { Table } from "./table.svelte";

// What a page has, and a review looks for.
vi.hoisted(() => Object.assign(globalThis, { addEventListener() {} }));
vi.mock("./app.svelte", () => ({ app: { notice: null }, ask: vi.fn(), report: vi.fn() }));

/** A table and one that inherits from it. All rows were written together, and the first two have the same key. */
const ROWS = [["1", "pa", "pb", "7 100 (0,1)"], ["1", "ca", "cb", "7 200 (0,1)"], ["2", "pa", "pb", "7 100 (0,2)"]];

let table: Table;
let result: Result;
let sent: { type: string; xmin?: string; set?: unknown }[];

beforeEach(() => {
  const tab = { id: "t", connectionId: "c", settled: async () => {}, beginWork: () => () => {} } as unknown as Tab;
  table = new Table(() => tab, { schema: "public", name: "t", kind: "table" } as CatalogObject);
  table.meta = { columns: [{ name: "id" }, { name: "a" }, { name: "b" }], primaryKey: ["id"] } as TableMeta;
  result = new Result("", tab);
  result.finish(ROWS, "all", ROWS.length, 1, false);
  vi.stubGlobal("fetch", async (url: string, { body }: { body: string }) => {
    sent = JSON.parse(body).changes;
    if (url.endsWith("/preview")) return Response.json({ sql: sent.map(({ type }) => type) });
    return Response.json({ error: { code: "row_conflict", message: "Changed.", pg: null }, index: 1 }, { status: 409 });
  });
});

const states = () => ROWS.map((_, row) => table.state(result, row));
const [P, C] = [ROWS[0]![3], ROWS[1]![3]];

test("changes to different columns of two rows with one key stay with their rows", async () => {
  table.set(result, 0, 1, "new a");
  table.set(result, 1, 2, "new b");
  expect(table.count).toBe(2);
  const shown = [0, 1, 2].map((row) => [1, 2].map((column) => table.value(result, row, column)));
  expect(shown).toEqual([["new a", undefined], [undefined, "new b"], [undefined, undefined]]);
  await table.preview();
  expect(sent).toMatchObject([{ xmin: P, set: { a: "new a" } }, { xmin: C, set: { b: "new b" } }]);
  expect(sent.map(({ set }) => Object.keys(set as object))).toEqual([["a"], ["b"]]);
});

test("the same column of two rows with one key gets two values", async () => {
  table.set(result, 1, 1, "c");
  table.set(result, 0, 1, "p");
  expect([table.value(result, 0, 1), table.value(result, 1, 1)]).toEqual(["p", "c"]);
  table.setNull(result, 1, 1, [2]);
  expect([table.value(result, 0, 2), table.value(result, 1, 2)]).toEqual([undefined, null]);
});

test("one paste over rows with one key gives each its own line", () => {
  table.write(result, 0, [{ a: "p", b: "pb" }, { a: "c", b: null }, { a: "q" }]);
  expect([0, 1, 2].map((row) => [1, 2].map((column) => table.value(result, row, column))))
    .toEqual([["p", undefined], ["c", null], ["q", undefined]]);
  expect(table.count).toBe(3);
});

test("two rows with one key are deleted both, or one alone", async () => {
  table.remove(result, 0, 1);
  expect(states()).toEqual(["removed", "removed", undefined]);
  await table.preview();
  expect(sent.map(({ type, xmin }) => [type, xmin])).toEqual([["delete", P], ["delete", C]]);
  table.undo(result, 0, 1);
  expect(states()).toEqual([undefined, "removed", undefined]);
  table.set(result, 0, 1, "kept");
  expect(states()).toEqual(["changed", "removed", undefined]);
  await table.preview();
  expect(sent.map(({ type, xmin }) => [type, xmin])).toEqual([["delete", C], ["update", P]]);
});

test("only the row that failed is marked", async () => {
  table.set(result, 0, 1, "p");
  table.set(result, 1, 1, "c");
  await table.preview();
  await table.apply();
  expect([0, 1, 2].map((row) => table.isFailed(result, row))).toEqual([false, true, false]);
});

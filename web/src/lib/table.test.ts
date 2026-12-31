import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { StreamItem } from "./api";
import { Tab } from "./tab.svelte";

// What a page has, and these modules look for when they are loaded.
vi.hoisted(() => Object.assign(globalThis, { addEventListener() {}, localStorage: { getItem: () => null, setItem() {} } }));
vi.mock("./layout.svelte", () => ({ layout: { results: true }, setLayout() {} }));
vi.mock("./history.svelte", () => ({ history: { changed() {} } }));
vi.mock("./app.svelte", () => ({ app: { notice: null, connectionId: null }, ask: vi.fn(), report: vi.fn() }));

let names: string[];
let failure: string | null;
let asked: { filter: string | null; sort: unknown }[];
let tab: Tab;

/** What the server answers for a table with these columns. */
function answer(): StreamItem[] {
  const columns = names.map((name) => ({ name, typeName: "int4" }));
  const meta = { schema: "public", name: "t", kind: "table", primaryKey: [], columns };
  const error = { kind: "error", message: failure, detail: null, hint: null, sqlstate: "42703", position: null };
  return [
    { type: "table", editable: false, reason: null, meta },
    { type: "statement", index: 0, start: 0, end: 8, sql: "SELECT …", ddl: false },
    ...(failure
      ? [{ type: "failed", index: 0, error, ms: 1 }]
      : [{ type: "columns", index: 0, resultId: 1, columns }, ["1", "2"], { type: "done", index: 0, rows: 1, ms: 1, end: "all", open: false }]),
    { type: "tx", state: "auto" },
  ] as StreamItem[];
}

beforeEach(() => {
  names = ["id", "a"];
  failure = null;
  asked = [];
  const object = { oid: 1, kind: "table", schema: "public", name: "t" } as Tab["object"];
  tab = new Tab({ id: "t", connectionId: "c", title: "t", sql: "", revision: 0, object });
  vi.stubGlobal("fetch", async (_url: string, options: { body: string }) => {
    const { filter, sort } = JSON.parse(options.body);
    asked.push({ filter, sort });
    return new Response(answer().map((item) => `${JSON.stringify(item)}\n`).join(""));
  });
});
afterEach(() => vi.unstubAllGlobals());

test("a sort by a column that is gone is said once, and forgotten", async () => {
  const table = tab.table!;
  await table.nextSort("a");
  expect([table.sort, table.lostSort]).toEqual([{ column: "a", descending: false }, undefined]);

  names = ["id", "b"];
  await table.reload();
  expect([table.sort, table.lostSort]).toEqual([null, "a"]);
  expect(tab.failure).toBeNull();
  expect(tab.shown?.known).toBe(1);

  await table.reload({ filter: "true" });
  expect(asked.at(-1)).toEqual({ filter: "true", sort: null });
  expect(table.lostSort).toBeUndefined();
});

test("a sort by a column that is there outlasts an error", async () => {
  const table = tab.table!;
  await table.nextSort("a");
  failure = 'column "nope" does not exist';
  await table.reload({ filter: "nope = 1" });
  expect(tab.failure?.text).toBe(failure);
  expect([table.sort, table.lostSort]).toEqual([{ column: "a", descending: false }, undefined]);
});

test("a filter that names the lost column too still shows its own error, and can be changed", async () => {
  const table = tab.table!;
  await table.reload({ filter: "a > 1", sort: { column: "a", descending: true } });
  names = ["id"];
  failure = 'column "a" does not exist';
  await table.reload();
  expect(tab.failure?.text).toBe(failure);
  expect([table.sort, table.lostSort]).toEqual([null, "a"]);

  failure = null;
  await table.reload({ filter: "" });
  expect(tab.failure).toBeNull();
  expect(tab.shown?.known).toBe(1);
});

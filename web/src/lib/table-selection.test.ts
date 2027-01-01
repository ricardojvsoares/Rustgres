import { expect, test, vi } from "vitest";
import type { TableMeta } from "./api";
import type { CatalogObject } from "./catalog.svelte";
import { PAGE } from "./grid/pages";
import { Result } from "./result.svelte";
import type { Tab } from "./tab.svelte";
import { Table } from "./table.svelte";

vi.mock("./app.svelte", () => ({ app: { notice: null }, ask: vi.fn(), report: vi.fn() }));

/** Makes the pages of a table whose rows have these keys. The version of each row says where it is, too. */
const pageOf = (key = (row: number) => row) => (number: number) =>
  Array.from({ length: PAGE }, (_, i) => [String(key(number * PAGE + i)), "a", "b", `1 7 (${number},${i})`]);
const page = pageOf();

/** A table with the columns `id`, `a` and `b`, of which the browser has the first and the third page. */
function open(page = pageOf()) {
  const table = new Table(() => ({}) as Tab, { schema: "public", name: "t", kind: "table" } as CatalogObject);
  table.meta = { columns: [{ name: "id" }, { name: "a" }, { name: "b" }], primaryKey: ["id"] } as TableMeta;
  const result = new Result("", {} as Tab);
  result.resultId = 1;
  result.finish(page(0), "more", PAGE, 1, true);
  result.pages.put(2, page(2));
  const set = (row: number, column: number) => table.set(result, row + table.inserts.length, column, "new", "a");
  const changes = (first: number, rows: number, ...columns: number[]) => table.changesIn(result, { first, rows, added: 0, columns });
  return { table, result, set, changes };
}

test("only changed rows of the selection count, each once", () => {
  const { table, set, changes } = open();
  expect(changes(0, 5000, 0, 1, 2)).toEqual({ rows: 0, sure: true });
  // New rows shift the numbers on the screen, but not those of the selection.
  table.add();
  table.add();
  set(3, 1);
  set(3, 2);
  set(4, 2);
  set(1007, 1);
  expect(changes(0, 5000, 0, 1, 2)).toEqual({ rows: 3, sure: true });
  expect(changes(3, 1, 0, 1, 2)).toEqual({ rows: 1, sure: true });
  expect(changes(4, 1004, 0, 1, 2)).toEqual({ rows: 2, sure: true });
  expect(changes(4, 1003, 0, 1, 2)).toEqual({ rows: 1, sure: true });
  expect(changes(5, 1000, 0, 1, 2)).toEqual({ rows: 0, sure: true });
});

test("a change in a column that is not selected does not count, but a deletion does", () => {
  const { table, result, set, changes } = open();
  set(3, 1);
  expect(changes(0, 10, 0, 2)).toEqual({ rows: 0, sure: true });
  expect(changes(0, 10, 1)).toEqual({ rows: 1, sure: true });
  table.remove(result, 5, 6);
  expect(changes(0, 10, 0)).toEqual({ rows: 2, sure: true });
});

test("nobody can tell whether a changed row is selected that is not here any more", () => {
  const { result, set, changes } = open();
  set(1007, 1);
  result.pages.clear();
  result.pages.put(0, page(0));
  expect(changes(400, 200, 1)).toEqual({ rows: 0, sure: false });
  // All of these are here, and it is none of them.
  expect(changes(400, 100, 1)).toEqual({ rows: 0, sure: true });
});

test("two rows with one key, as in a table and one that inherits from it, are told apart", () => {
  const twins = pageOf((row) => (row === 1 ? 0 : row));
  const { result, set, changes } = open(twins);
  set(0, 1);
  set(1007, 1);
  expect(changes(0, 5000, 1)).toEqual({ rows: 2, sure: true });
  expect(changes(1, 1, 1)).toEqual({ rows: 0, sure: true });
  result.pages.clear();
  result.pages.put(0, twins(0));
  // The change in row 1007 is selected, and not here.
  expect(changes(400, 1000, 1)).toEqual({ rows: 0, sure: false });
});

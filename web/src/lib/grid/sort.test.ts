import { expect, test, vi } from "vitest";
import type { Column } from "../api";
import type { Result } from "../result.svelte";
import type { Tab } from "../tab.svelte";
import { Table } from "../table.svelte";
import type { Shown } from "./cells.svelte";
import { sortBy } from "./sort";

vi.mock("../app.svelte", () => ({ app: { notice: null }, ask: vi.fn(), report: vi.fn() }));

/** A table tab with these columns, and how often it reads its rows. */
function open(...names: string[]) {
  const table = new Table(() => ({}) as Tab, { schema: "public", name: "t", kind: "table" } as Table["object"]);
  const reload = vi.spyOn(table, "reload").mockResolvedValue();
  const result = { columns: names.map((name) => ({ name, typeName: "text" }) as Column) } as Result;
  return { of: { tab: {}, result, table } as Shown, reload };
}

test.each([["ascending", false], ["descending", true], ["with the next direction", undefined]])(
  "sorting a table without columns %s does nothing", (_, descending) => {
    const { of, reload } = open();
    sortBy(of, 0, descending);
    expect(reload).not.toHaveBeenCalled();
  });

test("a table with columns is sorted by the name of the column", () => {
  const { of, reload } = open("a", "b");
  sortBy(of, 1, true);
  expect(reload).toHaveBeenLastCalledWith({ sort: { column: "b", descending: true } });
  sortBy(of, 0);
  expect(reload).toHaveBeenLastCalledWith({ sort: { column: "a", descending: false } });
});

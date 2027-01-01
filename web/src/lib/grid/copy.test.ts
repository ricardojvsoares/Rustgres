import { beforeEach, expect, test, vi } from "vitest";
import type { Cell, Column, End } from "../api";
import { Result } from "../result.svelte";
import type { Tab } from "../tab.svelte";
import type { Table } from "../table.svelte";
import { Cells, type Shown } from "./cells.svelte";
import { copy } from "./copy";
import { Selection } from "./selection.svelte";
import type { GridState } from "./state.svelte";
import type { Viewport } from "./viewport.svelte";

vi.mock("../app.svelte", () => ({ app: { notice: null, remark: null }, ask: vi.fn(), report: vi.fn() }));
vi.mock("../preferences.svelte", () => ({ preferences: {} }));
vi.mock("./clipboard", () => ({
  copyLater: async (text: Promise<string>) => {
    copied.push(await text);
    return () => true;
  },
  remember: () => {},
}));

let copied: string[];
let asked: string[];

beforeEach(() => {
  copied = [];
  asked = [];
  vi.stubGlobal("fetch", async (url: string) => {
    asked.push(url);
    return Response.json({ text: "from the server" });
  });
});

/** A grid with these rows, all of them selected. */
function select(columns: Column[], rows: Cell[][], { end, broken }: { end?: End; broken?: string } = { end: "all" }) {
  const tab = { id: "t", results: [], waitFor: (work: () => Promise<unknown>) => work() } as unknown as Tab;
  const result = new Result("", tab);
  result.columns = columns;
  result.broken = broken;
  if (end) result.finish(rows, end, rows.length, 1, true);
  const table = { inserts: [], changes: {}, value: () => undefined, object: { schema: "public", name: "t" } } as unknown as Table;
  const of: Shown = { tab, result, table };
  tab.shown = result;
  const cells = new Cells(of);
  const selection = new Selection(of, cells, { reveal() {} } as unknown as Viewport);
  selection.move(0, 0, false);
  selection.move(rows.length - 1, columns.length - 1, true);
  return { of, cells, selection } as GridState;
}

const WAYS = [
  ["the cells", {}], ["the cells with headers", { headers: true }],
  ["whole rows", { rows: true }], ["whole rows with headers", { rows: true, headers: true }],
  ["CSV", { as: "csv" }], ["JSON", { as: "json" }], ["INSERT", { as: "insert" }],
] as const;
const ONE = [{ name: "a", typeName: "text" }] as Column[];

for (const [name, how] of WAYS) {
  test(`${name} of a result without columns are nothing to copy`, async () => {
    for (const rows of [[[], [], []], [[]], []]) {
      await expect(copy(select([], rows), how)).rejects.toThrow(/^There are no columns to copy\.$/);
    }
    expect([asked, copied]).toEqual([[], []]);
    await copy(select(ONE, [["x"], ["y"]]), how);
    expect(copied).toHaveLength(1);
  });
}

test("a result that has no columns yet is not taken for one without any", async () => {
  await expect(copy(select([], [], {}))).rejects.toThrow("Nothing was copied, because no rows are here yet.");
  await expect(copy(select([], [], { broken: "The query failed." }))).rejects.toThrow("Nothing was copied. The query failed.");
});

test("who copies too many whole rows is told to select their columns too, because a file has only those", async () => {
  const wide = [...ONE, { name: "b", typeName: "text" }] as Column[];
  const long = { short: "x", bytes: 9000 };
  const cases: [Cell[][], string][] = [
    [Array.from({ length: 10_001 }, () => ["x", "y"]), "10,000 rows"],
    [Array.from({ length: 2 }, () => ["x".repeat(6_000_000), "y"]), "10 MB"],
    [Array.from({ length: 501 }, () => [long, "y"]), "500 long values"],
  ];
  for (const [rows, most] of cases) {
    const grid = select(wide, rows);
    const all = `Copy up to ${most} at a time, or export the selection.`;
    await expect(copy(grid)).rejects.toThrow(all);
    await expect(copy(grid, { rows: true })).rejects.toThrow(all);
    grid.selection.move(0, 0, false);
    grid.selection.move(rows.length - 1, 0, true);
    await expect(copy(grid)).rejects.toThrow(all);
    await expect(copy(grid, { rows: true })).rejects.toThrow(
      `Copy up to ${most} at a time, or select all columns of these rows and export the selection.`,
    );
  }
  expect([asked, copied]).toEqual([[], []]);
});

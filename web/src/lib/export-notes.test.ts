import { expect, test } from "vitest";
import type { Column, Styles } from "./api";
import { notes, refusal, selectionNotes } from "./export-notes";
import type { Result, Selected } from "./result.svelte";

const of = (columns: Partial<Column>[], rest: Partial<Result> = {}) =>
  ({ columns: columns.map((column) => ({ name: "a", typeName: "text", ...column })), limited: false, ...rest }) as Result;
const all = (...args: Parameters<typeof notes>) => notes(...args).join(" ");

test("nothing is said when a file lacks nothing", () => {
  for (const format of ["csv", "tsv", "json", "jsonl", "markdown"] as const) expect(notes(format, of([{}]), 0)).toEqual([]);
  expect(refusal("insert", of([{}]))).toBeNull();
});

test("changes that are not applied are not in the file", () => {
  expect(all("csv", of([{}]), 1)).toContain("1 change that you have not applied is not in the file");
  expect(all("csv", of([{}]), 1200)).toContain("1,200 changes that you have not applied are not in the file");
});

test("what the row limit cut off is said", () => {
  expect(all("csv", of([{}], { limit: 500, limited: true, total: 500 }), 0)).toContain("only the first 500 rows");
  expect(all("csv", of([{}], { limit: 500 }), 0)).toContain("at most 500 rows");
  expect(all("csv", of([{}], { limit: 500, total: 20 }), 0)).toBe("");
});

test("a JSON null is told apart only where the format cannot", () => {
  const result = of([{ name: "x" }, { name: "doc", typeName: "jsonb" }, { name: "raw", typeName: "json" }]);
  for (const format of ["json", "jsonl"] as const) expect(all(format, result, 0)).toContain("null in “doc” and “raw”");
  for (const format of ["csv", "tsv", "markdown"] as const) expect(all(format, result, 0)).toBe("");
});

test("a script tells what it leaves out and what it does not move", () => {
  const result = of([{ name: "id", fill: "identity" }, { name: "n", fill: "sequence" }, { name: "sum", fill: "generated" }]);
  for (const format of ["insert", "copy"] as const) {
    expect(all(format, result, 0)).toContain("“sum” is left out, because Postgres generates it");
    expect(all(format, result, 0)).toContain("The sequences of “id” and “n” are not moved");
  }
  expect(all("csv", result, 0)).toBe("");
});

test("many names are not all listed", () => {
  const columns = Array.from({ length: 9 }, (_, i) => ({ name: `c${i}`, fill: "generated" as const }));
  expect(all("copy", of(columns), 0)).toContain("“c0”, “c1”, “c2” and 6 others are left out, because Postgres generates them");
});

test.each([
  ["money", "money", "::numeric,", "type numeric too"],
  ["money[]", "money", "::numeric[]", "type numeric[] too"],
  ["regclass", "names", "::oid", "same database"],
  ["regtype[]", "names", "::oid[]", "same database"],
  ["price_range", "money", "one by one", "leave the column out"],
  ["float8", "floats", "SET extra_float_digits = 1;", "stay in that tab"],
] as const)("a script with %s is refused with a way out", (typeName, depends, ...ways) => {
  const result = of([{ name: "ok" }, { name: "bad", typeName, depends }]);
  for (const format of ["insert", "copy"] as const) {
    expect(refusal(format, result)).toContain("“bad”");
    for (const way of ways) expect(refusal(format, result)).toContain(way);
  }
  expect(refusal("csv", result)).toBeNull();
});

test("a column that is not written refuses nothing", () => {
  expect(refusal("insert", of([{ name: "n" }, { typeName: "money", depends: "money", fill: "generated" }]))).toBeNull();
});

test.each<[Styles, string]>([
  [{ date: "German" }, "Run SET DateStyle = 'ISO'; in"],
  [{ interval: "iso_8601" }, "Run SET IntervalStyle = 'postgres'; in"],
  [{ date: "German", interval: "iso_8601" }, "Run SET DateStyle = 'ISO'; SET IntervalStyle = 'postgres'; in"],
])("a script with another style is refused with the setting to change", (styles, way) => {
  expect(refusal("copy", of([{}], { styles }))).toContain(way);
  expect(refusal("json", of([{}], { styles }))).toBeNull();
});

test("a result without columns is refused where the server refuses it", () => {
  for (const format of ["tsv", "markdown", "insert", "copy"] as const) expect(refusal(format, of([]))).toContain("only as CSV, JSON or JSONL");
  for (const format of ["csv", "json", "jsonl"] as const) expect(refusal(format, of([]))).toBeNull();
});

/** Three rows and these columns. */
const pick = (columns: number[], rest: Partial<Selected> = {}): Selected => ({ first: 0, rows: 3, added: 0, columns, ...rest });
const NONE = { rows: 0, sure: true };

test("a selection says how many of its own rows have changes, or that it cannot tell", () => {
  const says = (rows: number, sure: boolean) => selectionNotes("csv", of([{}]), pick([0]), { rows, sure }).join(" ");
  expect(says(0, true)).toBe("");
  expect(says(1, true)).toBe("1 selected row has changes that you have not applied. The file has what is in the database.");
  expect(says(1200, true)).toContain("1,200 selected rows have changes that you have not applied.");
  // Some were found, but there can be more.
  for (const rows of [0, 2]) {
    expect(says(rows, false)).toBe("Selected rows can have changes that you have not applied. The file has what is in the database.");
  }
});

test("new rows are left out of a selection, and counted", () => {
  const says = (added: number) => selectionNotes("csv", of([{}]), pick([0], { added }), NONE).join(" ");
  expect(says(1)).toBe("1 new row is left out, because it is not in the database yet.");
  expect(says(2)).toBe("2 new rows are left out, because they are not in the database yet.");
});

test("only the selected columns count, and the row limit does not", () => {
  const columns: Partial<Column>[] = [
    { name: "id", fill: "identity" }, { name: "doc", typeName: "jsonb" }, { name: "price", typeName: "money", depends: "money" },
    { name: "sum", fill: "generated" }, { name: "n" },
  ];
  const result = of(columns, { limit: 500, limited: true, total: 500 });
  const says = (format: "json" | "insert", ...picked: number[]) => selectionNotes(format, result, pick(picked), NONE).join(" ");
  expect(says("json", 0, 2, 3, 4)).toBe("");
  expect(says("json", 1)).toContain("null in “doc”");
  expect(says("insert", 0)).toContain("The sequence of “id” is not moved");
  expect(says("insert", 3, 4)).toContain("“sum” is left out");
  expect(says("insert", 4)).not.toMatch(/“id”|“sum”/);
  expect(refusal("insert", result, pick([0, 1, 3, 4]))).toBeNull();
  expect(refusal("insert", result, pick([2]))).toContain("“price”");
});

test("a script of some columns says what happens to the others", () => {
  const result = of([{ name: "a" }, { name: "b" }, { name: "sum", fill: "generated" }]);
  const says = (format: "csv" | "copy", ...picked: number[]) => selectionNotes(format, result, pick(picked), NONE).join(" ");
  const others = "The script names only the selected columns. The others get their defaults, and the script fails where one of them needs a value.";
  expect(says("copy", 0)).toBe(others);
  // Postgres fills the generated one in any case.
  expect(says("copy", 0, 1)).toBe("");
  expect(says("csv", 0)).toBe("");
});

test("a script needs a column that Postgres does not generate", () => {
  const result = of([{ name: "a" }, { name: "sum", fill: "generated" }]);
  expect(refusal("insert", result, pick([1]))).toBe("Postgres generates all of these columns, so a script would have nothing to write.");
  expect(refusal("csv", result, pick([1]))).toBeNull();
  expect(refusal("insert", result, pick([0, 1]))).toBeNull();
  expect(refusal("insert", result)).toBeNull();
});

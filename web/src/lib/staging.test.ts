import { expect, test } from "vitest";
import type { Cell } from "./api";
import { filled, Later, replace, valueIn, written, type Insert, type Patch, type RowChange, type Staged, type StoredRow } from "./staging";

/** A row as Postgres has it. */
const stored = (id: string, cells: Record<string, Cell>): StoredRow => ({ key: [id], xmin: "7", value: (name) => cells[name] });
const row = stored("1", { a: "x", b: null });
const update = (set: Record<string, string | null>): RowChange => ({ type: "update", key: ["1"], xmin: "7", set });
const gone: RowChange = { type: "delete", key: ["1"], xmin: "7" };
const NOTHING: Staged = { inserts: [], rows: new Map() };

test("a value is staged only when Postgres has another one", () => {
  expect(written(undefined, row, { a: "y" })).toEqual(update({ a: "y" }));
  expect(written(undefined, row, { a: "x" })).toBeUndefined();
  expect(written(undefined, row, { a: "x", b: "" })).toEqual(update({ b: "" }));
  expect(written(undefined, row, { b: null })).toBeUndefined();
});

test("the value that Postgres has takes back what was staged before", () => {
  const before = update({ a: "y", b: "z" });
  expect(written(before, row, { a: "x" })).toEqual(update({ b: "z" }));
  expect(written(before, row, { a: "x", b: null })).toBeUndefined();
  expect(written(before, row, { a: "again" })).toEqual(update({ a: "again", b: "z" }));
  expect(before).toEqual(update({ a: "y", b: "z" }));
});

test("a line can take back what a new row had", () => {
  const before = { a: "1", b: "2" };
  expect(filled(before, { a: undefined, c: null })).toStrictEqual({ b: "2", c: null });
  expect(before).toStrictEqual({ a: "1", b: "2" });
  expect(written(update({ a: "y", b: "z" }), row, { a: undefined })).toStrictEqual(update({ b: "z" }));
});

test("a value that is here only in part counts as another one", () => {
  const long = stored("1", { a: { short: "xx", bytes: 5000 } as Cell });
  expect(written(undefined, long, { a: "xx" })).toEqual(update({ a: "xx" }));
});

test("a row that is to be deleted stays so", () => {
  expect(written(gone, row, { a: "y" })).toBe(gone);
});

test("columns can have the names of what every object has", () => {
  for (const name of ["constructor", "toString", "__proto__"]) {
    expect(valueIn({}, name)).toBeUndefined();
    const change = written(undefined, row, { [name]: "y" }) as Extract<RowChange, { type: "update" }>;
    expect(valueIn(change.set, name)).toBe("y");
    expect(JSON.stringify(change.set)).toBe(`{"${name}":"y"}`);
  }
});

test("nothing is copied when nothing changes", () => {
  expect(replace(NOTHING, { rows: new Map() })).toBe(NOTHING);
});

test("a patch leaves what was staged before as it was, and can be taken back", () => {
  const inserts: Insert[] = [{ id: "new", values: { a: "1" } }];
  const before: Staged = { inserts, rows: new Map([["1", update({ a: "y" })], ["2", gone]]) };
  const copy = structuredClone(before);
  const patch: Patch = { rows: new Map([["1", undefined], ["2", update({ b: "z" })], ["3", gone]]), inserts: [] };

  const after = replace(before, patch);
  expect(after).toEqual({ inserts: [], rows: new Map([["2", update({ b: "z" })], ["3", gone]]) });
  expect(before).toEqual(copy);
  // New rows that a patch does not speak of stay the same ones.
  expect(replace(before, { rows: patch.rows }).inserts).toBe(inserts);

  const back: Patch = { rows: new Map([...patch.rows.keys()].map((id) => [id, before.rows.get(id)])), inserts: before.inserts };
  expect(replace(after, back)).toEqual(before);
});

test.each([[10_000, 10], [63, 1_599]])("%i rows with %i columns are staged at once, and again over that", (rows, columns) => {
  // Seconds would say more about the computer. Once each cell copied all the others.
  const { entries } = Object;
  let work = 0;
  // Nothing that remembers the calls, which would be as much as the values.
  Object.entries = (of: object) => {
    const all = entries(of);
    work += all.length;
    return all;
  };
  const counted = <T extends object>(values: T): T =>
    new Proxy(values, { get: (of, name) => (work++, Reflect.get(of, name) as unknown) });
  const names = Array.from({ length: columns }, (_, i) => `c${i}`);
  const values = (text: string) => counted(Object.fromEntries(names.map((name) => [name, text])));
  let now = NOTHING;
  for (const text of ["one", "two"]) {
    const changes = Array.from({ length: rows }, (_, i): [string, RowChange | undefined] => {
      const id = `["${i}"]`;
      const row: StoredRow = { ...stored(String(i), {}), value: () => void work++ };
      const change = written(now.rows.get(id), row, values(text));
      return [id, change?.type === "update" ? { ...change, set: counted(change.set) } : change];
    });
    now = replace(now, { rows: new Map(changes) });
  }
  Object.entries = entries;
  expect(now.rows.size).toBe(rows);
  // In both rounds the new value, the one in the table and a copy, and in the second one also the value before.
  expect(work).toBe(7 * rows * columns);
});

test("what was written later adds up, and a whole row stays one", () => {
  const later = new Later(false, () => {});
  later.note(new Map([["1", ["a"]]]));
  later.note(new Map<string, string[] | "all">([["1", ["b"]], ["2", "all"]]));
  later.note(new Map([["2", ["a"]]]));
  expect([later.has("1", ["a"]), later.has("1", ["c", "b"]), later.has("1", ["c"])]).toEqual([true, true, false]);
  expect([later.has("2", ["c"]), later.has("3", ["a"])]).toEqual([true, false]);
});

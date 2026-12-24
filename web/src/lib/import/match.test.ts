import { expect, test } from "vitest";
import { choose, inOrder, leftOver, match, type TargetColumn } from "./match";

const column = (name: string, more: Partial<TargetColumn> = {}): TargetColumn => ({
  name, typeName: "text", writable: true, required: false, ...more,
});
const columns = (...names: string[]) => names.map((name) => column(name));
const none = new Map<string, string | null>();
const plain = (map: ReadonlyMap<string, unknown>) => Object.fromEntries(map);

test("exact names come before names that differ in case", () => {
  expect(plain(match(["ID", "id", "Name"], columns("id", "name"), none))).toEqual({ id: "id", Name: "name" });
  expect(plain(match(["ID"], columns("id", "Id"), none))).toEqual({});
  expect(plain(match(["ID", "Id"], columns("id"), none))).toEqual({});
  // What is matched exactly is no longer in doubt.
  expect(plain(match(["ID", "Id"], columns("id", "Id"), none))).toEqual({ Id: "Id", ID: "id" });
  expect(plain(match(["__proto__", "ÉTÉ"], columns("__proto__", "été"), none))).toEqual(
    Object.fromEntries([["__proto__", "__proto__"], ["ÉTÉ", "été"]]),
  );
});

test("columns that Postgres fills in are not matched", () => {
  expect(plain(match(["id", "a"], [column("id", { writable: false }), column("a")], none))).toEqual({ a: "a" });
});

test("a choice stays, and nothing else gets its column", () => {
  const targets = columns("a", "b", "c");
  expect(plain(match(["a", "b"], targets, new Map([["b", "a"]])))).toEqual({ b: "a" });
  expect(plain(match(["a", "b"], targets, new Map([["a", null]])))).toEqual({ b: "b" });
  expect(plain(match(["x"], targets, new Map([["x", "c"]])))).toEqual({ x: "c" });
  // Neither the file nor the table has to have what was chosen once.
  expect(plain(match(["a"], targets, new Map([["gone", "b"], ["a", "gone"]])))).toEqual({ a: "a" });
});

test("choosing a column that is taken frees it", () => {
  const targets = columns("a", "b");
  const chosen = choose(none, match(["a", "b"], targets, none), "b", "a");
  expect(plain(chosen)).toEqual({ a: null, b: "a" });
  expect(plain(match(["a", "b"], targets, chosen))).toEqual({ b: "a" });
  expect(plain(choose(chosen, match(["a", "b"], targets, chosen), "b", null))).toEqual({ a: null, b: null });
});

test("without names the columns are matched in order", () => {
  const targets = [column("id", { writable: false }), column("a"), column("b")];
  expect(plain(inOrder(["column_1", "column_2", "column_3"], targets))).toEqual({ column_1: "a", column_2: "b", column_3: null });
});

test("what is left over is known", () => {
  const targets = [column("id", { writable: false }), column("a"), column("b", { required: true }), column("c"), column("d", { required: true })];
  const names = ["id", "a", "d", "x"];
  expect(leftOver(names, targets, match(names, targets, none))).toEqual({
    nowhere: ["id", "x"], required: ["b"], unfilled: ["c"],
  });
});

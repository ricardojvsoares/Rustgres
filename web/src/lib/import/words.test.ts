import { expect, test } from "vitest";
import { fileSize, notWritten, sideEffects, summary, type Affected } from "./words";
import type { Outcome } from "./transfer";

const outcome = (change: Partial<Outcome>): Outcome => ({
  read: 0, inserted: 0, updated: 0, kept: 0, deleted: 0, invalid: { rows: 0, first: [] }, unexpected: [], ...change,
});

test("a file's size is short", () => {
  expect([0, 1, 999, 1500, 52_428_800, 3e9].map(fileSize)).toEqual(["0 bytes", "1 byte", "999 bytes", "1.5 KB", "52.4 MB", "3 GB"]);
});

test("the result says exactly what happened", () => {
  expect(summary(outcome({ read: 1200, inserted: 1200 }), "keep")).toEqual(["1,200 rows added"]);
  expect(summary(outcome({ read: 1, inserted: 1 }), "keep")).toEqual(["1 row added"]);
  expect(summary(outcome({ read: 5, inserted: 2, updated: 3 }), "update")).toEqual(["2 rows added", "3 rows updated"]);
  expect(summary(outcome({ read: 5, kept: 5 }), "leave")).toEqual(["0 rows added", "5 rows left as they were"]);
  expect(summary(outcome({ read: 3, inserted: 3, deleted: 7 }), "replace")).toEqual(["7 rows deleted", "3 rows added"]);
  expect(summary(outcome({ read: 4, inserted: 3, invalid: { rows: 1, first: [] } }), "keep")).toEqual(["3 rows added", "1 invalid row skipped"]);
});

test("rows that are missing without a reason are named", () => {
  expect(notWritten(outcome({ read: 9, inserted: 2, updated: 1, kept: 1, invalid: { rows: 2, first: [] } }))).toBe(3);
  expect(notWritten(outcome({ read: 2, inserted: 2 }))).toBe(0);
});

test("what replacing does to other tables is said in sentences", () => {
  const tables = (action: Affected["action"], ...names: string[]) => names.map((table) => ({ schema: "public", table, action }));
  expect(sideEffects([])).toBe("");
  expect(sideEffects(tables("delete", "orders"))).toBe("Rows of public.orders that refer to the old rows are deleted too.");
  expect(sideEffects([...tables("setNull", "notes"), ...tables("delete", "orders", "invoices"), ...tables("setDefault", "marks")])).toBe(
    "Rows of public.orders and public.invoices that refer to the old rows are deleted too. "
      + "In public.notes the reference is set to NULL. In public.marks the reference is set to its default.",
  );
  // Two foreign keys of one table are one table.
  expect(sideEffects(tables("setNull", "notes", "notes"))).toBe("In public.notes the reference is set to NULL.");
  expect(sideEffects(tables("setNull", "a", "b", "c", "d", "e"))).toBe(
    "In public.a, public.b, public.c, public.d and public.e the reference is set to NULL.");
  expect(sideEffects(tables("delete", "a", "b", "c", "d", "e", "f", "g", "h"))).toBe(
    "Rows of public.a, public.b, public.c, public.d, public.e and 3 more that refer to the old rows are deleted too.");
});

test("rows that were added or updated are not told apart when the server cannot", () => {
  // A trigger skipped one of three rows. The server then counts every written row as updated.
  expect(summary(outcome({ read: 3, updated: 2 }), "update")).toEqual(["2 rows added or updated"]);
  expect(summary(outcome({ read: 2, updated: 2 }), "update")).toEqual(["0 rows added", "2 rows updated"]);
  expect(summary(outcome({ read: 3, inserted: 1, updated: 1 }), "update")).toEqual(["1 row added", "1 row updated"]);
});

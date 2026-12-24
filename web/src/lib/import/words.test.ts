import { expect, test } from "vitest";
import { fileSize, notWritten, summary } from "./words";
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

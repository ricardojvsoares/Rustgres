import { expect, test } from "vitest";
import { drafted, nameFrom, type Draft, type Kind } from "./create";

test("the name of a table comes from the name of the file", () => {
  expect(nameFrom("people.csv")).toBe("people");
  expect(nameFrom("Orders 2024-12.final.JSONL")).toBe("orders_2024_12_final");
  expect(nameFrom("Straße_№1.csv")).toBe("straße__1");
  // As macOS writes it, the accent is a character of its own.
  expect(nameFrom("cafe\u0301.csv")).toBe("caf\u00e9");
  expect(nameFrom("README")).toBe("readme");
  expect(nameFrom(".csv")).toBe("_csv");
});

test("the name of a long file is as long as Postgres allows, and ends with a whole character", () => {
  expect(nameFrom(`${"a".repeat(80)}.csv`)).toBe("a".repeat(63));
  expect(nameFrom(`${"é".repeat(40)}.csv`)).toBe("é".repeat(31));
});

test("what the user decided counts more than what the file suggests", () => {
  const suggested: { name: string; kind: Kind }[] = [{ name: "Id", kind: "bigint" }, { name: "price", kind: "numeric" }, { name: "note", kind: "text" }];
  const drafts = new Map<string, Draft>([["price", { kind: "text", out: true }], ["note", { name: "" }], ["gone", { name: "x" }]]);
  expect(drafted(suggested, drafts)).toEqual([
    { from: "Id", to: "Id", kind: "bigint", out: false },
    { from: "price", to: "price", kind: "text", out: true },
    // An empty name is a decision too. The server says that it needs one.
    { from: "note", to: "", kind: "text", out: false },
  ]);
});

import { expect, test } from "vitest";
import { groupTables } from "./table-groups";

const input = (...names: string[]) => names.map((name, oid) => ({ name, oid }));

test("only repeated prefixes become folders; every full name and identity stays intact", () => {
  const [plain, a, b, c, alone, leading, colliding] = input(
    "plain", "products_product", "products_price_history", "products_category",
    "orders_order", "_hidden", "products",
  );
  expect(groupTables([plain!, a!, b!, c!, alone!, leading!, colliding!])).toEqual([
    { kind: "table", table: plain },
    { kind: "prefix", prefix: "products", tables: [a, b, c] },
    { kind: "table", table: alone },
    { kind: "table", table: leading },
    { kind: "table", table: colliding },
  ]);
});

test("groups are independent, with no empty prefix or nesting", () => {
  const [a, b, c, d, e, f] = input("_first", "_second", "a_b_c", "a_b_d", "b_x", "b_y");
  expect(groupTables([a!, b!, c!, d!, e!, f!])).toEqual([
    { kind: "table", table: a }, { kind: "table", table: b },
    { kind: "prefix", prefix: "a", tables: [c, d] },
    { kind: "prefix", prefix: "b", tables: [e, f] },
  ]);
  expect(groupTables([c!])).toEqual([{ kind: "table", table: c }]);
});

test("large groups retain every table once and preserve order", () => {
  const tables = input(...Array.from({ length: 10_000 }, (_, i) => `product_${i}`));
  expect(groupTables(tables)).toEqual([{ kind: "prefix", prefix: "product", tables }]);
});

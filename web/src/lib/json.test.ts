import { expect, test } from "vitest";
import { layOutJson } from "./json";

test("the layout is the usual one", () => {
  for (const value of [{}, [], { a: 1, b: [true, null, "x"], c: {}, d: [[], [{}]] }, "text", 1, null, [[1, 2], [3]]]) {
    expect(layOutJson(JSON.stringify(value))).toBe(JSON.stringify(value, null, 2));
  }
  expect(layOutJson(' { "a" :\n[ 1 , 2 ] , "b":{ } } ')).toBe('{\n  "a": [\n    1,\n    2\n  ],\n  "b": {}\n}');
});

test("every value stays as it was written", () => {
  expect(layOutJson("[9007199254740993,1.10,1e400,-0,0.1000000000000000055511151231257827]")).toBe(
    "[\n  9007199254740993,\n  1.10,\n  1e400,\n  -0,\n  0.1000000000000000055511151231257827\n]",
  );
  expect(layOutJson('{"b":1,"2":1,"1":1,"b":2}')).toBe('{\n  "b": 1,\n  "2": 1,\n  "1": 1,\n  "b": 2\n}');
  expect(layOutJson('["\\u00e9\\/", "a\\"b,{[:", "  "]')).toBe('[\n  "\\u00e9\\/",\n  "a\\"b,{[:",\n  "  "\n]');
});

test("what is not JSON has no layout", () => {
  for (const text of ["", "{", "[1,]", "{a:1}", "NaN", "1 2"]) expect(layOutJson(text)).toBeNull();
});

test("long and deep values are no problem", () => {
  const long = `["${'x\\"'.repeat(1_000_000)}"]`;
  expect(layOutJson(long)).toHaveLength(long.length + 4);
  // The indentation alone would take gigabytes.
  expect(layOutJson("[".repeat(3000) + "]".repeat(3000))).toBeNull();
});

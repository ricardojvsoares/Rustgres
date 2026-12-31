import { expect, test } from "vitest";
import { fromTsv, toTsv } from "./text";

test.each<[string, string, (string | null)[][]]>([
  ["one value", "a", [["a"]]],
  ["one value with quotes", '"a"', [['"a"']]],
  ["one value from Excel, which ends the line", "a\r\n", [["a"]]],
  ["one empty cell, which is only the end of a line", "\n", [[null]]],
  ["one empty cell from Excel", "\r\n", [[null]]],
  ["two empty cells from Excel", "\r\n\r\n", [[null], [null]]],
  ["one value that is only a quote", '"', [['"']]],
  ["columns and rows", "a\tb\nc\td", [["a", "b"], ["c", "d"]]],
  ["one line break at the end", "a\tb\n", [["a", "b"]]],
  ["two line breaks at the end", "a\tb\n\n", [["a", "b"], [null]]],
  ["line breaks of Windows and of old Macs", "a\r\nb\rc", [["a"], ["b"], ["c"]]],
  ["empty fields and empty texts", '\t""\t', [[null, "", null]]],
  ["an empty line", "a\n\nb", [["a"], [null], ["b"]]],
  ["lines of different lengths", "a\tb\nc", [["a", "b"], ["c"]]],
  ["quoted fields", '"a\tb"\t"c\nd"\n"e ""f"""\tg', [["a\tb", "c\nd"], ['e "f"', "g"]]],
  ["a quoted field at the end", 'a\t"b\nc"\n', [["a", "b\nc"]]],
  ["line breaks of Windows in a quoted field", '"a\r\nb"\tc\r\n', [["a\nb", "c"]]],
  ["a quote inside", '5"\t6', [['5"', "6"]]],
  ["text after the closing quote", '"a" b\tc', [['"a" b', "c"]]],
  ["a quote that is never closed", '"never closed\tb\nc', [['"never closed', "b"], ["c"]]],
  ["a quote that another field only seems to close", '"a\tb"c\td', [['"a', 'b"c', "d"]]],
  ["spaces", " a \t b", [[" a ", " b"]]],
])("%s", (_, text, cells) => expect(fromTsv(text)).toEqual(cells));

test("what is copied here is read again as it was", () => {
  const odd = [null, "", " ", '"', '""', 'a"b', '"a"', "\t", "\n", "\n\n", "a\nb", "a\tb", '"\t"', '"\n', "x", "5\"", "ü 😀", "\\N", "NULL"];
  let seed = 7;
  const random = (below: number) => (seed = (seed * 48_271) % 2_147_483_647) % below;
  for (let round = 0; round < 3_000; round++) {
    const width = 1 + random(4);
    const rows = Array.from({ length: 1 + random(4) }, () => Array.from({ length: width }, () => odd[random(odd.length)]!));
    // A lone value is copied without quotes.
    if (rows.length === 1 && width === 1) continue;
    const text = toTsv(rows);
    // Then nothing tells that it was more than one value.
    if (!/[\t\n]/.test(text.replace(/\n$/, ""))) continue;
    expect(fromTsv(text), JSON.stringify(text)).toEqual(rows);
    expect(fromTsv(text.replaceAll("\n", "\r\n"))).toEqual(rows);
  }
});

test.each<[string, string]>([
  ["opened and never closed", '"a\t'], ["opened at each line", `"${"a".repeat(50)}\n`], ["pairs", '"a""\t'], ["empty texts after an open one", '""\t'],
  ["only quotes", '"'], ["three at a time", '"""\t'], ["empty fields", "\t"],
])("4 MB are read at once: %s", (_, part) => {
  const text = `"${part.repeat(4_000_000 / part.length)}x`;
  const began = performance.now();
  fromTsv(text);
  expect(performance.now() - began).toBeLessThan(2_000);
});

test("a text with far too many rows is not read to its end", () => {
  const why = "Paste up to 10,000 rows and 100,000 cells at a time. These are more than 100,000 rows. For more, import a file.";
  expect(fromTsv("\n".repeat(100_000))).toHaveLength(100_000);
  for (const text of ["\n".repeat(100_001), "\r\n".repeat(2_000_000), '""\n'.repeat(1_000_000)]) expect(() => fromTsv(text)).toThrow(why);
});

import { expect, test } from "vitest";
import { displayText, sizeInCopy, toTsv } from "./text";

const plain = { nullText: "NULL", booleans: "postgres" as const, groupDigits: false };
const nice = { nullText: "∅", booleans: "words" as const, groupDigits: true };

test("values are shown as Postgres wrote them, unless asked otherwise", () => {
  expect(displayText("t", "bool", plain)).toBe("t");
  expect(displayText("1234567.891", "numeric", plain)).toBe("1234567.891");
  expect(displayText(null, "text", plain)).toBe("NULL");
});

test("booleans, digits and NULL follow the settings", () => {
  expect([displayText("t", "bool", nice), displayText("f", "bool", nice)]).toEqual(["true", "false"]);
  expect(displayText("t", "text", nice)).toBe("t");
  expect(displayText("-1234567.891", "numeric", nice)).toBe("-1,234,567.891");
  expect(displayText("999", "int4", nice)).toBe("999");
  expect(displayText("1.5e+20", "float8", nice)).toBe("1.5e+20");
  expect(displayText("NaN", "numeric", nice)).toBe("NaN");
  expect(displayText("16384", "oid", nice)).toBe("16384");
  expect(displayText(null, "int4", nice)).toBe("∅");
});

test("copied text tells an empty text from NULL, and keeps the word NULL", () => {
  expect(toTsv([["", null, "NULL"], [null, "a", ""]])).toBe('""\t\tNULL\n\ta\t""');
});

test("a tab, a line break or a quote puts a field in quotes", () => {
  expect(toTsv([["a\tb", "c\nd", "e\rf", 'g"h', '""', " i "]])).toBe('"a\tb"\t"c\nd"\t"e\rf"\t"g""h"\t""""""\t i ');
});

test("a last line that is empty is not taken for the end of the one before", () => {
  expect(toTsv([["a"], [null]])).toBe("a\n\n");
  expect(toTsv([[null], [null]])).toBe("\n\n");
  expect(toTsv([["a"], [""]])).toBe('a\n""');
  expect(toTsv([["a", null], [null, null]])).toBe("a\t\n\t");
});

test("the size of a copy counts what stands between the values", () => {
  expect(sizeInCopy("abc")).toBe("abc,".length);
  expect(sizeInCopy(null)).toBe(",".length);
  expect(sizeInCopy({ short: "a", bytes: 9000 })).toBe(9001);
  expect(sizeInCopy("12", "")).toBe("'12', ".length);
  expect(sizeInCopy("12", "name")).toBe('"name":12,'.length);
  expect(sizeInCopy(null, "name")).toBe('"name":null,'.length);
});

test("a boolean that a user typed is never shown as another one", () => {
  expect([displayText("t", "bool", nice), displayText("f", "bool", nice)]).toEqual(["true", "false"]);
  // Postgres reads some of these as true, some as false, and refuses the rest.
  for (const typed of ["true", "TRUE", "tr", "T", " t ", "yes", "on", "1", "false", "no", "off", "0", "o", "maybe", ""]) {
    expect(displayText(typed, "bool", nice)).toBe(typed);
  }
  expect(displayText("{t,f}", "bool[]", nice)).toBe("{t,f}");
});

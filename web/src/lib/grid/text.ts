import type { Cell } from "../api";
import type { Preferences } from "../options";

const NUMERIC = new Set(["int2", "int4", "int8", "numeric", "float4", "float8", "oid", "money"]);

export const isNumeric = (typeName: string) => NUMERIC.has(typeName);

export const cellText = (cell: Cell): string =>
  cell === null ? "" : typeof cell === "string" ? cell : cell.short;

/** What the grid shows for a value, as the settings ask. The value itself never changes. */
export function displayText(cell: Cell, typeName: string, how: Pick<Preferences, "nullText" | "booleans" | "groupDigits">): string {
  if (cell === null) return how.nullText;
  const text = cellText(cell);
  if (how.booleans === "words" && typeName === "bool") {
    // Postgres sends only these two. Anything else was typed, such as "yes" or "o", and may be wrong.
    return text === "t" ? "true" : text === "f" ? "false" : text;
  }
  if (how.groupDigits && typeName !== "oid" && isNumeric(typeName)) {
    // Only plain numbers. Exponents, NaN and money stay as they are.
    const [, whole, rest] = /^(-?\d+)(\.\d+)?$/.exec(text) ?? [];
    if (whole) return whole.replace(/\B(?=(\d{3})+$)/g, ",") + (rest ?? "");
  }
  return text;
}

/** A text field turns every line ending into LF. Only CRLF throughout can be put back. */
export const mixedLineEndings = (value: string | null) =>
  !!value?.includes("\r") && /\r|\n/.test(value.replaceAll("\r\n", ""));

/**
 * How much a cell adds to a copy, with what separates it from the next. `name` is that of its column when
 * every row repeats it, or empty when only NULL is a word. Counting characters is enough to bound the memory.
 */
export function sizeInCopy(cell: Cell, name?: string): number {
  const size = cell === null ? 0 : typeof cell === "string" ? cell.length : cell.bytes;
  // The name has two quotes and a colon. In an `INSERT`, two quotes and a space take their place.
  return size + 1 + (name === undefined ? 0 : name.length + 3 + (cell === null ? 4 : 0));
}

/**
 * Tab-separated text, as spreadsheets read it. NULL is an empty field, and an empty text is `""`, as
 * in exported files.
 */
export function toTsv(rows: (string | null)[][]): string {
  const field = (text: string | null) => {
    if (text === null) return "";
    return !text || /[\t\n\r"]/.test(text) ? `"${text.replaceAll('"', '""')}"` : text;
  };
  const text = rows.map((row) => row.map(field).join("\t")).join("\n");
  // Who pastes this ignores one line break at the end, which must not be the one before an empty line.
  return text.endsWith("\n") ? `${text}\n` : text;
}

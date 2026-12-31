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

/** A copied text with the same line breaks wherever it comes from. Windows does not keep them apart on the clipboard. */
export const plainBreaks = (text: string) => text.replace(/\r\n?/g, "\n");

/** Beyond this, a text is not read to its end: millions of rows would take much memory, only to be refused. */
const MOST_LINES = 100_000;

/**
 * The cells of a tab-separated text, as `toTsv` and spreadsheets write them. An empty field is NULL, and `""` an
 * empty text. A quote that only looks like the beginning of a quoted field is part of the value.
 */
export function fromTsv(copied: string): (string | null)[][] {
  const text = plainBreaks(copied).replace(/\n$/, "");
  // Nobody quotes a single value, so its quotes are its own.
  if (!/[\t\n]/.test(text)) return [[text || null]];
  const rows: (string | null)[][] = [[]];
  for (let at = 0; ; at++) {
    const quoted = text[at] === '"' ? closing(text, at) : -1;
    let end = quoted + 1;
    if (quoted < 0) {
      end = at;
      while (end < text.length && text[end] !== "\t" && text[end] !== "\n") end++;
    }
    const field = quoted < 0 ? text.slice(at, end) || null : text.slice(at + 1, quoted).replaceAll('""', '"');
    rows.at(-1)!.push(field);
    if (end >= text.length) return rows;
    if (text[end] === "\n" && rows.push([]) > MOST_LINES) {
      throw new Error("Paste up to 10,000 rows and 100,000 cells at a time. These are more than 100,000 rows. For more, import a file.");
    }
    at = end;
  }
}

/** Where the field that begins with this quote is closed, or -1 when it is no quoted field. */
function closing(text: string, open: number): number {
  let at = text.indexOf('"', open + 1);
  // Two of them stand for one inside.
  while (at >= 0 && text[at + 1] === '"') at = text.indexOf('"', at + 2);
  const after = text[at + 1];
  return at >= 0 && (after === undefined || after === "\t" || after === "\n") ? at : -1;
}

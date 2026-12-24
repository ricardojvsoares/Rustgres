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
  if (how.booleans === "words" && typeName === "bool") return text === "t" ? "true" : "false";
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

/** Tab-separated text, as spreadsheets read it. */
export function toTsv(rows: Cell[][]): string {
  const quote = (text: string) => (/[\t\n\r"]/.test(text) ? `"${text.replaceAll('"', '""')}"` : text);
  return rows.map((row) => row.map((cell) => quote(cellText(cell))).join("\t")).join("\n");
}

export async function copyText(text: string) {
  // The clipboard interface exists only on localhost and over HTTPS.
  if (navigator.clipboard) return navigator.clipboard.writeText(text);
  const focused = document.activeElement as HTMLElement | null;
  const area = document.createElement("textarea");
  area.value = text;
  document.body.append(area);
  area.select();
  document.execCommand("copy");
  area.remove();
  focused?.focus();
}

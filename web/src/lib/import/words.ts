import { rowCount } from "../time";
import type { Outcome } from "./transfer";

/** What happens to the rows that are in the table already. */
export type Existing = "keep" | "update" | "leave" | "replace";

const UNITS = ["KB", "MB", "GB", "TB"];

export function fileSize(bytes: number): string {
  if (bytes < 1000) return `${bytes} ${bytes === 1 ? "byte" : "bytes"}`;
  const power = Math.min(Math.floor(Math.log10(bytes) / 3), UNITS.length);
  return `${Number((bytes / 1000 ** power).toFixed(1))} ${UNITS[power - 1]}`;
}

export function summary({ inserted, updated, kept, deleted, invalid }: Outcome, existing: Existing): string[] {
  const lines = [`${rowCount(inserted)} added`];
  if (existing === "replace") lines.unshift(`${rowCount(deleted)} deleted`);
  if (existing === "update") lines.push(`${rowCount(updated)} updated`);
  if (kept) lines.push(`${rowCount(kept)} left as ${kept === 1 ? "it was" : "they were"}`);
  if (invalid.rows) lines.push(`${invalid.rows.toLocaleString("en")} invalid ${invalid.rows === 1 ? "row" : "rows"} skipped`);
  return lines;
}

/** How many rows a trigger or rule of the table must have skipped. */
export const notWritten = ({ read, inserted, updated, kept, invalid }: Outcome) =>
  Math.max(0, read - inserted - updated - kept - invalid.rows);

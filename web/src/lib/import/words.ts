import { rowCount } from "../time";
import type { Outcome } from "./transfer";

/** What happens to the rows that are in the table already. */
export type Existing = "keep" | "update" | "leave" | "replace";

/** A table whose rows refer to those that are replaced, and what happens to them then. */
export interface Affected {
  schema: string;
  table: string;
  action: "delete" | "setNull" | "setDefault";
}

/** How many tables are named for each action. */
const NAMED = 5;

/** What deleting all rows does to other tables, in sentences. */
export function sideEffects(affects: Affected[]): string {
  const tables = (action: Affected["action"]) => {
    const names = [...new Set(affects.filter((one) => one.action === action).map(({ schema, table }) => `${schema}.${table}`))];
    const more = names.length - NAMED;
    const shown = more > 0 ? [...names.slice(0, NAMED), `${more} more`] : names;
    return shown.length > 1 ? `${shown.slice(0, -1).join(", ")} and ${shown.at(-1)}` : shown[0];
  };
  const [deleted, nulled, defaulted] = [tables("delete"), tables("setNull"), tables("setDefault")];
  return [
    deleted && `Rows of ${deleted} that refer to the old rows are deleted too.`,
    nulled && `In ${nulled} the reference is set to NULL.`,
    defaulted && `In ${defaulted} the reference is set to its default.`,
  ].filter(Boolean).join(" ");
}

const UNITS = ["KB", "MB", "GB", "TB"];

export function fileSize(bytes: number): string {
  if (bytes < 1000) return `${bytes} ${bytes === 1 ? "byte" : "bytes"}`;
  const power = Math.min(Math.floor(Math.log10(bytes) / 3), UNITS.length);
  return `${Number((bytes / 1000 ** power).toFixed(1))} ${UNITS[power - 1]}`;
}

export function summary(outcome: Outcome, existing: Existing): string[] {
  const { inserted, updated, kept, deleted, invalid } = outcome;
  const lines = [`${rowCount(inserted)} added`];
  if (existing === "replace") lines.unshift(`${rowCount(deleted)} deleted`);
  // When triggers skipped rows, the server cannot always tell these two apart, and calls them all updated.
  if (existing === "update" && !inserted && notWritten(outcome)) lines[0] = `${rowCount(updated)} added or updated`;
  else if (existing === "update") lines.push(`${rowCount(updated)} updated`);
  if (kept) lines.push(`${rowCount(kept)} left as ${kept === 1 ? "it was" : "they were"}`);
  if (invalid.rows) lines.push(`${invalid.rows.toLocaleString("en")} invalid ${invalid.rows === 1 ? "row" : "rows"} skipped`);
  return lines;
}

/** How many rows a trigger or rule of the table must have skipped. */
export const notWritten = ({ read, inserted, updated, kept, invalid }: Outcome) =>
  Math.max(0, read - inserted - updated - kept - invalid.rows);

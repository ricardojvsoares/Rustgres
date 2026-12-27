import type { Cell } from "./api";

// What is staged is never changed in place, so whoever holds it has a moment of the past: a copy that waits, or a review.

export type Values = Readonly<Record<string, string | null>>;

/** A new row. The `id` is only for the page. */
export interface Insert {
  readonly id: string;
  readonly values: Values;
}

/** The change to a row that Postgres has. */
export type RowChange =
  | { readonly type: "update"; readonly key: readonly string[]; readonly xmin: string; readonly set: Values }
  | { readonly type: "delete"; readonly key: readonly string[]; readonly xmin: string };

export interface Staged {
  /** In the order shown. */
  readonly inserts: readonly Insert[];
  /** By primary key. */
  readonly rows: ReadonlyMap<string, RowChange>;
}

/** What an action makes of the rows that it touches. `undefined` means that the row has no change any more. */
export interface Patch {
  readonly rows: ReadonlyMap<string, RowChange | undefined>;
  /** All new rows, when one of them changes. */
  readonly inserts?: readonly Insert[];
}

/** A row as Postgres has it. */
export interface StoredRow {
  readonly key: readonly string[];
  readonly xmin: string;
  value(column: string): Cell | undefined;
}

/** The value of a column, or `undefined` without one. A column can be called "constructor". */
export const valueIn = (values: Values, column: string) => (Object.hasOwn(values, column) ? values[column] : undefined);

/** The only place that copies what is staged, so an action does that once, however many cells it changes. */
export function replace(staged: Staged, { rows, inserts = staged.inserts }: Patch): Staged {
  if (!rows.size && inserts === staged.inserts) return staged;
  const next = new Map(staged.rows);
  for (const [id, change] of rows) {
    if (change) next.set(id, change);
    else next.delete(id);
  }
  return { inserts, rows: next };
}

/** The change to a row once these values are written to it. Those that Postgres has already need none. */
export function written(before: RowChange | undefined, row: StoredRow, values: Values): RowChange | undefined {
  if (before?.type === "delete") return before;
  const set: Record<string, string | null> = { ...before?.set, ...values };
  for (const name of Object.keys(values)) if (set[name] === row.value(name)) delete set[name];
  return Object.keys(set).length ? { type: "update", key: row.key, xmin: row.xmin, set } : undefined;
}

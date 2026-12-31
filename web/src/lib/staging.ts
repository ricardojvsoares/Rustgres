import type { Cell } from "./api";

// What is staged is never changed in place, so whoever holds it has a moment of the past: a copy that waits, or a review.

export type Values = Readonly<Record<string, string | null>>;
/** What is written to a row. `undefined` takes back what was staged for that column. */
export type Line = Readonly<Record<string, string | null | undefined>>;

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
  /** By row: see `Table.stored`. */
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

/** Cells that an action writes to, by row, stored or new: the columns, or all of them. */
export type Touched = ReadonlyMap<string, readonly string[] | "all">;

/**
 * The cells that were written to since an action was asked for that still waits. The action must not write to them,
 * or it would undo what the user did later. It does not matter whether they had the same value before.
 */
export class Later {
  private readonly cells = new Map<string, Set<string> | "all">();

  /** `reads` when the action writes nothing itself. `end` has to be called when it is over. */
  constructor(readonly reads: boolean, readonly end: () => void) {}

  note(touched: Touched) {
    for (const [id, columns] of touched) {
      const before = this.cells.get(id);
      if (before === "all") continue;
      this.cells.set(id, columns === "all" ? columns : new Set([...(before ?? []), ...columns]));
    }
  }

  has(id: string, columns: readonly string[]): boolean {
    const names = this.cells.get(id);
    return names === "all" || (!!names && columns.some((name) => names.has(name)));
  }
}

/** The values of a new row once a line is written to it. */
export function filled(before: Values, line: Line): Values {
  const kept = Object.entries({ ...before, ...line }).filter(([, value]) => value !== undefined);
  return Object.fromEntries(kept) as Values;
}

/** The change to a row once a line is written to it. Values that Postgres has already need none. */
export function written(before: RowChange | undefined, row: StoredRow, line: Line): RowChange | undefined {
  if (before?.type === "delete") return before;
  const set = { ...filled(before?.set ?? {}, line) } as Record<string, string | null>;
  for (const name of Object.keys(line)) if (set[name] === row.value(name)) delete set[name];
  return Object.keys(set).length ? { type: "update", key: row.key, xmin: row.xmin, set } : undefined;
}

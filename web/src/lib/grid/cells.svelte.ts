import { api, type Cell } from "../api";
import { preferences } from "../preferences.svelte";
import type { Result } from "../result.svelte";
import type { Tab } from "../tab.svelte";
import type { Table } from "../table.svelte";
import { PAGE } from "./pages";
import { displayText } from "./text";

/**
 * What a grid shows. Read it again after every wait, and never keep a part of it: when another tab or
 * result is shown meanwhile, that is how an action notices.
 */
export interface Shown {
  readonly tab: Tab;
  readonly result: Result;
  /** Set when the rows come from a table tab, which can sort and may edit them. */
  readonly table?: Table;
}

/** The error of an action whose rows are not where they were, or not on screen any more. */
export const moved = (otherwise: string, table?: Table) =>
  new Error(`${otherwise}, because ${table?.review ? "the review was opened" : "the rows changed"} meanwhile.`);

/** What the cells hold. Rows are counted as on screen: new ones first, then those of the result. */
export class Cells {
  /** New rows come before the rows of the result. */
  readonly lead = $derived.by(() => this.of.table?.inserts.length ?? 0);
  readonly total = $derived.by(() => (this.of.result.total ?? this.of.result.known) + this.lead);
  /** Until the end is known, one more page leaves room to scroll on. */
  readonly tracked = $derived.by(() =>
    this.of.result.total === undefined && this.of.result.canPage ? this.total + PAGE : this.total,
  );
  readonly editable = $derived.by(() => !!this.of.table?.editable);

  constructor(private readonly of: Shown) {}

  /** The value in the database. */
  stored(row: number, column: number): Cell | undefined {
    return row < this.lead ? undefined : this.of.result.row(row - this.lead)?.[column];
  }

  /** The staged value, or else the one in the database. `changes` are those of an earlier moment. */
  current(row: number, column: number, changes = this.of.table?.changes): Cell {
    // A cell that is staged as NULL has a value: it is not one without a change.
    const staged = this.of.table?.value(this.of.result, row, column, changes);
    return staged === undefined ? (this.stored(row, column) ?? null) : staged;
  }

  /** Whether this is a cell of a new row that has no value yet, not even NULL. */
  isOpen(row: number, column: number): boolean {
    return row < this.lead && this.of.table!.value(this.of.result, row, column) === undefined;
  }

  /** Whether the row is here: a new one, or one that is loaded. */
  has(row: number): boolean {
    return row < this.lead || !!this.of.result.row(row - this.lead);
  }

  /** The text that is shown for a value. */
  text(cell: Cell, column: number): string {
    return displayText(cell, this.of.result.columns[column]!.typeName, preferences);
  }

  /** Reads a value in full. Returns nothing when this grid is gone by then, whether that worked or not. */
  async open(row: number, column: number) {
    const isHere = this.stay();
    try {
      const value = await this.full(row, column);
      return isHere() ? value : undefined;
    } catch (e) {
      if (isHere()) throw e;
    }
  }

  private async full(row: number, column: number): Promise<{ value: string | null; incomplete: boolean }> {
    const { tab, result, table } = this.of;
    const staged = table?.value(result, row, column);
    if (staged !== undefined) return { value: staged, incomplete: false };
    const cell = this.stored(row, column) ?? null;
    if (cell === null || typeof cell === "string") return { value: cell, incomplete: false };
    if (!result.canOpenCells) return { value: cell.short, incomplete: true };
    const { value } = await api<{ value: string | null }>(
      "GET",
      `/tabs/${tab.id}/results/${result.resultId}/cell?row=${row - this.lead}&column=${column}`,
    );
    return { value, incomplete: false };
  }

  /**
   * Tells at any later time whether this grid still shows this result. Who leaves the rows and comes back has
   * another grid, with a cursor and an editor of its own that an action of the first one knows nothing about.
   */
  stay(): () => boolean {
    const { result } = this.of;
    const { grid } = result;
    // The tab is asked for anew. Who left it is on another one, while the old one still shows this result. After
    // logging out there is none.
    return () => (this.of.tab as Tab | undefined)?.shown === result && result.grid === grid;
  }

  /** Tells at any later time whether all rows are still where they are now. As many new rows can be other ones. */
  watch(): () => boolean {
    const { table } = this.of;
    const isHere = this.stay();
    const before = table?.inserts.map(({ id }) => id) ?? [];
    return () => {
      const now = table?.inserts ?? [];
      return isHere() && now.length === before.length && now.every(({ id }, i) => id === before[i]);
    };
  }

  /** Loads some rows. When one of them cannot be had, fails and says what that means. */
  async load(top: number, bottom: number, otherwise: string, signal?: AbortSignal) {
    const { lead } = this;
    const { result, table } = this.of;
    const isSame = this.watch();
    if (result.canPage && bottom >= lead) await result.pages.fetch(Math.max(0, top - lead), bottom - lead, signal);
    // Meanwhile the rows may have moved, or been loaded again.
    if (!isSame()) throw moved(otherwise, table);
    for (let row = Math.max(top, lead); row <= bottom; row++) {
      if (!this.has(row)) throw new Error(`${otherwise}, because some of the selected rows could not be loaded.`);
    }
  }
}

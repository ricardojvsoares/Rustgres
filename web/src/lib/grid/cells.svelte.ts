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
    const left = this.stay();
    try {
      const value = await this.full(row, column);
      return left() ? undefined : value;
    } catch (e) {
      if (!left()) throw e;
    }
  }

  private async full(row: number, column: number): Promise<{ value: string | null; incomplete: boolean }> {
    const { tab, result, table } = this.of;
    const staged = table?.value(result, row, column);
    if (staged !== undefined) return { value: staged, incomplete: false };
    const cell = this.stored(row, column) ?? null;
    if (cell === null || typeof cell === "string") return { value: cell, incomplete: false };
    await tab.settled();
    if (!result.canOpenCells) return { value: cell.short, incomplete: true };
    const { value } = await api<{ value: string | null }>(
      "GET",
      `/tabs/${tab.id}/results/${result.resultId}/cell?row=${row - this.lead}&column=${column}`,
    );
    return { value, incomplete: false };
  }

  /**
   * Asks at any later time why this grid does not show this result any more, and gets nothing while it does. Who
   * leaves the rows and comes back has another grid, with a cursor and an editor of its own that an action of the
   * first one knows nothing about.
   */
  stay(): () => string | undefined {
    const { tab, result, table } = this.of;
    const { grid } = result;
    return () => {
      // It does not show what is staged from then on, and that would be lost when the others are applied.
      if (table?.review) return "the review was opened meanwhile";
      if (tab.shown !== result && !tab.results.includes(result)) return "the rows changed meanwhile";
      // After logging out there is no tab.
      const isHere = (this.of.tab as Tab | undefined) === tab && tab.shown === result && result.grid === grid;
      return isHere ? undefined : "you left these rows meanwhile";
    };
  }

  /** Asks at any later time why the rows are not where they are now, in the same way. As many new rows can be other ones. */
  watch(): () => string | undefined {
    const { table } = this.of;
    const left = this.stay();
    const before = table?.inserts.map(({ id }) => id) ?? [];
    return () => {
      const now = table?.inserts ?? [];
      const isSame = now.length === before.length && now.every(({ id }, i) => id === before[i]);
      return left() ?? (isSame ? undefined : "the rows changed meanwhile");
    };
  }

  /** Loads some rows. When one of them cannot be had, fails and says what that means. */
  async load(top: number, bottom: number, otherwise: string, signal?: AbortSignal) {
    const { lead } = this;
    const { result } = this.of;
    const moved = this.watch();
    if (result.canPage && bottom >= lead) await result.pages.fetch(Math.max(0, top - lead), bottom - lead, signal);
    // Meanwhile the rows may have moved, or been loaded again.
    const why = moved();
    if (why) throw new Error(`${otherwise}, because ${why}.`);
    for (let row = Math.max(top, lead); row <= bottom; row++) {
      if (!this.has(row)) throw new Error(`${otherwise}, because some of the selected rows could not be loaded.`);
    }
  }
}

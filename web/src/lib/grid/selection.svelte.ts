import type { Selected } from "../result.svelte";
import type { Cells, Shown } from "./cells.svelte";
import { range } from "./scroll";
import type { Viewport } from "./viewport.svelte";

/** The cursor, and the cells between it and the place where the selection began. */
export class Selection {
  cursor = $state({ row: 0, column: 0 });
  private anchor = $state({ row: 0, column: 0 });
  /** How often the user has selected something. An action that waited sees by it whether they went on. */
  moves = 0;
  readonly range = $derived({
    top: Math.min(this.cursor.row, this.anchor.row),
    bottom: Math.max(this.cursor.row, this.anchor.row),
    left: Math.min(this.cursor.column, this.anchor.column),
    right: Math.max(this.cursor.column, this.anchor.column),
  });

  constructor(
    private readonly of: Shown,
    private readonly cells: Cells,
    private readonly view: Viewport,
  ) {
    const { place } = of.result;
    if (!place) return;
    this.cursor = { ...place.cursor };
    this.anchor = { ...place.cursor };
  }

  has(row: number, column: number): boolean {
    const { top, bottom, left, right } = this.range;
    return row >= top && row <= bottom && column >= left && column <= right;
  }

  /** The selected columns, or all of them, in the order of the screen. */
  places(whole = false): number[] {
    const { left, right } = this.range;
    return whole ? range(0, this.of.result.columns.length) : range(left, right + 1);
  }

  /** How many cells are selected. */
  get count(): number {
    const { top, bottom, left, right } = this.range;
    return (bottom - top + 1) * (right - left + 1);
  }

  /** What is selected now, for an export. Nothing when there is no cell. */
  selected(): Selected | undefined {
    const { lead, total } = this.cells;
    const { top } = this.range;
    // New rows that were taken away again can leave it below the last row.
    const bottom = Math.min(this.range.bottom, total - 1);
    if (top > bottom || !this.of.result.columns.length) return undefined;
    const first = Math.max(top, lead);
    const rows = Math.max(0, bottom + 1 - first);
    return { first: rows ? first - lead : 0, rows, added: bottom + 1 - top - rows, columns: this.places() };
  }

  move(row: number, column: number, extend: boolean) {
    this.moves++;
    row = Math.max(0, Math.min(this.cells.total - 1, row));
    column = Math.max(0, Math.min(this.of.result.columns.length - 1, column));
    this.cursor = { row, column };
    if (!extend) this.anchor = { row, column };
    this.view.reveal(row, column);
  }

  /** Says that the user goes somewhere that is not known yet. Tells later whether they chose nothing else since. */
  leave(): () => boolean {
    const now = ++this.moves;
    return () => this.moves === now;
  }

  /** Stays on its cells when `by` rows are added at `from`, or taken away from there on when that is negative. */
  follow(from: number, by: number) {
    if (!by) return;
    const last = Math.max(0, this.cells.total - 1);
    const moved = ({ row, column }: { row: number; column: number }) => ({
      row: Math.min(last, row < from ? row : Math.max(from, row + by)), column,
    });
    [this.cursor, this.anchor] = [moved(this.cursor), moved(this.anchor)];
    this.view.reveal(this.cursor.row, this.cursor.column);
  }

  /** Selects these cells for an action, with the cursor at the first one. */
  select({ top, left, height, width }: { top: number; left: number; height: number; width: number }) {
    this.cursor = { row: top, column: left };
    this.anchor = { row: top + height - 1, column: left + width - 1 };
    this.view.reveal(top, left);
  }

  /** Selects a whole row, or all from the cursor to it. */
  selectRow(row: number, extend: boolean) {
    this.moves++;
    this.cursor = { row, column: 0 };
    this.anchor = { row: extend ? this.anchor.row : row, column: this.of.result.columns.length - 1 };
  }
}

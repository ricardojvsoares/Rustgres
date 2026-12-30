import type { Cells, Shown } from "./cells.svelte";
import type { Viewport } from "./viewport.svelte";

/** The cursor, and the cells between it and the place where the selection began. */
export class Selection {
  cursor = $state({ row: 0, column: 0 });
  private anchor = $state({ row: 0, column: 0 });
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

  move(row: number, column: number, extend: boolean) {
    row = Math.max(0, Math.min(this.cells.total - 1, row));
    column = Math.max(0, Math.min(this.of.result.columns.length - 1, column));
    this.cursor = { row, column };
    if (!extend) this.anchor = { row, column };
    this.view.reveal(row, column);
  }

  /** Selects these cells, with the cursor at the first one. */
  select({ top, left, height, width }: { top: number; left: number; height: number; width: number }) {
    this.cursor = { row: top, column: left };
    this.anchor = { row: top + height - 1, column: left + width - 1 };
    this.view.reveal(top, left);
  }

  /** Selects a whole row, or all from the cursor to it. */
  selectRow(row: number, extend: boolean) {
    this.cursor = { row, column: 0 };
    this.anchor = { row: extend ? this.anchor.row : row, column: this.of.result.columns.length - 1 };
  }
}

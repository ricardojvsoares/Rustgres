import { untrack } from "svelte";
import type { Cells, Shown } from "./cells.svelte";
import { range } from "./scroll";

/** Room for the row numbers, before the first column. */
export const GUTTER = 60;
const CHAR = 7.3;
const NARROWEST = 40;

/** How wide the columns are, and where they stand. */
export class Columns {
  readonly widths = $derived.by(() => this.of.result.widths);
  /** The left edge of each column, and after them the right edge of the last one. */
  readonly lefts = $derived.by(() => {
    let left = GUTTER;
    const edges = this.widths.map((w) => (left += w) - w);
    return [...edges, left];
  });
  /** How many rows the widths were measured with. */
  private measured: number;

  constructor(
    private readonly of: Shown,
    private readonly cells: Cells,
  ) {
    const { result } = of;
    this.measured = result.widths.length ? Infinity : result.rows.length;
    if (!result.widths.length) result.widths = this.measure();

    $effect(() => {
      // Column widths follow the first 100 rows as they arrive, then stay put.
      const { result } = this.of;
      if (this.measured >= 100 || result.rows.length <= this.measured) return;
      this.measured = result.rows.length;
      result.widths = untrack(() => this.measure());
    });
  }

  private measure(): number[] {
    const { columns, rows } = this.of.result;
    return columns.map((column, i) => {
      let longest = column.name.length + column.typeName.length + 1;
      for (const row of rows.slice(0, 100)) longest = Math.max(longest, this.cells.text(row[i]!, i).length, 4);
      return Math.round(Math.min(400, longest * CHAR + 30));
    });
  }

  resize(column: number, width: number) {
    this.of.result.widths[column] = Math.max(NARROWEST, width);
  }

  /** The columns between two places, counted in pixels. */
  between(from: number, to: number): number[] {
    return range(0, this.widths.length).filter((i) => this.lefts[i + 1]! > from && this.lefts[i]! < to);
  }
}

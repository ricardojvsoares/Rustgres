import { tick, untrack } from "svelte";
import { preferences } from "../preferences.svelte";
import type { Cells, Shown } from "./cells.svelte";
import { GUTTER, type Columns } from "./columns.svelte";
import { COMPACT_HEIGHT, isScaled, range, ROW_HEIGHT, rowAt, scrollFor } from "./scroll";

/** The height of the headings. */
const HEAD = 32;
const OVERSCAN = 4;

/** Which rows and columns are in view, and how the grid scrolls. */
export class Viewport {
  /** The element that scrolls. Null once the grid is gone, which can happen during every wait. */
  box: HTMLDivElement | null = null;
  height = $state(0);
  width = $state(0);
  private scrollLeft = $state(0);
  /** The first visible row, with a fraction. */
  first = $state(0);
  /** Where scrolling was last set from code, to tell those events from the user's. */
  private expected = NaN;

  private readonly space = $derived(Math.max(0, this.height - HEAD));
  readonly rowHeight = $derived(preferences.density === "compact" ? COMPACT_HEIGHT : ROW_HEIGHT);
  /** How many rows fit. */
  readonly fitting = $derived(this.space / this.rowHeight);
  private readonly scaled = $derived.by(() => isScaled(this.cells.tracked, this.rowHeight));
  readonly rows = $derived.by(() =>
    range(Math.max(0, Math.floor(this.first) - OVERSCAN), Math.min(this.cells.tracked, Math.ceil(this.first + this.fitting) + OVERSCAN)),
  );
  readonly columns = $derived.by(() => this.layout.between(this.scrollLeft, this.scrollLeft + this.width + 100));
  /** Where the track is scrolled to, given `first`. */
  readonly top = $derived.by(() => scrollFor(this.first, this.space, this.cells.tracked, this.rowHeight));

  constructor(
    private readonly of: Shown,
    private readonly cells: Cells,
    private readonly layout: Columns,
  ) {
    this.first = of.result.place?.first ?? 0;

    // The page number outside follows the rows in view.
    $effect(() => {
      const { result } = this.of;
      result.top = Math.max(0, this.first - this.cells.lead);
      result.shown = this.fitting;
    });

    // Rows of another height move everything.
    $effect(() => {
      void this.rowHeight;
      untrack(() => this.scrollTo(this.first));
    });

    $effect(() => {
      const { result } = this.of;
      if (this.rows.length && result.canPage) {
        const from = Math.max(0, this.rows[0]! - this.cells.lead);
        const to = Math.max(from, this.rows.at(-1)! - this.cells.lead);
        untrack(() => result.pages.ensure(from, to));
      }
    });
  }

  /** Follows the user's scrolling. */
  scrolled() {
    const { scrollLeft, scrollTop } = this.box!;
    this.scrollLeft = scrollLeft;
    if (Math.abs(scrollTop - this.expected) < 1.5) return;
    this.expected = NaN;
    this.first = rowAt(scrollTop, this.space, this.cells.tracked, this.rowHeight);
  }

  scrollTo(row: number) {
    this.first = Math.min(Math.max(0, row), Math.max(0, this.cells.tracked - this.fitting));
    // The track may have just grown, so wait for it.
    return tick().then(() => {
      if (!this.box) return;
      this.box.scrollTop = this.top;
      this.expected = this.box.scrollTop;
    });
  }

  /** On a scaled track one pixel covers many rows, so the wheel moves by rows instead. */
  wheel(event: WheelEvent) {
    if (!this.scaled || event.ctrlKey || event.shiftKey || !event.deltaY) return;
    event.preventDefault();
    const { deltaY, deltaMode } = event;
    const pixels = deltaMode === 1 ? deltaY * this.rowHeight : deltaMode === 2 ? deltaY * this.space : deltaY;
    this.scrollTo(this.first + pixels / this.rowHeight);
  }

  focus() {
    this.box?.focus();
  }

  /**
   * Call it before a wait. What it returns gives the grid the focus after the wait, unless the user went
   * on elsewhere meanwhile.
   */
  focusLater(): () => void {
    const before = document.activeElement;
    return () => {
      const now = document.activeElement;
      if (now === before || now === document.body) this.focus();
    };
  }

  /** Scrolls as little as possible to show a whole cell. */
  reveal(row: number, column: number) {
    const { box, first, fitting, width } = this;
    if (!box) return;
    if (row < first) this.scrollTo(row);
    else if (row + 1 > first + fitting) this.scrollTo(row + 1 - fitting);
    const left = this.layout.lefts[column] ?? 0;
    const right = this.layout.lefts[column + 1] ?? left;
    if (left - GUTTER < box.scrollLeft) box.scrollLeft = left - GUTTER;
    else if (right > box.scrollLeft + width) box.scrollLeft = Math.min(right - width, left - GUTTER);
  }
}

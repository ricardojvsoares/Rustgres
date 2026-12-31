import { report } from "../app.svelte";
import type { GridTools } from "../result.svelte";
import { Cells, type Shown } from "./cells.svelte";
import { Columns } from "./columns.svelte";
import { copy } from "./copy";
import { Editing } from "./editing.svelte";
import { paste, pasteClipboard } from "./paste";
import { Selection } from "./selection.svelte";
import { sortBy } from "./sort";
import { Viewport } from "./viewport.svelte";

/** One grid on screen: the parts it is made of, and what buttons and commands outside it can do. */
export class GridState {
  readonly cells: Cells;
  readonly columns: Columns;
  readonly view: Viewport;
  readonly selection: Selection;
  readonly editing: Editing;
  /** The value that is shown in full. */
  viewed = $state<{ column: string; typeName: string; value: string | null; incomplete: boolean } | null>(null);

  /** Counts the values that were asked for. */
  private views = 0;

  /** What a screen reader says about the last paste. */
  said = $state("");
  /** Ends with the last paste, however that ends. */
  private pasted = Promise.resolve();

  /** Belongs to the component that creates it, and ends with it. `id` is unique on the page. */
  constructor(
    readonly of: Shown,
    private readonly id: string,
  ) {
    this.cells = new Cells(of);
    this.columns = new Columns(of, this.cells);
    this.view = new Viewport(of, this.cells, this.columns);
    this.selection = new Selection(of, this.cells, this.view);
    this.editing = new Editing(of, this.cells, this.selection, this.view);
  }

  /** The id of a cell's element, which exists only while the cell is drawn. */
  idOf(row: number, column: number): string {
    return `${this.id}-${row}-${column}`;
  }

  /** Puts a row at the top, loading it first when it is further than any so far. */
  async goTo(row: number) {
    const { result } = this.of;
    if (result.canPage && result.total === undefined && row >= result.known) {
      await result.pages.fetch(row, row);
      if (row >= this.of.result.known) await this.of.result.count(this.of.tab);
    }
    // The value of a cell that is edited goes to where the cursor is, so that must not move.
    if (this.editing.open) return;
    const target = Math.min(row, Math.max(0, this.cells.total - 1));
    await this.view.scrollTo(target);
    this.selection.move(target, this.selection.cursor.column, false);
  }

  async goToEnd(column = this.selection.cursor.column) {
    const focus = this.view.focusLater();
    await this.of.result.settled;
    if (this.of.result.total === undefined) await this.of.result.count(this.of.tab);
    // As above.
    if (this.editing.open) return;
    this.selection.move(this.cells.total - 1, column, false);
    focus();
  }

  /** Shows the value at the cursor in full. The one that was asked for last counts. */
  async viewValue() {
    const { row, column } = this.selection.cursor;
    const info = this.of.result.columns[column];
    if (!info || !this.cells.has(row)) return;
    const view = ++this.views;
    const full = await this.cells.open(row, column);
    if (full && view === this.views) this.viewed = { column: info.name, typeName: info.typeName, ...full };
  }

  /** Pastes a text, after the pastes that are not over yet. So the later one wins. */
  paste(text: string, at?: Parameters<typeof paste>[3]): Promise<void> {
    const work = paste(this, text, this.pasted, at);
    this.pasted = Promise.allSettled([this.pasted, work]).then(() => {});
    return work;
  }

  readonly tools: GridTools = {
    goToEnd: () => this.goToEnd(),
    goTo: (row) => report(this.goTo(row)),
    focus: () => this.view.focus(),
    selected: () => this.selection.selected(),
    copy: () => report(copy(this)),
    copyRow: () => report(copy(this, { rows: true })),
    copyAs: (as) => report(copy(this, { as })),
    paste: () => report(pasteClipboard(this)),
    view: () => report(this.viewValue()),
    sort: (descending) => sortBy(this.of, this.selection.cursor.column, descending),
    addRow: () => this.editing.addRow(),
    deleteRows: () => report(this.editing.deleteRows()),
    setNull: () => report(this.editing.setNull()),
    undo: () => this.editing.undo(),
    isEditing: () => this.editing.open !== null,
  };
}

import { report } from "../app.svelte";
import type { GridTools } from "../result.svelte";
import type { Aim } from "./action";
import { Cells, type Shown } from "./cells.svelte";
import { Columns } from "./columns.svelte";
import { copy } from "./copy";
import { Editing } from "./editing.svelte";
import { checkAll, duplicate, editAll, fillDown, setAll, setNull } from "./fill";
import { noted } from "./notice";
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

  /** What a screen reader says about the last action. */
  said = $state("");
  /** Ends with the last action, however that ends. */
  private acted = Promise.resolve();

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
  goTo = (row: number) => noted(this.of.tab, this.goToRow(row));

  private async goToRow(row: number) {
    const { tab, result } = this.of;
    const mayGo = await this.jump(async () => {
      if (!result.canPage || result.total !== undefined || row < result.known) return;
      await result.pages.fetch(row, row);
      if (row >= result.known) await result.count(tab);
    });
    if (!mayGo) return;
    const target = Math.min(row, Math.max(0, this.cells.total - 1));
    await this.view.scrollTo(target);
    this.selection.move(target, this.selection.cursor.column, false);
  }

  goToEnd = (column = this.selection.cursor.column) => noted(this.of.tab, this.goToLast(column));

  private async goToLast(column: number) {
    const { tab, result } = this.of;
    const focus = this.view.focusLater();
    const mayGo = await this.jump(async () => {
      await result.settled;
      if (result.total === undefined) await result.count(tab);
    });
    if (!mayGo) return;
    this.selection.move(this.cells.total - 1, column, false);
    focus();
  }

  /** Waits for what a jump needs. Returns whether it still leads where the user wants to be. */
  private async jump(find: () => Promise<void>): Promise<boolean> {
    const isLast = this.selection.leave();
    const left = this.cells.stay();
    try {
      await find();
    } catch (e) {
      if (left()) return false;
      throw e;
    }
    // The value of a cell that is edited goes to where the cursor is, so that must not move. And who selected
    // something else meanwhile stays there.
    return !left() && !this.editing.open && isLast();
  }

  /** Shows the value at the cursor in full. The one that was asked for last counts. */
  viewValue = () => noted(this.of.tab, this.openValue());

  private async openValue() {
    const { row, column } = this.selection.cursor;
    const info = this.of.result.columns[column];
    if (!info || !this.cells.has(row)) return;
    const view = ++this.views;
    const full = await this.cells.open(row, column);
    if (full && view === this.views) this.viewed = { column: info.name, typeName: info.typeName, ...full };
  }

  /** Begins an action, which waits for those that are not over yet. So the later one wins. */
  private act(begin: (before: Promise<void>) => Promise<void>): Promise<void> {
    const work = noted(this.of.tab, begin(this.acted));
    this.acted = Promise.allSettled([this.acted, work]).then(() => {});
    return work;
  }

  paste(text: string, at?: Aim): Promise<void> {
    return this.act((before) => paste(this, text, before, at));
  }

  fillDown = () => this.act((before) => fillDown(this, before));
  setNull = () => this.act((before) => setNull(this, before));
  deleteRows = () => this.act((before) => this.editing.deleteRows(before));
  duplicate = () => this.act((before) => duplicate(this, before));
  editAll = () => noted(this.of.tab, editAll(this));

  /**
   * Closes the editor, and writes its value to all selected cells. What is too much stays in the editor, unless the
   * user went out of the grid.
   */
  setAll(value: string | null, to: "stay" | "cell" | "elsewhere"): Promise<void> {
    const old = this.editing.open?.value ?? null;
    if (value !== null && to !== "elsewhere") {
      try {
        checkAll(this.selection.range, value);
      } catch (e) {
        this.editing.open = { value: old, typed: value, all: true };
        return noted(this.of.tab, Promise.reject(e));
      }
    }
    this.editing.done(undefined, to);
    return this.act((before) => setAll(this, value, old, to === "stay", before));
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
    deleteRows: () => report(this.deleteRows()),
    setNull: () => report(this.setNull()),
    editAll: () => report(this.editAll()),
    fillDown: () => report(this.fillDown()),
    duplicate: () => report(this.duplicate()),
    undo: () => this.editing.undo(),
    isEditing: () => this.editing.open !== null,
  };
}

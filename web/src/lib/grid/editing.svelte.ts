import { tick } from "svelte";
import { app } from "../app.svelte";
import type { Cells, Shown } from "./cells.svelte";
import { range } from "./scroll";
import type { Selection } from "./selection.svelte";
import { mixedLineEndings } from "./text";
import type { Viewport } from "./viewport.svelte";

/** Every change to cells and rows. They are staged in the table, and reach the database after a review. */
export class Editing {
  /** What the editor of the cell at the cursor starts with, while it is open. */
  open = $state<{ value: string | null; typed?: string } | null>(null);

  constructor(
    private readonly of: Shown,
    private readonly cells: Cells,
    private readonly selection: Selection,
    private readonly view: Viewport,
  ) {}

  /** Whether this column may be written. Says so when it may not. */
  private writable(column: number): boolean {
    const meta = this.of.table?.column(column);
    if (meta?.writable) return true;
    app.notice = `Postgres sets the column ${meta?.name} itself.`;
    return false;
  }

  /** Opens the editor, with the text that was typed or else with the value. */
  async edit(typed?: string) {
    const { row, column } = this.selection.cursor;
    if (!this.cells.total || this.of.table!.state(this.of.result, row) === "removed" || !this.writable(column)) return;
    if (!this.cells.has(row)) return;
    if (typed !== undefined) {
      this.open = { value: null, typed };
      return;
    }
    const { result } = this.of;
    const table = this.of.table!;
    const { moves } = this.selection;
    const isSame = this.cells.watch();
    const full = await this.cells.open(row, column);
    // Meanwhile the cursor may be on another row, although it did not move, or the user did something else.
    if (!full || !isSame() || this.selection.moves !== moves || this.open) return;
    if (table.state(result, row) === "removed") return;
    const { value, incomplete } = full;
    if (incomplete) app.notice = "This value cannot be read in full any more. Reload the table to edit it.";
    else if (mixedLineEndings(value)) app.notice = "This value mixes line endings, and editing it here would change them. Use SQL instead.";
    else this.open = { value };
  }

  /** Closes the editor. The grid gets the focus, unless something else has just got it. */
  done(value: string | undefined, to: "down" | "right" | "left" | "stay" | "elsewhere") {
    const { cells, selection, view } = this;
    const { row, column } = selection.cursor;
    this.open = null;
    if (value !== undefined) this.of.table!.set(this.of.result, row, column, value);
    if (to === "down" && row + 1 < cells.total && row >= cells.lead) selection.move(row + 1, column, false);
    if (to === "right") selection.move(row, column + 1, false);
    if (to === "left") selection.move(row, column - 1, false);
    if (to !== "elsewhere") view.focus();
  }

  /**
   * Has every selected row loaded, and then lets `act` change them, or fails. Does nothing when
   * there is no row, or too many to change.
   */
  private async change(act: (top: number, bottom: number) => void) {
    const { tab } = this.of;
    const table = this.of.table!;
    if (!this.cells.total) return;
    const { top, bottom } = this.selection.range;
    if (bottom - top >= 10_000) {
      app.notice = "Change up to 10,000 rows at a time, or use SQL.";
      return;
    }
    try {
      await this.cells.load(top, bottom, "Nothing was changed");
      // The text that is typed there is staged by its place, which must not move.
      if (this.open) throw new Error("Nothing was changed, because a cell is being edited.");
      // It would not show the change, which would be lost when the others are applied.
      if (table.review) throw new Error("Nothing was changed, because the review was opened meanwhile.");
      act(top, bottom);
    } catch (e) {
      // With the tab, everything that could be changed is gone.
      if (!tab.closed) throw e;
    }
  }

  async setNull() {
    const focus = this.view.focusLater();
    const { left, right } = this.selection.range;
    const columns = range(left, right + 1);
    await this.change((top, bottom) => {
      if (!columns.every((column) => this.writable(column))) return;
      this.of.table!.setNull(this.of.result, top, bottom, columns);
      focus();
    });
  }

  addRow() {
    const table = this.of.table!;
    table.add();
    const column = table.meta!.columns.findIndex((c) => c.writable);
    void tick().then(() => {
      this.selection.move(this.cells.lead - 1, Math.max(0, column), false);
      this.view.focus();
    });
  }

  async deleteRows() {
    const { cells, selection } = this;
    const { moves } = selection;
    const focus = this.view.focusLater();
    await this.change((top, bottom) => {
      const { lead } = cells;
      this.of.table!.remove(this.of.result, top, bottom);
      if (selection.moves === moves) return this.stay(focus);
      // Who went on meanwhile stays there. New rows are gone at once, and those below them move up.
      selection.follow(top, cells.lead - lead);
      focus();
    });
  }

  undo() {
    const { row, column } = this.selection.cursor;
    this.of.table!.undo(this.of.result, row, column);
    this.stay();
  }

  /** Keeps the cursor on a row that exists. */
  private stay(focus = () => this.view.focus()) {
    void tick().then(() => {
      const { row, column } = this.selection.cursor;
      if (this.cells.total) this.selection.move(row, column, false);
      focus();
    });
  }
}

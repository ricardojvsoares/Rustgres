import { tick } from "svelte";
import { changed } from "./action";
import type { Cells, Shown } from "./cells.svelte";
import { settle, soFar, warn } from "./notice";
import { range } from "./scroll";
import type { Selection } from "./selection.svelte";
import { mixedLineEndings } from "./text";
import type { Viewport } from "./viewport.svelte";

/** Where the user goes from the editor: to a cell next to it, to another `cell` that was pressed, or out of the grid. */
export type Leaving = "down" | "right" | "left" | "stay" | "cell" | "elsewhere";

/** Every change to cells and rows. They are staged in the table, and reach the database after a review. */
export class Editing {
  /** What the editor of the cell at the cursor starts with, while it is open, and whether it is for `all` selected cells. */
  open = $state<{ value: string | null; typed?: string; all?: boolean } | null>(null);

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
    warn(this.of.tab, `Postgres sets the column ${meta?.name} itself.`);
    return false;
  }

  /** Opens the editor, with the text that was typed or else with the value. What it takes can be for `all` selected cells. */
  async edit(typed?: string, all = false) {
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
    const moved = this.cells.watch();
    const later = table.noteLater(true);
    const full = await this.cells.open(row, column).finally(later.end);
    // Meanwhile the cursor may be on another row, although it did not move, or the user did something else.
    if (!full || moved() || this.selection.moves !== moves || this.open) return;
    const name = table.column(column)!.name;
    if (table.wasChanged(later, result, row, [name])) return;
    const { value, incomplete } = full;
    if (incomplete) warn(this.of.tab, "This value cannot be read in full any more. Reload the table to edit it.");
    else if (mixedLineEndings(value)) warn(this.of.tab, "This value mixes line endings, and editing it here would change them. Use SQL instead.");
    else this.open = { value, all };
  }

  /** Closes the editor. The grid gets the focus, unless something else has just got it. */
  done(value: string | null | undefined, to: Leaving) {
    const { cells, selection, view } = this;
    const { row, column } = selection.cursor;
    this.open = null;
    if (value !== undefined) this.of.table!.set(this.of.result, row, column, value);
    if (to === "down" && row + 1 < cells.total && row >= cells.lead) selection.move(row + 1, column, false);
    if (to === "right") selection.move(row, column + 1, false);
    if (to === "left") selection.move(row, column - 1, false);
    if (to !== "elsewhere" && to !== "cell") view.focus();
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

  /** Stages the deletion of the selected rows, once `before` has ended. That never fails. */
  async deleteRows(before: Promise<void>) {
    const { cells, selection } = this;
    const { tab, result } = this.of;
    const table = this.of.table!;
    if (!cells.total) return;
    const { moves } = selection;
    const asked = soFar();
    const { top, bottom } = selection.range;
    if (bottom - top >= 10_000) {
      warn(tab, "Change up to 10,000 rows at a time, or use SQL.");
      return;
    }
    const focus = this.view.focusLater();
    const moved = cells.watch();
    const check = () => {
      const why = moved();
      if (why) throw new Error(`Nothing was changed, because ${why}.`);
    };
    const later = table.noteLater();
    let by: number;
    try {
      await before;
      check();
      await cells.load(top, bottom, "Nothing was changed");
      // Something else may have come first when they were here, and have taken new rows away.
      check();
      // The text that is typed there is staged by its place, which must not move.
      if (this.open) throw new Error("Nothing was changed, because a cell is being edited.");
      // What was typed into any column would be gone.
      const names = table.meta!.columns.map(({ name }) => name);
      const isChanged = (row: number) => table.state(result, row) !== "removed" && table.wasChanged(later, result, row, names);
      if (range(top, bottom + 1).some(isChanged)) throw changed("changed");
      const { lead } = cells;
      table.remove(result, top, bottom, later);
      by = cells.lead - lead;
    } catch (e) {
      // With the tab, everything that could be changed is gone.
      if (tab.closed) return;
      throw e;
    } finally {
      later.end();
    }
    settle(tab, asked);
    if (selection.moves === moves) return this.stay(focus);
    // Who went on meanwhile stays there. New rows are gone at once, and those below them move up.
    selection.follow(top, by);
    focus();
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

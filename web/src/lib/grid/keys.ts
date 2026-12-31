import { report } from "../app.svelte";
import { copy } from "./copy";
import { cellMenu } from "./menu";
import { sortBy } from "./sort";
import type { GridState } from "./state.svelte";

/** Does what a key means in the grid. Keys without a meaning are left to the browser. */
export function pressKey(grid: GridState, event: KeyboardEvent) {
  const { cells, selection, view } = grid;
  if (event.target !== view.box) return;
  const { row, column } = selection.cursor;
  const control = event.ctrlKey || event.metaKey;
  // The way to the end waits for the rows. Every other key needs one that is there.
  if (!cells.total && !(control && event.key === "End")) return;
  const page = Math.max(1, Math.floor(view.fitting) - 1);
  const last = grid.of.result.columns.length - 1;
  const extend = event.shiftKey;
  const key = event.key;
  if (cells.editable && change(grid, event)) return event.preventDefault();
  if (key === "ContextMenu" || (key === "F10" && event.shiftKey)) {
    event.preventDefault();
    return cellMenu(grid, document.getElementById(grid.idOf(row, column)) ?? view.box!);
  }
  if (event.altKey && (key === "ArrowUp" || key === "ArrowDown")) {
    event.preventDefault();
    return sortBy(grid.of, column, key === "ArrowDown");
  }
  if (control && key.toLowerCase() === "c") report(copy(grid));
  else if (control && key === "End") report(grid.goToEnd(last));
  else if (control && key === "Home") selection.move(0, 0, extend);
  else if (key === "ArrowUp") selection.move(row - 1, column, extend);
  else if (key === "ArrowDown") selection.move(row + 1, column, extend);
  else if (key === "ArrowLeft") selection.move(row, column - 1, extend);
  else if (key === "ArrowRight") selection.move(row, column + 1, extend);
  else if (key === "PageUp") selection.move(row - page, column, extend);
  else if (key === "PageDown") selection.move(row + page, column, extend);
  else if (key === "Home") selection.move(row, 0, extend);
  else if (key === "End") selection.move(row, last, extend);
  else if (key === "Enter" || key === " ") report(grid.viewValue());
  else return;
  event.preventDefault();
}

/** Keys that edit. Returns whether the key was one of them. */
function change(grid: GridState, event: KeyboardEvent): boolean {
  const { editing } = grid;
  const { key } = event;
  const control = event.ctrlKey || event.metaKey;
  if (control && key === "Backspace") report(grid.setNull());
  else if (control && !event.shiftKey && !event.altKey && key.toLowerCase() === "d") report(grid.fillDown());
  else if (control && key === "Delete") report(editing.deleteRows());
  else if (control && key.toLowerCase() === "z") editing.undo();
  else if (control || event.altKey) return false;
  else if (key === "Enter" || key === "F2") report(editing.edit());
  else if (key.length === 1 && key !== " ") report(editing.edit(key));
  else return false;
  return true;
}

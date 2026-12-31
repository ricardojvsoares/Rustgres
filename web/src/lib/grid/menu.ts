import { report } from "../app.svelte";
import { openExportPanel } from "../export";
import { openMenu, type MenuEntry } from "../menu.svelte";
import { takesRows } from "../table.svelte";
import { copy } from "./copy";
import { pasteClipboard } from "./paste";
import { sortBy } from "./sort";
import type { GridState } from "./state.svelte";

/** Opens the menu of the cell at the cursor. */
export function cellMenu(grid: GridState, at: { x: number; y: number } | Element) {
  const { of, cells, selection, editing } = grid;
  const { result, table } = of;
  const { row, column } = selection.cursor;
  const info = result.columns[column];
  if (!info || !cells.total) return;
  const cell = cells.stored(row, column);
  const { top, bottom, left, right } = selection.range;
  const many = top !== bottom || left !== right;
  const entries: MenuEntry[] = [
    { label: many ? "Copy cells" : "Copy cell", icon: "copy", shortcut: "Ctrl+C", run: () => report(copy(grid)) },
    { label: top === bottom ? "Copy row" : "Copy rows", icon: "rows", run: () => report(copy(grid, { rows: true })) },
    { label: top === bottom ? "Copy row with headers" : "Copy rows with headers", run: () => report(copy(grid, { rows: true, headers: true })) },
    { label: "Copy as CSV", run: () => report(copy(grid, { as: "csv" })) },
    { label: "Copy as JSON", run: () => report(copy(grid, { as: "json" })) },
    ...(table && takesRows(table.object) ? [{ label: "Copy as INSERT", run: () => report(copy(grid, { as: "insert" })) }] : []),
    {
      label: "Export selection…", icon: "download", disabled: of.tab.running || of.tab.exporting || !!table?.review,
      run: () => report(openExportPanel({ tab: of.tab, result, selection: true })),
    },
    { label: "View value", icon: "open", shortcut: "Space", run: () => report(grid.viewValue()) },
    null,
    { label: "Sort ascending", shortcut: "Alt+Up", run: () => sortBy(of, column, false) },
    { label: "Sort descending", shortcut: "Alt+Down", run: () => sortBy(of, column, true) },
  ];
  if (!table && (cell === null || typeof cell === "string")) {
    const filter = { column, op: cell === null ? ("isNull" as const) : ("equals" as const), value: cell };
    const { filters } = result.refinement;
    entries.push({
      label: "Filter by this value", icon: "filter",
      run: () => report(of.tab.refine(of.result, { ...of.result.refinement, filters: [...filters, filter] })),
    });
  }
  if (cells.editable) {
    entries.push(
      null,
      { label: "Edit value", icon: "edit", shortcut: "F2", run: () => report(editing.edit()) },
      { label: "Paste", icon: "paste", shortcut: "Ctrl+V", run: () => report(pasteClipboard(grid)) },
      { label: "Fill down", shortcut: "Ctrl+D", disabled: top === bottom, run: () => report(grid.fillDown()) },
      { label: "Set all selected cells…", shortcut: "Ctrl+Enter", disabled: !many, run: () => report(grid.editAll()) },
      { label: "Set NULL", icon: "ban", run: () => report(grid.setNull()) },
      { label: top === bottom ? "Duplicate row" : "Duplicate rows", run: () => report(grid.duplicate()) },
      { label: "Delete row", icon: "trash", danger: true, run: () => report(editing.deleteRows()) },
    );
  }
  openMenu(at, info.name, entries, info.typeName);
}

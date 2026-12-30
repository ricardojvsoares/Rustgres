import { report } from "../app.svelte";
import type { Shown } from "./cells.svelte";

/** The direction that the rows are sorted in by this column. */
export const sorted = ({ result, table }: Shown, column: number) =>
  table
    ? table.sort?.column === result.columns[column]!.name ? table.sort : undefined
    : result.refinement.sort.find((sort) => sort.column === column);

/** Sorts by a column. Without a direction, each call goes on to the next: ascending, descending, not at all. */
export function sortBy(of: Shown, column: number, descending?: boolean) {
  const { tab, result, table } = of;
  if (!table) {
    const now = sorted(of, column);
    const next = descending ?? !!now;
    // The third click, or the same direction again, goes back to the query's own order.
    const off = now && (descending === undefined ? now.descending : now.descending === descending);
    return report(tab.refine(result, { ...result.refinement, sort: off ? [] : [{ column, descending: next }] }));
  }
  const name = result.columns[column]?.name;
  // A table can have rows but no columns, and the cursor is in the first one all the same.
  if (name === undefined) return;
  const same = table.sort?.column === name && table.sort.descending === descending;
  if (descending === undefined) report(table.nextSort(name));
  else report(table.reload({ sort: same ? null : { column: name, descending } }));
}

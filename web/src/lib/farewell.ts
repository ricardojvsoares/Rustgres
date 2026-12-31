import { app } from "./app.svelte";
import { errorText } from "./api";
import type { Tab } from "./tab.svelte";
import type { Table } from "./table.svelte";

/**
 * Shows a message beside one that is still there, because that can be about something else. `before` is
 * what this one said until now.
 */
export function tellToo(text: string, before = "") {
  const { notice } = app;
  if (before && notice?.includes(before)) app.notice = notice.replace(before, () => text).trim() || null;
  else if (text && !notice?.includes(text)) app.notice = notice ? `${notice}\n\n${text}` : text;
}

/**
 * Tells how applying changes ended in tabs that go away, where no review can say so. All of them share one
 * message. Make it before the user is asked, because changes can be saved behind the question.
 */
export class Farewell {
  private readonly tables = new Set<Table>();
  /** For these it said that nobody knows. */
  private readonly doubted = new Set<Table>();
  private said = "";

  constructor(private readonly tabs: readonly Tab[]) {
    this.watch();
  }

  /** Counts in what has begun since. */
  watch() {
    for (const { table } of this.tabs) if (table?.isOpen) this.tables.add(table);
  }

  /** Says how it ended. Call it again when that becomes known later. */
  tell() {
    const open = this.names((table) => table.isOpen);
    for (const table of this.tables) if (table.isOpen) this.doubted.add(table);
    const not = this.names((table) => !table.isOpen && !table.saved && this.doubted.has(table));
    const text = [
      this.saved,
      open.length && `Nobody knows whether the changes to ${list(open)} were applied. Look into the ${open.length === 1 ? "table" : "tables"}.`,
      not.length && `The changes to ${list(not)} were not applied.`,
    ].filter(Boolean).join("\n\n");
    if (text !== this.said) tellToo(text, this.said);
    this.said = text;
  }

  /**
   * The error of an action that failed, so that the tabs are still there. What was saved nevertheless is told with it.
   * What has not ended yet tells it itself.
   */
  with(e: unknown) {
    for (const table of this.tables) if (table.applying) table.stop();
    return this.saved ? new Error(`${errorText(e)}\n\n${this.saved}`) : e;
  }

  private get saved() {
    const names = this.names((table) => !table.isOpen && table.saved);
    return names.length ? `The changes to ${list(names)} were applied before they could be stopped.` : "";
  }

  private names(which: (table: Table) => boolean) {
    return [...this.tables].filter(which).map(({ object }) => object.name);
  }
}

const list = (names: string[]) => [names.slice(0, -1).join(", "), names.at(-1)].filter(Boolean).join(" and ");

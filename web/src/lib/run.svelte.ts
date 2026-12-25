import type { EditorView } from "@codemirror/view";
import { app, ask, report } from "./app.svelte";
import { api, errorText } from "./api";
import { formatSql } from "./format";
import { preferences } from "./preferences.svelte";
import type { Tab } from "./tab.svelte";
import { tabs } from "./tabs.svelte";

let view: EditorView | undefined;

/** Where the cursor of the editor is, counted from 1. */
export const cursor = $state({ line: 1, column: 1, selected: 0 });

/** The one editor, so that commands outside it can act on its selection. */
export function useEditor(editor: EditorView | undefined) {
  view = editor;
}

export const focusEditor = () => view?.focus();

type Risk = "drop" | "truncate" | "delete" | "update";

/** Where each statement of a script is, and what it could destroy. */
const split = (script: string) =>
  api<{ start: number; end: number; risk?: Risk }[]>("POST", "/split", { script });

/** The statement at `cursor`, or the nearest one before it. */
async function statementAt(script: string, cursor: number) {
  const ranges = await split(script);
  return ranges.findLast((range) => range.start <= cursor) ?? ranges[0];
}

/** The selected SQL, or the statement at the cursor. */
export async function currentStatement(tab: Tab): Promise<{ sql: string; base: number } | null> {
  // The text may change while the server splits it.
  const { sql } = tab;
  const { from, to, head } = view?.state.selection.main ?? { from: 0, to: 0, head: 0 };
  if (from !== to) return { sql: sql.slice(from, to), base: from };
  const range = await statementAt(sql, head);
  return range ? { sql: sql.slice(range.start, range.end), base: range.start } : null;
}

const RISKS: Record<Risk, [title: string, text: string]> = {
  drop: ["Drop this for good?", "This removes it from the database, with everything in it."],
  truncate: ["Empty this table?", "TRUNCATE deletes every row."],
  delete: ["Delete every row?", "This DELETE has no WHERE, so it applies to the whole table."],
  update: ["Update every row?", "This UPDATE has no WHERE, so it applies to the whole table."],
};

/** Only scripts with one of these words are worth a closer look by the server. */
const RISKY = /\b(drop|truncate|delete|update)\b/i;

/** Asks before statements that can destroy a lot at once, unless the settings say not to. */
async function mayRun(script: string): Promise<boolean> {
  if (!preferences.confirmRisky || !RISKY.test(script)) return true;
  const risky = (await split(script)).filter((statement) => statement.risk);
  if (!risky.length) return true;
  const [title, text] = RISKS[risky[0]!.risk!];
  return ask({
    title: risky.length === 1 ? title : `Run ${risky.length} statements that delete or change a lot?`,
    text: risky.length === 1 ? text : "Each of these applies to a whole table, or removes something from the database.",
    sql: risky.map(({ start, end }) => script.slice(start, end)).join(";\n\n"),
    confirm: risky.length === 1 ? "Run it" : "Run them",
  });
}

export function run(tab: Tab) {
  if (tab.running) return;
  report(
    currentStatement(tab).then(async (statement) => {
      if (statement && (await mayRun(statement.sql))) await tab.run(statement.sql, statement.base);
    }),
  );
}

/** Runs a script, by default everything in the tab. */
export function runAll(tab: Tab, sql = tab.sql) {
  if (tab.running) return;
  report(mayRun(sql).then((yes) => (yes ? tab.run(sql, 0) : undefined)));
}

/** Opens a statement from the history, and says so when it is not as it was. */
export function openPast({ sql, masked }: { sql: string; masked: boolean }): Tab {
  if (masked) app.notice = "A password was left out of this statement. Put it back in place of *** before you run it.";
  return tabs.open(sql);
}

/** Runs a statement from the history again. Without its password it would do something else, so then it is only opened. */
export function runPast(item: { sql: string; masked: boolean }) {
  const tab = openPast(item);
  if (!item.masked) runAll(tab);
}

/** Lays out the selection, or the statement at the cursor. */
export async function format(tab: Tab) {
  const editor = view;
  const statement = await currentStatement(tab);
  if (!statement || !editor) return;
  const { sql, base } = statement;
  let text: string;
  try {
    text = await formatSql(sql, preferences);
  } catch (e) {
    app.notice = errorText(e);
    return;
  }
  // Formatting takes a moment. Text that changed meanwhile is left alone.
  const { doc, selection } = editor.state;
  if (doc.sliceString(base, base + sql.length) !== sql || text === sql) return;
  const selected = !selection.main.empty;
  editor.dispatch({
    changes: { from: base, to: base + sql.length, insert: text },
    selection: selected ? { anchor: base, head: base + text.length } : { anchor: Math.min(selection.main.head, base + text.length) },
    userEvent: "input.format",
    scrollIntoView: true,
  });
}

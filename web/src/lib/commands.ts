import { api, type Connection } from "./api";
import {
  app, ask, currentConnection, logOut, nextTheme, refreshConnections, report, selectConnection,
} from "./app.svelte";
import { catalog } from "./catalog.svelte";
import { exportResult, openExportPanel } from "./export";
import { Farewell } from "./farewell";
import { history } from "./history.svelte";
import { leaving } from "./leaving.svelte";
import { layout, showSidebar, toggleResults, toggleTree } from "./layout.svelte";
import { currentStatement, format, run, runAll } from "./run.svelte";
import { saved } from "./saved.svelte";
import { takesRows } from "./table.svelte";
import { tabs } from "./tabs.svelte";

export interface Command {
  id: string;
  title: string;
  /** Such as `Ctrl+Shift+Enter`. `Ctrl` stands for Command on a Mac. */
  shortcut?: string;
  /** Who acts on the shortcut. The default is the page, wherever the focus is. */
  within?: "editor" | "grid" | "cell editor";
  enabled: () => boolean;
  run: () => void;
}

const always = () => true;
const query = () => (tabs.active?.isEditor ? tabs.active : undefined);
const table = () => (tabs.active?.table?.view === "data" ? tabs.active.table : undefined);
const grid = () => (tabs.active?.pane === "result" ? tabs.active.shown?.grid : undefined);
/** What can change rows, if there are any. */
const changing = () => (table()?.isEmpty ? undefined : editing());
/** Whether rows are on screen. Exporting them does not need the grid. */
const rows = () => {
  const tab = tabs.active;
  if (tab?.pane !== "result" || !tab.shown || tab.running) return false;
  return tab.table ? !!table() && !tab.table.review : layout.results;
};
const editing = () => (table()?.editable ? grid() : undefined);
const idle = () => !!query() && !tabs.active!.running;

export function explain(analyze: boolean) {
  const tab = query();
  if (!tab) return;
  report(
    currentStatement(tab).then((statement) => {
      if (statement) return tab.explain(statement.sql, statement.base, analyze);
    }),
  );
}

export async function deleteConnection(connection: Connection | undefined = currentConnection()) {
  if (!connection) return;
  const theirs = tabs.list.filter((tab) => tab.connectionId === connection.id);
  const running = theirs.flatMap(({ importing }) => (importing?.busy ? [importing.into] : []));
  const changed = theirs.flatMap(({ table }) => (table?.applying ? [table.object.name] : []));
  const farewell = new Farewell(theirs);
  const sure = await ask({
    title: `Delete ${connection.name}?`,
    text: "This deletes the saved connection with its query tabs and history. Saved queries stay, and the database itself is not touched."
      + (running.length ? ` It also stops the import into ${running.join(" and ")}.` : "")
      + (changed.length ? ` It also stops applying changes to ${changed.join(" and ")}.` : ""),
    confirm: "Delete connection",
  });
  if (!sure) return;
  await leaving.during(async () => {
    farewell.watch();
    await Promise.all(theirs.map((tab) => tab.stopApplying()));
    await api("DELETE", `/connections/${connection.id}`).catch((e) => {
      throw farewell.with(e);
    });
    tabs.forget(connection.id, farewell);
  }, connection.id);
  await refreshConnections();
}

/** Into the table on screen, if there is one. */
function importFile() {
  const object = tabs.active?.table && tabs.active.object;
  tabs.openImport(object?.schema ?? (currentConnection()?.defaultSchema || "public"), object);
}

/** These act on the workspace. */
const WORKSPACE: Command[] = [
  { id: "run", title: "Run statement or selection", shortcut: "Ctrl+Enter", within: "editor", enabled: idle, run: () => run(query()!) },
  { id: "run-all", title: "Run everything", shortcut: "Ctrl+Shift+Enter", within: "editor", enabled: idle, run: () => runAll(query()!) },
  {
    id: "cancel", title: "Stop", shortcut: "Esc", within: "editor",
    enabled: () => !!tabs.active?.canStop, run: () => report(tabs.active!.cancel()),
  },
  { id: "format", title: "Format SQL", shortcut: "Ctrl+Shift+F", enabled: () => !!query(), run: () => report(format(query()!)) },
  { id: "save-query", title: "Save query…", shortcut: "Ctrl+S", enabled: () => !!query()?.sql.trim(), run: () => report(saved.saveTab(query()!)) },
  { id: "new-tab", title: "New tab", shortcut: "Alt+N", enabled: () => !!app.connectionId, run: () => tabs.open() },
  { id: "close-tab", title: "Close tab", shortcut: "Alt+W", enabled: () => !!tabs.active, run: () => report(tabs.close(tabs.active!)) },
  { id: "reopen-tab", title: "Reopen closed tab", enabled: () => tabs.canReopen, run: () => tabs.reopen() },
  { id: "open-table", title: "Open table…", shortcut: "Ctrl+P", enabled: () => !!app.connectionId, run: () => (app.palette = "tables") },
  { id: "history", title: "History…", shortcut: "Alt+H", enabled: () => !!app.connectionId, run: () => (app.palette = "history") },
  { id: "history-tab", title: "Open the full history", enabled: () => !!app.connectionId, run: () => tabs.openView({ kind: "history" }) },
  { id: "statistics", title: "Query statistics", enabled: () => !!app.connectionId, run: () => tabs.openView({ kind: "statistics" }) },
  {
    id: "diagram", title: "Diagram of the default schema", enabled: () => !!app.connectionId,
    run: () => tabs.openView({ kind: "diagram", schema: currentConnection()?.defaultSchema || "public" }),
  },
  { id: "import", title: "Import a file…", enabled: () => !!app.connectionId, run: importFile },
  { id: "explain", title: "Explain", shortcut: "Alt+E", enabled: idle, run: () => explain(false) },
  { id: "analyze", title: "Explain analyze", shortcut: "Alt+Shift+E", enabled: idle, run: () => explain(true) },
  { id: "commit", title: "Commit", enabled: () => tabs.active?.tx === "open" && !tabs.active.running, run: () => report(tabs.active!.run("commit")) },
  { id: "rollback", title: "Roll back", enabled: () => !!tabs.active && tabs.active.tx !== "auto" && !tabs.active.running, run: () => report(tabs.active!.run("rollback")) },
  { id: "export-csv", title: "Export CSV", enabled: rows, run: () => report(exportResult(tabs.active!, "csv")) },
  { id: "export-json", title: "Export JSON", enabled: rows, run: () => report(exportResult(tabs.active!, "json")) },
  {
    id: "export", title: "Export…", enabled: () => rows() && !tabs.active!.exporting,
    run: () => report(openExportPanel({ tab: tabs.active!, result: tabs.active!.shown! })),
  },
  {
    id: "export-selection", title: "Export selection…", enabled: () => rows() && !tabs.active!.exporting && !!grid()?.selected(),
    run: () => report(openExportPanel({ tab: tabs.active!, result: tabs.active!.shown!, selection: true })),
  },
  { id: "copy", title: "Copy selected cells", shortcut: "Ctrl+C", within: "grid", enabled: () => !!grid(), run: () => grid()!.copy() },
  { id: "copy-row", title: "Copy selected rows", enabled: () => !!grid(), run: () => grid()!.copyRow() },
  { id: "copy-csv", title: "Copy as CSV", enabled: () => !!grid(), run: () => grid()!.copyAs("csv") },
  { id: "copy-json", title: "Copy as JSON", enabled: () => !!grid(), run: () => grid()!.copyAs("json") },
  { id: "copy-insert", title: "Copy as INSERT", enabled: () => !!grid() && !!tabs.active?.table && takesRows(tabs.active.table.object), run: () => grid()!.copyAs("insert") },
  { id: "paste", title: "Paste", shortcut: "Ctrl+V", within: "grid", enabled: () => !!editing(), run: () => editing()!.paste() },
  { id: "view", title: "View value", shortcut: "Space", within: "grid", enabled: () => !!grid(), run: () => grid()!.view() },
  { id: "end", title: "Go to last row", shortcut: "Ctrl+End", within: "grid", enabled: () => !!grid(), run: () => report(grid()!.goToEnd()) },
  { id: "add-row", title: "Add row", enabled: () => !!editing(), run: () => editing()!.addRow() },
  { id: "delete-row", title: "Delete row", shortcut: "Ctrl+Delete", within: "grid", enabled: () => !!changing(), run: () => changing()!.deleteRows() },
  { id: "set-null", title: "Set NULL", shortcut: "Ctrl+Backspace", within: "grid", enabled: () => !!changing(), run: () => changing()!.setNull() },
  { id: "fill-down", title: "Fill down", shortcut: "Ctrl+D", within: "grid", enabled: () => !!changing(), run: () => changing()!.fillDown() },
  { id: "set-all", title: "Set all selected cells", shortcut: "Ctrl+Enter", within: "cell editor", enabled: () => !!changing(), run: () => changing()!.editAll() },
  { id: "duplicate", title: "Duplicate rows", enabled: () => !!changing(), run: () => changing()!.duplicate() },
  { id: "undo", title: "Undo change", shortcut: "Ctrl+Z", within: "grid", enabled: () => !!editing() && !!table()!.count, run: () => editing()!.undo() },
  { id: "review", title: "Review changes", enabled: () => !!editing() && !!table()!.count, run: () => report(table()!.preview()) },
  { id: "sort-up", title: "Sort column ascending", shortcut: "Alt+Up", within: "grid", enabled: () => !!grid(), run: () => grid()!.sort(false) },
  { id: "sort-down", title: "Sort column descending", shortcut: "Alt+Down", within: "grid", enabled: () => !!grid(), run: () => grid()!.sort(true) },
  { id: "reload", title: "Reload rows", enabled: () => !!table(), run: () => report(table()!.reload()) },
  { id: "refresh", title: "Refresh all schemas", enabled: () => !!app.connectionId, run: () => void catalog.refresh() },
  { id: "tree", title: "Show or hide the sidebar", shortcut: "Alt+B", enabled: always, run: toggleTree },
  { id: "results", title: "Show or hide results", shortcut: "Alt+J", enabled: () => !!query(), run: toggleResults },
  { id: "explorer", title: "Show the explorer", enabled: always, run: () => showSidebar("explorer") },
  { id: "saved", title: "Show saved queries", enabled: always, run: () => showSidebar("saved") },
  { id: "clear-history", title: "Clear history", enabled: () => !!app.connectionId, run: () => report(history.clear()) },
];

/** These work on every screen. */
const EVERYWHERE: Command[] = [
  { id: "settings", title: "Settings", shortcut: "Ctrl+,", enabled: always, run: () => (app.settings = "general") },
  { id: "theme", title: "Change theme", enabled: always, run: nextTheme },
  { id: "connections", title: "Manage connections", enabled: always, run: () => (app.form = "choose") },
  { id: "add-connection", title: "Add connection", enabled: always, run: () => (app.form = "new") },
  { id: "edit-connection", title: "Edit connection", enabled: () => !!currentConnection() && app.connectionId !== "env", run: () => (app.form = currentConnection()!) },
  { id: "delete-connection", title: "Delete connection", enabled: () => !!currentConnection() && app.connectionId !== "env", run: () => report(deleteConnection()) },
  { id: "palette", title: "Search commands", shortcut: "Ctrl+K", enabled: always, run: () => (app.palette = "commands") },
  { id: "log-out", title: "Log out", enabled: always, run: () => report(tabs.leave(logOut)) },
];

const COMMANDS: Command[] = [
  // The connection screens cover the workspace, and nobody should change what they cannot see.
  ...WORKSPACE.map((command) => ({ ...command, enabled: () => !app.form && command.enabled() })),
  ...EVERYWHERE,
];

/** The shortcuts, for the list in Settings. */
export const shortcuts = () => COMMANDS.filter((command) => command.shortcut);

export function commands(): Command[] {
  const others = app.connections.filter((c) => c.id !== app.connectionId);
  return [
    ...COMMANDS,
    ...others.map((c) => ({
      id: `switch-${c.id}`,
      title: `Switch to ${c.name}`,
      enabled: always,
      run: () => {
        app.form = null;
        selectConnection(c.id);
      },
    })),
  ];
}

/** Runs the command for a key that works anywhere on the page. */
export function handleShortcut(event: KeyboardEvent) {
  if (app.question || saved.draft || !app.loggedIn) return;
  const control = event.ctrlKey || event.metaKey;
  if (control === event.altKey) return;
  // With Alt, some layouts and systems type another character, so go by the key itself.
  const key = event.code.startsWith("Key") ? event.code.slice(3) : event.key;
  const pressed = `${control ? "Ctrl" : "Alt"}+${event.shiftKey ? "Shift+" : ""}${key}`;
  const command = COMMANDS.find((c) => !c.within && c.shortcut === pressed);
  if (!command) return;
  event.preventDefault();
  event.stopPropagation();
  // These may still be on their way. Until they are closed, no key acts on the page behind them.
  if (app.settings || app.exportPanel) return;
  if (app.palette) app.palette = null;
  if (command.enabled()) command.run();
}

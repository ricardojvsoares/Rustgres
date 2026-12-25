import { api } from "./api";
import { app, ask, report } from "./app.svelte";
import { catalog, type CatalogObject, type TreeRow } from "./catalog.svelte";
import { copyText } from "./grid/text";
import { newId } from "./ids";
import { openMenu, type MenuEntry } from "./menu.svelte";
import { runOptions } from "./preferences.svelte";
import { hasRows } from "./table.svelte";
import { Tab } from "./tab.svelte";
import { tabs } from "./tabs.svelte";

type Action = "name" | "select" | "insert" | "update" | "create" | "drop" | "createTable" | "createView";
type Subject = { kind: string; oid: number } | { kind: "schema"; name: string };

/** Has the server write a statement, which knows how to quote every name. */
async function statement(subject: Subject, action: Action): Promise<string> {
  const query = new URLSearchParams({ ...Object.fromEntries(Object.entries(subject).map(([k, v]) => [k, String(v)])), action });
  const { connectionId } = app;
  const { sql } = await api<{ sql: string }>("GET", `/connections/${connectionId}/catalog/statement?${query}`);
  // It was written for one database and must not end up in another.
  if (app.connectionId !== connectionId) throw new Error("You changed the connection meanwhile, so nothing was done.");
  return sql;
}

const write = (subject: Subject, action: Action, title: string) =>
  report(statement(subject, action).then((sql) => void tabs.open(sql, title)));

/** A drop that waits for another transaction would otherwise go through unseen, whenever that ends. */
const DROP_WITHIN = 10_000;

/** Drops something after showing the statement. It runs like any other, so it is in the history too. */
async function drop(subject: Subject, name: string, what: string) {
  const sql = await statement(subject, "drop");
  const connectionId = app.connectionId!;
  const sure = await ask({
    title: `Drop ${name}?`,
    text: `This removes the ${what} from the database, with everything in it. It cannot be undone.`,
    sql,
    confirm: `Drop ${what}`,
  });
  if (!sure) return;
  // A tab of its own, so that an open transaction elsewhere is not involved.
  const tab = new Tab({ id: newId(), connectionId, title: name, sql: "", revision: 0 });
  // The dialog was the question, so this does not wait for a COMMIT that the hidden tab never gets.
  const options = runOptions();
  await tab.run(sql, null, { ...options, autocommit: true, timeoutMs: Math.min(options.timeoutMs ?? DROP_WITHIN, DROP_WITHIN) });
  report(api("DELETE", `/tabs/${tab.id}`));
  if (tab.failure) {
    const { text, error } = tab.failure;
    app.notice = [text, error?.detail].filter(Boolean).join("\n");
    return;
  }
  if ("oid" in subject) for (const open of tabs.showing(subject.oid, subject.kind)) await tabs.close(open);
}

function edit(object: CatalogObject) {
  const tab = tabs.openObject(object);
  if (!tab.table) return;
  tab.table.view = "data";
  tab.table.wantsEditing = true;
}

function show(object: CatalogObject, view: "data" | "details") {
  const { table } = tabs.openObject(object);
  if (table) table.view = view;
}

/** What a kind of object is called in "Drop …". */
const short = (kind: string) => kind.replace("foreign ", "").replace("materialized ", "");

function objectMenu(object: CatalogObject): MenuEntry[] {
  const { kind, name, oid } = object;
  const rows = hasRows(object);
  const plain = kind === "table" || kind === "foreign table";
  const subject = { kind, oid };
  const entries: MenuEntry[] = [];
  if (rows) entries.push({ label: "View data", icon: "table", run: () => show(object, "data") });
  if (plain) entries.push({ label: "Edit data", icon: "edit", run: () => edit(object) });
  if (kind === "table") entries.push({ label: "Import a file…", icon: "upload", run: () => tabs.openImport(object.schema, object) });
  entries.push(
    { label: rows ? "View structure" : "View details", icon: "column", run: () => show(object, "details") },
    { label: "Properties", icon: "info", run: () => (app.properties = object) },
    null,
  );
  if (rows) {
    entries.push({
      label: "Open in query editor", icon: "code",
      run: () => report(statement(subject, "select").then((sql) => tabs.open(sql, name).run(sql, 0))),
    });
  }
  if (rows || kind === "sequence") entries.push({ label: "Generate SELECT", icon: "code", run: () => write(subject, "select", name) });
  if (plain) {
    entries.push(
      { label: "Generate INSERT", icon: "plus", run: () => write(subject, "insert", name) },
      { label: "Generate UPDATE", icon: "edit", run: () => write(subject, "update", name) },
    );
  }
  if (kind === "function" || kind === "procedure") {
    entries.push(
      { label: "Generate call", icon: "play", run: () => write(subject, "select", name) },
      { label: "Edit definition", icon: "edit", run: () => write(subject, "create", name) },
    );
  }
  if (kind.includes("view")) entries.push({ label: "Edit definition", icon: "edit", run: () => write(subject, "create", name) });
  if (entries.at(-1) !== null) entries.push(null);
  entries.push(
    { label: "Copy name", icon: "copy", run: () => report(copyText(name)) },
    { label: "Copy qualified name", icon: "copy", run: () => report(statement(subject, "name").then(copyText)) },
    null,
    { label: "Refresh", icon: "refresh", run: () => void catalog.refreshObject(object) },
    null,
    { label: `Drop ${short(kind)}…`, icon: "trash", danger: true, run: () => report(drop(subject, name, short(kind))) },
  );
  return entries;
}

function schemaMenu(name: string): MenuEntry[] {
  const subject = { kind: "schema" as const, name };
  return [
    { label: "Refresh", icon: "refresh", run: () => void catalog.refreshSchema(name) },
    { label: "Open diagram", icon: "diagram", run: () => tabs.openView({ kind: "diagram", schema: name }) },
    { label: "Import a file…", icon: "upload", run: () => tabs.openImport(name) },
    { label: "Properties", icon: "info", run: () => (app.properties = { schema: name }) },
    null,
    { label: "Create table…", icon: "table", run: () => write(subject, "createTable", "new table") },
    { label: "Create view…", icon: "view", run: () => write(subject, "createView", "new view") },
    null,
    { label: "Copy name", icon: "copy", run: () => report(copyText(name)) },
    null,
    { label: "Drop schema…", icon: "trash", danger: true, run: () => report(drop(subject, name, "schema")) },
  ];
}

function groupMenu({ kind, schema, label }: TreeRow): MenuEntry[] {
  const subject = { kind: "schema" as const, name: schema };
  const entries: MenuEntry[] = [{ label: "Refresh", icon: "refresh", run: () => void catalog.refreshSchema(schema) }];
  // A prefix can be called "Tables" too.
  if (kind === "prefix") return entries;
  if (label === "Tables") entries.push({ label: "Create table…", icon: "table", run: () => write(subject, "createTable", "new table") });
  if (label === "Views") entries.push({ label: "Create view…", icon: "view", run: () => write(subject, "createView", "new view") });
  return entries;
}

/** Opens the menu of a row in the explorer. */
export function treeMenu(row: TreeRow, at: { x: number; y: number } | Element) {
  if (row.object) openMenu(at, row.object.name, objectMenu(row.object), row.object.kind);
  else if (row.kind === "schema") openMenu(at, row.schema, schemaMenu(row.schema), "schema");
  else if (row.kind === "group" || row.kind === "prefix") openMenu(at, row.label, groupMenu(row), row.schema);
}

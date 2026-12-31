import { api } from "./api";
import { app, ask, report } from "./app.svelte";
import type { CatalogObject } from "./catalog.svelte";
import { newId } from "./ids";
import { Tab, type View } from "./tab.svelte";

const PING_INTERVAL = 60_000;

class Tabs {
  list = $state<Tab[]>([]);
  /** The active tab of each connection. */
  private chosen = $state<Record<string, string>>({});
  private closed = $state<Tab[]>([]);

  /** The selected connection's tabs. */
  get visible(): Tab[] {
    return this.list.filter((tab) => tab.connectionId === app.connectionId);
  }

  get active(): Tab | undefined {
    const visible = this.visible;
    return visible.find((tab) => tab.id === this.chosen[app.connectionId ?? ""]) ?? visible[0];
  }

  get canReopen() {
    return this.closed.length > 0;
  }

  async load() {
    // After logging in again, tabs may hold text that never reached the server. What is saved while the list is
    // on its way may be missing there, or be older.
    const settled = new Set(this.list.filter((tab) => !tab.unsaved));
    const saved = await api<ConstructorParameters<typeof Tab>[0][]>("GET", "/tabs");
    const open = new Map(this.list.map((tab) => [tab.id, tab]));
    const merged = saved.map((tab) => {
      const known = open.get(tab.id);
      open.delete(tab.id);
      known?.refresh(tab, settled.has(known));
      return known ?? new Tab(tab);
    });
    this.list = [...merged, ...[...open.values()].filter((tab) => tab.unsaved || !settled.has(tab))];
    this.saveAll();
    try {
      this.chosen = JSON.parse(localStorage.getItem("tabs") ?? "{}");
    } catch {
      // The first tab is shown instead.
    }
  }

  /** Every connection has at least one tab. */
  ensure() {
    if (app.connectionId && !this.visible.length) this.open();
  }

  select(tab: Tab) {
    this.chosen[tab.connectionId] = tab.id;
    localStorage.setItem("tabs", JSON.stringify(this.chosen));
  }

  add(tab: Tab) {
    this.list.push(tab);
    const added = this.list.at(-1)!;
    this.select(added);
    if (added.isEditor) added.edit(added.sql);
    return added;
  }

  /** Shows an object from the schema tree, in its own tab. */
  openObject(object: CatalogObject): Tab {
    const same = (tab: Tab) => tab.object?.oid === object.oid && tab.object.kind === object.kind;
    const open = this.visible.find(same);
    if (open) {
      this.select(open);
      return open;
    }
    return this.add(
      new Tab({ id: newId(), connectionId: app.connectionId!, title: object.name, sql: "", revision: 0, object }),
    );
  }

  /** The tabs that show one object. */
  showing(oid: number, kind: string) {
    return this.visible.filter((tab) => tab.object?.oid === oid && tab.object.kind === kind);
  }

  /** Shows a history, statistics or diagram tab. The one that is open already is used again. */
  openView(view: View) {
    const key = (v: View) => (v.kind === "diagram" ? `${v.kind} ${v.schema}` : v.kind);
    const open = this.visible.find((tab) => tab.view && key(tab.view) === key(view));
    if (open && !("sql" in view)) return this.select(open);
    if (open) this.list = this.list.filter((tab) => tab !== open);
    const title = { history: "History", statistics: "Statistics", diagram: "", import: "" }[view.kind];
    this.add(
      new Tab({
        id: newId(), connectionId: app.connectionId!, sql: "", revision: 0, view,
        title: title || `${(view as { schema: string }).schema} diagram`,
      }),
    );
  }

  /** Shows the import screen. An open one for the same table is used again, unless it is busy with another file. */
  openImport(schema: string, object?: CatalogObject, file?: File) {
    const same = ({ view }: Tab) => view?.kind === "import" && view.schema === schema && view.object?.oid === object?.oid;
    const open = this.visible.find(same);
    if (open && (!file || open.importing?.take(file))) return this.select(open);
    this.add(
      new Tab({
        id: newId(), connectionId: app.connectionId!, sql: "", revision: 0,
        view: { kind: "import", schema, object, file }, title: object ? `Import into ${object.name}` : "Import",
      }),
    );
  }

  open(sql = "", title = this.freeTitle()) {
    return this.add(new Tab({ id: newId(), connectionId: app.connectionId!, title, sql, revision: 0 }));
  }

  private freeTitle() {
    const used = new Set(this.visible.map((tab) => tab.title));
    let n = 1;
    while (used.has(`query${n}`)) n++;
    return `query${n}`;
  }

  async close(tab: Tab) {
    if (tab.table && !(await tab.table.mayDiscard("Closing the tab"))) return;
    if (tab.importing && !(await tab.importing.mayLeave("Closing the tab"))) return;
    if (tab.running || tab.exporting || tab.tx !== "auto") {
      const text = tab.running
        ? "Its query is still running. Closing the tab stops it and rolls back any open transaction."
        : tab.exporting
          ? "Its export is still going on. Closing the tab stops it, which leaves the file incomplete, and rolls back any open transaction."
          : "It has an open transaction. Closing the tab will roll back its changes.";
      const sure = await ask({
        title: `Close ${tab.title}?`,
        text,
        confirm: "Close tab",
      });
      if (!sure) return;
    }
    const visible = this.visible;
    const index = visible.indexOf(tab);
    const next = visible[index + 1] ?? visible[index - 1];
    if (this.active === tab && next) this.select(next);
    this.list = this.list.filter((other) => other !== tab);
    if (tab.sql.trim()) this.closed.push(tab);
    this.ensure();
    void tab.importing?.leave();
    tab.closed = true;
    tab.stopExport?.();
    await tab.stopSaving();
    await api("DELETE", `/tabs/${tab.id}`);
  }

  reopen() {
    const tab = this.closed.pop();
    if (tab) this.add(new Tab({ id: newId(), connectionId: tab.connectionId, title: tab.title, sql: tab.sql, revision: 0 }));
  }

  /** Drops the tabs of a deleted connection. */
  forget(connectionId: string) {
    for (const tab of this.list) {
      if (tab.connectionId !== connectionId) continue;
      tab.closed = true;
      void tab.stopSaving();
      void tab.importing?.leave();
    }
    this.list = this.list.filter((tab) => tab.connectionId !== connectionId);
    this.closed = this.closed.filter((tab) => tab.connectionId !== connectionId);
  }

  /** Prepares for logging out. Returns whether to go on. */
  async leave(): Promise<boolean> {
    for (const tab of this.list) {
      if (tab.table && !(await tab.table.mayDiscard("Logging out"))) return false;
      if (tab.importing && !(await tab.importing.mayLeave("Logging out"))) return false;
    }
    await Promise.all(this.list.flatMap((tab) => [tab.save(), tab.importing?.leave()]));
    this.list = [];
    this.closed = [];
    return true;
  }

  saveAll(leaving = false) {
    for (const tab of this.list) report(tab.save(leaving));
  }
}

export const tabs = new Tabs();

setInterval(() => {
  if (!app.loggedIn || !tabs.list.length) return;
  // A missed ping is not worth a message. The next run reports any problem.
  api("POST", "/ping", { tabIds: tabs.list.map((tab) => tab.id) }).catch(() => {});
}, PING_INTERVAL);

addEventListener("pagehide", () => {
  tabs.saveAll(true);
  for (const tab of tabs.list) void tab.importing?.leave(true);
});
addEventListener("beforeunload", (event) => {
  // Text is saved while the page closes, if it can be. Changes to rows are not. After an export, nobody would tell how it ended.
  if (tabs.list.some((tab) => tab.table?.count || tab.atRisk || tab.exporting || tab.importing?.busy)) event.preventDefault();
});
addEventListener("visibilitychange", () => {
  if (document.visibilityState === "hidden") tabs.saveAll();
});

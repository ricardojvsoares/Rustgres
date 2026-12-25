import { api } from "./api";
import { app, ask, selectConnection } from "./app.svelte";
import { runAll } from "./run.svelte";
import type { Tab } from "./tab.svelte";
import { tabs } from "./tabs.svelte";

export interface SavedQuery {
  id: number;
  name: string;
  /** Empty when the query is in no folder. */
  folder: string;
  sql: string;
  favorite: boolean;
  /** The connection it is meant for, or `null` for any. */
  connectionId: string | null;
  createdAt: number;
  updatedAt: number;
}

export type Draft = Omit<SavedQuery, "id" | "createdAt" | "updatedAt"> & { id?: number };

class Saved {
  list = $state.raw<SavedQuery[]>([]);
  loading = $state(false);
  /** The query being written in the dialog. */
  draft = $state<Draft | null>(null);
  /** The saved query that a tab was opened from. */
  private readonly origins = new WeakMap<Tab, number>();

  async load() {
    this.loading = true;
    try {
      this.list = await api<SavedQuery[]>("GET", "/saved");
    } finally {
      this.loading = false;
    }
  }

  get folders(): string[] {
    return [...new Set(this.list.map((query) => query.folder).filter(Boolean))].sort((a, b) => a.localeCompare(b));
  }

  /** Opens the dialog for what is in a tab. */
  async saveTab(tab: Tab) {
    if (!this.list.length) await this.load();
    const origin = this.list.find((query) => query.id === this.origins.get(tab));
    const fresh: Draft = { name: tab.title, folder: "", sql: tab.sql, favorite: false, connectionId: null };
    this.draft = origin ? { ...origin, sql: tab.sql } : fresh;
  }

  edit(query: SavedQuery) {
    this.draft = { ...query };
  }

  async store({ id, name, folder, sql, favorite, connectionId }: Draft, tab?: Tab) {
    const body = { name, folder, sql, favorite, connectionId };
    const saved = await (id === undefined ? api<SavedQuery>("POST", "/saved", body) : api<SavedQuery>("PUT", `/saved/${id}`, body));
    if (tab?.isEditor && tab.sql === sql) {
      this.origins.set(tab, saved.id);
      if (tab.title !== saved.name) tab.rename(saved.name);
    }
    await this.load();
  }

  favor = (query: SavedQuery) => this.store({ ...query, favorite: !query.favorite });

  /** Shows a query in a tab, the one that has it if it is still open. */
  open(query: SavedQuery): Tab {
    if (app.connections.some((c) => c.id === query.connectionId)) selectConnection(query.connectionId!);
    const known = tabs.visible.find((tab) => this.origins.get(tab) === query.id && tab.sql === query.sql);
    if (known) {
      tabs.select(known);
      return known;
    }
    const tab = tabs.open(query.sql, query.name);
    this.origins.set(tab, query.id);
    return tab;
  }

  run(query: SavedQuery) {
    runAll(this.open(query));
  }

  async remove(query: SavedQuery) {
    const sure = await ask({
      title: `Delete ${query.name}?`,
      text: "This deletes the saved query. It cannot be undone.",
      confirm: "Delete query",
    });
    if (!sure) return;
    await api("DELETE", `/saved/${query.id}`);
    await this.load();
  }
}

export const saved = new Saved();

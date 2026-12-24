import {
  api, ApiFail, errorText, readEvents, request,
  type Cell, type Column, type End, type PgFail, type Tx,
} from "./api";
import { app, ask, report } from "./app.svelte";
import { catalog, type CatalogObject } from "./catalog.svelte";
import { PAGE, PageCache } from "./grid/pages";
import { incomplete, saveBlob, saveLink, type Format } from "./export";
import { history } from "./history.svelte";
import { layout, setLayout } from "./layout.svelte";
import { runOptions } from "./preferences.svelte";
import { hasRows, Table } from "./table.svelte";

const SAVE_DELAY = 500;
/** The longest that steady typing can put off a save. */
const SAVE_WITHIN = 2_000;
const RETRY_DELAY = 3_000;
/** Browsers send only this much while a page closes. */
const KEEPALIVE_LIMIT = 20_000;
/** Loading that takes longer than this is shown, and can be cancelled. */
const SHOW_LOADING = 300;
const PING_INTERVAL = 60_000;
/** How often arriving rows are drawn. */
const DRAW_INTERVAL = 50;

/** What the grid on screen can do, for buttons and commands outside it. */
export interface GridTools {
  goToEnd: () => Promise<void>;
  addRow: () => void;
  deleteRows: () => void;
  setNull: () => void;
  undo: () => void;
  copy: () => void;
  view: () => void;
  sort: (descending: boolean) => void;
  copyRow: () => void;
  focus: () => void;
  /** Moves so that this row is the first in view. */
  goTo: (row: number) => void;
}

export type FilterOp =
  | "contains" | "startsWith" | "equals" | "notEquals" | "less" | "atMost" | "greater" | "atLeast" | "isNull" | "isNotNull";

/** How a query's result is sorted and filtered. Columns are given by position, because names can repeat. */
export interface Refinement {
  sort: { column: number; descending: boolean }[];
  filters: { column: number; op: FilterOp; value: string | null }[];
}

/** What a tab shows when it holds neither SQL nor an object. */
export type View =
  | { kind: "history" }
  | { kind: "statistics"; sql?: string }
  | { kind: "diagram"; schema: string }
  /** `object` is the table, once one is chosen. `file` was dropped on it. */
  | { kind: "import"; schema: string; object?: CatalogObject; file?: File };

/** What the rest of the page needs to know about an import, whose code is loaded only when one is opened. */
export interface Importing {
  /** Whether the file is being sent or written. */
  readonly busy: boolean;
  /** The name of the table. */
  readonly into: string;
  /** Takes a file that was dropped. False while it is busy with another one. */
  take(file: File): boolean;
  cancel(): Promise<void>;
  /** Asks before `action` stops it. */
  mayLeave(action: string): Promise<boolean>;
  /** Undoes what is not saved. `closing` when the page goes away, which cannot wait for an answer. */
  leave(closing?: boolean): Promise<void>;
}

/** Where the grid was when its tab was left. */
export interface Place {
  first: number;
  cursor: { row: number; column: number };
}

/** One statement's rows. */
export class Result {
  readonly key = crypto.randomUUID();
  columns = $state.raw<Column[]>([]);
  /** The rows the run sent. Later pages come from `pages`. */
  rows = $state.raw<Cell[][]>([]);
  resultId = $state<number>();
  end = $state<End>();
  /** All rows, once Postgres has reported the end. */
  total = $state<number>();
  ms = $state(0);
  /** Set once Postgres has closed the result. Rows already loaded stay. */
  expired = $state(false);
  /** Whether Postgres still holds the result. */
  private open = $state(false);
  /** How many rows are known to exist. */
  known = $state(0);
  /** Changes when rows arrive. */
  version = $state(0);
  /** Set by the grid that shows this result. */
  grid = $state.raw<GridTools>();
  place?: Place;
  /** The width of each column, once the grid has measured them. */
  widths = $state<number[]>([]);
  /** The most rows the run allowed, if it set a limit. */
  limit = $state<number>();
  refinement = $state.raw<Refinement>({ sort: [], filters: [] });
  /** Why the last attempt to sort or filter failed. */
  problem = $state<string | null>(null);
  /** The row at the top of the grid, for the page number. */
  top = $state(0);
  /** How many rows fit in the grid. */
  shown = $state(0);
  readonly pages: PageCache;
  /** Called when the run has sent all it will send of this result. */
  settle = () => {};
  readonly settled = new Promise<void>((resolve) => (this.settle = resolve));

  constructor(
    readonly sql: string,
    tab: Tab,
  ) {
    this.pages = new PageCache((offset) => tab.waitFor(this.load(tab, offset)));
    this.pages.onChange = () => this.version++;
    this.pages.onError = (e) => {
      if (!(e instanceof ApiFail && e.code === "expired")) app.notice = errorText(e);
    };
  }

  /** Whether the limit cut the result short, as far as is known. */
  get limited() {
    return this.limit !== undefined && this.total === this.limit;
  }

  /** Whether later pages exist beyond the rows the run sent. */
  get canPage() {
    return this.resultId !== undefined && this.end === "more";
  }

  /** Whether shortened values can be read in full. While the run goes on, the server makes this wait. */
  get canOpenCells() {
    return this.resultId !== undefined && !this.expired && (this.open || this.end === undefined);
  }

  row(index: number): Cell[] | undefined {
    return this.canPage ? this.pages.row(index) : this.rows[index];
  }

  /** Every row the browser holds, in order. */
  held(): Cell[][] {
    if (!this.canPage) return this.rows;
    const rows: Cell[][] = [];
    for (let i = 0; this.pages.row(i); i++) rows.push(this.pages.row(i)!);
    return rows;
  }

  /** Shows rows while the statement is still running. */
  draw(rows: Cell[][]) {
    this.rows = rows;
    this.known = rows.length;
    this.version++;
  }

  finish(rows: Cell[][], end: End, total: number, ms: number, open: boolean) {
    this.open = open;
    this.draw(rows);
    this.ms = ms;
    if (end === "all") this.total = total;
    if (end === "more") this.pages.put(0, rows);
    this.end = end;
    this.settle();
  }

  private async load(tab: Tab, offset: number): Promise<Cell[][]> {
    if (this.expired) throw new ApiFail(422, "expired", "This result is closed.");
    const rows: Cell[][] = [];
    const reply = await request("GET", `/tabs/${tab.id}/results/${this.resultId}/rows?offset=${offset}`);
    for await (const event of readEvents(reply)) {
      if (Array.isArray(event)) rows.push(event);
      else if (event.type === "tx") tab.tx = event.state;
      else if (event.type === "failed") {
        this.expired = true;
        const { kind, message } = event.error;
        throw new ApiFail(422, kind === "expired" ? "expired" : "postgres", message, event.error);
      }
    }
    if (rows.length) this.known = Math.max(this.known, offset + rows.length);
    if (rows.length < PAGE && (rows.length || offset === this.known)) this.total = offset + rows.length;
    return rows;
  }

  /** Finds the number of rows, which makes Postgres run the query to its end. */
  async count(tab: Tab) {
    if (!this.canPage) return;
    try {
      const path = `/tabs/${tab.id}/results/${this.resultId}/count`;
      const { count } = await tab.waitFor(api<{ count: number }>("GET", path));
      this.total = this.known = count;
    } catch (e) {
      if (e instanceof ApiFail && e.pg) this.expired = true;
      throw e;
    }
  }
}

export interface Message {
  kind: "info" | "notice" | "error";
  text: string;
  error?: PgFail;
}

export type Pane = "result" | "messages" | "plan";

export class Tab {
  readonly id: string;
  connectionId: string;
  title = $state("");
  sql = $state.raw("");
  /** Changes when the text was replaced from outside the editor. */
  replaced = $state(0);
  revision: number;
  tx = $state<Tx>("auto");
  running = $state(false);
  /** Whether the last run was stopped by the user. */
  cancelled = $state(false);
  exporting = $state(false);
  /** Whether more of a result is taking a while to load. */
  loading = $state(false);
  private waiting = 0;
  results = $state<Result[]>([]);
  shown = $state<Result>();
  pane = $state<Pane>("result");
  messages = $state<Message[]>([]);
  plan = $state.raw<{ text: string; analyzed: boolean; sql: string } | null>(null);
  failure = $state<Message | null>(null);
  /** UTF-16 offset of the error in the editor. */
  errorAt = $state<number | null>(null);
  ms = $state<number>();
  /** Set when the tab shows an object from the schema tree instead of an editor. */
  readonly object?: CatalogObject;
  /** Set when that object has rows. */
  readonly table?: Table;
  readonly view?: View;
  importing = $state.raw<Importing>();
  /** Whether a statement changed the schema in a way others cannot see before COMMIT. */
  private schemaChanged = false;

  private timer: ReturnType<typeof setTimeout> | undefined;
  private saving: Promise<void> | null = null;
  private dirty = false;
  /** When the oldest unsaved change was made. */
  private dirtySince = 0;
  private saveFailed = false;

  constructor(saved: { id: string; connectionId: string; title: string; sql: string; revision: number; tx?: Tx; object?: CatalogObject; view?: View }) {
    this.id = saved.id;
    this.connectionId = saved.connectionId;
    this.title = saved.title;
    this.sql = saved.sql;
    this.revision = saved.revision;
    this.tx = saved.tx ?? "auto";
    this.object = saved.object;
    this.view = saved.view;
    if (saved.object && hasRows(saved.object)) this.table = new Table(() => this, saved.object);
  }

  edit(sql: string) {
    this.sql = sql;
    this.errorAt = null;
    if (!this.dirty) this.dirtySince = Date.now();
    this.dirty = true;
    this.saveIn(Math.max(0, Math.min(SAVE_DELAY, this.dirtySince + SAVE_WITHIN - Date.now())));
  }

  private saveIn(delay: number) {
    clearTimeout(this.timer);
    this.timer = setTimeout(async () => {
      try {
        await this.save();
      } catch (e) {
        // Say it once, and keep trying. While logged out, the next login saves.
        if (!this.saveFailed) report(Promise.reject(e));
        this.saveFailed = true;
        if (app.loggedIn) this.saveIn(RETRY_DELAY);
      }
    }, delay);
  }

  /** Whether closing the page now could lose text. */
  get atRisk() {
    return this.dirty && (this.saveFailed || this.saving !== null || this.sql.length >= KEEPALIVE_LIMIT);
  }

  /** Takes over what the server has saved, unless there is unsaved text here. */
  refresh(saved: { title: string; sql: string; revision: number; tx?: Tx }) {
    this.tx = saved.tx ?? "auto";
    if (this.dirty || this.revision === saved.revision) return;
    this.title = saved.title;
    this.sql = saved.sql;
    this.revision = saved.revision;
    this.replaced++;
  }

  /** Whether the tab holds SQL. Other tabs exist only in the browser. */
  get isEditor() {
    return !this.object && !this.view;
  }

  /** Whether something goes on here that the user can stop. */
  get canStop() {
    return this.running || this.exporting || this.loading || !!this.importing?.busy;
  }

  /** Whether the server does not have the tab as it is here. */
  get unsaved() {
    return this.dirty || !this.isEditor;
  }

  rename(title: string) {
    this.title = title;
    this.edit(this.sql);
  }

  /** Stops saving, before the tab is deleted. */
  async stopSaving() {
    clearTimeout(this.timer);
    this.dirty = false;
    await this.saving?.catch(() => {});
    this.dirty = false;
  }

  /** Saves unsaved text, after any save already on its way. */
  async save(leaving = false): Promise<void> {
    clearTimeout(this.timer);
    if (this.saving && !leaving) await this.saving.catch(() => {});
    if (!this.dirty) return;
    this.dirty = false;
    const work = this.send(leaving);
    this.saving = work.finally(() => (this.saving = null));
    try {
      await this.saving;
      this.saveFailed = false;
    } catch (e) {
      this.dirty = true;
      throw e;
    }
  }

  private async send(keepalive: boolean) {
    const { connectionId, title, sql, revision } = this;
    const position = tabs.list.filter((tab) => tab.isEditor).indexOf(this);
    try {
      const body = { connectionId, title, sql, position, revision };
      const options = { keepalive: keepalive && sql.length < KEEPALIVE_LIMIT };
      const reply = await request("PUT", `/tabs/${this.id}`, body, options);
      this.revision = (await reply.json()).revision;
    } catch (e) {
      if (!(e instanceof ApiFail && e.status === 409)) throw e;
      const { current } = e.body as { current: { sql: string; revision: number } };
      const mine = this.sql;
      this.revision = current.revision;
      this.sql = current.sql;
      this.replaced++;
      this.dirty = false;
      if (mine === current.sql) return;
      tabs.add(new Tab({ id: crypto.randomUUID(), connectionId, title: `${title} (copy)`, sql: mine, revision: 0 }));
      app.notice = `${title} was changed in another window. Your version is in ${title} (copy).`;
    }
  }

  /** Runs `script`. `base` is where it starts in the editor, or null when it did not come from there. */
  async run(script: string, base: number | null = null, options = runOptions()) {
    if (this.running || !script.trim()) return;
    await this.execute("run", { script, options }, base === null ? null : { sql: script, base });
  }

  /** Loads a table's rows. */
  async browse(table: { schema: string; table: string; filter: string | null; sort: Table["sort"] }) {
    if (!this.running) await this.execute("table", table, null);
  }

  /** Marks where a statement is wrong, unless the text there was changed since it was sent. */
  private markError(error: PgFail, sql: string, base: number) {
    if (error.position !== null && this.sql.startsWith(sql, base)) this.errorAt = base + error.position;
  }

  private async execute(action: "run" | "table", body: object, sent: { sql: string; base: number } | null) {
    if (tabs.active === this && this.isEditor && !layout.results) setLayout({ results: true });
    this.running = true;
    this.cancelled = false;
    this.results = [];
    this.shown = undefined;
    this.plan = null;
    this.messages = [];
    this.failure = null;
    this.errorAt = null;
    this.ms = undefined;
    let sql = "";
    let result: Result | undefined;
    let rows: Cell[][] = [];
    let drawn = 0;
    let elapsed = 0;
    const fail = (error: PgFail) => {
      const text = this.explained(error);
      this.failure = { kind: "error", text, error };
      this.messages.push(this.failure);
      if (sent) this.markError(error, sent.sql, sent.base);
      this.pane = "messages";
    };
    try {
      const reply = await request("POST", `/tabs/${this.id}/${action}`, { connectionId: this.connectionId, ...body });
      for await (const event of readEvents(reply)) {
        if (Array.isArray(event)) {
          rows.push(event);
          if (result && performance.now() - drawn > DRAW_INTERVAL) {
            result.draw(rows.slice());
            drawn = performance.now();
          }
          continue;
        }
        switch (event.type) {
          case "table":
            if (this.table) {
              const { editable, reason, meta } = event;
              Object.assign(this.table, { editable, reason, meta });
            }
            break;
          case "statement":
            sql = event.sql;
            this.schemaChanged ||= event.ddl;
            result = undefined;
            rows = [];
            break;
          case "columns":
            this.results.push(new Result(sql, this));
            result = this.results.at(-1)!;
            // An editable table's last column holds the version of each row, which is not shown.
            result.columns = this.table?.editable ? event.columns.slice(0, -1) : event.columns;
            result.resultId = event.resultId;
            result.limit = event.limit;
            this.shown = result;
            this.pane = "result";
            drawn = 0;
            break;
          case "done": {
            elapsed += event.ms;
            result?.finish(rows, event.end, event.rows, event.ms, event.open);
            this.messages.push({ kind: "info", text: summary(sql, event.rows, event.ms, event.end, !!result) });
            break;
          }
          case "notice":
            this.messages.push({ kind: "notice", text: `${event.severity}: ${event.message}` });
            break;
          case "failed":
            result?.draw(rows);
            fail(event.error);
            this.cancelled = event.error.kind === "cancelled";
            this.ms = elapsed + event.ms;
            break;
          case "tx":
            this.tx = event.state;
        }
      }
      if (!this.failure) this.ms = elapsed;
      if (!this.results.length) this.pane = "messages";
    } catch (e) {
      const unknown: PgFail = {
        kind: "rejected", message: errorText(e), detail: null, hint: null, sqlstate: null, position: null,
      };
      fail((e instanceof ApiFail && e.pg) || unknown);
    } finally {
      this.running = false;
      for (const result of this.results) result.settle();
      if (this.schemaChanged && this.tx === "auto") {
        this.schemaChanged = false;
        if (this.connectionId === app.connectionId) void catalog.refresh();
      }
      if (action === "run") history.changed();
    }
  }

  /** An error's text. A lost connection takes an open transaction with it. */
  private explained(error: PgFail): string {
    if (error.kind !== "connection" || this.tx === "auto") return error.message;
    this.tx = "auto";
    return `${error.message} The open transaction was lost.`;
  }

  /** Runs a result's query again, sorted and filtered. When that fails, the rows stay as they were. */
  async refine(old: Result, how: Refinement) {
    if (this.running) return;
    this.running = true;
    this.cancelled = false;
    old.problem = null;
    const rows: Cell[][] = [];
    const fresh = new Result(old.sql, this);
    fresh.refinement = how;
    fresh.widths = [...old.widths];
    try {
      const body = { connectionId: this.connectionId, statement: old.sql, ...how, options: runOptions() };
      const reply = await request("POST", `/tabs/${this.id}/refine`, body);
      for await (const event of readEvents(reply)) {
        if (Array.isArray(event)) rows.push(event);
        else if (event.type === "columns") {
          Object.assign(fresh, { columns: event.columns, resultId: event.resultId, limit: event.limit });
        } else if (event.type === "done") {
          fresh.finish(rows, event.end, event.rows, event.ms, event.open);
          this.results[this.results.indexOf(old)] = fresh;
          this.shown = fresh;
          this.ms = event.ms;
        } else if (event.type === "failed") {
          this.cancelled = event.error.kind === "cancelled";
          old.problem = this.explained(event.error);
        } else if (event.type === "tx") this.tx = event.state;
      }
    } catch (e) {
      old.problem = e instanceof ApiFail && e.pg ? this.explained(e.pg) : errorText(e);
    } finally {
      this.running = false;
    }
  }

  /** Shows the plan of one statement. `base` is where it starts in the editor. */
  async explain(statement: string, base: number, analyze: boolean) {
    if (this.running) return;
    if (!layout.results) setLayout({ results: true });
    this.running = true;
    this.cancelled = false;
    this.failure = null;
    this.errorAt = null;
    this.messages = [];
    try {
      const body = { connectionId: this.connectionId, statement, analyze, options: runOptions() };
      const { plan } = await api<{ plan: string }>("POST", `/tabs/${this.id}/explain`, body);
      this.plan = { text: plan, analyzed: analyze, sql: statement };
      this.pane = "plan";
    } catch (e) {
      const error = e instanceof ApiFail ? e.pg : null;
      this.failure = { kind: "error", text: error ? this.explained(error) : errorText(e), error: error ?? undefined };
      this.messages.push(this.failure);
      if (error) this.markError(error, statement, base);
      this.pane = "messages";
    } finally {
      this.running = false;
    }
  }

  /** Saves the result on screen as a file. */
  async export(format: Format) {
    const result = this.shown;
    if (!result || this.running || this.exporting) return;
    const name = this.object?.name ?? this.title;
    if (!result.canOpenCells) {
      const missing = incomplete(result);
      if (missing && !(await ask({ title: "Export an incomplete result?", text: missing, confirm: "Export anyway" }))) return;
      const rows = result.held().map((row) => row.slice(0, result.columns.length));
      const file = await request("POST", "/export", { format, name, columns: result.columns, rows });
      return saveBlob(await file.blob(), `${name}.${format}`);
    }
    const key = crypto.randomUUID();
    this.exporting = true;
    try {
      saveLink(`/api/tabs/${this.id}/results/${result.resultId}/export?${new URLSearchParams({ format, name, key })}`);
      const end = await api<{ rows: number; error: string | null } | null>("GET", `/tabs/${this.id}/exports/${key}`);
      if (end?.error) app.notice = `The export is incomplete: ${end.error}`;
    } finally {
      this.exporting = false;
    }
  }

  async cancel() {
    if (this.importing?.busy) return this.importing.cancel();
    if (this.exporting) await api("POST", `/tabs/${this.id}/cancel`);
    // A request that arrives before the statement starts has no effect, so repeat it.
    while (this.running || this.waiting) {
      await api("POST", `/tabs/${this.id}/cancel`);
      for (let i = 0; i < 20 && (this.running || this.waiting); i++) await new Promise((resolve) => setTimeout(resolve, 10));
    }
  }

  /** Counts `work` as loading, which can be cancelled. */
  async waitFor<T>(work: Promise<T>): Promise<T> {
    this.waiting++;
    const timer = setTimeout(() => (this.loading = true), SHOW_LOADING);
    try {
      return await work;
    } finally {
      clearTimeout(timer);
      if (!--this.waiting) this.loading = false;
    }
  }

  async reconnect() {
    await api("POST", `/tabs/${this.id}/connect`, { connectionId: this.connectionId });
    this.failure = null;
    this.messages = [{ kind: "info", text: "Connected." }];
    await this.table?.load();
  }
}

/** Commands that count rows without returning any. */
const COUNTED = /^(insert|update|delete|merge|with|select|move|refresh)\b/i;

function summary(sql: string, rows: number, ms: number, end: End, hasResult: boolean): string {
  const text = sql.replace(/^(\s|--.*\n|\/\*[^]*?\*\/|\()+/, "");
  if (!hasResult && !COUNTED.test(text)) {
    const [command] = text.match(/^(create|alter|drop|comment|set|reset)\s+\w+|^\w+/i) ?? ["Done"];
    return `${command.replace(/\s+/g, " ").toUpperCase()} · ${ms} ms`;
  }
  const command = text.match(/^\w+/)?.[0].toUpperCase() ?? "Done";
  const count = `${rows.toLocaleString("en")}${end === "more" || end === "firstPage" ? "+" : ""}`;
  return `${command}: ${count} ${rows === 1 && end === "all" ? "row" : "rows"} · ${ms} ms`;
}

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
    const saved = await api<ConstructorParameters<typeof Tab>[0][]>("GET", "/tabs");
    // After logging in again, tabs may hold text that never reached the server.
    const open = new Map(this.list.map((tab) => [tab.id, tab]));
    const merged = saved.map((tab) => {
      const known = open.get(tab.id);
      open.delete(tab.id);
      known?.refresh(tab);
      return known ?? new Tab(tab);
    });
    this.list = [...merged, ...[...open.values()].filter((tab) => tab.unsaved)];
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
      new Tab({ id: crypto.randomUUID(), connectionId: app.connectionId!, title: object.name, sql: "", revision: 0, object }),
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
        id: crypto.randomUUID(), connectionId: app.connectionId!, sql: "", revision: 0, view,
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
        id: crypto.randomUUID(), connectionId: app.connectionId!, sql: "", revision: 0,
        view: { kind: "import", schema, object, file }, title: object ? `Import into ${object.name}` : "Import",
      }),
    );
  }

  open(sql = "", title = this.freeTitle()) {
    return this.add(new Tab({ id: crypto.randomUUID(), connectionId: app.connectionId!, title, sql, revision: 0 }));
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
    if (tab.running || tab.tx !== "auto") {
      const sure = await ask({
        title: `Close ${tab.title}?`,
        text: tab.running
          ? "Its query is still running. Closing the tab stops it and rolls back any open transaction."
          : "It has an open transaction. Closing the tab will roll back its changes.",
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
    await tab.stopSaving();
    await api("DELETE", `/tabs/${tab.id}`);
  }

  reopen() {
    const tab = this.closed.pop();
    if (tab) this.add(new Tab({ id: crypto.randomUUID(), connectionId: tab.connectionId, title: tab.title, sql: tab.sql, revision: 0 }));
  }

  /** Drops the tabs of a deleted connection. */
  forget(connectionId: string) {
    for (const tab of this.list) {
      if (tab.connectionId !== connectionId) continue;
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

export type Risk = "drop" | "truncate" | "delete" | "update";

/** Where each statement of a script is, and what it could destroy. */
export const split = (script: string) =>
  api<{ start: number; end: number; risk?: Risk }[]>("POST", "/split", { script });

/** The statement at `cursor`, or the nearest one before it. */
export async function statementAt(script: string, cursor: number) {
  const ranges = await split(script);
  return ranges.findLast((range) => range.start <= cursor) ?? ranges[0];
}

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
  // Text is saved while the page closes, if it can be. Changes to rows are not.
  if (tabs.list.some((tab) => tab.table?.count || tab.atRisk || tab.importing?.busy)) event.preventDefault();
});
addEventListener("visibilitychange", () => {
  if (document.visibilityState === "hidden") tabs.saveAll();
});

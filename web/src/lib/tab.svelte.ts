import {
  api, ApiFail, errorText, readEvents, request,
  type Cell, type End, type PgFail, type Tx,
} from "./api";
import { app, report } from "./app.svelte";
import { catalog, type CatalogObject } from "./catalog.svelte";
import { history } from "./history.svelte";
import { newId } from "./ids";
import { layout, setLayout } from "./layout.svelte";
import { runOptions } from "./preferences.svelte";
import { Result, type Refinement } from "./result.svelte";
import { hasRows, Table } from "./table.svelte";
import { tabs } from "./tabs.svelte";

const SAVE_DELAY = 500;
/** The longest that steady typing can put off a save. */
const SAVE_WITHIN = 2_000;
const RETRY_DELAY = 3_000;
/** Browsers send only this much while a page closes. */
const KEEPALIVE_LIMIT = 20_000;
/** Loading that takes longer than this is shown, and can be cancelled. */
const SHOW_LOADING = 300;
/** How long whoever leaves waits for a server that does not answer. */
export const PATIENCE = 5_000;
/** How often arriving rows are drawn. */
const DRAW_INTERVAL = 50;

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
  /** The part of leaving that the server is needed for. The screen can still be used afterwards. */
  stop(): Promise<void>;
  /** The other part. */
  end(): void;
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
  /** Whether the user has closed it. */
  closed = false;
  /** Set while the server checks an export whose download would follow. */
  stopExport?: () => void;
  /** Whether more of a result is taking a while to load. */
  loading = $state(false);
  private waiting = 0;
  /** Each ends something that waits only in the browser. */
  private readonly stops = new Set<(why: string) => void>();
  /** Settles when changes that are to be stopped have ended, or after a while. */
  private stopping?: Promise<void>;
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

  /**
   * Takes over what the server has saved, unless there is unsaved text here. `settled` says that there was none
   * when the server was asked. Otherwise, its answer can be older than what is here.
   */
  refresh(saved: { title: string; sql: string; revision: number; tx?: Tx }, settled: boolean) {
    this.tx = saved.tx ?? "auto";
    if (!settled || this.unsaved || this.revision === saved.revision) return;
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
    // What ends in the browser harms nothing, so it can be stopped before it is shown.
    return this.running || this.exporting || this.loading || this.stops.size > 0 || !!this.table?.applying || !!this.importing?.busy;
  }

  /** Whether the server may not have the tab as it is here. */
  get unsaved() {
    return this.dirty || this.saving !== null || !this.isEditor;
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
      tabs.add(new Tab({ id: newId(), connectionId, title: `${title} (copy)`, sql: mine, revision: 0 }));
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
    /** Set while rows wait to be drawn. The next row can take long, so it is not waited for. */
    let late: ReturnType<typeof setTimeout> | undefined;
    const draw = () => {
      clearTimeout(late);
      late = undefined;
      result?.draw(rows.slice());
      drawn = performance.now();
    };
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
          if (performance.now() - drawn > DRAW_INTERVAL) draw();
          else late ??= setTimeout(draw, DRAW_INTERVAL);
          continue;
        }
        switch (event.type) {
          case "table":
            this.table?.describe(event);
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
            result.styles = event.styles;
            result.resultId = event.resultId;
            result.limit = event.limit;
            this.shown = result;
            this.pane = "result";
            drawn = 0;
            break;
          case "done": {
            clearTimeout(late);
            late = undefined;
            elapsed += event.ms;
            result?.finish(rows, event.end, event.rows, event.ms, event.open);
            this.messages.push({ kind: "info", text: summary(sql, event.rows, event.ms, event.end, !!result) });
            break;
          }
          case "notice":
            this.messages.push({ kind: "notice", text: `${event.severity}: ${event.message}` });
            break;
          case "failed":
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
      if (late) draw();
      this.running = false;
      for (const result of this.results) {
        if (!result.end) result.broken = this.endedEarly();
        result.settle();
      }
      if (this.schemaChanged && this.tx === "auto") {
        this.schemaChanged = false;
        if (this.connectionId === app.connectionId) void catalog.refresh();
      }
      if (action === "run") history.changed();
    }
  }

  /** Why a result of the last run has only some of its rows. */
  private endedEarly(): string {
    const text = this.cancelled ? undefined : this.failure?.text;
    const ended = this.cancelled ? "was stopped" : text ? "failed" : "ended";
    return `The query ${ended} before all of its rows were here${text ? `: ${text}` : ""}`.replace(/[^.!?]$/, "$&.");
  }

  /** An error's text. A lost connection takes an open transaction with it. */
  private explained(error: PgFail): string {
    if (!["connection", "sshKey"].includes(error.kind) || this.tx === "auto") return error.message;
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
          Object.assign(fresh, { columns: event.columns, styles: event.styles, resultId: event.resultId, limit: event.limit });
        } else if (event.type === "done") {
          fresh.finish(rows, event.end, event.rows, event.ms, event.open);
        } else if (event.type === "failed") {
          this.cancelled = event.error.kind === "cancelled";
          old.problem = this.explained(event.error);
        } else if (event.type === "tx") this.tx = event.state;
      }
      if (fresh.end) {
        this.results[this.results.indexOf(old)] = fresh;
        this.shown = fresh;
        this.ms = fresh.ms;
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

  async cancel() {
    if (this.importing?.busy) return this.importing.cancel();
    // Stopping rows on their way closes their result, so that is only for what the user can see.
    const onServer = this.running || this.loading;
    this.stopWaiting("it was stopped");
    if (this.exporting) {
      this.stopExport?.();
      await api("POST", `/tabs/${this.id}/cancel`);
    }
    const { table } = this;
    if (table?.applying) {
      table.stop();
      await this.askToStop(() => table.applying);
    } else if (onServer) await this.askToStop(() => this.running || this.waiting > 0);
  }

  /**
   * Asks the server to stop for as long as something goes on. A request that arrives before that has begun has
   * no effect. One that fails ends this, unless nobody would hear of it.
   */
  private async askToStop(goesOn: () => boolean, unheard = false) {
    while (goesOn()) {
      await api("POST", `/tabs/${this.id}/cancel`).catch((e) => {
        if (!unheard) throw e;
      });
      for (let i = 0; i < 20 && goesOn(); i++) await soon();
    }
  }

  /** Ends the work that can be stopped in the browser, and tells it why. */
  private stopWaiting(why: string) {
    for (const stop of this.stops) stop(why);
  }

  /**
   * Ends what waits for this tab, which is closed. What still arrives for its results does not matter.
   * Without a session, the server would open a new one for changes that it has yet to apply, so they are waited for.
   */
  async leave() {
    this.end();
    await this.stopApplying();
  }

  /** Ends what waits only in the browser. */
  end() {
    this.closed = true;
    this.stopExport?.();
    this.stopWaiting("the tab was closed");
    for (const result of this.results) result.pages.clear();
  }

  /**
   * Stops changes that are being applied, and waits for their end, but not for long. After that it goes on asking:
   * they may be on their way still, and would be applied once they arrive.
   */
  async stopApplying() {
    const { table } = this;
    if (!table?.applying) return;
    table.stop(false);
    if (!this.stopping) {
      const late = new Promise<void>((done) => setTimeout(done, PATIENCE));
      this.stopping = Promise.race([table.ended, late]);
      void table.ended.then(() => (this.stopping = undefined));
      void this.askToStop(() => table.applying, true);
    }
    await this.stopping;
  }

  /** Counts `work` as loading, which can be cancelled: by `stop`, or else by stopping the server. */
  async waitFor<T>(work: Promise<T>, stop?: (why: string) => void): Promise<T> {
    if (stop) this.stops.add(stop);
    else this.waiting++;
    const timer = setTimeout(() => (this.loading = true), SHOW_LOADING);
    try {
      return await work;
    } finally {
      clearTimeout(timer);
      if (stop) this.stops.delete(stop);
      else this.waiting--;
      if (!this.waiting && !this.stops.size) this.loading = false;
    }
  }

  async reconnect() {
    await api("POST", `/tabs/${this.id}/connect`, { connectionId: this.connectionId });
    this.failure = null;
    this.messages = [{ kind: "info", text: "Connected." }];
    await this.table?.load();
  }
}

const soon = () => new Promise<void>((resolve) => setTimeout(resolve, 10));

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

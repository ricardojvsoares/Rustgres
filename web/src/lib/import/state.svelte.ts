import { untrack } from "svelte";
import { api, ApiFail, errorText, request, wordless, type Cell, type Connection } from "../api";
import { app, ask, report } from "../app.svelte";
import type { CatalogObject } from "../catalog.svelte";
import type { Importing, Tab, View } from "../tab.svelte";
import { tabs } from "../tabs.svelte";
import { guessEncoding, guessFormat, markedEncoding, parts, start, Unreadable, type Encoding, type FileType } from "./decode";
import { choose, inOrder, leftOver, match, type Chosen, type TargetColumn } from "./match";
import { Transfer, type End, type Now, type Outcome, type Problem } from "./transfer";
import { sideEffects, type Affected, type Existing } from "./words";

/** How much of a file a preview reads: more and more until there are enough rows. */
const STARTS = [256 * 1024, 2 * 1024 * 1024, 8 * 1024 * 1024];
const ROWS = 100;
/** The most bytes that the server takes as JSON in one request. */
const MOST = 16 * 1024 * 1024;
/** The most warnings that the server gives for one preview. */
const MOST_WARNINGS = 10_000;
/** While a text is typed. */
const TYPING = 150;
/** The longest that leaving waits for the server. */
const LEAVE_WITHIN = 5_000;

export interface Csv {
  delimiter: string;
  quote: string | null;
  /** `null` when a quote is escaped by doubling it. */
  escape: string | null;
  header: boolean;
  nullText: string;
}

export interface Warning {
  row: number;
  column: string;
  kind: "invalid" | "changed";
  message: string;
}

/** Something in the preview that would not arrive as it is. */
export type Misfit = Problem & Pick<Warning, "kind">;

interface Answer {
  columns: { name: string; kind: string }[];
  rows: { row: number; line: number; values: Cell[] | null; error: string | null }[];
  broken: { line: number; message: string } | null;
  delimiter: string | null;
  warnings: Warning[];
  /** Why there are no warnings, or not all of them. */
  reason: string | null;
}

interface Target {
  columns: TargetColumn[];
  keys: { name: string; primary: boolean; columns: string[] }[];
  reason: string | null;
}

/** What happens to the rows that are there, as the server wants to hear it. */
type Strategy = { rows: "keep" | "replace" } | { rows: "match"; key: string[]; update: boolean };

/** Which part of the screen is shown. */
export type Step =
  | { name: "choose" }
  /** The rest is missing until the server has answered. `affects` are the other tables that change. */
  | { name: "review"; id?: string; sql?: string; affects?: Affected[] }
  | { name: "run"; now: Now; cancelling: boolean }
  | { name: "end"; end: End };

type ImportView = Extract<View, { kind: "import" }>;

/** The part of a name after its last dot. Files with the same one are likely to be read alike. */
const ending = (file: File) => /\.\w+$/.exec(file.name)?.[0].toLowerCase();

/** One import screen: what was chosen, what the server made of it, and how the import goes. */
export class ImportState implements Importing {
  file = $state.raw<File>();
  encoding = $state<Encoding>("utf-8");
  type = $state<FileType>("csv");
  csv = $state.raw<Csv>({ delimiter: ",", quote: '"', escape: null, header: true, nullText: "" });
  /** What the user chose, so that no guess changes it any more. */
  private decided = new Set<"encoding" | "type" | "delimiter">();
  /** Whether the encoding was chosen while another file was open. */
  private chosenBefore = false;
  /** The ending of the last file. */
  private ending?: string;

  schema = $state("");
  object = $state.raw<CatalogObject>();
  /** Absent while they are read. */
  tables = $state.raw<CatalogObject[]>();
  private lists = 0;
  target = $state.raw<Target>();
  private targets = 0;
  /** The database that `object` is in. */
  private database: string;
  targetProblem = $state<string>();
  existing = $state<Existing>("keep");
  key = $state<string>();
  skipInvalid = $state(false);
  /** Where the columns go, for each table that was looked at. */
  private chosen = $state.raw<ReadonlyMap<number, Chosen>>(new Map());

  /** `target` and `strategy` are what the values were checked for. `read` is how much of the file was, unless it was all of it. */
  preview = $state.raw<Answer & { how: string; sent: ReadonlyMap<string, string>; target?: Target; strategy?: Strategy; read?: number }>();
  loading = $state(false);
  /** Why the file cannot be read. */
  problem = $state.raw<{ message: string; suggestion?: Encoding }>();
  private previews = 0;
  private stopPreview = new AbortController();
  private timer: ReturnType<typeof setTimeout> | undefined;
  private opened?: { how: string; text: string; read: number; last: boolean };
  /** Which of `STARTS` the preview needs. */
  private size = 0;

  step = $state.raw<Step>({ name: "choose" });
  /** Why the last review could not be prepared, or is no longer valid. */
  refused = $state.raw<unknown>();
  private transfer?: Transfer;
  /** The import that `transfer` sends. */
  private id?: string;
  private left = false;
  private stopWatching = () => {};

  /**
   * The state outlives the component that asks for it. What is derived would otherwise end with that
   * component, and keep its last value when the tab is shown again.
   */
  static open(tab: Tab, view: ImportView): ImportState {
    let state!: ImportState;
    const stop = $effect.root(() => void (state = new ImportState(tab, view)));
    state.stopWatching = stop;
    return state;
  }

  private constructor(
    private readonly tab: Tab,
    private readonly view: ImportView,
  ) {
    this.schema = view.schema;
    this.object = view.object;
    this.database = this.where;
    void this.loadTables();
    void this.loadTarget();
    if (view.file) this.setFile(view.file);
    let before: string | undefined;
    $effect(() => {
      const found = app.connections.find((connection) => connection.id === tab.connectionId);
      const settings = JSON.stringify({ ...found, name: "", color: "" });
      if (before !== undefined && before !== settings) untrack(() => this.connectionChanged());
      before = settings;
    });
  }

  // What is read

  private get path() {
    return `/connections/${this.tab.connectionId}`;
  }

  get format() {
    return this.type === "csv" ? { type: "csv", ...this.csv } : { type: this.type };
  }

  /** Everything that decides which values the file has. */
  private get how() {
    return JSON.stringify([this.encoding, this.format]);
  }

  setFile(file: File | undefined) {
    if (file) {
      if (this.ending !== ending(file)) this.decided.clear();
      this.ending = ending(file);
    }
    this.chosenBefore = true;
    this.file = file;
    this.opened = undefined;
    this.size = 0;
    this.preview = undefined;
    this.problem = undefined;
    this.refused = undefined;
    this.refresh();
  }

  setEncoding(encoding: Encoding) {
    this.decided.add("encoding");
    this.chosenBefore = false;
    this.encoding = encoding;
    this.refresh();
  }

  setType(type: FileType) {
    this.decided.add("type");
    this.type = type;
    this.refresh();
  }

  setCsv(change: Partial<Csv>, typing = false) {
    if (change.delimiter !== undefined) this.decided.add("delimiter");
    const csv = { ...this.csv, ...change };
    // Without quotes nothing is escaped, and the server refuses to pretend otherwise.
    this.csv = csv.quote === null ? { ...csv, escape: null } : csv;
    this.refresh(typing);
  }

  /** Shows the file as it would be read now. Only the newest answer counts. */
  refresh(typing = false) {
    const turn = ++this.previews;
    this.stopPreview.abort();
    this.stopPreview = new AbortController();
    clearTimeout(this.timer);
    this.loading = !!this.file;
    if (!this.file) return;
    this.timer = setTimeout(() => void this.read(this.file!, turn), typing ? TYPING : 0);
  }

  private async read(file: File, turn: number) {
    const current = () => turn === this.previews;
    try {
      if (!this.opened) await this.guess(file, current);
      let most = STARTS.length - 1;
      for (;;) {
        const how = this.how;
        const opened = await this.open(file, STARTS[this.size]!);
        if (!current()) return;
        if (!opened.text) throw new Unreadable("The file is empty, so there is nothing to import.");
        // The names are known only when the file was read in this way before.
        const sent = this.preview?.how === how ? this.mapping : new Map<string, string>();
        const { target, strategy } = this;
        const answer = await this.ask(opened, sent).catch((e) => {
          // A proxy may take less than the server.
          if (current() && this.size && e instanceof ApiFail && e.status === 413) return null;
          throw e;
        });
        if (!current()) return;
        if (!answer) {
          most = --this.size;
          continue;
        }
        if (answer.delimiter && answer.delimiter !== this.csv.delimiter && !this.decided.has("delimiter")) {
          this.csv = { ...this.csv, delimiter: answer.delimiter };
          continue;
        }
        if (answer.rows.length < ROWS && !opened.last && !answer.broken && this.size < most) {
          this.size++;
          continue;
        }
        this.preview = { ...answer, how, sent, target, strategy, read: opened.last ? undefined : opened.read };
        this.problem = undefined;
        // Once more with the names, for the warnings.
        if (JSON.stringify([...sent]) === JSON.stringify([...this.mapping])) break;
      }
    } catch (e) {
      if (!current()) return;
      this.preview = undefined;
      this.problem = { message: errorText(e), suggestion: e instanceof Unreadable ? e.suggestion : undefined };
    } finally {
      if (current()) this.loading = false;
    }
  }

  private async guess(file: File, current: () => boolean) {
    const bytes = await file.slice(0, 1024).arrayBuffer().catch(() => new ArrayBuffer());
    if (!current()) return;
    const marked = markedEncoding(new Uint8Array(bytes));
    // What was chosen for another file does not count against what this one says of itself.
    if (marked && this.chosenBefore) this.decided.delete("encoding");
    if (!this.decided.has("encoding")) this.encoding = marked ?? guessEncoding(new Uint8Array(bytes));
    if (!this.decided.has("type")) this.type = guessFormat(file.name, new TextDecoder(this.encoding).decode(bytes));
  }

  /** Reads the beginning of the file, unless that was done before. */
  private async open(file: File, size: number) {
    const how = `${this.encoding} ${size}`;
    if (this.opened?.how === how) return this.opened;
    const read = await start(file, this.encoding, size);
    return (this.opened = { how, ...read });
  }

  /** Returns null when the text is too long for one request. */
  private async ask({ text, last }: { text: string; last: boolean }, sent: ReadonlyMap<string, string>): Promise<Answer | null> {
    const { object, target } = this;
    const into = object && target && !this.reason && sent.size
      ? { schema: object.schema, table: object.name, columns: [...sent].map(([from, to]) => ({ from, to })), existing: this.strategy }
      : undefined;
    const body = { format: this.format, text, last, into };
    // As JSON, some characters take six bytes. The server may hang up on too many without a word.
    if (this.size && new Blob([JSON.stringify(body)]).size > MOST) return null;
    return api<Answer>("POST", `${this.path}/imports/preview`, body, { signal: this.stopPreview.signal });
  }

  /** Whether the names on screen are those of the file as it would be read now. */
  get isCurrent() {
    return !!this.preview && this.preview.how === this.how;
  }

  // Where it goes

  setSchema(schema: string) {
    this.schema = schema;
    this.setTable(undefined);
    void this.loadTables();
  }

  setTable(object: CatalogObject | undefined) {
    this.object = object;
    // Another menu may look for the screen of this table.
    this.view.schema = this.schema;
    this.view.object = object;
    this.tab.title = object ? `Import into ${object.name}` : "Import";
    this.existing = "keep";
    this.key = undefined;
    this.refused = undefined;
    void this.loadTarget();
  }

  private get connection() {
    return app.connections.find((connection) => connection.id === this.tab.connectionId);
  }

  private get where() {
    const { host, port, database } = this.connection ?? {};
    return JSON.stringify([host, port, database]);
  }

  /** Reads again what the database has. In another one, even a table of the same name is not the one that was chosen. */
  private reload() {
    if (this.database === this.where) void this.loadTarget();
    else {
      this.database = this.where;
      this.setTable(undefined);
    }
    void this.loadTables();
  }

  /** Only the newest list counts, and none is shown before it is there. */
  private async loadTables() {
    const { schema } = this;
    const turn = ++this.lists;
    this.tables = undefined;
    try {
      const all = await api<CatalogObject[]>("GET", `${this.path}/catalog/objects?${new URLSearchParams({ schema })}`);
      if (turn === this.lists) this.tables = all.filter((object) => object.kind === "table");
    } catch (e) {
      if (turn === this.lists) [this.tables, this.targetProblem] = [[], errorText(e)];
    }
  }

  private async loadTarget() {
    const { object } = this;
    const turn = ++this.targets;
    this.target = undefined;
    this.targetProblem = undefined;
    if (!object) return;
    try {
      const query = new URLSearchParams({ schema: object.schema, table: object.name });
      const target = await api<Target>("GET", `${this.path}/imports/target?${query}`);
      if (turn !== this.targets) return;
      this.target = target;
      const known = target.keys.some((key) => key.name === this.key);
      if (!known) this.key = (target.keys.find((key) => key.primary) ?? target.keys[0])?.name;
      if (!target.keys.length && this.matches) this.existing = "keep";
      this.refresh();
    } catch (e) {
      if (turn === this.targets) this.targetProblem = errorText(e);
    }
  }

  /** Why nothing can be imported into this table. */
  get reason(): string | null {
    return this.target?.reason ?? (this.connection?.readOnly ? "This connection is read-only." : null);
  }

  setExisting(existing: Existing) {
    this.existing = existing;
    this.refresh();
  }

  setKey(key: string) {
    this.key = key;
    this.refresh();
  }

  /** Whether rows with the same key are looked for. */
  get matches() {
    return this.existing === "update" || this.existing === "leave";
  }

  names = $derived(this.preview?.columns.map((column) => column.name) ?? []);
  mapping = $derived(match(this.names, this.target?.columns ?? [], this.choices));
  rest = $derived(leftOver(this.names, this.target?.columns ?? [], this.mapping));

  private get choices(): Chosen {
    return this.chosen.get(this.object?.oid ?? 0) ?? new Map();
  }

  private setChoices(choices: Chosen) {
    this.chosen = new Map(this.chosen).set(this.object?.oid ?? 0, choices);
    this.refresh();
  }

  send(from: string, to: string | null) {
    this.setChoices(choose(this.choices, this.mapping, from, to));
  }

  sendInOrder() {
    this.setChoices(inOrder(this.names, this.target!.columns));
  }

  /** The warnings that still belong to what is chosen. */
  warnings = $derived.by(() => {
    // Only when rows are updated, a JSON object has to name every column.
    const updates = (strategy?: Strategy) => strategy?.rows === "match" && strategy.update;
    if (this.preview?.target !== this.target || updates(this.preview?.strategy) !== updates(this.strategy)) return [];
    const sent = this.preview?.sent;
    return (this.preview?.warnings ?? []).filter(({ column }) => sent?.get(column) === this.mapping.get(column));
  });

  /** Why the values were not checked, or not all of them. */
  unchecked = $derived.by(() => {
    const { reason, target, strategy, sent, warnings } = this.preview ?? {};
    if (!reason || target !== this.target || JSON.stringify(strategy) !== JSON.stringify(this.strategy)) return null;
    // It may be about a column that was not chosen then.
    if (JSON.stringify([...sent!]) !== JSON.stringify([...this.mapping])) return null;
    // A column without a value is said by itself, and so is what the review was refused for.
    if (this.rest.required.length || (this.refused && errorText(this.refused) === reason)) return null;
    return warnings!.length ? reason : `Values were not checked: ${reason}`;
  });

  /** Whether the server left warnings out, so that nobody knows how many there are. */
  get isCut() {
    return !!this.preview?.reason && this.preview.warnings.length >= MOST_WARNINGS;
  }

  /** The rows that cannot be read, and the warnings, in the order of the file. */
  misfits = $derived.by((): Misfit[] => {
    const rows = this.preview?.rows ?? [];
    const lines = new Map(rows.map(({ row, line }) => [row, line]));
    const unread = rows.flatMap(({ row, line, error }) =>
      error === null ? [] : [{ row, line, column: null, kind: "invalid" as const, message: error }]);
    const warned = this.warnings.map((warning) => ({ ...warning, line: lines.get(warning.row) ?? 0 }));
    return [...unread, ...warned].sort((a, b) => a.row - b.row);
  });

  /** Columns of the key that nothing fills. */
  private missingKey = $derived.by(() => {
    if (!this.matches) return [];
    const filled = new Set(this.mapping.values());
    return this.keyColumns.filter((name) => !filled.has(name));
  });

  get keyColumns() {
    return this.target?.keys.find((key) => key.name === this.key)?.columns ?? [];
  }

  /** Why rows cannot be matched with these columns. */
  private get mismatch(): string | null {
    if (this.missingKey.length) return `Rows cannot be matched without ${this.missingKey.join(", ")}.`;
    if (this.existing === "update" && this.mapping.size === this.keyColumns.length) return "There is nothing to update besides the key.";
    return null;
  }

  /** Absent while it cannot work. The preview then speaks for adding rows. */
  private get strategy(): Strategy | undefined {
    if (this.existing === "keep" || this.existing === "replace") return { rows: this.existing };
    if (!this.keyColumns.length || this.mismatch) return undefined;
    return { rows: "match", key: this.keyColumns, update: this.existing === "update" };
  }

  /** What the import under review does to other tables. It is refused if it would do more by then. */
  get sideEffects() {
    return sideEffects((this.step.name === "review" && this.step.affects) || []);
  }

  /** What must be done before the import can be reviewed. */
  get blocked(): string | null {
    if (!this.file) return "Choose a file first.";
    if (this.object?.schema !== this.schema) return "Choose a table first.";
    if (this.reason || this.targetProblem || this.problem || (this.isCurrent && this.preview!.broken)) return "This cannot be imported.";
    if (!this.target || !this.isCurrent) return "Reading…";
    if (!this.mapping.size) return "Choose where at least one column goes.";
    const { required } = this.rest;
    if (required.length) return required.length === 1 ? `${required[0]} needs a value.` : `${required.length} columns need a value.`;
    return this.mismatch;
  }

  // The review

  /** Has the server prepare the import and write the SQL. */
  async review() {
    if (this.blocked) return;
    const { schema, name: table } = this.object!;
    const step: Step = { name: "review" };
    this.step = step;
    this.refused = undefined;
    try {
      const begun = await api<{ id: string; sql: string; affects: Affected[] }>("POST", `${this.path}/imports`, {
        schema, table, format: this.format, seen: this.names, existing: this.strategy, skipInvalid: this.skipInvalid,
        columns: [...this.mapping].map(([from, to]) => ({ from, to })),
      });
      await this.readConnection().catch((e) => {
        this.undo(begun.id).catch(() => {});
        throw e;
      });
      if (this.step === step && !this.left) this.step = { name: "review", ...begun };
      else this.undo(begun.id).catch(() => {});
    } catch (e) {
      if (this.step !== step) return;
      this.step = { name: "choose" };
      this.refused = e;
    }
  }

  /**
   * Another window may have changed the connection since it was read here, and the question names its
   * database. The server undoes an import whose connection changes after it has begun, so what is
   * read now is what the import goes by.
   */
  private async readConnection() {
    const { connectionId } = this.tab;
    const connections = await api<Connection[]>("GET", "/connections");
    const found = connections.find((connection) => connection.id === connectionId);
    if (JSON.stringify(found) === JSON.stringify(this.connection)) return;
    // `connectionChanged` then ends this review.
    app.connections = connections;
  }

  private async undo(id: string, keepalive = false) {
    const { status } = await request("DELETE", `/imports/${id}`, undefined, { keepalive });
    if (status !== 204) throw wordless(status);
  }

  /** Returns to the choices. What was prepared is undone, so another review is needed. */
  back() {
    if (this.step.name === "review" && this.step.id) this.undo(this.step.id).catch(() => {});
    if (this.step.name === "end") {
      // Deleting all rows is chosen for one import, and never by chance for the next.
      if (this.existing === "replace" && ["saved", "unknown"].includes(this.step.end.kind)) this.existing = "keep";
      // The table may be another one by now.
      this.reload();
    }
    this.step = { name: "choose" };
  }

  /** Returns to the choices for another file. */
  another() {
    this.back();
    this.setFile(undefined);
  }

  private connectionChanged() {
    // How an import ended is still said of the table it was for. The choices are read again after it.
    if (this.busy || this.step.name === "end") return;
    const reviewed = this.step.name === "review";
    if (reviewed) this.back();
    this.reload();
    if (reviewed) this.refused = new Error("The connection was changed, so the import has to be reviewed again.");
  }

  // The import

  get busy() {
    return this.step.name === "run";
  }

  async run() {
    if (this.step.name !== "review" || !this.step.id) return;
    const { step, file, object } = this;
    const { id, sql } = this.step;
    if (this.existing === "replace") {
      const { database, host, name } = this.connection!;
      const sure = await ask({
        title: `Replace all rows of ${object!.name}?`,
        text: `Every row that is in ${object!.schema}.${object!.name} now is deleted, and the rows of ${file!.name} take their place.${this.sideEffects && ` ${this.sideEffects}`} If anything goes wrong, the old rows stay. This is the database ${database} on ${host}, the connection ${name}.`,
        sql,
        confirm: "Replace all rows",
      });
      // The connection may have been changed behind the question.
      if (!sure || this.step !== step) return;
    }
    const calls = {
      part: async (number: number, text: string, signal: AbortSignal) => {
        const taken = await api<{ rows: number }>("PUT", `/imports/${id}/chunks/${number}`, text, { signal });
        if (typeof taken?.rows !== "number") throw wordless(200);
        return taken;
      },
      finish: async (count: number): Promise<Outcome> => {
        const outcome = await api<Outcome>("POST", `/imports/${id}/finish`, { parts: count });
        if (typeof outcome?.inserted !== "number") throw wordless(200);
        return outcome;
      },
      undo: () => this.undo(id),
    };
    this.transfer = new Transfer(calls, parts(file!, this.encoding), (now) => {
      if (this.step.name === "run") this.step = { ...this.step, now };
    });
    this.id = id;
    this.step = { name: "run", cancelling: false, now: { saving: false, read: 0, rows: 0, waiting: false, stuck: false } };
    const end = await this.transfer.run();
    this.step = { name: "end", end };
    if (end.kind === "saved" || end.kind === "unknown") this.outdate(end.kind);
  }

  /** Tells the tabs that show the table. Their staged changes are for the user to decide on. */
  private outdate(kind: "saved" | "unknown") {
    for (const { table, object, connectionId } of tabs.list) {
      if (table && connectionId === this.tab.connectionId && object!.oid === this.object!.oid) table.outdated = kind;
    }
  }

  retry() {
    this.transfer?.retry();
  }

  async cancel() {
    if (this.step.name !== "run") return;
    this.step = { ...this.step, cancelling: true };
    await this.transfer!.cancel();
  }

  take(file: File) {
    if (this.busy) return false;
    this.back();
    this.setFile(file);
    return true;
  }

  /** The table that rows go into, for a sentence about it. */
  get into() {
    return this.object?.name ?? "";
  }

  async mayLeave(action: string) {
    if (!this.busy) return true;
    const sure = await ask({
      title: `Stop the import into ${this.object!.name}?`,
      text: `${action} stops it, and nothing is written to the table. Only when Postgres has saved the rows already, they stay.`,
      confirm: "Stop the import",
    });
    // It may have ended behind the question, and its screen is about to go.
    if (sure && this.step.name === "end") this.say(this.step.end);
    return sure;
  }

  /** Says how an import ended that has no screen any more. When it was stopped, that is what was asked for. */
  private say(end: End) {
    if (end.kind === "saved") app.notice = `It was too late to stop the import into ${this.into}. Its rows were saved.`;
    if (end.kind === "unknown") app.notice = `Nobody can tell whether the rows of the import into ${this.into} were saved. Look before you import them again.`;
  }

  async leave(closing = false) {
    const { step, transfer } = this;
    if (closing) {
      // The user has confirmed what Postgres is writing, so that is not stopped.
      const id = step.name === "review" ? step.id : step.name === "run" && !transfer!.saving ? this.id : undefined;
      if (id) this.undo(id, true).catch(() => {});
      return;
    }
    this.left = true;
    this.stopPreview.abort();
    this.stopWatching();
    if (step.name === "review" && step.id) await this.undo(step.id).catch(() => {});
    if (step.name !== "run") return;
    const stopped = transfer!.cancel(true).then((end) => {
      this.say(end);
      return transfer!.forgotten;
    });
    await Promise.race([stopped, new Promise((done) => setTimeout(done, LEAVE_WITHIN))]);
  }

  openTable() {
    const { table } = tabs.openObject(this.object!);
    if (table?.outdated && !table.count) report(table.reload());
  }
}

/** The problems that a failure lists, if it does. */
export function problemsOf(error: unknown): { rows: number; first: Problem[] } | undefined {
  return error instanceof ApiFail ? ((error.body as { problems?: { rows: number; first: Problem[] } } | null)?.problems ?? undefined) : undefined;
}

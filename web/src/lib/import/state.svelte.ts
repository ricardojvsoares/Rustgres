import { untrack } from "svelte";
import { api, ApiFail, errorText, keyChanged, request, wordless, type Cell, type Connection } from "../api";
import { app, ask } from "../app.svelte";
import { catalog, type CatalogObject } from "../catalog.svelte";
import { tellToo } from "../farewell";
import { leaving } from "../leaving.svelte";
import type { Importing, Tab, View } from "../tab.svelte";
import { tabs } from "../tabs.svelte";
import { drafted, nameFrom, type Draft, type Kind } from "./create";
import { guessEncoding, guessFormat, markedEncoding, parts, start, Unreadable, type Encoding, type FileType } from "./decode";
import { choose, inOrder, leftOver, match, type Chosen, type Mapping, type TargetColumn } from "./match";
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
  columns: { name: string; kind: Kind }[];
  rows: { row: number; line: number; values: Cell[] | null; error: string | null }[];
  broken: { line: number; message: string } | null;
  delimiter: string | null;
  warnings: Warning[];
  /** Why there are no warnings, or not all of them. Also why a new table cannot be created. */
  reason: string | null;
}

/** Where a column of the file goes. Only a new column needs a type. */
interface Sent {
  from: string;
  to: string;
  kind?: Kind;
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
  /** Its whole name. */
  private lastName?: string;

  schema = $state("");
  object = $state.raw<CatalogObject>();
  /** Absent while they are read. */
  tables = $state.raw<CatalogObject[]>();
  private lists = 0;
  target = $state.raw<Target>();
  private targets = 0;
  /** The database that `object` is in. */
  private database: string;
  targetProblem = $state.raw<{ message: string; keyChanged: boolean }>();
  /** Why the list of tables is missing. A table that is chosen already, or a new one, does not need it. */
  tablesProblem = $state<string>();
  existing = $state<Existing>("keep");
  key = $state<string>();
  skipInvalid = $state(false);
  /** Where the columns go, for each table that was looked at. */
  private chosen = $state.raw<ReadonlyMap<number, Chosen>>(new Map());
  /** The same while the first row holds no names. Those that the columns get instead mean something only in one file. */
  private chosenUnnamed = $state.raw<ReadonlyMap<number, Chosen>>(new Map());

  /** Whether the import makes a new table. There is no `object` then. */
  creating = $state(false);
  /** The name of the new table, once the user typed one. */
  private typed = $state<string>();
  private drafts = $state.raw<ReadonlyMap<string, Draft>>(new Map());
  /** The same while the first row holds no names. */
  private unnamed = $state.raw<ReadonlyMap<string, Draft>>(new Map());
  /** The types that stopped the last import, for columns of the file. */
  private wrong = $state.raw<ReadonlyMap<string, Kind>>(new Map());
  /** Whether the new table was looked for after an end that nobody knows, and was not there. */
  absent = $state(false);

  /**
   * `target`, `table`, `sent` and `strategy` are what the values were checked for. `read` is how
   * much of the file was, unless it was all of it.
   */
  preview = $state.raw<Answer & { how: string; sent: Sent[]; target?: Target; table?: string; strategy?: Strategy; read?: number }>();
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
      if (this.lastName !== file.name) {
        this.unnamed = new Map();
        this.chosenUnnamed = new Map();
      }
      this.lastName = file.name;
    }
    this.chosenBefore = true;
    this.file = file;
    this.opened = undefined;
    this.size = 0;
    this.preview = undefined;
    this.problem = undefined;
    this.refused = undefined;
    this.wrong = new Map();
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
        const sent = this.preview?.how === how ? this.columns : [];
        const { target, newTable: table, strategy } = this;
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
        this.preview = { ...answer, how, sent, target, table, strategy, read: opened.last ? undefined : opened.read };
        this.problem = undefined;
        // Once more with the names, for the warnings.
        if (JSON.stringify(sent) === JSON.stringify(this.columns)) break;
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
  private async ask({ text, last }: { text: string; last: boolean }, columns: Sent[]): Promise<Answer | null> {
    const known = this.creating || (this.object && this.target);
    const into = known && !this.reason && columns.length ? { ...this.destination, columns, existing: this.strategy } : undefined;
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
    this.setTable(undefined, this.creating);
    void this.loadTables();
  }

  /** Chooses a table, a new one, or none. */
  setTable(object: CatalogObject | undefined, creating = false) {
    this.aim(object, creating);
    void this.loadTarget();
  }

  private aim(object: CatalogObject | undefined, creating = false) {
    this.object = object;
    this.creating = creating;
    // Another menu may look for the screen of this table.
    this.view.schema = this.schema;
    this.view.object = object;
    // The name would change while it is typed.
    this.tab.title = object ? `Import into ${object.name}` : creating ? "Import into a new table" : "Import";
    this.existing = "keep";
    this.key = undefined;
    this.refused = undefined;
  }

  get tableName() {
    return this.typed ?? (this.file ? nameFrom(this.file.name) : "");
  }

  /** Whether the user typed the name of the new table. */
  get isNamed() {
    return this.typed !== undefined;
  }

  setName(name: string) {
    this.typed = name;
    this.drafting();
  }

  /** Changes what becomes of a column of the file in a new table. */
  setDraft(from: string, change: Draft) {
    const drafts = new Map(this.decisions).set(from, { ...this.decisions.get(from), ...change });
    if (this.hasNames) this.drafts = drafts;
    else this.unnamed = drafts;
    this.drafting(change.name !== undefined);
  }

  private get hasNames() {
    return this.type !== "csv" || this.csv.header;
  }

  private get decisions() {
    return this.hasNames ? this.drafts : this.unnamed;
  }

  private drafting(typing = true) {
    // It was about another name or type.
    this.refused = undefined;
    this.refresh(typing);
  }

  /** Which table is to be created. Absent when it is there already. */
  private get newTable() {
    return this.creating ? JSON.stringify([this.schema, this.tableName]) : undefined;
  }

  /** The table, as the server wants to hear it. */
  private get destination() {
    if (this.creating) return { schema: this.schema, table: this.tableName, create: true };
    return { schema: this.object!.schema, table: this.object!.name };
  }

  /** The full name of the table, whether it exists or not. */
  get place() {
    if (!this.creating && !this.object) return "";
    const { schema, table } = this.destination;
    return `${schema}.${table}`;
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
      // What a new table will be has nothing to do with what is there.
      this.setTable(undefined, this.creating);
    }
    void this.loadTables();
  }

  /** Only the newest list counts, and none is shown before it is there. */
  async loadTables() {
    const { schema } = this;
    const turn = ++this.lists;
    this.tables = undefined;
    this.tablesProblem = undefined;
    try {
      const all = await api<CatalogObject[]>("GET", `${this.path}/catalog/objects?${new URLSearchParams({ schema })}`);
      if (turn === this.lists) this.tables = all.filter((object) => object.kind === "table");
    } catch (e) {
      if (turn === this.lists) [this.tables, this.tablesProblem] = [[], errorText(e)];
    }
  }

  private async loadTarget() {
    const { object } = this;
    const turn = ++this.targets;
    this.target = undefined;
    this.targetProblem = undefined;
    if (this.creating) return this.refresh();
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
      if (turn === this.targets) this.targetProblem = { message: errorText(e), keyChanged: keyChanged(e) };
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
  /** The columns of the file as those of a new table. */
  drafted = $derived(new Map(drafted(this.preview?.columns ?? [], this.decisions).map((column) => [column.from, column])));
  private columns = $derived.by((): Sent[] => {
    if (this.creating) return [...this.drafted.values()].filter(({ out }) => !out).map(({ from, to, kind }) => ({ from, to, kind }));
    return [...match(this.names, this.target?.columns ?? [], this.choices)].map(([from, to]) => ({ from, to }));
  });
  mapping: Mapping = $derived(new Map(this.columns.map(({ from, to }) => [from, to])));
  rest = $derived(leftOver(this.names, this.target?.columns ?? [], this.mapping));

  private get choices(): Chosen {
    const chosen = this.hasNames ? this.chosen : this.chosenUnnamed;
    return chosen.get(this.object?.oid ?? 0) ?? new Map();
  }

  private setChoices(choices: Chosen) {
    const chosen = new Map(this.hasNames ? this.chosen : this.chosenUnnamed).set(this.object?.oid ?? 0, choices);
    if (this.hasNames) this.chosen = chosen;
    else this.chosenUnnamed = chosen;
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
    // The name of a new column says nothing about its values, and the type of an old one is its own.
    const judged = (columns: Sent[]) => new Map(columns.map(({ from, to, kind }) => [from, kind ?? to]));
    const [sent, now] = [judged(this.preview?.sent ?? []), judged(this.columns)];
    return (this.preview?.warnings ?? []).filter(({ column }) => sent.get(column) === now.get(column));
  });

  /** Why the values were not checked, or not all of them. For a new table also why it cannot be created. */
  unchecked = $derived.by(() => {
    const { reason, target, table, strategy, sent, warnings } = this.preview ?? {};
    if (!reason || target !== this.target || table !== this.newTable || JSON.stringify(strategy) !== JSON.stringify(this.strategy)) return null;
    // It may be about a column that was not chosen then.
    if (JSON.stringify(sent) !== JSON.stringify(this.columns)) return null;
    // A column without a value is said by itself, and so is what the review was refused for.
    if (this.rest.required.length || (this.refused && errorText(this.refused) === reason) || this.blocked === reason) return null;
    // The values for a new table are checked even when it cannot be created, and the answer does not tell.
    return warnings!.length || table ? reason : `Values were not checked: ${reason}`;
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
    if (!this.creating && this.object?.schema !== this.schema) return "Choose a table first.";
    if (this.reason || this.targetProblem || this.problem || (this.isCurrent && this.preview!.broken)) return "This cannot be imported.";
    if (!(this.creating || this.target) || !this.isCurrent) return "Reading…";
    if (this.creating && !this.tableName) return "The new table needs a name.";
    if (!this.mapping.size) return this.creating ? "Choose at least one column." : "Choose where at least one column goes.";
    const { required } = this.rest;
    if (required.length) return required.length === 1 ? `${required[0]} needs a value.` : `${required.length} columns need a value.`;
    return this.mismatch;
  }

  // The review

  /** Has the server prepare the import and write the SQL. */
  async review() {
    if (this.blocked) return;
    const step: Step = { name: "review" };
    this.step = step;
    this.refused = undefined;
    try {
      const begun = await api<{ id: string; sql: string; affects: Affected[] }>("POST", `${this.path}/imports`, {
        ...this.destination, format: this.format, columns: this.columns, seen: this.names, existing: this.strategy,
        skipInvalid: this.skipInvalid,
      });
      await this.readConnection().catch((e) => {
        this.undo(begun.id).catch(() => {});
        throw e;
      });
      if (this.step === step) this.step = { name: "review", ...begun };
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
   * read now is what the import goes by. After the import it tells whether its table is still in reach.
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

  /** Why no import can begin at the moment, if that is so. */
  get held() {
    return leaving.why(this.tab.connectionId, "imported");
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
    if (this.held) throw new Error(this.held);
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
    const { creating } = this;
    if (creating) this.learn(end);
    this.step = { name: "end", end };
    if (end.kind !== "saved" && end.kind !== "unknown") return;
    if (creating) this.showNew();
    else this.outdate(end.kind);
  }

  /** Remembers what the end says about the new table. */
  private learn(end: End) {
    this.absent = false;
    this.wrong = new Map();
    if (end.kind === "saved") {
      // From now on it is a table like any other, and the next new one is not this one.
      this.aim(end.outcome.created);
      this.typed = undefined;
      this.drafts = this.unnamed = new Map();
    } else if (end.kind === "failed") {
      const failed = new Set(problemsOf(end.error)?.first.map(({ column }) => column));
      // The server shortens a long name.
      const is = (name: string) => failed.has(name) || [...failed].some((column) => column?.endsWith("…") && name.startsWith(column.slice(0, -1)));
      this.wrong = new Map(this.columns.filter(({ from }) => is(from)).map(({ from, kind }) => [from, kind!]));
    }
  }

  /** Columns whose type stopped the last import, as long as it is still chosen. */
  get misfitting() {
    return this.columns.filter(({ from, kind }) => kind && this.wrong.get(from) === kind).map(({ from }) => from);
  }

  /** Has the explorer read the schema of the new table again. Another connection has another explorer. */
  private showNew() {
    if (app.connectionId === this.tab.connectionId) void catalog.refreshSchema(this.schema);
  }

  /**
   * Refuses to look for the table of the import in another database, where the same name or number
   * means another table. Returns whether the user still waits here.
   */
  private async canReach() {
    await this.readConnection();
    if (!this.connection) throw new Error("The connection was deleted.");
    if (this.database !== this.where) throw new Error("The connection goes to another database now, and the import went to the one before.");
    return tabs.active === this.tab;
  }

  /** Opens the new table, if it is there. After an end that nobody knows, only the user can tell when to look. */
  async look() {
    this.absent = false;
    if (!(await this.canReach())) return;
    const query = new URLSearchParams({ schema: this.schema });
    const all = await api<CatalogObject[]>("GET", `${this.path}/catalog/objects?${query}`);
    // The user may be somewhere else by now.
    if (tabs.active !== this.tab) return;
    const found = all.find((object) => object.kind === "table" && object.name === this.tableName);
    this.showNew();
    if (found) tabs.openObject(found);
    else this.absent = true;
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
    return this.creating ? `the new table ${this.tableName}` : (this.object?.name ?? "");
  }

  async mayLeave(action: string) {
    if (!this.busy) return true;
    const sure = await ask({
      title: `Stop the import into ${this.into}?`,
      text: this.creating
        ? `${action} stops it, and the table is not created. Only when Postgres has saved it already, it stays.`
        : `${action} stops it, and nothing is written to the table. Only when Postgres has saved the rows already, they stay.`,
      confirm: "Stop the import",
    });
    // It may have ended behind the question, and its screen is about to go.
    if (sure && this.step.name === "end") this.say(this.step.end);
    return sure;
  }

  /** Says how an import ended that has no screen any more. When it was stopped, that is what was asked for. */
  private say(end: End) {
    if (end.kind === "saved") tellToo(`It was too late to stop the import into ${this.into}. Its rows were saved.`);
    if (end.kind === "unknown") {
      tellToo(this.creating
        ? `Nobody can tell whether ${this.into} was created. Look before you import the file again.`
        : `Nobody can tell whether the rows of the import into ${this.into} were saved. Look before you import them again.`);
    }
  }

  async leave(closing = false) {
    const { step, transfer } = this;
    if (closing) {
      // The user has confirmed what Postgres is writing, so that is not stopped.
      const id = step.name === "review" ? step.id : step.name === "run" && !transfer!.saving ? this.id : undefined;
      if (id) this.undo(id, true).catch(() => {});
      return;
    }
    this.end();
    await this.stop();
  }

  /** Ends what waits only in the browser. The screen does not work any more. */
  end() {
    this.stopPreview.abort();
    this.stopWatching();
  }

  /** Stops what the server does for it. The choices stay as they are. */
  async stop() {
    const { step, transfer } = this;
    if (step.name === "review") {
      this.step = { name: "choose" };
      this.refused = new Error("The import has to be reviewed again, because it was stopped to log out.");
      if (step.id) await this.undo(step.id).catch(() => {});
    }
    if (step.name !== "run") return;
    const stopped = transfer!.cancel(true).then((end) => {
      this.say(end);
      return transfer!.forgotten;
    });
    await Promise.race([stopped, new Promise((done) => setTimeout(done, LEAVE_WITHIN))]);
  }

  async openTable() {
    if (!(await this.canReach())) return;
    const { table } = tabs.openObject(this.object!);
    if (table?.outdated && !table.count) await table.reload();
  }
}

/** The problems that a failure lists, if it does. */
export function problemsOf(error: unknown): { rows: number; first: Problem[] } | undefined {
  return error instanceof ApiFail ? ((error.body as { problems?: { rows: number; first: Problem[] } } | null)?.problems ?? undefined) : undefined;
}

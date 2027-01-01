import { api, ApiFail, errorText, isOpen, request, wordless, type PgFail, type TableMeta } from "./api";
import { nextAct } from "./acts";
import { app, ask } from "./app.svelte";
import type { CatalogObject } from "./catalog.svelte";
import { newId } from "./ids";
import { leaving } from "./leaving.svelte";
import type { Result, Selected } from "./result.svelte";
import { filled, Later, replace, valueIn, written, type Line, type Patch, type RowChange, type Staged, type StoredRow, type Touched } from "./staging";
import type { Tab } from "./tab.svelte";

/** Which rows are shown, and in which order. */
type View = Partial<Pick<Table, "filter" | "sort">>;

export type RowState = "added" | "changed" | "removed" | undefined;

/** What the user is asked about before the rows are read again. */
const AGAIN = "Loading the rows again";

const MEGABYTE = 1024 * 1024;
/** The most that a request may hold, as UTF-8. */
const MOST_BYTES = 16 * MEGABYTE;

/** Kinds of objects that have rows. */
const ROWS = ["table", "foreign table", "view", "materialized view"];
export const hasRows = (object: CatalogObject) => ROWS.includes(object.kind);
/** Whether an `INSERT` can name it. */
export const takesRows = (object: CatalogObject) => object.kind === "table" || object.kind === "foreign table";

/** The rows of one table, with changes that are not yet written. */
export class Table {
  view = $state<"data" | "details">("data");
  /** Set when the user asked to edit, which can only be answered once the rows are there. */
  wantsEditing = $state(false);
  meta = $state.raw<TableMeta>();
  /** Where each column of `meta` is, by name. Outside of the page, a `$derived` would be worked out for every cell. */
  private placed: { meta?: TableMeta; by: Map<string, number> } = { by: new Map() };
  editable = $state(false);
  /** Why rows cannot be edited. */
  reason = $state<string | null>(null);
  /** The filter in use, which may differ from the text being typed. */
  filter = $state("");
  sort = $state.raw<{ column: string; descending: boolean } | null>(null);
  /** What the last reload asked for that still waits, with the changes of those before it. */
  private wanted = $state.raw<View>();
  /** The column that these rows should have been sorted by, but that the table no longer has. */
  lostSort = $state<string>();

  get connectionId() {
    return this.tab().connectionId;
  }

  /** What is staged now. Later changes do not get into it. */
  changes = $state.raw<Staged>({ inserts: [], rows: new Map() });

  /** The statements under review. */
  review = $state.raw<string[] | null>(null);
  /** Stands for them when they are applied, so that they need not be sent back. */
  private digest = "";
  /** Where the changes under review go, such as "the database shop on db:5432 as the user ana". */
  place = $state("");
  /** Whether the user did something else before the review was there. Then a key is not meant for "Apply". */
  late = false;
  /** How many reviews were asked for. Only the last one opens. */
  private previews = 0;
  /** Whether the user is in a text field that the review would take away. The view of the table knows. */
  isTyping = () => false;
  applying = $state(false);
  /** Settles when applying has ended, whichever way. */
  ended = Promise.resolve();
  /** Whether the last attempt to apply was saved. */
  saved = false;
  /** Ends the request of an attempt. */
  private sending = new AbortController();
  /** Whether to say that the changes were saved, because the user wanted to stop them. */
  private tells = false;
  /** How an import into the table ended since these rows were read. When it is unknown, nothing may have changed. */
  outdated = $state<"saved" | "unknown">();
  /** The change that stopped the last attempt to apply. */
  failed = $state.raw<{ id: string; index: number; message: string; error?: ApiFail } | null>(null);
  /** Set when nobody knows whether changes were saved: why, the last time, and what each such attempt held since the rows were read. */
  unsure = $state.raw<{ message: string; pg: PgFail | null; attempts: readonly Staged[] } | null>(null);

  constructor(
    private readonly tab: () => Tab,
    readonly object: CatalogObject,
  ) {}

  /** New rows, shown before the others. */
  get inserts() {
    return this.changes.inserts;
  }

  get count() {
    return this.inserts.length + this.changes.rows.size;
  }

  get countText() {
    return `${this.count.toLocaleString("en")} ${this.count === 1 ? "change" : "changes"}`;
  }

  /** How many rows are changed in which way. */
  get kinds() {
    const rows = [...this.changes.rows.values()];
    const deleted = rows.filter(({ type }) => type === "delete").length;
    return { deleted, changed: rows.length - deleted, new: this.inserts.length };
  }

  /** Whether there is no row, not even a new one. */
  get isEmpty() {
    return !this.inserts.length && !this.tab().shown?.known;
  }

  /**
   * Whether applying again could add new rows twice. An attempt that was saved gave another version to each row
   * that it changed or deleted. So if one of those is staged still, nothing is applied.
   */
  get couldRepeat() {
    const again = (attempt: Staged) =>
      attempt.inserts.some(({ id }) => this.inserts.some((insert) => insert.id === id))
      && ![...attempt.rows.keys()].some((id) => this.changes.rows.has(id));
    return !!this.unsure?.attempts.some(again);
  }

  /** Whether nobody knows if changes were saved, or not yet. */
  get isOpen() {
    return this.applying || !!this.unsure;
  }

  async load(view: View = {}) {
    // The filter and the sort on screen are always those of the rows.
    this.tab().mustBeFree();
    Object.assign(this, view);
    this.discard();
    this.outdated = undefined;
    this.lostSort = undefined;
    await this.tab().browse({
      schema: this.object.schema,
      table: this.object.name,
      filter: this.filter || null,
      sort: this.sort,
    });
  }

  /** Takes over what the server says about the table before its rows. It does not sort by a column that is gone. */
  describe({ editable, reason, meta }: Pick<Table, "editable" | "reason"> & { meta: TableMeta }) {
    Object.assign(this, { editable, reason, meta });
    const { sort } = this;
    if (!sort || meta.columns.some(({ name }) => name === sort.column)) return;
    this.lostSort = sort.column;
    this.sort = null;
  }

  /** Loads again, after asking about changes that would be lost. */
  async reload(view: View = {}) {
    if (await this.mayDiscard(AGAIN)) await this.replace(view);
  }

  /** Whether a reload waits until something else has stopped. */
  get waits() {
    return !!this.wanted;
  }

  /** A reload that waits loads nothing any more. */
  stopWaiting() {
    this.wanted = undefined;
  }

  /** Stops what runs, and loads again. Of several that wait, only the last one loads, with the changes of all. */
  private async replace(view: View = {}) {
    const mine = (this.wanted = { ...this.wanted, ...view });
    try {
      for (;;) {
        const { changes } = this;
        // A slow load must not keep the user from changing the filter. Another one can begin meanwhile.
        do await this.tab().end();
        while (mine === this.wanted && this.tab().running);
        if (mine !== this.wanted) return;
        if (!this.applying && changes === this.changes) break;
        // The user has agreed to lose what was there before this waited, and nothing else.
        if (!(await this.mayDiscard(AGAIN))) return;
      }
    } finally {
      if (mine === this.wanted) this.wanted = undefined;
    }
    await this.load(mine);
  }

  async mayDiscard(action: string): Promise<boolean> {
    if (!this.count) return true;
    const changes = `${this.countText} to ${this.object.name}`;
    if (this.applying) {
      return ask({
        title: `Stop applying ${this.countText}?`,
        text: `${action} stops this and drops ${changes}, unless Postgres has saved them by then.`,
        confirm: "Stop and discard",
      });
    }
    return ask({
      title: `Discard ${this.countText}?`,
      text: `${action} drops ${changes} that ${this.unsure ? "may not be saved" : "you have not applied"}.`,
      confirm: "Discard changes",
    });
  }

  private discard() {
    this.changes = { inserts: [], rows: new Map() };
    this.review = null;
    this.failed = null;
    this.unsure = null;
  }

  /** Sorts by a column: ascending, then descending, then not at all. */
  nextSort(column: string) {
    const { sort: before } = { sort: this.sort, ...this.wanted };
    const now = before?.column === column ? before : null;
    const sort = !now ? { column, descending: false } : now.descending ? null : { column, descending: true };
    return this.reload({ sort });
  }

  column(index: number) {
    return this.meta?.columns[index];
  }

  /**
   * A row that Postgres has, or `null` while it is not loaded. The key alone does not tell rows apart: two can look
   * the same, and those of tables that inherit from this one can have the same. So `xmin` also says where the row is.
   */
  private stored(result: Result, row: number): (StoredRow & { id: string }) | null {
    const cells = result.row(row - this.inserts.length);
    if (!cells || !this.meta) return null;
    const { columns, primaryKey } = this.meta;
    if (this.placed.meta !== this.meta) this.placed = { meta: this.meta, by: new Map(columns.map(({ name }, i) => [name, i])) };
    const { by } = this.placed;
    const value = (name: string) => cells[by.get(name) ?? -1];
    const key = primaryKey.map((name) => value(name) as string);
    const xmin = cells[columns.length] as string;
    return { id: JSON.stringify([...key, xmin]), key, xmin, value };
  }

  state(result: Result, row: number): RowState {
    if (row < this.inserts.length) return "added";
    const { rows } = this.changes;
    if (!rows.size) return undefined;
    const change = rows.get(this.stored(result, row)?.id ?? "");
    return change && (change.type === "delete" ? "removed" : "changed");
  }

  /** How many selected rows have changes in the selected columns. Not `sure` when a changed row that is not here could be one of them. */
  changesIn(result: Result, { first, rows, columns }: Selected): { rows: number; sure: boolean } {
    const staged = this.changes.rows;
    if (!staged.size) return { rows: 0, sure: true };
    const names = new Set(columns.map((column) => this.column(column)?.name));
    const [here, changed] = [new Set<number>(), new Set<number>()];
    // How many changes are of rows that are here, wherever these are.
    const known = new Set<string>();
    for (const row of result.here()) {
      const id = this.stored(result, row + this.inserts.length)?.id ?? "";
      const change = staged.get(id);
      if (change) known.add(id);
      if (row < first || row >= first + rows) continue;
      here.add(row);
      if (change?.type === "delete" || (change && Object.keys(change.set).some((name) => names.has(name)))) changed.add(row);
    }
    return { rows: changed.size, sure: known.size === staged.size || here.size === rows };
  }

  /** Whether the last attempt to apply stopped at this row. */
  isFailed(result: Result, row: number): boolean {
    if (!this.failed) return false;
    return this.failed.id === (this.inserts[row]?.id ?? this.stored(result, row)?.id);
  }

  /** Why nothing can be applied at the moment, if that is so. */
  get held() {
    return leaving.why(this.connectionId, "applied");
  }

  /** The staged value of a cell, now or as it was. `undefined` means that it has none. */
  value(result: Result, row: number, column: number, { inserts, rows }: Staged = this.changes): string | null | undefined {
    const name = this.column(column)?.name;
    if (name === undefined) return undefined;
    if (row < inserts.length) return valueIn(inserts[row]!.values, name);
    if (!rows.size) return undefined;
    const change = rows.get(this.stored(result, row)?.id ?? "");
    return change?.type === "update" ? valueIn(change.set, name) : undefined;
  }

  /** What was written later than each action was asked for that still waits, in the order asked for. */
  private readonly waiting = new Set<Later>();

  /** Notes from now on what is written, for an action that has to wait. `reads` when it writes nothing itself. */
  noteLater(reads = false): Later {
    const later: Later = new Later(reads, () => this.waiting.delete(later));
    this.waiting.add(later);
    return later;
  }

  /** Whether one of these cells was written to later. What is to be deleted stays so, whatever is written there. */
  wasChanged(later: Later, result: Result, row: number, columns: readonly string[]): boolean {
    const id = this.inserts[row]?.id ?? this.stored(result, row)?.id ?? "";
    return later.has(id, columns) && this.state(result, row) !== "removed";
  }

  /** Stages what an action does, all at once. Every change goes through here. `by` belongs to an action that waited. */
  private stage(patch: Patch, touched: Touched, by?: Later) {
    const before = this.changes;
    this.changes = replace(before, patch);
    let isAfter = false;
    for (const later of this.waiting) {
      isAfter ||= later === by;
      // Those that were asked for after it may write over it. But what one of them has read is old now.
      if (!isAfter || later.reads) later.note(touched);
    }
    const id = this.failed?.id;
    if (id === undefined) return;
    const insert = ({ inserts }: Staged) => inserts.find((insert) => insert.id === id);
    // Its error speaks of what was there before.
    if (patch.rows.has(id) || insert(before) !== insert(this.changes)) this.failed = null;
  }

  /**
   * Stages new values in the rows from `top` on, which must be loaded. A row that is to be deleted stays so.
   * The `added` lines become new rows, below those that are there.
   */
  write(result: Result, top: number, lines: readonly Line[], added: readonly Line[] = [], by?: Later) {
    const lead = this.inserts.length;
    const rows: [string, RowChange | undefined][] = [];
    const touched = new Map(lines.slice(0, Math.max(0, lead - top)).map((line, i) => [this.inserts[top + i]!.id, Object.keys(line)]));
    for (let i = Math.max(0, lead - top); i < lines.length; i++) {
      const row = this.stored(result, top + i)!;
      touched.set(row.id, Object.keys(lines[i]!));
      rows.push([row.id, written(this.changes.rows.get(row.id), row, lines[i]!)]);
    }
    const inserts = [
      ...this.inserts.map((insert, i) => (lines[i - top] ? { ...insert, values: filled(insert.values, lines[i - top]!) } : insert)),
      ...added.map((line) => ({ id: newId(), values: filled({}, line) })),
    ];
    this.stage({ rows: new Map(rows), inserts: top < lead || added.length ? inserts : undefined }, touched, by);
  }

  /** Stages a new value for one cell. */
  set(result: Result, row: number, column: number, value: string | null) {
    this.write(result, row, [{ [this.column(column)!.name]: value }]);
  }

  /** Stages NULL in every given column of some rows, which must be loaded. */
  setNull(result: Result, first: number, last: number, columns: number[], by?: Later) {
    const nulls = Object.fromEntries(columns.map((column) => [this.column(column)!.name, null]));
    this.write(result, first, Array.from({ length: last - first + 1 }, () => nulls), [], by);
  }

  add() {
    this.stage({ rows: new Map(), inserts: [...this.inserts, { id: newId(), values: {} }] }, new Map());
  }

  /** Stages the deletion of some rows, which must be loaded. */
  remove(result: Result, first: number, last: number) {
    const lead = this.inserts.length;
    const rows = new Map<string, RowChange>();
    for (let row = Math.max(first, lead); row <= last; row++) {
      const { id, key, xmin } = this.stored(result, row)!;
      rows.set(id, { type: "delete", key, xmin });
    }
    // It needs no note: nothing is written to these rows any more, unless that is undone.
    this.stage({ rows, inserts: first < lead ? this.inserts.filter((_, i) => i < first || i > last) : undefined }, new Map());
  }

  /** Undoes the change to a cell, or to its whole row when the cell itself has none. */
  undo(result: Result, row: number, column: number) {
    if (row < this.inserts.length) return this.stage({ rows: new Map(), inserts: this.inserts.filter((_, i) => i !== row) }, new Map());
    const id = this.stored(result, row)?.id ?? "";
    const change = this.changes.rows.get(id);
    if (!change) return;
    const name = this.column(column)?.name ?? "";
    let left: RowChange | undefined;
    if (change.type === "update" && Object.hasOwn(change.set, name) && Object.keys(change.set).length > 1) {
      const { [name]: _, ...set } = change.set;
      left = { ...change, set };
    }
    this.stage({ rows: new Map([[id, left]]) }, new Map([[id, change.type === "delete" ? "all" : left ? [name] : Object.keys(change.set)]]));
  }

  /** Deletes come first, so that a new row may take a deleted row's place. */
  private list() {
    const staged = [...this.changes.rows].map(([id, change]) => ({ id, change }));
    return [
      ...staged.filter(({ change }) => change.type === "delete"),
      ...staged.filter(({ change }) => change.type === "update"),
      ...this.inserts.map(({ id, values }) => ({ id, change: { type: "insert" as const, values } })),
    ];
  }

  private body() {
    const { schema, name: table } = this.object;
    const changes = this.list().map(({ change }) => change);
    return { connectionId: this.tab().connectionId, schema, table, changes };
  }

  /** Opens the review, unless the changes are not the same any more once it is here. */
  async preview() {
    const asked = ++this.previews;
    const wentOn = nextAct();
    const body = this.body();
    const text = JSON.stringify(body);
    // Measured here, because a server that refuses a request often breaks it off, and the browser cannot say why.
    const { size } = new Blob([text]);
    if (size > MOST_BYTES) {
      const megabytes = Math.ceil((size / MEGABYTE) * 10) / 10;
      throw new Error(
        `These changes take ${megabytes} MB, but Rustgres accepts up to 16 MB at once. They are still here. `
          + "Undo some of them, apply the others, and make these again afterwards.",
      );
    }
    const answer = api<{ sql: string[]; digest: string; place: string }>("POST", `/tabs/${this.tab().id}/edits/preview`, body);
    // An error of a review that nobody waits for any more does not matter either.
    await answer.catch(() => {});
    if (asked !== this.previews || this.tab().closed) return;
    // The review takes the place of the grid, and would close a cell that is being edited.
    if (JSON.stringify(this.body()) !== text || this.tab().shown?.grid?.isEditing()) {
      if (this.count) app.notice = "The review was not opened, because more was edited meanwhile. Choose Review again when you are done.";
      return;
    }
    if (wentOn.aborted && this.isTyping()) {
      app.notice = "The review was not opened, because you are typing in a field that it would replace. Choose Review again when you are done.";
      return;
    }
    const { sql, digest, place } = await answer;
    this.late = wentOn.aborted;
    this.review = sql;
    this.digest = digest;
    this.place = place;
    this.failed = null;
  }

  /** Applies the changes under review. Until that has ended nothing else can be staged, so nothing gets lost. */
  async apply() {
    if (this.held) throw new Error(this.held);
    let end = () => {};
    this.ended = new Promise((done) => (end = done));
    this.applying = true;
    this.saved = false;
    this.tells = false;
    this.sending = new AbortController();
    const endWork = this.tab().beginWork();
    const { changes } = this;
    const list = this.list();
    try {
      await this.tab().settled("cancelled", "Stopped. Nothing was applied.");
      if (this.held) throw new Error(this.held);
      const reply = await request("POST", `/tabs/${this.tab().id}/edits/apply`, { ...this.body(), digest: this.digest }, { signal: this.sending.signal });
      // Rustgres says it with this one. Anything else is the answer of something in between.
      if (reply.status !== 204) throw wordless(reply.status);
      this.saved = true;
      // They are in the table now, also when no rows are loaded after that. Applied again, new rows would be there
      // twice. That an earlier attempt could have added them too was said before this one.
      this.discard();
    } catch (e) {
      const why = whyUnsure(e);
      const error = e instanceof ApiFail ? e : undefined;
      const message = errorText(e);
      if (why) {
        const attempts = [...(this.unsure?.attempts ?? []), changes];
        this.unsure = { message: `${why}, so the changes may be in the table or not. (${message})`, pg: error?.pg ?? null, attempts };
        this.failed = null;
      } else {
        const index = (error?.body as { index?: number | null } | null)?.index ?? -1;
        this.failed = { id: list[index]?.id ?? "", index, message, error };
      }
      return;
    } finally {
      this.applying = false;
      endWork();
      end();
    }
    if (this.tells) app.notice = `The changes to ${this.object.name} were applied before they could be stopped.`;
    if (this.tab().closed) return;
    // A reload that waits has the last word, and what else goes on, such as an export, need not end.
    await (this.tab().running ? this.replace() : this.load());
  }

  /** Notes that applying is to end, and whether it `tells` when that was too late. The tab asks the server. */
  stop(tells = true) {
    this.tells = tells;
  }

  /** Waits no longer for the answer. A request that is still on its way then does not arrive as a whole. */
  giveUp() {
    this.sending.abort(new ApiFail(0, "offline", "Rustgres did not answer in time."));
  }
}

/** Why nobody knows whether changes were applied, if that is so. */
function whyUnsure(e: unknown): string | undefined {
  if (e instanceof ApiFail && e.code === "apply_unknown") {
    return e.pg ? "The connection was lost while Postgres was saving" : "Rustgres broke off";
  }
  return isOpen(e) ? "Rustgres did not say how this ended" : undefined;
}

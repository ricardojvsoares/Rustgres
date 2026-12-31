import { api, ApiFail, errorText, type Cell, type TableMeta } from "./api";
import { ask } from "./app.svelte";
import type { CatalogObject } from "./catalog.svelte";
import { newId } from "./ids";
import type { Result, Selected } from "./result.svelte";
import type { Tab } from "./tab.svelte";

export type Values = Record<string, string | null>;

type Change =
  | { type: "update"; key: string[]; xmin: string; set: Values }
  | { type: "delete"; key: string[]; xmin: string }
  | { type: "insert"; values: Values };

interface Changes {
  readonly inserts: { id: string; values: Values }[];
  readonly staged: ReadonlyMap<string, Exclude<Change, { type: "insert" }>>;
}

/** Which rows are shown, and in which order. */
type View = Partial<Pick<Table, "filter" | "sort">>;

export type RowState = "added" | "changed" | "removed" | undefined;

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

  /** New rows, shown before the others. */
  inserts = $state.raw<{ id: string; values: Values }[]>([]);
  /** Updates and deletes by row: see `identity`. */
  private staged = $state.raw<ReadonlyMap<string, Exclude<Change, { type: "insert" }>>>(new Map());

  /** The statements under review. */
  review = $state.raw<string[] | null>(null);
  applying = $state(false);
  /** How an import into the table ended since these rows were read. When it is unknown, nothing may have changed. */
  outdated = $state<"saved" | "unknown">();
  /** The change that stopped the last attempt to apply. */
  failed = $state.raw<{ id: string; index: number; message: string; error?: ApiFail } | null>(null);

  constructor(
    private readonly tab: () => Tab,
    readonly object: CatalogObject,
  ) {}

  get count() {
    return this.inserts.length + this.staged.size;
  }

  get countText() {
    return `${this.count} ${this.count === 1 ? "change" : "changes"}`;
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
    if (await this.mayDiscard("Loading the rows again")) await this.replace(view);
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
      // A slow load must not keep the user from changing the filter. Another one can begin meanwhile.
      do await this.tab().end();
      while (mine === this.wanted && this.tab().running);
      if (mine !== this.wanted) return;
    } finally {
      if (mine === this.wanted) this.wanted = undefined;
    }
    await this.load(mine);
  }

  async mayDiscard(action: string): Promise<boolean> {
    if (!this.count) return true;
    return ask({
      title: `Discard ${this.countText}?`,
      text: `${action} drops ${this.countText} to ${this.object.name} that you have not applied.`,
      confirm: "Discard changes",
    });
  }

  private discard() {
    this.inserts = [];
    this.staged = new Map();
    this.review = null;
    this.failed = null;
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
   * The row's primary key and version, or `null` while it is not loaded. The key alone does not tell rows apart,
   * because those of tables that inherit from this one can have the same. Then `xmin` also says where the row is.
   */
  private identity(result: Result, row: number): { id: string; key: string[]; xmin: string } | null {
    const cells = result.row(row - this.inserts.length);
    if (!cells || !this.meta) return null;
    const { columns, primaryKey } = this.meta;
    const key = primaryKey.map((name) => cells[columns.findIndex((c) => c.name === name)] as string);
    const xmin = cells[columns.length] as string;
    return { id: JSON.stringify([...key, xmin]), key, xmin };
  }

  private change(result: Result, row: number) {
    const identity = this.identity(result, row);
    return identity ? this.staged.get(identity.id) : undefined;
  }

  state(result: Result, row: number): RowState {
    if (row < this.inserts.length) return "added";
    if (!this.staged.size) return undefined;
    const change = this.change(result, row);
    return change && (change.type === "delete" ? "removed" : "changed");
  }

  /** How many selected rows have changes in the selected columns. Not `sure` when a changed row that is not here could be one of them. */
  changesIn(result: Result, { first, rows, columns }: Selected): { rows: number; sure: boolean } {
    if (!this.staged.size) return { rows: 0, sure: true };
    const names = new Set(columns.map((column) => this.column(column)?.name));
    const [here, changed] = [new Set<number>(), new Set<number>()];
    // A table and one that inherits from it can have rows with the same key, which are one change here.
    const known = new Set<string>();
    for (const row of result.here()) {
      const id = this.identity(result, row + this.inserts.length)?.id ?? "";
      const change = this.staged.get(id);
      if (change) known.add(id);
      if (row < first || row >= first + rows) continue;
      here.add(row);
      if (change?.type === "delete" || (change && Object.keys(change.set).some((name) => names.has(name)))) changed.add(row);
    }
    return { rows: changed.size, sure: known.size === this.staged.size || here.size === rows };
  }

  /** Whether the last attempt to apply stopped at this row. */
  isFailed(result: Result, row: number): boolean {
    if (!this.failed) return false;
    return this.failed.id === (this.inserts[row]?.id ?? this.identity(result, row)?.id);
  }

  /** What is staged now. Later changes do not get into it. */
  get changes(): Changes {
    return { inserts: this.inserts, staged: this.staged };
  }

  /** The staged value of a cell, now or as it was. `undefined` means that it has none. */
  value(result: Result, row: number, column: number, { inserts, staged }: Changes = this.changes): string | null | undefined {
    const name = this.column(column)?.name;
    if (name === undefined) return undefined;
    if (row < inserts.length) return inserts[row]!.values[name];
    if (!staged.size) return undefined;
    const change = staged.get(this.identity(result, row)?.id ?? "");
    return change?.type === "update" ? change.set[name] : undefined;
  }

  /** Stages a new value. `original` is what the database holds. */
  set(result: Result, row: number, column: number, value: string | null, original: Cell | undefined) {
    const { name } = this.column(column)!;
    if (row < this.inserts.length) {
      this.inserts = this.inserts.map((insert, i) =>
        i === row ? { ...insert, values: { ...insert.values, [name]: value } } : insert,
      );
      return;
    }
    const identity = this.identity(result, row);
    if (!identity) return;
    const { id, key, xmin } = identity;
    const change = this.staged.get(id);
    const set = { ...(change?.type === "update" ? change.set : {}), [name]: value };
    if (value === original) delete set[name];
    this.stage(id, Object.keys(set).length ? { type: "update", key, xmin, set } : undefined);
  }

  /** Stages NULL in every given column of some rows, which must be loaded. */
  setNull(result: Result, first: number, last: number, columns: number[]) {
    const names = columns.map((column) => this.column(column)!.name);
    const nulls = Object.fromEntries(names.map((name) => [name, null]));
    this.inserts = this.inserts.map((insert, i) =>
      i >= first && i <= last ? { ...insert, values: { ...insert.values, ...nulls } } : insert,
    );
    const staged = new Map(this.staged);
    for (let row = Math.max(first, this.inserts.length); row <= last; row++) {
      const { id, key, xmin } = this.identity(result, row)!;
      const change = staged.get(id);
      if (change?.type === "delete") continue;
      const set: Values = { ...change?.set, ...nulls };
      const cells = result.row(row - this.inserts.length)!;
      columns.forEach((column, i) => {
        if (cells[column] === null) delete set[names[i]!];
      });
      if (Object.keys(set).length) staged.set(id, { type: "update", key, xmin, set });
      else staged.delete(id);
    }
    this.staged = staged;
    this.failed = null;
  }

  private stage(id: string, change?: Exclude<Change, { type: "insert" }>) {
    const staged = new Map(this.staged);
    if (change) staged.set(id, change);
    else staged.delete(id);
    this.staged = staged;
    if (this.failed?.id === id) this.failed = null;
  }

  add() {
    this.inserts = [...this.inserts, { id: newId(), values: {} }];
  }

  /** Stages the deletion of some rows, which must be loaded. */
  remove(result: Result, first: number, last: number) {
    const inserts = this.inserts.length;
    const staged = new Map(this.staged);
    for (let row = Math.max(first, inserts); row <= last; row++) {
      const { id, key, xmin } = this.identity(result, row)!;
      staged.set(id, { type: "delete", key, xmin });
    }
    this.staged = staged;
    this.failed = null;
    if (first < inserts) this.inserts = this.inserts.filter((_, i) => i < first || i > last);
  }

  /** Undoes the change to a cell, or to its whole row when the cell itself has none. */
  undo(result: Result, row: number, column: number) {
    if (row < this.inserts.length) {
      this.inserts = this.inserts.filter((_, i) => i !== row);
      return;
    }
    const identity = this.identity(result, row);
    const change = identity && this.staged.get(identity.id);
    if (!change) return;
    const name = this.column(column)?.name ?? "";
    if (change.type === "update" && name in change.set && Object.keys(change.set).length > 1) {
      const { [name]: _, ...set } = change.set;
      this.stage(identity.id, { ...change, set });
    } else this.stage(identity.id);
  }

  /** Deletes come first, so that a new row may take a deleted row's place. */
  private list(): { id: string; change: Change }[] {
    const staged = [...this.staged].map(([id, change]) => ({ id, change }));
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

  async preview() {
    const { sql } = await api<{ sql: string[] }>("POST", `/tabs/${this.tab().id}/edits/preview`, this.body());
    this.review = sql;
    this.failed = null;
  }

  async apply() {
    this.applying = true;
    const list = this.list();
    try {
      await this.tab().settled();
      await api("POST", `/tabs/${this.tab().id}/edits/apply`, { ...this.body(), sql: this.review });
    } catch (e) {
      const index = (e instanceof ApiFail && (e.body as { index?: number } | undefined)?.index) ?? -1;
      const id = typeof index === "number" ? (list[index]?.id ?? "") : "";
      this.failed = { id, index: Number(index), message: errorText(e), error: e instanceof ApiFail ? e : undefined };
      return;
    } finally {
      this.applying = false;
    }
    // They are saved, also when no rows are loaded after that. Applied again, new rows would be there twice.
    this.discard();
    // A reload that waits has the last word, and what else goes on, such as an export, need not end.
    await (this.tab().running ? this.replace() : this.load());
  }
}

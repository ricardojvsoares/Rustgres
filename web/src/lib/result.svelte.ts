import { api, ApiFail, errorText, readEvents, request, type Cell, type Column, type End, type Styles } from "./api";
import { app } from "./app.svelte";
import type { CopyFormat } from "./grid/copy";
import { PAGE, PageCache } from "./grid/pages";
import { newId } from "./ids";
import type { Tab } from "./tab.svelte";

/** The selected cells of a result, as an export needs them. */
export interface Selected {
  /** The first of the selected rows that the result has, counted from 0. */
  first: number;
  rows: number;
  /** How many new rows are selected with them, which the result does not have. */
  added: number;
  /** In the order of the screen. */
  columns: number[];
}

/** What the grid on screen can do, for buttons and commands outside it. */
export interface GridTools {
  goToEnd: () => Promise<void>;
  addRow: () => void;
  deleteRows: () => void;
  setNull: () => void;
  /** Opens an editor for a value that goes into all selected cells. */
  editAll: () => void;
  fillDown: () => void;
  duplicate: () => void;
  undo: () => void;
  /** Whether a cell is being edited. Its text is not staged yet. */
  isEditing: () => boolean;
  copy: () => void;
  paste: () => void;
  view: () => void;
  sort: (descending: boolean) => void;
  copyRow: () => void;
  copyAs: (format: CopyFormat) => void;
  focus: () => void;
  selected: () => Selected | undefined;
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

/** Where the grid was when its tab was left. */
export interface Place {
  first: number;
  cursor: { row: number; column: number };
}

/** One statement's rows. */
export class Result {
  readonly key = newId();
  columns = $state.raw<Column[]>([]);
  /** How dates and intervals are written, when that is not the usual way. */
  styles: Styles | undefined;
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
  /** Why the query ended before all of its rows were here, as a sentence. */
  broken = $state<string>();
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
    this.pages = new PageCache((offset) => tab.waitFor(() => this.load(tab, offset)));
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

  /** Whether Postgres holds all rows, so that the server can read every one of them. */
  get onServer() {
    return this.resultId !== undefined && !this.expired && this.open;
  }

  /** Whether shortened values can be read in full. While the run goes on, the server makes this wait. */
  get canOpenCells() {
    const arriving = this.resultId !== undefined && !this.end && !this.broken;
    return this.onServer || arriving;
  }

  row(index: number): Cell[] | undefined {
    return this.canPage ? this.pages.row(index) : this.rows[index];
  }

  /** The numbers of all rows that the browser holds. */
  here(): Iterable<number> {
    return this.canPage ? this.pages.places() : this.rows.keys();
  }

  /** The rows that the browser holds from the first one on, up to a gap. */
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
        const { kind, message } = event.error;
        // A page is rejected only for the moment, and the result stays open.
        this.expired ||= kind !== "rejected";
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
      const { count } = await tab.waitFor(() => api<{ count: number }>("GET", path));
      this.total = this.known = count;
    } catch (e) {
      if (e instanceof ApiFail && e.pg && e.pg.kind !== "rejected") this.expired = true;
      throw e;
    }
  }
}

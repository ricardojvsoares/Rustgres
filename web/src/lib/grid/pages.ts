import type { Cell } from "../api";

export const PAGE = 500;
const PARALLEL = 2;

/** Holds the most recently used pages of a result, loading them as they come into view. */
export class PageCache {
  onChange = () => {};
  onError = (_: unknown) => {};

  /** In order of use, oldest first. */
  private pages = new Map<number, Cell[][]>();
  private loading = new Map<number, Promise<void>>();
  private wanted: number[] = [];
  /** Changes when the cache is cleared, so that late replies can be ignored. */
  private generation = 0;

  constructor(
    private readonly load: (offset: number) => Promise<Cell[][]>,
    private readonly max = 40,
  ) {}

  get size() {
    return this.pages.size;
  }

  row(index: number): Cell[] | undefined {
    return this.pages.get(Math.floor(index / PAGE))?.[index % PAGE];
  }

  /** The numbers of all rows that are here. */
  *places(): Generator<number> {
    for (const [page, rows] of this.pages) for (const i of rows.keys()) yield page * PAGE + i;
  }

  put(page: number, rows: Cell[][]) {
    this.pages.delete(page);
    this.pages.set(page, rows);
    while (this.pages.size > this.max) this.pages.delete(this.pages.keys().next().value!);
  }

  /** Asks for the pages that hold these rows. Only the latest call counts for pages not yet loading. */
  ensure(first: number, last: number) {
    this.wanted = [];
    for (let page = Math.floor(first / PAGE); page <= Math.floor(last / PAGE); page++) {
      const rows = this.pages.get(page);
      if (rows) this.put(page, rows);
      else this.wanted.push(page);
    }
    this.pump();
  }

  /** Loads the pages that hold these rows and waits for them. When it is aborted, it asks for no more pages. */
  async fetch(first: number, last: number, signal?: AbortSignal) {
    const { generation } = this;
    const missing: number[] = [];
    for (let page = Math.floor(first / PAGE); page <= Math.floor(last / PAGE); page++) {
      const rows = this.pages.get(page);
      // Those that are there count as used, or the ones that arrive would push them out.
      if (rows) this.put(page, rows);
      else missing.push(page);
    }
    for (const page of missing) {
      if (!this.pages.has(page)) await (this.loading.get(page) ?? this.start(page));
      signal?.throwIfAborted();
      // The rows are gone, and so is the tab that they belonged to.
      if (generation !== this.generation) return;
    }
  }

  clear() {
    this.generation++;
    this.pages.clear();
    this.loading.clear();
    this.wanted = [];
  }

  private pump() {
    while (this.loading.size < PARALLEL) {
      const page = this.wanted.find((p) => !this.loading.has(p) && !this.pages.has(p));
      if (page === undefined) return;
      this.start(page).catch(() => {});
    }
  }

  private start(page: number): Promise<void> {
    const generation = this.generation;
    const current = () => generation === this.generation;
    const work = this.load(page * PAGE).then(
      (rows) => {
        if (!current()) return;
        this.loading.delete(page);
        this.put(page, rows);
        this.onChange();
        this.pump();
      },
      (e) => {
        if (!current()) return;
        this.loading.delete(page);
        // Repeating at once would fail again. The next scroll asks anew.
        this.wanted = [];
        this.onError(e);
        throw e;
      },
    );
    this.loading.set(page, work);
    return work;
  }
}

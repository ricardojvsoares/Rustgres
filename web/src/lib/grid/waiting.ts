import type { GridTools } from "../result.svelte";

/** Stands in for a grid that is still on its way, so that a button pressed meanwhile is not lost. */
export class Waiting {
  private asked: ((grid: GridTools) => void)[] = [];

  /** Remembers what is asked of it. */
  readonly tools = new Proxy({} as GridTools, {
    get: (_, name: keyof GridTools) => (...given: unknown[]) =>
      new Promise((done) => {
        this.asked.push((grid) => done((grid[name] as (...given: unknown[]) => unknown)(...given)));
      }),
  });

  /** Has the grid do all of it, in order. */
  pass(grid: GridTools) {
    for (const ask of this.asked.splice(0)) ask(grid);
  }

  forget() {
    this.asked = [];
  }
}

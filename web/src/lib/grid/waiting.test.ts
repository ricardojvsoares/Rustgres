import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { app } from "../app.svelte";
import { Result } from "../result.svelte";
import type { Tab } from "../tab.svelte";
import { Table } from "../table.svelte";
import type { Shown } from "./cells.svelte";
import { copy } from "./copy";
import { PAGE } from "./pages";
import { pasteClipboard } from "./paste";
import { GridState } from "./state.svelte";

// Every action that waits for rows or a value, against everything that can happen meanwhile. The table with the
// reasons is in docs/superpowers/plans/2026-12-25-data-grid-3-paste.md. Who adds an action adds a column here.

vi.mock("../app.svelte", () => ({ app: { notice: null, remark: null }, ask: vi.fn(), report: vi.fn() }));
vi.mock("../preferences.svelte", () => ({ preferences: {} }));

const COLUMNS = ["id", "a", "b"].map((name) => ({ name, typeName: "text", nullable: true, default: null, writable: true }));
const [A, B] = [1, 2];
/** Two new rows come first. The selection begins at the second one and ends in rows that are not here. */
const [TOP, BOTTOM] = [1, PAGE + 5];
/** A row of the selection that is here, with a long value in `b`. */
const ROW = 5;

let tab: Tab & { closed: boolean };
let result: Result;
let table: Table;
let of: { -readonly [K in keyof Shown]: Shown[K] };
let grid: GridState;
let copied: string | undefined;
let stops: Set<(why: string) => void>;
/** Lets everything arrive that is waited for. */
let arrive: () => void;

const row = (i: number) => [String(i), `a${i}`, i === ROW - 2 ? { short: "l", bytes: 5000 } : `b${i}`, "7"];

/** Answers as the server, once `arrive` was called. */
function hold() {
  const held = new Promise<void>((done) => (arrive = done));
  vi.stubGlobal("fetch", async (url: string) => {
    await held;
    if (tab.closed) return Response.json({ error: { code: "not_found", message: "This tab is closed." } }, { status: 404 });
    if (url.endsWith("/cells")) return Response.json({ values: [["long"]] });
    if (!url.includes("/rows?")) return Response.json({ value: "long" });
    const offset = Number(new URL(url, "http://x").searchParams.get("offset"));
    const lines = [...Array.from({ length: PAGE }, (_, i) => row(offset + i)), { type: "tx", state: "auto" }];
    return new Response(lines.map((line) => `${JSON.stringify(line)}\n`).join(""));
  });
}

/** Draws the rows anew, as after a review or another view. */
function mount() {
  grid = new GridState(of as Shown, "grid");
  result.grid = grid.tools;
}

beforeEach(() => {
  copied = undefined;
  Object.assign(app, { notice: null, remark: null });
  const page = new EventTarget();
  vi.stubGlobal("addEventListener", page.addEventListener.bind(page));
  vi.stubGlobal("removeEventListener", page.removeEventListener.bind(page));
  vi.stubGlobal("navigator", { clipboard: { writeText: async (text: string) => void (copied = text) }, platform: "Win32" });
  vi.stubGlobal("document", { activeElement: null, body: {} });

  show();
  hold();
});
afterEach(() => vi.unstubAllGlobals());

/** Two new rows, and so many pages, of which only the first one is here. */
function show(pages = 2) {
  stops = new Set();
  const waitFor = (work: () => Promise<unknown>, stop?: (why: string) => void) => {
    if (stop) stops.add(stop);
    return work();
  };
  tab = { id: "t", closed: false, waitFor, settled: async () => {} } as unknown as typeof tab;
  result = new Result("", tab);
  result.columns = COLUMNS as never;
  result.finish(Array.from({ length: PAGE }, (_, i) => row(i)), "more", PAGE, 1, true);
  Object.assign(result, { resultId: 1, total: pages * PAGE });
  tab.shown = result;
  table = new Table(() => tab, { oid: 1, kind: "table", schema: "public", name: "t" } as Table["object"]);
  Object.assign(table, { editable: true, meta: { columns: COLUMNS, primaryKey: ["id"] } });
  table.add();
  table.add();
  of = { tab, result, table };
  mount();
}

const soon = () => new Promise((next) => setImmediate(next));
function select(top: number, left: number, bottom = top, right = left) {
  grid.selection.move(top, left, false);
  grid.selection.move(bottom, right, true);
}

interface Action {
  start: () => Promise<void>;
  /** How its message begins. */
  nothing: string;
  /** Whether it did all of its work. */
  isDone: () => boolean;
}
const cellsOf = (column: number) => [TOP, ROW, BOTTOM].map((row) => table.value(result, row, column));
const ACTIONS = {
  copy: {
    start: () => (select(TOP, A, BOTTOM), copy(grid)),
    nothing: "Nothing was copied",
    // What is changed after the press is not in it.
    isDone: () => copied?.split("\n").length === BOTTOM - TOP + 1 && copied.includes(`\na${ROW - 2}\n`),
  },
  paste: {
    start: () => (select(TOP, A, BOTTOM), grid.paste("x")),
    nothing: "Nothing was pasted",
    isDone: () => cellsOf(A)[2] === "x",
  },
  "Set NULL": {
    start: () => (select(TOP, A, BOTTOM), grid.editing.setNull()),
    nothing: "Nothing was changed",
    isDone: () => cellsOf(A)[2] === null,
  },
  "Delete row": {
    start: () => (select(TOP, A, BOTTOM), grid.editing.deleteRows()),
    nothing: "Nothing was changed",
    isDone: () => table.kinds.deleted === BOTTOM - 1,
  },
  "opening a cell": {
    start: () => (select(ROW, B), grid.editing.edit()),
    nothing: "It is only not opened",
    isDone: () => grid.editing.open?.value === "long",
  },
  "the details": {
    start: () => (select(ROW, B), grid.viewValue()),
    nothing: "They are only not shown",
    isDone: () => grid.viewed?.value === "long",
  },
} satisfies Record<string, Action>;
type Name = keyof typeof ACTIONS;

const DONE = "done";
/** Without a message. */
const QUIET = "quiet";
const ROWS = "because the rows changed meanwhile.";
const CELLS = "because you changed one of these cells meanwhile.";
const REVIEW = "because the review was opened meanwhile.";
const EDITED = "because a cell is being edited.";
const CLOSED = "because the tab was closed.";

/** What `Tab.end` does. */
function close() {
  result.grid = undefined;
  tab.closed = true;
  stops.forEach((stop) => stop("the tab was closed"));
  result.pages.clear();
}

/** What happens, and how each action ends then, in the order of `ACTIONS`. */
const CASES: [string, () => void, [string, string, string, string, string, string]][] = [
  ["nothing", () => {}, [DONE, DONE, DONE, DONE, DONE, DONE]],
  ["something else is selected", () => select(PAGE - 5, B, PAGE - 6), [DONE, DONE, DONE, DONE, QUIET, DONE]],
  ["the same is selected again", () => (select(0, 0), select(ROW, B)), [DONE, DONE, DONE, DONE, QUIET, DONE]],
  ["a cell is being typed in", () => (grid.editing.open = { value: null, typed: "m" }), [DONE, EDITED, EDITED, EDITED, QUIET, DONE]],
  ["a cell of these was typed in", () => [A, B].forEach((column) => table.set(result, ROW, column, "mine")), [DONE, CELLS, CELLS, CELLS, QUIET, DONE]],
  ["a cell of these was set to NULL", () => table.setNull(result, ROW, ROW, [A, B]), [DONE, CELLS, CELLS, CELLS, QUIET, DONE]],
  ["a new row of these was typed in", () => table.set(result, TOP, A, "mine"), [DONE, CELLS, CELLS, CELLS, DONE, DONE]],
  ["another cell of the same row was typed in", () => table.set(result, ROW, 0, "mine"), [DONE, DONE, DONE, CELLS, DONE, DONE]],
  ["a cell of another row was typed in", () => table.set(result, 0, A, "mine"), [DONE, DONE, DONE, DONE, DONE, DONE]],
  ["one of the rows was deleted", () => table.remove(result, ROW, ROW), [DONE, DONE, DONE, DONE, QUIET, DONE]],
  ["one of the rows was typed in and then deleted", () => {
    table.set(result, ROW, A, "mine");
    table.remove(result, ROW, ROW);
  }, [DONE, DONE, DONE, DONE, QUIET, DONE]],
  ["a new row was added", () => table.add(), [ROWS, ROWS, ROWS, ROWS, QUIET, DONE]],
  ["a new row was taken away", () => table.undo(result, 0, 0), [ROWS, ROWS, ROWS, ROWS, QUIET, DONE]],
  ["another new row took the place of one", () => (table.undo(result, 0, 0), table.add()), [ROWS, ROWS, ROWS, ROWS, QUIET, DONE]],
  // Sorting, filtering, reading again and running all show another result.
  ["another result is shown", () => {
    result.grid = undefined;
    Object.assign(of, { result: (tab.shown = new Result("", tab)) });
  }, [ROWS, ROWS, ROWS, ROWS, QUIET, QUIET]],
  ["the tab was left", () => {
    result.grid = undefined;
    of.tab = { id: "u" } as Tab;
  }, [ROWS, ROWS, ROWS, ROWS, QUIET, QUIET]],
  ["the review was opened", () => {
    result.grid = undefined;
    table.review = ["x"];
  }, [REVIEW, REVIEW, REVIEW, REVIEW, QUIET, QUIET]],
  // The same for the review, "Details" and another tab: the grid is a new one, with a cursor of its own.
  ["the rows were left, and are shown again", () => {
    result.grid = undefined;
    mount();
  }, [ROWS, ROWS, ROWS, ROWS, QUIET, QUIET]],
  ["the tab was closed", () => {
    close();
    of.tab = { id: "u" } as Tab;
  }, [CLOSED, CLOSED, QUIET, QUIET, QUIET, QUIET]],
  ["the user logged out", () => {
    close();
    Object.assign(of, { tab: undefined });
  }, [CLOSED, CLOSED, QUIET, QUIET, QUIET, QUIET]],
];

for (const [i, name] of (Object.keys(ACTIONS) as Name[]).entries()) {
  describe(`while ${name} waits`, () => {
    test.each(CASES)("%s", async (_, meanwhile, ends) => {
      const { start, nothing, isDone } = ACTIONS[name];
      const first = grid;
      const done = start().then(() => undefined, (e: Error) => e.message);
      await soon();
      expect(isDone()).toBe(false);
      meanwhile();
      const { changes } = table;
      const user = { range: { ...grid.selection.range }, open: grid.editing.open };
      arrive();
      const why = await done;
      await soon();
      if (ends[i] === DONE) expect([why, isDone()]).toEqual([undefined, true]);
      else {
        expect(why).toBe(ends[i] === QUIET ? undefined : `${nothing}, ${ends[i]}`);
        expect(isDone()).toBe(false);
        // Nothing of it was done, and what the user did is still there.
        expect(table.changes).toBe(changes);
        expect([grid.selection.range, grid.editing.open]).toEqual([user.range, user.open]);
        expect(copied).toBeUndefined();
      }
      expect(app.notice).toBeNull();
      // Nothing is noted any more for an action that is over.
      expect((table as unknown as { waiting: Set<unknown> }).waiting.size).toBe(0);
      if (grid !== first) expect(grid.said).toBe("");
    });
  });
}

// "Delete row" takes a new row away at once.
test.each([["copy", 0], ["paste", 0], ["Set NULL", 0], ["Delete row", 1]] as const)("who selects something else keeps it on its rows after %s", async (name, by) => {
  const done = ACTIONS[name].start();
  await soon();
  select(PAGE + 20, B, PAGE + 21, B);
  arrive();
  await done;
  await soon();
  expect(grid.selection.range).toEqual({ top: PAGE + 20 - by, bottom: PAGE + 21 - by, left: B, right: B });
});

test("who went to a new row above the deleted ones stays there", async () => {
  table.add();
  select(2, A, BOTTOM);
  const done = grid.editing.deleteRows();
  await soon();
  select(1, A);
  arrive();
  await done;
  await soon();
  expect(table.inserts).toHaveLength(2);
  expect(grid.selection.cursor).toEqual({ row: 1, column: A });
});

test("a change to the last of the rows counts, too", async () => {
  Object.assign(result, { total: 3 * PAGE });
  arrive();
  await result.pages.fetch(2 * PAGE, 2 * PAGE);
  hold();
  const last = 2 * PAGE + 9;
  select(TOP, A, last);
  const done = grid.editing.setNull().then(() => "done", (e: Error) => e.message);
  await soon();
  table.set(result, last, A, "mine");
  arrive();
  expect(await done).toBe(`Nothing was changed, ${CELLS}`);
});

test("of two actions that wait, the later one wins, also when it writes what is there already", async () => {
  const first = ACTIONS["Set NULL"].start();
  const paste = ACTIONS.paste.start().then(() => "done", (e: Error) => e.message);
  const last = ACTIONS["Set NULL"].start();
  await soon();
  arrive();
  await Promise.all([first, last]);
  expect(await paste).toBe(`Nothing was pasted, ${CELLS}`);
  expect(cellsOf(A)).toEqual([null, null, null]);
});

test("an action that waits does not take an earlier one for the user", async () => {
  const first = ACTIONS["Set NULL"].start();
  const second = ACTIONS.paste.start();
  await soon();
  arrive();
  await Promise.all([first, second]);
  expect(cellsOf(A)).toEqual(["x", "x", "x"]);
});

test.each([
  ["a value", A, () => table.set(result, ROW, A, "before")],
  // From whichever cell.
  ["a deletion", B, () => table.remove(result, ROW, ROW)],
])("%s that the user takes back while an action waits stays so", async (_, column, stage) => {
  stage();
  const done = ACTIONS.paste.start().then(() => "done", (e: Error) => e.message);
  await soon();
  table.undo(result, ROW, column);
  arrive();
  expect(await done).toBe(`Nothing was pasted, ${CELLS}`);
  expect(table.count).toBe(2);
});

test("what the user takes back in another column does not stop an action", async () => {
  table.set(result, ROW, A, "before");
  table.set(result, ROW, B, "before");
  const done = ACTIONS.paste.start();
  await soon();
  table.undo(result, ROW, B);
  arrive();
  await done;
  expect(cellsOf(A)).toEqual(["x", "x", "x"]);
});

test("a copy that waits for a long value ends with its grid", async () => {
  select(ROW, A, ROW, B);
  const done = copy(grid).then(() => "done", (e: Error) => e.message);
  await soon();
  result.grid = undefined;
  mount();
  arrive();
  expect(await done).toBe(`Nothing was copied, ${ROWS}`);
  expect(copied).toBeUndefined();
});

/** The text of the clipboard comes when the user has allowed it. */
function clipboard() {
  let give!: (text: string) => void;
  vi.stubGlobal("navigator", { clipboard: { readText: () => new Promise<string>((done) => (give = done)) }, platform: "Win32" });
  return (text: string) => give(text);
}

test("a paste says nothing when its tab was closed before the clipboard was read", async () => {
  const give = clipboard();
  select(ROW, A);
  const done = pasteClipboard(grid);
  tab.closed = true;
  Object.assign(of, { tab: undefined });
  give("x");
  await done;
  expect(app.notice).toBeNull();
  expect(table.value(result, ROW, A)).toBeUndefined();
});

test("new rows of a paste are not mistaken for the stored ones that were there", async () => {
  const give = clipboard();
  select(TOP, A);
  const done = pasteClipboard(grid);
  // The second line becomes a new row, where this one is now.
  table.set(result, TOP + 1, A, "mine");
  give("x\ny");
  await done;
  expect(table.inserts.map(({ values }) => values)).toEqual([{}, { a: "x" }, { a: "y" }]);
  expect(table.value(result, TOP + 2, A)).toBe("mine");
});

test.each([
  ["paste", () => grid.paste("x"), "x"],
  ["Set NULL", () => grid.editing.setNull(), null],
] as const)("a cell does not open with the value from before a %s that was asked for first", async (_, act, value) => {
  select(BOTTOM, B, ROW);
  const rows = act();
  await soon();
  const arrived = arrive;
  // The value comes only after the rows.
  hold();
  const opening = grid.editing.edit();
  await soon();
  arrived();
  await rows;
  expect(table.value(result, ROW, B)).toBe(value);
  arrive();
  await opening;
  expect(grid.editing.open).toBeNull();
});

test("of two values that are looked at, the later one stays", async () => {
  select(ROW, B);
  const first = grid.viewValue();
  await soon();
  const arrived = arrive;
  hold();
  select(TOP + 1, B);
  await grid.viewValue();
  expect(grid.viewed?.value).toBe("b0");
  arrived();
  await first;
  expect(grid.viewed?.value).toBe("b0");
});

test.each([[A, `Nothing was pasted, ${CELLS}`], [B, "done"]])("only what is taken back counts, also as the last change of a row: column %i", async (column, end) => {
  table.set(result, ROW, column, "before");
  const done = ACTIONS.paste.start().then(() => "done", (e: Error) => e.message);
  await soon();
  table.undo(result, ROW, 0);
  arrive();
  expect(await done).toBe(end);
});

test.each(["copy", "Set NULL", "Delete row"] as const)("rows that arrive for two actions at once do not move under %s", async (name) => {
  // This one takes a new row away as soon as they are here.
  const first = ACTIONS["Delete row"].start();
  const second = ACTIONS[name].start().then(() => "done", (e: Error) => e.message);
  await soon();
  arrive();
  await first;
  const { changes } = table;
  expect(await second).toBe(`${ACTIONS[name].nothing}, ${ROWS}`);
  expect([table.changes, copied]).toEqual([changes, undefined]);
});

/** What the mix below does. A stored row is counted from the first one, because new rows can come above it. */
interface Step {
  kind: string;
  from: { row: number; isNew: boolean };
  to: { row: number; isNew: boolean };
  left: number;
  right: number;
  text: string;
  end?: string;
}
const MIXED: Record<string, (step: Step) => Promise<void> | void> = {
  paste: ({ text }) => grid.paste(text),
  "Set NULL": () => grid.editing.setNull(),
  "Delete row": () => grid.editing.deleteRows(),
  typing: ({ text, left }) => table.set(result, grid.selection.cursor.row, left, text),
  undo: ({ left }) => table.undo(result, grid.selection.cursor.row, left),
};
const placed = (row: number) => ({ row: row < table.inserts.length ? row : row - table.inserts.length, isNew: row < table.inserts.length });
async function take(step: Step) {
  const at = ({ row, isNew }: Step["from"]) => (isNew ? row : row + table.inserts.length);
  select(at(step.to), step.right, at(step.from), step.left);
  step.end = await Promise.resolve(MIXED[step.kind]!(step)).then(() => "done", (e: Error) => e.message);
}
const staged = () => ({
  inserts: table.inserts.map(({ values }) => values),
  rows: Object.fromEntries([...table.changes.rows].map(([id, change]) => [id, change.type === "update" ? change.set : change.type]).sort()),
});

test("whatever order the answers come in, it is as if each action had been done at once or not at all", async () => {
  let seed = 1;
  const random = (below: number) => (seed = (seed * 48_271) % 2_147_483_647) % below;
  const ends = { done: 0, refused: 0 };
  for (let round = 0; round < 100; round++) {
    show(4);
    /** Opens the way for a page. */
    const gates = new Map<number, () => void>();
    const doors = [1, 2, 3].map((page) => new Promise<void>((open) => gates.set(page, open)));
    const rowsAt = (offset: number) => {
      const lines = [...Array.from({ length: PAGE }, (_, i) => row(offset + i)), { type: "tx", state: "auto" }];
      return new Response(lines.map((line) => `${JSON.stringify(line)}\n`).join(""));
    };
    vi.stubGlobal("fetch", async (url: string) => {
      const offset = Number(new URL(url, "http://x").searchParams.get("offset"));
      await doors[offset / PAGE - 1];
      return rowsAt(offset);
    });
    const open = async (page: number) => {
      gates.get(page)!();
      gates.delete(page);
      for (let i = 0; i < 4; i++) await soon();
    };

    const steps: Step[] = [];
    const work: Promise<void>[] = [];
    for (let i = 0; i < 7; i++) {
      const kind = Object.keys(MIXED)[random(Object.keys(MIXED).length)]!;
      const [top, left] = [random(8), A + random(2)];
      const isOne = kind === "typing" || kind === "undo";
      const bottom = isOne ? top : random(4) * PAGE + 8 + random(4);
      // Taking back a cell without a change takes back its whole row, which depends on what has arrived by then.
      if (kind === "undo" && !(table.state(result, top) === "removed" || top < table.inserts.length || table.value(result, top, left) !== undefined)) continue;
      const step = { kind, from: placed(top), to: placed(bottom), left, right: isOne || left === B ? left : A + random(2), text: `${kind} ${i}` };
      steps.push(step);
      work.push(take(step));
      await soon();
      if (gates.size && !random(3)) await open([...gates.keys()][random(gates.size)]!);
    }
    for (const page of [...gates.keys()]) await open(page);
    await Promise.all(work);
    const now = staged();
    expect((table as unknown as { waiting: Set<unknown> }).waiting.size).toBe(0);

    // The same without a wait, in the order that they were asked for, and without those that did nothing.
    show(4);
    vi.stubGlobal("fetch", async (url: string) => rowsAt(Number(new URL(url, "http://x").searchParams.get("offset"))));
    for (const step of steps) {
      ends[step.end === "done" ? "done" : "refused"]++;
      if (step.end === "done") await take({ ...step });
    }
    expect(now, `round ${round}: ${JSON.stringify(steps)}`).toEqual(staged());
  }
  // Otherwise the mix would prove little.
  expect(Math.min(ends.done, ends.refused)).toBeGreaterThan(100);
}, 60_000);

import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { app, ask } from "./app.svelte";
import type { CatalogObject } from "./catalog.svelte";
import { prepare } from "./export";
import { Cells } from "./grid/cells.svelte";
import { copy } from "./grid/copy";
import { GridState } from "./grid/state.svelte";
import { leaving } from "./leaving.svelte";
import { Result } from "./result.svelte";
import { Tab } from "./tab.svelte";

// What a page has, and these modules look for when they are loaded.
vi.hoisted(() => Object.assign(globalThis, { addEventListener() {}, localStorage: { getItem: () => null, setItem() {} } }));
vi.mock("./layout.svelte", () => ({ layout: { results: true }, setLayout() {} }));
vi.mock("./grid/clipboard", async (original) => ({ ...(await original()), copyLater: async (text: Promise<string>) => !!(await text), remember() {} }));
vi.mock("./history.svelte", () => ({ history: { changed() {} } }));
vi.mock("./app.svelte", async () => {
  const { Attention } = await import("./attention.svelte");
  const app = Object.assign(new Attention(), { fileNotice: null, exportPanel: null, connectionId: null });
  return { app, ask: vi.fn(async () => true), report: vi.fn() };
});

/** What was asked of the server, and how to answer the latest of each. */
let sent: string[];
let answer: Record<string, () => Promise<void>>;
/** Of the requests for the rows of the table. */
let bodies: { filter: string | null; sort: { column: string } | null }[];
let tab: Tab;
let result: Result;

beforeEach(() => {
  vi.useFakeTimers();
  sent = [];
  answer = {};
  bodies = [];
  vi.mocked(ask).mockClear();
  tab = new Tab({ id: "t", connectionId: "c", title: "t", sql: "", revision: 0, object: { oid: 1, kind: "table", schema: "public", name: "t" } as CatalogObject });
  result = new Result("select 1", tab);
  Object.assign(result, { resultId: 7, columns: [{ name: "a", typeName: "text" }] });
  result.finish(Array.from({ length: 500 }, () => [{ short: "a", bytes: 9_999 }]), "more", 500, 1, true);
  tab.results = [result];
  tab.shown = result;
  vi.stubGlobal("document", { activeElement: null, body: {} });
  vi.stubGlobal("fetch", (url: string, { signal, body }: { signal?: AbortSignal; body?: string } = {}) => {
    const what = new URL(url, "http://localhost").pathname.split("/").at(-1)!;
    if (signal?.aborted) return Promise.reject(signal.reason);
    sent.push(what);
    if (what === "table") bodies.push(JSON.parse(body!));
    return new Promise((resolve, reject) => {
      signal?.addEventListener("abort", () => reject(signal.reason));
      const text = { cancel: "", explain: '{"plan":""}', count: '{"count":2000}', cell: '{"value":""}', cells: '{"values":[["long"]]}', exports: '{"key":"k"}', rows: '["a","7"]\n["a","7"]\n{"type":"tx","state":"auto"}\n' }[what];
      answer[what] = async () => {
        resolve(what === "apply" ? new Response(null, { status: 204 }) : new Response(text ?? '{"type":"tx","state":"auto"}\n'));
        await vi.advanceTimersByTimeAsync(50);
      };
    });
  });
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

/** Loading can be stopped as soon as it is shown. */
const SHOWN = 400;
const later = (ms: number) => vi.advanceTimersByTimeAsync(ms);

function copyCell() {
  const selection = { range: { top: 0, bottom: 0, left: 0, right: 0 }, places: () => [0] };
  return copy({ of: { tab, result }, cells: new Cells({ tab, result }), selection } as unknown as GridState);
}

/** Pastes two rows, of which the second one is not here yet. */
function pasteRows(top = 499) {
  result.total = 2000;
  Object.assign(tab.table!, { editable: true, meta: { columns: [{ name: "a", writable: true }], primaryKey: ["a"] } });
  const grid = new GridState({ tab, result, table: tab.table }, "grid");
  result.grid = grid.tools;
  grid.selection.move(top, 0, false);
  return grid.paste("x\ny");
}

/** Everything that Postgres does for a tab. */
const works: Record<string, () => Promise<unknown>> = {
  run: () => tab.run("select 2"),
  table: () => tab.table!.load(),
  refine: () => tab.refine(result, result.refinement),
  explain: () => tab.explain("select 2", 0, true),
  rows: () => result.pages.fetch(500, 501),
  "rows of a paste": () => pasteRows(),
  count: () => result.count(tab),
  cell: () => new Cells({ tab, result }).open(0, 0),
  cells: () => copyCell(),
  exports: () => prepare(tab, result, { format: "csv" }),
  "exports of a part": () => prepare(tab, result, { format: "csv" }, { part: { first: 0, rows: 1, added: 0, columns: [0] } }),
  apply: () => tab.table!.apply(),
};

for (const [name, begin] of Object.entries(works)) {
  test(`a stop whose answer is late does not reach what comes next: ${name}`, async () => {
    const first = result.count(tab);
    await later(SHOWN);
    const stop = tab.cancel();
    await later(50);
    await answer.count!();
    await first;
    const next = begin().catch(() => {});
    await later(1000);
    expect(sent).toEqual(["count", "cancel"]);
    await answer.cancel!();
    await stop;
    await later(1000);
    const what = name.split(" ")[0]!;
    expect(sent).toEqual(["count", "cancel", what]);
    await answer[what]!();
    if (name === "apply") await answer.table!();
    await next;
  });
}

test("a stop ends with the run that it was for", async () => {
  const first = tab.run("select 1");
  const stop = tab.cancel();
  await later(50);
  expect(tab.stopping).toBe(true);
  await answer.run!();
  await first;
  const next = tab.run("select 2");
  await later(50);
  expect([tab.running, tab.stopping]).toEqual([true, false]);
  await answer.cancel!();
  await stop;
  await later(1000);
  expect(sent).toEqual(["run", "cancel", "run"]);
  expect([tab.running, tab.stopping]).toEqual([true, false]);

  // It can be stopped itself, as often as that takes.
  const again = tab.cancel();
  await later(50);
  await answer.cancel!();
  await later(500);
  expect(sent).toEqual(["run", "cancel", "run", "cancel", "cancel"]);
  expect(tab.stopping).toBe(true);
  await answer.run!();
  await answer.cancel!();
  await Promise.all([next, again]);
  expect(tab.stopping).toBe(false);
});

for (const [name, begin] of Object.entries(works)) {
  test(`what is stopped before it was sent ends at once, and is never sent: ${name}`, async () => {
    const first = result.count(tab);
    await later(SHOWN);
    const stop = tab.cancel();
    await later(50);
    await answer.count!();
    await first;
    const ended = vi.fn();
    const next = begin().then(ended, ended);
    await later(50);
    expect(ended).not.toHaveBeenCalled();
    expect(tab.canStop).toBe(true);
    const again = tab.cancel();
    await later(50);
    // Also without the answer to the first stop.
    expect(ended).toHaveBeenCalled();
    const said = [ended.mock.calls[0]![0]?.message, tab.failure?.text, result.problem, tab.table!.failed?.message];
    const own: Record<string, string> = { cells: "Nothing was copied, because it was stopped.", "rows of a paste": "Nothing was pasted, because it was stopped.", apply: "Stopped. Nothing was applied." };
    expect(said).toContain(own[name] ?? "Cancelled before this statement ran.");
    expect([tab.running, tab.stopping, tab.canStop]).toEqual([false, false, false]);
    // Of changes that were never sent, everybody knows the end.
    expect(tab.table!.unsure).toBeNull();
    await answer.cancel!();
    await Promise.all([stop, next, again]);
    await later(1000);
    expect(sent).toEqual(["count", "cancel"]);
    // The result is as it was.
    expect(result.expired).toBe(false);
  });
}

test.each(["run", "refine"])("a %s that is stopped before it was sent counts as cancelled", async (name) => {
  const first = tab.run("select 1");
  const stop = tab.cancel();
  await later(50);
  await answer.run!();
  await first;
  void works[name]!();
  void tab.cancel();
  await later(50);
  expect([tab.running, tab.cancelled]).toEqual([false, true]);
  await answer.cancel!();
  await stop;
});

test("what begins while a stop goes on waits for its end", async () => {
  const first = result.count(tab);
  await later(SHOWN);
  const stop = tab.cancel();
  await later(50);
  const next = result.pages.fetch(500, 501);
  await answer.cancel!();
  await later(500);
  // It would wait in the server for the count, and get the last request that was meant for that.
  expect(sent).toEqual(["count", "cancel", "cancel"]);
  await answer.count!();
  await answer.cancel!();
  await Promise.all([first, stop]);
  await later(500);
  expect(sent).toEqual(["count", "cancel", "cancel", "rows"]);
  await answer.rows!();
  await next;
});

test("a stop ends the copy that waits, and not the next one", async () => {
  const first = result.count(tab);
  await later(SHOWN);
  const stopped = expect(copyCell()).rejects.toThrow("Nothing was copied, because it was stopped.");
  const stop = tab.cancel();
  await later(50);
  const next = copyCell();
  await answer.count!();
  await answer.cancel!();
  await Promise.all([first, stop, stopped]);
  await later(50);
  expect(sent).toEqual(["count", "cancel", "cells"]);
  await answer.cells!();
  await next;
});

test("what still waits for the answer to a stop is not sent when the tab is closed", async () => {
  const first = tab.run("select 1");
  const stop = tab.cancel();
  await later(50);
  await answer.run!();
  await first;
  const next = tab.run("delete from t");
  tab.leave();
  await answer.cancel!();
  await Promise.all([stop, next]);
  await later(1000);
  expect(sent).toEqual(["run", "cancel"]);
});

/** What was asked for with each load of the rows. */
const loads = () => bodies.map(({ filter, sort }) => [filter, sort?.column ?? null]);

test("of several reloads at once the last one loads, with the changes of all", async () => {
  const table = tab.table!;
  void table.load();
  await later(50);
  const all: Promise<void>[] = [];
  const clicks = [() => table.reload({ filter: "one" }), () => table.nextSort("a"), () => table.nextSort("a"), () => table.reload({ filter: "two" })];
  for (const click of clicks) {
    all.push(click());
    await later(10);
  }
  // The rows that are on their way are not those of a new filter.
  expect([table.filter, table.sort]).toEqual(["", null]);
  await answer.table!();
  for (let i = 0; i < 5; i++) await answer.cancel!();
  await later(500);
  expect(loads()).toEqual([[null, null], ["two", "a"]]);
  expect([table.filter, table.sort]).toEqual(["two", { column: "a", descending: true }]);
  await answer.table!();
  await Promise.all(all);
  expect(tab.running).toBe(false);
});

test("a reload stops the load of an earlier one that has begun", async () => {
  const table = tab.table!;
  const first = table.reload({ filter: "one" });
  await later(50);
  const last = table.reload({ filter: "two" });
  await later(50);
  await answer.table!();
  await answer.cancel!();
  await later(500);
  expect(loads()).toEqual([["one", null], ["two", null]]);
  await answer.table!();
  await Promise.all([first, last]);
  expect(table.filter).toBe("two");
});

test("applied changes do not bring back the rows of an older filter", async () => {
  const table = tab.table!;
  const applied = table.apply();
  await later(50);
  const reloaded = table.reload({ filter: "one" });
  await later(50);
  // They were saved before the stop that the reload asked for.
  await answer.apply!();
  await answer.cancel!();
  for (let i = 0; i < 3 && loads().at(-1)?.[0] !== "one"; i++) {
    await answer.table!();
    await answer.cancel!();
    await later(500);
  }
  expect(loads().at(-1)).toEqual(["one", null]);
  await answer.table!();
  await Promise.all([applied, reloaded]);
  expect([table.saved, table.filter, tab.failure]).toEqual([true, "one", null]);
});

test("a reload also stops what begins while it waits", async () => {
  const table = tab.table!;
  const applied = table.apply();
  const counted = result.count(tab);
  await later(SHOWN);
  const reloaded = table.reload({ filter: "one" });
  await later(50);
  await answer.count!();
  // Nothing runs any more, so the changes load the rows as they were.
  await answer.apply!();
  await answer.cancel!();
  await answer.table!();
  await answer.cancel!();
  await later(500);
  expect(loads()).toEqual([[null, null], ["one", null]]);
  await answer.table!();
  await Promise.all([applied, counted, reloaded]);
  expect([table.filter, tab.failure]).toEqual(["one", null]);
});

/** A reload that waits for the answer to a stop, while a count was stopped by it. */
async function waitingReload() {
  const counted = result.count(tab);
  await later(SHOWN);
  const reloaded = tab.table!.reload({ filter: "one" });
  await later(50);
  await answer.count!();
  await counted;
  // Not the promise itself, or whoever waits for this would wait for the reload.
  return { reloaded };
}

test("a reload that waits asks before it drops what was changed meanwhile", async () => {
  const table = tab.table!;
  const { reloaded } = await waitingReload();
  table.add();
  vi.mocked(ask).mockResolvedValueOnce(false);
  await answer.cancel!();
  await reloaded;
  expect(ask).toHaveBeenCalledOnce();
  expect([table.count, table.filter, loads()]).toEqual([1, "", []]);

  vi.mocked(ask).mockResolvedValueOnce(true);
  const again = table.reload({ filter: "two" });
  await later(50);
  await answer.table!();
  await again;
  // It was asked before anything waited, so once is enough.
  expect(ask).toHaveBeenCalledTimes(2);
  expect([table.count, table.filter]).toEqual([0, "two"]);
});

test("a reload ends a paste that waits, and one that begins while the reload waits writes nothing", async () => {
  const counted = result.count(tab);
  await later(SHOWN);
  const first = pasteRows().catch((e: Error) => e.message);
  const reloaded = tab.table!.reload({ filter: "one" });
  await later(50);
  await answer.rows!();
  expect(await first).toBe("Nothing was pasted, because it was stopped.");
  const next = pasteRows(999).catch((e: Error) => e.message);
  await answer.count!();
  await counted;
  await answer.cancel!();
  await later(50);
  // It was sent only when the stop was over, as the load was.
  expect(sent).toEqual(["count", "rows", "cancel", "table", "rows"]);
  await answer.rows!();
  expect(await next).toBe("Nothing was pasted, because the rows changed meanwhile.");
  await answer.table!();
  await reloaded;
  expect([tab.table!.count, tab.table!.filter, loads()]).toEqual([0, "one", [["one", null]]]);
  // Nothing was lost, so nobody was asked.
  expect(ask).not.toHaveBeenCalled();
});

test("a reload that waits asks before it stops what is being applied by then", async () => {
  const table = tab.table!;
  const { reloaded } = await waitingReload();
  table.add();
  const applied = table.apply();
  vi.mocked(ask).mockResolvedValueOnce(false);
  await answer.cancel!();
  await reloaded;
  expect(vi.mocked(ask).mock.calls[0]![0]).toMatchObject({ title: "Stop applying 1 change?" });
  await answer.apply!();
  await answer.table!();
  await applied;
  expect([table.saved, sent.filter((what) => what === "cancel")]).toEqual([true, ["cancel"]]);
});

test("changes that are being applied are shown as stopping", async () => {
  const table = tab.table!;
  void table.apply();
  await later(50);
  expect([tab.canStop, tab.stopping]).toEqual([true, false]);
  void tab.cancel();
  await later(50);
  expect([sent, tab.stopping]).toEqual([["apply", "cancel"], true]);
  await answer.apply!();
  expect(tab.stopping).toBe(false);
  expect(app.notice).toBe("The changes to t were applied before they could be stopped.");
});

test("a reload that waits also asks when what it may drop is being applied by then", async () => {
  const table = tab.table!;
  table.add();
  const { reloaded } = await waitingReload();
  const applied = table.apply();
  vi.mocked(ask).mockResolvedValueOnce(false);
  await answer.cancel!();
  await reloaded;
  expect(ask).toHaveBeenCalledTimes(2);
  await answer.apply!();
  await answer.table!();
  await applied;
  expect([table.saved, sent.filter((what) => what === "cancel")]).toEqual([true, ["cancel"]]);
});

test("a reload that waits asks nothing about a tab that is closed", async () => {
  const table = tab.table!;
  const { reloaded } = await waitingReload();
  table.add();
  await tab.leave();
  await answer.cancel!();
  await reloaded;
  expect(ask).not.toHaveBeenCalled();
  expect(loads()).toEqual([]);
});

test("changes that are saved after their tab was closed load nothing, and are forgotten", async () => {
  const table = tab.table!;
  table.add();
  const applied = table.apply();
  await later(50);
  const left = tab.leave();
  await answer.apply!();
  await Promise.all([left, applied]);
  await later(1000);
  expect([table.saved, table.count, loads(), tab.failure]).toEqual([true, 0, [], null]);
});

test.each(["closed", "stopped for a logout"])("changes that were not sent yet never are when their tab is %s", async (how) => {
  const table = tab.table!;
  const counted = result.count(tab);
  await later(SHOWN);
  const stop = tab.cancel();
  await later(50);
  await answer.count!();
  await counted;
  table.add();
  const applied = table.apply();
  // It ends at once, and not only after five seconds.
  const left = how === "closed" ? tab.leave() : tab.stopApplying();
  await later(50);
  await left;
  await applied;
  expect([table.isOpen, table.failed?.message, table.count]).toEqual([false, "Stopped. Nothing was applied.", 1]);
  await answer.cancel!();
  await stop;
  await later(1000);
  expect(sent).toEqual(["count", "cancel"]);
});

test("what begins after applying was stopped for a logout waits for the answer", async () => {
  const table = tab.table!;
  const applied = table.apply();
  await later(50);
  void tab.stopApplying();
  await later(50);
  // The logout has failed, and the user goes on.
  table.giveUp();
  await applied;
  void table.apply();
  await later(1000);
  expect(sent).toEqual(["apply", "cancel"]);
  await answer.cancel!();
  await later(50);
  expect(sent).toEqual(["apply", "cancel", "apply"]);
});

test("nothing is applied when its connection has begun to go away while it waited", async () => {
  const counted = result.count(tab);
  await later(SHOWN);
  const stop = tab.cancel();
  await later(50);
  await answer.count!();
  await counted;
  const applied = tab.table!.apply();
  let end = () => {};
  const gone = leaving.during(() => new Promise<void>((done) => (end = done)));
  await answer.cancel!();
  await Promise.all([stop, applied]);
  expect(sent).toEqual(["count", "cancel"]);
  expect(tab.table!.failed?.message).toBe("Nothing can be applied now, because you are being logged out.");
  end();
  await gone;
});

test("applied changes do not stop an export", async () => {
  tab.exporting = true;
  const applied = tab.table!.apply();
  await later(50);
  await answer.apply!();
  await answer.table!();
  await applied;
  expect(sent).toEqual(["apply", "table"]);
});

test("a load that cannot begin says so, and changes nothing", async () => {
  const table = tab.table!;
  const first = table.load();
  await expect(table.load({ filter: "one" })).rejects.toThrow("The rows were not loaded, because something else still runs in this tab.");
  expect([table.filter, loads()]).toEqual(["", [[null, null]]]);
  await answer.table!();
  await first;
});

test("a stop also ends a reload that waits", async () => {
  const table = tab.table!;
  const first = table.load();
  await later(50);
  const next = table.reload({ filter: "one" });
  await later(50);
  const stopped = tab.cancel();
  await answer.table!();
  for (let i = 0; i < 3; i++) await answer.cancel!();
  await Promise.all([first, next, stopped]);
  await later(1000);
  expect([loads(), table.filter]).toEqual([[[null, null]], ""]);
  // What is asked for after that has nothing of it.
  const sorted = table.nextSort("a");
  await later(50);
  await answer.table!();
  await sorted;
  expect(loads().at(-1)).toEqual([null, "a"]);
});

test("a reload can be stopped as long as it waits, also when nothing runs any more", async () => {
  const table = tab.table!;
  const first = table.load();
  await later(50);
  const next = table.reload({ filter: "one" });
  await later(50);
  await answer.table!();
  // The first load has ended, and only the answer to its stop is missing.
  expect([tab.running, tab.canStop]).toEqual([false, true]);
  await tab.cancel();
  expect(tab.canStop).toBe(false);
  await answer.cancel!();
  await Promise.all([first, next]);
  await later(1000);
  expect(loads()).toEqual([[null, null]]);
});

test("a stop of what loads after applying does not bring the applied changes back", async () => {
  const table = tab.table!;
  table.add();
  const applied = table.apply();
  await later(50);
  void tab.browse({ schema: "public", table: "t", filter: null, sort: null });
  await answer.apply!();
  expect(table.count).toBe(0);
  const stopped = tab.cancel();
  await answer.table!();
  for (let i = 0; i < 3; i++) await answer.cancel!();
  await Promise.all([applied, stopped]);
  await later(1000);
  expect([table.count, loads().length]).toEqual([0, 1]);
});

test("applied changes are gone also when the rows cannot be loaded again", async () => {
  const table = tab.table!;
  table.add();
  const applied = table.apply();
  await later(50);
  void tab.browse({ schema: "public", table: "t", filter: null, sort: null });
  await later(50);
  const reached = fetch;
  vi.stubGlobal("fetch", (url: string, init?: RequestInit) =>
    url.endsWith("/cancel") ? Promise.reject(new TypeError("Failed to fetch")) : reached(url, init));
  const failed = expect(applied).rejects.toThrow();
  await answer.apply!();
  await failed;
  expect([table.count, loads().length]).toEqual([0, 1]);
});

test("a reload that waits when its tab is closed loads nothing", async () => {
  const first = tab.table!.load();
  await later(50);
  const next = tab.table!.reload({ filter: "one" });
  await later(50);
  await answer.table!();
  tab.leave();
  await answer.cancel!();
  await Promise.all([first, next]);
  await later(1000);
  expect(loads()).toEqual([[null, null]]);
});

test("a stop that nobody answers does not keep the tab waiting for ever", async () => {
  const limit = new AbortController();
  const timeout = vi.spyOn(AbortSignal, "timeout").mockReturnValue(limit.signal);
  const first = tab.run("select 1");
  const stop = tab.cancel();
  const failed = expect(stop).rejects.toThrow("Rustgres is not answering.");
  await later(50);
  // The server itself waits for Postgres for 10 seconds.
  expect(timeout.mock.calls[0]![0]).toBeGreaterThan(10_000);
  await answer.run!();
  await first;
  const next = tab.run("select 2");
  await later(1000);
  expect(sent).toEqual(["run", "cancel"]);
  limit.abort(new DOMException("The operation timed out.", "TimeoutError"));
  await failed;
  await later(50);
  expect(sent).toEqual(["run", "cancel", "run"]);
  await answer.run!();
  await next;
});

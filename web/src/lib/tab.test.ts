import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { Cell, StreamItem } from "./api";
import { app } from "./app.svelte";
import { incomplete } from "./export";
import { Tab } from "./tab.svelte";

// What a page has, and these modules look for when they are loaded.
vi.hoisted(() => Object.assign(globalThis, { addEventListener() {}, localStorage: { getItem: () => null, setItem() {} } }));
vi.mock("./layout.svelte", () => ({ layout: { results: true }, setLayout() {} }));
vi.mock("./history.svelte", () => ({ history: { changed() {} } }));
vi.mock("./app.svelte", () => ({ app: { notice: null, fileNotice: null, exportPanel: null, connectionId: null }, ask: vi.fn(), report: vi.fn() }));

const BROKE_OFF = "The answer of Rustgres broke off, or something else answered in its place.";
const rows = (first: number, count: number): Cell[][] => Array.from({ length: count }, (_, i) => [String(first + i)]);
const statement: StreamItem = { type: "statement", index: 0, start: 0, end: 8, sql: "select 1", ddl: false };
const columns = (resultId: number): StreamItem => ({ type: "columns", index: 0, resultId, columns: [{ name: "a", typeName: "int4" }] });
const done = (count: number, end: "all" | "more"): StreamItem => ({ type: "done", index: 0, rows: count, ms: 1, end, open: true });
const tx: StreamItem = { type: "tx", state: "auto" };

let answers: StreamItem[][];
let tab: Tab;

beforeEach(() => {
  answers = [];
  app.notice = null;
  tab = new Tab({ id: "t", connectionId: "c", title: "query1", sql: "select 1", revision: 0 });
  vi.stubGlobal("fetch", async () => new Response(answers.shift()!.map((item) => `${JSON.stringify(item)}\n`).join("")));
});
afterEach(() => vi.unstubAllGlobals());

/** Runs a query of which the first 500 rows are here, and Postgres holds the rest. */
async function opened() {
  answers.push([statement, columns(7), ...rows(1, 500), done(500, "more"), tx]);
  await tab.run("select 1", 0);
  return tab.shown!;
}

test("a page that breaks off is no page, and is asked for again", async () => {
  const result = await opened();
  answers.push(rows(501, 3));
  await expect(result.pages.fetch(500, 502)).rejects.toThrow(BROKE_OFF);
  expect(app.notice).toBe(BROKE_OFF);
  expect(result.row(500)).toBeUndefined();
  expect([result.known, result.total, result.expired]).toEqual([500, undefined, false]);
  // When it is closed later, a part is not taken for the whole.
  result.expired = true;
  expect(incomplete(result)).toMatchObject({ rows: 500 });
  result.expired = false;
  answers.push([...rows(501, 3), done(3, "all"), tx]);
  await result.pages.fetch(500, 502);
  expect([result.known, result.total]).toEqual([503, 503]);
});

test("a page that is refused for a moment leaves the result open", async () => {
  const result = await opened();
  const error = { kind: "rejected" as const, message: "Try again in a moment.", detail: null, hint: null, sqlstate: null, position: null };
  answers.push([{ type: "failed", index: 0, error, ms: 1 }, tx]);
  await expect(result.pages.fetch(500, 502)).rejects.toThrow("Try again in a moment.");
  expect(result.expired).toBe(false);
  answers.push([{ type: "failed", index: 0, error: { ...error, kind: "sql" }, ms: 1 }, tx]);
  await expect(result.pages.fetch(500, 502)).rejects.toThrow();
  expect(result.expired).toBe(true);
});

test("a page without rows that breaks off does not tell how many rows there are", async () => {
  const result = await opened();
  answers.push([]);
  await expect(result.pages.fetch(500, 500)).rejects.toThrow(BROKE_OFF);
  expect(result.total).toBeUndefined();
});

test("rows that break off while they are read again leave the old ones, and say so", async () => {
  const result = await opened();
  for (const answer of [[columns(8), ...rows(1, 2)], [columns(8), ...rows(1, 2), done(2, "all")], []]) {
    answers.push(answer);
    await tab.refine(result, result.refinement);
    expect(tab.shown).toBe(result);
    expect(result.problem).toBe(BROKE_OFF);
    expect(tab.running).toBe(false);
  }
  answers.push([columns(9), ...rows(1, 2), done(2, "all"), tx]);
  await tab.refine(result, result.refinement);
  expect(tab.shown).toMatchObject({ resultId: 9, end: "all" });
});

test("a run that breaks off says so, and its rows are not taken for all", async () => {
  answers.push([statement, columns(7), ...rows(1, 3)]);
  await tab.run("select 1", 0);
  expect(tab.failure?.text).toBe(BROKE_OFF);
  expect(incomplete(tab.shown!)?.text).toContain(`The query failed before all of its rows were here: ${BROKE_OFF}`);
  // Nothing says what became of the statement.
  answers.push([statement]);
  await tab.run("delete from a", 0);
  expect(tab.failure?.text).toBe(BROKE_OFF);
});

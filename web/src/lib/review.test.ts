import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { app, ask } from "./app.svelte";
import type { GridTools, Result } from "./result.svelte";
import { Tab } from "./tab.svelte";
import type { Table } from "./table.svelte";

// What a page has, and these modules look for when they are loaded.
vi.hoisted(() => Object.assign(globalThis, { addEventListener() {}, localStorage: { getItem: () => null, setItem() {} } }));
vi.mock("./layout.svelte", () => ({ layout: { results: true }, setLayout() {} }));
vi.mock("./history.svelte", () => ({ history: { changed() {} } }));
vi.mock("./acts", () => ({ nextAct: () => act.signal }));
vi.mock("./app.svelte", () => ({ app: { notice: null, connectionId: null }, ask: vi.fn(async () => true), report: vi.fn() }));

const EDITED = "The review was not opened, because more was edited meanwhile. Choose Review again when you are done.";

/** The next thing that the user does. */
let act = new AbortController();
/** The previews that wait for their answer, oldest first. */
let waiting: ((sql: string[] | null) => void)[];
let tab: Tab;
let table: Table;

const result = () => tab.shown as Result;
const settle = () => new Promise((resolve) => setTimeout(resolve));

beforeEach(() => {
  waiting = [];
  act = new AbortController();
  app.notice = null;
  const object = { oid: 1, kind: "table", schema: "public", name: "t" } as Tab["object"];
  tab = new Tab({ id: "t", connectionId: "c", title: "t", sql: "", revision: 0, object });
  table = tab.table!;
  table.meta = { columns: [{ name: "id" }, { name: "a" }], primaryKey: ["id"] } as Table["meta"];
  vi.stubGlobal("fetch", async (url: string) => {
    if (!url.endsWith("/edits/preview")) return new Response("");
    const sql = await new Promise<string[] | null>((answer) => waiting.push(answer));
    return sql ? Response.json({ sql, digest: sql.join(), place: "the database shop" }) : new Response("", { status: 502 });
  });
  table.add();
  table.set(result(), 0, 0, "1", undefined);
});
afterEach(() => vi.unstubAllGlobals());

/** Asks for a review, and does something before its answer is there. */
async function meanwhile(act: () => unknown, sql: string[] | null = ["insert 1"]) {
  const preview = table.preview();
  await settle();
  await act();
  waiting.shift()!(sql);
  await preview;
}

test("a review opens when the changes are still the same", async () => {
  await meanwhile(() => {});
  expect([table.review, app.notice]).toEqual([["insert 1"], null]);

  table.review = null;
  await meanwhile(() => {
    table.set(result(), 0, 0, "2", undefined);
    table.set(result(), 0, 0, "1", undefined);
  });
  expect([table.review, app.notice]).toEqual([["insert 1"], null]);
});

test("a review does not open without what was edited meanwhile", async () => {
  await meanwhile(() => table.set(result(), 0, 1, "more", undefined));
  expect([table.review, app.notice]).toEqual([null, EDITED]);
});

test("a review does not open with a change that was undone meanwhile", async () => {
  table.add();
  await meanwhile(() => table.undo(result(), 1, 0));
  expect([table.review, app.notice]).toEqual([null, EDITED]);

  // Nothing is left, so there is nothing to choose again.
  app.notice = null;
  await meanwhile(() => table.undo(result(), 0, 0));
  expect([table.count, table.review, app.notice]).toEqual([0, null, null]);
});

test("a review does not open once the rows were read again", async () => {
  await meanwhile(() => table.reload());
  expect(ask).toHaveBeenCalled();
  expect([table.count, table.review, app.notice]).toEqual([0, null, null]);
});

test("only the last review that was asked for opens", async () => {
  const [first, second] = [table.preview(), table.preview()];
  await settle();
  waiting[0]!(["first"]);
  await first;
  expect(table.review).toBeNull();
  waiting[1]!(["second"]);
  await second;
  expect(table.review).toEqual(["second"]);

  // The other way round, the first would open again what the user has left.
  const [third, fourth] = [table.preview(), table.preview()];
  await settle();
  waiting[3]!(["fourth"]);
  await fourth;
  table.review = null;
  waiting[2]!(["third"]);
  await third;
  expect([table.review, app.notice]).toEqual([null, null]);
});

test("a review does not open in a tab that is closed", async () => {
  await meanwhile(() => tab.leave());
  expect([table.review, app.notice]).toEqual([null, null]);
});

test("a review does not take away a cell that is being edited", async () => {
  await meanwhile(() => (tab.shown = { grid: { isEditing: () => true } as GridTools } as Result));
  expect([table.review, app.notice]).toEqual([null, EDITED]);
});

test("why a review failed is said only while it is awaited", async () => {
  await expect(meanwhile(() => {}, null)).rejects.toThrow("The request failed (502).");
  await meanwhile(() => table.reload(), null);
  expect(app.notice).toBeNull();
});

test("a review that comes too late leaves the last failure as it is", async () => {
  const failed = { id: "x", index: 0, message: "refused" };
  await meanwhile(() => {
    table.add();
    table.failed = failed;
  });
  expect(table.failed).toEqual(failed);
});

test("a review takes no key that was meant for something else", async () => {
  await meanwhile(() => {});
  expect([table.late, table.place]).toEqual([false, "the database shop"]);
  table.review = null;
  await meanwhile(() => act.abort());
  expect([table.review, table.late]).toEqual([["insert 1"], true]);
});

test("a review does not take away a field that is typed in", async () => {
  table.isTyping = () => true;
  // The focus went back there from the command that opened the review.
  await meanwhile(() => {});
  expect(table.review).toEqual(["insert 1"]);
  table.review = null;
  await meanwhile(() => act.abort());
  expect([table.review, app.notice]).toEqual([
    null, "The review was not opened, because you are typing in a field that it would replace. Choose Review again when you are done.",
  ]);
});

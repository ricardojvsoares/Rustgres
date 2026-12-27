import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { app } from "./app.svelte";
import { deleteConnection } from "./commands";
import type { Result } from "./result.svelte";
import { Tab } from "./tab.svelte";
import type { Table } from "./table.svelte";
import { tabs } from "./tabs.svelte";

// What a page has, and these modules look for when they are loaded.
vi.hoisted(() => {
  const nothing = { getItem: () => null, setItem() {} };
  Object.assign(globalThis, { addEventListener() {}, localStorage: nothing, document: { addEventListener() {} } });
});
vi.mock("./layout.svelte", () => ({ layout: { results: true }, setLayout() {}, toggleTree() {}, toggleResults() {}, showSidebar() {} }));
vi.mock("./history.svelte", () => ({ history: { changed() {} } }));
vi.mock("./run.svelte", () => ({}));
vi.mock("./export", () => ({}));
vi.mock("./saved.svelte", () => ({ saved: {} }));
vi.mock("./app.svelte", () => ({
  app: { notice: null, connectionId: "c", connections: [], loggedIn: true },
  ask: vi.fn(async () => true), report: vi.fn((work: Promise<unknown>) => void work.catch(() => {})), refreshConnections: async () => {},
  currentConnection() {}, logOut() {}, nextTheme() {}, selectConnection() {},
}));

type Answer = () => Response | Promise<Response>;
const refused = (code: string, message: string, status = 422, pg: unknown = null): Answer => () =>
  Response.json({ error: { code, message, pg }, index: null }, { status });
const lost = refused("apply_unknown", "connection closed", 422, { kind: "connection", message: "connection closed" });
const saved: Answer = () => new Response(null, { status: 204 });
const conflict = refused("row_conflict", "Nothing was applied. This row was changed.", 409);
/** An answer that never comes. */
const never: Answer = () => new Promise(() => {});
const MAYBE = "so the changes may be in the table or not";
const NOBODY = "Nobody knows whether the changes to t were applied. Look into the table.";

/** What the server says to the requests whose path ends like this. */
let answers: Record<string, Answer>;
let sent: string[];
let logOut: () => Promise<void>;

beforeEach(() => {
  answers = {};
  sent = [];
  app.notice = null;
  tabs.list = [];
  logOut = vi.fn(async () => {});
  vi.stubGlobal("fetch", async (url: string, { method }: { method: string }) => {
    const path = url.split("/").at(-1)!;
    sent.push(`${method} ${path}`);
    const answer = answers[method === "DELETE" ? "DELETE" : path];
    if (answer) return answer();
    if (path === "preview") return Response.json({ sql: ["x"], digest: "d" });
    if (path === "table") return new Response(`${JSON.stringify({ type: "tx", state: "auto" })}\n`);
    return method === "PUT" ? Response.json({ revision: 1 }) : new Response(null, { status: 204 });
  });
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

/** A tab of an editable table with stored rows. */
function open(name = "t") {
  const object = { oid: name.charCodeAt(0), kind: "table", schema: "public", name } as Tab["object"];
  tabs.list.push(new Tab({ id: name, connectionId: "c", title: name, sql: "", revision: 0, object }));
  const tab = tabs.list.at(-1)!;
  const table = tab.table!;
  table.meta = { columns: [{ name: "id" }, { name: "a" }], primaryKey: ["id"] } as Table["meta"];
  const result = { row: (index: number) => [String(index), "old", "7"] } as unknown as Result;
  const change = (row: number) => table.set(result, table.inserts.length + row, 1, "new", "old");
  const undo = (row: number) => table.undo(result, table.inserts.length + row, 1);
  const apply = async (answer: Answer) => {
    answers.apply = answer;
    await table.preview();
    await table.apply();
  };
  return { tab, table, change, undo, apply };
}

/** Begins to apply one new row, with an answer that the test gives later. */
async function applying(name?: string) {
  const { tab, table } = open(name);
  let answer!: (answer: Answer) => void;
  const held = new Promise<Answer>((resolve) => (answer = resolve));
  table.add();
  await table.preview();
  answers.apply = async () => (await held)();
  void table.apply();
  return { tab, table, answer };
}

test("every attempt whose end is unknown counts until the rows are read again", async () => {
  const { table, change, undo, apply } = open();
  table.add();
  await apply(lost);
  expect(table.couldRepeat).toBe(true);
  // The first attempt had no such row, which would keep the new one away.
  change(3);
  await apply(lost);
  expect(table.couldRepeat).toBe(true);
  await table.load();
  expect([table.unsure, table.couldRepeat]).toEqual([null, false]);

  table.add();
  change(3);
  await apply(lost);
  change(4);
  await apply(lost);
  expect(table.couldRepeat).toBe(false);
  undo(3);
  expect(table.couldRepeat).toBe(true);
});

test("a new row that was in no such attempt cannot be there twice", async () => {
  const { table, change, undo, apply } = open();
  change(3);
  await apply(lost);
  undo(3);
  table.add();
  expect(table.couldRepeat).toBe(false);
});

test("a later refusal does not hide that an attempt may be saved", async () => {
  const { table, change, apply } = open();
  table.add();
  change(3);
  await apply(lost);
  expect([table.failed, table.unsure?.message]).toEqual([null, expect.stringContaining(MAYBE)]);
  await apply(conflict);
  expect(table.failed?.message).toBe("Nothing was applied. This row was changed.");
  expect(table.unsure?.message).toContain(MAYBE);
  // "Apply" can be pressed again in the same review.
  answers.apply = lost;
  await table.apply();
  expect(table.failed).toBeNull();
});

test.each<[string, Answer, "open" | "refused" | "saved"]>([
  ["a gateway that gave up, in JSON", refused("504", "upstream request timeout", 504), "open"],
  ["a mistake of Rustgres", refused("internal", "disk full", 500), "open"],
  ["a gateway that has too much to do", refused("429", "slow down", 429), "open"],
  ["a refusal that was cut off", () => new Response("<html>", { status: 422 }), "open"],
  ["an empty 200", () => new Response("", { status: 200 }), "open"],
  ["a page in its place", () => new Response("<html>", { status: 200 }), "open"],
  ["no answer", () => Promise.reject(new TypeError("failed to fetch")), "open"],
  ["a request that was too large to pass", () => new Response("<html>", { status: 413 }), "refused"],
  ["a conflict", conflict, "refused"],
  ["a refused statement", refused("postgres", "violates", 422, { kind: "sql", message: "violates" }), "refused"],
  ["a lost login", refused("login_required", "Log in first.", 401), "refused"],
  ["what Rustgres says when all is saved", saved, "saved"],
])("%s", async (_, answer, end) => {
  const { table, apply } = open();
  table.add();
  await apply(answer);
  const found = table.unsure ? "open" : table.failed ? "refused" : "saved";
  expect([found, table.count]).toEqual([end, end === "saved" ? 0 : 1]);
});

test("a logout that fails leaves everything as it was", async () => {
  const { table, answer } = await applying();
  const other = tabs.add(new Tab({ id: "o", connectionId: "c", title: "query1", sql: "select 1", revision: 0 }));
  answers.o = refused("internal", "disk full", 500);
  await expect(tabs.leave(logOut)).rejects.toThrow("disk full");
  expect(logOut).not.toHaveBeenCalled();
  expect(tabs.list).toHaveLength(2);
  // Nobody has asked to stop, so it goes on, and afterwards the rows are read again.
  answer(saved);
  await vi.waitFor(() => expect([table.applying, table.count, table.review]).toEqual([false, 0, null]));
  await other.stopSaving();

  // The server may also refuse only the logout itself.
  answers.apply = saved;
  logOut = vi.fn(() => Promise.reject(new Error("no")));
  table.add();
  await expect(tabs.leave(logOut)).rejects.toThrow("no");
  await table.preview();
  await table.apply();
  expect(table.count).toBe(0);
});

test("an unknown end is told when its tab is dropped", async () => {
  const drops: [string, (tab: Tab) => Promise<void>][] = [
    ["closed", (tab) => tabs.close(tab)],
    ["logged out", () => tabs.leave(logOut)],
    ["deleted", () => deleteConnection({ id: "c", name: "shop" } as never)],
  ];
  for (const [how, drop] of drops) {
    const { tab, table, answer } = await applying();
    const dropped = drop(tab);
    await vi.waitFor(() => expect(sent).toContain("POST cancel"));
    answer(lost);
    await dropped;
    expect([how, table.applying, tabs.list.includes(tab)]).toEqual([how, false, false]);
    await vi.waitFor(() => expect([how, app.notice]).toEqual([how, NOBODY]));

    // Also when that was known before.
    app.notice = null;
    sent = [];
    const second = open();
    second.table.add();
    await second.apply(lost);
    await drop(second.tab);
    await vi.waitFor(() => expect([how, app.notice]).toEqual([how, NOBODY]));
    app.notice = null;
    tabs.list = [];
  }
});

test("the end that comes while the user is asked is told too", async () => {
  const { ask } = await import("./app.svelte");
  const { tab, answer, table } = await applying();
  vi.mocked(ask).mockImplementationOnce(async () => {
    answer(lost);
    await vi.waitFor(() => expect(table.applying).toBe(false));
    return true;
  });
  await tabs.close(tab);
  expect(app.notice).toBe(NOBODY);
});

test("several tables with an unknown end are told together", async () => {
  await applying("a").then(({ answer }) => answer(lost));
  await applying("b").then(({ answer }) => answer(lost));
  await tabs.leave(logOut);
  expect(app.notice).toBe("Nobody knows whether the changes to a and b were applied. Look into the tables.");
});

test("a request to stop that fails is sent again", async () => {
  const { tab, table, answer } = await applying();
  let asked = 0;
  answers.cancel = () => {
    if (++asked === 1) return new Response("", { status: 502 });
    answer(refused("postgres", "Stopped. Nothing was applied.", 422, { kind: "cancelled" }));
    return new Response(null, { status: 204 });
  };
  await tabs.close(tab);
  expect([asked, table.applying, table.isOpen, app.notice]).toEqual([2, false, false, null]);
});

test("a server that does not answer keeps nobody for long", async () => {
  vi.useFakeTimers();
  const gone = async (work: Promise<unknown>) => {
    let done = false;
    const end = work.then(() => "left", (e: Error) => e.message).finally(() => (done = true));
    await vi.advanceTimersByTimeAsync(4_000);
    expect(done).toBe(false);
    await vi.advanceTimersByTimeAsync(2_000);
    expect(done).toBe(true);
    return end;
  };
  answers.cancel = never;
  const first = await applying();
  answers.apply = never;
  expect(await gone(tabs.close(first.tab))).toBe("left");
  expect(app.notice).toBe(NOBODY);

  app.notice = null;
  answers.cancel = () => Promise.reject(new TypeError("failed to fetch"));
  await applying();
  expect(await gone(tabs.leave(logOut))).toBe("left");
  expect([app.notice, tabs.list]).toEqual([NOBODY, []]);

  // Who cannot log out is still logged in, and loses nothing.
  open();
  const STILL = "You are still logged in, because Rustgres does not answer. Try again.";
  expect(await gone(tabs.leave(() => new Promise(() => {})))).toBe(STILL);
  answers.o = never;
  tabs.add(new Tab({ id: "o", connectionId: "c", title: "query1", sql: "select 1", revision: 0 }));
  expect(await gone(tabs.leave(logOut))).toBe(STILL);
  expect(tabs.list).toHaveLength(2);

  // Nobody is asked to stop for ever.
  const before = sent.length;
  await vi.advanceTimersByTimeAsync(60_000);
  expect(sent.slice(before).filter((request) => request === "POST cancel")).toEqual([]);
});

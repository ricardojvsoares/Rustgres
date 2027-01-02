import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { app } from "./app.svelte";
import { deleteConnection } from "./commands";
import { ImportState } from "./import/state.svelte";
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
const cancelled = refused("postgres", "Stopped. Nothing was applied.", 422, { kind: "cancelled", message: "Stopped. Nothing was applied." });
const NOBODY = "Nobody knows whether the changes to t were applied. Look into the table.";

/** What the server says to the requests whose path ends like this. */
let answers: Record<string, Answer>;
let sent: string[];
let logOut: () => Promise<void>;

beforeEach(() => {
  answers = {};
  // What the test before this one still asks for does not count here.
  const mine: string[] = (sent = []);
  app.notice = null;
  tabs.list = [];
  logOut = vi.fn(async () => {});
  vi.stubGlobal("fetch", async (url: string, { method, signal }: { method: string; signal?: AbortSignal }) => {
    const path = url.split("/").at(-1)!;
    mine.push(`${method} ${path}`);
    const answer = answers[method === "DELETE" ? "DELETE" : path];
    // As a real one does.
    if (signal?.aborted) throw signal.reason;
    const givenUp = new Promise<never>((_, fail) => signal?.addEventListener("abort", () => (mine.push("gave up"), fail(signal.reason))));
    givenUp.catch(() => {});
    if (answer) return Promise.race([answer(), givenUp]);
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
  const change = (row: number) => table.set(result, table.inserts.length + row, 1, "new");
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
    sent.length = 0;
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
    answer(cancelled);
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

/** How many of these requests were sent since there were `from`. */
const since = (from: number, request: string) => sent.slice(from).filter((other) => other === request).length;
const pass = (ms: number) => vi.advanceTimersByTimeAsync(ms);
/**
 * Lets time pass until something has happened. The clock here goes on while an answer is on its way, and how far
 * depends on the computer, so a fixed time can be too short.
 */
async function until(happened: () => boolean) {
  for (let i = 0; !happened(); i++) {
    if (i > 2_000) throw new Error("It never happened.");
    await pass(50);
  }
}
async function over<T>(work: Promise<T>): Promise<T> {
  let ended = false;
  const end = () => void (ended = true);
  work.then(end, end);
  await until(() => ended);
  return work;
}
const SAVED = "The changes to t were applied before they could be stopped.";

for (const [end, answer, said] of [
  ["stopped", cancelled, "The changes to t were not applied."],
  ["saved", saved, SAVED],
  ["lost", lost, NOBODY],
] as const) {
  test(`changes that take long to arrive are asked to stop until they end: ${end}`, async () => {
    vi.useFakeTimers();
    const { tab, answer: arrive } = await applying();
    const closed = tabs.close(tab);
    // The user goes on.
    await over(closed);
    expect([tabs.list.includes(tab), app.notice]).toEqual([false, NOBODY]);
    const before = sent.length;
    await until(() => since(before, "POST cancel") > 40);
    // Without its session, nobody could stop them once they are there.
    expect(since(0, "DELETE t")).toBe(0);
    arrive(answer);
    await until(() => sent.includes("DELETE t"));
    expect([app.notice, since(0, "DELETE t"), since(0, "POST table")]).toEqual([said, 1, 0]);
    const after = sent.length;
    await pass(10_000);
    expect(since(after, "POST cancel")).toBe(0);
  });
}

test("logging out gives up the request of changes that did not end, also of a tab that was closed", async () => {
  vi.useFakeTimers();
  const closed = await applying("a");
  await over(tabs.close(closed.tab));
  app.notice = null;
  const { table } = await applying("b");
  const left = tabs.leave(async () => void sent.push("logout"));
  await over(left);
  expect(sent.filter((what) => /^(gave|logout)/.test(what))).toEqual(["gave up", "gave up", "logout"]);
  expect([closed.table.applying, table.applying]).toEqual([false, false]);
  expect(app.notice).toBe("Nobody knows whether the changes to b were applied. Look into the table.");
  const after = sent.length;
  await pass(10_000);
  expect(sent.slice(after).filter((request) => request !== "DELETE a")).toEqual([]);
});

test("after a logout that failed, the review says that the end is unknown", async () => {
  vi.useFakeTimers();
  const { tab, table } = await applying();
  const left = tabs.leave(() => Promise.reject(new Error("no")));
  const failed = expect(left).rejects.toThrow(/^no$/);
  await over(failed);
  expect([table.unsure?.message, table.review, tab.closed, tabs.list.length]).toEqual([expect.stringContaining(MAYBE), ["x"], false, 1]);

  // Giving up that request does not give up the next one.
  answers.apply = saved;
  await table.apply();
  expect([table.saved, since(0, "POST apply")]).toEqual([true, 2]);
});

test("a tab that was left by logging out asks for nothing any more", async () => {
  const { tab, table, answer } = await applying();
  // This answer comes although nobody waits for it.
  table.giveUp = () => {};
  vi.useFakeTimers();
  const left = tabs.leave(logOut);
  await over(left);
  const before = sent.length;
  answer(saved);
  await pass(100);
  expect([tab.closed, since(before, "POST table")]).toEqual([true, 0]);
});

const drops: [string, () => Promise<void>][] = [
  ["logging out", () => tabs.leave(logOut)],
  ["deleting the connection", () => deleteConnection({ id: "c", name: "shop" } as never)],
];
for (const [how, drop] of drops) {
  test(`nothing new is applied while ${how} waits, and all works again when it fails`, async () => {
    vi.useFakeTimers();
    await applying("a");
    const b = open("b");
    let fail!: () => void;
    const held = new Promise<never>((_, no) => (fail = () => no(new TypeError("failed to fetch"))));
    logOut = () => held;
    answers.DELETE = () => held;
    const failed = expect(drop()).rejects.toThrow();
    const attempt = async (table: Table) => {
      const before = since(0, "POST apply");
      table.add();
      answers.apply = saved;
      await table.preview();
      const why = await table.apply().then(() => null, (e: Error) => e.message);
      expect(table.held ?? null).toBe(why);
      return [why, since(0, "POST apply") - before, table.count];
    };
    const HELD = expect.stringMatching(/^Nothing can be applied now, because /);
    await pass(1_000);
    expect(await attempt(b.table)).toEqual([HELD, 0, 1]);
    // The request itself is on its way now. A tab that was opened meanwhile goes away as well.
    await pass(4_500);
    expect(await attempt(open("late").table)).toEqual([HELD, 0, 1]);
    // Another connection stays, unless the user logs out.
    const other = open("other");
    other.tab.connectionId = "d";
    expect(await attempt(other.table)).toEqual(how === "logging out" ? [HELD, 0, 1] : [null, 1, 0]);

    fail();
    await failed;
    expect(b.table.held).toBeUndefined();
    b.table.undo({} as Result, 0, 0);
    expect(await attempt(b.table)).toEqual([null, 1, 0]);
  });

  test(`all ends are told after ${how}`, async () => {
    for (const [first, second, said] of [
      [saved, lost, "The changes to a were applied before they could be stopped.\n\nNobody knows whether the changes to b were applied. Look into the table."],
      [saved, saved, "The changes to a and b were applied before they could be stopped."],
      [lost, cancelled, "Nobody knows whether the changes to a were applied. Look into the table."],
      [cancelled, cancelled, null],
    ] as const) {
      const [a, b] = [await applying("a"), await applying("b")];
      const dropped = drop();
      a.answer(first);
      await vi.waitFor(() => expect(a.table.applying).toBe(false));
      b.answer(second);
      await dropped;
      await new Promise((done) => setTimeout(done, 20));
      expect(app.notice).toBe(said);
      app.notice = null;
      tabs.list = [];
    }
  });

  test(`changes that were saved behind the question are told after ${how}`, async () => {
    const { ask } = await import("./app.svelte");
    const { table, answer } = await applying();
    vi.mocked(ask).mockImplementationOnce(async () => {
      answer(saved);
      await vi.waitFor(() => expect(table.applying).toBe(false));
      return true;
    });
    await drop();
    await vi.waitFor(() => expect(app.notice).toBe(SAVED));
  });

  test(`when ${how} fails, what was saved is told with it`, async () => {
    const { answer } = await applying();
    logOut = () => Promise.reject(new Error("no"));
    answers.DELETE = refused("internal", "no", 500);
    answers.cancel = () => (answer(saved), new Response(null, { status: 204 }));
    await expect(drop()).rejects.toThrow(new Error(`no\n\n${SAVED}`));
    expect(app.notice).toBeNull();
  });
}

test("a message about something else stays", async () => {
  app.notice = "Another one.";
  const { tab, answer } = await applying();
  vi.useFakeTimers();
  const closed = tabs.close(tab);
  await over(closed);
  expect(app.notice).toBe(`Another one.\n\n${NOBODY}`);
  answer(cancelled);
  await pass(10);
  expect(app.notice).toBe("Another one.\n\nThe changes to t were not applied.");
});

test("a server that refuses to stop is asked five times in a second", async () => {
  vi.useFakeTimers();
  const { tab, answer } = await applying();
  answers.cancel = () => new Response("", { status: 502 });
  const closed = tabs.close(tab);
  const began = Date.now();
  await until(() => since(0, "POST cancel") > 10);
  const took = Date.now() - began;
  expect(took).toBeGreaterThanOrEqual(1_900);
  expect(took).toBeLessThan(4_000);
  answer(saved);
  await over(closed);
});

/** An import that was reviewed, in a tab of its own. */
function reviewedImport() {
  const object = { oid: 9, kind: "table", schema: "public", name: "people" } as Table["object"];
  tabs.list.push(new Tab({ id: "i", connectionId: "c", title: "Import", sql: "", revision: 0, view: { kind: "import", schema: "public", object } }));
  const tab = tabs.list.at(-1)!;
  // `open` needs what Svelte does only in a browser.
  const screen: ImportState = Reflect.construct(ImportState, [tab, { kind: "import", schema: "public", object }]);
  tab.importing = screen;
  screen.setFile(new File(["id\n1\n"], "people.csv"));
  screen.step = { name: "review", id: "i", sql: "x", affects: [] };
  return screen;
}

for (const [how, drop] of drops) {
  test(`no import begins while ${how} waits, and it can when that fails`, async () => {
    // Reading a file needs the others.
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    await applying("a");
    let fail!: () => void;
    const gone = new Promise<never>((_, no) => (fail = () => no(new TypeError("failed to fetch"))));
    logOut = () => gone;
    answers.DELETE = () => gone;
    const failed = expect(drop()).rejects.toThrow();
    await pass(1_000);
    const screen = reviewedImport();
    const refused = await Promise.race([screen.run().catch((e: Error) => e.message), pass(100)]);
    expect(refused).toMatch(/^Nothing can be imported now, because /);
    await pass(4_500);
    await expect(screen.run()).rejects.toThrow(screen.held);
    expect([screen.step.name, since(0, "PUT 0"), since(0, "POST finish")]).toEqual(["review", 0, 0]);

    fail();
    await failed;
    expect(screen.held).toBeUndefined();
    answers["0"] = () => Response.json({ rows: 1 });
    answers.finish = () => Response.json({ inserted: 1 });
    await screen.run();
    expect(screen.step).toMatchObject({ name: "end", end: { kind: "saved" } });
  });
}

test("an import still works after a logout that failed", async () => {
  const importing = { busy: false, into: "t", mayLeave: async () => true, take: () => true, cancel: vi.fn(), leave: vi.fn(), stop: vi.fn(async () => {}), end: vi.fn() };
  tabs.list = [new Tab({ id: "i", connectionId: "c", title: "Import", sql: "", revision: 0, view: { kind: "import", schema: "public" } as never })];
  tabs.list[0]!.importing = importing;
  await expect(tabs.leave(() => Promise.reject(new Error("no")))).rejects.toThrow("no");
  expect([importing.stop.mock.calls.length, importing.end.mock.calls.length, importing.leave.mock.calls.length]).toEqual([1, 0, 0]);
  await tabs.leave(logOut);
  expect(importing.end).toHaveBeenCalledOnce();
});

test("deleting a connection waits once for changes that do not end, and asks one at a time", async () => {
  vi.useFakeTimers();
  await applying();
  const deleted = deleteConnection({ id: "c", name: "shop" } as never);
  await over(deleted);
  expect(app.notice).toBe(NOBODY);
  const before = sent.length;
  await pass(4_000);
  expect(since(before, "POST cancel")).toBeLessThan(25);
});

test("changes are stopped again after a logout that failed", async () => {
  const first = await applying();
  answers.cancel = () => (first.answer(cancelled), new Response(null, { status: 204 }));
  await expect(tabs.leave(() => Promise.reject(new Error("no")))).rejects.toThrow("no");
  expect([first.table.applying, first.table.saved]).toEqual([false, false]);
  answers.apply = saved;
  await first.table.apply();
  expect(first.table.saved).toBe(true);

  // What an earlier attempt did is not said of this one.
  first.table.add();
  await first.table.preview();
  let stop!: (answer: Response) => void;
  answers.apply = () => new Promise((resolve) => (stop = resolve));
  void first.table.apply();
  answers.cancel = async () => (stop(await cancelled()), new Response(null, { status: 204 }));
  await tabs.close(first.tab);
  expect([first.table.applying, app.notice]).toEqual([false, null]);
});

test("nothing new is applied while texts are saved for a logout", async () => {
  const { table } = open();
  let release!: (answer: Response) => void;
  answers.o = () => new Promise((resolve) => (release = resolve));
  tabs.add(new Tab({ id: "o", connectionId: "c", title: "query1", sql: "select 1", revision: 0 }));
  const left = tabs.leave(logOut);
  await vi.waitFor(() => expect(sent).toContain("PUT o"));
  table.add();
  await table.preview();
  await expect(table.apply()).rejects.toThrow("because you are being logged out");
  release(Response.json({ revision: 1 }));
  await left;
  expect([app.notice, sent.includes("POST apply")]).toEqual([null, false]);
});

test("changes that are applied behind the question are told too", async () => {
  const { ask } = await import("./app.svelte");
  for (const drop of [() => tabs.leave(logOut), () => deleteConnection({ id: "c", name: "shop" } as never)]) {
    const { table } = open();
    table.add();
    await table.preview();
    answers.apply = lost;
    vi.mocked(ask).mockImplementationOnce(async () => (void table.apply(), true));
    await drop();
    await vi.waitFor(() => expect(app.notice).toBe(NOBODY));
    app.notice = null;
    tabs.list = [];
  }
});

test("changes that are saved after a deletion that failed are told", async () => {
  vi.useFakeTimers();
  const { tab, table, answer } = await applying();
  answers.DELETE = refused("internal", "disk full", 500);
  const failed = expect(deleteConnection({ id: "c", name: "shop" } as never)).rejects.toThrow(/^disk full$/);
  await over(failed);
  expect([table.applying, tab.closed, app.notice]).toEqual([true, false, null]);
  answer(saved);
  await pass(100);
  expect([table.count, app.notice]).toEqual([0, SAVED]);
});

test("changes of a deletion that failed are told once when their tab is closed", async () => {
  vi.useFakeTimers();
  const { tab, answer } = await applying();
  answers.DELETE = refused("internal", "disk full", 500);
  const failed = expect(deleteConnection({ id: "c", name: "shop" } as never)).rejects.toThrow();
  await over(failed);
  app.notice = "Something else.";
  delete answers.DELETE;
  await tabs.close(tab);
  answer(saved);
  await pass(100);
  expect(app.notice).toBe(`Something else.\n\n${SAVED}`);
});

test("an attempt that is saved ends the doubt about the one before, also in a closed tab", async () => {
  vi.useFakeTimers();
  const { tab, table, apply } = open();
  table.add();
  await apply(lost);
  let arrive!: () => void;
  const held = new Promise<void>((done) => (arrive = done));
  answers.apply = async () => (await held, saved());
  void table.apply();
  const closed = tabs.close(tab);
  await over(closed);
  expect(app.notice).toBe(NOBODY);
  arrive();
  await pass(100);
  expect(app.notice).toBe(SAVED);
});

import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { app } from "./app.svelte";
import { tabs } from "./tabs.svelte";

// What a page has, and these modules look for when they are loaded.
vi.hoisted(() => Object.assign(globalThis, { addEventListener() {}, localStorage: { getItem: () => null, setItem() {} } }));
vi.mock("./layout.svelte", () => ({ layout: { results: true }, setLayout() {} }));
vi.mock("./history.svelte", () => ({ history: { changed() {} } }));
vi.mock("./app.svelte", () => ({
  app: { notice: null, connectionId: "c", loggedIn: false },
  ask: vi.fn(),
  report: (work: Promise<unknown>) => void work.catch(() => {}),
}));

type Saved = { id: string; connectionId: string; title: string; sql: string; revision: number };

/** The requests that wait for an answer, by their method. */
let waiting: Record<string, (status: number, body: unknown) => Promise<void>>;
/** What was sent to be saved. */
let sent: string[];

beforeEach(() => {
  vi.useFakeTimers();
  waiting = {};
  sent = [];
  app.notice = null;
  tabs.list = [];
  vi.stubGlobal("fetch", (_: string, { method, body }: { method: string; body?: string }) => {
    if (method === "PUT") sent.push(JSON.parse(body!).sql);
    return new Promise((resolve) => {
      waiting[method] = async (status, reply) => {
        resolve(Response.json(reply, { status }));
        await vi.advanceTimersByTimeAsync(0);
      };
    });
  });
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const LOGGED_OUT = { error: { code: "login_required", message: "Log in first." } };
const texts = () => tabs.list.map((tab) => tab.sql);
/** Long enough for the text to be sent. */
const pause = () => vi.advanceTimersByTimeAsync(1000);

/** A tab that the server has with this text. */
async function saved(sql: string): Promise<Saved> {
  const { id, connectionId, title } = tabs.open(sql, "a");
  await pause();
  await waiting.PUT!(200, { revision: 1 });
  return { id, connectionId, title, sql, revision: 1 };
}

test("a tab whose first save is on its way while the tabs are read stays", async () => {
  for (const [status, reply] of [[200, { revision: 1 }], [401, LOGGED_OUT]] as const) {
    tabs.list = [];
    const { id } = tabs.open("select 1");
    const reading = tabs.load();
    await pause();
    await waiting.GET!(200, []);
    await waiting.PUT!(status, reply);
    await reading;
    expect(tabs.list.map((tab) => tab.id)).toEqual([id]);
    expect(texts()).toEqual(["select 1"]);
  }
  // What was refused is sent again.
  expect(sent).toEqual(["select 1", "select 1", "select 1"]);
});

test("a tab that was saved after the server had listed the tabs stays", async () => {
  tabs.open("select 1");
  const reading = tabs.load();
  await pause();
  await waiting.PUT!(200, { revision: 1 });
  await waiting.GET!(200, []);
  await reading;
  expect(texts()).toEqual(["select 1"]);
});

test("a list from before a save does not bring the old text back", async () => {
  const before = await saved("old");
  tabs.list[0]!.edit("new");
  const reading = tabs.load();
  await pause();
  await waiting.PUT!(200, { revision: 2 });
  await waiting.GET!(200, [before]);
  await reading;
  expect(texts()).toEqual(["new"]);
});

test("text on its way is kept beside the text of another window", async () => {
  const before = await saved("old");
  const theirs = { ...before, sql: "theirs", revision: 2 };
  tabs.list[0]!.edit("mine");
  const reading = tabs.load();
  await pause();
  await waiting.GET!(200, [theirs]);
  await waiting.PUT!(409, { error: { code: "conflict", message: "Changed." }, current: theirs });
  await reading;
  expect(texts()).toEqual(["theirs", "mine"]);
  expect(app.notice).toContain("was changed in another window");
});

test("tabs that another window closed or changed are taken over", async () => {
  const closed = await saved("closed");
  const changed = await saved("changed");
  const reading = tabs.load();
  await waiting.GET!(200, [{ ...changed, sql: "theirs", revision: 2 }]);
  await reading;
  expect(tabs.list.map(({ id, sql }) => [id, sql])).toEqual([[changed.id, "theirs"]]);
  expect(closed.id).not.toBe(changed.id);
});

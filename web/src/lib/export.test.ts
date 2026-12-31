import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { Cell, End } from "./api";
import { app, ask } from "./app.svelte";
import { exportResult, incomplete, openExportPanel, prepare } from "./export";
import { Result, type GridTools } from "./result.svelte";
import type { Tab } from "./tab.svelte";

vi.mock("./app.svelte", () => ({ app: { notice: null, fileNotice: null, exportPanel: null }, ask: vi.fn(async () => true) }));

vi.mock("../components/ExportPanel.svelte", () => ({ default: {} }));
/** Runs while the code of the panel is downloaded. */
let whileLoading = () => {};
vi.mock("./load", () => ({
  load: async (part: () => Promise<unknown>) => {
    whileLoading();
    return part();
  },
}));

const CLOSED = "This result is closed. Run the query again to load more rows.";
const FILE = "/api/tabs/t/exports/e1/file";
const END = "GET /api/tabs/t/exports/e1";
const PREPARE = "POST /api/tabs/t/results/7/exports";

/** Everything the page asked for, in order. Files that were saved are among it. */
let log: string[];
let bodies: Record<string, unknown>;
/** What the server says, by request. A list is said one after the other. */
let answers: Record<string, (() => unknown)[]>;
let user: EventTarget;

const fail = (status: number, code: string, message: string, pg: unknown = null) => () =>
  Response.json({ error: { code, message, pg } }, { status });
const say = (value: unknown) => () => Response.json(value);
/** The page of a proxy. */
const proxy = (status: number) => () => new Response("<h1>Bad gateway</h1>", { status });
const lost = () => {
  throw new TypeError("Failed to fetch");
};

/** Waits for something that pauses in between. */
async function finish<T>(work: Promise<T>): Promise<T> {
  await vi.runAllTimersAsync();
  return work;
}

beforeEach(() => {
  vi.useFakeTimers();
  log = [];
  bodies = {};
  answers = { [PREPARE]: [say({ key: "e1" })], [END]: [say({ rows: 2, error: null })] };
  app.notice = app.fileNotice = app.exportPanel = null;
  whileLoading = () => {};
  user = new EventTarget();
  vi.stubGlobal("addEventListener", user.addEventListener.bind(user));
  vi.stubGlobal("removeEventListener", user.removeEventListener.bind(user));
  vi.stubGlobal("document", { createElement: () => ({ href: "", click() { log.push(`save ${this.href}`); } }) });
  vi.stubGlobal("fetch", async (url: string, { method, body, signal }: RequestInit) => {
    const what = `${method} ${url}`;
    log.push(what);
    if (body) bodies[what] = JSON.parse(body as string);
    const answer = answers[what]!.length > 1 ? answers[what]!.shift()! : answers[what]![0]!;
    const reply = await answer();
    signal?.throwIfAborted();
    return reply;
  });
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.mocked(ask).mockClear();
});

function open(rows: Cell[][] = [["1"], ["2"]], end: End = "more", held = true) {
  const tab = { id: "t", title: "query1", running: false, exporting: false, settled: async () => {} } as unknown as Tab;
  const result = new Result("select 1", tab);
  Object.assign(result, { resultId: 7, columns: [{ name: "a", typeName: "int4" }] });
  result.finish(rows, end, rows.length, 1, held);
  tab.shown = result;
  return { tab, result };
}

test("the server checks an export, then the file is saved and its end is asked for", async () => {
  const { tab, result } = open();
  const table = { schema: "public", name: "t" };
  const save = await prepare(tab, result, { format: "insert", table });
  expect(log).toEqual([PREPARE]);
  expect(bodies[PREPARE]).toEqual({ format: "insert", table, name: "query1" });
  const done = save();
  expect(tab.exporting).toBe(true);
  await finish(done);
  expect(log).toEqual([PREPARE, `save ${FILE}`, END]);
  expect(tab.exporting).toBe(false);
  expect(app.fileNotice).toBeNull();
});

test("a file is named as the browser names it", async () => {
  const { tab, result } = open();
  tab.title = 'a/b: "c" 5% שלום\t';
  answers[END] = [say({ rows: 1, error: "gone" })];
  await finish((await prepare(tab, result, { format: "csv" }))());
  // The server does the same with the name that it gets.
  expect(bodies[PREPARE]).toMatchObject({ name: tab.title });
  expect(app.fileNotice).toContain("a_b_ _c_ 5_ שלום_.csv is incomplete");
});

test("a refused export saves nothing", async () => {
  const { tab, result } = open();
  answers[PREPARE] = [fail(422, "rejected", "The name of the table holds a zero character.")];
  await expect(prepare(tab, result, { format: "copy" })).rejects.toThrow("zero character");
  expect(log).toEqual([PREPARE]);
  expect(result.expired).toBe(false);
});

test("an export that breaks off is told with its file, its reason and what to do", async () => {
  const { tab, result } = open();
  answers[END] = [say({ rows: 1, error: "division by zero" })];
  await finish((await prepare(tab, result, { format: "markdown" }))());
  expect(app.fileNotice).toBe("query1.md is incomplete: division by zero\nIf the browser kept the file, delete it.");
});

test("a second message does not hide the first one", async () => {
  const { tab, result } = open();
  answers[END] = [say({ rows: 0, error: "first" }), say({ rows: 0, error: "second" })];
  await finish((await prepare(tab, result, { format: "csv" }))());
  await finish((await prepare(tab, result, { format: "tsv" }))());
  expect(app.fileNotice).toMatch(/query1\.csv is incomplete: first[^]*query1\.tsv is incomplete: second/);
});

test("the page asks until the export has ended, and nothing waits at the server meanwhile", async () => {
  const { tab, result } = open();
  answers[END] = [...Array(20).fill(say(null)), say({ rows: 0, error: "division by zero" })];
  const done = (await prepare(tab, result, { format: "csv" }))();
  await vi.advanceTimersByTimeAsync(5_000);
  expect(tab.exporting).toBe(true);
  await finish(done);
  expect(log.filter((what) => what === END)).toHaveLength(21);
  expect(app.fileNotice).toContain("division by zero");
});

test("a few questions without an answer do not hide how an export ended", async () => {
  const { tab, result } = open();
  const trouble = [lost, proxy(502), proxy(504), lost];
  answers[END] = [...trouble, say(null), ...trouble, say({ rows: 0, error: "division by zero" })];
  await finish((await prepare(tab, result, { format: "csv" }))());
  expect(app.fileNotice).toContain("query1.csv is incomplete: division by zero");
});

test("a minute without a network, as after sleep, does not make a good file doubtful", async () => {
  const { tab, result } = open();
  answers[END] = [say(null), ...Array(50).fill(lost), say({ rows: 2, error: null })];
  // Sleep takes the clock along, so only the questions count.
  const done = (await prepare(tab, result, { format: "csv" }))();
  await vi.advanceTimersByTimeAsync(20_000);
  expect(tab.exporting).toBe(true);
  vi.setSystemTime(Date.now() + 8 * 3_600_000);
  await finish(done);
  expect(app.fileNotice).toBeNull();
});

test.each([
  ["empty", () => new Response("")],
  ["not about an export", say({})],
  ["the page of a proxy", () => new Response("<html>Log in</html>")],
])("an answer that is %s does not count as going on, nor as a good end", async (_, answer) => {
  const { tab, result } = open();
  answers[END] = [answer];
  const done = (await prepare(tab, result, { format: "csv" }))();
  await vi.advanceTimersByTimeAsync(10_000);
  expect(tab.exporting).toBe(false);
  await done;
  expect(app.fileNotice).toContain("query1.csv may be incomplete");
  // One such answer among good ones does no harm.
  app.fileNotice = null;
  answers[END] = [answer, say(null), answer, say({ rows: 2, error: null })];
  await finish((await prepare(tab, result, { format: "csv" }))());
  expect(app.fileNotice).toBeNull();
});

test("the end of an export whose tab was closed is not known", async () => {
  const { tab, result } = open();
  answers[END] = [say(null), fail(404, "not_found", "The export was not found.")];
  const done = (await prepare(tab, result, { format: "csv" }))();
  tab.closed = true;
  await finish(done);
  expect(app.fileNotice).toMatch(/query1\.csv may be incomplete[^]*Its tab was closed\./);
});

test.each([
  ["Rustgres is gone", [lost]],
  ["Rustgres was restarted", [lost, fail(404, "not_found", "The export was not found.")]],
])("when %s, the page says that nobody knows whether the file is whole", async (_, says) => {
  const { tab, result } = open();
  answers[END] = says;
  const done = (await prepare(tab, result, { format: "csv" }))();
  await vi.runAllTimersAsync();
  await done;
  expect(app.fileNotice).toContain("query1.csv may be incomplete");
  expect(tab.exporting).toBe(false);
});

test("Stop while the server checks saves nothing, also when the answer was on its way", async () => {
  const { tab } = open();
  let arrive = (_: unknown) => {};
  answers[PREPARE] = [() => new Promise((done) => (arrive = () => done(say({ key: "e1" })())))];
  const done = exportResult(tab, "csv");
  expect(tab.exporting).toBe(true);
  await vi.advanceTimersByTimeAsync(0);
  tab.stopExport!();
  arrive(0);
  await done;
  expect(log).toEqual([PREPARE]);
  expect(tab.exporting).toBe(false);
  expect(app.fileNotice).toBeNull();
});

test("a tab exports one file at a time", async () => {
  const { tab } = open();
  await finish(Promise.all([exportResult(tab, "csv"), exportResult(tab, "json")]));
  expect(log.filter((what) => what === PREPARE)).toHaveLength(1);
});

for (const [name, answer] of [
  ["a closed result", fail(422, "expired", CLOSED)],
  ["a lost connection", fail(422, "postgres", "The connection was lost.", { kind: "connection", message: "The connection was lost." })],
] as const) {
  test(`${name} is offered to be read again`, async () => {
    const { tab, result } = open();
    answers[PREPARE] = [answer];
    await exportResult(tab, "json");
    expect(log).toEqual([PREPARE]);
    expect(result.expired).toBe(true);
    expect(app.exportPanel).toEqual({ tab, result, format: "json" });
    expect(app.fileNotice).toBeNull();
  });
}

test.each(["keydown", "pointerdown"])("the panel does not open late over what the user does after a %s", async (type) => {
  const { tab } = open();
  answers[PREPARE] = [() => {
    user.dispatchEvent(new Event(type));
    return fail(422, "expired", CLOSED)();
  }];
  await exportResult(tab, "json");
  expect(app.exportPanel).toBeNull();
  expect(app.fileNotice).toBe(`query1.json was not exported. ${CLOSED}`);
});

/** What the user does. */
const act = (type: string, repeat = false) => user.dispatchEvent(Object.assign(new Event(type), { repeat }));

test("the panel does not open when the user went on while its code was downloaded", async () => {
  const { tab, result } = open();
  whileLoading = () => act("keydown");
  result.expired = true;
  await exportResult(tab, "json");
  expect(app.exportPanel).toBeNull();
  expect(app.fileNotice).toMatch(/^query1\.json was not exported\. This result is closed\./);
  app.fileNotice = null;
  await openExportPanel({ tab, result });
  expect(app.exportPanel).toBeNull();
  expect(app.fileNotice).toContain("The panel for the export was not opened");
});

test("a key that is still held, or a second click on the button, does not keep the panel away", async () => {
  const { tab, result } = open();
  whileLoading = () => act("keydown", true);
  await openExportPanel({ tab, result });
  expect(app.exportPanel).toEqual({ tab, result });
  app.exportPanel = null;
  let second: Promise<void> | undefined;
  whileLoading = () => {
    whileLoading = () => {};
    act("pointerdown");
    second = openExportPanel({ tab, result });
  };
  await openExportPanel({ tab, result });
  await second;
  expect(app.exportPanel).toEqual({ tab, result });
  expect(app.fileNotice).toBeNull();
});

test("a result that is known to be closed opens the panel at once", async () => {
  const { tab, result } = open();
  result.expired = true;
  await exportResult(tab, "csv");
  expect(log).toEqual([]);
  expect(app.exportPanel).toMatchObject({ format: "csv" });
});

test("rows that only the browser holds go back with all that came with them", async () => {
  const { tab, result } = open([["1", "hidden"], ["2", "hidden"]], "all", false);
  const columns = [{ name: "a", typeName: "money", depends: "money" as const }];
  Object.assign(result, { columns, styles: { date: "German" } });
  answers["POST /api/export"] = [() => new Response("a\r\n1\r\n2\r\n")];
  vi.stubGlobal("URL", { createObjectURL: () => "blob:1", revokeObjectURL() {} });
  await exportResult(tab, "csv");
  expect(ask).not.toHaveBeenCalled();
  expect(bodies["POST /api/export"]).toEqual({ format: "csv", name: "query1", columns, styles: { date: "German" }, rows: [["1"], ["2"]] });
  expect(log).toEqual(["POST /api/export", "save blob:1"]);
});

test("rows that are too large to send back are told in plain words", async () => {
  const { tab, result } = open([["1"]], "all", false);
  const what = "POST /api/export";
  // A proxy often takes less than Rustgres.
  answers[what] = [proxy(413)];
  await expect(prepare(tab, result, { format: "csv" })).rejects.toThrow(/too large to export this way[^]*single SELECT/);
  expect(log).toEqual([what]);
  // Two bytes in UTF-8 for each character.
  result.draw(Array.from({ length: 40 }, () => ["é".repeat(1024 * 1024)]));
  await expect(prepare(tab, result, { format: "csv" })).rejects.toThrow("too large to export this way");
  expect(log).toEqual([what]);
});

test("what the browser lacks is said, and whether reading again can help", () => {
  const of = (end: End, rows?: Cell[][], expired = false) => {
    const { result } = open(rows, end, false);
    result.expired = expired;
    return incomplete(result);
  };
  expect(of("all")).toBeNull();
  // Closed, but nothing of it is missing.
  expect(of("all", undefined, true)).toBeNull();
  const { result: read } = open(undefined, "more", false);
  Object.assign(read, { expired: true, total: 2 });
  expect(incomplete(read)).toBeNull();
  expect(of("more", undefined, true)).toMatchObject({ rows: 2, again: true, text: expect.stringContaining("Only its first 2 rows") });
  expect(of("more", [], true)).toMatchObject({ rows: 0, again: true, text: expect.stringContaining("none of its first rows") });
  expect(of("firstPage")).toMatchObject({ rows: 2, again: true });
  // Nobody told the page about the end of these.
  const { result: other } = open(undefined, "sampled" as End, false);
  expect(incomplete(other)).toMatchObject({ rows: 2, again: true, text: expect.stringContaining("cannot tell whether these are all") });
  // These cannot be read twice.
  expect(of("discarded")).toMatchObject({ rows: 2, again: false });
  expect(of("all", [[{ short: "a", bytes: 9 }]])).toMatchObject({ rows: 1, again: true, text: expect.stringContaining("1 long value") });
});

test("rows of a query that ended early are never taken for all of them", async () => {
  const { tab } = open();
  const result = new Result("select 1", tab);
  Object.assign(result, { resultId: 7, columns: [{ name: "a", typeName: "int4" }] });
  result.draw([["1"], ["2"]]);
  // Even before the page knows why.
  expect(incomplete(result)).toMatchObject({ rows: 2, again: true });
  result.broken = "The query was stopped before all of its rows were here.";
  expect(incomplete(result)).toEqual({ rows: 2, again: true, text: `${result.broken} Only the first 2 rows are here.` });
  tab.shown = result;
  vi.mocked(ask).mockResolvedValueOnce(false);
  await exportResult(tab, "csv");
  expect(ask).toHaveBeenCalledOnce();
  expect(log).toEqual([]);
  // The server is not asked for rows that it cannot have.
  vi.stubGlobal("URL", { createObjectURL: () => "blob:1", revokeObjectURL() {} });
  answers["POST /api/export"] = [() => new Response("a\r\n1\r\n2\r\n")];
  await exportResult(tab, "csv");
  expect(ask).toHaveBeenCalledTimes(2);
  expect(log).toEqual(["POST /api/export", "save blob:1"]);
});

const WHOLE = "POST /api/export";

test("the server gets the numbers of a selection, and its file has a name of its own", async () => {
  const { tab, result } = open();
  const table = { schema: "public", name: "query1" };
  const part = { first: 1, rows: 30_000, added: 2, columns: [2, 0] };
  answers[END] = [say({ rows: 1, error: "gone" })];
  const save = await prepare(tab, result, { format: "insert", table }, { part });
  // What only the page knows does not go there: the server refuses what it does not know.
  expect(bodies[PREPARE]).toEqual({ format: "insert", table, name: "query1-selection", part: { first: 1, rows: 30_000, columns: [2, 0] } });
  await finish(save());
  expect(app.fileNotice).toContain("query1-selection.sql is incomplete");
});

/** Three rows and three columns that only the browser holds, and one column that the grid does not show. */
function closed(rows: Cell[][] = [["1", "a", "x", "v"], ["2", "b", "y", "v"], ["3", "c", "z", "v"]]) {
  const { tab, result } = open(rows, "more");
  const columns = ["id", "t", "u"].map((name) => ({ name, typeName: "text" }));
  Object.assign(result, { columns, expired: true });
  answers[WHOLE] = [() => new Response("file")];
  vi.stubGlobal("URL", { createObjectURL: () => "blob:1", revokeObjectURL() {} });
  return { tab, result, columns };
}

test("the selected cells of a closed result come from the browser when all are here", async () => {
  const { tab, result, columns } = closed();
  const part = { first: 1, rows: 2, added: 0, columns: [2, 0] };
  expect(incomplete(result, part)).toBeNull();
  await (await prepare(tab, result, { format: "csv" }, { part }))();
  const chosen = { columns: [columns[2], columns[0]], rows: [["y", "2"], ["z", "3"]] };
  expect(bodies[WHOLE]).toEqual({ format: "csv", name: "query1-selection", ...chosen });
  expect(log).toEqual([WHOLE, "save blob:1"]);
});

test("nothing has to be decided when the server closed a result that is here in full", async () => {
  const { tab, result } = open(undefined, "all");
  answers[PREPARE] = [fail(422, "expired", CLOSED)];
  answers[WHOLE] = [() => new Response("file")];
  vi.stubGlobal("URL", { createObjectURL: () => "blob:1", revokeObjectURL() {} });
  await exportResult(tab, "csv");
  expect(log).toEqual([PREPARE, WHOLE, "save blob:1"]);
  expect(result.expired).toBe(true);
  expect(app.exportPanel).toBeNull();
});

test("a selection of a closed result is refused when one of its rows is not here", async () => {
  const { tab, result } = closed();
  result.pages.put(2, [["1001", "a", "x", "v"]]);
  // The rows between them are missing, although the first and the last one are here.
  const part = { first: 2, rows: 999, added: 0, columns: [0] };
  const missing = incomplete(result, part);
  expect(missing).toMatchObject({ rows: 0, again: false });
  expect(missing!.text).toBe("This result is closed, and not all of the selected rows are here any more. Choose “All rows” to read them again.");
  await expect(prepare(tab, result, { format: "csv" }, { part })).rejects.toThrow(missing!.text);
  expect(log).toEqual([]);
  expect(incomplete(result, { ...part, first: 1000, rows: 1 })).toBeNull();
});

test("only long values that are selected count as cut off", () => {
  const long = { short: "abc", bytes: 9000 };
  const { result } = closed([["1", long, long, "v"], ["2", "b", long, "v"], ["3", "c", "z", "v"]]);
  const lacks = (first: number, rows: number, ...columns: number[]) => incomplete(result, { first, rows, added: 0, columns });
  expect(lacks(0, 3, 0)).toBeNull();
  expect(lacks(2, 1, 0, 1, 2)).toBeNull();
  expect(lacks(1, 2, 1)).toBeNull();
  expect(lacks(0, 3, 1)).toEqual({ text: "1 long value was loaded only in part, and would be cut off in the file.", rows: 3, again: false });
  expect(lacks(0, 2, 0, 1, 2)).toMatchObject({ rows: 2, text: expect.stringContaining("3 long values were") });
  // While Postgres has the result, the server reads them whole.
  result.expired = false;
  expect(lacks(0, 2, 0, 1, 2)).toBeNull();
});

test("the panel does not open for a selection that is gone, and says so", async () => {
  const { tab, result } = open();
  const gone = "Nothing was exported, because nothing is selected any more. Select the rows again.";
  // The grid goes with the rows that it showed, while the menu of a cell can still be open.
  await expect(openExportPanel({ tab, result, selection: true })).rejects.toThrow(gone);
  result.grid = { selected: () => undefined } as unknown as GridTools;
  await expect(openExportPanel({ tab, result, selection: true })).rejects.toThrow(gone);
  expect(app.exportPanel).toBeNull();
  expect(app.fileNotice).toBeNull();
  // All rows need no selection.
  await openExportPanel({ tab, result });
  expect(app.exportPanel).toEqual({ tab, result });
});

test("the panel gets the selection as it is at the press", async () => {
  const { tab, result } = open();
  let selected = { first: 0, rows: 1, added: 0, columns: [0] };
  result.grid = { selected: () => selected } as GridTools;
  const before = selected;
  whileLoading = () => (selected = { ...selected, first: 1 });
  await openExportPanel({ tab, result, selection: true });
  expect(app.exportPanel).toEqual({ tab, result, selection: true, part: before });
});

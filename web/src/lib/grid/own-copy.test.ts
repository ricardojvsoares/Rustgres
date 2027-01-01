import { beforeEach, expect, test, vi } from "vitest";
import type { Cell, Column } from "../api";
import { copyText } from "../clipboard";
import { Result } from "../result.svelte";
import type { Tab } from "../tab.svelte";
import { Cells, type Shown } from "./cells.svelte";
import { cellsOf } from "./clipboard";
import { copy } from "./copy";
import { Selection } from "./selection.svelte";
import type { GridState } from "./state.svelte";
import type { Viewport } from "./viewport.svelte";

vi.mock("../app.svelte", () => ({ app: { notice: null, remark: null }, ask: vi.fn(), report: vi.fn() }));
vi.mock("../preferences.svelte", () => ({ preferences: {} }));

/** What the clipboard holds. */
let held = "";
let page: EventTarget;
let refuses: boolean;

/** With HTTPS the browser has an interface for the clipboard. Without it there is only a command, which makes an event. */
function begin(secure: boolean) {
  refuses = false;
  page = new EventTarget();
  vi.stubGlobal("addEventListener", page.addEventListener.bind(page));
  vi.stubGlobal("removeEventListener", page.removeEventListener.bind(page));
  vi.stubGlobal("getSelection", () => "");
  vi.stubGlobal("fetch", async () => Response.json({ text: "a,b" }));
  const writeText = async (text: string) => {
    if (refuses) throw new Error("No.");
    held = text;
  };
  vi.stubGlobal("navigator", secure ? { clipboard: { writeText } } : {});
  // The event comes to the document first, and then to the window unless it is stopped.
  const document = Object.assign(new EventTarget(), {
    activeElement: { matches: () => true },
    execCommand: () => {
      let text: string | undefined;
      let stopped = false;
      const event = Object.assign(new Event("copy", { cancelable: true }), {
        clipboardData: { types: ["text/plain"], setData: (_: string, given: string) => (text = given) },
        stopPropagation: () => (stopped = true),
      });
      document.dispatchEvent(event);
      if (!stopped) page.dispatchEvent(new Proxy(event, {}));
      if (refuses || text === undefined) return false;
      held = text;
      return true;
    },
  });
  vi.stubGlobal("document", document);
}
beforeEach(() => begin(true));

/** Copies cells of a grid that holds nothing else. */
function copyCells(rows: Cell[][], how: Parameters<typeof copy>[1] = {}) {
  const tab = { id: "t", results: [], waitFor: (work: () => Promise<unknown>) => work() } as unknown as Tab;
  const result = new Result("", tab);
  result.columns = rows[0]!.map((_, i) => ({ name: `c${i}`, typeName: "text" })) as Column[];
  result.finish(rows, "all", rows.length, 1, true);
  tab.shown = result;
  const of: Shown = { tab, result };
  const cells = new Cells(of);
  const selection = new Selection(of, cells, { reveal() {} } as unknown as Viewport);
  selection.move(0, 0, false);
  selection.move(rows.length - 1, rows[0]!.length - 1, true);
  return copy({ of, cells, selection } as GridState, how);
}

/** What the user copies or cuts by hand in a text field. */
const byHand = (kind: "copy" | "cut", text: string) => {
  held = text;
  const event = new Event(kind);
  Object.defineProperty(event, "target", { value: { type: "text", readOnly: false, selectionStart: 0, selectionEnd: 1 } });
  page.dispatchEvent(event);
};

/** A lone value, which would be four cells if its text counted. */
const LONE = [["a\tb\r\nc\td"]];
const FOUR = [["a", "b"], ["c", "d"]];

for (const secure of [true, false]) {
  const both = (name: string, work: () => Promise<void>) =>
    test(secure ? name : `${name}, without HTTPS`, () => (begin(secure), work()));

  both("the cells of the last copy are pasted, and not its text", async () => {
    await copyCells(LONE);
    expect(cellsOf(held)).toEqual(LONE);
    // Windows changes line breaks on the clipboard.
    expect(cellsOf(held.replaceAll("\r\n", "\n"))).toEqual(LONE);
    expect(cellsOf(held)).toEqual(LONE);
    await copyCells([["x\ry", null], ["", '"']]);
    expect(cellsOf(held)).toEqual([["x\ry", null], ["", '"']]);
    await copyCells([["1"]], { headers: true });
    expect(cellsOf(held)).toEqual([["c0"], ["1"]]);
  });

  both("another text counts as it is", async () => {
    await copyCells(LONE);
    expect(cellsOf(`${held}!`)).toEqual([["a", "b"], ["c", "d!"]]);
  });

  both("whatever is copied afterwards in this page ends that", async () => {
    await copyCells(LONE);
    await copyText(held);
    expect(cellsOf(held)).toEqual(FOUR);
    for (const kind of ["copy", "cut"] as const) {
      await copyCells(LONE);
      byHand(kind, held);
      expect(cellsOf(held)).toEqual(FOUR);
    }
    await copyCells(LONE);
    const text = held;
    await copyCells([["x"]], { as: "csv" });
    expect(cellsOf(text)).toEqual(FOUR);
  });

  both("a copy that fails is not remembered, and does not end the one before it", async () => {
    await copyCells(LONE);
    refuses = true;
    await expect(copyCells([["p\tq"]])).rejects.toThrow();
    await expect(copyText("x")).rejects.toThrow();
    expect(cellsOf("p\tq")).toEqual([["p", "q"]]);
    expect(cellsOf(held)).toEqual(LONE);
  });
}

test("a copy that gives way to a newer one is not remembered", async () => {
  let arrive = (_: Response) => {};
  vi.stubGlobal("fetch", () => new Promise<Response>((resolve) => (arrive = resolve)));
  const late = copyCells([[{ short: "p", bytes: 3 } as Cell]], {});
  await copyCells(LONE);
  arrive(Response.json({ values: [["p\tq"]] }));
  await late;
  expect(cellsOf("p\tq")).toEqual([["p", "q"]]);
  expect(cellsOf(held)).toEqual(LONE);
});

test("a copy that is larger than a paste may be is not remembered", async () => {
  const value = `${"x".repeat(4_000_000)}\t`;
  await copyCells([[value]]);
  expect(cellsOf(held)).not.toEqual([[value]]);
  await copyCells([[value.slice(1)]]);
  expect(cellsOf(held)).toEqual([[value.slice(1)]]);
});

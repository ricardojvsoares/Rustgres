import { beforeEach, expect, test, vi } from "vitest";
import { copyText } from "../clipboard";
import { copyLater } from "./clipboard";

/** What the clipboard holds. */
let held = "";
let page: EventTarget;
/** How many copies wait for the window to be left. */
let listening = 0;

/** A text that arrives when the test says so. */
function late() {
  let arrive = (_: string) => {};
  let fail = (_: Error) => {};
  const text = new Promise<string>((yes, no) => ([arrive, fail] = [yes, no]));
  return { text, arrive, fail };
}

const clipboard = {
  writeText: async (text: string) => void (held = text),
  // A browser takes the text when it is there, and nothing when it fails.
  write: async ([item]: { data: Record<string, Promise<Blob>> }[]) => {
    const blob = await item!.data["text/plain"]!.catch(() => {
      throw new Error("The browser could not read it.");
    });
    held = await blob.text();
  },
};

beforeEach(() => {
  held = "before";
  page = new EventTarget();
  listening = 0;
  vi.stubGlobal("addEventListener", (...of: Parameters<EventTarget["addEventListener"]>) => (of[0] === "blur" && listening++, page.addEventListener(...of)));
  vi.stubGlobal("removeEventListener", (...of: Parameters<EventTarget["removeEventListener"]>) => (of[0] === "blur" && listening--, page.removeEventListener(...of)));
  vi.stubGlobal("getSelection", () => "");
  vi.stubGlobal("navigator", { clipboard });
  vi.stubGlobal("ClipboardItem", class { constructor(readonly data: unknown) {} });
});

/** Both ways to wait: a browser takes a promise, or it has no `ClipboardItem`. */
const both = (name: string, work: () => Promise<void>) => {
  test(name, work);
  test(`${name}, in an old browser`, async () => {
    vi.stubGlobal("ClipboardItem", undefined);
    await work();
  });
};

both("a text is copied when it is there", async () => {
  const { text, arrive } = late();
  const copy = copyLater(text);
  expect(held).toBe("before");
  arrive("a\r\nb");
  await copy;
  expect(held).toBe("a\r\nb");
});

test("the browser is asked at once, while it still knows the key", () => {
  const write = vi.spyOn(clipboard, "write");
  void copyLater(late().text);
  expect(write).toHaveBeenCalledOnce();
  write.mockRestore();
});

both("a text that fails says why, and leaves the clipboard alone", async () => {
  const { text, fail } = late();
  const copy = copyLater(text);
  fail(new Error("The result is closed."));
  await expect(copy).rejects.toThrow("The result is closed.");
  expect(held).toBe("before");
});

both("a browser that refuses is heard", async () => {
  vi.stubGlobal("navigator", { clipboard: { write: () => Promise.reject(new Error("No.")), writeText: () => Promise.reject(new Error("No.")) } });
  await expect(copyLater(Promise.resolve("a"))).rejects.toThrow("No.");
});

both("the newest copy counts, whichever text arrives first", async () => {
  const [old, young] = [late(), late()];
  const copies = [copyLater(old.text), copyLater(young.text)];
  young.arrive("young");
  expect(await copies[1]).toBeTruthy();
  old.arrive("old");
  expect(await copies[0]).toBe(false);
  expect(held).toBe("young");

  const [first, second] = [late(), late()];
  const others = [copyLater(first.text), copyLater(second.text)];
  first.arrive("first");
  await others[0];
  expect(held).toBe("young");
  second.arrive("second");
  await others[1];
  expect(held).toBe("second");
});

both("an old copy that fails says nothing after a newer one", async () => {
  const { text, fail } = late();
  const copy = copyLater(text);
  await copyText("new");
  fail(new Error("The result is closed."));
  expect(await copy).toBe(false);
  expect(held).toBe("new");
});

both("a copy that fails does not end the one before it", async () => {
  const [old, young] = [late(), late()];
  const copies = [copyLater(old.text), copyLater(young.text)];
  young.fail(new Error("There are no rows to copy."));
  await expect(copies[1]).rejects.toThrow("There are no rows to copy.");
  old.arrive("old");
  await copies[0];
  expect(held).toBe("old");
});

/** What the browser says when the user copies or cuts at `target`. */
function byBrowser(kind: string, target: object, { selected = "", given }: { selected?: string; given?: string[] } = {}) {
  vi.stubGlobal("getSelection", () => selected);
  const event = new Event(kind, { cancelable: true });
  Object.defineProperties(event, { target: { value: target }, clipboardData: { value: { types: given ?? [] } } });
  if (given) event.preventDefault();
  page.dispatchEvent(event);
}

const field = { type: "text", readOnly: false, selectionStart: 1, selectionEnd: 3 };
for (const [what, newer, ...of] of [
  ["a copied part of a field", true, "copy", field],
  ["a cut part of a field", true, "cut", field],
  ["a copied part of a field that is only read", true, "copy", { ...field, readOnly: true }],
  ["a selected text", true, "copy", {}, { selected: "text" }],
  ["what a part of the page gives", true, "copy", {}, { given: ["text/plain"] }],
  ["a place without a selection", false, "copy", {}],
  ["a field without a selection", false, "copy", { ...field, selectionEnd: 1 }],
  ["a password", false, "copy", { ...field, type: "password" }],
  ["a field that is only read, when cutting,", false, "cut", { ...field, readOnly: true }],
  ["a selected text, when cutting,", false, "cut", {}, { selected: "text" }],
  ["a part of the page that gives nothing", false, "copy", field, { given: [] }],
] as [string, boolean, string, object, Parameters<typeof byBrowser>[2]][]) {
  both(`${what} ${newer ? "is a newer copy" : "is no newer copy"}`, async () => {
    const { text, arrive } = late();
    const copy = copyLater(text);
    byBrowser(...of);
    arrive("late");
    await copy;
    expect(held).toBe(newer ? "before" : "late");
  });
}

both("a copy that waits ends when the user leaves the window", async () => {
  const { text, arrive } = late();
  const copy = copyLater(text);
  page.dispatchEvent(new Event("blur"));
  arrive("late");
  await expect(copy).rejects.toThrow("you left the window");
  expect(held).toBe("before");
  page.dispatchEvent(new Event("blur"));
  await copyLater(Promise.resolve("again"));
  expect(held).toBe("again");
  // Leaving the window later is no matter of a copy that has ended.
  expect(listening).toBe(0);
});

test("a browser that refuses at once is heard once", async () => {
  const lost: unknown[] = [];
  const hear = (reason: unknown) => void lost.push(reason);
  process.on("unhandledRejection", hear);
  vi.stubGlobal("navigator", { clipboard: { write: () => Promise.reject(new Error("No.")) } });
  const { text, fail } = late();
  const copy = copyLater(text);
  await expect(copy).rejects.toThrow("No.");
  fail(new Error("The result is closed."));
  await new Promise((done) => setTimeout(done, 20));
  process.off("unhandledRejection", hear);
  expect(lost).toEqual([]);
});

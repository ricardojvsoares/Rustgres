import { beforeEach, expect, test, vi } from "vitest";
import { copyText } from "./clipboard";

// Without HTTPS there is no interface for the clipboard, only a command that copies what is selected.

/** What the clipboard holds. */
let held = "";
let focused: { focus: () => void; matches: () => boolean };
let area: { value: string; selected: boolean; there: boolean } | undefined;
let page: EventTarget & { execCommand: () => boolean };
/** What the browser needs before it copies. */
let needs: () => boolean;

beforeEach(() => {
  held = "before";
  area = undefined;
  focused = { focus: vi.fn(), matches: () => false };
  page = Object.assign(new EventTarget(), {
    get activeElement() {
      return focused;
    },
    body: { append: (made: typeof area) => void ((area = made)!.there = true) },
    querySelector: () => null,
    createElement: () => ({ value: "", selected: false, there: false, select() { this.selected = true; }, remove() { this.there = false; } }),
    execCommand: () => {
      if (!needs()) return false;
      const event = new Event("copy", { cancelable: true });
      const clipboardData = { setData: (_: string, text: string) => (held = text) };
      return !page.dispatchEvent(Object.assign(event, { clipboardData }));
    },
  });
  vi.stubGlobal("document", page);
  vi.stubGlobal("navigator", {});
});

/** Some browsers want a selection, others only that the page has something to give. */
const selection = () => !!area?.there && area.selected && area.value !== "";
const offer = () => !page.dispatchEvent(new Event("beforecopy", { cancelable: true }));

for (const [name, need] of [["selection", selection], ["offer", offer]] as const) {
  test(`without HTTPS a text is copied where the browser needs a ${name}`, async () => {
    needs = need;
    await copyText("a\r\nb");
    expect(held).toBe("a\r\nb");
    expect(area!.there).toBe(false);
    expect(focused.focus).toHaveBeenCalledOnce();
  });
}

test("without HTTPS the focus stays in a field", async () => {
  needs = offer;
  focused.matches = () => true;
  await copyText("a");
  expect(held).toBe("a");
  expect(area).toBeUndefined();
  expect(focused.focus).not.toHaveBeenCalled();
});

test("a browser that refuses, or only says that it copied, is heard", async () => {
  needs = () => false;
  await expect(copyText("a")).rejects.toThrow("the browser refused it");
  page.execCommand = () => true;
  await expect(copyText("a")).rejects.toThrow("the browser refused it");
  expect(held).toBe("before");
  // Nothing listens afterwards: a copy of the user is none of ours.
  expect(page.dispatchEvent(new Event("copy", { cancelable: true }))).toBe(true);
  expect(offer()).toBe(false);
});

test("with HTTPS the interface does it", async () => {
  vi.stubGlobal("navigator", { clipboard: { writeText: async (text: string) => void (held = text) } });
  await copyText("a");
  expect(held).toBe("a");
});

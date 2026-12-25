import type { Locator, Page } from "@playwright/test";
import { expect, test } from "./fixtures";
import { justBeforeClosed } from "./helpers";

const editor = (page: Page) => page.getByRole("textbox", { name: "SQL" });
const options = (page: Page) => page.getByRole("listbox").getByRole("option");

async function command(page: Page, name: string) {
  await page.keyboard.press("Control+k");
  await page.keyboard.type(name);
  await expect(options(page).first()).toContainText(name);
  await page.keyboard.press("Enter");
}

test("commands are found, run and left with the keyboard", async ({ workspace: page }) => {
  await editor(page).fill("select 42 as answer");
  await page.keyboard.press("Control+k");
  const search = page.getByRole("combobox", { name: "Search commands" });
  await expect(search).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(search).toHaveCount(0);
  await expect(editor(page)).toBeFocused();

  await command(page, "Run statement");
  await expect(page.getByRole("gridcell", { name: "42" })).toBeVisible();
  await command(page, "New tab");
  await expect(page.getByRole("tab", { name: "query2" })).toHaveAttribute("aria-selected", "true");
  await command(page, "Close tab");
  await expect(page.getByRole("tab", { name: "query2" })).toHaveCount(0);
  await page.keyboard.press("Control+k");
  await page.keyboard.type("zzz");
  await expect(page.getByText("No matches")).toBeVisible();
});

test("the palette opens again right after it was closed", async ({ workspace: page }) => {
  await editor(page).fill("select 1");
  await page.keyboard.press("Control+k");
  const search = page.getByRole("combobox", { name: "Search commands" });
  await expect(search).toBeFocused();
  await justBeforeClosed(page.getByRole("dialog", { name: "Search commands" }), { code: "KeyK", ctrlKey: true });
  await page.keyboard.press("Escape");
  await expect(search).toBeFocused();
  await page.keyboard.type("new");
  await expect(search).toHaveValue("new");
  await page.keyboard.press("Escape");
  await expect(search).toHaveCount(0);
  await expect(editor(page)).toBeFocused();
  await expect(editor(page)).toHaveText("select 1");
});

test("text typed right after a dialog closes arrives at the cursor", async ({ workspace: page }) => {
  // The editor puts the cursor back after 10 ms, when the page is not busy. Here it is.
  await page.evaluate(() => {
    const later = window.setTimeout;
    window.setTimeout = ((run: () => void, ms?: number) => later(run, ms === 10 ? 2000 : ms)) as typeof setTimeout;
  });
  /** Closes what `keys` open, and types at once. */
  const check = async (keys: string, field: (page: Page) => Locator, close: () => Promise<void>) => {
    await editor(page).fill("select 1");
    await page.keyboard.press("Control+Home");
    await page.keyboard.press("ArrowRight");
    await page.keyboard.press(keys);
    await field(page).focus();
    await close();
    await page.keyboard.type("xyz");
    await expect(editor(page)).toHaveText("sxyzelect 1");
  };
  const escape = () => page.keyboard.press("Escape");
  const search = () => page.getByRole("combobox", { name: "Search commands" });
  await check("Control+k", search, escape);
  await check("Control+k", search, () => page.mouse.click(5, 5));
  await check("Control+s", () => page.getByRole("dialog").getByRole("textbox").first(), escape);
  await check("Control+Comma", () => page.getByRole("dialog").getByRole("tab", { name: "General" }), escape);
  // The browser may close it without asking the page.
  await check("Control+k", search, () => page.getByRole("dialog").evaluate((dialog: HTMLDialogElement) => {
    dialog.close();
    return new Promise((done) => dialog.addEventListener("close", () => done(), { once: true }));
  }));
  // What was selected still is, so typing replaces it.
  await editor(page).fill("select 1");
  await page.keyboard.press("Control+a");
  await page.keyboard.press("Control+k");
  await expect(search()).toBeFocused();
  await escape();
  await page.keyboard.type("new");
  await expect(editor(page)).toHaveText("new");
  // When it had no focus before, it gets none.
  await editor(page).blur();
  await page.keyboard.press("Control+k");
  await expect(search()).toBeFocused();
  await escape();
  await page.keyboard.type("other");
  await expect(editor(page)).not.toBeFocused();
  await expect(editor(page)).toHaveText("new");
});

test("the palette can be chosen in the palette", async ({ workspace: page }) => {
  await command(page, "Search commands");
  const search = page.getByRole("combobox", { name: "Search commands" });
  await expect(search).toBeFocused();
  await expect(search).toHaveValue("");
});

test("every shortcut is listed", async ({ workspace: page }) => {
  await page.keyboard.press("Control+k");
  const all = await page.getByRole("listbox").textContent();
  for (const keys of [
    "Ctrl+Enter", "Ctrl+Shift+Enter", "Esc", "Ctrl+K", "Ctrl+P", "Alt+N", "Alt+W", "Alt+H", "Alt+E", "Alt+Shift+E", "Alt+B",
    "Ctrl+C", "Ctrl+End", "Ctrl+Backspace", "Ctrl+Delete", "Ctrl+Z", "Alt+Up", "Alt+Down", "Space",
  ]) {
    expect(all, keys).toContain(keys);
  }
});

test("shortcuts work outside the palette", async ({ workspace: page }) => {
  await page.keyboard.press("Alt+n");
  await expect(page.getByRole("tab", { name: "query2" })).toBeVisible();
  await page.keyboard.press("Alt+w");
  await expect(page.getByRole("tab", { name: "query2" })).toHaveCount(0);
  await page.keyboard.press("Alt+b");
  await expect(page.getByRole("tree")).toBeHidden();
});

test("history opens a statement without running it", async ({ workspace: page }) => {
  await editor(page).fill("select 'needle' as found");
  await page.keyboard.press("Control+Enter");
  await expect(page.getByRole("gridcell")).toBeVisible();
  await editor(page).fill("select 'hay'");
  await page.keyboard.press("Control+Enter");
  await expect(page.getByRole("gridcell", { name: "hay" })).toBeVisible();
  await page.keyboard.press("Alt+h");
  await expect(options(page)).toHaveCount(2);
  await page.keyboard.type("needle");
  await expect(options(page)).toHaveCount(1);
  await page.keyboard.press("Enter");
  await expect(editor(page)).toHaveText("select 'needle' as found");
  await expect(page.getByRole("tab", { name: "query2" })).toHaveAttribute("aria-selected", "true");
  await expect(page.getByRole("gridcell")).toHaveCount(0);

  await command(page, "Clear history");
  await page.getByRole("dialog").getByRole("button", { name: "Clear history" }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.keyboard.press("Alt+h");
  await expect(page.getByText("No matches")).toBeVisible();
});

test("plans are shown, and analyzing says what is not undone", async ({ workspace: page, backend }) => {
  await backend.sql("create table t(a int); insert into t values (1)");
  await editor(page).fill("delete from t");
  await page.keyboard.press("Alt+e");
  const plan = page.getByRole("region", { name: "Plan" });
  await expect(plan).toContainText("Delete on t");
  await expect(plan).not.toContainText("not undone");
  await page.keyboard.press("Alt+Shift+E");
  await expect(plan).toContainText("actual time");
  await expect(plan).toContainText("not undone");
  expect(await backend.sql("select count(*) from t")).toEqual([["1"]]);
  await editor(page).fill("select nope from t");
  await page.keyboard.press("Alt+e");
  await expect(page.getByRole("alert")).toContainText('column "nope" does not exist');
  await expect(page.locator(".cm-sql-error")).toHaveText("nope");
});

test("tables open by name", async ({ workspace: page, backend }) => {
  await backend.sql("create schema sales; create table sales.invoices(id int); insert into sales.invoices values (77)");
  await page.keyboard.press("Control+p");
  await page.keyboard.type("invo");
  await expect(options(page).first()).toContainText("invoices");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("gridcell", { name: "77" })).toBeVisible();
});

test("a connection is deleted only after asking", async ({ workspace: page, backend }) => {
  await backend.connect({ name: "west" });
  await page.reload();
  await expect(editor(page)).toBeVisible();
  await command(page, "Switch to west");
  await expect(page.getByRole("combobox", { name: "Connection" }).locator("option:checked")).toContainText("west");
  await command(page, "Delete connection");
  await page.getByRole("button", { name: "Cancel" }).click();
  await command(page, "Delete connection");
  await page.getByRole("dialog").getByRole("button", { name: "Delete connection" }).click();
  await expect(page.getByRole("combobox", { name: "Connection" }).getByRole("option")).toHaveText([/^shop/]);
  await expect(editor(page)).toBeVisible();
});

test("pane sizes are kept", async ({ workspace: page }) => {
  const divider = page.getByRole("separator", { name: "Tree width" });
  await divider.focus();
  for (let i = 0; i < 5; i++) await page.keyboard.press("ArrowRight");
  const width = await divider.getAttribute("aria-valuenow");
  await page.waitForTimeout(800);
  await page.reload();
  await expect(divider).toHaveAttribute("aria-valuenow", width!);
  expect(Number(width)).toBe(380);
});

test("commands that open another list keep it open", async ({ workspace: page }) => {
  for (const [name, list] of [["Open table", "Search tables"], ["History", "Search history"]] as const) {
    await command(page, name);
    await page.waitForTimeout(300);
    await expect(page.getByRole("combobox", { name: list })).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("combobox", { name: list })).toHaveCount(0);
  }
});

test("a key that is held acts neither on a dialog that opens nor on the page after it", async ({ workspace: page, backend }) => {
  await backend.sql("create table orders(id int); insert into orders values (1)");
  const hold = async () => {
    for (let i = 0; i < 10; i++) await page.keyboard.down("Enter");
  };
  const sql = "delete from orders";
  await editor(page).fill(sql);
  const question = page.getByRole("dialog", { name: "Delete every row?" });
  await page.keyboard.down("Control");
  await hold();
  await expect(question).toBeVisible();
  await hold();
  await page.keyboard.up("Control");
  await hold();
  await page.keyboard.up("Enter");
  await expect(question.getByRole("button", { name: "Cancel" })).toBeFocused();
  expect(await backend.sql("select count(*) from orders")).toEqual([["1"]]);

  // Both answers give the focus back, and the editor gets no new lines from the key.
  await hold();
  await page.keyboard.up("Enter");
  await expect(question).toHaveCount(0);
  await expect(editor(page)).toBeFocused();
  await expect(editor(page).locator(".cm-line")).toHaveText([sql]);
  await page.keyboard.press("Control+Enter");
  await expect(question.getByRole("button", { name: "Cancel" })).toBeFocused();
  await question.getByRole("button", { name: "Run it" }).focus();
  await hold();
  await page.keyboard.up("Enter");
  await expect(question).toHaveCount(0);
  await expect(editor(page)).toBeFocused();
  await expect(editor(page).locator(".cm-line")).toHaveText([sql]);
  await expect.poll(() => backend.sql("select count(*) from orders")).toEqual([["0"]]);

  // The first command of the palette is not run by the key that opened it.
  await page.getByRole("button", { name: "Commands" }).focus();
  await hold();
  await page.keyboard.up("Enter");
  await expect(page.getByRole("combobox", { name: "Search commands" })).toBeFocused();
});

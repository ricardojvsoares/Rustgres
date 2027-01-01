import type { Page } from "@playwright/test";
import { HELD, expect, test, type Backend } from "./fixtures";
import { button, cell, cells, editor, run, status, treeItem } from "./helpers";

// Who works with the keyboard always knows where they are.

const tab = (page: Page, name: string) => page.getByRole("tab", { name, exact: true });
const pages = (page: Page) => page.getByRole("navigation", { name: "Pages" });
const grid = (page: Page) => page.getByRole("grid");
const alert = (page: Page) => page.getByRole("alert");

/** The browser takes the focus from a disabled button only when it draws again. */
const drawn = (page: Page) => page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));

/** "Run" or "Run all". The name of the first one has its shortcut, too. */
const starts = (page: Page, name: string) =>
  page.getByRole("toolbar", { name: "Query" }).getByRole("button", { name: name === "Run" ? /^Run(?! all)/ : name });

/** Opens a tab for each table, which has one row with its name. */
async function open(page: Page, backend: Backend, names: string[]) {
  await backend.sql(names.map((name) => `create table ${name}(id int primary key, name text); insert into ${name} values (1, 'in ${name}')`).join(";"));
  await button(page, "Refresh all schemas").click();
  for (const name of names) {
    await treeItem(page, name).click();
    await expect(cell(page, `in ${name}`)).toBeVisible();
    // The explorer keeps the focus, to open the next one.
    await expect(page.getByRole("tree")).toBeFocused();
  }
}

test("the buttons for pages keep the focus on the last and the first page", async ({ workspace: page }) => {
  await run(page, "select g as n from generate_series(1, 250) g");
  await expect(pages(page)).toContainText("Page 1 of 3");
  const next = button(page, "Next page");
  const previous = button(page, "Previous page");
  // The buttons wait for the grid, whose code comes later than the rows.
  await expect(next).toBeEnabled();
  await expect(grid(page)).toBeVisible();
  await next.focus();
  await page.keyboard.press("Enter");
  await expect(pages(page)).toContainText("Page 2 of 3");
  await page.keyboard.press("Enter");
  await expect(pages(page)).toContainText("Page 3 of 3");
  await expect(next).toBeDisabled();
  await drawn(page);
  await expect(next).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(pages(page)).toContainText("201–250");
  await previous.focus();
  await page.keyboard.press("Enter");
  await expect(pages(page)).toContainText("Page 2 of 3");
  await expect(next).toBeEnabled();
  await page.keyboard.press("Enter");
  await expect(pages(page)).toContainText("Page 1 of 3");
  await expect(previous).toBeDisabled();
  await drawn(page);
  await expect(previous).toBeFocused();
});

for (const name of ["Run", "Run all"]) {
  test(`"${name}" keeps the focus while the query runs, and runs once for each press`, async ({ workspace: page, backend }) => {
    await backend.sql("create table runs(at timestamptz)");
    const release = await backend.hold();
    await editor(page).fill(`with once as (insert into runs values (now()) returning at) select ${HELD} from once`);
    const start = starts(page, name);
    await start.focus();
    await page.keyboard.down("Enter");
    await expect(status(page)).toContainText("Running");
    await expect(start).toBeDisabled();
    await drawn(page);
    await expect(start).toBeFocused();
    // Held, while it runs and after it has ended.
    await page.keyboard.down("Enter");
    await release();
    await expect(status(page)).toContainText(" ms");
    await page.keyboard.down("Enter");
    await page.keyboard.up("Enter");
    await expect(start).toBeFocused();
    await expect(start).toBeEnabled();
    expect(await backend.sql("select count(*) from runs")).toEqual([["1"]]);
    await page.keyboard.press("Enter");
    await expect.poll(() => backend.sql("select count(*) from runs")).toEqual([["2"]]);
  });
}

test("a click on Run leaves the focus and the selection in the text", async ({ workspace: page, backend }) => {
  await backend.sql("create table t(a int)");
  await editor(page).fill("insert into t values (1);\nselect 22 as b");
  await page.keyboard.press("Control+Home");
  await page.keyboard.press("Shift+End");
  await starts(page, "Run").click();
  await expect.poll(() => backend.sql("select count(*) from t")).toEqual([["1"]]);
  await expect(starts(page, "Run")).toBeEnabled();
  await expect(editor(page)).toBeFocused();
  expect(await page.evaluate(() => getSelection()!.toString())).toBe("insert into t values (1);");

  // What is typed goes on in the text, in place of the selection.
  await page.keyboard.press("Space");
  await page.keyboard.press("Enter");
  await expect(editor(page)).not.toContainText("insert");
  await starts(page, "Run all").click();
  await expect(cell(page, "22")).toBeVisible();
  await expect(editor(page)).toBeFocused();
  // If a key had run something, that would have been before this.
  expect(await backend.sql("select count(*) from t")).toEqual([["1"]]);
});

test("a click on Run gives the focus to nothing when nothing had it", async ({ workspace: page }) => {
  await editor(page).fill("select 22 as b");
  await editor(page).blur();
  await starts(page, "Run").click();
  await expect(cell(page, "22")).toBeVisible();
  await expect(starts(page, "Run")).toBeEnabled();
  await expect(page.locator("body")).toBeFocused();
});

test.describe("by touch", () => {
  test.use({ hasTouch: true });

  test("Run works", async ({ workspace: page }) => {
    await editor(page).fill("select 22 as b");
    await starts(page, "Run").tap();
    await expect(cell(page, "22")).toBeVisible();
    await expect(editor(page)).toBeFocused();
  });
});

for (const name of ["Commit", "Roll back"]) {
  test(`"${name}" gives the focus to the text, because its button goes away`, async ({ workspace: page }) => {
    await run(page, "begin");
    await button(page, name).focus();
    await page.keyboard.down("Enter");
    await page.keyboard.down("Enter");
    await page.keyboard.up("Enter");
    await expect(button(page, name)).toHaveCount(0);
    await drawn(page);
    await expect(editor(page)).toBeFocused();
    await expect(editor(page)).toHaveText("begin");
  });
}

test("the arrow keys go through the open tabs", async ({ workspace: page, backend }) => {
  await page.keyboard.press("Alt+n");
  await expect(tab(page, "query2")).toBeVisible();
  await open(page, backend, ["one", "two"]);
  await tab(page, "query1").click();
  await expect(editor(page)).toBeFocused();
  await tab(page, "query1").focus();
  for (const [key, names] of [["ArrowRight", ["query2", "one", "two", "query1", "query2"]], ["ArrowLeft", ["query1", "two"]]] as const) {
    for (const name of names) {
      await page.keyboard.press(key);
      await expect(tab(page, name)).toHaveAttribute("aria-selected", "true");
      await drawn(page);
      await expect(tab(page, name)).toBeFocused();
    }
  }
  await expect(cell(page, "in two")).toBeVisible();
  await expect(tab(page, "two")).toBeFocused();
});

test("what is shown has the focus when a tab is closed or opened by keyboard", async ({ workspace: page, backend }) => {
  await open(page, backend, ["one", "two", "three"]);
  await cell(page, "in three").click();
  await page.keyboard.press("Alt+w");
  await expect(cell(page, "in two")).toBeVisible();
  await expect(grid(page)).toBeFocused();

  // Closing another tab stays among the tabs.
  await button(page, "Close one").focus();
  await page.keyboard.press("Enter");
  await expect(tab(page, "one")).toHaveCount(0);
  await expect(tab(page, "two")).toBeFocused();
  // It stays there when the rows of the shown table are read again.
  const again = page.waitForResponse("**/table");
  await button(page, "Refresh results").evaluate((refresh: HTMLButtonElement) => refresh.click());
  await (await again).finished();
  await expect(button(page, "Refresh results")).toBeEnabled();
  await drawn(page);
  await expect(tab(page, "two")).toBeFocused();

  await tab(page, "query1").click();
  await expect(editor(page)).toBeFocused();
  await page.keyboard.press("Control+p");
  await page.keyboard.type("three");
  await expect(page.getByRole("option", { name: /three/ })).toBeVisible();
  await page.keyboard.press("Enter");
  await expect(cell(page, "in three")).toBeVisible();
  await expect(grid(page)).toBeFocused();

  // Without rows, its tab has it.
  await page.keyboard.press("Control+k");
  await page.keyboard.type("query statistics");
  await page.keyboard.press("Enter");
  await expect(tab(page, "Statistics")).toBeFocused();

  for (let i = 0; i < 3; i++) await page.keyboard.press("Alt+w");
  await expect(tab(page, "query1")).toHaveAttribute("aria-selected", "true");
  await expect(editor(page)).toBeFocused();
});

test("rows that arrive late do not take the focus from another tab", async ({ workspace: page, backend }) => {
  await open(page, backend, ["one"]);
  await tab(page, "query1").click();
  let release = () => {};
  const held = new Promise<void>((done) => (release = done));
  await page.route("**/table", async (route) => {
    await held;
    await route.continue();
  });
  await tab(page, "one").click();
  await button(page, "Refresh results").click();
  await button(page, "New tab").focus();
  release();
  await expect(cells(page).first()).toBeVisible();
  await expect(button(page, "New tab")).toBeFocused();
  await expect(alert(page)).toHaveCount(0);
});

test("the table has the focus after the way back from the connection form", async ({ workspace: page, backend }) => {
  await open(page, backend, ["one"]);
  await page.keyboard.press("Control+k");
  await page.keyboard.type("add connection");
  await page.keyboard.press("Enter");
  await button(page, "Cancel").focus();
  await page.keyboard.press("Enter");
  await expect(cell(page, "in one")).toBeVisible();
  await expect(grid(page)).toBeFocused();
});

test("a button that rests does nothing", async ({ workspace: page, backend }) => {
  const release = await backend.hold();
  await editor(page).fill(`select ${HELD}`);
  await starts(page, "Run").click();
  const explain = button(page, "Explain");
  await explain.focus();
  await expect(explain).toBeDisabled();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("menu")).toHaveCount(0);
  await expect(explain).toBeFocused();
  await release();
  await expect(explain).toBeEnabled();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("menu")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(explain).toBeFocused();
});

test("the button that reads a diagram again keeps the focus, and reads it once", async ({ workspace: page, backend }) => {
  await open(page, backend, ["one"]);
  await page.keyboard.press("Control+k");
  await page.keyboard.type("diagram of the default");
  await page.keyboard.press("Enter");
  const refresh = button(page, "Refresh diagram");
  await expect(refresh).toBeEnabled();
  let asked = 0;
  let release = () => {};
  const held = new Promise<void>((done) => (release = done));
  await page.route("**/diagram?**", async (route) => {
    asked++;
    await held;
    await route.continue();
  });
  await refresh.focus();
  await page.keyboard.press("Enter");
  await expect(refresh).toBeDisabled();
  await drawn(page);
  await expect(refresh).toBeFocused();
  await page.keyboard.press("Enter");
  release();
  await expect(refresh).toBeEnabled();
  await expect(refresh).toBeFocused();
  expect(asked).toBe(1);
});

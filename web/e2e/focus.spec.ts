import type { Page } from "@playwright/test";
import { expect, test, type Backend } from "./fixtures";
import { applied, button, cell, cells, command, editor, menuItem, run, status, treeItem } from "./helpers";

// The focus stays in the grid, or goes where the user went. Without it, the keys do nothing.

const grid = (page: Page) => page.getByRole("grid");
const active = (page: Page) => page.locator("[role=gridcell].active");
const alert = (page: Page) => page.getByRole("alert");
const input = (page: Page) => page.getByRole("textbox", { name: "Edit value" });
const filter = (page: Page) => page.getByRole("textbox", { name: "Filter rows" });
const header = (page: Page, name: RegExp) => page.getByRole("columnheader", { name });
const review = (page: Page) => page.getByRole("button", { name: /^Review/ });

const PEOPLE = `create table people(id int primary key, name text, twice int generated always as (id * 2) stored);
  insert into people select g, 'name ' || g from generate_series(1, 5) g`;
const LONG = "create table long(id int primary key, note text); insert into long select g, 'note ' || g from generate_series(1, 3000) g";
const MANY = "select g as n, 'row ' || g as label from generate_series(1, 3000) g";

async function openTable(page: Page, backend: Backend, script = PEOPLE, name = "people") {
  await backend.sql(script);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, name).click();
  await expect(cells(page).first()).toBeVisible();
}

/** Holds the answers to some requests until the returned function is called. */
async function hold(page: Page, url: string | RegExp) {
  let release = () => {};
  const held = new Promise<void>((done) => (release = done));
  await page.route(url, async (route) => {
    await held;
    await route.continue().catch(() => {});
  });
  return { asked: page.waitForRequest(url), release };
}

test("Escape in the field of a cell gives the focus to the grid", async ({ workspace: page, backend }) => {
  await openTable(page, backend);
  await cell(page, "name 2").click();
  await page.keyboard.type("dropped");
  await page.keyboard.press("Escape");
  await expect(input(page)).toHaveCount(0);
  await expect(grid(page)).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(active(page)).toHaveText("name 3");
  await page.keyboard.press("F2");
  await expect(input(page)).toHaveValue("name 3");
  await page.keyboard.press("Escape");
  await page.keyboard.type("kept");
  await page.keyboard.press("Enter");
  await expect(cell(page, "kept")).toHaveClass(/changed/);
  await expect(review(page)).toHaveText("Review 1 change");
});

test("a click beside the field of a cell keeps the value, and the focus goes where the click was", async ({ workspace: page, backend }) => {
  await openTable(page, backend);
  await cell(page, "name 2").click();
  await page.keyboard.type("typed");
  await filter(page).click();
  await expect(cell(page, "typed")).toHaveClass(/changed/);
  await expect(filter(page)).toBeFocused();
  await page.keyboard.type("id = 3");
  await expect(filter(page)).toHaveValue("id = 3");

  // Where nothing can have the focus, the grid keeps it.
  await cell(page, "name 4").click();
  await page.keyboard.type("more");
  await status(page).click();
  await expect(cell(page, "more")).toHaveClass(/changed/);
  await expect(grid(page)).toBeFocused();

  await cell(page, "name 5").click();
  await page.keyboard.type("last");
  await review(page).click();
  await expect(button(page, "Apply")).toBeFocused();
  await expect(page.getByRole("region", { name: "Review" })).toContainText("last");
});

test("the grid has the focus when the user comes back to a window that was left while editing", async ({ workspace: page, backend }) => {
  await openTable(page, backend);
  await cell(page, "name 2").click();
  await page.keyboard.type("typed");
  // The field still counts as focused while another window is in front.
  await input(page).evaluate((element) => element.dispatchEvent(new FocusEvent("blur")));
  await expect(cell(page, "typed")).toHaveClass(/changed/);
  await expect(grid(page)).toBeFocused();
});

test("what is typed in a cell is kept when the keyboard leaves the tab", async ({ workspace: page, backend }) => {
  const errors: string[] = [];
  page.on("pageerror", (e) => errors.push(e.message));
  await openTable(page, backend);
  await cell(page, "name 2").click();
  await page.keyboard.type("typed");
  await page.keyboard.press("Alt+n");
  await expect(editor(page)).toBeFocused();
  await page.getByRole("tab", { name: "people" }).click();
  await expect(cell(page, "typed")).toHaveClass(/changed/);
  expect(errors).toEqual([]);
});

/** Nothing has the focus then. */
async function openByKeyboard(page: Page) {
  await page.keyboard.press("Control+p");
  await page.keyboard.type("other");
  await expect(page.getByRole("option", { name: /other/ })).toBeVisible();
  await page.keyboard.press("Enter");
}

for (const [how, leave] of [
  ["for another tab", (page: Page) => button(page, "New tab").click()],
  ["for its details", (page: Page) => page.getByRole("tab", { name: "Details" }).click()],
  ["for another table by keyboard", openByKeyboard],
] as const) {
  test(`the way to the end stops without a word when the rows are left ${how}`, async ({ workspace: page, backend }) => {
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await openTable(page, backend, `${LONG}; create table other(id int primary key)`, "long");
    await cell(page, "1").click();
    const count = await hold(page, "**/count");
    await page.keyboard.press("Control+End");
    await count.asked;
    await leave(page);
    await expect(cells(page)).toHaveCount(0);
    const answer = page.waitForResponse("**/count");
    count.release();
    await (await answer).finished();
    await page.getByRole("tab", { name: "long" }).click();
    if (how === "for its details") await page.getByRole("tab", { name: "Data" }).click();
    await expect(page.getByRole("navigation", { name: "Pages" })).toContainText("of 3,000 rows");
    await expect(active(page)).toHaveText("1");
    await expect(alert(page)).toHaveCount(0);
    expect(errors).toEqual([]);
  });
}

test("a page that is on its way ends quietly when the rows are left", async ({ workspace: page, backend }) => {
  const errors: string[] = [];
  page.on("pageerror", (e) => errors.push(e.message));
  await openTable(page, backend, LONG, "long");
  await button(page, "Go to end").click();
  await expect(cell(page, "3000")).toBeVisible();
  await command(page, "Reload rows");
  await expect(cell(page, "1")).toBeVisible();
  const pages = page.getByRole("navigation", { name: "Pages" });
  while (!(await pages.textContent())!.includes("401–500")) await button(page, "Next page").click();
  const rows = await hold(page, /\/rows\?/);
  await button(page, "Next page").click();
  await rows.asked;
  await page.getByRole("tab", { name: "Details" }).click();
  await expect(grid(page)).toHaveCount(0);
  const answer = page.waitForResponse(/\/rows\?/);
  rows.release();
  await (await answer).finished();
  await page.getByRole("tab", { name: "Data" }).click();
  await expect(grid(page)).toBeVisible();
  await expect(alert(page)).toHaveCount(0);
  expect(errors).toEqual([]);
});

test("a change that waits for its rows ends when the rows are left, and says so", async ({ workspace: page, backend }) => {
  const errors: string[] = [];
  page.on("pageerror", (e) => errors.push(e.message));
  await openTable(page, backend, LONG, "long");
  await cell(page, "1").click();
  await button(page, "Go to end").click();
  await expect(cell(page, "3000")).toBeVisible();
  const rows = await hold(page, /\/rows\?/);
  await page.keyboard.press("Control+Shift+Home");
  await page.keyboard.press("Control+Delete");
  await rows.asked;
  await page.getByRole("tab", { name: "Details" }).click();
  await expect(grid(page)).toHaveCount(0);
  rows.release();
  await page.getByRole("tab", { name: "Data" }).click();
  await expect(alert(page)).toContainText("Nothing was changed, because you left these rows meanwhile.");
  await expect(cell(page, "1")).toBeVisible();
  await expect(review(page)).toHaveCount(0);
  expect(errors).toEqual([]);
});

test("rows that arrive late do not take the focus from where the user went", async ({ workspace: page, backend }) => {
  await openTable(page, backend, LONG, "long");
  await cell(page, "1").click();
  const count = await hold(page, "**/count");
  await page.keyboard.press("Control+End");
  await count.asked;
  await filter(page).click();
  await page.keyboard.type("id ");
  count.release();
  await expect(cell(page, "3000")).toBeVisible();
  await page.keyboard.type("< 9");
  await expect(filter(page)).toHaveValue("id < 9");
});

test("the way to the end gives up when a cell is edited meanwhile", async ({ workspace: page, backend }) => {
  await openTable(page, backend, LONG, "long");
  await cell(page, "note 2").click();
  const count = await hold(page, "**/count");
  await page.keyboard.press("Control+End");
  await count.asked;
  await page.keyboard.type("typed");
  const answer = page.waitForResponse("**/count");
  count.release();
  await (await answer).finished();
  await expect(page.getByRole("navigation", { name: "Pages" })).toContainText("of 3,000 rows");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("row", { name: /^edited/ })).toContainText("2typed");
});

test("a page that arrives late does not move a cell that is edited", async ({ workspace: page, backend }) => {
  await openTable(page, backend, LONG, "long");
  const pages = page.getByRole("navigation", { name: "Pages" });
  while (!(await pages.textContent())!.includes("401–500")) await button(page, "Next page").click();
  const rows = await hold(page, /\/rows\?/);
  await button(page, "Next page").click();
  await rows.asked;
  await cell(page, "note 402").click();
  await page.keyboard.type("typed");
  const answer = page.waitForResponse(/\/rows\?/);
  rows.release();
  await (await answer).finished();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("row", { name: /^edited/ })).toContainText("402typed");
});

test("the grid has the focus again after its table was read again", async ({ workspace: page, backend }) => {
  await openTable(page, backend);
  await cell(page, "name 2").click();
  await page.keyboard.press("Alt+ArrowDown");
  await expect(header(page, /^name/)).toHaveAttribute("aria-sort", "descending");
  await expect(grid(page)).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(active(page)).toHaveText("4");

  await active(page).click({ button: "right" });
  await menuItem(page, "Sort ascending").click();
  await expect(header(page, /^id/)).toHaveAttribute("aria-sort", "ascending");
  await expect(grid(page)).toBeFocused();

  await command(page, "Reload rows");
  await expect(cell(page, "name 1")).toBeVisible();
  await expect(grid(page)).toBeFocused();

  // The button goes away with the rows.
  const table = await hold(page, "**/table");
  await button(page, "Refresh results").click();
  await table.asked;
  await expect(grid(page)).toHaveCount(0);
  table.release();
  await expect(grid(page)).toBeFocused();
});

test("the focus stays where the user went while a table is read again", async ({ workspace: page, backend }) => {
  await openTable(page, backend);
  await cell(page, "name 2").click();
  const table = await hold(page, "**/table");
  await page.keyboard.press("Alt+ArrowDown");
  await table.asked;
  await filter(page).click();
  await page.keyboard.type("id ");
  table.release();
  await expect(cell(page, "name 1")).toBeVisible();
  await page.keyboard.type("= 2");
  await expect(filter(page)).toHaveValue("id = 2");
  await page.keyboard.press("Enter");
  await expect(cells(page)).toHaveText(["2", "name 2", "4"]);
  await expect(filter(page)).toBeFocused();
});

test("the grid has the focus after a review", async ({ workspace: page, backend }) => {
  await openTable(page, backend);
  await cell(page, "name 2").click();
  await page.keyboard.type("new");
  await page.keyboard.press("Enter");
  await review(page).press("Enter");
  await button(page, "Back to rows").press("Enter");
  await expect(cell(page, "new")).toBeVisible();
  await expect(grid(page)).toBeFocused();
  // A key that is still held was meant for the button.
  await review(page).press("Enter");
  await button(page, "Back to rows").focus();
  await page.keyboard.down("Enter");
  await expect(grid(page)).toBeFocused();
  await page.keyboard.down("Enter");
  await expect(input(page)).toHaveCount(0);
  await page.keyboard.up("Enter");
  await page.keyboard.press("Enter");
  await expect(input(page)).toBeFocused();
  await page.keyboard.press("Escape");

  // Also when the review was opened from elsewhere.
  await page.getByRole("tree").focus();
  await command(page, "Review changes");
  await button(page, "Back to rows").click();
  await expect(grid(page)).toBeFocused();

  await review(page).press("Enter");
  await expect(button(page, "Apply")).toBeFocused();
  await page.keyboard.press("Enter");
  await applied(page);
  await expect(grid(page)).toBeFocused();
});

test("the grid has the focus again after a query's rows were sorted or read again", async ({ workspace: page }) => {
  await run(page, MANY);
  await cell(page, "row 1").click();
  await page.keyboard.press("Alt+ArrowDown");
  await expect(cell(page, "row 999")).toBeVisible();
  await expect(grid(page)).toBeFocused();
  await page.keyboard.press("ArrowDown");
  const again = await hold(page, "**/refine");
  await button(page, "Refresh results").click();
  await again.asked;
  await expect(button(page, "Refresh results")).toBeDisabled();
  again.release();
  await expect(button(page, "Refresh results")).toBeEnabled();
  await expect(grid(page)).toBeFocused();

  // The button for a message is gone with it.
  await page.route("**/refine", (route) => route.abort());
  await page.keyboard.press("Alt+ArrowUp");
  await button(page, "Dismiss").press("Enter");
  await expect(alert(page)).toHaveCount(0);
  await expect(grid(page)).toBeFocused();

});

test("the grid of a query takes the focus only from what is beside it", async ({ workspace: page }) => {
  await run(page, "select 1 as a");
  await expect(cell(page, "1")).toBeVisible();
  await expect(editor(page)).toBeFocused();
  const again = await hold(page, "**/refine");
  await button(page, "Refresh results").click();
  await again.asked;
  await expect(page.locator("body")).toBeFocused();
  again.release();
  await expect(grid(page)).toBeFocused();

  // "Run all" is not beside it, and a click on it leaves the focus in the text.
  await editor(page).fill("select pg_sleep(0.3), 3 as a");
  await button(page, "Run all").click();
  await expect(cell(page, "3")).toBeVisible();
  await expect(button(page, "Run all")).toBeEnabled();
  await expect(editor(page)).toBeFocused();
});

test("dismissing a message gives the focus back", async ({ workspace: page, backend }) => {
  await openTable(page, backend);
  await cell(page, "10").click();
  await page.keyboard.type("7");
  await expect(alert(page)).toContainText("Postgres sets the column twice itself.");
  await button(page, "Dismiss").click();
  await expect(alert(page)).toHaveCount(0);
  await expect(grid(page)).toBeFocused();

  // A key that is still held was meant for the button.
  await page.keyboard.type("7");
  await cell(page, "name 1").click();
  await button(page, "Dismiss").focus();
  await page.keyboard.down("Enter");
  await expect(grid(page)).toBeFocused();
  await page.keyboard.down("Enter");
  await expect(input(page)).toHaveCount(0);
  await page.keyboard.up("Enter");
});

test("a menu that closes by itself gives the focus back", async ({ workspace: page, backend }) => {
  await openTable(page, backend);
  for (const event of ["resize", "blur"]) {
    await cell(page, "name 2").click({ button: "right" });
    await expect(page.getByRole("menuitem").first()).toBeFocused();
    await page.evaluate((event) => window.dispatchEvent(new Event(event)), event);
    await expect(page.getByRole("menu")).toHaveCount(0);
    await expect(grid(page)).toBeFocused();
  }
});

test("the focus is not lost when nothing had it before a message was dismissed", async ({ workspace: page }) => {
  const dismissed = async () => {
    await page.route("**/api/settings/theme", (route) => route.abort());
    await command(page, "Change theme");
    await expect(alert(page)).toBeVisible();
    await page.evaluate(() => (document.activeElement as HTMLElement).blur());
    await button(page, "Dismiss").click();
    await expect(alert(page)).toHaveCount(0);
  };
  await dismissed();
  await expect(editor(page)).toBeFocused();
  await run(page, MANY);
  await expect(grid(page)).toBeVisible();
  await dismissed();
  await expect(grid(page)).toBeFocused();
});

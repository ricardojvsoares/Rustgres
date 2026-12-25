import type { Page } from "@playwright/test";
import { expect, test, type Backend } from "./fixtures";
import { button, cell, cells, editor, status, treeItem } from "./helpers";

// The focus stays in the grid, or goes where the user went. Without it, the keys do nothing.

const grid = (page: Page) => page.getByRole("grid");
const active = (page: Page) => page.locator("[role=gridcell].active");
const alert = (page: Page) => page.getByRole("alert");
const input = (page: Page) => page.getByRole("textbox", { name: "Edit value" });
const filter = (page: Page) => page.getByRole("textbox", { name: "Filter rows" });
const review = (page: Page) => page.getByRole("button", { name: /^Review/ });

const PEOPLE = `create table people(id int primary key, name text, twice int generated always as (id * 2) stored);
  insert into people select g, 'name ' || g from generate_series(1, 5) g`;
const LONG = "create table long(id int primary key, note text); insert into long select g, 'note ' || g from generate_series(1, 3000) g";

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

for (const [how, leave] of [
  ["for another tab", (page: Page) => button(page, "New tab").click()],
  ["for its details", (page: Page) => page.getByRole("tab", { name: "Details" }).click()],
] as const) {
  test(`the way to the end stops without a word when the rows are left ${how}`, async ({ workspace: page, backend }) => {
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await openTable(page, backend, LONG, "long");
    await cell(page, "1").click();
    const count = await hold(page, "**/count");
    await page.keyboard.press("Control+End");
    await count.asked;
    await leave(page);
    await expect(grid(page)).toHaveCount(0);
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

test("a change that waits for its rows ends quietly when the rows are left", async ({ workspace: page, backend }) => {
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
  await expect(review(page)).toHaveText("Review 3000 changes");
  await expect(alert(page)).toHaveCount(0);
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

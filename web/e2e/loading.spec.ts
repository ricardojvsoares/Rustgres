import type { Page } from "@playwright/test";
import { expect, test } from "./fixtures";
import { button, cell, cells, editor, menuItem, run, setting, treeItem } from "./helpers";

/** Everything the page needs for its first screen is there by now, so this only stops what is loaded later. */
const LATER = "**/assets/*";
const settings = (page: Page) => page.getByRole("dialog", { name: "Settings" });
const query2 = (page: Page) => page.getByRole("tab", { name: "query2" });
/** Parts whose styles came along. Without them a part would still open, but look broken. */
const styled = (page: Page, part: string) =>
  page.evaluate((part) => [...document.styleSheets].some((sheet) => sheet.href?.includes(`/${part}-`) && sheet.cssRules.length), part);

async function command(page: Page, name: string) {
  await page.keyboard.press("Control+k");
  await page.keyboard.type(name);
  await page.keyboard.press("Enter");
}

test("Settings that cannot be loaded say so, and open once Rustgres is back", async ({ workspace: page }) => {
  await page.route(LATER, (route) => route.abort());
  await page.keyboard.press("Control+,");
  await expect(page.getByRole("alert")).toContainText("could not be loaded");
  await expect(page.getByRole("alert")).toContainText("try again");
  await page.keyboard.press("Alt+n");
  await expect(query2(page)).toBeVisible();

  // The styles arrive, but the code does not.
  await page.unroute(LATER);
  await page.route("**/assets/Settings-*.js", (route) => route.abort());
  await button(page, "Dismiss").click();
  await page.keyboard.press("Control+,");
  await expect(page.getByRole("alert")).toContainText("could not be loaded");

  await page.unroute("**/assets/Settings-*.js");
  await page.keyboard.press("Control+,");
  await expect(settings(page)).toBeVisible();
  expect(await styled(page, "Settings")).toBe(true);
  await page.keyboard.press("Escape");
  await expect(settings(page)).toHaveCount(0);
  await setting(page, "Editor", (dialog) => dialog.getByLabel("Font size").fill("18"));
});

/** Keeps later parts back until the returned function is called. */
async function hold(page: Page) {
  let arrive = () => {};
  const held = new Promise<void>((resolve) => (arrive = resolve));
  await page.route(LATER, async (route) => {
    await held;
    await route.continue();
  });
  return arrive;
}

test("shortcuts wait while Settings are on their way", async ({ workspace: page }) => {
  await editor(page).fill("select 1");
  const arrive = await hold(page);
  await page.keyboard.press("Control+,");
  await page.evaluate(() => {
    const kept: string[] = [];
    window.addEventListener("keydown", (event) => event.defaultPrevented || kept.push(event.key));
    Object.assign(window, { kept });
  });
  // The browser would print or save the page if it got these.
  for (const keys of ["Control+s", "Control+p", "Alt+n"]) {
    await page.keyboard.press(keys);
    await expect(page.getByRole("dialog"), keys).toHaveCount(0);
  }
  await expect(query2(page)).toHaveCount(0);
  expect(await page.evaluate(() => (window as unknown as { kept: string[] }).kept.filter((key) => key.length === 1))).toEqual([]);
  arrive();
  await expect(settings(page)).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(1);
  await page.keyboard.press("Escape");
  await expect(page.getByRole("tab", { name: "query1" })).toBeVisible();
  await expect(query2(page)).toHaveCount(0);
});

test("Escape while Settings are on their way keeps what the connection form holds", async ({ workspace: page }) => {
  const arrive = await hold(page);
  await button(page, "Add connection").click();
  await page.getByLabel("Name").fill("half written");
  await page.keyboard.press("Control+,");
  await page.keyboard.press("Escape");
  arrive();
  await expect(settings(page)).toBeVisible();
  await expect(page.getByLabel("Name")).toHaveValue("half written");
});

test("a view that cannot be loaded says so and can be tried again", async ({ workspace: page }) => {
  await page.route(LATER, (route) => route.abort());
  await command(page, "Open the full history");
  await expect(page.getByRole("alert")).toContainText("could not be loaded");
  await expect(page.getByRole("alert")).not.toContainText("module");
  await button(page, "Try again").click();
  await expect(page.getByRole("alert")).toContainText("could not be loaded");
  await page.unroute(LATER);
  await button(page, "Try again").click();
  await expect(page.getByRole("searchbox", { name: "Search history" })).toBeVisible();
  await expect(page.getByRole("alert")).toHaveCount(0);
  expect(await styled(page, "HistoryView")).toBe(true);
});

const grid = (page: Page) => page.getByRole("grid");
const pager = (page: Page) => page.getByRole("navigation", { name: "Pages" });

test("rows whose grid cannot be loaded say so, and are shown once Rustgres is back", async ({ workspace: page }) => {
  await page.route(LATER, (route) => route.abort());
  await editor(page).fill("select 'here' as a");
  await page.keyboard.press("Control+Enter");
  await expect(page.getByRole("alert")).toContainText("could not be loaded");
  await expect(page.getByRole("alert")).not.toContainText("module");
  await expect(pager(page)).toContainText("1 row");
  await button(page, "Try again").click();
  await expect(page.getByRole("alert")).toContainText("could not be loaded");
  // The next run tries again by itself.
  await run(page, "select 'here' as a");
  await expect(page.getByRole("alert")).toContainText("could not be loaded");
  await page.unroute(LATER);
  await button(page, "Try again").click();
  await expect(cell(page, "here")).toBeVisible();
  await expect(page.getByRole("alert")).toHaveCount(0);
  expect(await styled(page, "Grid")).toBe(true);
});

test("the first rows wait for the grid without moving anything, and the next ones need no download", async ({ workspace: page }) => {
  const arrive = await hold(page);
  await run(page, "select g as n, 'row ' || g as label from generate_series(1, 2000) g");
  await expect(editor(page)).toBeFocused();
  await expect(grid(page)).toHaveCount(0);
  await expect(page.getByText("Loading…")).toBeVisible();
  await expect(pager(page)).toContainText("1–100 of 500+ rows");
  const place = await pager(page).boundingBox();
  arrive();
  await expect(cell(page, "row 1")).toBeVisible();
  expect(await pager(page).boundingBox()).toEqual(place);
  await expect(editor(page)).toBeFocused();
  await button(page, "Next page").click();
  await expect(cell(page, "row 101")).toBeInViewport();

  const asked: string[] = [];
  page.on("request", (request) => request.url().includes("/assets/") && asked.push(request.url()));
  await run(page, "select 'next' as a");
  await expect(cell(page, "next")).toBeVisible();
  expect(asked).toEqual([]);
});

test("what is asked of a grid that is still on its way is done when it is there", async ({ workspace: page, backend }) => {
  await backend.sql("create table orders(id int primary key, note text); insert into orders values (1, 'first')");
  await button(page, "Refresh all schemas").click();
  const arrive = await hold(page);
  await run(page, "select g as n, 'row ' || g as label from generate_series(1, 2000) g");
  await button(page, "Next page").click();
  arrive();
  await expect(cell(page, "row 101")).toBeInViewport();
  await expect(pager(page)).toContainText("101–200");

  await page.reload();
  const again = await hold(page);
  await treeItem(page, "orders").click();
  await button(page, "Add row").click();
  await expect(grid(page)).toHaveCount(0);
  again();
  await expect(page.getByRole("rowheader", { name: "new" })).toBeVisible();
  await expect(grid(page)).toBeFocused();
});

test("what was asked of a grid that could not be loaded is forgotten", async ({ workspace: page }) => {
  let fail = () => {};
  const held = new Promise<void>((resolve) => (fail = resolve));
  await page.route(LATER, async (route) => {
    await held;
    await route.abort();
  });
  await run(page, "select g as n, 'row ' || g as label from generate_series(1, 2000) g");
  await button(page, "Next page").click();
  fail();
  await expect(page.getByRole("alert")).toContainText("could not be loaded");
  await button(page, "Next page").click();
  await page.unroute(LATER);
  await button(page, "Try again").click();
  await expect(cell(page, "row 1")).toBeInViewport();
  await expect(pager(page)).toContainText("1–100");
});

test("a table that is opened to be edited gets the focus when its grid is there", async ({ workspace: page, backend }) => {
  await backend.sql("create table orders(id int primary key, note text); insert into orders values (1, 'first')");
  await button(page, "Refresh all schemas").click();
  const arrive = await hold(page);
  await treeItem(page, "orders").click({ button: "right" });
  await menuItem(page, "Edit data").click();
  await expect(pager(page)).toContainText("1 row");
  await expect(cells(page)).toHaveCount(0);
  arrive();
  await expect(cell(page, "first")).toBeVisible();
  await expect(grid(page)).toBeFocused();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.type("typed");
  await page.keyboard.press("Enter");
  await expect(cell(page, "typed")).toHaveClass(/changed/);
});

test("SQL stays as it is when the formatter cannot be loaded", async ({ workspace: page }) => {
  await editor(page).fill("select 1,2");
  await page.route(LATER, (route) => route.abort());
  await page.keyboard.press("Control+Shift+f");
  await expect(page.getByRole("alert")).toContainText("could not be loaded");
  await expect(page.getByRole("alert")).not.toContainText("module");
  await expect(editor(page)).toHaveText("select 1,2");
  await page.unroute(LATER);
  await page.keyboard.press("Control+Shift+f");
  await expect(page.locator(".cm-line")).toHaveText(["SELECT", "  1,", "  2"]);
});

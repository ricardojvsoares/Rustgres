import type { Page } from "@playwright/test";
import { expect, login, test, type Backend } from "./fixtures";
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
const GRID = "**/assets/Grid-*";
const MANY = "select g as n, 'row ' || g as label from generate_series(1, 3000) g";

/** Holds the grid back from the start, because the page asks for it soon after it was opened. */
const late = test.extend<{ download: { arrive: () => void; fail: () => void } }>({
  download: [
    async ({ page }, use) => {
      let decide = (_arrives: boolean) => {};
      let decided = new Promise<boolean>((resolve) => (decide = resolve));
      await page.route(GRID, async (route) => {
        await ((await decided) ? route.continue() : route.abort()).catch(() => {});
      });
      const answer = (arrives: boolean) => () => {
        decide(arrives);
        decided = Promise.resolve(arrives);
      };
      await use({ arrive: answer(true), fail: answer(false) });
    },
    { auto: true },
  ],
});

async function openTable(page: Page, backend: Backend, name: string, script: string) {
  await backend.sql(script);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, name).click();
  await expect(pager(page)).toBeVisible();
}

const ORDERS = "create table orders(id int primary key, note text); insert into orders select g, 'note ' || g from generate_series(1, 300) g";

/** Whether the palette offers these. */
async function offered(page: Page, names: string[]) {
  const found: Record<string, boolean> = {};
  for (const name of names) {
    await page.keyboard.press("Control+k");
    await page.keyboard.type(name);
    const option = page.getByRole("option").filter({ has: page.getByText(name, { exact: true }) });
    found[name] = (await option.getAttribute("aria-disabled")) !== "true";
    await page.keyboard.press("Escape");
    await expect(page.getByRole("dialog")).toHaveCount(0);
  }
  return found;
}

late("rows whose grid cannot be loaded say so, and are shown once Rustgres is back", async ({ workspace: page, download }) => {
  download.fail();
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
  download.arrive();
  await button(page, "Try again").click();
  await expect(cell(page, "here")).toBeVisible();
  await expect(page.getByRole("alert")).toHaveCount(0);
  expect(await styled(page, "Grid")).toBe(true);
});

late("the first rows wait for the grid without moving anything, and the next ones need no download", async ({ workspace: page, download }) => {
  await run(page, MANY);
  await expect(editor(page)).toBeFocused();
  await expect(grid(page)).toHaveCount(0);
  await expect(page.getByText("Loading…")).toBeVisible();
  await expect(pager(page)).toContainText("1–100 of 500+ rows");
  const place = await pager(page).boundingBox();
  download.arrive();
  await expect(cell(page, "row 1")).toBeVisible();
  expect(await pager(page).boundingBox()).toEqual(place);
  await expect(editor(page)).toBeFocused();

  const asked: string[] = [];
  page.on("request", (request) => request.url().includes("/assets/") && asked.push(request.url()));
  await run(page, "select 'next' as a");
  await expect(cell(page, "next")).toBeVisible();
  expect(asked).toEqual([]);
});

late("a table can be changed as soon as its grid is there, and not before", async ({ workspace: page, backend, download }) => {
  await openTable(page, backend, "orders", ORDERS);
  const NEED = ["Add row", "Delete row", "Set NULL", "Copy cell", "Copy row", "Next page"];
  for (const name of NEED) await expect(button(page, name), name).toBeDisabled();
  for (const name of ["Refresh results", "Export CSV", "Export JSON"]) await expect(button(page, name), name).toBeEnabled();
  await expect(page.getByRole("textbox", { name: "Filter rows" })).toBeEnabled();
  expect(await offered(page, ["Add row", "Delete row", "Set NULL", "Copy selected rows", "Export CSV", "Export JSON", "Reload rows"])).toEqual({
    "Add row": false, "Delete row": false, "Set NULL": false, "Copy selected rows": false,
    "Export CSV": true, "Export JSON": true, "Reload rows": true,
  });
  // Leaving the tab changes nothing about that.
  await page.getByRole("tab", { name: "query1" }).click();
  await page.getByRole("tab", { name: "orders" }).click();
  for (const name of NEED) await expect(button(page, name), name).toBeDisabled();

  download.arrive();
  await button(page, "Delete row").click();
  await button(page, "Add row").click();
  await expect(page.getByRole("rowheader", { name: "deleted" })).toHaveCount(1);
  await expect(page.getByRole("rowheader", { name: "new" })).toHaveCount(1);
  await button(page, "Undo change").click();
  await button(page, "Set NULL").click();
  await expect(page.getByRole("alert")).toHaveCount(0);
  for (const name of NEED) await expect(button(page, name), name).toBeEnabled();

  // Rows that are not on screen are not offered either.
  expect(await offered(page, ["Export CSV"])).toEqual({ "Export CSV": true });
  await page.getByRole("button", { name: /^Review/ }).click();
  await expect(page.getByRole("region", { name: "Review" })).toBeVisible();
  expect(await offered(page, ["Export CSV", "Export JSON"])).toEqual({ "Export CSV": false, "Export JSON": false });
});

late("the pages of a result can be turned as soon as the grid is there, and not before", async ({ workspace: page, context, download }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await run(page, MANY);
  for (const name of ["Next page", "Go to end", "Copy cell"]) await expect(button(page, name), name).toBeDisabled();
  await expect(button(page, "Filter")).toBeEnabled();
  expect(await offered(page, ["Go to last row", "Copy selected cells", "Sort column ascending", "Export CSV"])).toEqual({
    "Go to last row": false, "Copy selected cells": false, "Sort column ascending": false, "Export CSV": true,
  });
  download.arrive();
  await button(page, "Next page").click();
  await button(page, "Next page").click();
  await expect(pager(page)).toContainText("201–300");
  await button(page, "Previous page").click();
  await expect(pager(page)).toContainText("101–200");
  await command(page, "Go to last row");
  await expect(cell(page, "row 3000")).toBeInViewport();
  await command(page, "Copy selected cells");
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe("3000");
});

late("rows can be exported although the grid could not be loaded", async ({ workspace: page, download }) => {
  download.fail();
  await run(page, "select 'here' as a");
  await expect(page.getByRole("alert")).toContainText("could not be loaded");
  await expect(button(page, "Copy cell")).toBeDisabled();
  for (const start of [() => button(page, "Export CSV").click(), () => command(page, "Export CSV")]) {
    const file = page.waitForEvent("download");
    await start();
    expect((await file).suggestedFilename()).toBe("query1.csv");
  }
  // Nothing is left to export when the rows are put away.
  await page.keyboard.press("Alt+j");
  expect(await offered(page, ["Export CSV"])).toEqual({ "Export CSV": false });
});

late("a table that is opened to be edited gets the focus when its grid is there", async ({ workspace: page, backend, download }) => {
  await backend.sql(ORDERS);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "orders").click({ button: "right" });
  await menuItem(page, "Edit data").click();
  await expect(pager(page)).toBeVisible();
  await expect(cells(page)).toHaveCount(0);
  download.arrive();
  await expect(cell(page, "note 1")).toBeVisible();
  await expect(grid(page)).toBeFocused();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.type("typed");
  await page.keyboard.press("Enter");
  await expect(cell(page, "typed")).toHaveClass(/changed/);
});

late("a grid that arrives does not take the focus from where the user went", async ({ workspace: page, backend, download }) => {
  await backend.sql(ORDERS);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "orders").click({ button: "right" });
  await menuItem(page, "Edit data").click();
  await expect(pager(page)).toBeVisible();
  const filter = page.getByRole("textbox", { name: "Filter rows" });
  await filter.click();
  await page.keyboard.type("id ");
  download.arrive();
  await expect(cell(page, "note 1")).toBeVisible();
  await expect(button(page, "Add row")).toBeEnabled();
  await page.keyboard.type("= 7");
  await expect(filter).toHaveValue("id = 7");
  await expect(filter).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(cells(page)).toHaveText(["7", "note 7"]);
  await expect(filter).toBeFocused();
});

late("after another try the focus is where it would have been", async ({ workspace: page, backend, download }) => {
  await backend.sql(ORDERS);
  await button(page, "Refresh all schemas").click();
  download.fail();
  await run(page, "select 'here' as a");
  await expect(editor(page)).toBeFocused();
  await treeItem(page, "orders").click({ button: "right" });
  await menuItem(page, "Edit data").click();
  await button(page, "Try again").press("Enter");
  await expect(page.getByRole("alert")).toContainText("could not be loaded");
  await expect(button(page, "Try again")).toBeFocused();
  download.arrive();
  await page.keyboard.press("Enter");
  await expect(cell(page, "note 1")).toBeVisible();
  await expect(grid(page)).toBeFocused();
});

late("a click on nothing in particular leaves the focus to the grid", async ({ workspace: page, backend, download }) => {
  await backend.sql(ORDERS);
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "orders").click({ button: "right" });
  await menuItem(page, "Edit data").click();
  await page.getByText("Loading…").click();
  await expect(page.locator("body")).toBeFocused();
  download.arrive();
  await expect(cell(page, "note 1")).toBeVisible();
  await expect(grid(page)).toBeFocused();
});

late("a palette that is open offers what needs the grid once that is there, and nothing moves", async ({ workspace: page, context, download }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await run(page, MANY);
  await page.keyboard.press("Control+k");
  await page.keyboard.type("co");
  const options = page.getByRole("dialog").getByRole("option");
  const copy = options.filter({ hasText: "Copy selected cells" });
  await expect(copy).toHaveAttribute("aria-disabled", "true");
  await page.keyboard.press("ArrowDown");
  const chosen = page.getByRole("dialog").getByRole("option", { selected: true });
  const [titles, before] = [await options.allTextContents(), await chosen.textContent()];
  download.arrive();
  await expect(copy).toHaveAttribute("aria-disabled", "false");
  expect(await options.allTextContents()).toEqual(titles);
  await expect(chosen).toHaveText(before!);
  await copy.click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe("1");
});

late("another try for the rows of a query leads back to the editor", async ({ workspace: page, download }) => {
  download.fail();
  await run(page, "select 'here' as a");
  await expect(page.getByRole("alert")).toContainText("could not be loaded");
  download.arrive();
  await button(page, "Try again").press("Enter");
  await expect(cell(page, "here")).toBeVisible();
  await expect(editor(page)).toBeFocused();
  // The cursor is where it was, too.
  await page.keyboard.type(" -- more");
  await expect(editor(page)).toHaveText("select 'here' as a -- more");
});

test("the grid is downloaded once the workspace is open, and not before", async ({ page, backend }) => {
  const asked: string[] = [];
  page.on("request", (request) => request.url().includes("/assets/Grid-") && asked.push(request.url()));
  // Time stands still except where it is moved, however long the rest takes.
  await page.clock.install({ time: 0 });
  await page.clock.pauseAt(1_000);
  await page.goto("/");
  await expect(page.getByLabel("Password")).toBeVisible();
  await page.clock.runFor(60_000);
  await login(page);
  await expect(page.getByLabel("Database")).toBeVisible();
  await page.clock.runFor(60_000);
  await backend.connect();
  await page.reload();
  await expect(editor(page)).toBeVisible();
  await page.clock.runFor(1_900);
  // Leaving the workspace puts it off.
  await command(page, "Manage connections");
  await expect(page.getByRole("heading", { name: "Connections" })).toBeVisible();
  await page.clock.runFor(60_000);
  expect(asked).toEqual([]);
  const arrived = page.waitForResponse((r) => /Grid-.*\.js/.test(r.url()));
  await button(page, "Open shop").click();
  await expect(editor(page)).toBeVisible();
  await page.clock.runFor(1_900);
  expect(asked).toEqual([]);
  await page.clock.runFor(200);
  await (await arrived).finished();
  await page.clock.resume();
  // The import and the styles come after the fetch.
  await expect.poll(() => styled(page, "Grid")).toBe(true);
  asked.length = 0;
  await run(page, "select 'here' as a");
  await expect(cell(page, "here")).toBeVisible();
  expect(asked).toEqual([]);
});

test("a grid that came with the first result is not downloaded again", async ({ page, backend }) => {
  await page.clock.install({ time: 0 });
  await page.clock.pauseAt(1_000);
  await backend.connect();
  await login(page);
  await run(page, "select 'here' as a");
  await expect(cell(page, "here")).toBeVisible();
  const asked: string[] = [];
  page.on("request", (request) => request.url().includes("/assets/Grid-") && asked.push(request.url()));
  await page.clock.runFor(60_000);
  // Long enough for a request that this has started.
  await page.evaluate(() => fetch("/healthz"));
  expect(asked).toEqual([]);
});

late("nothing is said when the grid cannot be downloaded early", async ({ workspace: page, download }) => {
  const errors: Error[] = [];
  page.on("pageerror", (error) => errors.push(error));
  const imported: string[] = [];
  page.on("request", (request) => /Grid-.*\.js/.test(request.url()) && request.resourceType() !== "fetch" && imported.push(request.url()));
  const failed = page.waitForEvent("requestfailed", (request) => /Grid-.*\.js/.test(request.url()));
  download.fail();
  await failed;
  // What the page does about it is done once it answers again.
  await expect(editor(page)).toBeVisible();
  await page.evaluate(() => new Promise((resolve) => setTimeout(resolve)));
  await expect(page.getByRole("alert")).toHaveCount(0);
  expect(errors).toEqual([]);
  // Some browsers would never try such an import again.
  expect(imported).toEqual([]);
  download.arrive();
  await run(page, "select 'here' as a");
  await expect(cell(page, "here")).toBeVisible();
  await expect(page.getByRole("alert")).toHaveCount(0);
});

test("a grid that Rustgres no longer has is not imported", async ({ workspace: page }) => {
  await page.route(GRID, (route) => route.fulfill({ status: 404 }));
  const imported: string[] = [];
  page.on("request", (request) => request.url().includes("/assets/Grid-") && request.resourceType() !== "fetch" && imported.push(request.url()));
  await run(page, "select 'here' as a");
  await expect(page.getByRole("alert")).toContainText("could not be loaded");
  expect(imported).toEqual([]);
  await page.unroute(GRID);
  await button(page, "Try again").click();
  await expect(cell(page, "here")).toBeVisible();
});

/** Answers late, so that the page is drawn while it waits. */
const slowly = (page: Page, path: string) =>
  page.route(path, async (route) => {
    await new Promise((resolve) => setTimeout(resolve, 300));
    await route.continue();
  });

test("a button keeps the focus while new rows replace the old ones", async ({ workspace: page, backend }) => {
  await run(page, MANY);
  await cell(page, "row 1").click();
  await slowly(page, "**/refine");
  await button(page, "Next page").press("Enter");
  await expect(pager(page)).toContainText("101–200");
  await command(page, "Sort column descending");
  await expect(cell(page, "row 999")).toBeVisible();
  await expect(button(page, "Next page")).toBeFocused();

  await openTable(page, backend, "orders", ORDERS);
  await expect(cell(page, "note 1")).toBeVisible();
  await slowly(page, "**/table");
  await button(page, "Add row").focus();
  await command(page, "Sort column descending");
  await expect(cell(page, "300")).toBeVisible();
  await expect(button(page, "Add row")).toBeFocused();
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

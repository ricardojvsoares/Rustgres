import type { Page } from "@playwright/test";
import { expect, test } from "./fixtures";

const MILLION = "select g, 'row ' || g as label from generate_series(1, 1000000) g";
const status = (page: Page) => page.getByRole("status", { name: "Tab status" });
const grid = (page: Page) => page.getByRole("grid");
const cell = (page: Page, name: string) => page.getByRole("gridcell", { name, exact: true });
const active = (page: Page) => page.locator("[role=gridcell].active");

async function run(page: Page, sql: string) {
  await page.getByRole("textbox", { name: "SQL" }).fill(sql);
  await page.keyboard.press("Control+Enter");
  await expect(page.getByRole("gridcell").first()).toBeVisible();
}

/** The number of the first row in view. */
const firstRow = (page: Page) =>
  grid(page).evaluate((g) => {
    const head = g.querySelector("[role=columnheader]")!.getBoundingClientRect().bottom;
    const numbers = [...g.querySelectorAll("[role=rowheader]")];
    // Between a scroll and its redraw, no row is in view.
    const first = numbers.find((n) => n.getBoundingClientRect().bottom > head + 1);
    return Number(first?.textContent?.replaceAll(",", "") ?? NaN);
  });

test("a million rows scroll from start to end", async ({ workspace: page }) => {
  await run(page, MILLION);
  await expect(status(page)).toContainText("500+ rows");
  await grid(page).hover();
  await page.mouse.wheel(0, 14_000);
  await expect(cell(page, "row 502")).toBeVisible();
  await page.getByRole("button", { name: "Go to end" }).click();
  await expect(cell(page, "row 1000000")).toBeInViewport();
  await expect(status(page)).toContainText("1,000,000 rows");
  expect(await page.getByRole("row").count()).toBeLessThan(100);

  await page.keyboard.press("Control+Home");
  await expect(cell(page, "row 1")).toBeInViewport();
  await grid(page).evaluate((g) => (g.scrollTop = g.scrollHeight / 2));
  await expect.poll(async () => Math.abs((await firstRow(page)) - 500_000)).toBeLessThan(200);
  await expect(page.getByRole("gridcell", { name: /^row 500\d\d\d$|^row 499\d\d\d$/ }).first()).toBeVisible();

  const before = await firstRow(page);
  await grid(page).hover();
  for (let i = 0; i < 5; i++) await page.mouse.wheel(0, 100);
  await expect.poll(async () => (await firstRow(page)) - before).toBeGreaterThan(14);
  expect((await firstRow(page)) - before).toBeLessThan(22);
});

test("NULL is not mistaken for text", async ({ workspace: page }) => {
  await run(page, "select null as a, '' as b, 'NULL' as c");
  const looks = await page.getByRole("gridcell").evaluateAll((cells) =>
    cells.map((c) => [c.textContent!.trim(), getComputedStyle(c).fontStyle]),
  );
  expect(looks).toEqual([["NULL", "italic"], ["", "normal"], ["NULL", "normal"]]);
});

test("the keyboard moves and selects", async ({ workspace: page }) => {
  await run(page, "select g as a, g * 10 as b, 'x' || g as c from generate_series(1, 200) g");
  await cell(page, "1").click();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("ArrowDown");
  await expect(active(page)).toHaveText("20");
  await page.keyboard.press("End");
  await expect(active(page)).toHaveText("x2");
  await page.keyboard.press("Home");
  await expect(active(page)).toHaveText("2");
  await page.keyboard.press("PageDown");
  const row = Number(await active(page).textContent());
  expect(row).toBeGreaterThan(8);
  await expect(active(page)).toBeInViewport();
  await page.keyboard.press("PageUp");
  await expect(active(page)).toHaveText("2");
  await page.keyboard.press("Control+End");
  await expect(active(page)).toHaveText("x200");
  await expect(active(page)).toBeInViewport();
  const id = await grid(page).getAttribute("aria-activedescendant");
  await expect(page.locator(`[id="${id}"]`)).toHaveText("x200");
});

test("the end of a result that is still arriving is its real end", async ({ workspace: page }) => {
  await run(page, "select g, case when g = 150 then pg_sleep(0.5)::text end as slow, 'x' || g as c from generate_series(1, 200) g");
  await cell(page, "1").click();
  await page.keyboard.press("Control+End");
  await expect(active(page)).toHaveText("x200");
});

test("cells and ranges are copied", async ({ workspace: page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  const copied = () => page.evaluate(async () => (await navigator.clipboard.readText()).replaceAll("\r\n", "\n"));
  await run(page, "select g as a, case g when 2 then E'tab\\there' when 3 then null else 'v' || g end as b, repeat('é', 6000) as c from generate_series(1, 3) g");
  await cell(page, "v1").click();
  await page.keyboard.press("Control+c");
  await expect.poll(copied).toBe("v1");
  await cell(page, "1").click();
  await page.keyboard.press("Shift+ArrowRight");
  await page.keyboard.press("Shift+ArrowDown");
  await page.keyboard.press("Shift+ArrowDown");
  await page.keyboard.press("Control+c");
  await expect.poll(copied).toBe('1\tv1\n2\t"tab\there"\n3\t');
});

test("copying a cell waits for its row", async ({ workspace: page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await run(page, MILLION);
  let release = () => {};
  const held = new Promise<void>((done) => (release = done));
  await page.route(/\/rows\?/, async (route) => {
    await held;
    await route.continue();
  });
  await cell(page, "1").click();
  await page.keyboard.press("Control+End");
  await expect(page.locator("[role=row][aria-rowindex='1000001']")).toBeInViewport();
  await page.keyboard.press("Control+c");
  release();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe("row 1000000");
});

test("a long value opens in full", async ({ workspace: page }) => {
  await run(page, "select g, repeat('é', 6000) as long from generate_series(1, 200) g");
  await cell(page, "1").click();
  await page.keyboard.press("Control+End");
  await page.keyboard.press("Home");
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("Enter");
  const dialog = page.getByRole("dialog");
  await expect(dialog).toContainText("12,000 bytes");
  expect(await dialog.locator("pre").textContent()).toBe("é".repeat(6000));
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect(grid(page)).toBeFocused();
});

test("JSON is laid out without changing its values", async ({ workspace: page }) => {
  await run(page, `select '{"id": 9007199254740993, "b": 1.10, "2": [], "b": 2}'::json as doc`);
  await page.getByRole("gridcell").first().click();
  await page.keyboard.press("Space");
  const text = page.getByRole("dialog", { name: "Value of doc" }).locator("pre");
  await expect(text).toHaveText('{\n  "id": 9007199254740993,\n  "b": 1.10,\n  "2": [],\n  "b": 2\n}');
  expect(await text.innerText()).toContain('\n  "b": 1.10,\n');
});

test("a closed result keeps its rows and can be run again", async ({ workspace: page, backend }) => {
  await run(page, MILLION);
  await backend.sql(
    "select pg_terminate_backend(pid) from pg_stat_activity where pid <> pg_backend_pid() and datname = current_database()",
  );
  await grid(page).hover();
  await page.mouse.wheel(0, 14_000);
  await expect(page.getByRole("button", { name: "Run again" })).toBeVisible();
  await page.mouse.wheel(0, -14_000);
  await expect(cell(page, "row 1")).toBeVisible();
  await page.getByRole("button", { name: "Run again" }).click();
  await expect(page.getByRole("button", { name: "Run again" })).toHaveCount(0);
  // The new result replaces the grid, so scrolling too early moves only the old one.
  await expect(async () => {
    await grid(page).hover();
    await page.mouse.wheel(0, -14_000);
    await expect(cell(page, "row 1")).toBeVisible({ timeout: 1000 });
    await page.mouse.wheel(0, 14_000);
    await expect(cell(page, "row 502")).toBeVisible({ timeout: 1000 });
  }).toPass({ timeout: 10_000 });
});

test("wide results draw only visible columns, which can be resized", async ({ workspace: page }) => {
  const columns = Array.from({ length: 300 }, (_, i) => `${i} as c${i}`).join(", ");
  await run(page, `select ${columns}`);
  expect(await page.getByRole("gridcell").count()).toBeLessThan(40);
  await cell(page, "0").click();
  await page.keyboard.press("End");
  await expect(active(page)).toHaveText("299");
  await expect(active(page)).toBeInViewport();
  await page.keyboard.press("Home");
  const header = page.getByRole("columnheader", { name: /^c0/ });
  const width = async () => (await header.boundingBox())!.width;
  const before = await width();
  const handle = (await header.locator(".resize").boundingBox())!;
  await page.mouse.move(handle.x + 3, handle.y + 5);
  await page.mouse.down();
  await page.mouse.move(handle.x + 103, handle.y + 5);
  await page.mouse.up();
  expect(await width()).toBeCloseTo(before + 100, 0);
});

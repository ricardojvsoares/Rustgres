import type { Page } from "@playwright/test";
import { HELD, expect, test } from "./fixtures";
import { button, cell, cells, editor, menuItem, run, status } from "./helpers";

const header = (page: Page, name: RegExp) => page.getByRole("columnheader", { name });
const first = (page: Page) => cells(page).first();
const pages = (page: Page) => page.getByRole("navigation", { name: "Pages" });
const copied = (page: Page) => page.evaluate(async () => (await navigator.clipboard.readText()).replaceAll("\r\n", "\n"));

async function filter(page: Page, column: string, condition: string, value?: string) {
  if (!(await page.getByRole("form", { name: "Filter" }).count())) await button(page, "Filter").click();
  const form = page.getByRole("form", { name: "Filter" });
  await form.getByLabel("Column").selectOption(column);
  await form.getByLabel("Condition").selectOption({ label: condition });
  if (value !== undefined) await form.getByLabel("Value").fill(value);
  await form.getByRole("button", { name: "Add" }).click();
}

test("a query's result is sorted by its headers", async ({ workspace: page }) => {
  await run(page, "select g as n, 'x' || g as n from generate_series(1, 2000) g");
  await header(page, /^n/).first().click();
  await expect(header(page, /^n/).first()).toHaveAttribute("aria-sort", "ascending");
  await header(page, /^n/).first().click();
  await expect(header(page, /^n/).first()).toHaveAttribute("aria-sort", "descending");
  await expect(first(page)).toHaveText("2000");
  // The other column has the same name, and is sorted as text.
  await header(page, /^n/).nth(1).click();
  await expect(first(page)).toHaveText("1");
  await header(page, /^n/).nth(1).click();
  await expect(first(page)).toHaveText("999");
  await header(page, /^n/).nth(1).click();
  await expect(header(page, /^n/).nth(1)).not.toHaveAttribute("aria-sort", /.+/);
});

test("filters are added, combined and removed", async ({ workspace: page }) => {
  await run(page, "select g as id, case when g % 2 = 0 then 'it''s ' || g end as label from generate_series(1, 30) g");
  await filter(page, "label", "contains", "IT'S 2");
  await expect(status(page)).toContainText("6 rows");
  await filter(page, "id", "is greater than", "20");
  await expect(status(page)).toContainText("4 rows");
  await button(page, "Remove filter label contains IT'S 2").click();
  await expect(status(page)).toContainText("10 rows");
  await filter(page, "label", "is NULL");
  await expect(status(page)).toContainText("5 rows");
  await button(page, "Clear filters").click();
  await expect(status(page)).toContainText("30 rows");
});

test("a filter that does not fit says why and keeps the rows", async ({ workspace: page }) => {
  await run(page, "select 1 as id");
  await filter(page, "id", "equals", "abc");
  await expect(page.getByRole("alert")).toContainText("invalid input syntax for type integer");
  await expect(cell(page, "1")).toBeVisible();
});

test("results that must not run twice are not sorted", async ({ workspace: page, backend }) => {
  await backend.sql("create table t(a int)");
  await run(page, "insert into t values (2), (1) returning a");
  await header(page, /^a/).click();
  await expect(page.getByRole("alert")).toContainText("single query");
  await expect(first(page)).toHaveText("2");
  expect(await backend.sql("select count(*) from t")).toEqual([["2"]]);
});

test("pages move through the rows", async ({ workspace: page }) => {
  await run(page, "select g as n from generate_series(1, 1248) g");
  await expect(pages(page)).toContainText("1–100 of 500+ rows");
  await expect(button(page, "Previous page")).toBeDisabled();
  await button(page, "Next page").click();
  await expect(pages(page)).toContainText("101–200");
  await expect(cell(page, "101")).toBeInViewport();
  await button(page, "Go to end").click();
  await expect(pages(page)).toContainText("1,201–1,248 of 1,248 rows");
  await expect(pages(page)).toContainText("Page 13 of 13");
  await expect(button(page, "Next page")).toBeDisabled();
  await button(page, "Previous page").click();
  await expect(pages(page)).toContainText("Page 12 of 13");
  await expect(cell(page, "1101")).toBeInViewport();
});

test("cells and whole rows are copied from the bar and the menu", async ({ workspace: page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await run(page, "select 1 as a, 'two' as b, null as c union all select 4, 'five', 'six'");
  await cell(page, "two").click();
  await button(page, "Copy cell").click();
  await expect.poll(() => copied(page)).toBe("two");
  await button(page, "Copy row").click();
  await expect.poll(() => copied(page)).toBe("1\ttwo\t");
  await cell(page, "five").click({ button: "right" });
  await menuItem(page, "Copy row with headers").click();
  await expect.poll(() => copied(page)).toBe("a\tb\tc\n4\tfive\tsix");
  await cell(page, "five").click({ button: "right" });
  await menuItem(page, "Filter by this value").click();
  await expect(status(page)).toContainText("1 row");
});

test("a row is selected by its number", async ({ workspace: page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await run(page, "select 1 as a, 2 as b union all select 3, 4");
  await page.getByRole("rowheader", { name: "2" }).click();
  await page.keyboard.press("Control+c");
  await expect.poll(() => copied(page)).toBe("3\t4");
});

test("no rows is said in words", async ({ workspace: page }) => {
  await run(page, "select 1 as a where false");
  await expect(page.getByText("The query returned no rows.")).toBeVisible();
  await expect(header(page, /^a/)).toBeVisible();
});

test("a result is run again on request", async ({ workspace: page, backend }) => {
  await backend.sql("create table t(a int)");
  await run(page, "select count(*) as n from t");
  await expect(first(page)).toHaveText("0");
  await backend.sql("insert into t values (1)");
  await button(page, "Refresh results").click();
  await expect(first(page)).toHaveText("1");
});

test("a transaction that was lost is not shown as open", async ({ workspace: page, backend }) => {
  await run(page, "begin; select 1 as a");
  await expect(status(page)).toContainText("Transaction open");
  await backend.sql(
    "select pg_terminate_backend(pid) from pg_stat_activity where pid <> pg_backend_pid() and datname = current_database()",
  );
  await header(page, /^a/).click();
  await expect(page.getByRole("alert")).toContainText("The open transaction was lost.");
  await expect(status(page)).not.toContainText("Transaction open");
});

test("Escape in a dialog does not stop the statement behind it", async ({ workspace: page, backend }) => {
  const release = await backend.hold();
  const stops: string[] = [];
  page.on("request", (request) => request.url().endsWith("/cancel") && stops.push(request.url()));
  await editor(page).fill(`select ${HELD}, 'finished' as word`);
  await page.keyboard.press("Control+Enter");
  await expect(button(page, "Stop").first()).toBeEnabled();
  await page.keyboard.press("Control+,");
  await expect(page.getByRole("dialog", { name: "Settings" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog", { name: "Settings" })).toHaveCount(0);
  await release();
  await expect(cell(page, "finished")).toBeVisible();
  // It could have finished before the request to stop it came.
  expect(stops).toEqual([]);
});

test("rows that have arrived are shown while the next one takes long", async ({ workspace: page, backend }) => {
  await backend.sql(`create function slow(n int) returns text stable language plpgsql as $$
    begin if n > 10 then raise notice 'this takes long'; perform pg_sleep(30); end if; return n; end $$`);
  await editor(page).fill("select slow(g) as a from generate_series(1, 11) g");
  await page.keyboard.press("Control+Enter");
  await expect(cell(page, "10")).toBeVisible();
  await expect(status(page)).toContainText("Running");
  await button(page, "Stop").first().click();
  await expect(status(page)).toContainText("Cancelled");
  await page.getByRole("tab", { name: "Result", exact: true }).click();
  await expect(cell(page, "10")).toBeVisible();
});

/** Keeps back what the page wants to do 50 ms later. Returns a function that does it. */
async function holdLate(page: Page) {
  await page.evaluate(() => {
    const { setTimeout: start, clearTimeout: stop } = window;
    const late = new Map<number, () => void>();
    let id = 0;
    const hold = (work: () => void, delay?: number) => {
      if (delay !== 50) return start(work, delay);
      late.set(--id, work);
      return id;
    };
    const drop = (id?: number) => (late.delete(id!) ? undefined : stop(id));
    Object.assign(window, { setTimeout: hold, clearTimeout: drop, doLate: () => late.forEach((work) => work()) });
  });
  return async () => {
    await page.evaluate(() => (window as unknown as { doLate(): void }).doLate());
    await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => setTimeout(done))));
  };
}

test("rows that arrived before the connection broke are shown", async ({ workspace: page }) => {
  await holdLate(page);
  await page.route("**/run", async (route) => {
    const response = await route.fetch();
    const lines = (await response.text()).split("\n");
    await route.fulfill({ response, body: lines.slice(0, lines.indexOf('["10"]') + 1).join("\n") });
  });
  await editor(page).fill("select g as a from generate_series(1, 20) g");
  const reply = page.waitForResponse("**/run");
  await page.keyboard.press("Control+Shift+Enter");
  await (await reply).finished();
  await expect(button(page, "Run all")).toBeEnabled();
  // Whether there is a message about it is not what this test is about.
  await page.getByRole("tab", { name: "Result", exact: true }).click();
  await expect(cell(page, "10")).toBeVisible();
  await expect(cell(page, "11")).toHaveCount(0);
});

test("rows that arrived before an error are shown", async ({ workspace: page }) => {
  await holdLate(page);
  await editor(page).fill("select 1000 / (11 - g) as a from generate_series(1, 20) g");
  await page.keyboard.press("Control+Enter");
  await expect(page.getByRole("alert")).toContainText("division by zero");
  await page.getByRole("tab", { name: "Result", exact: true }).click();
  await expect(cell(page, "1000")).toBeVisible();
});

test("a result that is complete is not drawn once more", async ({ workspace: page }) => {
  const doLate = await holdLate(page);
  // The answer does not end, though all of the result is there.
  await page.evaluate(() => {
    const { fetch } = window;
    window.fetch = async (input, init) => {
      const reply = await fetch(input, init);
      if (!String(input).endsWith("/run")) return reply;
      const text = new TextEncoder().encode(await reply.text());
      return new Response(new ReadableStream({ start: (stream) => stream.enqueue(text) }), reply);
    };
  });
  await editor(page).fill("select g as a from generate_series(1, 5000) g");
  await page.keyboard.press("Control+Enter");
  await expect(cell(page, "1")).toBeVisible();
  await expect(async () => {
    await page.getByRole("grid").evaluate((grid) => (grid.scrollTop = grid.scrollHeight));
    await expect(cell(page, "2000")).toBeVisible({ timeout: 500 });
  }).toPass();
  await doLate();
  await expect(cell(page, "2000")).toBeVisible();
});

test("the way to the end can be asked for before the first row is there", async ({ workspace: page, backend }) => {
  const release = await backend.hold();
  await editor(page).fill(`select g as a, g * 2 as b from generate_series(1, 3) g where ${HELD} is not null`);
  await page.keyboard.press("Control+Enter");
  await expect(page.getByRole("grid")).toBeVisible();
  await expect(page.getByRole("gridcell")).toHaveCount(0);
  await page.getByRole("grid").focus();
  await page.keyboard.press("Control+End");
  await release();
  await expect(page.locator("[role=gridcell].active")).toHaveText("6");
});

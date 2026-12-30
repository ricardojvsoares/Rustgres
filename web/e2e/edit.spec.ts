import type { Page } from "@playwright/test";
import { expect, test, type Backend } from "./fixtures";
import { applied } from "./helpers";

const cell = (page: Page, name: string) => page.getByRole("gridcell", { name, exact: true });
const button = (page: Page, name: string | RegExp) => page.getByRole("button", { name });
const active = (page: Page) => page.locator("[role=gridcell].active");

const PEOPLE = `create table people(id int primary key, name text, email text, twice int generated always as (id * 2) stored);
  insert into people select g, 'name ' || g, case when g > 1 then 'mail ' || g end from generate_series(1, 5) g`;

async function open(page: Page, backend: Backend, script = PEOPLE, name = "people") {
  await backend.sql(script);
  await button(page, "Refresh all schemas").click();
  await page.getByRole("treeitem", { name, exact: true }).click();
  await expect(page.getByRole("grid")).toBeVisible();
}

async function change(page: Page, from: string, to: string) {
  await cell(page, from).dblclick();
  await page.getByRole("textbox", { name: "Edit value" }).fill(to);
  await page.keyboard.press("Enter");
}

async function apply(page: Page) {
  await button(page, /^Review/).click();
  await button(page, "Apply").click();
}

const read = (backend: Backend, sql: string) => backend.sql(sql);

test("rows are edited, added and deleted after a review", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await expect(page.getByRole("columnheader", { name: /xmin/ })).toHaveCount(0);
  await change(page, "name 2", "O'Brien");
  await expect(cell(page, "O'Brien")).toHaveClass(/changed/);
  await cell(page, "mail 3").click();
  await page.keyboard.press("Control+Backspace");
  await cell(page, "name 4").click();
  await button(page, "Delete row").click();
  await button(page, "Add row").click();
  await page.keyboard.press("Enter");
  await page.keyboard.type("9");
  await page.keyboard.press("Enter");
  expect(await read(backend, "select count(*) from people")).toEqual([["5"]]);

  await button(page, "Review 4 changes").click();
  const review = page.getByRole("region", { name: "Review" });
  await expect(review).toContainText(`UPDATE "public"."people" SET "name" = 'O''Brien' WHERE "id" = '2' AND xmin = '`);
  await expect(review).toContainText(`SET "email" = NULL WHERE "id" = '3'`);
  await expect(review).toContainText(`DELETE FROM "public"."people" WHERE "id" = '4'`);
  await expect(review).toContainText(`INSERT INTO "public"."people" ("id") VALUES ('9')`);
  await button(page, "Apply").click();
  await expect(cell(page, "9")).toBeVisible();
  await expect(button(page, /^Review/)).toHaveCount(0);
  expect(await read(backend, "select id, name, email from people order by id")).toEqual([
    ["1", "name 1", null], ["2", "O'Brien", "mail 2"], ["3", "name 3", null], ["5", "name 5", "mail 5"], ["9", null, null],
  ]);
});

test("copying takes the staged values, NULL included", async ({ workspace: page, backend, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  const copied = () => page.evaluate(async () => (await navigator.clipboard.readText()).replaceAll("\r\n", "\n"));
  await open(page, backend);
  await change(page, "name 2", "new");
  await cell(page, "mail 2").click();
  await page.keyboard.press("Control+Backspace");
  await cell(page, "new").click();
  await page.keyboard.press("Shift+ArrowRight");
  await page.keyboard.press("Shift+ArrowDown");
  await page.keyboard.press("Control+c");
  await expect.poll(copied).toBe("new\t\nname 3\tmail 3");
});

test("changes are undone one by one", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await change(page, "name 2", "x");
  await change(page, "mail 2", "y");
  await cell(page, "name 3").click();
  await button(page, "Delete row").click();
  await expect(button(page, "Review 2 changes")).toBeVisible();
  await button(page, "Undo change").click();
  await expect(button(page, "Review 1 change")).toBeVisible();
  await cell(page, "x").click();
  await page.keyboard.press("Control+z");
  await expect(cell(page, "name 2")).toBeVisible();
  await expect(cell(page, "y")).toBeVisible();
  // Typing the old value again is not a change.
  await change(page, "y", "mail 2");
  await expect(button(page, /^Review/)).toHaveCount(0);
});

test("NULL and an empty text can both be entered", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await cell(page, "NULL").click();
  await page.keyboard.press("Enter");
  await page.keyboard.press("Enter");
  await expect(button(page, /^Review/)).toHaveCount(0);
  await cell(page, "NULL").click();
  await page.keyboard.type("a");
  await page.keyboard.press("Backspace");
  await page.keyboard.press("Enter");
  await cell(page, "mail 2").click();
  await button(page, "Set NULL").click();
  await apply(page);
  await applied(page);
  expect(await read(backend, "select email from people where id < 3 order by id")).toEqual([[""], [null]]);
});

test("a conflict marks its row and keeps the other changes", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await change(page, "name 1", "mine 1");
  await change(page, "name 2", "mine 2");
  await backend.sql("update people set email = 'theirs' where id = 2");
  await apply(page);
  await expect(page.getByRole("alert")).toContainText("changed or deleted after you read it");
  await button(page, "Back to rows").click();
  await expect(page.getByRole("row", { name: /mine 2/ })).toHaveClass(/failed/);
  await cell(page, "mine 2").click();
  await button(page, "Undo change").click();
  await apply(page);
  await expect(cell(page, "theirs")).toBeVisible();
  expect(await read(backend, "select name from people where id < 3 order by id")).toEqual([["mine 1"], ["name 2"]]);
});

test("sorting and filtering ask before dropping changes", async ({ workspace: page, backend }) => {
  await open(page, backend);
  const first = page.getByRole("gridcell").first();
  await page.getByRole("columnheader", { name: /^id/ }).click();
  await expect(page.getByRole("columnheader", { name: /^id/ })).toHaveAttribute("aria-sort", "ascending");
  await page.getByRole("columnheader", { name: /^id/ }).click();
  await expect(first).toHaveText("5");
  await page.getByRole("textbox", { name: "Filter rows" }).fill("id < 4 -- small");
  await page.keyboard.press("Enter");
  await expect(first).toHaveText("3");

  await change(page, "name 3", "x");
  await page.getByRole("columnheader", { name: /^id/ }).click();
  await expect(page.getByRole("dialog")).toContainText("1 change");
  await button(page, "Cancel").click();
  await expect(cell(page, "x")).toBeVisible();
  await button(page, "Close people").click();
  await button(page, "Discard changes").click();
  await expect(page.getByRole("tab", { name: "people" })).toHaveCount(0);

  await page.getByRole("treeitem", { name: "people" }).click();
  await page.getByRole("textbox", { name: "Filter rows" }).fill("nope = 1");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("alert")).toContainText('column "nope" does not exist');
});

test("a sort by a column that is gone is dropped, and the page says so", async ({ workspace: page, backend }) => {
  await open(page, backend);
  const sorted = page.locator("[role=columnheader][aria-sort]");
  const first = page.getByRole("gridcell").first();
  await page.getByRole("columnheader", { name: /^twice/ }).click();
  await page.getByRole("columnheader", { name: /^twice/ }).click();
  await expect(first).toHaveText("5");
  await backend.sql("alter table people rename twice to double");
  await button(page, "Refresh results").click();
  await expect(page.getByText('The table has no column "twice" any more, so its rows are not sorted by it.')).toBeVisible();
  await expect(first).toHaveText("1");
  await expect(sorted).toHaveCount(0);
  await button(page, "Refresh results").click();
  await expect(page.getByText("any more")).toHaveCount(0);

  await page.getByRole("columnheader", { name: /^email/ }).click();
  await expect(sorted).toHaveCount(1);
  await change(page, "name 2", "mine");
  await backend.sql("alter table people drop email");
  await apply(page);
  await expect(page.getByText('no column "email" any more')).toBeVisible();
  await expect(cell(page, "mine")).toBeVisible();
  await expect(page.getByRole("alert")).toHaveCount(0);
  expect(await read(backend, "select name from people where id = 2")).toEqual([["mine"]]);
});

test("a new filter replaces a load that is still running", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await page.getByRole("textbox", { name: "Filter rows" }).fill("pg_sleep(20) is null");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("status", { name: "Tab status" })).toContainText("Running");
  await page.getByRole("textbox", { name: "Filter rows" }).fill("id = 5");
  await page.keyboard.press("Enter");
  await expect(cell(page, "name 5")).toBeVisible();
  await expect(cell(page, "name 1")).toHaveCount(0);
});

test("read-only tables say why", async ({ workspace: page, backend }) => {
  await open(page, backend, "create table bare(id int); insert into bare values (7)", "bare");
  await expect(page.getByText("no primary key")).toBeVisible();
  await expect(button(page, "Add row")).toHaveCount(0);
  await cell(page, "7").dblclick();
  await expect(page.getByRole("dialog", { name: "Value of id" })).toBeVisible();
});

test("a shortened value is edited in full", async ({ workspace: page, backend }) => {
  await open(page, backend, `create table docs(id int primary key, body text);
    insert into docs select g, repeat('é', 10000) from generate_series(1, 120) g`, "docs");
  await page.getByRole("grid").focus();
  await page.keyboard.press("Control+End");
  await expect(active(page)).toHaveAttribute("aria-colindex", "3");
  await page.keyboard.press("Enter");
  const input = page.getByRole("textbox", { name: "Edit value" });
  await expect(input).toHaveValue("é".repeat(10000));
  await input.press("End");
  await page.keyboard.type("!");
  await page.keyboard.press("Enter");
  await apply(page);
  await applied(page);
  expect(await read(backend, "select length(body) from docs where body like '%!'")).toEqual([["10001"]]);
});

test("a value of several lines can be typed", async ({ workspace: page, backend }) => {
  await open(page, backend);
  await cell(page, "name 1").dblclick();
  await page.keyboard.press("Control+a");
  await page.keyboard.type("one");
  await page.keyboard.press("Shift+Enter");
  await page.keyboard.type("two");
  await page.keyboard.press("Enter");
  await apply(page);
  await applied(page);
  expect(await read(backend, "select name from people where id = 1")).toEqual([["one\ntwo"]]);
});

test("the place in a table is kept while another tab is open", async ({ workspace: page, backend }) => {
  await open(page, backend, "create table long(id int primary key); insert into long select generate_series(1, 5000)", "long");
  await page.getByRole("grid").focus();
  await page.keyboard.press("Control+End");
  await expect(active(page)).toHaveText("5000");
  await page.getByRole("tab", { name: "query1" }).click();
  await page.getByRole("tab", { name: "long" }).click();
  await expect(active(page)).toHaveText("5000");
  await expect(active(page)).toBeInViewport();
});

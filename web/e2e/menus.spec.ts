import type { Page } from "@playwright/test";
import { expect, test, type Backend } from "./fixtures";
import { button, cell, editor, menuItem, setting, treeItem } from "./helpers";

const menu = (page: Page) => page.getByRole("menu");
const SHOP = `create table orders(id int primary key, note text not null);
  insert into orders values (1, 'first');
  create view recent as select * from orders;
  create function twice(n int) returns int language sql as 'select n * 2';
  create sequence tickets;
  create schema sales`;

async function start(page: Page, backend: Backend) {
  await backend.sql(SHOP);
  await button(page, "Refresh all schemas").click();
  await expect(treeItem(page, "orders")).toBeVisible();
}

async function choose(page: Page, item: string, action: string) {
  await treeItem(page, item).click({ button: "right" });
  await menuItem(page, action).click();
}

async function openGroup(page: Page, name: string) {
  await treeItem(page, name).click();
}

test("a table's menu shows its data, structure and properties", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await choose(page, "orders", "View data");
  await expect(cell(page, "first")).toBeVisible();
  await choose(page, "orders", "View structure");
  await expect(page.getByRole("region", { name: "Details" })).toContainText("CREATE TABLE public.orders");
  await choose(page, "orders", "Edit data");
  await expect(cell(page, "first")).toBeVisible();
  await expect(page.getByRole("grid")).toBeFocused();
  await choose(page, "orders", "Properties");
  const dialog = page.getByRole("dialog", { name: "Properties of orders" });
  await expect(dialog).toContainText("postgres");
  await expect(dialog).toContainText("public");
  await expect(dialog).toContainText(/\d+ (kB|bytes)/);
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
});

test("statements are written into new tabs and not run", async ({ workspace: page, backend }) => {
  await start(page, backend);
  for (const [action, text] of [
    ["Generate SELECT", "FROM public.orders"], ["Generate INSERT", "INSERT INTO public.orders"], ["Generate UPDATE", "UPDATE public.orders"],
  ] as const) {
    await choose(page, "orders", action);
    await expect(editor(page)).toContainText(text);
    await expect(cell(page, "first")).toHaveCount(0);
  }
  await choose(page, "orders", "Open in query editor");
  await expect(cell(page, "first")).toBeVisible();
  expect(await backend.sql("select count(*) from orders")).toEqual([["1"]]);
});

test("names are copied, plain and in full", async ({ workspace: page, backend, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  const copied = () => page.evaluate(() => navigator.clipboard.readText());
  await start(page, backend);
  await backend.sql('create table "Odd name"(id int)');
  await choose(page, "public", "Refresh");
  await choose(page, "Odd name", "Copy name");
  await expect.poll(copied).toBe("Odd name");
  await choose(page, "Odd name", "Copy qualified name");
  await expect.poll(copied).toBe('public."Odd name"');
});

test("dropping shows the statement and asks first", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await choose(page, "orders", "Drop table…");
  const dialog = page.getByRole("dialog");
  await expect(dialog).toContainText("DROP TABLE public.orders");
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(page.getByRole("tree")).toBeFocused();
  expect(await backend.sql("select count(*) from orders")).toEqual([["1"]]);
  // The view needs it, so Postgres refuses, and its reason is shown.
  await choose(page, "orders", "Drop table…");
  await dialog.getByRole("button", { name: "Drop table" }).click();
  await expect(page.getByRole("alert")).toContainText("other objects depend on it");
  await openGroup(page, "Views");
  await choose(page, "recent", "Drop view…");
  await dialog.getByRole("button", { name: "Drop view" }).click();
  await expect(treeItem(page, "recent")).toHaveCount(0);
  await choose(page, "orders", "Drop table…");
  await dialog.getByRole("button", { name: "Drop table" }).click();
  await expect(treeItem(page, "orders")).toHaveCount(0);
  expect(await backend.sql("select to_regclass('orders')")).toEqual([[null]]);
});

test("schemas, functions and sequences have menus of their own", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await choose(page, "sales", "Create table…");
  await expect(editor(page)).toContainText("CREATE TABLE sales.new_table");
  await choose(page, "sales", "Create view…");
  await expect(editor(page)).toContainText("CREATE VIEW sales.new_view");
  await choose(page, "sales", "Properties");
  await expect(page.getByRole("dialog", { name: "Properties of sales" })).toContainText("postgres");
  await page.keyboard.press("Escape");
  await openGroup(page, "Functions");
  await choose(page, "twice (n integer)", "Generate call");
  await expect(editor(page)).toContainText("public.twice(");
  await choose(page, "twice (n integer)", "Edit definition");
  await expect(editor(page)).toContainText("CREATE OR REPLACE FUNCTION public.twice");
  await openGroup(page, "Sequences");
  await choose(page, "tickets", "Drop sequence…");
  await page.getByRole("dialog").getByRole("button", { name: "Drop sequence" }).click();
  await expect(treeItem(page, "tickets")).toHaveCount(0);
});

test("menus work with the keyboard", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await treeItem(page, "orders").click();
  await page.getByRole("tree").focus();
  await page.keyboard.press("Shift+F10");
  await expect(menuItem(page, "View data")).toBeFocused();
  await page.keyboard.press("End");
  await expect(menuItem(page, "Drop table…")).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(menuItem(page, "View data")).toBeFocused();
  await page.keyboard.press("g");
  await expect(menuItem(page, "Generate SELECT")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(menu(page)).toHaveCount(0);
  await expect(page.getByRole("tree")).toBeFocused();
});

test("one schema or one table is read again without the rest", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await treeItem(page, "sales").click();
  await backend.sql("create table sales.late(id int); create table public.unseen(id int)");
  const requests: string[] = [];
  page.on("request", (r) => r.url().includes("/catalog/objects") && requests.push(new URL(r.url()).searchParams.get("schema")!));
  await choose(page, "sales", "Refresh");
  await expect(treeItem(page, "late")).toBeVisible();
  await expect(treeItem(page, "unseen")).toHaveCount(0);
  expect(requests).toEqual(["sales"]);

  await backend.sql("insert into orders select g, 'x' from generate_series(2, 1500) g");
  await backend.sql("analyze orders");
  await choose(page, "orders", "Refresh");
  await expect(treeItem(page, "orders").locator("[data-count]")).toHaveAttribute("data-count", "1.5K");
  expect(requests).toEqual(["sales"]);
});

test("a refresh that fails says so on its row, and can be repeated", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await page.route("**/catalog/objects?*", (route) =>
    route.fulfill({ status: 422, json: { error: { code: "postgres", message: "permission denied" } } }));
  await choose(page, "sales", "Refresh");
  await expect(treeItem(page, "sales")).toHaveAccessibleDescription(/permission denied/);
  await page.unroute("**/catalog/objects?*");
  await choose(page, "sales", "Refresh");
  await expect(treeItem(page, "sales")).not.toHaveAccessibleDescription(/permission denied/);
});

test("an object is dropped for good without auto-commit too", async ({ workspace: page, backend }) => {
  await start(page, backend);
  await setting(page, "Execution", (dialog) => dialog.getByLabel("Commit each statement").uncheck());
  await openGroup(page, "Views");
  await choose(page, "recent", "Drop view…");
  await page.getByRole("dialog").getByRole("button", { name: "Drop view" }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect.poll(() => backend.sql("select to_regclass('recent')::text")).toEqual([[null]]);
});

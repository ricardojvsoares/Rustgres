import type { Page } from "@playwright/test";
import { expect, test } from "./fixtures";
import { menuItem, setting } from "./helpers";

const item = (page: Page, name: string | RegExp) =>
  page.getByRole("treeitem", { name, exact: typeof name === "string" });
const editor = (page: Page) => page.getByRole("textbox", { name: "SQL" });
const refresh = (page: Page) => page.getByRole("button", { name: "Refresh all schemas" }).click();

test("the tree expands lazily, also with the keyboard", async ({ workspace: page, backend }) => {
  await backend.sql(`create schema sales; create table sales.invoices(id int); create view sales.recent as select 1 a;
    create table public.orders(id int)`);
  const requests: string[] = [];
  page.on("request", (r) => r.url().includes("objects?") && requests.push(new URL(r.url()).search));
  await refresh(page);
  await expect(item(page, "orders")).toBeVisible();
  await expect(item(page, "sales")).toHaveAttribute("aria-expanded", "false");
  expect(requests.filter((r) => r.includes("sales"))).toEqual([]);

  await page.getByRole("tree").focus();
  await page.keyboard.press("End");
  await page.keyboard.press("ArrowRight");
  await expect(item(page, "invoices")).toBeVisible();
  expect(requests.filter((r) => r.includes("sales"))).toHaveLength(1);
  await expect(item(page, "recent")).toHaveCount(0);
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  const active = await page.getByRole("tree").getAttribute("aria-activedescendant");
  await expect(page.locator(`[id="${active}"]`)).toContainText("invoices");
  // Left goes to the parent, then closes it.
  await page.keyboard.press("ArrowLeft");
  await page.keyboard.press("ArrowLeft");
  await expect(item(page, "invoices")).toHaveCount(0);
});

test("the filter finds objects in schemas that are closed", async ({ workspace: page, backend }) => {
  await backend.sql("create schema sales; create table sales.invoices(id int); create table other(id int)");
  await refresh(page);
  await expect(item(page, "other")).toBeVisible();
  await page.getByRole("searchbox", { name: "Filter" }).fill("voic");
  await expect(item(page, /invoices/)).toContainText("sales");
  await expect(item(page, "other")).toHaveCount(0);
  await page.getByRole("searchbox", { name: "Filter" }).fill("nothing like it");
  await expect(page.getByText("No matches")).toBeVisible();
  await page.getByRole("searchbox", { name: "Filter" }).press("Escape");
  await expect(item(page, "other")).toBeVisible();
});

test("system schemas are shown on request", async ({ workspace: page }) => {
  await expect(item(page, "public")).toBeVisible();
  await expect(item(page, "pg_catalog")).toHaveCount(0);
  await page.getByRole("checkbox", { name: "System schemas" }).check();
  await expect(item(page, "pg_catalog")).toBeVisible();
});

test("the tree follows changes made in the editor", async ({ workspace: page }) => {
  await expect(item(page, "public")).toBeVisible();
  await editor(page).fill("create table fresh(id int)");
  await page.keyboard.press("Control+Enter");
  await page.getByRole("tab", { name: /Messages/ }).click();
  await expect(page.getByText(/^CREATE TABLE · \d+ ms$/)).toBeVisible();
  await expect(item(page, "fresh")).toBeVisible();
  // Changes in an open transaction appear when it is committed.
  await editor(page).fill("begin; create table later(id int)");
  await page.keyboard.press("Control+Shift+Enter");
  await page.getByRole("button", { name: "Commit" }).click();
  await expect(item(page, "later")).toBeVisible();
});

test("details describe a table", async ({ workspace: page, backend }) => {
  await backend.sql(`create table customers(id int primary key);
    create function touch() returns trigger language plpgsql as 'begin return new; end';
    create table orders(id int primary key, customer int references customers, code text not null default 'x' check (code <> ''));
    create index by_code on orders(code);
    create trigger touched before update on orders for each row execute function touch();
    comment on table orders is 'All orders'`);
  await refresh(page);
  await item(page, "orders").click();
  await page.getByRole("tab", { name: "Details" }).click();
  const details = page.getByRole("region", { name: "Details" });
  await expect(details.getByRole("heading", { name: "orders" })).toBeVisible();
  await expect(details).toContainText("All orders");
  await expect(details.getByRole("row", { name: /code text/ })).toContainText("'x'::text");
  for (const text of ["by_code", "FOREIGN KEY (customer) REFERENCES public.customers(id)", "orders_code_check", "touched"]) {
    await expect(details).toContainText(text);
  }
  await expect(details.locator("pre")).toContainText("CREATE TABLE public.orders (");
  // Opening it again returns to the same tab.
  await page.getByRole("tab", { name: "query1" }).click();
  await item(page, "orders").click();
  await expect(page.getByRole("tab", { name: "orders" })).toHaveCount(1);
  await expect(page.getByRole("tab", { name: "orders" })).toHaveAttribute("aria-selected", "true");
});

test("completion knows tables and columns", async ({ workspace: page, backend }) => {
  await backend.sql(`create table orders(id int, total numeric); create schema sales; create table sales.invoices(due date)`);
  await refresh(page);
  await expect(item(page, "orders")).toBeVisible();
  const options = page.getByRole("listbox").getByRole("option");
  await editor(page).fill("select * from ");
  await page.keyboard.type("ord");
  await expect(options.filter({ hasText: /^orders/ })).toBeVisible();
  await page.keyboard.press("Escape");
  await editor(page).fill("select  from orders o");
  await page.keyboard.press("Home");
  for (let i = 0; i < 7; i++) await page.keyboard.press("ArrowRight");
  await page.keyboard.type("o.");
  await expect(options.filter({ hasText: /^total/ })).toBeVisible();
  await page.keyboard.press("Escape");
  await editor(page).fill("select  from orders");
  await page.keyboard.press("Home");
  for (let i = 0; i < 7; i++) await page.keyboard.press("ArrowRight");
  await page.keyboard.type("tot");
  await expect(options.filter({ hasText: /^total/ })).toBeVisible();
  await page.keyboard.press("Escape");
  await editor(page).fill("select * from ");
  await page.keyboard.type("sales.");
  await page.keyboard.type("inv");
  await expect(options.filter({ hasText: /^invoices/ })).toBeVisible();
});

test("the tree leaves room for the editor on narrow screens", async ({ workspace: page }) => {
  const tree = page.getByRole("tree");
  await expect(tree).toBeVisible();
  await page.setViewportSize({ width: 1000, height: 700 });
  await expect(tree).toBeHidden();
  await page.getByRole("button", { name: "Sidebar" }).click();
  await expect(tree).toBeVisible();
  await page.setViewportSize({ width: 1280, height: 700 });
  await expect(tree).toBeVisible();
  await page.getByRole("button", { name: "Sidebar" }).click();
  await expect(tree).toBeHidden();
  await page.waitForTimeout(700);
  await page.reload();
  await expect(editor(page)).toBeVisible();
  await expect(tree).toBeHidden();
});

test("ten thousand tables open quickly", async ({ workspace: page, backend }) => {
  test.setTimeout(90_000);
  await backend.sql("create schema big");
  await backend.sql(`do $$ begin for i in 1..10000 loop execute format('create table big.t_%s()', i);
    if i % 500 = 0 then commit; end if; end loop; end $$`);
  await refresh(page);
  await expect(item(page, "big")).toBeVisible();
  const took = await page.evaluate(async () => {
    const big = [...document.querySelectorAll<HTMLElement>("[role=treeitem]")].find((e) => e.ariaLabel === "big")!;
    const began = performance.now();
    big.click();
    while (!document.querySelector("[role=tree]")!.textContent!.includes("t_10000")) {
      await new Promise(requestAnimationFrame);
    }
    return performance.now() - began;
  });
  expect(took).toBeLessThan(1000);
  expect(await page.getByRole("treeitem").count()).toBeLessThan(100);
});

test("the editor keeps its undo history while a table is shown", async ({ workspace: page, backend }) => {
  await backend.sql("create table orders(id int)");
  await refresh(page);
  await editor(page).fill("select 1");
  await page.waitForTimeout(600);
  await page.keyboard.type(" + 1");
  await item(page, "orders").click();
  await page.getByRole("tab", { name: "query1" }).click();
  await expect(editor(page)).toHaveText("select 1 + 1");
  await editor(page).press("Control+z");
  await expect(editor(page)).toHaveText("select 1");
});

test("a slow, older refresh does not replace a newer one", async ({ workspace: page, backend }) => {
  let slow = true;
  await page.route("**/catalog/objects?*", async (route) => {
    if (!slow) return route.continue();
    slow = false;
    const old = await route.fetch();
    await new Promise((resolve) => setTimeout(resolve, 1000));
    await route.fulfill({ response: old });
  });
  const replied = page.waitForResponse((r) => r.url().includes("objects?"));
  const asked = page.waitForRequest((r) => r.url().includes("objects?"));
  await page.getByRole("button", { name: "Refresh all schemas" }).click();
  await asked;
  await page.waitForTimeout(300);
  await backend.sql("create table fresh(id int)");
  await page.getByRole("button", { name: "Refresh all schemas" }).click();
  await expect(item(page, "fresh")).toBeVisible();
  await replied;
  await page.waitForTimeout(1000);
  await expect(item(page, "fresh")).toBeVisible();
});

test("table prefix grouping is optional, flat, and scoped to each schema", async ({ workspace: page, backend }) => {
  await backend.sql(`create table products_product(id int); create table products_category(id int);
    create table products_price_history(id int); create table orders_order(id int);
    create table products_events(id int) partition by range(id);
    create table products_events_2026 partition of products_events for values from (0) to (100);
    create view products_view as select 1 id;
    create schema sales; create table sales.products_only(id int)`);
  await refresh(page);
  await expect(item(page, "products_product")).toBeVisible();
  await expect(item(page, "products")).toHaveCount(0);
  await setting(page, "General", (dialog) => dialog.getByLabel("Group tables by prefix").check());
  const products = item(page, "products");
  await expect(products).toHaveAttribute("aria-expanded", "false");
  await expect(item(page, "products_product")).toHaveCount(0);
  await expect(item(page, "orders_order")).toBeVisible();
  await expect(item(page, "orders")).toHaveCount(0);
  await products.click();
  const table = item(page, "products_price_history");
  await expect(table).toContainText("products_price_history");
  await expect(table).toHaveAttribute("title", "public.products_price_history");
  await expect(item(page, "price")).toHaveCount(0);
  await table.click();
  await expect(page.getByRole("tab", { name: "products_price_history" })).toBeVisible();
  const parent = item(page, "products_events");
  await expect(parent).toHaveAttribute("aria-expanded", "false");
  await parent.locator(".chevron").click();
  await expect(item(page, "products_events_2026")).toHaveAttribute("aria-level", "5");
  await item(page, "Views").click();
  await expect(item(page, "products_view")).toBeVisible();
  await item(page, "sales").click();
  await expect(item(page, "products_only")).toBeVisible();
  await expect(products).toHaveCount(1);
  const search = page.waitForResponse((response) => response.url().includes("/catalog/search?"));
  await page.getByRole("searchbox", { name: "Filter" }).fill("products_category");
  await search;
  await expect(item(page, /products_category/)).toContainText("public");
  await page.getByRole("searchbox", { name: "Filter" }).press("Escape");
  await page.reload();
  await expect(item(page, "products")).toHaveAttribute("aria-expanded", "false");
  await setting(page, "General", (dialog) => dialog.getByLabel("Group tables by prefix").uncheck());
  await expect(item(page, "products_price_history")).toBeVisible();
  await expect(item(page, "products")).toHaveCount(0);
});

test("a folder of tables has a menu", async ({ workspace: page, backend }) => {
  // One folder has the name of a group, which offers more.
  await backend.sql(`create table a_1(id int); create table a_2(id int);
    create table "Views_1"(id int); create table "Views_2"(id int)`);
  await refresh(page);
  await setting(page, "General", (dialog) => dialog.getByLabel("Group tables by prefix").check());
  await item(page, "Views").click({ button: "right" });
  await expect(page.getByRole("menuitem")).toHaveText(["Refresh"]);
  await page.keyboard.press("Escape");
  await item(page, "a").click();
  await backend.sql("create table a_3(id int)");
  await page.keyboard.press("Shift+F10");
  await menuItem(page, "Refresh").click();
  await expect(item(page, "a_3")).toHaveAttribute("aria-level", "4");
});

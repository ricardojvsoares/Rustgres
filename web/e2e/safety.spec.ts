import type { Page } from "@playwright/test";
import { expect, login, PASSWORD, test, type Backend } from "./fixtures";
import { applied, textSaved } from "./helpers";

const editor = (page: Page) => page.getByRole("textbox", { name: "SQL" });
const status = (page: Page) => page.getByRole("status", { name: "Tab status" });
const cell = (page: Page, name: string) => page.getByRole("gridcell", { name, exact: true });
const button = (page: Page, name: string | RegExp) => page.getByRole("button", { name });

async function type(page: Page, text: string) {
  const save = textSaved(page, (sql) => sql === text);
  await editor(page).fill(text);
  await save;
}

async function logInAgain(page: Page) {
  await page.getByLabel("Password").fill(PASSWORD);
  await button(page, "Log in").click();
  await expect(editor(page)).toBeVisible();
}

async function openTable(page: Page, backend: Backend, sql: string) {
  await backend.sql(sql);
  await page.keyboard.press("Control+p");
  await page.keyboard.type("things");
  await page.getByRole("listbox").getByRole("option", { name: /^things/ }).first().click();
}

test("logging in again keeps unsaved SQL", async ({ workspace: page }) => {
  await type(page, "select 1");
  await page.context().clearCookies();
  await editor(page).fill("select 1, 'typed while logged out'");
  await expect(page.getByLabel("Password")).toBeVisible();
  const save = textSaved(page, (sql) => sql === "select 1, 'typed while logged out'");
  await logInAgain(page);
  await expect(editor(page)).toHaveText("select 1, 'typed while logged out'");
  await save;
  await page.reload();
  await expect(editor(page)).toHaveText("select 1, 'typed while logged out'");
});

test("a failed save is tried again", async ({ workspace: page }) => {
  await page.route("**/api/tabs/*", (route) => route.abort());
  await editor(page).fill("select 'kept'");
  await expect(page.getByRole("alert")).toBeVisible();
  const save = textSaved(page, (sql) => sql === "select 'kept'");
  await page.unroute("**/api/tabs/*");
  await save;
  await page.reload();
  await expect(editor(page)).toHaveText("select 'kept'");
});

test("text is saved while typing goes on", async ({ workspace: page }) => {
  await type(page, "x");
  let typing = true;
  const save = textSaved(page, (sql) => sql.startsWith("xy")).then(() => typing);
  await editor(page).pressSequentially("y".repeat(25), { delay: 200 });
  typing = false;
  expect(await save).toBe(true);
});

test("a tab closed right after typing stays closed", async ({ workspace: page }) => {
  await type(page, "select 1");
  await page.keyboard.press("Alt+n");
  await expect(page.getByRole("tab", { name: "query2" })).toBeVisible();
  await editor(page).fill("select 'closed'");
  await page.keyboard.press("Alt+w");
  await expect(page.getByRole("tab", { name: "query2" })).toHaveCount(0);
  await page.waitForTimeout(900);
  await page.reload();
  await expect(page.getByRole("tab", { name: "query1" })).toBeVisible();
  await expect(page.getByRole("tab", { name: "query2" })).toHaveCount(0);
});

test("logging out saves first", async ({ workspace: page }) => {
  await type(page, "select 1");
  await editor(page).fill("select 'last words'");
  await page.keyboard.press("Control+k");
  await page.keyboard.type("log out");
  await page.keyboard.press("Enter");
  await expect(page.getByLabel("Password")).toBeVisible();
  await page.reload();
  await logInAgain(page);
  await expect(editor(page)).toHaveText("select 'last words'");
});

test("the statement that runs is the one that was there", async ({ workspace: page }) => {
  await type(page, "select 'first' as a");
  await page.route("**/api/split", async (route) => {
    await new Promise((resolve) => setTimeout(resolve, 500));
    await route.continue();
  });
  await page.keyboard.press("Control+Enter");
  await editor(page).fill("select 'other' as a -- much longer than before");
  await expect(cell(page, "first")).toBeVisible();
});

test("going to the end can be cancelled", async ({ workspace: page }) => {
  await editor(page).fill("select g, case when g > 1500 then pg_sleep(20) end from generate_series(1, 3000) g");
  await page.keyboard.press("Control+Enter");
  await expect(status(page)).toContainText("500+");
  await button(page, "Go to end").click();
  await expect(status(page)).toContainText("Loading");
  await page.keyboard.press("Escape");
  await expect(status(page)).not.toContainText(/Loading|Stopping/);
  await expect(cell(page, "1")).toBeVisible();
});

test("a large selection is deleted whole", async ({ workspace: page, backend }) => {
  await openTable(page, backend, `
    create table things(id int primary key, name text);
    insert into things select g, 'thing ' || g from generate_series(1, 5000) g`);
  await cell(page, "thing 2").click();
  await button(page, "Go to end").click();
  await expect(cell(page, "thing 5000")).toBeVisible();
  const box = (await page.getByRole("grid").boundingBox())!;
  await page.mouse.move(box.x + 100, box.y + 200);
  await page.mouse.wheel(0, -10_000_000);
  await expect(cell(page, "thing 2")).toBeVisible();
  await cell(page, "thing 2").click({ modifiers: ["Shift"] });
  await button(page, "Set NULL").click();
  await expect(button(page, "Review 4,999 changes")).toBeVisible();
  await button(page, "Delete row").click();
  await button(page, "Review 4,999 changes").click();
  await button(page, "Apply").click();
  await expect(status(page)).toContainText("1 row");
  expect(await backend.sql("select id from things")).toEqual([["1"]]);
});

test("NULL is set in every selected column that can have one, and the others are named", async ({ workspace: page, backend }) => {
  await openTable(page, backend, `
    create table things(id int primary key, name text, twice int generated always as (id * 2) stored);
    insert into things values (1, 'only')`);
  await cell(page, "only").click();
  await page.keyboard.press("Shift+ArrowRight");
  await button(page, "Set NULL").click();
  await expect(page.getByRole("status", { name: "Remark" })).toContainText("Changed without twice");
  await expect(button(page, /^Review/)).toHaveText(/Review 1 change/);
});

test("editing keeps line endings", async ({ workspace: page, backend }) => {
  await openTable(page, backend, `
    create table things(id int primary key, name text);
    insert into things values (1, E'a\\r\\nb\\r\\nc'), (2, E'a\\r\\nb\\nc')`);
  await page.getByRole("gridcell").nth(1).dblclick();
  await page.getByLabel("Edit value").press("Control+End");
  await page.keyboard.type("X");
  await page.keyboard.press("Enter");
  await button(page, "Review 1 change").click();
  await button(page, "Apply").click();
  await applied(page);
  await expect.poll(() => backend.sql("select name from things where id = 1")).toEqual([["a\r\nb\r\ncX"]]);
  // Which line should end how is unknowable after editing mixed endings.
  await page.getByRole("gridcell").nth(3).dblclick();
  await expect(page.getByRole("alert")).toContainText("line endings");
  await expect(page.getByLabel("Edit value")).toHaveCount(0);
});

test("reconnecting loads the table again", async ({ workspace: page, backend }) => {
  await openTable(page, backend, "create table things(id int primary key, name text); insert into things values (1, 'here')");
  await expect(cell(page, "here")).toBeVisible();
  await backend.sql("create table naps(seconds int); insert into naps values (30)");
  await page.getByRole("textbox", { name: "Filter rows" }).fill("pg_sleep((select seconds from naps)) is not null");
  await page.keyboard.press("Enter");
  await expect(status(page)).toContainText("Running");
  await backend.sql(
    "select pg_terminate_backend(pid) from pg_stat_activity where datname = current_database() and pid <> pg_backend_pid()",
  );
  await backend.sql("update naps set seconds = 0");
  await button(page, "Reconnect").click();
  await expect(cell(page, "here")).toBeVisible();
});

test("a new login does not mix up tabs", async ({ page, backend }) => {
  await backend.connect();
  await login(page);
  await type(page, "select 'server'");
  const [tab] = await (await backend.api.get("/api/tabs")).json();
  await page.context().clearCookies();
  await backend.api.put(`/api/tabs/${tab.id}`, { data: { ...tab, sql: "select 'newer'" } });
  await button(page, "Refresh all schemas").click();
  await expect(page.getByLabel("Password")).toBeVisible();
  await logInAgain(page);
  await expect(editor(page)).toHaveText("select 'newer'");
  await expect(page.getByRole("tab", { name: /^query/ })).toHaveCount(1);
});

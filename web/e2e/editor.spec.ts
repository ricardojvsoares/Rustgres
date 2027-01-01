import type { Page } from "@playwright/test";
import { expect, HELD, login, test } from "./fixtures";
import { sleeping, textSaved } from "./helpers";

const editor = (page: Page) => page.getByRole("textbox", { name: "SQL" });
/** Says how long a run took once it has ended. What it did to the transaction is known a little earlier. */
const status = (page: Page) => page.getByRole("status", { name: "Tab status" });

async function write(page: Page, sql: string) {
  await editor(page).fill(sql);
}

async function runAll(page: Page, sql: string) {
  await write(page, sql);
  await page.keyboard.press("Control+Shift+Enter");
}

test("runs the statement at the cursor, or the selection", async ({ workspace: page }) => {
  await write(page, "select 'first';\nselect 'second';");
  await page.keyboard.press("Control+Home");
  await page.keyboard.press("Control+Enter");
  await expect(page.getByRole("gridcell", { name: "first" })).toBeVisible();
  await page.keyboard.press("Control+End");
  await page.keyboard.press("Control+Enter");
  await expect(page.getByRole("gridcell", { name: "second" })).toBeVisible();

  await write(page, "select 'whole', 'part'");
  await page.keyboard.press("Home");
  for (let i = 0; i < "select 'whole'".length; i++) await page.keyboard.press("Shift+ArrowRight");
  await page.keyboard.press("Control+Enter");
  await expect(page.getByRole("gridcell", { name: "whole" })).toBeVisible();
  await expect(page.getByRole("gridcell")).toHaveCount(1);
});

test("runs a whole script with a tab for each result", async ({ workspace: page }) => {
  await runAll(page, "select 'one'; create table t(a int); insert into t values (1),(2); select 'two'");
  await expect(page.getByRole("tab", { name: "Result 1" })).toBeVisible();
  await expect(page.getByRole("tab", { name: "Result 2" })).toHaveAttribute("aria-selected", "true");
  await expect(page.getByRole("gridcell", { name: "two" })).toBeVisible();
  await page.getByRole("tab", { name: "Result 1" }).click();
  await expect(page.getByRole("gridcell", { name: "one" })).toBeVisible();
  await page.getByRole("tab", { name: "Messages" }).click();
  await expect(page.getByText("INSERT: 2 rows")).toBeVisible();
});

test("marks the error where it is", async ({ workspace: page }) => {
  await runAll(page, "select 1;\nselect '😀', nope, 2");
  await expect(page.locator(".cm-sql-error")).toHaveText("nope");
  await expect(page.getByRole("alert")).toContainText('column "nope" does not exist');
  await expect(page.getByRole("alert")).toContainText("42703");
  await page.keyboard.press("Control+End");
  // The mark of the first run stays until the second one starts.
  const reply = page.waitForResponse((r) => r.url().endsWith("/run"));
  await page.keyboard.press("Control+Enter");
  await (await reply).finished();
  await expect(page.locator(".cm-sql-error")).toHaveText("nope");
  await editor(page).press("x");
  await expect(page.locator(".cm-sql-error")).toHaveCount(0);
});

for (const [name, keys] of [["running", "Control+Shift+Enter"], ["explaining", "Alt+e"]] as const) {
  test(`${name} marks no other text when the statement was changed meanwhile`, async ({ workspace: page }) => {
    let answer = () => {};
    const edited = new Promise<void>((done) => (answer = done));
    await page.route(/\/(run|explain)$/, async (route) => {
      await edited;
      await route.continue();
    });
    await editor(page).fill("select nope");
    const asked = page.waitForRequest(/\/(run|explain)$/);
    await page.keyboard.press(keys);
    await asked;
    await page.keyboard.press("Control+Home");
    await page.keyboard.type("-- a note, ");
    answer();
    await expect(page.getByRole("alert")).toContainText('column "nope" does not exist');
    await expect(page.locator(".cm-sql-error")).toHaveCount(0);
  });
}

test("Escape cancels a running query", async ({ workspace: page, backend }) => {
  await runAll(page, "select pg_sleep(30)");
  await sleeping(backend);
  await page.keyboard.press("Escape");
  await expect(page.getByRole("alert")).toContainText("statement was cancelled");

  await runAll(page, "select pg_sleep(30)");
  await expect(status(page)).toContainText("Running");
  await page.waitForTimeout(500);
  const began = Date.now();
  await page.keyboard.press("Escape");
  await expect(status(page)).not.toContainText(/Running|Stopping/);
  expect(Date.now() - began).toBeLessThan(2000);
  await expect(page.getByRole("alert")).toContainText("statement was cancelled");
});

test("a stop that takes a while shows, also after it has failed once", async ({ workspace: page, backend }) => {
  let answer = () => {};
  const asked = new Promise<void>((resolve) => {
    void page.route("**/cancel", async (route) => {
      resolve();
      await new Promise<void>((go) => (answer = go));
      const error = { code: "postgres", message: "db:5432 did not answer in 10 seconds.", pg: null };
      await route.fulfill({ status: 422, json: { error } });
    });
  });
  await runAll(page, "select pg_sleep(30)");
  await sleeping(backend);
  await expect(status(page)).toContainText("Running");
  await page.keyboard.press("Escape");
  await asked;
  await expect(status(page)).toContainText("Stopping");
  answer();
  await expect(page.getByText("db:5432 did not answer in 10 seconds.")).toBeVisible();
  await expect(status(page)).toContainText("Stopping");
  await page.unroute("**/cancel");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("alert").filter({ hasText: "statement was cancelled" })).toBeVisible();
  await backend.hold();
  await runAll(page, `select ${HELD}`);
  await expect(status(page)).toContainText("Running");
});

test("a stop whose answer is late does not reach the next run", async ({ workspace: page, backend }) => {
  await backend.sql("create table go(a int); create table kept(a int)");
  await runAll(page, "begin; insert into kept values (1)");
  await expect(status(page)).toContainText(" ms · Transaction open");
  let answer = () => {};
  const late = new Promise<void>((go) => (answer = go));
  const asked = page.waitForRequest("**/cancel");
  await page.route("**/cancel", async (route) => {
    await late;
    await route.continue();
  });
  await runAll(page, "do $$ begin while not exists (select from go) loop perform pg_sleep(0.05); end loop; end $$");
  await expect(status(page)).toContainText("Running");
  await page.keyboard.press("Escape");
  await asked;
  await expect(status(page)).toContainText("Stopping");
  // The first run ends by itself.
  await backend.sql("insert into go values (1)");
  await expect(status(page)).not.toContainText(/Running|Stopping/);
  const release = await backend.hold();
  await runAll(page, `insert into kept select 2 from ${HELD}`);
  await expect(status(page)).toContainText("Running");
  const answered = page.waitForResponse("**/cancel");
  answer();
  await answered;
  await release();
  await expect(status(page)).toContainText(" ms · Transaction open");
  await runAll(page, "commit");
  await expect(status(page)).toContainText(" ms · Auto-commit");
  expect(await backend.sql("select a from kept order by a")).toEqual([["1"], ["2"]]);
});

test("a run that is stopped before it was sent does nothing", async ({ workspace: page, backend }) => {
  await backend.sql("create table go(a int); create table kept(a int); insert into kept values (1)");
  const asked: string[] = [];
  page.on("request", (request) => {
    const what = request.url().split("/").at(-1)!;
    if (["run", "cancel"].includes(what)) asked.push(what);
  });
  let answer = () => {};
  const late = new Promise<void>((go) => (answer = go));
  await page.route("**/cancel", async (route) => {
    await late;
    await route.continue();
  });
  await runAll(page, "do $$ begin while not exists (select from go) loop perform pg_sleep(0.05); end loop; end $$");
  await expect(status(page)).toContainText("Running");
  await page.keyboard.press("Escape");
  await expect(status(page)).toContainText("Stopping");
  await backend.sql("insert into go values (1)");
  await expect(status(page)).not.toContainText(/Running|Stopping/);
  await runAll(page, "insert into kept values (2)");
  await expect(status(page)).toContainText("Running");
  await page.keyboard.press("Escape");
  // It ends at once, although the first stop has no answer yet.
  await expect(page.getByText("Cancelled before this statement ran.").first()).toBeVisible();
  await expect(status(page)).toContainText("Cancelled");
  expect(asked).toEqual(["run", "cancel"]);
  const answered = page.waitForResponse("**/cancel");
  answer();
  await answered;
  await runAll(page, "select count(*) from kept");
  await expect(page.getByRole("gridcell", { name: "1", exact: true })).toBeVisible();
  expect(asked).toEqual(["run", "cancel", "run"]);
});

test("an open transaction can be committed or rolled back", async ({ workspace: page, backend }) => {
  await backend.sql("create table t(a int)");
  await runAll(page, "begin; insert into t values (1)");
  await expect(status(page)).toContainText(" ms · Transaction open");
  await page.getByRole("button", { name: "Commit" }).click();
  await expect(status(page)).toContainText(" ms · Auto-commit");
  await runAll(page, "begin; insert into t values (2)");
  await page.getByRole("button", { name: "Roll back" }).click();
  await expect(status(page)).toContainText(" ms · Auto-commit");
  expect(await backend.sql("select a from t")).toEqual([["1"]]);
  await runAll(page, "begin; select nope");
  await expect(status(page)).toContainText("Transaction failed");
  await expect(page.getByRole("button", { name: "Commit" })).toHaveCount(0);
});

test("closing a tab with an open transaction asks first", async ({ workspace: page }) => {
  await runAll(page, "begin");
  await expect(status(page)).toContainText(" ms · Transaction open");
  await page.getByRole("button", { name: "Close query1" }).click();
  await expect(page.getByRole("dialog")).toContainText("roll back");
  await page.getByRole("button", { name: "Cancel" }).click();
  await expect(editor(page)).toHaveText("begin");
  await page.reload();
  await expect(status(page)).toContainText("Transaction open");
  await page.getByRole("button", { name: "Close query1" }).click();
  await page.getByRole("button", { name: "Close tab" }).click();
  await expect(editor(page)).toHaveText("");
});

test("tabs keep their text and undo history, also after a reload", async ({ workspace: page }) => {
  await write(page, "select 1");
  await page.getByRole("button", { name: "New tab" }).click();
  await write(page, "select 2");
  await page.getByRole("tab", { name: "query1" }).click();
  await expect(editor(page)).toHaveText("select 1");
  await editor(page).press("Control+z");
  await expect(editor(page)).toHaveText("");
  await editor(page).press("Control+y");
  await page.waitForTimeout(800);
  await page.reload();
  await expect(page.getByRole("tab", { name: "query2" })).toBeVisible();
  await page.getByRole("tab", { name: "query1" }).click();
  await expect(editor(page)).toHaveText("select 1");
});

test("text typed just before leaving is saved", async ({ workspace: page }) => {
  await write(page, "select 'last words'");
  await page.reload();
  await expect(editor(page)).toHaveText("select 'last words'");
});

test("two windows never overwrite each other", async ({ workspace: page, context }) => {
  const original = textSaved(page, (sql) => sql === "select 'original'");
  await write(page, "select 'original'");
  await original;
  const other = await context.newPage();
  await other.goto("/");
  await expect(editor(other)).toHaveText("select 'original'");
  const newer = textSaved(other, (sql) => sql === "select 'from the other window'");
  await write(other, "select 'from the other window'");
  await newer;
  await write(page, "select 'from this window'");
  await expect(page.getByRole("tab", { name: "query1 (copy)" })).toBeVisible();
  await expect(page.getByText("changed in another window")).toBeVisible();
  await expect(editor(page)).toHaveText("select 'from this window'");
  await page.getByRole("tab", { name: "query1", exact: true }).click();
  await expect(editor(page)).toHaveText("select 'from the other window'");
});

test("text on its way to the server when the login ends is kept", async ({ workspace: page }) => {
  let refuse = () => {};
  const held = new Promise<void>((resolve) => (refuse = resolve));
  const loggedOut = { error: { code: "login_required", message: "Log in first." } };
  await page.route("**/api/tabs/*", async (route) => {
    if (route.request().method() !== "PUT") return route.fallback();
    await held;
    await route.fulfill({ status: 401, json: loggedOut });
  }, { times: 1 });
  const saving = page.waitForRequest((request) => request.method() === "PUT" && request.url().includes("/api/tabs/"));
  await write(page, "select 'kept'");
  await saving;
  expect((await page.request.post("/api/logout")).ok()).toBe(true);
  await page.keyboard.press("Control+Enter");
  await expect(page.getByLabel("Password")).toBeFocused();
  await page.keyboard.type("test");
  await page.keyboard.press("Enter");
  await expect(editor(page)).toHaveText("select 'kept'");
  // The refused text is sent again, so it is also there after a reload.
  const again = textSaved(page, (sql) => sql === "select 'kept'");
  refuse();
  await again;
  await page.reload();
  await expect(editor(page)).toHaveText("select 'kept'");
});

test("a lost connection keeps the text and can be reopened", async ({ workspace: page, backend }) => {
  await runAll(page, "begin; select 'kept'");
  await expect(status(page)).toContainText(" ms · Transaction open");
  await backend.sql(
    "select pg_terminate_backend(pid) from pg_stat_activity where pid <> pg_backend_pid() and datname = current_database()",
  );
  await page.keyboard.press("Control+Shift+Enter");
  await expect(page.getByRole("alert")).toContainText("transaction was lost");
  await expect(editor(page)).toHaveText("begin; select 'kept'");
  await page.getByRole("button", { name: "Reconnect" }).click();
  await expect(page.getByRole("alert")).toHaveCount(0);
  await runAll(page, "select 'back'");
  await expect(page.getByRole("gridcell", { name: "back" })).toBeVisible();
});

test("each connection shows its own tabs, and read-only ones say so", async ({ page, backend }) => {
  await backend.connect({ name: "a" });
  await backend.connect({ name: "b", readOnly: true });
  await login(page);
  await write(page, "select 'in a'");
  await page.getByRole("combobox", { name: "Connection" }).selectOption({ index: 1 });
  await expect(editor(page)).toHaveText("");
  await expect(status(page)).toContainText("Read-only");
  await page.getByRole("combobox", { name: "Connection" }).selectOption({ index: 0 });
  await expect(editor(page)).toHaveText("select 'in a'");
  await expect(status(page)).not.toContainText("Read-only");
});

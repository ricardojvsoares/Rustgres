import { expect, login, test } from "./fixtures";
import { button, cell, cells, editor, justBeforeClosed, run, saved, setting, status, treeItem } from "./helpers";

test("editor choices take effect at once and after a reload", async ({ workspace: page }) => {
  await editor(page).fill("select 1");
  const size = () => page.locator(".cm-content").evaluate((e) => getComputedStyle(e).fontSize);
  const wraps = () => page.locator(".cm-content").evaluate((e) => e.classList.contains("cm-lineWrapping"));
  expect(await size()).toBe("13px");
  await setting(page, "Editor", async (dialog) => {
    await dialog.getByLabel("Font size").fill("18");
    await dialog.getByLabel("Wrap long lines").check();
    await dialog.getByLabel("Tab size").selectOption("4");
  });
  expect(await size()).toBe("18px");
  expect(await wraps()).toBe(true);
  await page.reload();
  await expect(editor(page)).toBeVisible();
  await expect.poll(size).toBe("18px");
  expect(await wraps()).toBe(true);
  await editor(page).fill("");
  await page.keyboard.press("Tab");
  await page.keyboard.type("x");
  expect(await editor(page).textContent()).toBe("    x");
});

test("a shortcut works right after Settings were closed", async ({ workspace: page }) => {
  await page.keyboard.press("Control+,");
  const dialog = page.getByRole("dialog", { name: "Settings" });
  await expect(dialog).toBeVisible();
  await justBeforeClosed(dialog, { code: "KeyN", altKey: true });
  await page.keyboard.press("Escape");
  await expect(page.getByRole("tab", { name: "query2" })).toHaveAttribute("aria-selected", "true");
});

test("completion can wait until it is asked for", async ({ workspace: page }) => {
  await setting(page, "Editor", (dialog) => dialog.getByLabel("Suggest while typing").uncheck());
  await editor(page).fill("");
  await page.keyboard.type("sele");
  await page.waitForTimeout(400);
  await expect(page.getByRole("listbox")).toHaveCount(0);
  await page.keyboard.press("Control+Space");
  await expect(page.getByRole("listbox")).toBeVisible();
});

test("the row limit cuts results short and says so", async ({ workspace: page }) => {
  await setting(page, "Execution", (dialog) => dialog.getByLabel("Row limit").selectOption("100"));
  await run(page, "select g from generate_series(1, 5000) g");
  await expect(status(page)).toContainText("100 rows");
  await expect(status(page)).toContainText("limited to 100");
  await setting(page, "Execution", (dialog) => dialog.getByLabel("Row limit").selectOption("0"));
  await run(page, "select g from generate_series(1, 5000) g");
  await expect(status(page)).toContainText("500+ rows");
  await expect(status(page)).not.toContainText("limited");
});

test("the timeout stops a statement and names itself", async ({ workspace: page }) => {
  await setting(page, "Execution", (dialog) => dialog.getByLabel("Stop statements after").fill("1"));
  await editor(page).fill("select pg_sleep(20)");
  await page.keyboard.press("Control+Enter");
  await expect(page.getByRole("alert")).toContainText("Stopped after 1 s");
  await expect(status(page)).not.toContainText("Cancelled");
});

test("without auto-commit, changes wait for Commit", async ({ workspace: page, backend }) => {
  await backend.sql("create table t(a int)");
  await setting(page, "Execution", (dialog) => dialog.getByLabel("Commit each statement").uncheck());
  await expect(status(page)).toContainText("Manual commit");
  await run(page, "insert into t values (1)");
  await expect(status(page)).toContainText("Transaction open");
  expect(await backend.sql("select count(*) from t")).toEqual([["0"]]);
  await button(page, "Commit").click();
  await expect(status(page)).toContainText("Manual commit");
  expect(await backend.sql("select count(*) from t")).toEqual([["1"]]);
});

test("risky statements ask first, unless told not to", async ({ workspace: page, backend }) => {
  await backend.sql("create table t(a int); insert into t values (1), (2)");
  await editor(page).fill("delete from t");
  await page.keyboard.press("Control+Enter");
  const dialog = page.getByRole("dialog");
  await expect(dialog).toContainText("no WHERE");
  await expect(dialog).toContainText("delete from t");
  await dialog.getByRole("button", { name: "Cancel" }).click();
  expect(await backend.sql("select count(*) from t")).toEqual([["2"]]);
  await run(page, "delete from t where a = 1");
  expect(await backend.sql("select count(*) from t")).toEqual([["1"]]);
  await setting(page, "Execution", (d) => d.getByLabel("Ask before risky statements").uncheck());
  await run(page, "delete from t");
  expect(await backend.sql("select count(*) from t")).toEqual([["0"]]);
});

test("results are shown as chosen, and copied as they are", async ({ workspace: page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await setting(page, "Results", async (dialog) => {
    await dialog.getByLabel("Show NULL as").fill("(none)");
    await dialog.getByLabel("Show booleans as").selectOption("words");
    await dialog.getByLabel("Group digits").check();
  });
  await run(page, "select null as a, true as b, 1234567 as c, 'NULL' as d");
  await expect(cells(page)).toHaveText(["(none)", "true", "1,234,567", "NULL"]);
  await cell(page, "1,234,567").click();
  await page.keyboard.press("Control+c");
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe("1234567");
});

test("a boolean that is typed is shown as it was typed", async ({ workspace: page, backend }) => {
  await backend.sql("create table t(id int primary key, ok bool); insert into t values (1, false), (2, false), (3, true)");
  await setting(page, "Results", (dialog) => dialog.getByLabel("Show booleans as").selectOption("words"));
  await button(page, "Refresh all schemas").click();
  await treeItem(page, "t").click();
  await expect(cells(page)).toHaveText(["1", "false", "2", "false", "3", "true"]);
  await cells(page).nth(1).click();
  for (const typed of ["true", "yes", "maybe"]) {
    await page.keyboard.type(typed);
    await page.keyboard.press("Enter");
  }
  await expect(cells(page)).toHaveText(["1", "true", "2", "yes", "3", "maybe"]);
});

test("theme and density are chosen in Settings", async ({ workspace: page }) => {
  await page.keyboard.press("Control+,");
  const dialog = page.getByRole("dialog", { name: "Settings" });
  const kept = saved(page, "theme");
  await dialog.getByRole("radio", { name: "Light" }).check();
  await kept;
  expect(await page.evaluate(() => document.documentElement.dataset.theme)).toBe("light");
  await page.keyboard.press("Escape");
  await run(page, "select 1 union all select 2");
  const height = () => page.getByRole("row").nth(1).evaluate((e) => e.getBoundingClientRect().height);
  const before = await height();
  await setting(page, "General", (d) => d.getByRole("radio", { name: "Compact" }).check());
  expect(await height()).toBeLessThan(before);
});

test("Rustgres starts as chosen", async ({ workspace: page }) => {
  await editor(page).fill("select 'old'");
  await setting(page, "General", (dialog) => dialog.getByLabel("When Rustgres opens").selectOption("new"));
  await page.reload();
  await expect(page.getByRole("tab", { name: "query2" })).toHaveAttribute("aria-selected", "true");
  await expect(editor(page)).toHaveText("");
  await setting(page, "General", (dialog) => dialog.getByLabel("When Rustgres opens").selectOption("connections"));
  await page.reload();
  await expect(page.getByRole("heading", { name: "Connections" })).toBeVisible();
  await button(page, "Open shop").click();
  await expect(editor(page)).toBeVisible();
});

test("a connection has a default schema", async ({ page, backend }) => {
  await backend.sql("create schema sales; create table sales.invoices(id int); insert into sales.invoices values (42)");
  await backend.connect();
  await login(page);
  await expect(editor(page)).toBeVisible();
  await page.keyboard.press("Control+,");
  const dialog = page.getByRole("dialog", { name: "Settings" });
  await dialog.getByRole("tab", { name: "Connections" }).click();
  await dialog.getByRole("button", { name: "Edit shop" }).click();
  await page.getByLabel("Default schema").fill("sales");
  await button(page, "Save").click();
  await run(page, "select id from invoices");
  await expect(cell(page, "42")).toBeVisible();
});

test("a lost connection waits to be told, when reconnecting is off", async ({ workspace: page, backend }) => {
  await setting(page, "Connections", (dialog) => dialog.getByLabel("Reconnect on the next run").uncheck());
  await run(page, "select 'before'");
  await backend.sql(
    "select pg_terminate_backend(pid) from pg_stat_activity where pid <> pg_backend_pid() and datname = current_database()",
  );
  await page.waitForTimeout(300);
  await editor(page).fill("select 'after'");
  await page.keyboard.press("Control+Enter");
  await expect(page.getByRole("alert")).toContainText("Reconnect");
  await button(page, "Reconnect").click();
  await run(page, "select 'after'");
  await expect(cell(page, "after")).toBeVisible();
});

test("the defaults come back, and shortcuts are listed", async ({ workspace: page }) => {
  await setting(page, "Editor", (dialog) => dialog.getByLabel("Font size").fill("20"));
  await setting(page, "Editor", (dialog) => dialog.getByRole("button", { name: "Restore defaults" }).click());
  expect(await page.locator(".cm-content").evaluate((e) => getComputedStyle(e).fontSize)).toBe("13px");
  await page.keyboard.press("Control+,");
  await page.getByRole("tab", { name: "Shortcuts" }).click();
  const list = page.getByRole("dialog", { name: "Settings" });
  for (const keys of ["Ctrl+Enter", "Ctrl+Shift+F", "Ctrl+S", "Alt+J", "Ctrl+,", "Ctrl+C", "Ctrl+V", "Ctrl+D"]) await expect(list).toContainText(keys);
});

test("the licences of what Rustgres contains open with the keyboard", async ({ workspace: page }) => {
  await page.keyboard.press("Control+,");
  await page.getByRole("dialog", { name: "Settings" }).getByRole("button", { name: "Reset panels" }).focus();
  await page.keyboard.press("Tab");
  await expect(page.getByRole("link", { name: "Licences" })).toBeFocused();
  const opened = page.waitForEvent("popup");
  await page.keyboard.press("Enter");
  const text = (await opened).locator("body");
  await expect(text).toContainText("tokio ");
  await expect(text).toContainText("svelte ");
});

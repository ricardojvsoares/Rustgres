import AxeBuilder from "@axe-core/playwright";
import type { Page } from "@playwright/test";
import { expect, login, test } from "./fixtures";
import { button, menuItem, run, treeItem } from "./helpers";
import {
  ended, field, give, importButton, openImport, pretend, reviewButton, screen, target, targets, type Pretended,
} from "./importing";

// Colours are measured once nothing fades in any more.
test.use({ contextOptions: { reducedMotion: "reduce" } });

async function check(page: Page, screen: string) {
  const { violations } = await new AxeBuilder({ page }).analyze();
  const found = violations
    .filter((v) => v.impact === "serious" || v.impact === "critical")
    .map((v) => `${v.id}: ${v.nodes.map((n) => `${n.target} ${n.any[0]?.message ?? ""}`).join("; ")}`);
  expect.soft(found, screen).toEqual([]);
}

for (const theme of ["dark", "light"] as const) {
  test(`no serious accessibility problems in the ${theme} theme`, async ({ page, backend }) => {
    await page.emulateMedia({ colorScheme: theme });
    await page.goto("/");
    await expect(page.getByLabel("Password")).toBeVisible();
    await check(page, "login");
    await login(page);
    await page.getByRole("button", { name: "Save and connect" }).click();
    await expect(page.getByLabel("Database")).toHaveAccessibleDescription("Enter the database.");
    await check(page, "connection form with errors");

    await backend.sql("create table t(id int primary key, name text); insert into t values (1, 'a'), (2, null), (3, 'c')");
    await backend.connect();
    await page.reload();
    const editor = page.getByRole("textbox", { name: "SQL" });
    await editor.fill("select 1 as n, null as nothing, 'text' as t -- note");
    await page.keyboard.press("Control+Enter");
    await expect(page.getByRole("gridcell").first()).toBeVisible();
    await check(page, "query result");
    await editor.fill("select nope");
    await page.keyboard.press("Control+Enter");
    await expect(page.getByRole("alert")).toBeVisible();
    await check(page, "query error");
    await editor.fill("select 1");
    await page.keyboard.press("Alt+Shift+E");
    await expect(page.getByRole("region", { name: "Plan" })).toBeVisible();
    await check(page, "plan");

    await page.keyboard.press("Control+p");
    await page.keyboard.type("t");
    await page.getByRole("option", { name: /^t\b/ }).first().click();
    await page.getByRole("gridcell", { name: "a", exact: true }).dblclick();
    await page.getByLabel("Edit value").fill("changed");
    await page.keyboard.press("Enter");
    await page.getByRole("gridcell", { name: "c", exact: true }).click();
    await page.getByRole("button", { name: "Delete row" }).click();
    await page.getByRole("button", { name: "Add row" }).click();
    await check(page, "staged changes");
    await page.getByRole("button", { name: "Review 3 changes" }).click();
    await expect(page.getByRole("region", { name: "Review" })).toBeVisible();
    await check(page, "review");
    await page.getByRole("tab", { name: "Details" }).click();
    await expect(page.getByText("CREATE TABLE")).toBeVisible();
    await check(page, "details");
    await page.keyboard.press("Control+k");
    await expect(page.getByRole("listbox")).toBeVisible();
    await check(page, "palette");
  });

  test(`the other screens have none either in the ${theme} theme`, async ({ page, backend }) => {
    test.setTimeout(60_000);
    await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
    await backend.sql("create table a(id int primary key); create table b(id int primary key, a int references a)");
    await backend.connect();
    await login(page);
    await expect(treeItem(page, "public")).toBeVisible();
    await run(page, "select 1 as n, true as b");
    await run(page, "select 1 as n, true as b");
    await button(page, "Filter").click();
    await page.getByRole("gridcell").first().click({ button: "right" });
    await expect(page.getByRole("menu")).toBeVisible();
    await check(page, "results with filters and a menu");
    await page.keyboard.press("Escape");
    await run(page, "select nope");
    await page.getByRole("tab", { name: "History" }).click();
    await expect(page.getByRole("list", { name: "Recent statements" }).getByRole("listitem")).toHaveCount(3);
    await button(page, "Open the full history").click();
    await expect(page.getByRole("region", { name: "History" }).getByRole("listitem")).toHaveCount(3);
    await check(page, "history");
    await button(page, "Clear history").click();
    await check(page, "question");
    await button(page, "Cancel").click();

    await page.getByRole("tab", { name: "query1" }).click();
    await page.keyboard.press("Control+s");
    await expect(page.getByRole("dialog")).toBeVisible();
    await check(page, "save dialog");
    await page.getByRole("dialog").getByRole("button", { name: "Save", exact: true }).click();
    await page.getByRole("tab", { name: "Saved" }).click();
    await expect(page.getByRole("region", { name: "Saved queries" }).getByRole("listitem")).toHaveCount(1);
    await page.keyboard.press("Control+k");
    await page.keyboard.type("query statistics");
    await page.keyboard.press("Enter");
    await page.getByRole("region", { name: "Statistics" }).getByRole("row", { name: /true as b/ }).getByRole("button").click();
    await expect(page.getByRole("region", { name: "Runs" }).getByRole("listitem")).toHaveCount(2);
    await check(page, "saved queries and statistics");

    await page.getByRole("tab", { name: "Explorer" }).click();
    await treeItem(page, "public").click({ button: "right" });
    await menuItem(page, "Open diagram").click();
    await expect(page.getByRole("region", { name: "Diagram" }).getByRole("group")).toHaveCount(2);
    await check(page, "diagram");
    await button(page, "Choose tables").click();
    await check(page, "tables of the diagram");
    await page.keyboard.press("Escape");

    await page.keyboard.press("Control+,");
    const settings = page.getByRole("dialog", { name: "Settings" });
    for (const name of ["General", "Editor", "Execution", "Results", "Connections", "Shortcuts"]) {
      await settings.getByRole("tab", { name }).click();
      await check(page, `settings: ${name}`);
    }
    await page.keyboard.press("Escape");
    await page.keyboard.press("Control+k");
    await page.keyboard.type("manage connections");
    await page.keyboard.press("Enter");
    await expect(page.getByRole("heading", { name: "Connections" })).toBeVisible();
    await check(page, "connections");
  });

  test(`importing a file has none either in the ${theme} theme`, async ({ workspace: page, backend }) => {
    test.setTimeout(60_000);
    await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
    // Long names must not widen the question.
    const others = Array.from({ length: 5 }, (_, i) => `${i}${"_long".repeat(12)}`);
    await targets(page, backend, others.map((table, i) => ({ schema: "public", table, action: i ? "delete" : "setNull" })));
    await backend.sql(["create table people(id int primary key, name text not null, price numeric(6, 2))",
      ...others.map((name, i) => `create table "${name}"(id int references people on delete ${i ? "cascade" : "set null"})`)].join(";"));
    const message = 'invalid input syntax for type integer: "x"';
    const pretended: Pretended = {
      warnings: [
        { row: 1, column: "price", kind: "changed", message: "Will be rounded to 12.35." },
        { row: 2, column: "id", kind: "invalid", message },
      ],
      failure: { code: "invalid_rows", message: "1 row is invalid.", problems: { rows: 1, first: [{ row: 2, line: 3, column: "id", message }] } },
    };
    await openImport(page, "people");
    await pretend(page, backend, pretended);
    await check(page, "import without a file");
    await give(page, "people.csv", Buffer.from("id,name\n1,Zo\xeb\n", "latin1"));
    await expect(screen(page).getByRole("alert")).toBeVisible();
    await check(page, "import of a file that cannot be read");
    await give(page, "people.csv", "id,name,price,color\n1,Ann,12.345,\nx,Bob,1,red\n3,Eve\n");
    await screen(page).getByText("do not fit").click();
    await screen(page).getByRole("radio", { name: "Update those with the same key" }).check();
    await target(page, "name").selectOption("");
    await expect(screen(page)).toContainText("needs a value and gets none");
    await check(page, "import with warnings");
    await target(page, "name").selectOption("name");
    await screen(page).getByRole("radio", { name: "Delete them all first" }).check();
    await reviewButton(page).click();
    await expect(importButton(page)).toBeEnabled();
    await expect(screen(page)).toContainText("that refer to the old rows are deleted too");
    await check(page, "import review");
    let lost = true;
    await page.route("**/imports/*/chunks/*", (route) => (lost ? route.abort() : route.fallback()));
    await importButton(page).click();
    await expect(page.getByRole("dialog")).toContainText("the reference is set to NULL");
    expect(await page.getByRole("dialog").evaluate((dialog) => dialog.scrollWidth - dialog.clientWidth)).toBe(0);
    await check(page, "import question");
    await button(page, "Replace all rows").click();
    await expect(screen(page)).toContainText("Trying again…");
    await check(page, "import progress");
    lost = false;
    await expect(ended(page, "Nothing was imported")).toBeVisible();
    await check(page, "import that failed");
    pretended.failure = undefined;
    pretended.outcome = { read: 3, inserted: 1, deleted: 1, invalid: { rows: 1, first: [{ row: 2, line: 3, column: "id", message }] } };
    await button(page, "Back to the choices").click();
    await field(page, "Skip invalid rows, and list them at the end").check();
    await reviewButton(page).click();
    await importButton(page).click();
    await button(page, "Replace all rows").click();
    await expect(ended(page, "public.people has the rows of the file")).toBeVisible();
    await check(page, "import that ended well");
  });
}
